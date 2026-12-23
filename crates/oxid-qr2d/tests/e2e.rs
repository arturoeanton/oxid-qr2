//! End-to-end tests: preloaded lessons, session protocol and Shor's attack
//! driven **the way a `ui` panel does it**: injecting `param`s into the
//! lesson and calling the generic classical functions by name.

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
    let ex = examples::all().into_iter().find(|e| e.id == id).unwrap_or_else(|| panic!("lesson {id} does not exist"));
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
fn every_lesson_compiles_and_runs_on_its_backend() {
    let all = examples::all();
    assert!(all.len() >= 10, "expected at least 10 lessons, there are {}", all.len());
    for ex in &all {
        assert!(!ex.title.is_empty() && ex.card.len() > 40, "{}: the `//! title/card` header is missing", ex.id);
        assert!(parse_backend(&ex.backend).is_some(), "{}: unknown backend `{}`", ex.id, ex.backend);
        let mut m = load(&ex.id, &ex.backend, 7);
        let mut breakpoints = 0;
        while !m.finished() {
            if let Event::Breakpoint { msg, .. } = m.exec_next().unwrap() {
                assert!(msg.len() > 20, "{}: breakpoint without an explanation", ex.id);
                breakpoints += 1;
            }
        }
        // Form lessons are driven from their panel; the others, with breakpoints.
        assert!(breakpoints >= 3 || !m.program.ui.is_empty(), "{}: only {breakpoints} breakpoints", ex.id);
        let norm = m.backend.norm_sqr();
        assert!((norm - 1.0).abs() < 1e-4, "{}: norm² = {norm}", ex.id);
        // The telemetry frame must be obtainable at any point.
        let snap = m.backend.snapshot(16);
        assert_eq!(snap.qubits.len(), m.program.n_qubits);
    }
}

#[test]
fn lesson_1_interference() {
    // H·Z·H|0> = |1> always; then H·S·H gives 50/50.
    let mut m = load("01_superposition_and_phase", "exact", 3);
    m.run_to_end().unwrap();
    assert_eq!(m.clbits, 1);
    assert!((m.backend.prob_one(0) - 0.5).abs() < 1e-6);
}

#[test]
fn lesson_4_grover_finds_the_secret() {
    // On every dense backend (CPU, compressed FP16 and GPU if there is one).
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
        assert!(hits >= 19, "{backend}: 99.7%)~Grover hit {hits}/20 (expected ~99.7%)~99.7%)");
    }
    // And also decomposed into 2-qubit gates on MPS and CAMPS.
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
fn lesson_5_qft_peaks_at_multiples_of_32() {
    let mut m = load("05_qft_waves_of_colour", "exact", 5);
    m.run_to_end().unwrap();
    assert_eq!(m.creg("c").unwrap() % 32, 0);
}

#[test]
fn lesson_6b_clifford_ghz() {
    for seed in 0..4 {
        let mut m = load("06b_clifford_200_qubits", "clifford", seed);
        assert_eq!(m.program.n_qubits, 200);
        m.run_to_end().unwrap();
        let v = m.creg("ends").unwrap();
        assert!(v == 0 || v == 3, "the two ends of the GHZ must agree: {v}");
    }
    // The same lesson runs on CAMPS: everything is Clifford, the MPS stays at χ = 1.
    let mut m = load("06b_clifford_200_qubits", "camps", 1);
    m.run_to_end().unwrap();
    assert!(m.backend.snapshot(0).bonds.iter().all(|b| b.chi == 1));
}

#[test]
fn lesson_7_shor_n15_pure_gates_and_oracle() {
    for backend in ["exact", "hybrid"] {
        for seed in 0..6 {
            let mut m = load("07_shor_n15_pure_gates", backend, seed);
            assert_eq!(m.program.n_qubits, if backend == "exact" { 18 } else { 12 });
            m.run_to_end().unwrap();
            let y = m.creg("y").unwrap();
            assert_eq!(y % 64, 0, "{backend}: y = {y} is not a multiple of 2^m/r = 64");
        }
    }
}

#[test]
fn lesson_8_hello_form_injects_the_angle() {
    let p = compile_lesson("08_hello_form", "exact", &[]);
    assert_eq!((p.params.len(), p.params[0].name.as_str(), p.params[0].value), (1, "theta", 1.0));
    assert!(p.ui.len() == 1 && p.ui[0].html.contains("qr2.setParams"), "the inline panel must be in the program");
    // θ = π ⇒ Ry(π)|0> = |1>: always 1. θ = 0 ⇒ always 0.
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
// The cracker, driven just like its HTML panel
// ---------------------------------------------------------------------------

fn call(rng: &mut Rng64, name: &str, args: Value) -> Value {
    calls::call(name, args.as_array().unwrap(), &mut || rng.next_u64()).unwrap_or_else(|e| panic!("{name}{args}: {e}"))
}

/// The same loop the panel's JavaScript runs: choose a base → inject
/// `param` → compile → run → post-process with generic functions.
/// Returns `(p, q, qubits, failed_attempts)`.
fn shor_like_the_panel(n: u64, seed: u64) -> (u64, u64, usize, Vec<String>) {
    shor_with_lesson(CRACKER, n, seed)
}

fn shor_with_lesson(lesson: &str, n: u64, seed: u64) -> (u64, u64, usize, Vec<String>) {
    let mut rng = Rng64::new(seed);
    let mut failures = Vec::new();
    for _ in 0..12 {
        let a = call(&mut rng, "random_coprime", json!([n])).as_u64().unwrap();
        let mut params = vec![("N", n as f64), ("a", a as f64)];
        if lesson == CRACKER {
            params.push(("explain", 0.0));
        }
        let program = compile_lesson(lesson, "hybrid", &params);
        let m_bits = program.cregs.iter().find(|c| c.name == "phase_bits").unwrap().size;
        let mut machine = machine(Arc::clone(&program), "hybrid", rng.next_u64());
        for _ in 0..24 {
            machine.reset();
            machine.run_to_end().unwrap();
            let y = machine.creg("phase_bits").unwrap();
            let attempt = call(&mut rng, "period_from_phase", json!([y, m_bits, a, n]));
            let Some(r) = attempt["period"].as_u64() else {
                failures.push(format!("a={a} y={y}: no period"));
                continue;
            };
            let f = call(&mut rng, "factors_from_period", json!([a, r, n]));
            if f["ok"] == json!(true) {
                return (f["p"].as_u64().unwrap(), f["q"].as_u64().unwrap(), program.n_qubits, failures);
            }
            failures.push(format!("a={a} r={r}: {}", f["reason"].as_str().unwrap()));
            break; // odd period or trivial root: another base
        }
    }
    panic!("N = {n}: no factors after 12 bases ({failures:?})");
}

#[test]
fn cracker_factors_n15_by_injecting_parameters() {
    for seed in 0..6 {
        let (p, q, qubits, _) = shor_like_the_panel(15, seed);
        assert_eq!((p, q, qubits), (3, 5, 5), "seed {seed}");
    }
    // With the default values the lesson is N = 15, a = 7 and has breakpoints.
    let p = compile_lesson(CRACKER, "hybrid", &[]);
    assert_eq!(p.params.iter().map(|x| (x.name.as_str(), x.value)).collect::<Vec<_>>(), [("N", 15.0), ("a", 7.0), ("explain", 1.0)]);
    assert_eq!(p.ui.len(), 1, "the panel comes from the .html file declared with `ui`");
    assert!(p.ui[0].html.contains("qr2.call('factors_from_period'"));
}

#[test]
fn cracker_factors_keys_from_8_to_16_bits() {
    for (p, q, seed) in [(11u64, 13u64, 1u64), (23, 29, 2), (43, 59, 11), (227, 229, 21), (211, 307, 22)] {
        let n = p * q;
        let (fp, fq, qubits, _) = shor_like_the_panel(n, seed);
        assert_eq!((fp, fq), (p, q), "N = {n}");
        assert_eq!(qubits as u32, 64 - n.leading_zeros() + 1, "n + 1 qubits with a semiclassical QFT");
    }
}

#[test]
fn cracker_full_attack_decrypts_the_message() {
    // What the "Break with Shor" button does, end to end, for 12 and 16 bits.
    for (bits, seed) in [(12u64, 5u64), (16, 6)] {
        let mut rng = Rng64::new(seed);
        let key = call(&mut rng, "rsa_keygen", json!([bits]));
        let (n, e) = (key["n"].as_u64().unwrap(), key["e"].as_u64().unwrap());
        let cipher = call(&mut rng, "rsa_encrypt", json!([n, e, "QR2"]));
        // The attacker only has (N, e) and the ciphertext.
        let (p, q, _, _) = shor_like_the_panel(n, seed + 100);
        assert_eq!(p * q, n);
        let private = call(&mut rng, "rsa_private_key", json!([p, q, e]));
        assert_eq!(call(&mut rng, "rsa_decrypt", json!([n, private["d"], cipher])), json!("QR2"), "decrypt(encrypt(\"QR2\")) with RSA-{bits}");
    }
}

#[test]
fn lesson_12_openqasm_teleports_and_can_be_exported() {
    // The lesson is in OpenQASM 3: same pipeline, and `ok` gives 0 with any theta.
    let ex = examples::all().into_iter().find(|e| e.id == "12_openqasm_common_language").unwrap();
    assert_eq!(ex.file, "12_openqasm_common_language.qasm");
    for (seed, theta) in [(1u64, 0.3), (2, 1.7), (3, 2.9)] {
        let p = compile_lesson(&ex.id, "exact", &[("theta", theta)]);
        assert_eq!(p.params[0].name, "theta");
        let mut m = machine(p, "exact", seed);
        m.run_to_end().unwrap();
        assert_eq!(m.creg("ok"), Some(0), "theta = {theta}");
    }
    // Session: `export` returns OpenQASM 3 that compiles again; an error carries line and column.
    let mut c = Client::new();
    let cracker = examples::all().into_iter().find(|e| e.id == CRACKER).unwrap().source;
    for hardware in [false, true] {
        c.send(json!({"cmd": "export", "hardware": hardware, "source": cracker, "params": {"N": 15, "a": 7, "explain": 0}}));
        let ev = c.wait("exported");
        let text = ev["text"].as_str().unwrap_or_else(|| panic!("{ev}"));
        assert!(text.starts_with("OPENQASM 3.0;") && text.contains("// @qr2 ui cracker \"09_rsa_cracker.html\""));
        assert_eq!((text.contains("\ncmod_mul_7_15 ") || text.contains("  cmod_mul_7_15 "), ev["hardware"].clone()), (!hardware, json!(hardware)));
        c.send(json!({"cmd": "compile", "source": text, "backend": "exact"}));
        let again = c.wait("compiled");
        assert_eq!(again["ok"], json!(true), "{again}");
        assert_eq!(again["ui"][0]["name"], json!("cracker"));
    }
    c.send(json!({"cmd": "export", "source": "OPENQASM 3.0;\nqubit q;\nwhile (true) { x q; }"}));
    assert_eq!(c.wait("exported")["error"]["line"], json!(3));
}

/// `run` uses the simulator that the file asks for, unless `--backend` says otherwise.
#[test]
fn command_line_follows_the_header_of_the_file() {
    let file = std::env::temp_dir().join(format!("oxid-qr2-header-{}.qr2", std::process::id()));
    let run = |header: &str, extra: &[&str]| {
        std::fs::write(&file, format!("{header}qreg q[60]; creg c[60]; h q[0]; for i in 0..59 {{ cnot q[i], q[i + 1]; }} measure q -> c;")).unwrap();
        let args: Vec<String> = std::iter::once(file.to_str().unwrap()).chain(extra.iter().copied()).map(String::from).collect();
        oxid_qr2d::cli::run("run", &args)
    };
    for header in ["//! title: GHZ\n//! backend: mps\n", "//! backend: clifford\n"] {
        let c = serde_json::from_str::<Value>(&run(header, &[]).unwrap()).unwrap()["cregs"]["c"].as_u64().unwrap();
        assert!(c == 0 || c == (1 << 60) - 1, "{c}");
    }
    let mps = run("//! backend: mps\n", &["--chi", "2"]).unwrap();
    assert!(serde_json::from_str::<Value>(&mps).unwrap()["fidelity"].as_f64().unwrap() > 0.999_999);
    assert!(run("//! backend: mps\n", &["--chi", "0"]).is_err());
    // 60 qubits do not fit in a full state vector: that is what the others have used.
    assert!(run("//! backend: mps\n", &["--backend", "exact"]).is_err());
    assert!(run("", &[]).is_err());
    assert!(run("//! backend: abacus\n", &[]).unwrap_err().contains("abacus"));
    std::fs::remove_file(file).unwrap();
}

#[test]
fn command_line_exports_and_runs() {
    let dir = std::env::temp_dir().join(format!("oxid-qr2-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ghz.qr2");
    std::fs::write(&file, "param n = 3; qreg q[n]; creg c[n]; h q[0]; for i in 1..n { cnot q[0], q[i]; } measure q -> c;").unwrap();
    let path = file.to_string_lossy().to_string();
    let args = |extra: &[&str]| std::iter::once(path.clone()).chain(extra.iter().map(|s| s.to_string())).collect::<Vec<_>>();
    let qasm = oxid_qr2d::cli::run("export", &args(&["--param", "n=4"])).unwrap();
    assert!(qasm.contains("const int[64] n = 4;") && qasm.contains("for int i in [1:n - 1] {"), "{qasm}");
    let qasm = oxid_qr2d::cli::run("export", &args(&["--hardware", "--param", "n=4"])).unwrap();
    assert!(qasm.contains("qubit[4] q;") && qasm.contains("cx q[0], q[3];"), "{qasm}");
    // GHZ: only 000…0 and 111…1 come out.
    let out: Value = serde_json::from_str(&oxid_qr2d::cli::run("run", &args(&["--shots", "200", "--seed", "5"])).unwrap()).unwrap();
    let counts = out["counts"].as_object().unwrap();
    assert!(counts.keys().all(|k| k == "0" || k == "7") && counts.len() == 2, "{out}");
    let out: Value = serde_json::from_str(&oxid_qr2d::cli::run("run", &args(&["--amplitudes"])).unwrap()).unwrap();
    assert_eq!(out["amplitudes"].as_array().unwrap().len(), 8);
    // Resources: a GHZ is pure Clifford, it does not need a single T.
    let est: Value = serde_json::from_str(&oxid_qr2d::cli::run("estimate", &args(&["--error-rate", "1e-4"])).unwrap()).unwrap();
    assert_eq!((est["t_count"].clone(), est["census"]["clifford_2q"].clone(), est["census"]["logical_qubits"].clone()), (json!(0), json!(2), json!(3)));
    assert_eq!(est["assumptions"]["physical_error_rate"], json!(1e-4));
    assert!(est["physical_qubits"].as_f64().unwrap() > 50.0 && est["feasible"] == json!(true));
    // Impossible requests are refused before allocating anything.
    for (options, why) in [(&["--shots", "0"][..], "between 1"), (&["--shots", "9999999999999"], "between 1"), (&["--shots", "5", "--amplitudes"], "cannot be combined"), (&["--param", "n=34"], "GB of memory"), (&["--error-rate", "-1"], "between 0 and 1"), (&["--param", "n=22", "--amplitudes"], "up to 20 qubits")] {
        if why == "GB of memory" && oxid_qr2d::system::default_guard_bytes() >> 30 >= 128 {
            continue;
        }
        let err = oxid_qr2d::cli::run("run", &args(options)).unwrap_err();
        assert!(err.contains(why), "{options:?}: {err}");
    }
    // Errors: with file, line and column.
    std::fs::write(&file, "qreg q[1];\n  zz q[0];").unwrap();
    let err = oxid_qr2d::cli::run("run", &args(&[])).unwrap_err();
    assert!(err.contains("ghz.qr2:2:3:"), "{err}");
    assert!(oxid_qr2d::cli::run("run", &args(&["--backend", "nothing"])).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn vault_breaks_an_18_bit_key_and_decrypts() {
    // Lesson 11: the same attack on larger keys (18 bits here so that the test is fast).
    let mut rng = Rng64::new(42);
    let key = call(&mut rng, "rsa_keygen", json!([18]));
    let (n, e) = (key["n"].as_u64().unwrap(), key["e"].as_u64().unwrap());
    let cipher = call(&mut rng, "rsa_encrypt", json!([n, e, "GOLD"]));
    let (p, q, qubits, _) = shor_with_lesson("11_rsa_vault", n, 7);
    assert_eq!((p * q, qubits), (n, 19));
    let private = call(&mut rng, "rsa_private_key", json!([p, q, e]));
    assert_eq!(call(&mut rng, "rsa_decrypt", json!([n, private["d"], cipher])), json!("GOLD"));
    // The catalogue generates keys of up to 26 bits: the limit at which 2n phase bits are still exact.
    assert_eq!(call(&mut rng, "rsa_keygen", json!([26]))["n"].as_u64().unwrap().leading_zeros(), 64 - 26);
}

#[test]
fn cracker_reports_failed_attempts_with_their_reason() {
    // N = 21, a = 20 ≡ −1: period 2 and a^(r/2) ≡ −1 ⇒ trivial root. a = 4: period 3, odd.
    let mut rng = Rng64::new(1);
    assert_eq!(call(&mut rng, "factors_from_period", json!([20, 2, 21]))["reason"], json!("trivial_root"));
    assert_eq!(call(&mut rng, "multiplicative_order", json!([4, 21])), json!(3));
    assert_eq!(call(&mut rng, "factors_from_period", json!([4, 3, 21]))["reason"], json!("odd_period"));
    // And the circuit really measures those periods when that base is injected.
    let program = compile_lesson(CRACKER, "hybrid", &[("N", 21.0), ("a", 4.0), ("explain", 0.0)]);
    let mut seen_odd = false;
    for seed in 0..12 {
        let mut m = machine(Arc::clone(&program), "hybrid", seed);
        m.run_to_end().unwrap();
        let at = call(&mut rng, "period_from_phase", json!([m.creg("phase_bits").unwrap(), 10, 4, 21]));
        seen_odd |= at["period"] == json!(3);
    }
    assert!(seen_odd, "with a = 4 the measured period must be 3 (odd)");
}

// ---------------------------------------------------------------------------
// Session protocol (what travels over the WebSocket)
// ---------------------------------------------------------------------------

struct Client {
    tx: std::sync::mpsc::Sender<String>,
    rx: tokio::sync::mpsc::Receiver<Outgoing>,
    frames: usize,
}

impl Client {
    fn new() -> Self {
        let (tx, cmd_rx) = std::sync::mpsc::channel::<String>();
        let (out_tx, rx) = tokio::sync::mpsc::channel(256);
        std::thread::spawn(move || Session::new(out_tx).run(cmd_rx));
        Client { tx, rx, frames: 0 }
    }
    fn send(&self, v: Value) {
        self.tx.send(v.to_string()).unwrap();
    }
    /// Next JSON event of the requested type (counts the binary frames that go by).
    fn wait(&mut self, kind: &str) -> Value {
        loop {
            match self.rx.blocking_recv().expect("the session was closed") {
                Outgoing::Frame(bytes) => {
                    assert_eq!(&bytes[..4], b"QXR2", "binary frame magic");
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
fn session_compiles_with_parameters_runs_and_dispatches_calls() {
    let source = examples::all().into_iter().find(|e| e.id == CRACKER).unwrap().source;
    let mut c = Client::new();
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "params": {"N": 15, "a": 7, "explain": 0}}));
    let ev = c.wait("compiled");
    assert_eq!(ev["ok"], json!(true), "{ev}");
    assert_eq!(ev["qubits"].as_array().unwrap().len(), 5);
    assert_eq!(ev["params"][0], json!({"name": "N", "default": 15.0, "value": 15.0, "line": ev["params"][0]["line"]}));
    assert_eq!(ev["ui"][0]["name"], json!("cracker"));
    assert_eq!(ev["ui"][0]["file"], json!("09_rsa_cracker.html"));
    assert!(ev["ui"][0]["html"].as_str().unwrap().contains("qr2.call"));
    // The editor can send a modified version of the HTML: it overrides the embedded one.
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "assets": {"09_rsa_cracker.html": "<p>edited</p>"}}));
    assert_eq!(c.wait("compiled")["ui"][0]["html"], json!("<p>edited</p>"));
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "assets": {"09_rsa_cracker.html": " "}}));
    assert!(c.wait("compiled")["error"]["msg"].as_str().unwrap().contains("empty"));
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "params": {"N": 15, "a": 7, "explain": 0}}));
    c.wait("compiled");
    assert!(ev["ram"]["estimate_bytes"].as_u64().unwrap() == 16 * 32 && ev["ram"]["guard_bytes"].as_u64().unwrap() > 1 << 28);
    for _ in 0..3 {
        c.send(json!({"cmd": "run"}));
        let fin = c.wait("finished");
        assert_eq!(fin["cregs"]["phase_bits"].as_u64().unwrap() % 64, 0, "y must be a multiple of 2^8/4");
    }
    c.wait("perf");
    assert!(c.frames >= 4, "every compilation and every run emit binary telemetry ({} frames)", c.frames);
    // Generic call: the `id` comes back intact so the IDE can route it to its panel.
    c.send(json!({"cmd": "call", "id": ["panel", 7], "fn": "factors_from_period", "args": [7, 4, 15]}));
    let r = c.wait("result");
    assert_eq!((r["id"].clone(), r["ok"].clone(), r["value"]["p"].clone(), r["value"]["q"].clone()), (json!(["panel", 7]), json!(true), json!(3), json!(5)));
    c.send(json!({"cmd": "call", "id": 8, "fn": "does_not_exist"}));
    assert_eq!(c.wait("result")["ok"], json!(false));
    // Injecting a parameter the program does not declare is a compile error.
    c.send(json!({"cmd": "compile", "source": source, "backend": "hybrid", "params": {"M": 1}}));
    let ev = c.wait("compiled");
    assert!(ev["ok"] == json!(false) && ev["error"]["msg"].as_str().unwrap().contains("param M"));
}

/// A program that never ends must not leave the session deaf.
#[test]
fn many_runs_can_be_stopped() {
    let mut c = Client::new();
    c.send(json!({"cmd": "compile", "backend": "exact", "source": "qreg q[1]; creg c[1]; int n = 0;\nwhile (n < 1) { n = 0; }\nmeasure q -> c;"}));
    assert_eq!(c.wait("compiled")["ok"], json!(true));
    c.send(json!({"cmd": "shots", "id": 1, "count": 1000}));
    c.send(json!({"cmd": "call", "id": 2, "fn": "factors_from_period", "args": [7, 4, 15]}));
    c.send(json!({"cmd": "pause"}));
    let r = c.wait("result");
    assert_eq!((&r["id"], &r["ok"], &r["error"]), (&json!(1), &json!(false), &json!("stopped")));
    // What arrived in the meantime is answered afterwards, in order.
    assert_eq!(c.wait("result")["id"], json!(2));
    // Closing the page stops the computation too: the thread ends.
    let (tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    let (out_tx, _out) = tokio::sync::mpsc::channel(256);
    let session = std::thread::spawn(move || Session::new(out_tx).run(cmd_rx));
    tx.send(json!({"cmd": "compile", "backend": "exact", "source": "qreg q[1]; int n = 0;\nwhile (n < 1) { n = 0; }"}).to_string()).unwrap();
    tx.send(json!({"cmd": "shots", "count": 10}).to_string()).unwrap();
    drop(tx);
    session.join().unwrap();
}

/// Somebody who presses every button in any order, on every backend: the session
/// answers each time, never fails on the inside, and still gives the right result.
/// A run that is stepped to its end is counted once, with the time the steps
/// took; a stop reaches the batches that were waiting, on every backend; and
/// the bit where OpenQASM's `reset` measures is not part of the results.
#[test]
fn steps_batches_and_resets_are_told_right() {
    let mut c = Client::new();
    c.send(json!({"cmd": "compile", "backend": "exact", "source": "qreg q[1]; creg c[1];\nx q[0];\nmeasure q -> c;\nbreakpoint \"end\";"}));
    assert_eq!(c.wait("compiled")["ok"], true);
    std::thread::sleep(std::time::Duration::from_millis(80));
    for _ in 0..5 {
        c.send(json!({"cmd": "step"}));
    }
    let end = c.wait("finished");
    assert_eq!(end["cregs"]["c"], 1);
    assert!(end["elapsed_ms"].as_f64().unwrap() < 60.0, "{end}");
    c.send(json!({"cmd": "shots", "id": "x", "count": 1}));
    loop {
        match c.rx.blocking_recv().unwrap() {
            Outgoing::Json(text) if text.contains("\"type\":\"finished\"") => panic!("told twice"),
            Outgoing::Json(text) if text.contains("\"type\":\"result\"") => break,
            _ => {}
        }
    }

    let layers = "h q;\nfor i in 0..59 { cnot q[i], q[i+1]; }\n".repeat(200);
    c.send(json!({"cmd": "compile", "backend": "clifford", "source": format!("qreg q[60]; creg c[60];\n{layers}measure q -> c;"), "engine": {"noise_2q": 0.01}}));
    assert_eq!(c.wait("compiled")["ok"], true);
    let start = std::time::Instant::now();
    for id in ["a", "b"] {
        c.send(json!({"cmd": "shots", "id": id, "count": 1_000_000}));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    c.send(json!({"cmd": "pause"}));
    for _ in 0..2 {
        assert_eq!(c.wait("result")["error"], "stopped");
    }
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());

    c.send(json!({"cmd": "compile", "backend": "exact", "source": "OPENQASM 3.0; include \"stdgates.inc\"; qubit[2] q; bit[1] c; h q[0]; reset q[0]; x q[1]; c[0] = measure q[1];"}));
    assert_eq!(c.wait("compiled")["ok"], true);
    c.send(json!({"cmd": "shots", "id": "r", "count": 100}));
    assert_eq!(c.wait("result")["value"]["results"], json!([{"cregs": {"c": 1}, "count": 100}]));
}

#[test]
fn any_order_of_commands_leaves_the_session_healthy() {
    let source = "qreg q[4]; creg c[4]; int k = 0;\nx q[0];\ncnot q[0], q[1];\nbreakpoint \"here\";\nh q[2];\nmeasure q[2] -> c[2];\nif (c[2] == 1) { x q[2]; k = k + 1; }\nwhile (k < 3) { x q[3]; k = k + 1; }\nmeasure_reset q[2] -> c[2];\nmeasure q[0] -> c[0];\nmeasure q[1] -> c[1];\n";
    let rounds = std::env::var("FUZZ_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(40);
    std::thread::scope(|scope| {
        for (i, backend) in ["exact", "metal", "fp16", "hybrid", "mps", "camps", "clifford"].into_iter().enumerate() {
            if backend == "metal" && !qr2_engine::metal_available() {
                continue;
            }
            scope.spawn(move || {
                let mut rng = Rng64::new(1000 + i as u64);
                let mut c = Client::new();
                let compile = |fusion: &str| json!({"cmd": "compile", "source": source, "backend": backend, "engine": {"fusion": fusion, "fusion_global": fusion == "4q"}});
                for round in 0..rounds {
                    let mut trace = Vec::new();
                    c.send(compile(["off", "1q", "2q", "4q"][rng.next_u64() as usize % 4]));
                    for _ in 0..rng.next_u64() % 14 {
                        let cmd = match rng.next_u64() % 13 {
                            0 | 1 => json!({"cmd": "step"}),
                            2 | 3 => json!({"cmd": "step_back"}),
                            4 => json!({"cmd": "run"}),
                            5 => json!({"cmd": "run", "delay_ms": 1}),
                            6 => json!({"cmd": "pause"}),
                            7 => json!({"cmd": "reset"}),
                            8 => json!({"cmd": "collapse", "qubit": rng.next_u64() % 6}),
                            9 => json!({"cmd": "next_breakpoint"}),
                            10 => json!({"cmd": "prev_breakpoint"}),
                            11 => json!({"cmd": "shots", "id": "s", "count": 1 + rng.next_u64() % 50}),
                            _ => json!({"cmd": "compile", "source": "qreg q[1]; oops", "backend": backend}),
                        };
                        trace.push(cmd.to_string());
                        c.send(cmd);
                    }
                    // Everything before this mark has been answered.
                    c.send(json!({"cmd": "call", "id": "mark", "fn": "factors_from_period", "args": [7, 4, 15]}));
                    loop {
                        match c.rx.blocking_recv().expect("the session was closed") {
                            Outgoing::Frame(_) => {}
                            Outgoing::Json(text) => {
                                let v: Value = serde_json::from_str(&text).unwrap();
                                assert!(v["lost"] != json!(true), "{backend}, round {round}: {text}\n{trace:?}");
                                if v["id"] == json!("mark") {
                                    break;
                                }
                            }
                        }
                    }
                    c.send(compile("2q"));
                    assert_eq!(c.wait("compiled")["ok"], json!(true));
                    c.send(json!({"cmd": "shots", "id": "last", "count": 20}));
                    let r = loop {
                        let r = c.wait("result");
                        if r["id"] == json!("last") {
                            break r;
                        }
                    };
                    let results = r["value"]["results"].as_array().unwrap_or_else(|| panic!("{backend}, round {round}: {r}\n{trace:?}"));
                    assert!(results.iter().all(|r| r["cregs"]["c"] == json!(3)), "{backend}, round {round}: {r}\n{trace:?}");
                }
            });
        }
    });
}

/// Many runs of a program that fits only once in the memory allowed.
#[test]
fn many_runs_respect_the_ram_guard() {
    let mut c = Client::new();
    let guard = 1.5 * 16.0 * 65536.0 / (1u64 << 30) as f64;
    c.send(json!({"cmd": "compile", "backend": "exact", "settings": {"ram_guard_gb": guard}, "source": "qreg q[16]; creg c[1]; x q[3]; measure q[3] -> c[0];"}));
    let ev = c.wait("compiled");
    assert_eq!(ev["ok"], json!(true), "{ev}");
    c.send(json!({"cmd": "shots", "id": 1, "count": 100}));
    let r = c.wait("result");
    assert_eq!(r["value"]["results"], json!([{"cregs": {"c": 1}, "count": 100}]), "{r}");
    // The program is still there, at the start.
    c.send(json!({"cmd": "run"}));
    assert_eq!(c.wait("finished")["cregs"]["c"], json!(1));
}

#[test]
fn the_command_line_explains_wrong_uses() {
    let run = |args: &[&str]| std::process::Command::new(env!("CARGO_BIN_EXE_oxid-qr2d")).args(args).output().unwrap();
    let file = std::env::temp_dir().join(format!("oxid-qr2-cli-{}.qr2", std::process::id()));
    std::fs::write(&file, "qreg q[1]; h q[0];").unwrap();
    let file = file.to_str().unwrap();
    for args in [&["run", "--help"][..], &["run", file, "-h"], &["check", "--help"]] {
        let out = run(args);
        assert!(out.status.success() && out.stdout.starts_with(b"usage:"), "{args:?}");
    }
    for args in [&["run", file, "--threads", "8000"][..], &["run", file, "--threads", "0"], &["exercises", "101_flip", "extra"]] {
        let out = run(args);
        assert!(out.status.code() == Some(1) && out.stderr.starts_with(b"error: "), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    std::fs::remove_file(file).unwrap();
}

/// A browser that does not read must slow the simulation down, not fill the memory.
#[test]
fn a_slow_client_makes_the_session_wait() {
    let (tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    let (out_tx, mut out) = tokio::sync::mpsc::channel(4);
    let session = std::thread::spawn(move || Session::new(out_tx).run(cmd_rx));
    tx.send(json!({"cmd": "compile", "backend": "exact", "source": "qreg q[1]; int n = 0;\nwhile (n < 1) { breakpoint \"again\"; n = 0; }"}).to_string()).unwrap();
    tx.send(json!({"cmd": "run"}).to_string()).unwrap();
    while out.len() < 4 { std::thread::yield_now(); }
    // It goes on as soon as somebody reads…
    for _ in 0..50 { out.blocking_recv().expect("the session goes on"); }
    // …and ends when the page is closed, even while it waits.
    while out.len() < 4 { std::thread::yield_now(); }
    drop((tx, out));
    session.join().unwrap();
}

/// JavaScript rounds integers past 53 bits, so those are sent as text.
#[test]
fn wide_registers_arrive_exact() {
    let mut c = Client::new();
    c.send(json!({"cmd": "compile", "backend": "clifford", "source": "qreg q[60]; creg c[60]; creg few[2]; int n = 1;\nx q; measure q -> c; measure q[0..2] -> few; n = n << 62;"}));
    assert_eq!(c.wait("compiled")["ok"], json!(true));
    c.send(json!({"cmd": "shots", "id": 1, "count": 5}));
    let all = json!({"c": ((1u64 << 60) - 1).to_string(), "few": 3});
    assert_eq!(c.wait("result")["value"]["results"], json!([{"cregs": all, "count": 5}]));
    c.send(json!({"cmd": "run"}));
    assert_eq!(c.wait("finished")["cregs"], all);
    while c.wait("vars")["vars"][0]["value"] != json!((1u64 << 62).to_string()) {}
}

#[test]
fn session_adjusts_the_engine_on_the_fly_and_respects_the_ram_guard() {
    let mut c = Client::new();
    let src = "qreg q[12]; for i in 0..12 { h q[i]; t q[i]; } for i in 0..11 { cnot q[i], q[i+1]; rz(0.3) q[i]; } qft q;";
    let compile = |c: &mut Client, backend: &str, engine: Value| {
        c.send(json!({"cmd": "compile", "source": src, "backend": backend, "engine": engine}));
        c.wait("compiled")
    };
    // Fusion levels: the higher the level, the fewer final operations.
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
    // Every backend runs the same program and reports performance.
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
    // Clifford rejects the T with a useful message, at run time.
    assert_eq!(compile(&mut c, "clifford", json!({}))["ok"], json!(true));
    c.send(json!({"cmd": "run"}));
    assert!(c.wait("error")["msg"].as_str().unwrap().contains("CAMPS"));
    // RAM Guard: 30 dense qubits are 8 GB; with a 1 GB limit nothing is allocated.
    c.send(json!({"cmd": "compile", "source": "qreg q[30]; h q[0];", "backend": "exact", "engine": {"ram_guard_gb": 1.0}}));
    let ev = c.wait("compiled");
    assert_eq!(ev["ok"], json!(false));
    assert!(ev["error"]["msg"].as_str().unwrap().contains("RAM Guard"));
    assert_eq!(ev["ram"]["estimate_bytes"], json!(8u64 << 30));
    // …but Block-FP16 needs half of that, and the tableau almost nothing.
    c.send(json!({"cmd": "compile", "source": "qreg q[30]; h q[0];", "backend": "clifford", "engine": {"ram_guard_gb": 1.0}}));
    assert_eq!(c.wait("compiled")["ok"], json!(true));
}

#[test]
fn the_websocket_only_accepts_the_same_origin() {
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
    assert!(oxid_qr2d::server::same_origin(&headers(None)), "clients that are not browsers");
    // An isolated `ui` panel (opaque origin) or another website cannot open the socket.
    assert!(!oxid_qr2d::server::same_origin(&headers(Some("null"))));
    assert!(!oxid_qr2d::server::same_origin(&headers(Some("http://evil.example"))));
    assert!(!oxid_qr2d::server::same_origin(&headers(Some("http://localhost:9001"))));
}

#[test]
fn invalid_inputs_are_rejected_with_a_message() {
    assert_eq!(parse_backend("nope"), None::<BackendKind>);
    assert!(examples::panel_asset("does_not_exist.html").is_none());
    assert!(examples::panel_asset("09_rsa_cracker.html").unwrap().contains("<script>"));
    // Only HTML outside hidden folders: never a key or any other file. (The tests run in the crate's folder.)
    assert!(examples::panel_asset("examples_qr2/09_rsa_cracker.html").is_some());
    let hidden = std::path::Path::new("../../target/.hidden-test");
    std::fs::create_dir_all(hidden).unwrap();
    std::fs::write(hidden.join("x.html"), "secret").unwrap();
    for path in ["Cargo.toml", "src/ai_prompt.md", "../../target/.hidden-test/x.html"] {
        assert!(examples::panel_asset(path).is_none(), "{path}");
    }
    // A `ui` pointing to a nonexistent file fails with line and column.
    let env = CompileEnv { params: &[], assets: Some(&examples::panel_asset) };
    let err = compile_with("qreg q[1];\nui x = html \"ghost.html\";", &compile_options(BackendKind::ExactSoa, &EngineSettings::default()), env).unwrap_err();
    assert_eq!((err.line, err.col), (2, 13));
}

#[test]
fn session_delivers_the_diagram_and_travels_backwards() {
    let mut c = Client::new();
    let source = "qreg q[2]; creg c[2];\nh q[0];\nbreakpoint \"first\";\ncnot q[0], q[1];\nbreakpoint \"second\";\nmeasure q -> c;";
    c.send(json!({"cmd": "compile", "source": source, "backend": "exact"}));
    let compiled = c.wait("compiled");
    // The diagram: what the user wrote, with its line and its statement.
    let items = compiled["circuit"]["items"].as_array().unwrap();
    let labels: Vec<&str> = items.iter().map(|i| i["l"].as_str().unwrap()).collect();
    assert_eq!(labels, ["h", "first", "x", "second", "measure", "measure"]);
    assert_eq!((items[2]["c"].clone(), items[2]["t"].clone(), items[2]["ln"].clone()), (json!([0]), json!([1]), json!(4)));
    // The runs cover the whole bytecode.
    let runs = compiled["circuit"]["groups"].as_array().unwrap();
    let covered: u64 = runs.iter().skip(1).step_by(2).map(|n| n.as_u64().unwrap()).sum();
    assert_eq!(covered, compiled["stats"]["final_ops"].as_u64().unwrap());

    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("first"));
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("second"));
    c.send(json!({"cmd": "run"}));
    let end = c.wait("finished")["cregs"]["c"].clone();
    // Backwards: from the end to the second breakpoint, and from there to the first.
    c.send(json!({"cmd": "prev_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("second"));
    c.send(json!({"cmd": "prev_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("first"));
    c.send(json!({"cmd": "step_back"}));
    // And forwards again: the same timeline, the same result.
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("first"));
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("breakpoint")["msg"], json!("second"));
    c.send(json!({"cmd": "next_breakpoint"}));
    assert_eq!(c.wait("finished")["cregs"]["c"], end);
}

/// Two labs open at the same time share one database. Every write they
/// acknowledge has to be there afterwards.
#[test]
fn two_servers_share_the_database() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, Command, Stdio};
    struct Server(Child, u16);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let dir = std::env::temp_dir().join(format!("oxid-qr2-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let start = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_oxid-qr2d")).args(["--port", "0"]).env("OXID_QR2_CONFIG_DIR", &dir).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let port = loop {
            let line = lines.next().expect("the server says where it listens").unwrap();
            if let Some((_, rest)) = line.split_once("localhost:") {
                break rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap();
            }
        };
        std::thread::spawn(move || lines.for_each(drop));
        Server(child, port)
    };
    let servers = [start(), start()];
    let request = |port: u16, method: &str, path: &str, body: &str| {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "{method} {path} HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        answer
    };
    let body = format!("{{\"text\": \"{}\"}}", "y".repeat(2000));
    let stored: Vec<String> = std::thread::scope(|scope| {
        let (request, body) = (&request, &body);
        let writers: Vec<_> = (0..8)
            .map(|w| {
                let port = servers[w % 2].1;
                scope.spawn(move || (0..40).map(|i| format!("w{w}_{i}")).filter(|key| request(port, "PUT", &format!("/api/store/projects/{key}"), body).contains("\"ok\":true")).collect::<Vec<_>>())
            })
            .collect();
        writers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    assert!(stored.len() > 200, "almost every write should be accepted: {}", stored.len());
    let page = request(servers[0].1, "GET", "/", "");
    for key in &stored {
        assert!(page.contains(&format!("\"{key}\"")), "`{key}` was acknowledged and is not stored");
    }
    drop(servers);
    std::fs::remove_dir_all(&dir).unwrap();
}
