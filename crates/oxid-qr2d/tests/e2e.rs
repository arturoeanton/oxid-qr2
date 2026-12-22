//! Tests de punta a punta: lecciones precargadas, protocolo de sesión y el
//! ataque de Shor manejado **como lo hace un panel `ui`**: inyectando `param`
//! en la lección y llamando por nombre a las funciones clásicas genéricas.

use oxid_qr2d::examples;
use oxid_qr2d::session::{compile_options, engine_config, parse_backend, resolve_backend, EngineSettings, Outgoing, Session};
use qr2_crypto::calls;
use qr2_engine::rng::Rng64;
use qr2_engine::{create_backend, BackendKind, Event, Machine};
use qr2_lang::{compile_with, CompileEnv, Program};
use serde_json::{json, Value};
use std::sync::Arc;

const CRACKER: &str = "09_rsa_cracker";

fn compile_lesson(id: &str, backend: &str, params: &[(&str, f64)]) -> Arc<Program> {
    let ex = examples::all().into_iter().find(|e| e.id == id).unwrap_or_else(|| panic!("no existe la lección {id}"));
    let settings = EngineSettings::default();
    let kind = resolve_backend(backend, &settings).unwrap();
    let params: Vec<(String, f64)> = params.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let env = CompileEnv { params: &params, assets: Some(&examples::panel_asset) };
    Arc::new(compile_with(&ex.source, &compile_options(kind, &settings), env).unwrap_or_else(|e| panic!("{id}: {e}")))
}

fn machine(program: Arc<Program>, backend: &str, seed: u64) -> Machine {
    let settings = EngineSettings::default();
    let kind = resolve_backend(backend, &settings).unwrap();
    let b = create_backend(kind, program.n_qubits, &engine_config(&settings)).unwrap();
    Machine::new(program, b, Some(seed))
}

fn load(id: &str, backend: &str, seed: u64) -> Machine {
    machine(compile_lesson(id, backend, &[]), backend, seed)
}

/// Without noise the Z stabilizers never complain and the logical 0 survives,
/// although every data qubit on its own comes out at random.
#[test]
fn noiseless_surface_code_keeps_its_logical_zero() {
    for d in [3.0, 5.0] {
        let p = compile_lesson("14b_surface_code", "clifford", &[("d", d)]);
        let cfg = engine_config(&EngineSettings::default());
        let r = qr2_engine::run_shots(&p, BackendKind::Clifford, &cfg, None, 3, 20_000, 0, 1 << 30).unwrap();
        assert_eq!(r.strategy, "frames");
        assert!(r.counts.len() > 16);
        for &bits in r.counts.keys() {
            assert_eq!(p.creg_value("sz", bits), Some(0));
            let first_row = p.creg_value("final", bits).unwrap() & ((1 << d as u32) - 1);
            assert_eq!(first_row.count_ones() % 2, 0);
        }
    }
}

#[test]
fn todas_las_lecciones_compilan_y_corren_en_su_backend() {
    let all = examples::all();
    assert!(all.len() >= 10, "se esperaban al menos 10 lecciones, hay {}", all.len());
    for ex in &all {
        assert!(!ex.title.is_empty() && ex.card.len() > 40, "{}: falta el encabezado `//! titulo/tarjeta`", ex.id);
        assert!(parse_backend(&ex.backend).is_some(), "{}: backend `{}` desconocido", ex.id, ex.backend);
        let mut m = load(&ex.id, &ex.backend, 7);
        let mut breakpoints = 0;
        while !m.finished() {
            if let Event::Breakpoint { msg, .. } = m.exec_next().unwrap() {
                assert!(msg.len() > 20, "{}: breakpoint sin explicación", ex.id);
                breakpoints += 1;
            }
        }
        // Las lecciones-formulario se manejan desde su panel; las demás, con breakpoints.
        assert!(breakpoints >= 3 || !m.program.ui.is_empty(), "{}: sólo {breakpoints} breakpoints", ex.id);
        let norm = m.backend.norm_sqr();
        assert!((norm - 1.0).abs() < 1e-4, "{}: norma² = {norm}", ex.id);
        // El frame de telemetría debe poder generarse en cualquier punto.
        let snap = m.backend.snapshot(16);
        assert_eq!(snap.qubits.len(), m.program.n_qubits);
    }
}

#[test]
fn leccion_1_interferencia() {
    // H·Z·H|0> = |1> siempre; después H·S·H da 50/50.
    let mut m = load("01_superposition_and_phase", "exact", 3);
    m.run_to_end().unwrap();
    assert_eq!(m.clbits, 1);
    assert!((m.backend.prob_one(0) - 0.5).abs() < 1e-6);
}

#[test]
fn leccion_4_grover_encuentra_el_secreto() {
    // En todos los backends densos (CPU, FP16 comprimido y GPU si hay).
    let mut backends = vec!["exact", "fp16"];
    if qr2_engine::metal_available() {
        backends.push("metal");
    }
    for backend in backends {
        let mut hits = 0;
        for seed in 0..20 {
            let mut m = load("04_grover_search", backend, seed);
            m.run_to_end().unwrap();
            hits += (m.creg("c") == Some(42)) as u32;
        }
        assert!(hits >= 19, "{backend}: Grover acertó {hits}/20 (esperado ~99.7%)");
    }
    // Y también descompuesto a compuertas de 2 qubits sobre MPS y CAMPS.
    for backend in ["mps", "camps"] {
        let mut m = load("04_grover_search", backend, 1);
        while !matches!(m.program.ops[m.pc].kind, qr2_lang::OpKind::Measure { .. }) {
            m.exec_next().unwrap();
        }
        let top = m.backend.snapshot(1).top[0];
        assert_eq!(top.index, 42, "{backend}");
        assert!(top.prob > 0.99, "{backend}: P = {}", top.prob);
    }
}

#[test]
fn leccion_5_qft_picos_en_multiplos_de_32() {
    let mut m = load("05_qft_waves_of_colour", "exact", 5);
    m.run_to_end().unwrap();
    assert_eq!(m.creg("c").unwrap() % 32, 0);
}

#[test]
fn leccion_6b_clifford_ghz() {
    for seed in 0..4 {
        let mut m = load("06b_clifford_200_qubits", "clifford", seed);
        assert_eq!(m.program.n_qubits, 200);
        m.run_to_end().unwrap();
        let v = m.creg("extremos").unwrap();
        assert!(v == 0 || v == 3, "los extremos del GHZ deben coincidir: {v}");
    }
    // La misma lección corre en CAMPS: todo es Clifford, el MPS queda en χ = 1.
    let mut m = load("06b_clifford_200_qubits", "camps", 1);
    m.run_to_end().unwrap();
    assert!(m.backend.snapshot(0).bonds.iter().all(|b| b.chi == 1));
}

#[test]
fn leccion_7_shor_n15_compuertas_puras_y_oraculo() {
    for backend in ["exact", "hybrid"] {
        for seed in 0..6 {
            let mut m = load("07_shor_n15_pure_gates", backend, seed);
            assert_eq!(m.program.n_qubits, if backend == "exact" { 18 } else { 12 });
            m.run_to_end().unwrap();
            let y = m.creg("y").unwrap();
            assert_eq!(y % 64, 0, "{backend}: y = {y} no es múltiplo de 2^m/r = 64");
        }
    }
}

#[test]
fn leccion_8_hola_formulario_inyecta_el_angulo() {
    let p = compile_lesson("08_hello_form", "exact", &[]);
    assert_eq!((p.params.len(), p.params[0].name.as_str(), p.params[0].value), (1, "theta", 1.0));
    assert!(p.ui.len() == 1 && p.ui[0].html.contains("qr2.setParams"), "el panel inline debe estar en el programa");
    // θ = π ⇒ Ry(π)|0> = |1>: siempre 1. θ = 0 ⇒ siempre 0.
    for (theta, expected) in [(std::f64::consts::PI, 1), (0.0, 0)] {
        let p = compile_lesson("08_hello_form", "exact", &[("theta", theta)]);
        for seed in 0..5 {
            let mut m = machine(Arc::clone(&p), "exact", seed);
            m.run_to_end().unwrap();
            assert_eq!(m.creg("c"), Some(expected));
        }
    }
}

// ---------------------------------------------------------------------------
// El cracker, manejado igual que su panel HTML
// ---------------------------------------------------------------------------

fn call(rng: &mut Rng64, name: &str, args: Value) -> Value {
    calls::call(name, args.as_array().unwrap(), &mut || rng.next_u64()).unwrap_or_else(|e| panic!("{name}{args}: {e}"))
}

/// El mismo lazo que ejecuta el JavaScript del panel: elegir base → inyectar
/// `param` → compilar → correr → post-procesar con funciones genéricas.
/// Devuelve `(p, q, qubits, intentos_fallidos)`.
fn shor_como_el_panel(n: u64, seed: u64) -> (u64, u64, usize, Vec<String>) {
    shor_con_leccion(CRACKER, n, seed)
}

fn shor_con_leccion(lesson: &str, n: u64, seed: u64) -> (u64, u64, usize, Vec<String>) {
    let mut rng = Rng64::new(seed);
    let mut failures = Vec::new();
    for _ in 0..12 {
        let a = call(&mut rng, "random_coprime", json!([n])).as_u64().unwrap();
        let mut params = vec![("N", n as f64), ("a", a as f64)];
        if lesson == CRACKER {
            params.push(("didactico", 0.0));
        }
        let program = compile_lesson(lesson, "hybrid", &params);
        let m_bits = program.cregs.iter().find(|c| c.name == "fase").unwrap().size;
        let mut machine = machine(Arc::clone(&program), "hybrid", rng.next_u64());
        for _ in 0..24 {
            machine.reset();
            machine.run_to_end().unwrap();
            let y = machine.creg("fase").unwrap();
            let attempt = call(&mut rng, "period_from_phase", json!([y, m_bits, a, n]));
            let Some(r) = attempt["period"].as_u64() else {
                failures.push(format!("a={a} y={y}: sin período"));
                continue;
            };
            let f = call(&mut rng, "factors_from_period", json!([a, r, n]));
            if f["ok"] == json!(true) {
                return (f["p"].as_u64().unwrap(), f["q"].as_u64().unwrap(), program.n_qubits, failures);
            }
            failures.push(format!("a={a} r={r}: {}", f["reason"].as_str().unwrap()));
            break; // período impar o raíz trivial: otra base
        }
    }
    panic!("N = {n}: sin factores tras 12 bases ({failures:?})");
}

#[test]
fn cracker_factoriza_n15_inyectando_parametros() {
    for seed in 0..6 {
        let (p, q, qubits, _) = shor_como_el_panel(15, seed);
        assert_eq!((p, q, qubits), (3, 5, 5), "semilla {seed}");
    }
    // Con los valores por defecto la lección es N = 15, a = 7 y trae breakpoints.
    let p = compile_lesson(CRACKER, "hybrid", &[]);
    assert_eq!(p.params.iter().map(|x| (x.name.as_str(), x.value)).collect::<Vec<_>>(), [("N", 15.0), ("a", 7.0), ("didactico", 1.0)]);
    assert_eq!(p.ui.len(), 1, "el panel viene del archivo .html declarado con `ui`");
    assert!(p.ui[0].html.contains("qr2.call('factors_from_period'"));
}

#[test]
fn cracker_factoriza_claves_de_8_a_16_bits() {
    for (p, q, seed) in [(11u64, 13u64, 1u64), (23, 29, 2), (43, 59, 11), (227, 229, 21), (211, 307, 22)] {
        let n = p * q;
        let (fp, fq, qubits, _) = shor_como_el_panel(n, seed);
        assert_eq!((fp, fq), (p, q), "N = {n}");
        assert_eq!(qubits as u32, 64 - n.leading_zeros() + 1, "n + 1 qubits con QFT semiclásica");
    }
}

#[test]
fn cracker_ataque_completo_descifra_el_mensaje() {
    // Lo que hace el botón «Romper con Shor», de punta a punta, para 12 y 16 bits.
    for (bits, seed) in [(12u64, 5u64), (16, 6)] {
        let mut rng = Rng64::new(seed);
        let key = call(&mut rng, "rsa_keygen", json!([bits]));
        let (n, e) = (key["n"].as_u64().unwrap(), key["e"].as_u64().unwrap());
        let cipher = call(&mut rng, "rsa_encrypt", json!([n, e, "QR2"]));
        // El atacante sólo tiene (N, e) y el cifrado.
        let (p, q, _, _) = shor_como_el_panel(n, seed + 100);
        assert_eq!(p * q, n);
        let private = call(&mut rng, "rsa_private_key", json!([p, q, e]));
        assert_eq!(call(&mut rng, "rsa_decrypt", json!([n, private["d"], cipher])), json!("QR2"), "decrypt(encrypt(\"QR2\")) con RSA-{bits}");
    }
}

#[test]
fn leccion_12_openqasm_teleporta_y_se_puede_exportar() {
    // La lección está en OpenQASM 3: mismo pipeline, y `ok` da 0 con cualquier theta.
    let ex = examples::all().into_iter().find(|e| e.id == "12_openqasm_common_language").unwrap();
    assert_eq!(ex.file, "12_openqasm_common_language.qasm");
    for (seed, theta) in [(1u64, 0.3), (2, 1.7), (3, 2.9)] {
        let p = compile_lesson(&ex.id, "exact", &[("theta", theta)]);
        assert_eq!(p.params[0].name, "theta");
        let mut m = machine(p, "exact", seed);
        m.run_to_end().unwrap();
        assert_eq!(m.creg("ok"), Some(0), "theta = {theta}");
    }
    // Sesión: `export` devuelve OpenQASM 3 que vuelve a compilar; un error trae línea y columna.
    let mut c = Client::new();
    let cracker = examples::all().into_iter().find(|e| e.id == CRACKER).unwrap().source;
    c.send(json!({"cmd": "export", "source": cracker, "params": {"N": 15, "a": 7, "didactico": 0}}));
    let ev = c.wait("exported");
    let text = ev["text"].as_str().unwrap_or_else(|| panic!("{ev}"));
    assert!(text.starts_with("OPENQASM 3.0;") && text.contains("// @qr2 ui cracker \"09_rsa_cracker.html\"") && !text.contains("mod_mul"));
    c.send(json!({"cmd": "compile", "source": text, "backend": "exact"}));
    let again = c.wait("compiled");
    assert_eq!(again["ok"], json!(true), "{again}");
    assert_eq!(again["ui"][0]["name"], json!("cracker"));
    c.send(json!({"cmd": "export", "source": "OPENQASM 3.0;\nqubit q;\nwhile (true) { x q; }"}));
    assert_eq!(c.wait("exported")["error"]["line"], json!(3));
}

#[test]
fn linea_de_comandos_exporta_y_ejecuta() {
    let dir = std::env::temp_dir().join(format!("oxid-qr2-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ghz.qr2");
    std::fs::write(&file, "param n = 3; qreg q[n]; creg c[n]; h q[0]; for i in 1..n { cnot q[0], q[i]; } measure q -> c;").unwrap();
    let path = file.to_string_lossy().to_string();
    let args = |extra: &[&str]| std::iter::once(path.clone()).chain(extra.iter().map(|s| s.to_string())).collect::<Vec<_>>();
    let qasm = oxid_qr2d::cli::run("export", &args(&["--param", "n=4"])).unwrap();
    assert!(qasm.contains("qubit[4] q;") && qasm.contains("cx q[0], q[3];"), "{qasm}");
    // GHZ: sólo salen 000…0 y 111…1.
    let out: Value = serde_json::from_str(&oxid_qr2d::cli::run("run", &args(&["--shots", "200", "--seed", "5"])).unwrap()).unwrap();
    let counts = out["counts"].as_object().unwrap();
    assert!(counts.keys().all(|k| k == "0" || k == "7") && counts.len() == 2, "{out}");
    let out: Value = serde_json::from_str(&oxid_qr2d::cli::run("run", &args(&["--amplitudes"])).unwrap()).unwrap();
    assert_eq!(out["amplitudes"].as_array().unwrap().len(), 8);
    // Recursos: un GHZ es Clifford puro, no necesita ni una T.
    let est: Value = serde_json::from_str(&oxid_qr2d::cli::run("estimate", &args(&["--error-rate", "1e-4"])).unwrap()).unwrap();
    assert_eq!((est["t_count"].clone(), est["census"]["clifford_2q"].clone(), est["census"]["logical_qubits"].clone()), (json!(0), json!(2), json!(3)));
    assert_eq!(est["assumptions"]["physical_error_rate"], json!(1e-4));
    assert!(est["physical_qubits"].as_f64().unwrap() > 50.0 && est["feasible"] == json!(true));
    // Errores: con archivo, línea y columna.
    std::fs::write(&file, "qreg q[1];\n  zz q[0];").unwrap();
    let err = oxid_qr2d::cli::run("run", &args(&[])).unwrap_err();
    assert!(err.contains("ghz.qr2:2:3:"), "{err}");
    assert!(oxid_qr2d::cli::run("run", &args(&["--backend", "nada"])).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn boveda_rompe_una_clave_de_18_bits_y_descifra() {
    // Lección 11: el mismo ataque sobre claves más grandes (acá 18 bits para que el test sea rápido).
    let mut rng = Rng64::new(42);
    let key = call(&mut rng, "rsa_keygen", json!([18]));
    let (n, e) = (key["n"].as_u64().unwrap(), key["e"].as_u64().unwrap());
    let cipher = call(&mut rng, "rsa_encrypt", json!([n, e, "ORO"]));
    let (p, q, qubits, _) = shor_con_leccion("11_rsa_vault", n, 7);
    assert_eq!((p * q, qubits), (n, 19));
    let private = call(&mut rng, "rsa_private_key", json!([p, q, e]));
    assert_eq!(call(&mut rng, "rsa_decrypt", json!([n, private["d"], cipher])), json!("ORO"));
    // El catálogo genera claves de hasta 26 bits: el tope en que 2n bits de fase siguen siendo exactos.
    assert_eq!(call(&mut rng, "rsa_keygen", json!([26]))["n"].as_u64().unwrap().leading_zeros(), 64 - 26);
}

#[test]
fn cracker_reporta_los_intentos_fallidos_con_su_motivo() {
    // N = 21, a = 20 ≡ −1: período 2 y a^(r/2) ≡ −1 ⇒ raíz trivial. a = 4: período 3, impar.
    let mut rng = Rng64::new(1);
    assert_eq!(call(&mut rng, "factors_from_period", json!([20, 2, 21]))["reason"], json!("trivial_root"));
    assert_eq!(call(&mut rng, "multiplicative_order", json!([4, 21])), json!(3));
    assert_eq!(call(&mut rng, "factors_from_period", json!([4, 3, 21]))["reason"], json!("odd_period"));
    // Y el circuito realmente mide esos períodos cuando se le inyecta esa base.
    let program = compile_lesson(CRACKER, "hybrid", &[("N", 21.0), ("a", 4.0), ("didactico", 0.0)]);
    let mut seen_odd = false;
    for seed in 0..12 {
        let mut m = machine(Arc::clone(&program), "hybrid", seed);
        m.run_to_end().unwrap();
        let at = call(&mut rng, "period_from_phase", json!([m.creg("fase").unwrap(), 10, 4, 21]));
        seen_odd |= at["period"] == json!(3);
    }
    assert!(seen_odd, "con a = 4 el período medido debe ser 3 (impar)");
}

// ---------------------------------------------------------------------------
// Protocolo de sesión (lo que viaja por el WebSocket)
// ---------------------------------------------------------------------------

struct Client {
    tx: std::sync::mpsc::Sender<String>,
    rx: tokio::sync::mpsc::UnboundedReceiver<Outgoing>,
    frames: usize,
}

impl Client {
    fn new() -> Self {
        let (tx, cmd_rx) = std::sync::mpsc::channel::<String>();
        let (out_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || Session::new(out_tx).run(cmd_rx));
        Client { tx, rx, frames: 0 }
    }
    fn send(&self, v: Value) {
        self.tx.send(v.to_string()).unwrap();
    }
    /// Próximo evento JSON del tipo pedido (cuenta los frames binarios que pasan).
    fn wait(&mut self, kind: &str) -> Value {
        loop {
            match self.rx.blocking_recv().expect("la sesión se cerró") {
                Outgoing::Frame(bytes) => {
                    assert_eq!(&bytes[..4], b"QXR2", "magic del frame binario");
                    self.frames += 1;
                }
                Outgoing::Json(text) => {
                    let v: Value = serde_json::from_str(&text).unwrap();
                    if v["type"] == json!(kind) {
                        return v;
                    }
                }
            }
        }
    }
}

#[test]
fn sesion_compila_con_parametros_corre_y_despacha_llamadas() {
    let source = examples::all().into_iter().find(|e| e.id == CRACKER).unwrap().source;
    let mut c = Client::new();
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "params": {"N": 15, "a": 7, "didactico": 0}}));
    let ev = c.wait("compiled");
    assert_eq!(ev["ok"], json!(true), "{ev}");
    assert_eq!(ev["qubits"].as_array().unwrap().len(), 5);
    assert_eq!(ev["params"][0], json!({"name": "N", "default": 15.0, "value": 15.0, "line": ev["params"][0]["line"]}));
    assert_eq!(ev["ui"][0]["name"], json!("cracker"));
    assert_eq!(ev["ui"][0]["file"], json!("09_rsa_cracker.html"));
    assert!(ev["ui"][0]["html"].as_str().unwrap().contains("qr2.call"));
    // El editor puede mandar una versión retocada del HTML: pisa a la embebida.
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "assets": {"09_rsa_cracker.html": "<p>editado</p>"}}));
    assert_eq!(c.wait("compiled")["ui"][0]["html"], json!("<p>editado</p>"));
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "assets": {"09_rsa_cracker.html": " "}}));
    assert!(c.wait("compiled")["error"]["msg"].as_str().unwrap().contains("vacío"));
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "params": {"N": 15, "a": 7, "didactico": 0}}));
    c.wait("compiled");
    assert!(ev["ram"]["estimate_bytes"].as_u64().unwrap() == 16 * 32 && ev["ram"]["guard_bytes"].as_u64().unwrap() > 1 << 28);
    for _ in 0..3 {
        c.send(json!({"cmd": "run"}));
        let fin = c.wait("finished");
        assert_eq!(fin["cregs"]["fase"].as_u64().unwrap() % 64, 0, "y debe ser múltiplo de 2^8/4");
    }
    c.wait("perf");
    assert!(c.frames >= 4, "cada compilación y cada corrida emiten telemetría binaria ({} frames)", c.frames);
    // Llamada genérica: el `id` vuelve intacto para que el IDE la enrute a su panel.
    c.send(json!({"cmd": "call", "id": ["panel", 7], "fn": "factors_from_period", "args": [7, 4, 15]}));
    let r = c.wait("result");
    assert_eq!((r["id"].clone(), r["ok"].clone(), r["value"]["p"].clone(), r["value"]["q"].clone()), (json!(["panel", 7]), json!(true), json!(3), json!(5)));
    c.send(json!({"cmd": "call", "id": 8, "fn": "no_existe"}));
    assert_eq!(c.wait("result")["ok"], json!(false));
    // Inyectar un parámetro que el programa no declara es un error de compilación.
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "params": {"M": 1}}));
    let ev = c.wait("compiled");
    assert!(ev["ok"] == json!(false) && ev["error"]["msg"].as_str().unwrap().contains("param M"));
}

#[test]
fn sesion_ajusta_el_motor_en_caliente_y_respeta_el_ram_guard() {
    let mut c = Client::new();
    let src = "qreg q[12]; for i in 0..12 { h q[i]; t q[i]; } for i in 0..11 { cnot q[i], q[i+1]; rz(0.3) q[i]; } qft q;";
    let compile = |c: &mut Client, backend: &str, engine: Value| {
        c.send(json!({"cmd": "compile", "source": src, "backend": backend, "engine": engine}));
        c.wait("compiled")
    };
    // Niveles de fusión: cuanto más alto, menos operaciones finales.
    let ops = |ev: &Value| ev["stats"]["final_ops"].as_u64().unwrap();
    let (off, q1, q2, q4) = (
        compile(&mut c, "exact", json!({"fusion": "off"})),
        compile(&mut c, "exact", json!({"fusion": "1q", "fusion_global": true})),
        compile(&mut c, "exact", json!({"fusion": "2q", "fusion_global": true})),
        compile(&mut c, "exact", json!({"fusion": "4q", "fusion_global": true, "tile": "16mb"})),
    );
    assert!(ops(&off) > ops(&q1) && ops(&q1) > ops(&q2) && ops(&q2) > ops(&q4), "{} {} {} {}", ops(&off), ops(&q1), ops(&q2), ops(&q4));
    assert_eq!(off["stats"]["fused_blocks"], json!(0));
    assert!(q4["stats"]["fused_inputs"].as_u64().unwrap() > 2 * q4["stats"]["fused_blocks"].as_u64().unwrap());
    assert_eq!((q4["engine"]["fuse_max_qubits"].clone(), q4["engine"]["tile_bits"].clone()), (json!(4), json!(21)));
    // Todos los backends corren el mismo programa y reportan rendimiento.
    let mut backends = vec![("exact", json!({})), ("fp16", json!({})), ("mps", json!({"chi_max": 32, "svd_cutoff": 1e-8})), ("mps", json!({"camps": true}))];
    if qr2_engine::metal_available() {
        backends.push(("metal", json!({})));
    }
    for (backend, engine) in backends {
        let ev = compile(&mut c, backend, engine.clone());
        assert_eq!(ev["ok"], json!(true), "{backend} {engine}: {ev}");
        if engine["camps"] == json!(true) {
            assert_eq!(ev["engine"]["kind"], json!("Camps"));
        }
        c.send(json!({"cmd": "run"}));
        let fin = c.wait("finished");
        assert!(fin["ops"].as_u64().unwrap() > 0, "{backend}");
        let perf = c.wait("perf");
        assert!(perf["memory_bytes"].as_u64().unwrap() > 0, "{backend}");
    }
    // Clifford rechaza la T con un mensaje útil, en ejecución.
    assert_eq!(compile(&mut c, "clifford", json!({}))["ok"], json!(true));
    c.send(json!({"cmd": "run"}));
    assert!(c.wait("error")["msg"].as_str().unwrap().contains("CAMPS"));
    // RAM Guard: 30 qubits densos son 8 GB; con tope de 1 GB no se reserva nada.
    c.send(json!({"cmd": "compile", "source": "qreg q[30]; h q[0];", "backend": "exact", "engine": {"ram_guard_gb": 1.0}}));
    let ev = c.wait("compiled");
    assert_eq!(ev["ok"], json!(false));
    assert!(ev["error"]["msg"].as_str().unwrap().contains("RAM Guard"));
    assert_eq!(ev["ram"]["estimate_bytes"], json!(8u64 << 30));
    // …pero Block-FP16 necesita la mitad, y el tableau casi nada.
    c.send(json!({"cmd": "compile", "source": "qreg q[30]; h q[0];", "backend": "clifford", "engine": {"ram_guard_gb": 1.0}}));
    assert_eq!(c.wait("compiled")["ok"], json!(true));
}

#[test]
fn el_websocket_solo_acepta_el_mismo_origen() {
    use axum::http::{header, HeaderMap, HeaderValue};
    let headers = |origin: Option<&str>| {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("localhost:9000"));
        if let Some(o) = origin {
            h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
        }
        h
    };
    assert!(oxid_qr2d::server::same_origin(&headers(Some("http://localhost:9000"))));
    assert!(oxid_qr2d::server::same_origin(&headers(None)), "clientes que no son navegadores");
    // Un panel `ui` aislado (origen opaco) u otra web no pueden abrir el socket.
    assert!(!oxid_qr2d::server::same_origin(&headers(Some("null"))));
    assert!(!oxid_qr2d::server::same_origin(&headers(Some("http://evil.example"))));
    assert!(!oxid_qr2d::server::same_origin(&headers(Some("http://localhost:9001"))));
}

#[test]
fn entradas_invalidas_se_rechazan_con_mensaje() {
    assert_eq!(parse_backend("nope"), None::<BackendKind>);
    assert!(examples::panel_asset("no_existe.html").is_none());
    assert!(examples::panel_asset("09_rsa_cracker.html").unwrap().contains("<script>"));
    // Un `ui` que apunta a un archivo inexistente falla con línea y columna.
    let env = CompileEnv { params: &[], assets: Some(&examples::panel_asset) };
    let err = compile_with("qreg q[1];\nui x = html \"fantasma.html\";", &compile_options(BackendKind::ExactSoa, &EngineSettings::default()), env).unwrap_err();
    assert_eq!((err.line, err.col), (2, 13));
}

#[test]
fn sesion_entrega_el_diagrama_y_viaja_hacia_atras() {
    let mut c = Client::new();
    let source = "qreg q[2]; creg c[2];\nh q[0];\nbreakpoint \"primero\";\ncnot q[0], q[1];\nbreakpoint \"segundo\";\nmeasure q -> c;";
    c.send(json!({"cmd": "compile", "source": source, "backend": "exact"}));
    let compiled = c.wait("compiled");
    // El diagrama: lo que escribió el usuario, con su línea y su sentencia.
    let items = compiled["circuit"]["items"].as_array().unwrap();
    let labels: Vec<&str> = items.iter().map(|i| i["l"].as_str().unwrap()).collect();
    assert_eq!(labels, ["h", "primero", "x", "segundo", "measure", "measure"]);
    assert_eq!((items[2]["c"].clone(), items[2]["t"].clone(), items[2]["ln"].clone()), (json!([0]), json!([1]), json!(4)));
    // Las rachas cubren todo el bytecode.
    let runs = compiled["circuit"]["groups"].as_array().unwrap();
    let covered: u64 = runs.iter().skip(1).step_by(2).map(|n| n.as_u64().unwrap()).sum();
    assert_eq!(covered, compiled["stats"]["final_ops"].as_u64().unwrap());

    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("primero"));
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("segundo"));
    c.send(json!({"cmd": "run"}));
    let end = c.wait("finished")["cregs"]["c"].clone();
    // Hacia atrás: del final al segundo breakpoint, y de ahí al primero.
    c.send(json!({"cmd": "prev_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("segundo"));
    c.send(json!({"cmd": "prev_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("primero"));
    c.send(json!({"cmd": "step_back"}));
    // Y de nuevo hacia adelante: la misma línea de tiempo, el mismo resultado.
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("primero"));
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("segundo"));
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("finished")["cregs"]["c"], end);
}
