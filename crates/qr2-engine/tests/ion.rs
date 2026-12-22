//! The translator to ion traps does not change the physics: the native
//! circuit, simulated, gives the probabilities of the program it came from.

use qr2_engine::*;
use qr2_lang::ion::{to_ions, Entangler};
use qr2_lang::{compile, CompileOptions, Fusion, OpKind, Program};
use std::collections::BTreeMap;
use std::sync::Arc;

fn lowered(source: &str) -> Program {
    let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    compile(source, &options).unwrap_or_else(|e| panic!("does not compile: {e}\n{source}"))
}

/// Probability of each value of the classical bits, for a program that measures at the end.
fn probabilities(program: &Program) -> Vec<f64> {
    let mut gates = program.clone();
    let mut wires = Vec::new();
    gates.ops.retain(|op| match op.kind {
        OpKind::Measure { q, c, .. } => {
            wires.push((q, c));
            false
        }
        _ => true,
    });
    let backend = create_backend(BackendKind::ExactSoa, gates.n_qubits, &EngineConfig::default()).unwrap();
    let mut machine = Machine::new(Arc::new(gates), backend, Some(1));
    machine.run_to_end().unwrap();
    let mut out = vec![0.0; 1 << program.n_clbits];
    for basis in 0..1u64 << program.n_qubits {
        let bits = wires.iter().fold(0, |acc, (q, c)| acc | ((basis >> q) & 1) << c);
        out[bits as usize] += machine.backend.amplitude(basis).norm_sqr();
    }
    out
}

fn same_physics(source: &str) {
    let program = lowered(source);
    let expected = probabilities(&program);
    for entangler in [Entangler::Zz, Entangler::Ms] {
        let ions = to_ions(&program, entangler).unwrap();
        for (how, got) in [("native", probabilities(&ions.native_program(&program))), ("OpenQASM", in_qasm(&ions, &program))] {
            for (bits, (p, q)) in expected.iter().zip(&got).enumerate() {
                assert!((p - q).abs() < 2e-5, "{entangler:?}, {how}: P({bits:b}) is {p} and the translation gives {q}\n{source}");
            }
        }
    }
}

/// The same from the OpenQASM text, whose bit `k` is measurement number `k`.
fn in_qasm(ions: &qr2_lang::ion::IonCircuit, program: &Program) -> Vec<f64> {
    let mut out = vec![0.0; 1 << program.n_clbits];
    for (value, p) in probabilities(&lowered(&ions.qasm3())).into_iter().enumerate() {
        let bits = ions.measured.iter().enumerate().fold(0, |acc, (k, (_, c))| acc | ((value >> k) & 1) << c);
        out[bits] += p;
    }
    out
}

#[test]
fn ion_circuits_give_the_same_probabilities() {
    for body in [
        "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1];",
        "qreg q[4]; creg c[4]; h q; cnot q[0], q[3]; t q[3]; cz q[1], q[3]; ry(0.7) q[2]; cnot q[3], q[0]; h q;",
        "qreg q[3]; creg c[3]; h q[0]; ry(1.1) q[1]; x q[2]; ccx q[0], q[1], q[2]; swap q[0], q[2]; h q;",
        "qreg q[4]; creg c[4]; x q[0]; h q[2]; rx(0.4) q[3]; qft q; h q;",
        "qreg q[3]; creg c[3]; h q; ctrl(q[0]) ry(0.9) q[2]; cphase(1.3) q[2], q[0]; ctrl(q[1]) rz(0.5) q[0]; ctrl(q[2]) sx q[1]; ctrl(q[0]) y q[1]; h q;",
        "qreg q[5]; creg c[5]; h q; ctrl(q[0..4]) z q[4]; h q; sdg q[1]; ctrl(q[4], q[0]) rx(0.3) q[2]; h q;",
        "qreg q[2]; creg c[2]; h q; cphase(-2.9) q[0], q[1]; cphase(3.1) q[1], q[0]; cphase(2.2) q[0], q[1]; h q;",
    ] {
        same_physics(&format!("{body} measure q -> c;"));
    }
}

#[test]
fn random_circuits_give_the_same_probabilities() {
    let mut rng = qr2_engine::rng::Rng64::new(20261222);
    for _ in 0..150 {
        let n = 2 + rng.next_u64() % 3;
        let mut source = format!("qreg q[{n}]; creg c[{n}]; h q;\n");
        for _ in 0..4 + rng.next_u64() % 20 {
            let a = rng.next_u64() % n;
            let b = (a + 1 + rng.next_u64() % (n - 1)) % n;
            let angle = rng.next_f64() * 12.0 - 6.0;
            source += &match rng.next_u64() % 13 {
                0 => format!("h q[{a}];"),
                1 => format!("x q[{a}];"),
                2 => format!("s q[{a}];"),
                3 => format!("tdg q[{a}];"),
                4 => format!("rx({angle}) q[{a}];"),
                5 => format!("ry({angle}) q[{a}];"),
                6 => format!("cnot q[{a}], q[{b}];"),
                7 => format!("cz q[{a}], q[{b}];"),
                8 => format!("swap q[{a}], q[{b}];"),
                9 => format!("cphase({angle}) q[{a}], q[{b}];"),
                10 => format!("ctrl(q[{a}]) ry({angle}) q[{b}];"),
                11 => format!("ctrl(q[{a}]) u({angle}, 0.4, 1.7) q[{b}];"),
                _ => format!("sx q[{a}];"),
            };
        }
        // The last layer turns phases into probabilities: a wrong phase shows.
        same_physics(&format!("{source}\nrx(0.9) q; h q; measure q -> c;"));
    }
}

/// Measured, reset and used again: the counts of the program and of both translations.
#[test]
fn measurements_in_the_middle_keep_their_bits() {
    let source = "qreg q[2]; creg c[3]; ry(1.0) q[0]; measure_reset q[0] -> c[2]; h q[0]; cnot q[0], q[1]; measure q[0] -> c[0]; measure q[1] -> c[1];";
    let program = lowered(source);
    let counts = |program: &Program, map: &dyn Fn(u64) -> u64| -> BTreeMap<u64, f64> {
        let report = run_shots(&Arc::new(program.clone()), BackendKind::ExactSoa, &EngineConfig::default(), None, 5, 20_000, 0, 1 << 30).unwrap();
        let mut out = BTreeMap::new();
        for (bits, n) in report.counts {
            *out.entry(map(bits)).or_insert(0.0) += n as f64 / 20_000.0;
        }
        out
    };
    let expected = counts(&program, &|bits| bits);
    for entangler in [Entangler::Zz, Entangler::Ms] {
        let ions = to_ions(&program, entangler).unwrap();
        assert!(ions.mid_measurements);
        let read = lowered(&ions.qasm3());
        let start = read.cregs.iter().find(|r| r.name == "c").unwrap().start;
        let from_text = |bits: u64| ions.measured.iter().enumerate().fold(0, |acc, (k, (_, c))| acc | ((bits >> start >> k) & 1) << c);
        for got in [counts(&ions.native_program(&program), &|bits| bits), counts(&read, &from_text)] {
            assert_eq!(got.keys().collect::<Vec<_>>(), expected.keys().collect::<Vec<_>>());
            assert!(got.iter().all(|(bits, p)| (p - expected[bits]).abs() < 0.02), "{got:?} instead of {expected:?}");
        }
    }
}
