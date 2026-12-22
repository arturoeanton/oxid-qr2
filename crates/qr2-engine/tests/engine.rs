//! Tests del motor: unitariedad, corrección de los kernels paralelos contra un
//! simulador de referencia ingenuo, equivalencia SoA ↔ MPS y oráculo ↔ compuertas.

use qr2_engine::rng::Rng64;
use qr2_engine::*;
use qr2_lang::math::*;
use qr2_lang::{compile, CompileOptions, Fusion, OpKind};
use std::sync::Arc;

fn machine(src: &str, kind: BackendKind, seed: u64) -> Machine {
    let opts = match kind {
        BackendKind::ExactSoa => CompileOptions::exact(),
        BackendKind::HybridOracle => CompileOptions::hybrid(),
        BackendKind::Mps => CompileOptions::mps(),
        BackendKind::Clifford => CompileOptions::clifford(),
        BackendKind::Camps => CompileOptions::camps(),
        _ => CompileOptions::exact(),
    };
    let p = Arc::new(compile(src, &opts).unwrap_or_else(|e| panic!("no compila: {e}")));
    let b = create_backend(kind, p.n_qubits, &EngineConfig::default()).unwrap();
    Machine::new(p, b, Some(seed))
}

fn run(src: &str, kind: BackendKind) -> Machine {
    let mut m = machine(src, kind, 1);
    m.run_to_end().unwrap();
    m
}

// ---------------------------------------------------------------------------
// Simulador de referencia: lo más simple posible, en f64, sin paralelismo.
// ---------------------------------------------------------------------------

struct Naive(Vec<C64>);

impl Naive {
    fn new(n: usize) -> Self {
        let mut v = vec![C64::ZERO; 1 << n];
        v[0] = C64::ONE;
        Naive(v)
    }
    fn gate(&mut self, m: &Mat2, t: usize, cmask: usize) {
        for i in 0..self.0.len() {
            if i >> t & 1 == 0 && i & cmask == cmask {
                let (a, b) = (self.0[i], self.0[i | 1 << t]);
                self.0[i] = m[0][0] * a + m[0][1] * b;
                self.0[i | 1 << t] = m[1][0] * a + m[1][1] * b;
            }
        }
    }
    fn gate2(&mut self, a: usize, b: usize, m: &Mat4) {
        for i in 0..self.0.len() {
            if i >> a & 1 == 0 && i >> b & 1 == 0 {
                let idx = [i, i | 1 << a, i | 1 << b, i | 1 << a | 1 << b];
                let v = idx.map(|k| self.0[k]);
                for r in 0..4 {
                    self.0[idx[r]] = (0..4).fold(C64::ZERO, |acc, c| acc + m[r][c] * v[c]);
                }
            }
        }
    }
    fn apply(&mut self, op: &OpKind) {
        let mask = |c: &[u32]| c.iter().fold(0usize, |m, &q| m | 1 << q);
        match op {
            OpKind::Gate { m, target, controls, .. } => self.gate(m, *target as usize, mask(controls)),
            OpKind::Gate2 { a, b, m } => self.gate2(*a as usize, *b as usize, m),
            OpKind::Swap { a, b, controls } => {
                let (a, b) = (*a as usize, *b as usize);
                for i in 0..self.0.len() {
                    if i >> a & 1 == 1 && i >> b & 1 == 0 && i & mask(controls) == mask(controls) {
                        self.0.swap(i, i ^ (1 << a) ^ (1 << b));
                    }
                }
            }
            _ => unreachable!(),
        }
    }
}

fn random_u(rng: &mut Rng64) -> Mat2 {
    let a = |r: &mut Rng64| r.next_f64() * 6.283;
    mat2_mul(&gate_rz(a(rng)), &mat2_mul(&gate_ry(a(rng)), &gate_rz(a(rng))))
}

/// Circuito aleatorio que mezcla todos los tipos de op y ejercita strides
/// bajos, altos, y pares (lo, hi) en los tres regímenes del driver de 2 qubits.
fn random_ops(n: u32, count: usize, seed: u64) -> Vec<OpKind> {
    let mut rng = Rng64::new(seed);
    let mut ops = Vec::new();
    let pick = |rng: &mut Rng64, k: usize| -> Vec<u32> {
        let mut v: Vec<u32> = Vec::new();
        while v.len() < k {
            // Sesgo hacia los extremos (qubits más bajos y más altos).
            let q = match rng.next_u64() % 3 {
                0 => rng.next_u64() % 3,
                1 => n as u64 - 1 - rng.next_u64() % 3,
                _ => rng.next_u64() % n as u64,
            } as u32;
            if !v.contains(&q) {
                v.push(q);
            }
        }
        v
    };
    for q in 0..n {
        ops.push(OpKind::Gate { name: "h", m: gate_h(), target: q, controls: vec![] });
    }
    for _ in 0..count {
        match rng.next_u64() % 8 {
            0 | 1 => {
                let q = pick(&mut rng, 1);
                ops.push(OpKind::Gate { name: "u", m: random_u(&mut rng), target: q[0], controls: vec![] });
            }
            2 => {
                let q = pick(&mut rng, 2);
                ops.push(OpKind::Gate { name: "x", m: gate_x(), target: q[0], controls: vec![q[1]] });
            }
            3 => {
                let q = pick(&mut rng, 3);
                ops.push(OpKind::Gate { name: "phase", m: gate_phase(rng.next_f64() * 3.0), target: q[0], controls: vec![q[1], q[2]] });
            }
            4 => {
                let q = pick(&mut rng, 3);
                ops.push(OpKind::Gate { name: "u", m: random_u(&mut rng), target: q[0], controls: vec![q[1], q[2]] });
            }
            5 => {
                let q = pick(&mut rng, 3);
                let controls = if rng.next_u64() % 2 == 0 { vec![] } else { vec![q[2]] };
                ops.push(OpKind::Swap { a: q[0], b: q[1], controls });
            }
            _ => {
                let q = pick(&mut rng, 2);
                let m = mat4_mul(
                    &mat4_embed_1q(&random_u(&mut rng), true),
                    &mat4_mul(&mat4_controlled(&gate_x(), true), &mat4_embed_1q(&random_u(&mut rng), false)),
                );
                ops.push(OpKind::Gate2 { a: q[0], b: q[1], m: Box::new(m) });
            }
        }
    }
    ops
}

#[test]
fn kernels_paralelos_coinciden_con_referencia() {
    // n = 6 → camino secuencial; n = 16 y 18 → caminos paralelos (stride bajo, alto y ambos altos).
    for (n, count) in [(6u32, 300), (16, 160), (18, 160)] {
        let ops = random_ops(n, count, 42 + n as u64);
        let mut fast = CpuSoaBackend::new(n as usize, 0).unwrap();
        let mut slow = Naive::new(n as usize);
        for op in &ops {
            fast.apply(op).unwrap();
            slow.apply(op);
        }
        let mut worst = 0f64;
        for (i, s) in slow.0.iter().enumerate() {
            worst = worst.max((fast.amplitude(i as u64) - *s).abs());
        }
        assert!(worst < 2e-5, "n={n}: diferencia máxima {worst}");
        // Unitariedad: ||ψ||² = 1 ± 1e-5 aun guardando en f32.
        let norm = fast.norm_sqr();
        assert!((norm - 1.0).abs() < 1e-5, "n={n}: norma² = {norm}");
    }
}

#[test]
fn bell_y_bloch() {
    let mut m = run("qreg q[2]; h q[0]; cnot q[0], q[1];", BackendKind::ExactSoa);
    let s = std::f64::consts::FRAC_1_SQRT_2;
    assert!((m.backend.amplitude(0).re - s).abs() < 1e-6);
    assert!((m.backend.amplitude(3).re - s).abs() < 1e-6);
    assert!(m.backend.amplitude(1).abs() < 1e-7);
    let snap = m.backend.snapshot(4);
    // Cada mitad de un par de Bell está máximamente mezclada: pureza ½.
    for q in &snap.qubits {
        assert!((q.purity - 0.5).abs() < 1e-6 && (q.p1 - 0.5).abs() < 1e-6);
    }
    assert_eq!(snap.top.len(), 2);

    // |+i> = S·H|0>: y = +1 (verifica la convención de signo de ρ).
    let mut m = run("qreg q[1]; h q[0]; s q[0];", BackendKind::ExactSoa);
    let q = m.backend.snapshot(0).qubits[0];
    assert!((q.y - 1.0).abs() < 1e-6 && q.x.abs() < 1e-6 && (q.purity - 1.0).abs() < 1e-6);
}

#[test]
fn qft_coincide_con_la_formula() {
    // QFT|x> = 2^{-n/2} Σ_k e^{2πi·x·k/2^n} |k>
    let n = 6;
    for x in [0u64, 1, 5, 37, 63] {
        let prep: String = (0..n).filter(|i| x >> i & 1 == 1).map(|i| format!("x q[{i}];")).collect();
        let mut m = run(&format!("qreg q[{n}]; {prep} qft q;"), BackendKind::ExactSoa);
        let dim = 1u64 << n;
        for k in 0..dim {
            let want = C64::from_polar(1.0 / (dim as f64).sqrt(), 2.0 * std::f64::consts::PI * (x * k) as f64 / dim as f64);
            assert!((m.backend.amplitude(k) - want).abs() < 1e-6, "x={x} k={k}");
        }
        // iqft deshace qft; la QFT aproximada con cutoff amplio también.
        let mut m = run(&format!("qreg q[{n}]; {prep} qft q; iqft q;"), BackendKind::ExactSoa);
        assert!((m.backend.amplitude(x).re - 1.0).abs() < 1e-5);
        let mut m = run(&format!("qreg q[{n}]; {prep} aqft(4) q; inv {{ aqft(4) q; }}"), BackendKind::ExactSoa);
        assert!((m.backend.amplitude(x).re - 1.0).abs() < 1e-5);
    }
}

const CIRCUITO_MIXTO: &str = r#"
    qreg q[9];
    h q[0];
    for i in 0..8 { cnot q[i], q[i+1]; }          // GHZ
    for i in 0..9 { ry(0.3 + 0.2*i) q[i]; rz(0.1*i*i) q[i]; }
    qft q[0..6];
    ctrl(q[8], q[1]) rx(0.7) q[4];                 // multi-controlada de largo alcance
    ctrl(q[0]) swap q[2], q[7];
    compute { h q[3]; cnot q[3], q[5]; } action { ctrl(q[5], q[6], q[7]) z q[8]; } uncompute;
    iqft q[3..9];
    cphase(pi/3) q[0], q[8];
"#;

#[test]
fn soa_y_mps_son_equivalentes_con_chi_suficiente() {
    let mut exact = run(CIRCUITO_MIXTO, BackendKind::ExactSoa);
    let mut mps = run(CIRCUITO_MIXTO, BackendKind::Mps);
    assert!((exact.backend.norm_sqr() - 1.0).abs() < 1e-5);
    assert!((mps.backend.norm_sqr() - 1.0).abs() < 1e-9);
    let mut worst = 0f64;
    for i in 0..(1u64 << 9) {
        worst = worst.max((exact.backend.amplitude(i) - mps.backend.amplitude(i)).abs());
    }
    assert!(worst < 1e-5, "amplitudes SoA vs MPS difieren en {worst}");

    // La telemetría (matrices reducidas) también debe coincidir.
    let (a, b) = (exact.backend.snapshot(8), mps.backend.snapshot(8));
    assert!((b.fidelity - 1.0).abs() < 1e-6, "con χ = 64 y 9 qubits no debe truncar");
    for (x, y) in a.qubits.iter().zip(&b.qubits) {
        for (u, v) in [(x.p1, y.p1), (x.x, y.x), (x.y, y.y), (x.z, y.z), (x.purity, y.purity)] {
            assert!((u - v).abs() < 1e-4, "{x:?} vs {y:?}");
        }
    }
    assert_eq!(a.top[0].index, b.top[0].index);
}

#[test]
fn fusion_no_cambia_el_estado() {
    let base = compile(CIRCUITO_MIXTO, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
    let exec = |p: qr2_lang::Program| {
        let n = p.n_qubits;
        let mut m = Machine::new(Arc::new(p), create_backend(BackendKind::ExactSoa, n, &EngineConfig::default()).unwrap(), Some(1));
        m.run_to_end().unwrap();
        m
    };
    let n_base = base.ops.len();
    let mut a = exec(base);
    // Niveles 1Q, 2Q y conos de 3–4 qubits (matrices 8×8 y 16×16).
    let mut prev = n_base;
    for k in 1..=4 {
        let fused = compile(CIRCUITO_MIXTO, &CompileOptions { fusion: Fusion::Global, fuse_max_qubits: k, ..CompileOptions::exact() }).unwrap();
        assert!(fused.ops.len() <= prev, "k={k}: más fusión no puede dar más ops");
        prev = fused.ops.len();
        if k >= 3 {
            assert!(fused.ops.iter().any(|o| matches!(o.kind, OpKind::GateK { .. })), "k={k}: debe haber bloques densos");
        }
        let mut b = exec(fused);
        for i in 0..(1u64 << 9) {
            assert!((a.backend.amplitude(i) - b.backend.amplitude(i)).abs() < 1e-5, "k={k}");
        }
    }
    assert!(prev * 3 < n_base, "la fusión k=4 debe comprimir fuerte: {prev} vs {n_base}");
}

#[test]
fn cache_blocking_por_tiles_coincide_con_referencia() {
    // Mismo circuito aleatorio, entregado como lote a un backend con tiles de 2^10.
    for (n, tile) in [(16u32, 10usize), (18, 12)] {
        let ops = random_ops(n, 200, 7 + n as u64);
        let mut tiled = CpuSoaBackend::new(n as usize, tile).unwrap();
        let mut slow = Naive::new(n as usize);
        let refs: Vec<&OpKind> = ops.iter().collect();
        for chunk in refs.chunks(37) {
            tiled.apply_batch(chunk).unwrap();
        }
        ops.iter().for_each(|op| slow.apply(op));
        let worst = slow.0.iter().enumerate().map(|(i, s)| (tiled.amplitude(i as u64) - *s).abs()).fold(0f64, f64::max);
        assert!(worst < 2e-5, "n={n}: diferencia máxima {worst}");
    }
}

#[test]
fn kernel_denso_de_k_qubits() {
    // Bloques de 3 y 4 qubits en posiciones bajas, altas y mezcladas, n secuencial y paralelo.
    for n in [7u32, 17] {
        let mut rng = Rng64::new(n as u64);
        let mut fast = CpuSoaBackend::new(n as usize, 0).unwrap();
        let mut slow = Naive::new(n as usize);
        for q in 0..n {
            let h = OpKind::Gate { name: "h", m: gate_h(), target: q, controls: vec![] };
            fast.apply(&h).unwrap();
            slow.apply(&h);
        }
        for qubits in [vec![0u32, 1, 2], vec![n - 1, 0, n - 2, 3], vec![5, n - 1, 2], vec![n - 4, n - 3, n - 2, n - 1]] {
            // Unitaria densa = producto de compuertas embebidas; la referencia las aplica una por una.
            let dim = 1usize << qubits.len();
            let mut acc = dense_identity(dim);
            for step in 0..6 {
                let (a, b) = (qubits[step % qubits.len()], qubits[(step + 1) % qubits.len()]);
                let u = random_u(&mut rng);
                let cx = mat4_controlled(&gate_x(), true);
                let cx_flat: Vec<C64> = cx.iter().flatten().copied().collect();
                acc = dense_mul(&dense_embed(&[u[0][0], u[0][1], u[1][0], u[1][1]], &[a], &qubits), &acc, dim);
                acc = dense_mul(&dense_embed(&cx_flat, &[a, b], &qubits), &acc, dim);
                slow.gate(&u, a as usize, 0);
                slow.gate(&gate_x(), b as usize, 1 << a);
            }
            fast.apply(&OpKind::GateK { qubits, m: acc }).unwrap();
        }
        let worst = slow.0.iter().enumerate().map(|(i, s)| (fast.amplitude(i as u64) - *s).abs()).fold(0f64, f64::max);
        assert!(worst < 1e-5, "n={n}: diferencia máxima {worst}");
    }
}

/// QPE de Shor con registro de conteo completo: mismo fuente, dos compilaciones.
fn shor_qpe(n_mod: u64, a: u64, n: u32, m: u32) -> String {
    format!(
        "let N = {n_mod}; let a = {a}; qreg cnt[{m}]; qreg work[{n}];
         h cnt; x work[0];
         for k in 0..{m} {{ ctrl(cnt[k]) mod_mul(pow_mod(a, 2**k, N), N) work; }}
         iqft cnt;"
    )
}

fn oraculo_vs_compuertas(n_mod: u64, a: u64, n: u32, m: u32) {
    let src = shor_qpe(n_mod, a, n, m);
    let mut hybrid = run(&src, BackendKind::HybridOracle);
    let mut gates = run(&src, BackendKind::ExactSoa);
    let shared = (n + m) as u64;
    assert_eq!(gates.program.n_qubits as u64, shared + n as u64 + 2, "ancillas de Beauregard");
    // Las ancillas ocupan los bits altos y deben volver a |0>: toda la norma
    // vive en los primeros 2^(n+m) índices y amplitud por amplitud (módulo y
    // FASE) coincide con el oráculo.
    let (mut worst, mut weight) = (0f64, 0f64);
    for i in 0..(1u64 << shared) {
        let g = gates.backend.amplitude(i);
        weight += g.norm_sqr();
        worst = worst.max((g - hybrid.backend.amplitude(i)).abs());
    }
    assert!((weight - 1.0).abs() < 1e-4, "N={n_mod}: las ancillas no volvieron a |0> (peso {weight})");
    assert!(worst < 2e-4, "N={n_mod}: oráculo y compuertas difieren en {worst}");
    assert!((gates.backend.norm_sqr() - 1.0).abs() < 1e-4);
}

#[test]
fn mod_mul_compuertas_equivale_al_oraculo_n15() {
    oraculo_vs_compuertas(15, 7, 4, 8);
    oraculo_vs_compuertas(15, 2, 4, 4);
}

#[test]
fn mod_mul_compuertas_equivale_al_oraculo_n21_y_n35() {
    oraculo_vs_compuertas(21, 2, 5, 6);
    oraculo_vs_compuertas(35, 3, 6, 5);
}

#[test]
fn mod_mul_compuertas_equivale_al_oraculo_n143() {
    oraculo_vs_compuertas(143, 5, 8, 4);
}

#[test]
fn oraculo_es_la_permutacion_correcta() {
    // |x> → |7x mod 15> para x < 15, identidad para x = 15; controlado por c.
    for x in 0..16u64 {
        for ctrl in 0..2u64 {
            let prep: String = (0..4).filter(|i| x >> i & 1 == 1).map(|i| format!("x w[{i}];")).collect();
            let c = if ctrl == 1 { "x c[0];" } else { "" };
            let mut m = run(&format!("qreg w[4]; qreg c[1]; {prep} {c} ctrl(c[0]) mod_mul(7, 15) w;"), BackendKind::HybridOracle);
            let want = if ctrl == 1 && x < 15 { 7 * x % 15 } else { x };
            assert!((m.backend.amplitude(want | ctrl << 4).re - 1.0).abs() < 1e-6, "x={x} ctrl={ctrl}");
        }
    }
    // inv { mod_mul(a) } = mod_mul(a⁻¹)
    let mut m = run("qreg w[4]; x w[1]; mod_mul(7, 15) w; inv { mod_mul(7, 15) w; }", BackendKind::HybridOracle);
    assert!((m.backend.amplitude(2).re - 1.0).abs() < 1e-6);
}

#[test]
fn medicion_born_y_colapso() {
    // H|0> medido muchas veces: ~50/50.
    let mut ones = 0;
    for seed in 0..400 {
        let mut m = machine("qreg q[1]; creg c[1]; h q[0]; measure q[0] -> c[0];", BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        ones += m.clbits;
    }
    assert!((150..250).contains(&ones), "sesgo sospechoso: {ones}/400");

    // Bell: los resultados siempre coinciden; tras medir el estado queda normalizado.
    for kind in [BackendKind::ExactSoa, BackendKind::Mps] {
        for seed in 0..20 {
            let mut m = machine("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;", kind, seed);
            m.run_to_end().unwrap();
            assert!(m.clbits == 0 || m.clbits == 3);
            assert!((m.backend.norm_sqr() - 1.0).abs() < 1e-5);
        }
    }

    // measure_reset recicla el qubit: siempre queda en |0>.
    for seed in 0..10 {
        let mut m = machine("qreg q[1]; creg c[1]; h q[0]; measure_reset q[0] -> c[0];", BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        assert!(m.backend.prob_one(0) < 1e-9);
    }
}

#[test]
fn teleportacion_reconstruye_el_estado() {
    let src = r#"
        qreg msg[1]; qreg alice[1]; qreg bob[1]; creg mz[1]; creg mx[1];
        ry(1.1) msg[0]; phase(0.7) msg[0];
        h alice[0]; cnot alice[0], bob[0];
        cnot msg[0], alice[0]; h msg[0];
        measure msg[0] -> mz[0]; measure alice[0] -> mx[0];
        if (mx[0] == 1) x bob[0];
        if (mz[0] == 1) z bob[0];
        inv { ry(1.1) bob[0]; phase(0.7) bob[0]; }
    "#;
    let mut seen = std::collections::HashSet::new();
    for kind in [BackendKind::ExactSoa, BackendKind::Mps] {
        for seed in 0..24 {
            let mut m = machine(src, kind, seed);
            m.run_to_end().unwrap();
            seen.insert(m.clbits);
            // Si la teleportación funcionó, deshacer la preparación deja a Bob en |0>.
            assert!(m.backend.prob_one(2) < 1e-6, "seed {seed}: Bob no recibió el estado");
        }
    }
    assert!(seen.len() >= 3, "deberían verse varios resultados de medición");
}

#[test]
fn step_y_breakpoints() {
    let mut m = machine("qreg q[3];\nh q;\nbreakpoint \"hola\";\nqft q;\nx q[0];", BackendKind::ExactSoa, 1);
    assert_eq!(m.step_statement().unwrap(), Event::Advanced); // `h q;` = 3 ops, 1 sentencia
    assert_eq!(m.pc, 3);
    assert_eq!(m.step_statement().unwrap(), Event::Breakpoint { msg: "hola".into(), line: 3 });
    assert_eq!(m.step_statement().unwrap(), Event::Advanced); // todo el qft de una
    assert_eq!(m.last_line, 4);
    assert_eq!(m.step_statement().unwrap(), Event::Finished);
    m.reset();
    let ev = m.run_slice(std::time::Duration::from_secs(5), true).unwrap();
    assert!(matches!(ev, Event::Breakpoint { .. }));
    assert_eq!(m.run_slice(std::time::Duration::from_secs(5), true).unwrap(), Event::Finished);
}

#[test]
fn mps_ghz_de_60_qubits() {
    let src = "qreg q[60]; h q[0]; for i in 0..59 { cnot q[i], q[i+1]; }";
    let mut m = run(src, BackendKind::Mps);
    let snap = m.backend.snapshot(8);
    // 2^60 amplitudes densas serían ~9 exabytes; el MPS usa unos pocos KB.
    assert!(m.backend.memory_bytes() < 64 * 1024, "memoria MPS: {} bytes", m.backend.memory_bytes());
    assert_eq!(snap.bonds.len(), 59);
    for b in &snap.bonds {
        assert_eq!(b.chi, 2);
        assert!((b.entropy - 1.0).abs() < 1e-6, "S = 1 bit en cada corte de un GHZ");
    }
    for q in &snap.qubits {
        assert!((q.purity - 0.5).abs() < 1e-6 && (q.p1 - 0.5).abs() < 1e-6);
    }
    // El muestreo encuentra exactamente |00…0> y |11…1>, cada uno con P = ½.
    assert_eq!(snap.top.len(), 2);
    let all_ones = (1u64 << 60) - 1;
    assert!(snap.top.iter().all(|t| (t.index == 0 || t.index == all_ones) && (t.prob - 0.5).abs() < 1e-6));
    assert!((snap.spectrum[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);

    // "Acción fantasmal": colapsar el qubit 0 define a los otros 59 al instante.
    m.backend.collapse(0, 1);
    let snap = m.backend.snapshot(4);
    assert!(snap.qubits.iter().all(|q| (q.p1 - 1.0).abs() < 1e-6 && (q.purity - 1.0).abs() < 1e-6));
    assert!(snap.bonds.iter().all(|b| b.chi == 1 && b.entropy.abs() < 1e-6));
    assert_eq!(snap.top[0].index, all_ones);
}

#[test]
fn mps_truncamiento_reduce_la_fidelidad() {
    // Un circuito que entrelaza fuerte no entra en χ = 2: la fidelidad debe caer.
    let mut src = String::from("qreg q[10]; h q;");
    for layer in 0..4 {
        for i in 0..9 {
            src += &format!("cnot q[{i}], q[{}]; ry({}) q[{i}]; rz(0.9) q[{}];", i + 1, 0.4 + 0.1 * layer as f64, i + 1);
        }
    }
    let p = Arc::new(compile(&src, &CompileOptions::mps()).unwrap());
    let run_chi = |chi: usize| {
        let mut b = MpsSvdBackend::new(10, chi, 1e-12).unwrap();
        for op in &p.ops {
            b.apply(&op.kind).unwrap();
        }
        (b.fidelity(), b.max_chi())
    };
    let (f_full, chi_full) = run_chi(64);
    let (f_trunc, chi_trunc) = run_chi(2);
    assert!((f_full - 1.0).abs() < 1e-9 && chi_full > 2, "χ necesario = {chi_full}");
    assert!(f_trunc < 0.999 && chi_trunc <= 2, "fidelidad truncada = {f_trunc}");
}

// ---------------------------------------------------------------------------
// Fase 1.5: backends alternativos contra CpuSoaBackend
// ---------------------------------------------------------------------------

const QFT_12: &str = "qreg q[12]; x q[0]; x q[3]; x q[7]; h q[10]; qft q; rz(0.3) q[5]; iqft q[2..12];";

/// Compara probabilidades de medición (marginales por qubit y de los estados
/// base dominantes) de `kind` contra el statevector f32 de referencia.
fn mismas_probabilidades(src: &str, kind: BackendKind, tol: f64) -> f64 {
    let mut reference = run(src, BackendKind::ExactSoa);
    let mut other = run(src, kind);
    let (a, b) = (reference.backend.snapshot(32), other.backend.snapshot(32));
    assert_eq!(a.qubits.len(), b.qubits.len());
    let mut worst = 0f64;
    for (x, y) in a.qubits.iter().zip(&b.qubits) {
        worst = worst.max((x.p1 - y.p1).abs() as f64);
    }
    for t in &a.top {
        let p = other.backend.amplitude(t.index).norm_sqr();
        worst = worst.max((t.prob as f64 - p).abs());
    }
    assert!(worst < tol, "{kind:?}: probabilidades difieren en {worst} (tolerancia {tol})");
    (other.backend.norm_sqr() - 1.0).abs()
}

#[test]
fn blockfp16_coincide_con_soa_en_qft_y_shor() {
    let drift = mismas_probabilidades(QFT_12, BackendKind::BlockFp16, 1e-3);
    assert!(drift < 1e-3, "deriva de norma QFT: {drift}");
    let drift = mismas_probabilidades(CIRCUITO_MIXTO, BackendKind::BlockFp16, 1e-3);
    assert!(drift < 1e-3, "deriva de norma circuito mixto: {drift}");
    // Shor N = 15 con compuertas puras: 18 qubits, ~1500 compuertas.
    let drift = mismas_probabilidades(&shor_qpe(15, 7, 4, 8), BackendKind::BlockFp16, 1e-3);
    assert!(drift < 5e-3, "deriva de norma Shor: {drift}");
}

#[test]
fn blockfp16_no_sufre_underflow_y_usa_la_mitad_de_ram() {
    // Superposición uniforme de 22 qubits: cada amplitud vale 2^-11, y con más
    // qubits caería bajo el mínimo normal de f16 (2^-14). El `scale` por bloque
    // conserva toda la mantisa sin importar la magnitud global.
    let n = 22;
    let mut m = run(&format!("qreg q[{n}]; h q;"), BackendKind::BlockFp16);
    assert!((m.backend.norm_sqr() - 1.0).abs() < 1e-6);
    let want = (0.5f64).powi(n / 2);
    assert!((m.backend.amplitude(123_456).re - want).abs() < want * 1e-6);
    let dense = 8usize << n;
    assert!(m.backend.memory_bytes() * 100 < dense * 51, "debe ocupar ~50% de un statevector f32");
    // Medición y colapso sobre un qubit bajo (dentro del bloque) y uno alto (índice de bloque).
    for q in [3usize, 20] {
        m.backend.collapse(q, 1);
        assert!((m.backend.prob_one(q) - 1.0).abs() < 1e-6 && (m.backend.norm_sqr() - 1.0).abs() < 1e-4);
    }
    // Estados chicos (menos de un bloque) también funcionan.
    let mut m = run("qreg q[3]; h q[0]; cnot q[0], q[1]; cnot q[1], q[2];", BackendKind::BlockFp16);
    assert!((m.backend.amplitude(7).norm_sqr() - 0.5).abs() < 1e-3);
}

#[test]
fn metal_coincide_con_soa_en_qft_y_shor() {
    if !metal_available() {
        eprintln!("sin GPU Metal en esta máquina: test omitido");
        return;
    }
    for src in [QFT_12, CIRCUITO_MIXTO, &shor_qpe(15, 7, 4, 8)] {
        let drift = mismas_probabilidades(src, BackendKind::Metal, 1e-5);
        assert!(drift < 1e-4, "deriva de norma en GPU: {drift}");
    }
    // Bloques densos de 3–4 qubits y lotes grandes en un único command buffer.
    let fused = compile(CIRCUITO_MIXTO, &CompileOptions { fusion: Fusion::Global, fuse_max_qubits: 4, ..CompileOptions::exact() }).unwrap();
    let n = fused.n_qubits;
    let exec = |kind| {
        let mut m = Machine::new(Arc::new(fused.clone()), create_backend(kind, n, &EngineConfig::default()).unwrap(), Some(5));
        m.run_to_end().unwrap();
        m
    };
    let (mut cpu, mut gpu) = (exec(BackendKind::ExactSoa), exec(BackendKind::Metal));
    for i in 0..(1u64 << n) {
        assert!((cpu.backend.amplitude(i) - gpu.backend.amplitude(i)).abs() < 2e-5);
    }
    // Medición + colapso sobre la memoria compartida, sin copias.
    gpu.backend.collapse(2, 1);
    assert!((gpu.backend.prob_one(2) - 1.0).abs() < 1e-6 && (gpu.backend.norm_sqr() - 1.0).abs() < 1e-5);
}

// ---------------------------------------------------------------------------
// Clifford (tableau) y CAMPS
// ---------------------------------------------------------------------------

/// Circuito aleatorio en sintaxis `.qr2`; `no_clifford` agrega t, rotaciones y cphase.
fn circuito_aleatorio(n: u64, pasos: usize, seed: u64, no_clifford: bool) -> String {
    let mut rng = Rng64::new(seed);
    let mut src = format!("qreg q[{n}];\n");
    for _ in 0..pasos {
        let a = rng.next_u64() % n;
        let b = (a + 1 + rng.next_u64() % (n - 1)) % n;
        let ang = rng.next_f64() * 6.0;
        src += &match rng.next_u64() % if no_clifford { 16 } else { 11 } {
            0 => format!("h q[{a}];"),
            1 => format!("s q[{a}];"),
            2 => format!("sdg q[{a}];"),
            3 => format!("x q[{a}];"),
            4 => format!("y q[{a}];"),
            5 => format!("z q[{a}];"),
            6 => format!("cnot q[{a}], q[{b}];"),
            7 => format!("ctrl(q[{a}]) z q[{b}];"),
            8 => format!("ctrl(q[{a}]) y q[{b}];"),
            9 => format!("swap q[{a}], q[{b}];"),
            10 => format!("h q[{a}]; s q[{a}]; cnot q[{b}], q[{a}];"),
            11 => format!("t q[{a}];"),
            12 => format!("rx({ang}) q[{a}];"),
            13 => format!("cphase({ang}) q[{a}], q[{b}];"),
            14 => format!("ctrl(q[{a}]) ry({ang}) q[{b}];"),
            _ => format!("tdg q[{a}]; rz({ang}) q[{b}];"),
        };
        src.push('\n');
    }
    src
}

#[test]
fn clifford_tableau_coincide_con_statevector() {
    for seed in 0..6 {
        let src = circuito_aleatorio(8, 120, seed, false);
        let (mut a, mut b) = (run(&src, BackendKind::ExactSoa), run(&src, BackendKind::Clifford));
        let (sa, sb) = (a.backend.snapshot(0), b.backend.snapshot(8));
        for (x, y) in sa.qubits.iter().zip(&sb.qubits) {
            assert!((x.p1 - y.p1).abs() < 1e-5 && (x.x - y.x).abs() < 1e-5 && (x.y - y.y).abs() < 1e-5, "seed {seed}");
        }
        // Módulo de las amplitudes: dentro y fuera del soporte.
        for i in 0..256u64 {
            assert!((a.backend.amplitude(i).abs() - b.backend.amplitude(i).abs()).abs() < 1e-5, "seed {seed}, |amp({i})|");
        }
        // Cada muestra del top-K cae en el soporte con la probabilidad correcta.
        for t in &sb.top {
            assert!((a.backend.amplitude(t.index).norm_sqr() - t.prob as f64).abs() < 1e-5);
        }
        // Colapsar en ambos y volver a comparar.
        let q = (seed % 8) as usize;
        let outcome = (a.backend.prob_one(q) > 0.75) as u8;
        a.backend.collapse(q, outcome);
        b.backend.collapse(q, outcome);
        for k in 0..8 {
            assert!((a.backend.prob_one(k) - b.backend.prob_one(k)).abs() < 1e-5, "seed {seed}: post-colapso q{k}");
        }
    }
}

#[test]
fn clifford_ghz_de_500_qubits_y_rechazo_de_no_clifford() {
    let mut m = run("qreg q[500]; creg c[2]; h q[0]; for i in 0..499 { cnot q[i], q[i+1]; } measure q[17] -> c[0]; measure q[499] -> c[1];", BackendKind::Clifford);
    // GHZ: una sola moneda decide los 500 qubits.
    let c = m.creg("c").unwrap();
    assert!(c == 0 || c == 3, "los extremos del GHZ deben coincidir: {c}");
    for q in [0usize, 250, 498] {
        assert_eq!(m.backend.prob_one(q), if c == 3 { 1.0 } else { 0.0 });
    }
    assert!(m.backend.memory_bytes() < 300_000, "el tableau de 500 qubits ocupa ~130 KB");
    let p = compile("qreg q[2]; h q[0]; t q[0];", &CompileOptions::clifford()).unwrap();
    let mut m = Machine::new(Arc::new(p), create_backend(BackendKind::Clifford, 2, &EngineConfig::default()).unwrap(), Some(1));
    assert!(m.run_to_end().unwrap_err().0.contains("Clifford"));
}

#[test]
fn camps_coincide_con_statevector() {
    for seed in 0..5 {
        let src = circuito_aleatorio(7, 90, 100 + seed, true);
        let (mut a, mut b) = (run(&src, BackendKind::ExactSoa), run(&src, BackendKind::Camps));
        // Las amplitudes coinciden salvo la fase global que absorbe el tableau.
        let k = (0..128u64).max_by(|&i, &j| a.backend.amplitude(i).norm_sqr().total_cmp(&a.backend.amplitude(j).norm_sqr())).unwrap();
        let ph = a.backend.amplitude(k) * b.backend.amplitude(k).inv();
        assert!((ph.abs() - 1.0).abs() < 1e-4, "seed {seed}: |fase global| = {}", ph.abs());
        for i in 0..128u64 {
            assert!((a.backend.amplitude(i) - ph * b.backend.amplitude(i)).abs() < 1e-4, "seed {seed}, amp {i}");
        }
        let (sa, sb) = (a.backend.snapshot(0), b.backend.snapshot(0));
        for (x, y) in sa.qubits.iter().zip(&sb.qubits) {
            assert!((x.p1 - y.p1).abs() < 1e-4 && (x.x - y.x).abs() < 1e-4 && (x.y - y.y).abs() < 1e-4, "seed {seed}");
        }
        assert!(sb.fidelity > 0.9999);
        let q = (seed % 7) as usize;
        let outcome = (a.backend.prob_one(q) > 0.5) as u8;
        a.backend.collapse(q, outcome);
        b.backend.collapse(q, outcome);
        for k in 0..7 {
            assert!((a.backend.prob_one(k) - b.backend.prob_one(k)).abs() < 1e-4, "seed {seed}: post-colapso q{k}");
        }
    }
    mismas_probabilidades(QFT_12, BackendKind::Camps, 1e-4);
}

#[test]
fn camps_absorbe_el_entrelazamiento_clifford() {
    // GHZ de 80 qubits + capa de T + des-GHZ parcial. Para un MPS plano el GHZ
    // cuesta χ = 2 en cada corte; en CAMPS el GHZ vive en el tableau y las T
    // (diagonales) se convierten en rotaciones de una sola cadena: χ ≤ 2 y el
    // MPS interno arranca en χ = 1.
    let ghz = "qreg q[80]; h q[0]; for i in 0..79 { cnot q[i], q[i+1]; }";
    let mut m = run(ghz, BackendKind::Camps);
    let s = m.backend.snapshot(4);
    assert!(s.bonds.iter().all(|b| b.chi == 1), "un circuito Clifford puro no debe tocar el MPS");
    assert!(s.qubits.iter().all(|q| (q.p1 - 0.5).abs() < 1e-9 && q.purity < 0.51));
    assert!(s.top.iter().all(|t| (t.prob - 0.5).abs() < 1e-6 && (t.index == 0 || t.index == u64::MAX)));
    let mut m = run(&format!("{ghz} t q[40]; rz(0.3) q[7]; creg c[2]; measure q[3] -> c[0]; measure q[77] -> c[1];"), BackendKind::Camps);
    let c = m.creg("c").unwrap();
    assert!(c == 0 || c == 3);
    assert!(m.backend.snapshot(0).bonds.iter().all(|b| b.chi <= 2));
}

#[test]
fn mps_con_qr_y_cutoff_configurable() {
    // El movimiento del centro por QR no altera el estado ni los λ.
    let mut m = run(CIRCUITO_MIXTO, BackendKind::Mps);
    let mut r = run(CIRCUITO_MIXTO, BackendKind::ExactSoa);
    for q in [8usize, 0, 4, 7, 1] {
        assert!((m.backend.prob_one(q) - r.backend.prob_one(q)).abs() < 1e-6);
    }
    for i in (0..512u64).step_by(7) {
        assert!((m.backend.amplitude(i) - r.backend.amplitude(i)).abs() < 1e-6);
    }
    // Un cutoff agresivo descarta más peso que uno fino.
    let fid = |cutoff: f64| {
        let p = compile(CIRCUITO_MIXTO, &CompileOptions::mps()).unwrap();
        let cfg = EngineConfig { svd_cutoff: cutoff, ..EngineConfig::default() };
        let mut m = Machine::new(Arc::new(p), create_backend(BackendKind::Mps, 9, &cfg).unwrap(), Some(1));
        m.run_to_end().unwrap();
        m.backend.snapshot(0).fidelity
    };
    assert!(fid(1e-12) > 0.999999 && fid(1e-3) < fid(1e-12));
}

// ---------------------------------------------------------------------------
// OpenQASM: mismo estado que el .qr2 equivalente, y exportar → importar es fiel
// ---------------------------------------------------------------------------

/// Mayor diferencia de amplitudes entre dos programas, ignorando la fase global.
fn distancia(a: &str, b: &str) -> f64 {
    let (mut x, mut y) = (run(a, BackendKind::ExactSoa), run(b, BackendKind::ExactSoa));
    assert_eq!(x.program.n_qubits, y.program.n_qubits);
    let dim = 1u64 << x.program.n_qubits;
    let pivot = (0..dim).max_by(|&i, &j| x.backend.amplitude(i).abs().total_cmp(&x.backend.amplitude(j).abs())).unwrap();
    let phase = y.backend.amplitude(pivot) * x.backend.amplitude(pivot).inv();
    let phase = phase.scale(1.0 / phase.abs());
    (0..dim).map(|i| (x.backend.amplitude(i) * phase - y.backend.amplitude(i)).abs()).fold(0.0, f64::max)
}

#[test]
fn qasm_compuertas_estandar_equivalen_a_las_nativas() {
    let qasm = r#"OPENQASM 3.0;
include "stdgates.inc";
qubit[4] q;
h q;
U(0.3, 0.7, -1.1) q[0];
u2(0.4, 0.9) q[1];
u1(0.25) q[2];
sx q[3];
crz(0.6) q[0], q[1];
cry(1.3) q[1], q[2];
ch q[2], q[3];
cswap q[0], q[1], q[2];
rzz(0.8) q[0], q[3];
rxx(0.45) q[1], q[2];
cu(0.5, 0.2, 0.9, 0.35) q[3], q[0];
ctrl(2) @ rx(0.7) q[0], q[1], q[2];
negctrl @ ry(0.9) q[2], q[3];
inv @ pow(3) @ t q[1];
ctrl @ gphase(0.4) q[2];
"#;
    let nativo = "qreg q[4]; h q;
        u(0.3, 0.7, -1.1) q[0]; u(pi/2, 0.4, 0.9) q[1]; phase(0.25) q[2]; sx q[3];
        ctrl(q[0]) rz(0.6) q[1]; ctrl(q[1]) ry(1.3) q[2]; ctrl(q[2]) h q[3];
        ctrl(q[0]) swap q[1], q[2];
        cnot q[0], q[3]; rz(0.8) q[3]; cnot q[0], q[3];
        h q[1]; h q[2]; cnot q[1], q[2]; rz(0.45) q[2]; cnot q[1], q[2]; h q[1]; h q[2];
        phase(0.35) q[3]; ctrl(q[3]) u(0.5, 0.2, 0.9) q[0];
        ctrl(q[0], q[1]) rx(0.7) q[2];
        x q[2]; ctrl(q[2]) ry(0.9) q[3]; x q[2];
        tdg q[1]; tdg q[1]; tdg q[1];
        phase(0.4) q[2];";
    assert!(distancia(qasm, nativo) < 1e-6);
}

#[test]
fn qasm_gate_definido_por_el_usuario_y_broadcast() {
    // Una QFT escrita como la exporta Qiskit: compuertas propias, parámetros y bucles.
    let qasm = r#"OPENQASM 3.0;
include "stdgates.inc";
gate rot(k) c, t { cp(2 * pi / 2 ** k) c, t; }
gate mi_qft a, b, c {
  h c; rot(2) b, c; rot(3) a, c;
  h b; rot(2) a, b;
  h a;
  swap a, c;
}
gate fase_global a { gphase(pi / 3); x a; }
qubit[3] q;
qubit[3] r;
x q[0]; x q[2];
mi_qft q[0], q[1], q[2];
cx q, r;                 // broadcast: tres CNOT, uno por índice
ctrl @ fase_global q[0], r[1];
for int i in [2:-1:0] { rz(pi / (i + 1)) r[i]; }
for int j in {0, 2} { h r[j]; }
"#;
    let nativo = "qreg q[3]; qreg r[3]; x q[0]; x q[2]; qft q; cnot q, r;
        phase(pi/3) q[0]; cnot q[0], r[1];
        rz(pi/3) r[2]; rz(pi/2) r[1]; rz(pi) r[0]; h r[0]; h r[2];";
    assert!(distancia(qasm, nativo) < 1e-6);
}

#[test]
fn qasm_teleportacion_con_feed_forward_y_reset() {
    // Mediciones a mitad de circuito, correcciones condicionadas y `reset`.
    let qasm = r#"OPENQASM 3.0;
include "stdgates.inc";
qubit[3] q;
bit[2] m;
bit r;
ry(1.1) q[0];
h q[1]; cx q[1], q[2];
cx q[0], q[1]; h q[0];
m[0] = measure q[0];
m[1] = measure q[1];
if (m[1] == 1) x q[2];
if (m[0]) z q[2];
ry(-1.1) q[2];           // deshace el estado teleportado: q[2] vuelve a |0>
reset q[0]; reset q[1];
r = measure q[2];
if (m == 3 && r == 0) { x q[0]; }
"#;
    for seed in 0..12 {
        let mut m = machine(qasm, BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        assert_eq!(m.creg("r"), Some(0), "la teleportación debe ser exacta (semilla {seed})");
        // Tras los `reset`, q[1] y q[2] están en |0>; q[0] sólo se invierte si m == 3.
        let esperado = u64::from(m.creg("m") == Some(3));
        assert!((m.backend.amplitude(esperado).abs() - 1.0).abs() < 1e-5, "semilla {seed}");
    }
}

#[test]
fn exportar_e_importar_qasm_conserva_el_circuito() {
    // Con la misma semilla, el original y su ida-y-vuelta por OpenQASM deben
    // medir lo mismo y terminar en el mismo estado.
    let programas = [
        "qreg q[5]; creg c[5]; h q; qft q; ctrl(q[0], q[1], q[2]) x q[3]; aqft(2) q[1..5]; measure q[0] -> c[0];
         if (c[0] == 1) { ry(0.3) q[1]; swap q[1], q[4]; } ctrl(q[4]) swap q[1], q[2]; inv { sx q[3]; u(0.2, 1.4, -0.6) q[2]; }
         ctrl(q[1]) { u(1.0, 0.3, 0.8) q[2]; gphase(0.7) q[2]; } measure_reset q[3] -> c[3]; if (c == 9) x q[0];",
        "qreg w[4]; qreg k[1]; creg f[3]; x w[0]; for i in 0..3 { h k[0]; ctrl(k[0]) mod_mul(pow_mod(7, 2**(2-i), 15), 15) w;
         for j in 0..i { if (f[j] == 1) phase(-pi / 2**(i-j)) k[0]; } h k[0]; measure_reset k[0] -> f[i]; }",
    ];
    for src in programas {
        let text = qr2_lang::export_qasm(src, Default::default()).unwrap();
        let off = CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        for seed in 0..5 {
            let mut pair = [src, text.as_str()].map(|s| {
                let p = Arc::new(compile(s, &off).unwrap_or_else(|e| panic!("{e}\n{s}")));
                let b = create_backend(BackendKind::ExactSoa, p.n_qubits, &EngineConfig::default()).unwrap();
                let mut m = Machine::new(p, b, Some(seed));
                m.run_to_end().unwrap();
                m
            });
            assert_eq!(pair[0].clbits, pair[1].clbits, "mismas mediciones (semilla {seed})\n{text}");
            let n = pair[0].program.n_qubits;
            for q in 0..n {
                let (a, b) = (pair[0].backend.prob_one(q), pair[1].backend.prob_one(q));
                assert!((a - b).abs() < 1e-5, "qubit {q}: {a} vs {b}\n{text}");
            }
            let overlap = (0..1u64 << n).fold(C64::ZERO, |acc, i| acc + pair[0].backend.amplitude(i).conj() * pair[1].backend.amplitude(i));
            assert!((overlap.abs() - 1.0).abs() < 1e-4, "fidelidad {}\n{text}", overlap.abs());
        }
    }
}

// ---------------------------------------------------------------------------
// Depurador hacia atrás
// ---------------------------------------------------------------------------

/// Programa con todo lo que complica retroceder: mediciones a mitad de camino,
/// control clásico, reset y breakpoints.
const VIAJE: &str = "qreg q[4]; creg c[3];
h q[0]; cnot q[0], q[1]; ry(0.7) q[2];
breakpoint \"uno\";
measure q[0] -> c[0];
if (c[0] == 1) x q[3];
h q[2]; cnot q[2], q[3]; t q[3];
breakpoint \"dos\";
measure_reset q[2] -> c[1];
ry(1.1) q[2]; cnot q[2], q[1];
measure q[1] -> c[2];
h q[3];";

fn amplitudes(m: &mut Machine) -> Vec<C64> {
    (0..1u64 << m.program.n_qubits).map(|b| m.backend.amplitude(b)).collect()
}

#[test]
fn retroceder_devuelve_exactamente_el_estado_de_ese_momento() {
    for kind in [BackendKind::ExactSoa, BackendKind::Mps, BackendKind::BlockFp16] {
        for seed in 1..6 {
            // Corrida de referencia: se anota el estado en cada punto.
            let mut m = machine(VIAJE, kind, seed);
            let total = m.program.ops.len();
            let mut history = vec![(amplitudes(&mut m), m.clbits)];
            while !m.finished() {
                m.exec_next().unwrap();
                history.push((amplitudes(&mut m), m.clbits));
            }
            // Desde el final, saltar hacia atrás a cada punto y comparar.
            for target in (0..total).rev() {
                m.rewind_to(target as u64).unwrap();
                assert_eq!((m.pc, m.clbits), (target, history[target].1), "{kind:?} semilla {seed}");
                let now = amplitudes(&mut m);
                let diff = now.iter().zip(&history[target].0).map(|(a, b)| (*a - *b).norm_sqr()).sum::<f64>();
                // FP16 comprime con pérdida: repetir en lotes distintos redondea distinto.
                let tolerance = if kind == BackendKind::BlockFp16 { 1e-5 } else { 1e-9 };
                assert!(diff < tolerance, "{kind:?} semilla {seed} pc {target}: diferencia {diff}");
            }
            // Y desde el principio, volver a correr da el mismo final: misma línea de tiempo.
            m.run_to_end().unwrap();
            assert_eq!(m.clbits, history[total].1, "{kind:?} semilla {seed}");
        }
    }
}

#[test]
fn retroceder_recuerda_los_colapsos_manuales_y_navega_por_sentencias() {
    let mut m = machine("qreg q[2]; creg c[2];\nh q[0]; h q[1];\nbreakpoint \"a\";\ncz q[0], q[1];\nbreakpoint \"b\";\nmeasure q -> c;", BackendKind::ExactSoa, 9);
    while m.pc < 3 {
        m.exec_next().unwrap(); // hasta después del breakpoint "a"
    }
    let outcome = m.measure(0, false).unwrap(); // click del usuario sobre q[0]
    m.run_to_end().unwrap();
    assert_eq!(m.clbits & 1, outcome as u64);
    let end = m.clbits;
    // Breakpoint anterior desde el final: el "b". Uno más atrás: el "a".
    assert_eq!(m.prev_breakpoint(), 5);
    m.rewind_to(5).unwrap();
    assert_eq!(m.prev_breakpoint(), 3);
    // El colapso manual ocurrió estando en pc = 3: al volver a pc = 5 sigue hecho.
    assert!((m.backend.prob_one(0) - outcome as f64).abs() < 1e-6);
    // Paso atrás: deshace la sentencia `cz` (pc 3) y queda antes de ella.
    assert_eq!(m.prev_statement(), 4);
    m.rewind_to(4).unwrap();
    assert_eq!(m.prev_statement(), 3);
    m.run_to_end().unwrap();
    assert_eq!(m.clbits, end);
}

// ---------------------------------------------------------------------------
// Control de flujo en ejecución
// ---------------------------------------------------------------------------

#[test]
fn while_repite_hasta_medir_un_uno() {
    // "Repetir hasta que salga": el número de vueltas depende de las mediciones.
    let src = "qreg q[1]; creg c[1]; int vueltas = 0;
while (c[0] == 0) {
  h q[0];
  measure_reset q[0] -> c[0];
  vueltas = vueltas + 1;
}";
    let mut distintas = std::collections::BTreeSet::new();
    for seed in 1..40 {
        let mut m = machine(src, BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        assert_eq!(m.clbits, 1, "semilla {seed}");
        assert!(m.vars[0] >= 1);
        // Cada vuelta son 5 operaciones (while, h, measure, asignación, fin) y la salida, 1 más.
        assert_eq!(m.ticks, 1 + 5 * m.vars[0] as u64 + 1, "semilla {seed}");
        distintas.insert(m.vars[0]);
    }
    assert!(distintas.len() >= 3, "el número de vueltas debería variar: {distintas:?}");
}

#[test]
fn if_else_switch_def_y_arreglos_en_ejecucion() {
    let src = "qreg q[3]; creg c[3]; creg r[2];
let angulos = [0, pi, pi];
int a[3]; int i = 0; int suma = 0;
def preparar(theta) t { ry(theta) t; }
for k in 0..3 { preparar(angulos[k]) q[k]; }
measure q -> c;
while (i < 3) {
  a[i] = (c >> i) & 1;
  suma = suma + a[i];
  i = i + 1;
}
if (suma == 2 && a[0] == 0) { r[0] = 1; } else { r[0] = 0; }
switch (c) {
  case 0, 1 { r[1] = 0; }
  case 6 { r[1] = 1; }
  default { r[1] = 0; }
}";
    for kind in [BackendKind::ExactSoa, BackendKind::Mps, BackendKind::Clifford] {
        let mut m = machine(src, kind, 3);
        m.run_to_end().unwrap();
        // q = |0 1 1> → c = 6; a = [0, 1, 1]; suma = 2.
        assert_eq!(m.creg("c"), Some(6), "{kind:?}");
        assert_eq!((m.vars[0..3].to_vec(), m.vars[3], m.vars[4]), (vec![0, 1, 1], 3, 2), "{kind:?}");
        assert_eq!(m.creg("r"), Some(3), "{kind:?}");
    }
}

#[test]
fn la_fusion_no_cruza_los_saltos_y_los_errores_de_ejecucion_se_informan() {
    // Con y sin fusión el resultado es el mismo aunque el cuerpo se repita.
    let src = "qreg q[2]; creg c[2]; int n = 0;
h q[0]; t q[0];
while (n < 5) { h q[0]; t q[0]; cnot q[0], q[1]; h q[1]; n = n + 1; }
h q[0];";
    let with = |fusion: Fusion| {
        let p = Arc::new(compile(src, &CompileOptions { fusion, ..CompileOptions::exact() }).unwrap());
        let b = create_backend(BackendKind::ExactSoa, p.n_qubits, &EngineConfig::default()).unwrap();
        let mut m = Machine::new(p, b, Some(1));
        m.run_to_end().unwrap();
        m
    };
    let (mut fused, mut plain) = (with(Fusion::Global), with(Fusion::Off));
    for basis in 0..4 {
        assert!((fused.backend.amplitude(basis) - plain.backend.amplitude(basis)).norm_sqr() < 1e-10);
    }
    assert!(fused.program.ops.len() < plain.program.ops.len(), "la fusión debería actuar dentro del cuerpo");
    // Índice fuera de rango y división por cero: error con la línea, no un pánico.
    let mut m = machine("qreg q[1]; int a[2]; int i = 5;\na[i] = 1;", BackendKind::ExactSoa, 1);
    assert!(m.run_to_end().unwrap_err().to_string().contains("línea 2"));
    let mut m = machine("qreg q[1]; int z = 0; int w = 0;\nw = 7 / z;", BackendKind::ExactSoa, 1);
    assert!(m.run_to_end().unwrap_err().to_string().contains("división por cero"));
}

#[test]
fn retroceder_dentro_de_un_bucle() {
    let src = "qreg q[1]; creg c[1]; int n = 0;
while (n < 4) {
  h q[0];
  measure q[0] -> c[0];
  breakpoint \"vuelta\";
  n = n + 1;
}";
    let mut m = machine(src, BackendKind::ExactSoa, 11);
    let mut history = vec![(m.pc, m.clbits, m.vars.clone())];
    while !m.finished() {
        m.exec_next().unwrap();
        history.push((m.pc, m.clbits, m.vars.clone()));
    }
    let total = m.ticks;
    assert_eq!(total as usize + 1, history.len());
    // Sólo se puede ir hacia atrás: los momentos se visitan de mayor a menor.
    for target in (0..total).rev().step_by(3) {
        m.rewind_to(target).unwrap();
        assert_eq!((m.pc, m.clbits, m.vars.clone()), history[target as usize], "momento {target}");
    }
    m.run_to_end().unwrap();
    assert_eq!((m.ticks, m.clbits), (total, history[total as usize].1));
    // El breakpoint anterior, desde el final, es el de la cuarta vuelta (n todavía vale 3).
    let stop = m.prev_breakpoint();
    m.rewind_to(stop).unwrap();
    assert_eq!((m.vars[0], m.clbits), (3, history[total as usize].1));
    // Y el anterior a ése, el de la tercera.
    let stop = m.prev_breakpoint();
    m.rewind_to(stop).unwrap();
    assert_eq!(m.vars[0], 2);
}

// ---------------------------------------------------------------------------
// Ruido
// ---------------------------------------------------------------------------

fn noisy(src: &str, kind: BackendKind, seed: u64, noise: NoiseModel) -> Machine {
    let options = if kind == BackendKind::Clifford { CompileOptions::clifford() } else { CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() } };
    let p = Arc::new(compile(src, &options).unwrap());
    let b = create_backend(kind, p.n_qubits, &EngineConfig::default()).unwrap();
    let mut m = Machine::new(p, b, Some(seed));
    m.set_noise(Some(noise));
    m
}

#[test]
fn el_ruido_tiene_la_estadistica_esperada() {
    // Un X/Y/Z al azar con probabilidad p: X e Y dan vuelta el bit → 2p/3.
    let src = "qreg q[1]; creg c[1]; id q[0]; measure q[0] -> c[0];";
    for kind in [BackendKind::ExactSoa, BackendKind::Clifford] {
        let flips = (0..3000).filter(|&s| {
            let mut m = noisy(src, kind, s, NoiseModel { p1: 0.3, p2: 0.0, readout: 0.0 });
            m.run_to_end().unwrap();
            m.clbits == 1
        }).count() as f64 / 3000.0;
        assert!((flips - 0.2).abs() < 0.03, "{kind:?}: {flips}");
    }
    // El error de lectura no toca el estado: sólo el bit anotado.
    let wrong = (0..3000).filter(|&s| {
        let mut m = noisy(src, BackendKind::ExactSoa, s, NoiseModel { p1: 0.0, p2: 0.0, readout: 0.1 });
        m.run_to_end().unwrap();
        assert!(m.backend.prob_one(0) < 1e-12);
        m.clbits == 1
    }).count() as f64 / 3000.0;
    assert!((wrong - 0.1).abs() < 0.025, "{wrong}");
    // Las compuertas de 2 qubits usan su propia tasa, por qubit.
    let pair = "qreg q[2]; creg c[2]; cnot q[0], q[1]; measure q -> c;";
    let hit = (0..3000).filter(|&s| {
        let mut m = noisy(pair, BackendKind::ExactSoa, s, NoiseModel { p1: 0.0, p2: 0.3, readout: 0.0 });
        m.run_to_end().unwrap();
        m.clbits != 0
    }).count() as f64 / 3000.0;
    assert!((hit - (1.0 - 0.8 * 0.8)).abs() < 0.03, "{hit}");
    // Sin ruido (o con todo en cero) la máquina es la de siempre.
    let mut m = noisy(src, BackendKind::ExactSoa, 1, NoiseModel { p1: 0.0, p2: 0.0, readout: 0.0 });
    assert!(m.noise().is_none());
    m.run_to_end().unwrap();
    assert_eq!((m.clbits, m.noise_events), (0, 0));
}

#[test]
fn retroceder_con_ruido_repite_los_mismos_errores() {
    let src = "qreg q[3]; creg c[3]; for i in 0..6 { h q; cnot q[0], q[1]; cnot q[1], q[2]; measure q[i % 3] -> c[i % 3]; }";
    let noise = NoiseModel { p1: 0.2, p2: 0.2, readout: 0.2 };
    for seed in 1..6 {
        let mut m = noisy(src, BackendKind::ExactSoa, seed, noise);
        let mut history = Vec::new();
        while !m.finished() {
            history.push((m.clbits, m.noise_events, (0..8).map(|b| m.backend.amplitude(b)).collect::<Vec<_>>()));
            m.exec_next().unwrap();
        }
        assert!(m.noise_events > 0);
        let (end_bits, end_events) = (m.clbits, m.noise_events);
        for target in (0..history.len()).rev().step_by(4) {
            m.rewind_to(target as u64).unwrap();
            let (bits, events, amps) = &history[target];
            assert_eq!((m.clbits, m.noise_events), (*bits, *events), "semilla {seed}, momento {target}");
            for (b, a) in amps.iter().enumerate() {
                assert!((m.backend.amplitude(b as u64) - *a).norm_sqr() < 1e-18);
            }
        }
        // Y hacia adelante otra vez, la misma trayectoria.
        m.run_to_end().unwrap();
        assert_eq!((m.clbits, m.noise_events), (end_bits, end_events), "semilla {seed}");
    }
}

#[test]
fn el_codigo_de_repeticion_protege_por_debajo_del_umbral() {
    let src = include_str!("../../oxid-qr2d/examples_qr2/14_ruido_y_correccion.es.qr2");
    let rate = |p1: f64| {
        let (mut plain, mut coded) = (0, 0);
        for seed in 0..1500 {
            let mut m = noisy(src, BackendKind::Clifford, seed, NoiseModel { p1, p2: 0.0, readout: 0.0 });
            m.run_to_end().unwrap();
            plain += (m.creg("plano") != Some(1)) as u32;
            coded += (m.creg("logico") != Some(1)) as u32;
        }
        (plain as f64 / 1500.0, coded as f64 / 1500.0)
    };
    let (plain, coded) = rate(0.04);
    assert!(plain > 0.06 && coded < plain / 2.0, "con 4 %: solo {plain}, codificado {coded}");
    // Sin ruido ninguno falla.
    assert_eq!(rate(0.0), (0.0, 0.0));
}

// ---------------------------------------------------------------------------
// Muchas corridas baratas
// ---------------------------------------------------------------------------

fn shots_of(src: &str, kind: BackendKind, noise: Option<NoiseModel>, shots: u64, threads: usize) -> ShotsReport {
    let options = if kind == BackendKind::Clifford { CompileOptions::clifford() } else if noise.is_some() { CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() } } else { CompileOptions::exact() };
    let p = Arc::new(compile(src, &options).unwrap());
    run_shots(&p, kind, &EngineConfig::default(), noise, 7, shots, threads, 1 << 30).unwrap()
}

#[test]
fn muestrear_el_estado_final_da_la_misma_estadistica_que_repetir() {
    // ry(1.0) → P(1) = sin²(0.5) ≈ 0.2298, entrelazado con un segundo qubit, y un tercero en 50/50.
    let src = "qreg q[3]; creg c[3]; ry(1.0) q[0]; cnot q[0], q[1]; h q[2]; breakpoint \"x\"; measure q[0] -> c[2]; measure q[1] -> c[0]; measure q[2] -> c[1];";
    let n = 40_000;
    let fast = shots_of(src, BackendKind::ExactSoa, None, n, 0);
    assert_eq!(fast.strategy, "sampled");
    // El Clifford no sabe muestrear: mismo programa (sin la rotación) por trayectorias.
    let slow = shots_of(src, BackendKind::Mps, None, n, 0);
    assert_eq!(slow.strategy, "trajectories");
    let p1 = 0.5f64.sin().powi(2);
    // c[2] = q0, c[0] = q1 = q0, c[1] = q2.
    for (bits, expected) in [(0b000u64, (1.0 - p1) / 2.0), (0b010, (1.0 - p1) / 2.0), (0b101, p1 / 2.0), (0b111, p1 / 2.0)] {
        for report in [&fast, &slow] {
            let got = *report.counts.get(&bits).unwrap_or(&0) as f64 / n as f64;
            assert!((got - expected).abs() < 0.012, "{} bits {bits:03b}: {got} vs {expected}", report.strategy);
        }
    }
    assert_eq!(fast.counts.values().sum::<u64>(), n);
    assert_eq!(fast.counts.len(), 4);
    // Una medición a mitad de camino, un `if` o un `while` obligan a simular cada corrida.
    for src in ["qreg q[2]; creg c[2]; h q[0]; measure q[0] -> c[0]; h q[1]; measure q[1] -> c[1];", "qreg q[1]; creg c[1]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) x q[0];", "qreg q[1]; creg c[1]; h q[0]; measure_reset q[0] -> c[0];"] {
        assert_eq!(shots_of(src, BackendKind::ExactSoa, None, 50, 0).strategy, "trajectories", "{src}");
    }
}

#[test]
fn las_trayectorias_en_paralelo_no_cambian_la_estadistica() {
    let src = include_str!("../../oxid-qr2d/examples_qr2/14_ruido_y_correccion.es.qr2");
    let noise = Some(NoiseModel { p1: 0.04, p2: 0.0, readout: 0.0 });
    let p = Arc::new(compile(src, &CompileOptions::clifford()).unwrap());
    let rate = |r: &ShotsReport| {
        let total: u64 = r.counts.values().sum();
        let bad = |name: &str| r.counts.iter().filter(|(bits, _)| p.creg_value(name, **bits) != Some(1)).map(|(_, n)| n).sum::<u64>() as f64 / total as f64;
        (bad("plano"), bad("logico"))
    };
    let one = shots_of(src, BackendKind::Clifford, noise, 6000, 1);
    let many = shots_of(src, BackendKind::Clifford, noise, 6000, 0);
    assert_eq!((one.threads, one.strategy), (1, "trajectories"));
    assert_eq!(many.counts.values().sum::<u64>(), 6000);
    let ((p1, c1), (p2, c2)) = (rate(&one), rate(&many));
    assert!((p1 - p2).abs() < 0.02 && (c1 - c2).abs() < 0.015, "1 hilo {p1}/{c1}, varios {p2}/{c2}");
    assert!(c2 < p2 / 2.0 && many.noise_events > 0);
    // Misma semilla y mismos hilos → mismo resultado exacto.
    assert_eq!(shots_of(src, BackendKind::Clifford, noise, 500, 2).counts, shots_of(src, BackendKind::Clifford, noise, 500, 2).counts);
}

/// Traduce `src` a compuertas nativas sobre una fila y verifica que sólo
/// salgan `rz/sx/x/cz` entre vecinos y que el estado final sea el mismo
/// (salvo fase global y el reacomodo que deja el ruteo).
fn nativo_equivale(src: &str) {
    use qr2_lang::isa::{final_positions, to_isa, Target};
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let program = compile(src, &opts).unwrap();
    let n = program.n_qubits;
    let target = Target::line(n);
    let isa = to_isa(&program, &target, false, false).unwrap();
    for line in isa.qasm.lines().skip(3) {
        let gate = line.split(|c| c == ' ' || c == '(').next().unwrap();
        assert!(matches!(gate, "rz" | "sx" | "x" | "cz"), "compuerta no nativa `{line}` en `{src}`");
        if gate == "cz" {
            let idx: Vec<i64> = line.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
            assert_eq!((idx[0] - idx[1]).abs(), 1, "`{line}` no es entre vecinos");
        }
    }
    let pos = final_positions(&program, &target).unwrap();
    let mut a = run(src, BackendKind::ExactSoa);
    let mut b = run(&isa.qasm, BackendKind::ExactSoa);
    // Índice de base del original → índice en la fila tras el ruteo.
    let moved = |x: u64| (0..n).fold(0u64, |y, l| y | (((x >> l) & 1) << pos[l]));
    let big = (0..1u64 << n).max_by(|x, y| a.backend.amplitude(*x).norm_sqr().total_cmp(&a.backend.amplitude(*y).norm_sqr())).unwrap();
    let (ra, rb) = (a.backend.amplitude(big), b.backend.amplitude(moved(big)));
    assert!((ra.abs() - rb.abs()).abs() < 1e-5, "módulos distintos en `{src}`");
    let phase = rb * ra.conj().scale(1.0 / ra.norm_sqr());
    for x in 0..1u64 << n {
        let d = (a.backend.amplitude(x) * phase - b.backend.amplitude(moved(x))).abs();
        assert!(d < 1e-4, "`{src}`: amplitud {x} difiere en {d}");
    }
    }

/// Circuitos al azar (semilla fija): 60 programas de 2 a 6 qubits con todas
/// las compuertas que el traductor dice soportar, mezcladas sin criterio.
#[test]
fn el_circuito_nativo_aguanta_circuitos_al_azar() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move |m: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % m
    };
    for case in 0..60 {
        let n = 2 + next(5) as usize;
        let mut src = format!("qreg q[{n}];\n");
        for _ in 0..(8 + next(30)) {
            let a = next(n as u64);
            let b = (a + 1 + next(n as u64 - 1)) % n as u64;
            let angle = (next(6283) as f64) / 1000.0 - 3.1415;
            src += &match next(18) {
                0 => format!("h q[{a}];"),
                1 => format!("x q[{a}];"),
                2 => format!("y q[{a}];"),
                3 => format!("z q[{a}];"),
                4 => format!("s q[{a}];"),
                5 => format!("tdg q[{a}];"),
                6 => format!("sx q[{a}];"),
                7 => format!("rx({angle}) q[{a}];"),
                8 => format!("ry({angle}) q[{a}];"),
                9 => format!("rz({angle}) q[{a}];"),
                10 => format!("cnot q[{a}], q[{b}];"),
                11 => format!("cz q[{a}], q[{b}];"),
                12 => format!("swap q[{a}], q[{b}];"),
                13 => format!("cphase({angle}) q[{a}], q[{b}];"),
                14 => format!("ctrl(q[{a}]) ry({angle}) q[{b}];"),
                15 => format!("ctrl(q[{a}]) h q[{b}];"),
                16 => format!("cnot q[{a}], q[{b}]; cnot q[{a}], q[{b}];"),
                _ if n >= 3 => {
                    let c = (0..n as u64).find(|x| *x != a && *x != b).unwrap();
                    format!("ccx q[{a}], q[{b}], q[{c}];")
                }
                _ => format!("t q[{a}];"),
            };
            src.push('\n');
        }
        let caught = std::panic::catch_unwind(|| nativo_equivale(&src));
        assert!(caught.is_ok(), "caso {case} falla:\n{src}");
    }
}

/// El traductor a compuertas nativas (`rz`, `sx`, `x`, `cz` entre vecinos
/// de una fila) no cambia la física: mismo estado, salvo una fase global y
/// el reacomodo de qubits que deja el ruteo.
#[test]
fn el_circuito_nativo_da_el_mismo_estado() {
    use qr2_lang::isa::{to_isa, Target};
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let programs = [
        "qreg q[2]; h q[0]; cnot q[0], q[1];",
        "qreg q[4]; h q; cnot q[0], q[3]; t q[3]; cz q[1], q[3]; ry(0.7) q[2]; cnot q[3], q[0];",
        "qreg q[3]; h q[0]; ry(1.1) q[1]; x q[2]; ccx q[0], q[1], q[2]; swap q[0], q[2];",
        "qreg q[4]; x q[0]; h q[2]; rx(0.4) q[3]; qft q;",
        "qreg q[3]; h q; ctrl(q[0]) ry(0.9) q[2]; cphase(1.3) q[2], q[0]; ctrl(q[1]) rz(0.5) q[0]; ctrl(q[2]) sx q[1]; ctrl(q[0]) y q[1];",
        "qreg q[5]; h q; ctrl(q[0..4]) z q[4]; h q; sdg q[1]; ctrl(q[4], q[0]) rx(0.3) q[2];",
    ];
    for src in programs {
        nativo_equivale(src);
    }
    // Lo que el hardware no puede hacer todavía se rechaza con un mensaje claro.
    let dynamic = compile("qreg q[1]; creg c[1]; h q[0]; measure q[0] -> c[0]; if (c == 1) { x q[0]; }", &opts).unwrap();
    assert!(to_isa(&dynamic, &Target::line(4), true, true).unwrap_err().contains("run"));
    let silent = compile("qreg q[1]; h q[0];", &opts).unwrap();
    assert!(to_isa(&silent, &Target::line(4), true, true).unwrap_err().contains("measure"));
}

/// Con ruido, ejecutar por lotes da exactamente la misma corrida que ejecutar
/// de a una compuerta: mismos errores sorteados, mismos bits medidos, mismo
/// estado. (El lote se corta donde cae un error; ver `Machine::exec_batch`.)
#[test]
fn con_ruido_el_lote_equivale_a_ir_de_a_una_compuerta() {
    let src = "qreg q[6]; creg c[6]; h q; \
        cnot q[0], q[1]; t q[1]; ry(0.3) q[2]; cz q[2], q[3]; rx(1.1) q[3]; rz(0.4) q[3]; ccx q[0], q[1], q[4]; \
        measure q[0] -> c[0]; if (c == 1) { x q[5]; } h q[5]; s q[5]; cnot q[5], q[2]; qft q; \
        swap q[1], q[4]; h q; measure q -> c;";
    let noise = Some(qr2_engine::NoiseModel { p1: 0.03, p2: 0.06, readout: 0.02 });
    let mut total_events = 0;
    for seed in 1..=200u64 {
        let mut one = machine(src, BackendKind::ExactSoa, seed);
        one.set_noise(noise);
        while !one.finished() {
            one.exec_next().unwrap();
        }
        let mut batch = machine(src, BackendKind::ExactSoa, seed);
        batch.set_noise(noise);
        batch.run_to_end().unwrap();
        assert_eq!(one.clbits, batch.clbits, "semilla {seed}: bits distintos");
        assert_eq!(one.noise_events, batch.noise_events, "semilla {seed}: cantidad de errores distinta");
        for x in 0..64u64 {
            let d = (one.backend.amplitude(x) - batch.backend.amplitude(x)).abs();
            assert!(d < 1e-4, "semilla {seed}: amplitud {x} difiere en {d}");
        }
        total_events += batch.noise_events;
    }
    assert!(total_events > 200, "el test tiene que ejercitar errores de verdad (hubo {total_events})");
}

/// El ruido por operación hace lo que dice: sin ruido reproduce el caso
/// ideal, la lectura asimétrica sesga en el sentido correcto, y un error
/// seguro tras una compuerta siempre deja huella.
#[test]
fn ruido_por_operacion() {
    use qr2_engine::{run_shots_sites, SiteNoise};
    let cfg = EngineConfig::default();
    let compile_plain = |src: &str| Arc::new(compile(src, &CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() }).unwrap());
    // 1. Sin ruido: un par de Bell da sólo 00 y 11.
    let bell = compile_plain("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;");
    let quiet = vec![SiteNoise::default(); bell.ops.len()];
    let r = run_shots_sites(&bell, BackendKind::ExactSoa, &cfg, &quiet, 3, 4000, 1 << 30).unwrap();
    assert_eq!(r.noise_events, 0);
    assert_eq!(r.counts.keys().copied().collect::<Vec<_>>(), vec![0b00, 0b11]);
    assert!((r.counts[&0] as f64 / 4000.0 - 0.5).abs() < 0.04);
    // 2. Lectura asimétrica: |1> se lee 0 el 30 % de las veces; |0> nunca se lee mal.
    let one = compile_plain("qreg q[2]; creg c[2]; x q[0]; measure q -> c;");
    let mut sites = vec![SiteNoise::default(); one.ops.len()];
    for (site, op) in sites.iter_mut().zip(&one.ops) {
        if matches!(op.kind, OpKind::Measure { .. }) {
            site.flip = [0.0, 0.3];
        }
    }
    let r = run_shots_sites(&one, BackendKind::ExactSoa, &cfg, &sites, 5, 20_000, 1 << 30).unwrap();
    assert!(r.counts.keys().all(|k| k & 0b10 == 0), "el qubit en |0> nunca debería leerse 1");
    assert!((*r.counts.get(&0).unwrap_or(&0) as f64 / 20_000.0 - 0.3).abs() < 0.02);
    // 3. Un Pauli seguro tras la única compuerta: X o Y (2 de 3) deshacen el `x`.
    let mut sites = vec![SiteNoise::default(); one.ops.len()];
    sites[0].depolarize = 1.0;
    let r = run_shots_sites(&one, BackendKind::ExactSoa, &cfg, &sites, 9, 12_000, 1 << 30).unwrap();
    assert_eq!(r.noise_events, 12_000);
    assert!((*r.counts.get(&0).unwrap_or(&0) as f64 / 12_000.0 - 2.0 / 3.0).abs() < 0.03);
    // 4. Espera con pérdida de fase antes de la segunda `h`: h·Z·h = X.
    let wait = compile_plain("qreg q[1]; creg c[1]; h q[0]; h q[0]; measure q -> c;");
    let mut sites = vec![SiteNoise::default(); wait.ops.len()];
    sites[1].idle = vec![(0, [0.0, 0.0, 0.25])];
    let r = run_shots_sites(&wait, BackendKind::ExactSoa, &cfg, &sites, 2, 20_000, 1 << 30).unwrap();
    assert!((*r.counts.get(&1).unwrap_or(&0) as f64 / 20_000.0 - 0.25).abs() < 0.02);
    // 5. Un modelo de otro tamaño se rechaza.
    assert!(run_shots_sites(&wait, BackendKind::ExactSoa, &cfg, &[], 1, 10, 1 << 30).is_err());
}
