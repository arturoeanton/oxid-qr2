//! Damaged programs for the fuzz tests of the compiler and of the engine.

use std::path::Path;

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

pub fn corpus() -> Vec<String> {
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

/// A program of `corpus` with a few random injuries.
pub fn mutate(corpus: &[String], rng: &mut Rng) -> String {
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
