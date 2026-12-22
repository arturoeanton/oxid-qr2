//! The compiler against damaged programs. Whatever it receives, it must
//! answer with a program or an error message: never panic, never hang.
//!
//! Every lesson and exercise is mutated at random (tokens deleted, repeated,
//! swapped, replaced by awkward ones). The seeds are fixed, so a failure can be
//! repeated. For a longer hunt:
//!
//!     FUZZ_ROUNDS=20000 cargo test --release -p qr2-lang --test fuzz -- --nocapture

use qr2_lang::{compile, estimate_resources, export_qasm, resources::Assumptions, CompileEnv, CompileOptions};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn corpus() -> Vec<String> {
    let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxid-qr2d");
    let mut files: Vec<_> = ["examples_qr2", "exercises"].iter().flat_map(|d| std::fs::read_dir(server.join(d)).unwrap()).map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "qr2" || e == "qasm")).collect();
    files.sort();
    let mut out: Vec<String> = files.iter().map(|p| std::fs::read_to_string(p).unwrap()).map(|t| t.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")).collect();
    out.extend(SNIPPETS.iter().map(|s| s.to_string()));
    out
}

/// Constructs that the lessons use little.
const SNIPPETS: &[&str] = &[
    "qreg q[3];\ncreg c[3];\nint k = 0;\nint a[4];\nwhile (k < 4) { a[k] = k * k; k = k + 1; }\nif (a[2] == 4) { x q[0]; } else { h q; }\nswitch (c) { case 0, 1 { x q[1]; } default { z q[2]; } }\nmeasure q -> c;",
    "qreg q[4];\nlet xs = [1, 2, 3];\nfor i in 0..len(xs) { ry(xs[i] * pi / 7) q[i]; }\nctrl(q[0], q[1]) { h q[2]; swap q[2], q[3]; }\ninv { compute { h q[0]; } action { cphase(pi/8) q[0], q[1]; } uncompute; }",
    "def pair(t) a, b { ry(t) a; cnot a, b; }\nqreg q[6];\npair(0.3) q[0], q[1];\nqft q[0..4];\niqft q[2..6];\nmeasure_reset q[0] -> c[0];\ncreg c[1];",
    "qreg w[4];\nqreg e[1];\nx w[0];\nctrl(e[0]) mod_mul(7, 15) w;\nmod_mul(pow(7, 2) % 15, 15) w;\nlet inv7 = mod_inv(7, 15);\nlet g = gcd(12, 18) + pow_mod(3, 5, 7);",
    "OPENQASM 3.0;\ninclude \"stdgates.inc\";\ninput float th;\nconst uint n = 3;\nqubit[n] q;\nbit[n] c;\ngate g(a) x, y { rx(a/2) x; ctrl @ rz(a) x, y; }\ndef f(qubit a, angle b) -> bit { bit r; rx(b) a; r = measure a; return r; }\nfor uint i in [0:n-1] { h q[i]; }\ng(pi/3) q[0], q[1];\ninv @ pow(2) @ s q[2];\nnegctrl(2) @ x q[0], q[1], q[2];\nif (c[0] == 1) { x q[1]; }\nwhile (c != 3) { c = measure q; }\nswitch (int(c)) { case 1 { x q[0]; } default { z q[0]; } }",
    "OPENQASM 2.0;\ninclude \"qelib1.inc\";\nqreg q[3];\ncreg c[3];\ngate maj a,b,c { cx c,b; cx c,a; ccx a,b,c; }\nmaj q[0],q[1],q[2];\nif(c==3) u3(pi/2,-pi/4,0.1) q[0];\nbarrier q;\nopaque o a;\nmeasure q -> c;\nreset q[1];",
];

const AWKWARD: &[&str] = &[
    "0", "-1", "1", "63", "64", "65", "4096", "4097", "4294967296", "9223372036854775807", "-9223372036854775808", "18446744073709551616", "1e308", "1e-320", "1e999", "0.5", "1/0", "0/0", "sqrt(-1)", "2**1000", "2**63", "-2**63", "(", ")", "{", "}", "[", "]", ";", ",", "..", "=", "==",
    "->", "-", "*", "/", "%", "**", "\"", "\"\"\"", "/*", "*/", "//", "@", "q", "q[0]", "q[0..1]", "q[3..1]", "q[0..1000000000]", "c", "pi", "h", "x", "ctrl", "inv", "ctrl(q[0])", "compute", "action", "uncompute", "for i in 0..1000000000 {", "for i in 0..q {", "while (1) {", "if (c == 0) {", "else", "int", "let", "param", "qreg", "creg", "def", "qft", "iqft",
    "mod_mul(7, 15)", "mod_mul(0, 0)", "mod_inv(2, 4)", "pow_mod(2, -1, 5)", "gcd(0, 0)", "pow(2, 1000)", "len(q)", "measure", "measure_reset", "reset", "breakpoint", "ui", "html", "é", "∞", "\u{0}", "\u{202e}", "input", "gate", "pow(1000000000) @", "pow(0.5) @", "negctrl @", "ctrl(64) @", "bit", "qubit[1000000000]", "int[128]", "float", "return", "box", "delay[1ns]",
];

fn tokens(src: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in src.chars() {
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
        match out.last_mut() {
            Some(t) if t.chars().last().is_some_and(word) && word(c) => t.push(c),
            _ => out.push(c.into()),
        }
    }
    out
}

fn mutate(corpus: &[String], rng: &mut Rng) -> String {
    let mut t = tokens(&corpus[rng.below(corpus.len())]);
    for _ in 0..1 + rng.below(5) {
        let i = rng.below(t.len());
        match rng.below(8) {
            0 => drop(t.drain(i..(i + 1 + rng.below(6)).min(t.len()))),
            1 => {
                let piece: Vec<_> = t[i..(i + 1 + rng.below(30)).min(t.len())].to_vec();
                let at = rng.below(t.len());
                t.splice(at..at, piece);
            }
            2 => {
                let j = rng.below(t.len());
                t.swap(i, j);
            }
            3 => t.truncate(i.max(1)),
            4 => {
                let other = tokens(&corpus[rng.below(corpus.len())]);
                let from = rng.below(other.len());
                t.splice(i..i, other[from..(from + 40).min(other.len())].to_vec());
            }
            _ => {
                let word = format!(" {} ", AWKWARD[rng.below(AWKWARD.len())]);
                if rng.below(3) == 0 { t.insert(i, word) } else { t[i] = word }
            }
        }
        if t.is_empty() {
            t.push(";".into());
        }
    }
    t.concat()
}

fn attempt(src: &str) {
    let small = CompileOptions { max_qubits: 24, fuse_max_qubits: 4, ..CompileOptions::exact() };
    let _ = compile(src, &small);
    let _ = compile(src, &CompileOptions::mps());
    let _ = compile(src, &CompileOptions { max_qubits: 24, ..CompileOptions::hybrid() });
    let _ = estimate_resources(src, CompileEnv::default(), Assumptions::default());
    if let Ok(qasm) = export_qasm(src, CompileEnv::default()) {
        // What is exported can be read back.
        if let Err(e) = compile(&qasm, &CompileOptions { max_qubits: 4096, ..CompileOptions::clifford() }) {
            panic!("the exported program does not compile: line {}: {}", e.line, e.msg);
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
