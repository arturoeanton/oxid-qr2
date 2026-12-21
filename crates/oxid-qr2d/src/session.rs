//! Sesión de debugging: una por conexión WebSocket, en su propio hilo de SO.
//!
//! La simulación es cómputo pesado y bloqueante (rayon), así que **no** corre
//! sobre el runtime async: el handler del WebSocket sólo reenvía mensajes por
//! canales y este hilo hace el trabajo. El lazo alterna entre atender comandos
//! y avanzar la máquina en rebanadas de ~12 ms, emitiendo telemetría a ≤ 30 FPS.
//!
//! * Control (cliente → servidor y eventos servidor → cliente): JSON de texto.
//! * Telemetría (servidor → cliente): frames binarios (`qr2_engine::telemetry`).

use qr2_engine::rng::Rng64;
use qr2_engine::telemetry::{encode_frame, FrameMeta, TelemetrySink, UdpSink};
use qr2_engine::{create_backend, estimate_bytes, BackendKind, EngineConfig, Event, Machine};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, Program};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub enum Outgoing {
    Json(String),
    Frame(Vec<u8>),
}

/// Parámetros de motor y compilador que la UI puede cambiar en caliente:
/// viajan en cada `compile`, así que no hace falta reiniciar nada.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    /// Nivel de Gate Fusion: `off`, `1q`, `2q`, `4q` (conos de 3–4 qubits). Vacío = el del backend.
    pub fusion: String,
    /// Fusionar a través de sentencias (más compresión, pero «Step» pierde granularidad).
    pub fusion_global: bool,
    /// Tile de cache-blocking: `auto`, `4mb`, `16mb`, `off`.
    pub tile: String,
    /// MPS / CAMPS: dimensión de enlace máxima (0 = 64).
    pub chi_max: usize,
    /// MPS / CAMPS: umbral de truncamiento del SVD (0 = 1e-12).
    pub svd_cutoff: f64,
    /// MPS: absorber los Cliffords en un tableau (modo CAMPS).
    pub camps: bool,
    /// Tope de RAM en GB (0 = 75 % de la RAM física).
    pub ram_guard_gb: f64,
    /// Ruido: probabilidad de error tras una compuerta de 1 qubit, tras una
    /// de 2 o más, y al leer una medición (0 = ideal).
    pub noise_1q: f64,
    pub noise_2q: f64,
    pub noise_readout: f64,
}

/// El modelo de ruido pedido, o `None` si la simulación es ideal.
pub fn noise_model(settings: &EngineSettings) -> Option<qr2_engine::NoiseModel> {
    let p = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let n = qr2_engine::NoiseModel { p1: p(settings.noise_1q), p2: p(settings.noise_2q), readout: p(settings.noise_readout) };
    (!n.is_ideal()).then_some(n)
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Command {
    Compile {
        source: String,
        backend: String,
        #[serde(default)]
        engine: EngineSettings,
        /// Valores inyectados para los `param` del programa.
        #[serde(default)]
        params: BTreeMap<String, f64>,
        /// Archivos de panel editados en el IDE (ruta → HTML): pisan a los del
        /// disco, así se puede retocar un formulario y verlo sin reiniciar.
        #[serde(default)]
        assets: BTreeMap<String, String>,
    },
    Run {
        #[serde(default)]
        delay_ms: u64,
    },
    Step,
    /// Depurador hacia atrás: deshace la última sentencia.
    StepBack,
    /// Depurador hacia atrás: vuelve al breakpoint anterior.
    PrevBreakpoint,
    NextBreakpoint,
    Pause,
    Reset,
    Collapse {
        qubit: usize,
    },
    /// Traduce el programa a OpenQASM 3 estándar (no toca la máquina en curso).
    Export {
        source: String,
        #[serde(default)]
        params: BTreeMap<String, f64>,
        #[serde(default)]
        assets: BTreeMap<String, String>,
    },
    /// Estima la computadora tolerante a fallos que haría falta (no toca la máquina en curso).
    Estimate {
        source: String,
        #[serde(default)]
        params: BTreeMap<String, f64>,
        #[serde(default)]
        assets: BTreeMap<String, String>,
        #[serde(default)]
        error_rate: Option<f64>,
        #[serde(default)]
        budget: Option<f64>,
    },
    /// Muchas corridas del programa compilado, de una sola vez: devuelve el
    /// histograma de resultados clásicos (ver `qr2_engine::shots`).
    Shots {
        #[serde(default)]
        id: Value,
        count: u64,
    },
    /// Función clásica genérica (`qr2_crypto::calls`), pedida por un panel `ui`.
    Call {
        #[serde(default)]
        id: Value,
        #[serde(rename = "fn")]
        name: String,
        #[serde(default)]
        args: Vec<Value>,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    Running { stop_at_breakpoints: bool, delay: Duration },
}

/// Topes para los HTML de panel que manda el editor en un `compile`.
const MAX_EDITED_ASSETS: usize = 16;
const MAX_ASSET_BYTES: usize = 1 << 20;
const STATE_IDLE: u8 = 0;
const STATE_RUNNING: u8 = 1;
const STATE_PAUSED: u8 = 2;
const STATE_FINISHED: u8 = 3;

const TOP_K: usize = 64;
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const PERF_INTERVAL: Duration = Duration::from_millis(250);

pub fn parse_backend(name: &str) -> Option<BackendKind> {
    match name {
        "exact" => Some(BackendKind::ExactSoa),
        "metal" => Some(BackendKind::Metal),
        "fp16" => Some(BackendKind::BlockFp16),
        "hybrid" => Some(BackendKind::HybridOracle),
        "mps" => Some(BackendKind::Mps),
        "camps" => Some(BackendKind::Camps),
        "clifford" => Some(BackendKind::Clifford),
        _ => None,
    }
}

/// Backend efectivo: `mps` con el interruptor CAMPS encendido es `Camps`.
pub fn resolve_backend(name: &str, settings: &EngineSettings) -> Option<BackendKind> {
    match parse_backend(name)? {
        BackendKind::Mps if settings.camps => Some(BackendKind::Camps),
        kind => Some(kind),
    }
}

/// ¿El backend guarda `2^n` amplitudes? (para reportar ancho de banda en GB/s)
fn is_dense(kind: BackendKind) -> bool {
    matches!(kind, BackendKind::ExactSoa | BackendKind::HybridOracle | BackendKind::Metal | BackendKind::BlockFp16)
}

pub fn compile_options(kind: BackendKind, settings: &EngineSettings) -> CompileOptions {
    let mut o = match kind {
        // Los topes duros son los de cada backend; el límite real lo pone el RAM Guard.
        BackendKind::ExactSoa => CompileOptions { max_qubits: 34, fuse_max_qubits: 4, ..CompileOptions::exact() },
        BackendKind::BlockFp16 => CompileOptions { max_qubits: 35, fuse_max_qubits: 4, ..CompileOptions::exact() },
        BackendKind::Metal => CompileOptions { max_qubits: 30, fuse_max_qubits: 4, ..CompileOptions::exact() },
        BackendKind::HybridOracle => CompileOptions { max_qubits: 33, fuse_max_qubits: 4, ..CompileOptions::hybrid() },
        BackendKind::Mps => CompileOptions::mps(),
        BackendKind::Camps => CompileOptions::camps(),
        BackendKind::Clifford => CompileOptions::clifford(),
    };
    // Tableau y CAMPS necesitan ver cada compuerta sin fusionar para reconocer Cliffords.
    if matches!(kind, BackendKind::Camps | BackendKind::Clifford) {
        return o;
    }
    // Con ruido cada compuerta escrita es una compuerta física: si se
    // fusionaran (o cancelaran), desaparecerían lugares donde hay errores.
    if noise_model(settings).is_some() {
        o.fuse_max_qubits = 0;
        o.fusion = Fusion::Off;
        return o;
    }
    let cap = if kind == BackendKind::Mps { 2 } else { 4 };
    let level = match settings.fusion.as_str() {
        "off" => Some(0),
        "1q" => Some(1),
        "2q" => Some(2),
        "4q" => Some(4),
        _ => None,
    };
    if let Some(k) = level {
        o.fuse_max_qubits = k.min(cap);
    }
    o.fusion = match (o.fuse_max_qubits, settings.fusion_global) {
        (0, _) => Fusion::Off,
        (_, true) => Fusion::Global,
        (_, false) => Fusion::PerStatement,
    };
    o
}

pub fn engine_config(settings: &EngineSettings) -> EngineConfig {
    let defaults = EngineConfig::default();
    EngineConfig {
        chi_max: if settings.chi_max == 0 { defaults.chi_max } else { settings.chi_max.clamp(1, 512) },
        svd_cutoff: if settings.svd_cutoff > 0.0 { settings.svd_cutoff.clamp(1e-14, 1e-2) } else { defaults.svd_cutoff },
        // Un tile debe entrar en la caché L2: 2^19 amplitudes × 8 B = 4 MB, 2^21 = 16 MB.
        tile_bits: match settings.tile.as_str() {
            "off" => 0,
            "16mb" => 21,
            _ => 19,
        },
        camps: settings.camps,
    }
}

pub struct Session {
    tx: UnboundedSender<Outgoing>,
    machine: Option<Machine>,
    /// Con qué se creó la máquina actual: lo necesita `shots` para crear más iguales.
    shots_ctx: Option<(BackendKind, EngineConfig, Option<qr2_engine::NoiseModel>, u64)>,
    mode: Mode,
    state: u8,
    next_tick: Instant,
    last_frame: Instant,
    /// Cuánto tardó el último snapshot: la telemetría se espacia para no
    /// consumir más de ~20% del tiempo de cómputo.
    snapshot_cost: Duration,
    run_started: Instant,
    rng: Rng64,
    udp: Option<UdpSink>,
    /// Ventana de medición de rendimiento: tiempo de cómputo puro y ops al inicio.
    perf_busy: Duration,
    perf_ops: u64,
    perf_sent: Instant,
    /// Acumulado de la corrida completa (para el promedio del evento `finished`).
    run_busy: Duration,
    run_ops: u64,
}

impl Session {
    pub fn new(tx: UnboundedSender<Outgoing>) -> Self {
        // Fase 2: si se define OXID_UDP_SINK=ip:puerto, cada frame se duplica
        // por UDP crudo (ESP32 + LEDs) sin tocar nada más.
        let udp = std::env::var("OXID_UDP_SINK").ok().and_then(|addr| UdpSink::connect(&addr).ok());
        let now = Instant::now();
        Session {
            tx,
            machine: None,
            shots_ctx: None,
            mode: Mode::Idle,
            state: STATE_IDLE,
            next_tick: now,
            last_frame: now,
            snapshot_cost: Duration::ZERO,
            run_started: now,
            rng: Rng64::from_entropy(),
            udp,
            perf_busy: Duration::ZERO,
            perf_ops: 0,
            perf_sent: now,
            run_busy: Duration::ZERO,
            run_ops: 0,
        }
    }

    fn send(&self, v: Value) {
        let _ = self.tx.send(Outgoing::Json(v.to_string()));
    }
    fn error(&self, msg: impl Into<String>) {
        self.send(json!({"type": "error", "msg": msg.into()}));
    }

    /// Lazo principal del hilo de sesión. Termina cuando se cierra el WebSocket.
    pub fn run(mut self, rx: Receiver<String>) {
        loop {
            let msg = match self.mode {
                Mode::Idle => match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => return,
                },
                Mode::Running { .. } => {
                    let wait = self.next_tick.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        match rx.try_recv() {
                            Ok(m) => Some(m),
                            Err(TryRecvError::Empty) => None,
                            Err(TryRecvError::Disconnected) => return,
                        }
                    } else {
                        match rx.recv_timeout(wait) {
                            Ok(m) => Some(m),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
            };
            match msg {
                Some(text) => match serde_json::from_str::<Command>(&text) {
                    Ok(cmd) => self.handle(cmd),
                    Err(e) => self.error(format!("comando inválido: {e}")),
                },
                None => self.advance(),
            }
        }
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Compile { source, backend, engine, params, assets } => self.compile(&source, &backend, &engine, params, &assets),
            Command::Run { delay_ms } => self.start(false, Duration::from_millis(delay_ms.min(2000))),
            Command::NextBreakpoint => self.start(true, Duration::ZERO),
            Command::Step => {
                self.mode = Mode::Idle;
                let Some(m) = self.machine.as_mut() else { return self.error("primero compilá un programa") };
                let t0 = Instant::now();
                let result = m.step_statement();
                self.perf_busy += t0.elapsed();
                match result {
                    Ok(ev) => {
                        self.state = if m.finished() { STATE_FINISHED } else { STATE_PAUSED };
                        self.report(ev);
                        self.frame();
                        self.perf();
                    }
                    Err(e) => self.error(e.to_string()),
                }
            }
            Command::StepBack => self.rewind(false),
            Command::PrevBreakpoint => self.rewind(true),
            Command::Pause => {
                if self.mode != Mode::Idle {
                    self.mode = Mode::Idle;
                    self.state = STATE_PAUSED;
                    self.frame();
                }
            }
            Command::Reset => {
                self.mode = Mode::Idle;
                if let Some(m) = self.machine.as_mut() {
                    m.reset();
                    self.state = STATE_IDLE;
                    self.frame();
                    self.perf();
                }
            }
            Command::Collapse { qubit } => {
                let Some(m) = self.machine.as_mut() else { return };
                if qubit >= m.program.n_qubits {
                    return;
                }
                // Colapso manual: una medición proyectiva real sobre el estado
                // (regla de Born), no un efecto visual.
                match m.measure(qubit, false) {
                    Ok(outcome) => {
                        self.send(json!({"type": "collapsed", "qubit": qubit, "outcome": outcome}));
                        self.frame();
                    }
                    Err(e) => self.error(e.to_string()),
                }
            }
            Command::Export { source, params, assets } => {
                let params: Vec<(String, f64)> = params.into_iter().collect();
                let load = |path: &str| assets.get(path).cloned().or_else(|| crate::examples::panel_asset(path));
                match qr2_lang::export_qasm(&source, CompileEnv { params: &params, assets: Some(&load) }) {
                    Ok(text) => self.send(json!({"type": "exported", "ok": true, "format": "qasm3", "text": text})),
                    Err(d) => self.send(json!({"type": "exported", "ok": false, "error": {"line": d.line, "col": d.col, "msg": d.msg}})),
                }
            }
            Command::Estimate { source, params, assets, error_rate, budget } => {
                let params: Vec<(String, f64)> = params.into_iter().collect();
                let load = |path: &str| assets.get(path).cloned().or_else(|| crate::examples::panel_asset(path));
                let assumptions = assumptions(error_rate, budget);
                match qr2_lang::estimate_resources(&source, CompileEnv { params: &params, assets: Some(&load) }, assumptions) {
                    Ok(e) => self.send(json!({"type": "estimated", "ok": true, "estimate": estimate_json(&e)})),
                    Err(d) => self.send(json!({"type": "estimated", "ok": false, "error": {"line": d.line, "col": d.col, "msg": d.msg}})),
                }
            }
            Command::Shots { id, count } => {
                let (Some(m), Some((kind, config, noise, budget))) = (self.machine.as_ref(), self.shots_ctx) else {
                    return self.send(json!({"type": "result", "id": id, "ok": false, "error": "no hay un programa compilado"}));
                };
                if count == 0 || count > 1_000_000 {
                    return self.send(json!({"type": "result", "id": id, "ok": false, "error": "`shots` admite entre 1 y 1.000.000 corridas"}));
                }
                let program = Arc::clone(&m.program);
                let t0 = Instant::now();
                match qr2_engine::run_shots(&program, kind, &config, noise, self.rng.next_u64(), count, 0, budget) {
                    Ok(r) => {
                        let results: Vec<Value> = r.counts.iter().map(|(bits, n)| {
                            let cregs: serde_json::Map<String, Value> = program.cregs.iter().map(|c| (c.name.clone(), json!(program.creg_value(&c.name, *bits)))).collect();
                            json!({"cregs": cregs, "count": n})
                        }).collect();
                        self.send(json!({"type": "result", "id": id, "ok": true, "value": {
                            "shots": count, "strategy": r.strategy, "threads": r.threads, "noise_events": r.noise_events,
                            "elapsed_ms": t0.elapsed().as_secs_f64() * 1e3, "results": results,
                        }}));
                    }
                    Err(e) => self.send(json!({"type": "result", "id": id, "ok": false, "error": e.to_string()})),
                }
            }
            Command::Call { id, name, args } => {
                // El servidor no interpreta el pedido: lo despacha por nombre.
                let rng = &mut self.rng;
                match qr2_crypto::calls::call(&name, &args, &mut || rng.next_u64()) {
                    Ok(value) => self.send(json!({"type": "result", "id": id, "ok": true, "value": value})),
                    Err(msg) => self.send(json!({"type": "result", "id": id, "ok": false, "error": msg})),
                }
            }
        }
    }

    fn compile(&mut self, source: &str, backend: &str, settings: &EngineSettings, params: BTreeMap<String, f64>, edited: &BTreeMap<String, String>) {
        self.mode = Mode::Idle;
        let fail = |line: u32, col: u32, msg: String, extra: Value| {
            let mut ev = json!({"type": "compiled", "ok": false, "error": {"line": line, "col": col, "msg": msg}});
            ev.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
            ev
        };
        let Some(kind) = resolve_backend(backend, settings) else { return self.error(format!("backend desconocido `{backend}`")) };
        let t0 = Instant::now();
        let options = compile_options(kind, settings);
        let params: Vec<(String, f64)> = params.into_iter().collect();
        if edited.len() > MAX_EDITED_ASSETS || edited.values().any(|html| html.len() > MAX_ASSET_BYTES) {
            return self.error("demasiados archivos de panel editados, o alguno es demasiado grande");
        }
        // Primero lo editado en el IDE; si no, el archivo embebido o del disco.
        let load = |path: &str| edited.get(path).cloned().or_else(|| crate::examples::panel_asset(path));
        let env = CompileEnv { params: &params, assets: Some(&load) };
        let program = match compile_with(source, &options, env) {
            Ok(p) => Arc::new(p),
            Err(d) => {
                self.machine = None;
                return self.send(fail(d.line, d.col, d.msg, json!({})));
            }
        };
        let compile_ms = t0.elapsed().as_secs_f64() * 1e3;
        // Liberar el estado anterior ANTES de reservar el nuevo (pueden ser GB).
        self.machine = None;

        // RAM Guard: 2^n × bytes por amplitud, calculado antes de reservar nada.
        let config = engine_config(settings);
        let estimate = estimate_bytes(kind, program.n_qubits, &config);
        let guard = if settings.ram_guard_gb > 0.0 { (settings.ram_guard_gb * (1u64 << 30) as f64) as u64 } else { crate::system::default_guard_bytes() };
        let ram = json!({"estimate_bytes": estimate, "guard_bytes": guard});
        if estimate > guard {
            let msg = format!(
                "RAM Guard: {} qubits en este backend necesitan {:.2} GB y el tope es {:.2} GB. \
                 Probá Block-FP16 (mitad de memoria), MPS / CAMPS, o subí «Max RAM» en el panel de motor.",
                program.n_qubits,
                estimate as f64 / (1u64 << 30) as f64,
                guard as f64 / (1u64 << 30) as f64
            );
            return self.send(fail(1, 1, msg, json!({"ram": ram})));
        }
        match create_backend(kind, program.n_qubits, &config) {
            Ok(b) => {
                let seed = self.rng.next_u64();
                let mut machine = Machine::new(program, b, Some(seed));
                machine.set_noise(noise_model(settings));
                let mut ev = compiled_event(&machine.program, backend, machine.backend.memory_bytes(), compile_ms);
                ev["ram"] = ram;
                ev["engine"] = json!({
                    "kind": format!("{kind:?}"),
                    "fuse_max_qubits": options.fuse_max_qubits,
                    "fusion_global": options.fusion == Fusion::Global,
                    "tile_bits": config.tile_bits,
                    "chi_max": config.chi_max,
                    "svd_cutoff": config.svd_cutoff,
                    "noise": noise_model(settings).map(|n| json!({"p1": n.p1, "p2": n.p2, "readout": n.readout})),
                });
                self.send(ev);
                self.perf_ops = machine.ops_done;
                self.machine = Some(machine);
                self.shots_ctx = Some((kind, config, noise_model(settings), guard.saturating_sub(estimate)));
                self.state = STATE_IDLE;
                self.frame();
                self.perf();
            }
            Err(e) => self.send(fail(1, 1, e.to_string(), json!({"ram": ram}))),
        }
    }

    /// Retrocede una sentencia, o hasta el breakpoint anterior.
    fn rewind(&mut self, to_breakpoint: bool) {
        self.mode = Mode::Idle;
        let Some(m) = self.machine.as_mut() else { return self.error("primero compilá un programa") };
        let target = if to_breakpoint { m.prev_breakpoint() } else { m.prev_statement() };
        if let Err(e) = m.rewind_to(target) {
            return self.error(e.to_string());
        }
        self.state = if m.ticks == 0 { STATE_IDLE } else { STATE_PAUSED };
        // Si se aterrizó justo después de un breakpoint, su mensaje vuelve a valer.
        let landed = m.pc.checked_sub(1).filter(|_| to_breakpoint && target > 0).and_then(|i| m.program.ops.get(i)).and_then(|op| match &op.kind {
            qr2_lang::OpKind::Breakpoint { msg } => Some(Event::Breakpoint { msg: msg.clone(), line: op.line }),
            _ => None,
        });
        if let Some(ev) = landed {
            self.report(ev);
        }
        self.frame();
        self.perf();
    }

    fn start(&mut self, stop_at_breakpoints: bool, delay: Duration) {
        let Some(m) = self.machine.as_mut() else { return self.error("primero compilá un programa") };
        if m.finished() {
            m.reset();
        }
        self.mode = Mode::Running { stop_at_breakpoints, delay };
        self.state = STATE_RUNNING;
        self.next_tick = Instant::now();
        self.run_started = Instant::now();
        self.run_busy = Duration::ZERO;
        self.run_ops = m.ops_done;
    }

    /// Avanza la ejecución una rebanada de tiempo (o una sentencia en modo animado).
    fn advance(&mut self) {
        let Mode::Running { stop_at_breakpoints, delay } = self.mode else { return };
        let Some(m) = self.machine.as_mut() else {
            self.mode = Mode::Idle;
            return;
        };
        let t0 = Instant::now();
        let result = if delay.is_zero() { m.run_slice(Duration::from_millis(12), true) } else { m.step_statement() };
        let busy = t0.elapsed();
        self.perf_busy += busy;
        self.run_busy += busy;
        let finished = m.finished();
        match result {
            Err(e) => {
                self.mode = Mode::Idle;
                self.state = STATE_PAUSED;
                self.error(e.to_string());
                self.frame();
            }
            Ok(ev) => {
                let is_bp = matches!(ev, Event::Breakpoint { .. });
                if is_bp {
                    self.report(ev);
                }
                if finished {
                    self.mode = Mode::Idle;
                    self.state = STATE_FINISHED;
                    self.report(Event::Finished);
                    self.frame();
                    self.perf();
                } else if is_bp && stop_at_breakpoints {
                    self.mode = Mode::Idle;
                    self.state = STATE_PAUSED;
                    self.frame();
                } else {
                    let interval = FRAME_INTERVAL.max(self.snapshot_cost * 4);
                    if !delay.is_zero() || self.last_frame.elapsed() >= interval {
                        self.frame();
                    }
                    if self.perf_sent.elapsed() >= PERF_INTERVAL {
                        self.perf();
                    }
                    self.next_tick = Instant::now() + delay;
                }
            }
        }
    }

    fn report(&mut self, ev: Event) {
        match ev {
            Event::Breakpoint { msg, line } => self.send(json!({"type": "breakpoint", "line": line, "msg": msg})),
            Event::Finished => {
                let Some(m) = self.machine.as_ref() else { return };
                let cregs: Value = m.program.cregs.iter().map(|r| (r.name.clone(), json!(m.creg(&r.name)))).collect::<serde_json::Map<_, _>>().into();
                let ops = m.ops_done.saturating_sub(self.run_ops);
                self.send(json!({
                    "type": "finished",
                    "elapsed_ms": self.run_started.elapsed().as_secs_f64() * 1e3,
                    "cregs": cregs,
                    "ops": ops,
                    "noise_events": m.noise().map(|_| m.noise_events),
                    "gates_per_s": rate(ops, self.run_busy),
                }));
            }
            _ => {}
        }
    }

    /// Calcula el snapshot y lo emite como frame binario.
    fn frame(&mut self) {
        let Some(m) = self.machine.as_mut() else { return };
        let t0 = Instant::now();
        let snap = m.backend.snapshot(TOP_K);
        self.snapshot_cost = t0.elapsed();
        let meta = FrameMeta {
            backend: m.backend.kind() as u8,
            run_state: self.state,
            pc: m.pc as u32,
            total_ops: m.program.ops.len() as u32,
            line: m.last_line,
            clbits: m.clbits,
            n_clbits: m.program.n_clbits as u16,
        };
        let bytes = encode_frame(&meta, &snap);
        if let Some(udp) = self.udp.as_mut() {
            udp.send_frame(&bytes);
        }
        let _ = self.tx.send(Outgoing::Frame(bytes));
        self.last_frame = Instant::now();
        // Las variables `int` no viajan en el frame binario: van aparte, y sólo si hay.
        if let Some(m) = self.machine.as_ref().filter(|m| !m.program.vars.is_empty()) {
            let values: Vec<Value> = m.program.vars.iter().map(|v| {
                let cells = &m.vars[v.slot as usize..(v.slot + v.len) as usize];
                if v.array { json!({"name": v.name, "values": cells}) } else { json!({"name": v.name, "value": cells[0]}) }
            }).collect();
            self.send(json!({"type": "vars", "vars": values}));
        }
    }

    /// Telemetría física del motor: memoria real, compuertas/s y ancho de
    /// banda efectivo (bytes de estado barridos por segundo). Con fusión y
    /// cache-blocking el GB/s *efectivo* supera al de la DRAM: varias
    /// compuertas viajan en una sola pasada por la memoria.
    fn perf(&mut self) {
        let Some(m) = self.machine.as_ref() else { return };
        let ops = m.ops_done.saturating_sub(self.perf_ops);
        let memory = m.backend.memory_bytes();
        let gates_per_s = rate(ops, self.perf_busy);
        let kind = m.backend.kind();
        // El híbrido reserva dos statevectors, pero cada compuerta barre uno.
        let state_bytes = if kind == BackendKind::HybridOracle { 8usize << m.program.n_qubits } else { memory };
        let gb_per_s = match gates_per_s {
            Some(g) if is_dense(kind) => Some(g * state_bytes as f64 / 1e9),
            _ => None,
        };
        self.perf_ops = m.ops_done;
        self.perf_busy = Duration::ZERO;
        self.perf_sent = Instant::now();
        self.send(json!({"type": "perf", "memory_bytes": memory, "gates_per_s": gates_per_s, "gb_per_s": gb_per_s}));
    }
}

/// Operaciones por segundo de cómputo puro (`None` si la ventana es demasiado corta para medir).
fn rate(ops: u64, busy: Duration) -> Option<f64> {
    (ops > 0 && busy > Duration::from_micros(20)).then(|| ops as f64 / busy.as_secs_f64())
}

/// Supuestos del estimador: los pedidos, o los de la literatura si faltan.
pub fn assumptions(error_rate: Option<f64>, budget: Option<f64>) -> qr2_lang::resources::Assumptions {
    let base = qr2_lang::resources::Assumptions::default();
    qr2_lang::resources::Assumptions {
        physical_error_rate: error_rate.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(base.physical_error_rate),
        error_budget: budget.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(base.error_budget),
        ..base
    }
}

/// La estimación de recursos como JSON (lo usan el IDE y la línea de comandos).
pub fn estimate_json(e: &qr2_lang::resources::Estimate) -> Value {
    let c = &e.census;
    json!({
        "census": {
            "logical_qubits": c.logical_qubits, "multi_control_ancillas": c.multi_control_ancillas,
            "clifford_1q": c.clifford_1q, "clifford_2q": c.clifford_2q, "t_gates": c.t_gates,
            "toffolis": c.toffolis, "rotations": c.rotations, "measurements": c.measurements, "depth": c.depth, "dynamic": c.dynamic,
        },
        "assumptions": {
            "physical_error_rate": e.assumptions.physical_error_rate, "error_budget": e.assumptions.error_budget,
            "cycle_seconds": e.assumptions.cycle_seconds, "code": "surface code, 15-to-1 distillation, one factory",
        },
        "t_per_rotation": e.t_per_rotation,
        "t_count": e.t_count,
        "feasible": e.feasible,
        "code_distance": e.code_distance,
        "distillation_levels": e.distillation_levels,
        "physical_qubits_data": e.physical_qubits_data,
        "physical_qubits_factory": e.physical_qubits_factory,
        "physical_qubits": e.physical_qubits,
        "runtime_seconds": e.runtime_seconds,
    })
}

/// Sentencia (`group`) de cada operación del bytecode, comprimida por rachas
/// `[grupo, cuántas, grupo, cuántas, …]`: con eso el IDE sabe qué parte del
/// diagrama corresponde al contador de programa.
fn group_runs(p: &Program) -> Vec<u32> {
    let mut runs: Vec<u32> = Vec::new();
    for op in &p.ops {
        match runs.len() {
            n if n >= 2 && runs[n - 2] == op.group => runs[n - 1] += 1,
            _ => runs.extend([op.group, 1]),
        }
    }
    runs
}

fn compiled_event(p: &Program, backend: &str, memory_bytes: usize, compile_ms: f64) -> Value {
    json!({
        "circuit": {
            "total": p.stats.hir_ops,
            "dynamic": p.ops.iter().any(|o| o.is_classical()),
            "items": p.circuit.iter().map(|i| json!({
                "k": i.kind, "l": i.label, "t": i.targets, "c": i.controls, "m": i.clbit, "if": i.cond, "ln": i.line, "g": i.group,
            })).collect::<Vec<_>>(),
            "groups": group_runs(p),
        },
        "type": "compiled",
        "ok": true,
        "backend": backend,
        "qubits": p.qubit_labels(),
        "qregs": p.qregs.iter().map(|r| json!({"name": r.name, "start": r.start, "size": r.size, "ancilla": r.ancilla})).collect::<Vec<_>>(),
        "cregs": p.cregs.iter().map(|r| json!({"name": r.name, "start": r.start, "size": r.size})).collect::<Vec<_>>(),
        "memory_bytes": memory_bytes,
        "compile_ms": compile_ms,
        "stats": {
            "hir_ops": p.stats.hir_ops,
            "lowered_ops": p.stats.lowered_ops,
            "final_ops": p.stats.final_ops,
            "fused_1q": p.stats.fused_1q,
            "fused_2q": p.stats.fused_2q,
            "cancelled": p.stats.cancelled,
            "fused_inputs": p.stats.fused_inputs,
            "fused_blocks": p.stats.fused_blocks,
            "depth": p.stats.depth,
        },
        "params": p.params.iter().map(|x| json!({"name": x.name, "default": x.default, "value": x.value, "line": x.line})).collect::<Vec<_>>(),
        "ui": p.ui.iter().map(|u| json!({"name": u.name, "html": u.html, "file": u.file, "line": u.line})).collect::<Vec<_>>(),
    })
}
