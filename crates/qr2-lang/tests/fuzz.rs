//! The compiler against damaged programs. Whatever it receives, it must
//! answer with a program or an error message: never panic, never hang.
//!
//! Every lesson and exercise is mutated at random (tokens deleted, repeated,
//! swapped, replaced by awkward ones). The seeds are fixed, so a failure can be
//! repeated. For a longer hunt:
//!
//!     FUZZ_ROUNDS=20000 cargo test --release -p qr2-lang --test fuzz -- --nocapture

use qr2_lang::{compile, estimate_resources, export_qasm, export_qr2, readable_or_reason, resources::Assumptions, CompileEnv, CompileOptions};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

mod damage;
use damage::{corpus, mutate, Rng};

fn attempt(src: &str) {
    let small = CompileOptions { max_qubits: 24, fuse_max_qubits: 4, ..CompileOptions::exact() };
    let _ = compile(src, &small);
    let _ = qr2_lang::explain::explain(src);
    let _ = compile(src, &CompileOptions::mps());
    let _ = compile(src, &CompileOptions { max_qubits: 24, ..CompileOptions::hybrid() });
    let _ = estimate_resources(src, CompileEnv::default(), Assumptions::default());
    if let Ok(qasm) = export_qasm(src, CompileEnv::default()) {
        // What is exported can be read back.
        if let Err(e) = compile(&qasm, &CompileOptions { max_qubits: 4096, ..CompileOptions::clifford() }) {
            panic!("the exported program does not compile: line {}: {}", e.line, e.msg);
        }
        // The readable version is either the same circuit, or refused for a reason.
        if let Ok(Err(why)) = readable_or_reason(src, CompileEnv::default()) {
            let too_large = why.contains("too large") || why.contains("too long");
            assert!(too_large || !why.starts_with("its readable form"), "{why}");
        }
        // And the way back, to `.qr2`: the same circuit, or a reason that is not a difference.
        let readable = readable_or_reason(src, CompileEnv::default());
        for text in [Some(&qasm), readable.as_ref().ok().and_then(|r| r.as_ref().ok()).map(|r| &r.text)].into_iter().flatten().filter(|t| t.len() < 1 << 20) {
            if let Err(e) = export_qr2(text, CompileEnv::default()) {
                assert!(["too large", "too long", "cannot be written in `.qr2`"].iter().any(|w| e.msg.contains(w)), "way back: {}", e.msg);
            }
        }
    }
}

#[test]
fn damaged_programs_never_break_the_compiler() {
    let rounds: u64 = std::env::var("FUZZ_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(150);
    let first: u64 = std::env::var("FUZZ_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let corpus = corpus();
    let next = AtomicU64::new(first);
    let failures = std::sync::Mutex::new(Vec::new());
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(6) {
            // The stack of a server thread.
            std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, || loop {
                let seed = next.fetch_add(1, Ordering::Relaxed);
                if seed >= first + rounds {
                    return;
                }
                let src = mutate(&corpus, &mut Rng(seed));
                if std::env::var_os("FUZZ_TRACE").is_some() {
                    std::fs::write(std::env::temp_dir().join(format!("qr2-fuzz-{:?}.txt", std::thread::current().id())), format!("{seed}\n{src}")).unwrap();
                }
                let start = Instant::now();
                let outcome = std::panic::catch_unwind(|| attempt(&src));
                let took = start.elapsed();
                let problem = match outcome {
                    Err(e) => Some(format!("panic: {}", e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default())),
                    Ok(()) if took.as_secs() >= 10 => Some(format!("took {took:.1?}")),
                    Ok(()) => None,
                };
                if let Some(p) = problem {
                    failures.lock().unwrap().push((seed, p, src));
                }
            }).unwrap();
        }
    });
    let _ = std::panic::take_hook();
    let failures = failures.into_inner().unwrap();
    for (seed, problem, src) in failures.iter().take(12) {
        println!("── seed {seed}: {problem}\n{}\n", src.chars().take(1500).collect::<String>());
    }
    assert!(failures.is_empty(), "{} of {rounds} damaged programs broke the compiler; the first is seed {}", failures.len(), failures[0].0);
}

/// Nesting as deep as one likes is an error message, not a crash of the server
/// (each of these used to be able to exhaust the stack).
#[test]
fn absurd_nesting_is_rejected_politely() {
    const N: usize = 200_000;
    let wrap = |open: &str, middle: &str, close: &str| format!("qreg q[2];\n{}{middle}{}", open.repeat(N), close.repeat(N));
    let cases = [
        ("parentheses", format!("qreg q[1];\nrx({}1{}) q[0];", "(".repeat(N), ")".repeat(N))),
        ("minus signs", format!("qreg q[1];\nrx({}1) q[0];", "-".repeat(N))),
        ("negations", format!("qreg q[1];\nlet a = {}1;", "!".repeat(N))),
        ("powers", format!("qreg q[1];\nlet a = {}1;", "1**".repeat(N))),
        ("a long sum", format!("qreg q[1];\nlet a = {}1;", "1+".repeat(N))),
        ("a long condition", format!("qreg q[1];\nif ({}1) {{ x q[0]; }}", "1 && ".repeat(N))),
        ("calls", format!("qreg q[1];\nlet a = {}1{};", "sin(".repeat(N), ")".repeat(N))),
        ("inv blocks", wrap("inv { ", "x q[0];", " }")),
        ("ctrl modifiers", wrap("ctrl(q[1]) ", "x q[0];", "")),
        ("if blocks", wrap("if (1 == 1) { ", "x q[0];", " }")),
        ("else if", wrap("if (1 == 2) { } else ", "{ x q[0]; }", "")),
        ("for loops", wrap("for i in 0..1 { ", "x q[0];", " }")),
        ("while loops", wrap("while (1 == 2) { ", "x q[0];", " }")),
        ("qasm parentheses", format!("OPENQASM 3.0;\nqubit q;\nU({}1{},0,0) q;", "(".repeat(N), ")".repeat(N))),
        ("qasm modifiers", format!("OPENQASM 3.0;\nqubit q;\n{}x q;", "inv @ ".repeat(N))),
        ("qasm blocks", format!("OPENQASM 3.0;\nqubit q;\n{}x q;{}", "if (true) { ".repeat(N), "}".repeat(N))),
        ("qasm sum", format!("OPENQASM 3.0;\nqubit q;\nrx({}1) q;", "1+".repeat(N))),
        ("nested empty loops", "qreg q[1];\nfor i in 0..1000000000 { for j in 0..1000000000 { } }".into()),
        ("subroutine chain", format!("qreg q[1];\ndef f0() a {{ x a; }}\n{}f3000() q[0];", (1..=3000).map(|i| format!("def f{i}() a {{ f{}() a; }}\n", i - 1)).collect::<String>())),
        ("subroutine tree", format!("qreg q[1];\ndef f0() a {{ }}\n{}f60() q[0];", (1..=60).map(|i| format!("def f{i}() a {{ f{0}() a; f{0}() a; }}\n", i - 1)).collect::<String>())),
        ("qasm gate tree", format!("OPENQASM 3.0;\nqubit q;\ngate g0 a {{ x a; }}\n{}g60 q;", (1..=60).map(|i| format!("gate g{i} a {{ g{0} a; g{0} a; }}\n", i - 1)).collect::<String>())),
        ("qasm gate chain", format!("OPENQASM 3.0;\nqubit q;\ngate g0 a {{ x a; }}\n{}g3000 q;", (1..=3000).map(|i| format!("gate g{i} a {{ inv @ g{} a; }}\n", i - 1)).collect::<String>())),
        ("qasm angle tree", format!("OPENQASM 3.0;\nqubit q;\ngate g0(t) a {{ rx(t) a; }}\n{}g60(1) q;", (1..=60).map(|i| format!("gate g{i}(t) a {{ g{}(t+t) a; }}\n", i - 1)).collect::<String>())),
        ("qasm powers", format!("OPENQASM 3.0;\nqubit q;\n{}x q;", "pow(2) @ ".repeat(60))),
        ("qasm controls", "OPENQASM 3.0;\nqubit q;\nctrl(9e18) @ ctrl(9e18) @ ctrl(9e18) @ x q;".into()),
        ("qasm sets", format!("OPENQASM 3.0;\nqubit q;\n{}x q;", "for uint i in {0, 1, 2, 3} ".repeat(40))),
        ("qasm if without braces", format!("OPENQASM 3.0;\nqubit q;\n{}x q;", "if (true) ".repeat(N))),
    ];
    let only = std::env::var("FUZZ_ONLY").ok();
    for (what, src) in cases.iter().filter(|(w, _)| only.as_deref().is_none_or(|o| o == *w)) {
        println!("{what}");
        // A normal thread: 2 MB of stack, like the ones of the server.
        std::thread::scope(|s| s.spawn(|| attempt(src)).join().unwrap());
    }
}
