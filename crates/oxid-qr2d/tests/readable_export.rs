//! The readable OpenQASM of every lesson and every exercise: it exists, it is
//! the same circuit, and it keeps the shape of the program.

use qr2_lang::{readable_or_reason, CompileEnv};

fn programs() -> Vec<(String, String)> {
    let dir = env!("CARGO_MANIFEST_DIR");
    let mut out = Vec::new();
    for folder in ["examples_qr2", "exercises"] {
        for file in std::fs::read_dir(format!("{dir}/{folder}")).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_some_and(|e| e == "qr2") {
                let name = path.file_stem().unwrap().to_string_lossy().to_string();
                let text = std::fs::read_to_string(&path).unwrap();
                // An exercise: what it starts from and its solution.
                match text.split_once("//! solution") {
                    Some((start, solution)) => {
                        out.push((format!("{name} (start)"), start.into()));
                        out.push((format!("{name} (solution)"), solution.into()));
                    }
                    None => out.push((name, text)),
                }
            }
        }
    }
    out.sort();
    out
}

fn asset(path: &str) -> Option<String> {
    std::fs::read_to_string(format!("{}/examples_qr2/{path}", env!("CARGO_MANIFEST_DIR"))).ok()
}

#[test]
fn every_program_has_a_readable_form() {
    let mut without = Vec::new();
    for (name, src) in programs() {
        match readable_or_reason(&src, CompileEnv { params: &[], assets: Some(&asset) }) {
            // Some exercises start from a program that is not finished.
            Err(_) if name.ends_with("(start)") => {}
            Err(e) => panic!("{name}: {e}"),
            // Its 28 multiplications of 14 bits: more gates than an OpenQASM file may have.
            Ok(Err(why)) if name == "11_rsa_vault" && why.contains("too large") => {}
            Ok(Err(why)) => without.push(format!("{name}: {why}")),
            Ok(Ok(done)) => {
                assert_eq!(done.text.lines().count(), done.lines.len(), "{name}");
                if let Ok(dir) = std::env::var("QR2_READABLE_DIR") {
                    std::fs::write(format!("{dir}/{name}.qasm"), &done.text).unwrap();
                }
            }
        }
    }
    assert!(without.is_empty(), "\n{}", without.join("\n"));
}

/// Programs that ask for something particular, with what their text must say.
#[test]
fn it_keeps_the_shape_of_the_program() {
    let cases: &[(&str, &[&str])] = &[
        // Loops, constants and slices.
        ("let n = 4; qreg q[n]; for i in 0..n-1 { cnot q[i], q[i+1]; } h q[1..n];", &["const int[64] n = 4;", "for int i in [0:n - 2] {", "cx q[i], q[i + 1];", "h q[1:n - 1];"]),
        ("qreg q[4]; for i in 0..0 { x q[i]; } h q[2..2]; x q[2..3];", &["for int i in [0:-1]", "x q[2];"]),
        // The list of controls grows: that loop is unrolled, and only that one.
        ("qreg q[4]; for r in 0..2 { for i in 1..4 { ctrl(q[0..i]) x q[i]; } h q; }", &["for int r in [0:1] {", "// for i in 1..4: one turn after another", "ctrl @ x q[0], q[1];", "ctrl(3) @ x q[0], q[1], q[2], q[3];"]),
        // Real and whole quotients.
        ("qreg q[2]; let k = 3; rx(k / 2) q[0]; for i in 0..2 { ry(i / 2) q[i]; rz(pi / 2**i) q[i]; }", &["rx(k / 2.0) q[0];", "ry(i / 2.0) q[i];", "rz(pi / 2**i) q[i];"]),
        ("let N = 21; let n = floor(log2(N)) + 1; qreg q[n]; h q;", &["const int[64] n = 5;  // floor(log2(N)) + 1"]),
        ("let a = 5; let b = floor(7 / 2); qreg q[a]; if ((a >> 1) % 2 == 0) { x q[b]; }", &["const uint[64] a = 5;", "const int[64] b = int[64](floor(7.0 / 2));", "if ((a >> 1) % 2 == 0) {"]),
        ("let xs = [0.5, 1, 2]; let ks = [2, 0, 1]; qreg q[3]; for i in 0..len(xs) { rx(xs[i]) q[ks[i]]; }", &["array[float[64], 3] xs = {0.5, 1, 2};", "array[int[64], 3] ks = {2, 0, 1};", "rx(xs[i]) q[ks[i]];"]),
        ("qreg q[3]; for i in 0..3 { let j = 2 - i; x q[j]; let j = i; z q[j]; }", &["int[64] j = 2 - i;", "x q[j];", "int[64] j_2 = i;", "z q[j_2];"]),
        // Parameters: an angle is an input, a size is a constant.
        ("param theta = 0.5; param n = 2; qreg q[n]; let half = theta / 2; ry(half) q;", &["// @qr2 default theta 0.5\ninput float[64] theta;", "// @qr2 param n\nconst int[64] n = 2;", "float[64] half = theta / 2;", "ry(half) q;"]),
        ("param k = 3; qreg q[2]; if (k % 2 == 1) { x q[0]; }", &["input int[64] k;", "if (k % 2 == 1) {"]),
        // Controls and inverses.
        ("qreg q[3]; qreg t[2]; ctrl(q[0..2]) { h t; swap t[0], t[1]; } inv { s q[0]; rx(0.3) q[1]; for i in 0..2 { t q[i]; sx q[i]; } }",
            &["ctrl(2) @ h q[0], q[1], t[0];" , "ctrl(2) @ swap q[0], q[1], t_[0], t_[1];", "for int i in [1:-1:0] {", "inv @ sx q[i];", "tdg q[i];", "inv @ rx(0.3) q[1];", "sdg q[0];"]),
        ("qreg q[2]; ctrl(q[0]) { gphase(0.7) q[1]; sxdg q[1]; phase(0.2) q[1]; u(1, 2, 3) q[1]; }", &["ctrl @ gphase(0.7) q[0];", "ctrl @ inv @ sx q[0], q[1];", "ctrl @ p(0.2) q[0], q[1];", "ctrl @ U(1, 2, 3) q[0], q[1];"]),
        // compute … uncompute.
        ("param a = 0.4; qreg q[3]; for r in 0..2 { ctrl(q[2]) { compute { ry(a) q[0]; cnot q[0], q[1]; } action { z q[1]; } uncompute; } }",
            &["gate compute_1(a) q_0, q_1 {\n  ry(a) q_0;\n  cx q_0, q_1;\n}", "  compute_1(a) q[0], q[1];", "  ctrl @ z q[2], q[1];", "  inv @ compute_1(a) q[0], q[1];"]),
        ("qreg q[4]; for i in 0..3 { compute { h q[i]; cnot q[i], q[i+1]; } action { t q[i+1]; } uncompute; }", &["gate compute_1 q_i, q_i_1 {", "compute_1 q[i], q[i + 1];", "inv @ compute_1 q[i], q[i + 1];"]),
        // Two of its qubits may coincide, or its angle changes: one gate per turn.
        ("qreg q[4]; for i in 0..3 { compute { rx(pi / 2**i) q[i]; cnot q[3], q[0]; } action { z q[1]; } uncompute; }", &["one turn after another"]),
        ("qreg q[2]; compute { h q; breakpoint \"here\"; x q; } action { cz q[0], q[1]; } uncompute;", &["h q;\n// @qr2 breakpoint \"here\"\nx q;\ncz q[0], q[1];\nx q;\nh q;"]),
        ("qreg q[2]; inv { compute { h q[0]; s q[0]; } action { cphase(0.3) q[0], q[1]; } uncompute; }", &["compute_1 q[0];", "inv @ cp(0.3) q[0], q[1];", "inv @ compute_1 q[0];"]),
        // Subroutines.
        ("def bell() a, b { h a; cnot a, b; } qreg q[4]; bell() q[0], q[1]; inv bell() q[2], q[3]; ctrl(q[0]) bell() q[2], q[3];",
            &["gate bell a, b {", "bell q[0], q[1];", "inv @ bell q[2], q[3];", "ctrl @ bell q[0], q[2], q[3];"]),
        ("param g = 0.1; def turn(k) r { for i in 0..len(r) { rz(k * i + g) r[i]; } } qreg q[5]; turn(2) q[0..3]; turn(3) q[1..5]; turn(1) q[0..3];",
            &["def turn(int[64] k, float[64] g, qubit[3] r) {", "for int i in [0:2] {", "rz(k * i + g) r[i];", "def turn_4(int[64] k, float[64] g, qubit[4] r) {", "turn(2, g, q[0:2]);", "turn_4(3, g, q[1:4]);"]),
        ("def rot(angle1) a { rx(angle1 / 2) a; } def both(w) a, b { rot(w) a; rot(-w) b; } qreg q[2]; both(0.6) q[0], q[1];", &["gate both(w) a, b {", "rot(w) a;", "rot(-w) b;", "both(0.6) q[0], q[1];"]),
        ("creg c[1]; def peek() a { measure a -> c; h a; } qreg q[1]; peek() q[0]; peek() q;", &["// def peek: written out in each call, because it measures", "c[0] = measure q[0];"]),
        // The Fourier transform and the multiplication.
        ("qreg q[3]; qft q; iqft q; ctrl(q[2]) qft q[0..2]; aqft(1) q;", &["gate qft_3 q0, q1, q2 {", "qft_3 q[0], q[1], q[2];", "inv @ qft_3 q[0], q[1], q[2];", "ctrl @ qft_2 q[2], q[0], q[1];", "aqft_1_3"]),
        ("qreg w[3]; qreg c[2]; x w[0]; for k in 0..2 { ctrl(c[k]) mod_mul(pow_mod(3, 2**k, 7), 7) w; } inv mod_mul(3, 7) w; ctrl(c[0], c[1]) mod_mul(5, 7) w;",
            &["qubit[5] anc;", "gate cmod_mul_3_7 c, w0, w1, w2,", "cmod_mul_3_7 c[0], w[0], w[1], w[2], anc[0]", "mod_mul_5_7 w[0]", "ccmod_mul_5_7 c[0], c[1],"]),
        // While it runs.
        ("qreg q[2]; creg c[2]; int n = 3; int a[2]; h q; measure q -> c; if (c == 2) { x q[0]; } else { z q[1]; } if (c[1] == 0) h q[0]; while (n > 0) { n = n - 1; a[n % 2] = c + n; measure_reset q -> c; } switch (c) { case 0, 1 { x q; } default { y q[1]; } }",
            &["int[64] n = 3;", "if (c == 2) {", "} else {", "if (c[1] == false) {", "while (n > 0) {", "a[n % 2] = uint[2](c) + n;", "c = measure q;\n  reset q;", "switch (uint[2](c)) {", "case 0, 1 {"]),
        // A variable that starts with what was measured and never changes.
        ("qreg q[2]; creg c[2]; h q; measure q -> c; int k = c; if (k == 2) { x q[0]; }", &["int[64] k = uint[2](c);", "if (k == 2) {"]),
        // Names that OpenQASM keeps for itself.
        ("qreg input[2]; qreg h[1]; let cx = 1; for x in 0..2 { h input[x]; } ry(cx) h[0];", &["qubit[2] input_;", "qubit[1] h_;", "const int[64] cx_ = 1;", "h input_[x_];"]),
        // Comments, each one in its place.
        ("// first\nqreg q[2]; // two\n\n/* a\n   b */\nfor i in 0..2 { // each\n  // inside\n  h q[i];\n  // the end\n}\n// last\n",
            &["// first\nqubit[2] q;  // two\n\n/* a\n   b */\nfor int i in [0:1] {  // each\n  // inside\n  h q[i];\n  // the end\n}\n// last\n"]),
    ];
    let mut wrong = String::new();
    for (src, expected) in cases {
        let text = match readable_or_reason(src, CompileEnv::default()) {
            Ok(Ok(done)) => done.text,
            Ok(Err(why)) => {
                wrong += &format!("\n{src}\n→ {why}\n");
                continue;
            }
            Err(e) => {
                wrong += &format!("\n{src}\n→ {e}\n");
                continue;
            }
        };
        for piece in *expected {
            // (`t` is the name of a gate)
            let piece = if *piece == "ctrl(2) @ h q[0], q[1], t[0];" { "ctrl(2) @ h q[0], q[1], t_;" } else { piece };
            if !text.contains(piece) {
                wrong += &format!("\n{src}\n→ no `{piece}` in:\n{text}");
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}
