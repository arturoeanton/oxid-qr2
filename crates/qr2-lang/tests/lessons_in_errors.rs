//! Every error of the OpenQASM importer about something it does not read says how to
//! write it in a way that it does, with an example; and the example works.
use qr2_lang::{compile, CompileOptions};

const HEAD: &str = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[4] q;\nbit[2] c;\n";

fn error(program: &str) -> String {
    let src = if program.starts_with("OPENQASM") { program.to_string() } else { format!("{HEAD}{program}") };
    match compile(&src, &CompileOptions::exact()) {
        Err(e) => e.msg,
        Ok(_) => String::new(),
    }
}

#[test]
fn each_rejection_teaches_a_form_that_works() {
    // What is rejected, a piece of the example in the error, and a program that follows it.
    let cases: &[(&str, &str, &str)] = &[
        ("float t = 0.5; h q[0]; t = t + 1; rz(t) q[0];", "if (c[0] == 1) { rz(pi / 4) q[0]; }", "c[0] = measure q[1]; if (c[0] == 1) { rz(pi / 4) q[0]; } for int k in [0:3] { rz(pi * k / 8) q[0]; }"),
        ("angle t = 0.5; h q[0]; t = t + 1; rz(t) q[0];", "const angle t = …;", "const angle t = 0.5; rz(t) q[0];"),
        ("array[int[32], 2, 3] a;", "array[int[32], 6] a = {1, 2, 3, 4, 5, 6};", "array[int[32], 6] a = {1, 2, 3, 4, 5, 6}; if (a[3 * 1 + 2] == 6) { x q[0]; }"),
        ("extern f(int[32]) -> int[32];", "def f(int[32] n) -> int[32] { return n + 1; }", "def f(int[32] n) -> int[32] { return n + 1; }\nint[32] k; k = f(2); if (k == 3) { x q[0]; }"),
        ("while (c[0] == 0) { h q[0]; c[0] = measure q[0]; break; }", "bool more = true; while (more)", "bool more = true; while (more) { h q[0]; c[0] = measure q[0]; if (c == 1) { more = false; } }"),
        ("for int i in [0:3] { if (i == 2) { continue; } x q[i]; }", "for int i in [0:3] { if (i != 2) {", "for int i in [0:3] { if (i != 2) { x q[i]; } }"),
        ("c = measure q[0:1]; end; x q[0];", "if (c == 0) {", "c = measure q[0:1]; if (c == 0) { x q[0]; }"),
        ("opaque mine(t) a, b;", "gate mine(t) a, b { cx a, b; rz(t) b; }", "gate mine(t) a, b { cx a, b; rz(t) b; }\nmine(0.5) q[0], q[1];"),
        ("complex[float[64]] z = 1;", "const float re = 0.6; const float im = 0.8;", "const float re = 0.6; const float im = 0.8; rx(re) q[0];"),
        ("c[0:1] = 1;", "c = \"01\";", "c = \"01\"; if (c[0] == 1) { x q[0]; }"),
        ("c[0:1] = 1;", "c[0] = 1; c[1] = 0;", "c[0] = 1; c[1] = 0;"),
        ("def f(bit m, qubit a) { if (m == 1) { x a; } }", "if (c[0] == 1) { f(q[0]); }", "def f(qubit a) { x a; }\nc[0] = measure q[1]; if (c[0] == 1) { f(q[0]); }"),
        ("def f(duration d, qubit a) { x a; }", "def f(float t, qubit[2] r) { rx(t) r; }", "def f(float t, qubit[2] r) { rx(t) r; }\nf(0.5, q[0:1]);"),
        ("def f(qubit a, qubit b) { cx a, b; }\nf q[0], q[1];", "`f(q[0], q[1]);`", "def f(qubit a, qubit b) { cx a, b; }\nf(q[0], q[1]);"),
        ("def f(qubit a) -> bit { return measure a; }\nc[0] = f q[0];", "c[0] = f(q[0]);", "def f(qubit a) -> bit { return measure a; }\nc[0] = f(q[0]);"),
        ("def f(int n, qubit a) -> bit { if (n == 1) { return measure a; } return 0; }", "int r = 0; if (n == 1) { r = 5; } return r;", "def f(int n) -> int { int r = 0; if (n == 1) { r = 5; } return r; }\nint k; k = f(1);"),
        ("def f(qubit a) -> bit { x a; }", "def f(qubit q) -> bit { return measure q; }", "def f(qubit q) -> bit { return measure q; }\nc[0] = f(q[0]);"),
        ("let a = q[0:1] ++ q[3:3];", "qubit[5] all; let a = all[0:2]; let b = all[3:4];", "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[5] all; let a = all[0:2]; let b = all[3:4]; x a; h b;"),
        ("let a = q[0:1]; let a = q[1:2];", "let a_2 = …;", "let a = q[0:1]; let a_2 = q[1:2]; x a_2;"),
        ("let a = q[0:3]; x a[0:2:3];", "for int i in [0:2:3] { x a[i]; }", "let a = q[0:3]; for int i in [0:2:3] { x a[i]; }"),
        ("x q[0:2:3];", "for int i in [0:2:3] { x q[i]; }", "for int i in [0:2:3] { x q[i]; }"),
        ("x q[{0, 2}];", "for int i in {0, 2} { x q[i]; }", "for int i in {0, 2} { x q[i]; }"),
        ("gate g a { x a; x q; }", "gate mine a, q { … }", "gate mine a, q { x a; x q; }\nmine q[0], q[1];"),
        ("gate g { }", "gate g a, b { cx a, b; }", "gate g a, b { cx a, b; }\ng q[0], q[1];"),
        ("ctrl(2) @ x q[0], q[1];", "ctrl(2) @ x q[0], q[1], q[2];", "ctrl(2) @ x q[0], q[1], q[2];"),
        ("ctrl(0) @ x q[0], q[1];", "ctrl(2) @ x q[0], q[1], q[2];", "ctrl(2) @ x q[0], q[1], q[2];"),
        ("inv x q[0];", "ctrl @ inv @ s q[0], q[1];", "ctrl @ inv @ s q[0], q[1]; pow(2) @ x q[0];"),
        ("u q[0];", "u(pi / 2, pi / 2, pi / 2) q[0];", "u(pi / 2, pi / 2, pi / 2) q[0];"),
        ("cswap q[0], q[1];", "cswap q[0], q[1], q[2];", "cswap q[0], q[1], q[2];"),
        ("measure q[0];", "c = measure q;", "c = measure q[0:1];"),
        ("bit[3] d = \"01\";", "bit[3] d = \"011\";", "bit[3] d = \"011\"; if (d == 3) { x q[0]; }"),
        // Gates that do not exist, or that belong to `.qr2`.
        ("qft_3 q[0], q[1], q[2];", "include \"qr2.inc\";", "include \"qr2.inc\";\nqft_3 q[0], q[1], q[2];"),
        ("iqft q;", "inv @ qft_3 q[0], q[1], q[2];", "include \"qr2.inc\";\ninv @ qft_3 q[0], q[1], q[2];"),
        ("measure_reset q[0];", "c[0] = measure q[0]; reset q[0];", "c[0] = measure q[0]; reset q[0];"),
        ("iswap q[0], q[1];", "gate iswap a, b { s a; s b; h a; cx a, b; cx b, a; h b; }", "gate iswap a, b { s a; s b; h a; cx a, b; cx b, a; h b; }\niswap q[0], q[1];"),
        ("mcx q[0], q[1];", "ctrl(3) @ x q[0], q[1], q[2], q[3];", "ctrl(3) @ x q[0], q[1], q[2], q[3];"),
        ("csdg q[0], q[1];", "ctrl @ sdg q[0], q[1];", "ctrl @ sdg q[0], q[1];"),
        ("ccz q[0], q[1], q[2];", "ctrl(2) @ z q[0], q[1], q[2];", "ctrl(2) @ z q[0], q[1], q[2];"),
        ("H q[0];", "Define it first", "gate H a { h a; }\nH q[0];"),
        ("cnott q[0], q[1];", "Define it first", "cnot q[0], q[1];"),
        ("swpa q[0], q[1];", "Did you mean `swap`?", "swap q[0], q[1];"),
        ("gate magic a { h a; }\nmagik q[0];", "Did you mean `magic`?", "gate magic a { h a; }\nmagic q[0];"),
        ("delay[10 parsecs] q[0];\nrx(2im) q[0];", "const float im = 2;", "const float im = 2; rx(im) q[0]; delay[100ns] q[0];"),
        ("rx($0) q[0];", "", "h q[0];"),
    ];
    let mut wrong = Vec::new();
    for (bad, piece, good) in cases {
        let said = error(bad);
        if said.is_empty() {
            wrong.push(format!("{bad}\n  is not an error"));
        } else if !said.contains(piece) {
            wrong.push(format!("{bad}\n  said: {said}\n  and not: {piece}"));
        }
        let after = error(good);
        if !after.is_empty() {
            wrong.push(format!("{good}\n  should work, and said: {after}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Bits that start with a value, or get one written in binary.
#[test]
fn bits_with_a_value() {
    let same = |a: &str, b: &str| {
        let of = |p: &str| compile(&format!("{HEAD}{p}"), &CompileOptions::exact()).unwrap_or_else(|e| panic!("{p}: {}", e.msg));
        assert_eq!(format!("{:?}", of(a).ops), format!("{:?}", of(b).ops), "{a}");
    };
    same("bit[2] f = \"01\"; if (f[0] == 1) { x q[0]; }", "bit[2] f; f[0] = 1; if (f[0] == 1) { x q[0]; }".replace("f[0] = 1;", "f = 1;").as_str());
    same("bit b = 1; if (b) { x q[0]; }", "bit b; b = 1; if (b) { x q[0]; }");
    same("bit b = true; if (b) { x q[0]; }", "bit b; b = 1; if (b) { x q[0]; }");
    same("bit[4] f = \"0000\"; h q[0];", "bit[4] f; h q[0];");
    same("c = measure q[0:1]; if (c == \"10\") { x q[2]; }", "c = measure q[0:1]; if (c == 2) { x q[2]; }");
}
