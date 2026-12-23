//! Debugging session: one per WebSocket connection, on its own OS thread.
//!
//! Simulation is heavy, blocking computation (rayon), so it does **not** run
//! on the async runtime: the WebSocket handler only forwards messages over
//! channels and this thread does the work. The loop alternates between serving
//! commands and advancing the machine in slices of ~12 ms, emitting telemetry at ≤ 30 FPS.
//!
//! * Control (client → server, and server → client events): text JSON.
//! * Telemetry (server → client): binary frames (`qr2_engine::telemetry`).

use qr2_engine::rng::Rng64;
use qr2_engine::telemetry::{encode_frame, FrameMeta, TelemetrySink, UdpSink};
use qr2_engine::{create_backend, estimate_bytes, BackendKind, EngineConfig, Event, Machine};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, Program};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::Sender;

pub enum Outgoing {
    Json(String),
    Frame(Vec<u8>),
}

/// Engine and compiler parameters the UI can change on the fly:
/// they travel in every `compile`, so nothing has to be restarted.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    /// Gate Fusion level: `off`, `1q`, `2q`, `4q` (cones of 3–4 qubits). Empty = the backend's.
    pub fusion: String,
    /// Fuse across statements (more compression, but "Step" loses granularity).
    pub fusion_global: bool,
    /// Cache-blocking tile: `auto`, `4mb`, `16mb`, `off`.
    pub tile: String,
    /// MPS / CAMPS: maximum bond dimension (0 = 64).
    pub chi_max: usize,
    /// MPS / CAMPS: SVD truncation threshold (0 = 1e-12).
    pub svd_cutoff: f64,
    /// MPS: absorb the Cliffords into a tableau (CAMPS mode).
    pub camps: bool,
    /// RAM limit in GB (0 = 75 % of physical RAM).
    pub ram_guard_gb: f64,
    /// Noise: probability of an error after a 1-qubit gate, after a gate
    /// on 2 or more, and when reading out a measurement (0 = ideal).
    pub noise_1q: f64,
    pub noise_2q: f64,
    pub noise_readout: f64,
    /// Amplitude damping: probability that a qubit in |1> decays during a gate.
    pub noise_damping: f64,
}

/// The requested noise model, or `None` if the simulation is ideal.
pub fn noise_model(settings: &EngineSettings) -> Option<qr2_engine::NoiseModel> {
    let p = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let n = qr2_engine::NoiseModel { p1: p(settings.noise_1q), p2: p(settings.noise_2q), readout: p(settings.noise_readout), damping: p(settings.noise_damping) };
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
        /// Values injected for the program's `param`s.
        #[serde(default)]
        params: BTreeMap<String, f64>,
        /// Panel files edited in the IDE (path → HTML): they override the ones on
        /// disk, so a form can be tweaked and seen without restarting.
        #[serde(default)]
        assets: BTreeMap<String, String>,
    },
    Run {
        #[serde(default)]
        delay_ms: u64,
    },
    Step,
    /// Backward debugger: undoes the last statement.
    StepBack,
    /// Backward debugger: returns to the previous breakpoint.
    PrevBreakpoint,
    NextBreakpoint,
    Pause,
    Reset,
    Collapse {
        qubit: usize,
    },
    /// Translates the program to standard OpenQASM 3 (does not touch the current machine):
    /// readable, or gate by gate for other tools and devices. With `qr2`, an OpenQASM
    /// program is written in `.qr2` instead.
    Export {
        source: String,
        #[serde(default)]
        hardware: bool,
        #[serde(default)]
        qr2: bool,
        #[serde(default)]
        params: BTreeMap<String, f64>,
        #[serde(default)]
        assets: BTreeMap<String, String>,
    },
    /// Estimates the fault-tolerant computer that would be needed (does not touch the current machine).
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
    /// Many shots of the compiled program in one go: returns the
    /// histogram of classical results (see `qr2_engine::shots`).
    Shots {
        #[serde(default)]
        id: Value,
        count: u64,
    },
    /// Generic classical function (`qr2_crypto::calls`), requested by a `ui` panel.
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

/// Limits for the panel HTML files the editor sends in a `compile`.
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

/// Effective backend: `mps` with the CAMPS switch on is `Camps`.
pub fn resolve_backend(name: &str, settings: &EngineSettings) -> Option<BackendKind> {
    match parse_backend(name)? {
        BackendKind::Mps if settings.camps => Some(BackendKind::Camps),
        kind => Some(kind),
    }
}

/// Does the backend store `2^n` amplitudes? (to report bandwidth in GB/s)
fn is_dense(kind: BackendKind) -> bool {
    matches!(kind, BackendKind::ExactSoa | BackendKind::HybridOracle | BackendKind::Metal | BackendKind::BlockFp16)
}

pub fn compile_options(kind: BackendKind, settings: &EngineSettings) -> CompileOptions {
    let mut o = match kind {
        // The hard limits are those of each backend; the real limit is set by the RAM Guard.
        BackendKind::ExactSoa => CompileOptions { max_qubits: 34, fuse_max_qubits: 4, ..CompileOptions::exact() },
        BackendKind::BlockFp16 => CompileOptions { max_qubits: 35, fuse_max_qubits: 4, ..CompileOptions::exact() },
        BackendKind::Metal => CompileOptions { max_qubits: 30, fuse_max_qubits: 4, ..CompileOptions::exact() },
        BackendKind::HybridOracle => CompileOptions { max_qubits: 33, fuse_max_qubits: 4, ..CompileOptions::hybrid() },
        BackendKind::Mps => CompileOptions::mps(),
        BackendKind::Camps => CompileOptions::camps(),
        BackendKind::Clifford => CompileOptions::clifford(),
    };
    // Tableau and CAMPS need to see every gate unfused to recognize Cliffords.
    if matches!(kind, BackendKind::Camps | BackendKind::Clifford) {
        return o;
    }
    // With noise, every gate written is a physical gate: if they were
    // fused (or cancelled), places where errors occur would disappear.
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
        // One buffer per thread, and all of them must fit in the L2 cache: 2^16
        // amplitudes × 8 B = 512 KB (the default), 2^19 = 4 MB, 2^21 = 16 MB.
        tile_bits: match settings.tile.as_str() {
            "off" => 0,
            "4mb" => 19,
            "16mb" => 21,
            _ => defaults.tile_bits,
        },
        camps: settings.camps,
    }
}

pub struct Session {
    tx: Sender<Outgoing>,
    /// The page was closed: what is still waiting to be done has no reader.
    pub gone: Arc<AtomicBool>,
    machine: Option<Machine>,
    /// What the current machine was created with: `shots` needs it to create more like it.
    shots_ctx: Option<(BackendKind, EngineConfig, Option<qr2_engine::NoiseModel>, u64)>,
    /// Commands that arrived while many runs were being computed.
    inbox: VecDeque<String>,
    mode: Mode,
    state: u8,
    next_tick: Instant,
    last_frame: Instant,
    /// How long the last snapshot took: telemetry is spaced out so as not to
    /// use more than ~20% of the compute time.
    snapshot_cost: Duration,
    run_started: Instant,
    rng: Rng64,
    udp: Option<UdpSink>,
    /// Performance measurement window: pure compute time and ops at the start.
    perf_busy: Duration,
    perf_ops: u64,
    perf_sent: Instant,
    /// Totals for the whole run (for the average in the `finished` event).
    run_busy: Duration,
    run_ops: u64,
    /// The current run advances with `Step`: its time is what the steps took.
    stepped: bool,
}

impl Session {
    pub fn new(tx: Sender<Outgoing>) -> Self {
        // Phase 2: if OXID_UDP_SINK=ip:port is set, every frame is duplicated
        // over raw UDP (ESP32 + LEDs) without touching anything else.
        let udp = std::env::var("OXID_UDP_SINK").ok().and_then(|addr| UdpSink::connect(&addr).ok());
        let now = Instant::now();
        Session {
            tx,
            gone: Arc::default(),
            machine: None,
            shots_ctx: None,
            inbox: VecDeque::new(),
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
            stepped: false,
        }
    }

    fn send(&self, v: Value) {
        let _ = self.tx.blocking_send(Outgoing::Json(v.to_string()));
    }
    fn error(&self, msg: impl Into<String>) {
        self.send(json!({"type": "error", "msg": msg.into()}));
    }

    /// Main loop of the session thread. It ends when the WebSocket is closed.
    pub fn run(mut self, rx: Receiver<String>) {
        loop {
            let msg = match self.mode {
                _ if !self.inbox.is_empty() => self.inbox.pop_front(),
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
            if self.gone.load(Ordering::Relaxed) {
                return;
            }
            match msg {
                Some(text) => match serde_json::from_str::<Command>(&text) {
                    Ok(cmd) => {
                        let compiling = matches!(cmd, Command::Compile { .. });
                        self.guarded(compiling, |s| s.handle(cmd, &rx));
                    }
                    Err(e) => self.error(format!("invalid command: {e}")),
                },
                None => self.guarded(false, Self::advance),
            }
        }
    }

    /// A mistake of the simulator must not close the session: the machine is
    /// dropped (its state may be half done) and the user can compile again.
    fn guarded(&mut self, compiling: bool, work: impl FnOnce(&mut Self)) {
        if std::panic::catch_unwind(AssertUnwindSafe(|| work(self))).is_err() {
            self.mode = Mode::Idle;
            self.machine = None;
            self.shots_ctx = None;
            let msg = "the simulator failed: this is a bug, please report it with the program. Compile to continue";
            // Every `compile` is answered by a `compiled`.
            self.send(if compiling { json!({"type": "compiled", "ok": false, "error": {"line": 1, "col": 1, "msg": msg}}) } else { json!({"type": "error", "msg": msg, "lost": true}) });
        }
    }

    fn handle(&mut self, cmd: Command, rx: &Receiver<String>) {
        match cmd {
            Command::Shots { id, count } => self.shots(id, count, rx),
            Command::Compile { source, backend, engine, params, assets } => self.compile(&source, &backend, &engine, params, &assets),
            Command::Run { delay_ms } => self.start(false, Duration::from_millis(delay_ms.min(2000))),
            Command::NextBreakpoint => self.start(true, Duration::ZERO),
            Command::Step => {
                self.mode = Mode::Idle;
                let Some(m) = self.machine.as_mut() else { return self.error("compile a program first") };
                if m.ticks == 0 {
                    self.run_busy = Duration::ZERO;
                    self.run_ops = m.ops_done;
                }
                let already = m.finished();
                let t0 = Instant::now();
                let result = qr2_engine::sized_for(m.program.n_qubits, || m.step_statement());
                let busy = t0.elapsed();
                self.perf_busy += busy;
                self.run_busy += busy;
                self.stepped = true;
                let finished = m.finished();
                match result {
                    Ok(ev) => {
                        self.state = if finished { STATE_FINISHED } else { STATE_PAUSED };
                        // The end of a run is told once, even if its last statement is a breakpoint.
                        if ev != Event::Finished {
                            self.report(ev);
                        }
                        if finished && !already {
                            self.report(Event::Finished);
                        }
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
                // Manual collapse: a real projective measurement on the state
                // (Born rule), not a visual effect.
                match m.measure(qubit, false) {
                    Ok(outcome) => {
                        self.send(json!({"type": "collapsed", "qubit": qubit, "outcome": outcome}));
                        self.frame();
                    }
                    Err(e) => self.error(e.to_string()),
                }
            }
            Command::Export { source, hardware, qr2, params, assets } => {
                let params: Vec<(String, f64)> = params.into_iter().collect();
                let load = |path: &str| assets.get(path).cloned().or_else(|| crate::examples::panel_asset(path));
                let env = CompileEnv { params: &params, assets: Some(&load) };
                let done = if qr2 { qr2_lang::export_qr2(&source, env).map(|r| r.text) } else if hardware { qr2_lang::export_qasm(&source, env) } else { qr2_lang::export_readable(&source, env).map(|r| r.text) };
                match done {
                    Ok(text) => self.send(json!({"type": "exported", "ok": true, "format": if qr2 { "qr2" } else { "qasm3" }, "hardware": hardware, "text": text})),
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
            Command::Call { id, name, args } => {
                // The server does not interpret the request: it dispatches it by name.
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
        if edited.len() > MAX_EDITED_ASSETS || edited.values().any(|html| html.len() > MAX_ASSET_BYTES) {
            return self.send(fail(1, 1, "too many edited panel files, or one of them is too large".into(), Value::Null));
        }
        // First what was edited in the IDE; otherwise, the embedded file or the one on disk.
        let load = |path: &str| edited.get(path).cloned().or_else(|| crate::examples::panel_asset(path));
        let params: Vec<(String, f64)> = params.into_iter().collect();
        let env = CompileEnv { params: &params, assets: Some(&load) };
        let guard = if settings.ram_guard_gb > 0.0 { (settings.ram_guard_gb * (1u64 << 30) as f64) as u64 } else { crate::system::default_guard_bytes() };
        let auto = (backend == "auto").then(|| crate::auto::choose(source, env, settings, guard, true));
        // `auto` tells `mps` from `camps` by itself: the switch of the panel is for people.
        let settings = &EngineSettings { camps: settings.camps && auto.is_none(), ..settings.clone() };
        let backend = auto.as_ref().map_or(backend, |c| c.backend);
        let Some(kind) = resolve_backend(backend, settings) else { return self.send(fail(1, 1, format!("unknown backend `{backend}`"), Value::Null)) };
        let t0 = Instant::now();
        let options = compile_options(kind, settings);
        let program = match compile_with(source, &options, env) {
            Ok(p) => Arc::new(p),
            Err(d) => {
                self.machine = None;
                return self.send(fail(d.line, d.col, d.msg, json!({})));
            }
        };
        let compile_ms = t0.elapsed().as_secs_f64() * 1e3;
        // Release the previous state BEFORE allocating the new one (they can be GBs).
        self.machine = None;

        if let Some(Err(e)) = noise_model(settings).map(|n| n.check_backend(kind)) {
            return self.send(fail(1, 1, e.0, Value::Null));
        }
        // RAM Guard: 2^n × bytes per amplitude, computed before allocating anything.
        let config = engine_config(settings);
        let estimate = estimate_bytes(kind, program.n_qubits, &config);
        let ram = json!({"estimate_bytes": estimate, "guard_bytes": guard});
        if estimate > guard {
            let msg = format!(
                "RAM Guard: {} qubits on this backend need {:.2} GB and the limit is {:.2} GB. \
                 Try Block-FP16 (half the memory), MPS / CAMPS, or raise `Max RAM` in the engine panel.",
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
                if let Some(choice) = &auto {
                    ev["auto"] = choice.json();
                }
                ev["engine"] = json!({
                    "kind": format!("{kind:?}"),
                    "fuse_max_qubits": options.fuse_max_qubits,
                    "fusion_global": options.fusion == Fusion::Global,
                    "tile_bits": config.tile_bits,
                    "chi_max": config.chi_max,
                    "svd_cutoff": config.svd_cutoff,
                    "noise": noise_model(settings).map(|n| json!({"p1": n.p1, "p2": n.p2, "readout": n.readout, "damping": n.damping})),
                });
                self.send(ev);
                self.perf_ops = machine.ops_done;
                self.machine = Some(machine);
                self.shots_ctx = Some((kind, config, noise_model(settings), guard));
                self.state = STATE_IDLE;
                self.frame();
                self.perf();
            }
            Err(e) => self.send(fail(1, 1, e.to_string(), json!({"ram": ram}))),
        }
    }

    /// Many runs in one go, on another thread: `pause`, `reset` or closing the
    /// page stop them. Any other command waits for its turn.
    fn shots(&mut self, id: Value, count: u64, rx: &Receiver<String>) {
        let (Some(m), Some((kind, config, noise, guard))) = (self.machine.as_ref(), self.shots_ctx) else {
            return self.send(json!({"type": "result", "id": id, "ok": false, "error": "there is no compiled program"}));
        };
        if count == 0 || count > 1_000_000 {
            return self.send(json!({"type": "result", "id": id, "ok": false, "error": "`shots` must be between 1 and 1,000,000"}));
        }
        let program = Arc::clone(&m.program);
        let seed = self.rng.next_u64();
        // The runs need at least one state more. If both do not fit in the
        // memory allowed, the one on the screen makes room and starts over.
        let one = estimate_bytes(kind, program.n_qubits, &config);
        let crowded = one.saturating_mul(2) > guard;
        if crowded {
            self.mode = Mode::Idle;
            self.machine = None;
        }
        let budget = if crowded { guard } else { guard - one };
        let t0 = Instant::now();
        let stop = AtomicBool::new(false);
        let outcome = std::thread::scope(|scope| {
            let work = scope.spawn(|| qr2_engine::run_shots_unless(&program, kind, &config, noise, seed, count, 0, budget, &stop));
            // Short waits at first: most requests take less than a millisecond.
            let mut wait = Duration::from_micros(50);
            while !work.is_finished() {
                wait = (wait * 2).min(Duration::from_millis(5));
                match rx.recv_timeout(wait) {
                    Ok(text) => {
                        if matches!(serde_json::from_str(&text), Ok(Command::Pause | Command::Reset)) {
                            stop.store(true, Ordering::Relaxed);
                            // The batches that were waiting stop too.
                            let waiting = std::mem::take(&mut self.inbox);
                            for text in waiting {
                                match serde_json::from_str(&text) {
                                    Ok(Command::Shots { id, .. }) => self.send(json!({"type": "result", "id": id, "ok": false, "error": "stopped"})),
                                    _ => self.inbox.push_back(text),
                                }
                            }
                        }
                        self.inbox.push_back(text);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
            work.join().unwrap_or_else(|_| Err(qr2_engine::EngineError("the simulation failed".into())))
        });
        if crowded {
            match create_backend(kind, program.n_qubits, &config) {
                Ok(b) => {
                    let mut machine = Machine::new(Arc::clone(&program), b, Some(self.rng.next_u64()));
                    machine.set_noise(noise);
                    self.perf_ops = 0;
                    self.machine = Some(machine);
                    self.state = STATE_IDLE;
                    self.frame();
                }
                Err(e) => self.error(e.to_string()),
            }
        }
        match outcome {
            Ok(r) => {
                let mask = own_cregs(&program).flat_map(|c| c.start..c.start + c.size).filter(|b| *b < 64).fold(0u64, |m, b| m | 1 << b);
                let mut counts = BTreeMap::<u64, u64>::new();
                for (bits, n) in &r.counts {
                    *counts.entry(bits & mask).or_default() += n;
                }
                let results: Vec<Value> = counts.iter().map(|(bits, n)| {
                    let cregs: serde_json::Map<String, Value> = own_cregs(&program).map(|c| (c.name.clone(), program.creg_value(&c.name, *bits).map_or(Value::Null, exact))).collect();
                    json!({"cregs": cregs, "count": n})
                }).collect();
                self.send(json!({"type": "result", "id": id, "ok": true, "value": {
                    "shots": count, "strategy": r.strategy, "threads": r.threads, "noise_events": r.noise_events, "fidelity": r.fidelity,
                    "elapsed_ms": t0.elapsed().as_secs_f64() * 1e3, "results": results,
                }}));
            }
            Err(e) => self.send(json!({"type": "result", "id": id, "ok": false, "error": e.to_string()})),
        }
    }

    /// Goes back one statement, or to the previous breakpoint.
    fn rewind(&mut self, to_breakpoint: bool) {
        self.mode = Mode::Idle;
        let Some(m) = self.machine.as_mut() else { return self.error("compile a program first") };
        let target = if to_breakpoint { m.prev_breakpoint() } else { m.prev_statement() };
        if let Err(e) = m.rewind_to(target) {
            return self.error(e.to_string());
        }
        self.state = if m.ticks == 0 { STATE_IDLE } else { STATE_PAUSED };
        // If we landed right after a breakpoint, its message applies again.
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
        let Some(m) = self.machine.as_mut() else { return self.error("compile a program first") };
        if m.finished() {
            m.reset();
        }
        self.mode = Mode::Running { stop_at_breakpoints, delay };
        self.state = STATE_RUNNING;
        self.next_tick = Instant::now();
        self.run_started = Instant::now();
        self.stepped = false;
        self.run_busy = Duration::ZERO;
        self.run_ops = m.ops_done;
    }

    /// Advances execution by one time slice (or one statement in animated mode).
    fn advance(&mut self) {
        let Mode::Running { stop_at_breakpoints, delay } = self.mode else { return };
        let Some(m) = self.machine.as_mut() else {
            self.mode = Mode::Idle;
            return;
        };
        let t0 = Instant::now();
        let result = qr2_engine::sized_for(m.program.n_qubits, || if delay.is_zero() { m.run_slice(Duration::from_millis(12), true) } else { m.step_statement() });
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
                let cregs: Value = own_cregs(&m.program).map(|r| (r.name.clone(), m.creg(&r.name).map_or(Value::Null, exact))).collect::<serde_json::Map<_, _>>().into();
                let ops = m.ops_done.saturating_sub(self.run_ops);
                self.send(json!({
                    "type": "finished",
                    "elapsed_ms": if self.stepped { self.run_busy } else { self.run_started.elapsed() }.as_secs_f64() * 1e3,
                    "cregs": cregs,
                    "ops": ops,
                    "noise_events": m.noise().map(|_| m.noise_events),
                    "gates_per_s": rate(ops, self.run_busy),
                }));
            }
            _ => {}
        }
    }

    /// Computes the snapshot and emits it as a binary frame.
    fn frame(&mut self) {
        let Some(m) = self.machine.as_mut() else { return };
        let t0 = Instant::now();
        // Basis states travel as 64-bit numbers: beyond that they are not listed.
        let snap = m.backend.snapshot(if m.program.n_qubits > 64 { 0 } else { TOP_K });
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
        let _ = self.tx.blocking_send(Outgoing::Frame(bytes));
        self.last_frame = Instant::now();
        // `int` variables do not travel in the binary frame: they go separately, and only if there are any.
        if let Some(m) = self.machine.as_ref().filter(|m| !m.program.vars.is_empty()) {
            let values: Vec<Value> = m.program.vars.iter().map(|v| {
                let cells = &m.vars[v.slot as usize..(v.slot + v.len) as usize];
                if v.array { json!({"name": v.name, "values": cells.iter().map(|c| exact(*c)).collect::<Vec<_>>()}) } else { json!({"name": v.name, "value": exact(cells[0])}) }
            }).collect();
            self.send(json!({"type": "vars", "vars": values}));
        }
    }

    /// Physical telemetry of the engine: actual memory, gates/s and effective
    /// bandwidth (bytes of state swept per second). With fusion and
    /// cache-blocking the *effective* GB/s exceeds that of the DRAM: several
    /// gates travel in a single pass over memory.
    fn perf(&mut self) {
        let Some(m) = self.machine.as_ref() else { return };
        let ops = m.ops_done.saturating_sub(self.perf_ops);
        let memory = m.backend.memory_bytes();
        let gates_per_s = rate(ops, self.perf_busy);
        let kind = m.backend.kind();
        // The hybrid backend also reserves room for its arithmetic, which gates do not touch.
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

/// An integer for JavaScript, which only has 53 exact bits: the ones that do
/// not fit travel as text.
pub(crate) fn exact(v: impl Into<i128>) -> Value {
    let v: i128 = v.into();
    match i64::try_from(v) {
        Ok(small) if small.unsigned_abs() < 1 << 53 => json!(small),
        _ => json!(v.to_string()),
    }
}

/// Operations per second of pure compute (`None` if the window is too short to measure).
/// The registers the program declares: `reset` in OpenQASM measures into one more.
fn own_cregs(p: &Program) -> impl Iterator<Item = &qr2_lang::Reg> {
    p.cregs.iter().filter(|c| c.name != "_reset")
}

fn rate(ops: u64, busy: Duration) -> Option<f64> {
    (ops > 0 && busy > Duration::from_micros(20)).then(|| ops as f64 / busy.as_secs_f64())
}

/// Estimator assumptions: the requested ones, or those from the literature if missing.
pub fn assumptions(error_rate: Option<f64>, budget: Option<f64>) -> qr2_lang::resources::Assumptions {
    let base = qr2_lang::resources::Assumptions::default();
    qr2_lang::resources::Assumptions {
        physical_error_rate: error_rate.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(base.physical_error_rate),
        error_budget: budget.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(base.error_budget),
        ..base
    }
}

/// The resource estimate as JSON (used by the IDE and the command line).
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

/// Statement (`group`) of each bytecode operation, run-length encoded
/// `[group, count, group, count, …]`: with it the IDE knows which part of the
/// diagram corresponds to the program counter.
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

/// The program in the other language, with the line of the program that each line
/// comes from: OpenQASM 3 for a `.qr2` program and `.qr2` for an OpenQASM one.
pub fn translate(b: &Value) -> Result<Value, String> {
    /// More than this is nothing to read next to a program.
    const MAX_LINES: usize = 5000;
    let source = b["source"].as_str().unwrap_or("");
    let params: Vec<(String, f64)> = b["params"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect();
    let load = |path: &str| b["assets"][path].as_str().map(str::to_string).or_else(|| crate::examples::panel_asset(path));
    let env = CompileEnv { params: &params, assets: Some(&load) };
    let located = |d: qr2_lang::Diag| format!("line {}: {}", d.line, d.msg);
    let back = qr2_lang::qasm::is_qasm(source);
    let done = if back { qr2_lang::export_qr2(source, env) } else { qr2_lang::export_readable(source, env) }.map_err(located)?;
    if done.lines.len() > MAX_LINES {
        let why = done.text.lines().find_map(|l| l.strip_prefix("// Written gate by gate: ")).unwrap_or("it is too long");
        return Err(format!("not shown, it would take {} lines ({})", done.lines.len(), why.trim_end_matches('.')));
    }
    Ok(json!({"text": done.text, "lines": done.lines, "language": if back { "qr2" } else { "qasm3" }}))
}

/// What each instruction of an OpenQASM program does: `[line, column, line, column, text]`,
/// the first two where it starts and the others where it ends (included).
pub fn explain(b: &Value) -> Result<Value, String> {
    /// A program written gate by gate says nothing new after this.
    const MAX_NOTES: usize = 20_000;
    let notes = qr2_lang::explain::explain(b["source"].as_str().unwrap_or(""));
    Ok(notes.iter().take(MAX_NOTES).map(|n| json!([n.from.line, n.from.col, n.to.line, n.to.col, n.text])).collect())
}
