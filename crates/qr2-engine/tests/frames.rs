//! Marcos de Pauli: la misma estadística que simular cada corrida, mucho más rápido.

use qr2_engine::rng::Rng64;
use qr2_engine::*;
use qr2_lang::{compile, CompileOptions, Fusion};
use std::collections::BTreeMap;
use std::sync::Arc;

fn shots(src: &str, kind: BackendKind, noise: Option<NoiseModel>, n: u64, threads: usize) -> ShotsReport {
    let options = match kind {
        BackendKind::Clifford => CompileOptions::clifford(),
        _ => CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() },
    };
    let p = Arc::new(compile(src, &options).unwrap_or_else(|e| panic!("no compila: {e}\n{src}")));
    run_shots(&p, kind, &EngineConfig::default(), noise, 11, n, threads, 1 << 30).unwrap()
}

/// Distancia de variación total entre dos histogramas.
fn tvd(a: &BTreeMap<u64, u64>, b: &BTreeMap<u64, u64>) -> f64 {
    let (na, nb) = (a.values().sum::<u64>() as f64, b.values().sum::<u64>() as f64);
    let keys: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).collect();
    keys.into_iter().map(|k| (*a.get(k).unwrap_or(&0) as f64 / na - *b.get(k).unwrap_or(&0) as f64 / nb).abs()).sum::<f64>() / 2.0
}

#[test]
fn un_ghz_de_200_qubits_sale_todo_cero_o_todo_uno() {
    let src = "qreg q[200]; creg c[3]; h q[0]; for i in 0..199 { cnot q[i], q[i+1]; } measure q[0] -> c[0]; measure q[100] -> c[1]; measure q[199] -> c[2];";
    let r = shots(src, BackendKind::Clifford, None, 100_000, 0);
    assert_eq!(r.strategy, "frames");
    assert_eq!(r.counts.keys().copied().collect::<Vec<_>>(), vec![0b000, 0b111]);
    let half = r.counts[&0] as f64 / 100_000.0;
    assert!((half - 0.5).abs() < 0.01, "{half}");
}

#[test]
fn la_tasa_de_error_coincide_con_la_formula() {
    // k esperas con despolarización p: X o Y dan vuelta el bit (2p/3 cada vez).
    // P(número impar de vueltas) = (1 − (1 − 4p/3)^k) / 2.
    let (p, k, n) = (0.03, 10, 400_000u64);
    let src = format!("qreg q[1]; creg c[1]; for i in 0..{k} {{ id q[0]; }} measure q[0] -> c[0];");
    let r = shots(&src, BackendKind::Clifford, Some(NoiseModel { p1: p, p2: 0.0, readout: 0.0 }), n, 0);
    assert_eq!(r.strategy, "frames");
    let got = *r.counts.get(&1).unwrap_or(&0) as f64 / n as f64;
    let expected = (1.0 - (1.0 - 4.0 * p / 3.0).powi(k)) / 2.0;
    assert!((got - expected).abs() < 0.003, "{got} vs {expected}");
    // Un error de lectura se suma por fuera: p_total = e + r − 2·e·r.
    let r = shots(&src, BackendKind::Clifford, Some(NoiseModel { p1: p, p2: 0.0, readout: 0.05 }), n, 0);
    let got = *r.counts.get(&1).unwrap_or(&0) as f64 / n as f64;
    let expected = expected + 0.05 - 2.0 * expected * 0.05;
    assert!((got - expected).abs() < 0.003, "con lectura: {got} vs {expected}");
}

#[test]
fn el_resultado_no_depende_de_los_hilos() {
    let src = "qreg q[4]; creg c[4]; h q[0]; cnot q[0], q[1]; measure q[1] -> c[0]; if (c[0] == 1) x q[2]; h q[3]; measure_reset q[3] -> c[1]; measure q[2] -> c[2]; measure q[0] -> c[3];";
    let noise = Some(NoiseModel { p1: 0.02, p2: 0.05, readout: 0.01 });
    let one = shots(src, BackendKind::Clifford, noise, 300_000, 1);
    let many = shots(src, BackendKind::Clifford, noise, 300_000, 0);
    assert_eq!(one.strategy, "frames");
    assert_eq!(one.counts, many.counts);
    assert_eq!(one.noise_events, many.noise_events);
}

#[test]
fn con_decisiones_en_ejecucion_vuelve_a_las_trayectorias() {
    let src = "qreg q[1]; creg c[1]; int k = 0; h q[0]; measure q[0] -> c[0]; while (k < 2) { k = k + 1; x q[0]; } measure q[0] -> c[0];";
    assert_eq!(shots(src, BackendKind::Clifford, None, 100, 0).strategy, "trajectories");
    // Una compuerta condicionada que no es un Pauli tampoco entra.
    let src = "qreg q[2]; creg c[1]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) h q[1]; measure q[1] -> c[0];";
    assert_eq!(shots(src, BackendKind::Clifford, None, 100, 0).strategy, "trajectories");
}

/// Un programa de Clifford al azar, con mediciones a mitad de camino,
/// reciclado de qubits y correcciones condicionadas.
fn random_program(rng: &mut Rng64) -> String {
    let n = 3 + (rng.next_u64() % 2) as usize;
    let mut src = format!("qreg q[{n}]; creg c[{n}];\n");
    let q = |rng: &mut Rng64| rng.next_u64() as usize % n;
    for _ in 0..14 + rng.next_u64() % 10 {
        let a = q(rng);
        let mut b = q(rng);
        while b == a {
            b = q(rng);
        }
        let line = match rng.next_u64() % 13 {
            0 | 1 => format!("h q[{a}];"),
            2 => format!("s q[{a}];"),
            3 => format!("sdg q[{a}];"),
            4 => format!("{} q[{a}];", ["x", "y", "z"][rng.next_u64() as usize % 3]),
            5 | 6 => format!("cnot q[{a}], q[{b}];"),
            7 => format!("cz q[{a}], q[{b}];"),
            8 => format!("swap q[{a}], q[{b}];"),
            9 => format!("measure q[{a}] -> c[{}];", q(rng)),
            10 => format!("measure_reset q[{a}] -> c[{}];", q(rng)),
            11 => format!("if (c[{}] == {}) {} q[{a}];", q(rng), rng.next_u64() % 2, ["x", "y", "z"][rng.next_u64() as usize % 3]),
            _ => format!("if (c == {}) x q[{a}];", rng.next_u64() % (1 << n)),
        };
        src.push_str(&line);
        src.push('\n');
    }
    for i in 0..n {
        src.push_str(&format!("measure q[{i}] -> c[{i}];\n"));
    }
    src
}

#[test]
fn circuitos_al_azar_dan_la_misma_estadistica_que_el_statevector() {
    let mut rng = Rng64::new(2026);
    let noises = [None, Some(NoiseModel { p1: 0.05, p2: 0.0, readout: 0.0 }), Some(NoiseModel { p1: 0.0, p2: 0.08, readout: 0.0 }), Some(NoiseModel { p1: 0.02, p2: 0.04, readout: 0.03 })];
    let n = 20_000;
    for case in 0..24 {
        let src = random_program(&mut rng);
        let noise = noises[case % noises.len()];
        let frames = shots(&src, BackendKind::Clifford, noise, n, 0);
        assert_eq!(frames.strategy, "frames", "{src}");
        let exact = shots(&src, BackendKind::ExactSoa, noise, n, 0);
        let d = tvd(&frames.counts, &exact.counts);
        assert!(d < 0.05, "caso {case} ({noise:?}): distancia {d:.3}\n{src}\nmarcos {:?}\nexacto {:?}", frames.counts, exact.counts);
    }
}
