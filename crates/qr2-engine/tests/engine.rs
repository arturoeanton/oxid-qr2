//! Engine tests: unitarity, correctness of the parallel kernels against a
//! naive reference simulator, SoA ↔ MPS and oracle ↔ gates equivalence.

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
    let p = Arc::new(compile(src, &opts).unwrap_or_else(|e| panic!("does not compile: {e}")));
    let b = create_backend(kind, p.n_qubits, &EngineConfig::default()).unwrap();
    Machine::new(p, b, Some(seed))
}

fn run(src: &str, kind: BackendKind) -> Machine {
    let mut m = machine(src, kind, 1);
    m.run_to_end().unwrap();
    m
}

// ---------------------------------------------------------------------------
// Reference simulator: as simple as possible, in f64, no parallelism.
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

/// Random circuit that mixes every kind of op and exercises low and high
/// strides, and (lo, hi) pairs in the three regimes of the 2-qubit driver.
fn random_ops(n: u32, count: usize, seed: u64) -> Vec<OpKind> {
    let mut rng = Rng64::new(seed);
    let mut ops = Vec::new();
    let pick = |rng: &mut Rng64, k: usize| -> Vec<u32> {
        let mut v: Vec<u32> = Vec::new();
        while v.len() < k {
            // Bias towards the ends (lowest and highest qubits).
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
fn parallel_kernels_match_the_reference() {
    // n = 6 → sequential path; n = 16 and 18 → parallel paths (low stride, high stride and both high).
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
        assert!(worst < 2e-5, "n={n}: maximum difference {worst}");
        // Unitarity: ||ψ||² = 1 ± 1e-5 even when storing in f32.
        let norm = fast.norm_sqr();
        assert!((norm - 1.0).abs() < 1e-5, "n={n}: norm² = {norm}");
    }
}

#[test]
fn bell_and_bloch() {
    let mut m = run("qreg q[2]; h q[0]; cnot q[0], q[1];", BackendKind::ExactSoa);
    let s = std::f64::consts::FRAC_1_SQRT_2;
    assert!((m.backend.amplitude(0).re - s).abs() < 1e-6);
    assert!((m.backend.amplitude(3).re - s).abs() < 1e-6);
    assert!(m.backend.amplitude(1).abs() < 1e-7);
    let snap = m.backend.snapshot(4);
    // Each half of a Bell pair is maximally mixed: purity ½.
    for q in &snap.qubits {
        assert!((q.purity - 0.5).abs() < 1e-6 && (q.p1 - 0.5).abs() < 1e-6);
    }
    assert_eq!(snap.top.len(), 2);

    // |+i> = S·H|0>: y = +1 (checks the sign convention of ρ).
    let mut m = run("qreg q[1]; h q[0]; s q[0];", BackendKind::ExactSoa);
    let q = m.backend.snapshot(0).qubits[0];
    assert!((q.y - 1.0).abs() < 1e-6 && q.x.abs() < 1e-6 && (q.purity - 1.0).abs() < 1e-6);
}

#[test]
fn qft_matches_the_formula() {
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
        // iqft undoes qft; so does the approximate QFT with a generous cutoff.
        let mut m = run(&format!("qreg q[{n}]; {prep} qft q; iqft q;"), BackendKind::ExactSoa);
        assert!((m.backend.amplitude(x).re - 1.0).abs() < 1e-5);
        let mut m = run(&format!("qreg q[{n}]; {prep} aqft(4) q; inv {{ aqft(4) q; }}"), BackendKind::ExactSoa);
        assert!((m.backend.amplitude(x).re - 1.0).abs() < 1e-5);
    }
}

const MIXED_CIRCUIT: &str = r#"
    qreg q[9];
    h q[0];
    for i in 0..8 { cnot q[i], q[i+1]; }          // GHZ
    for i in 0..9 { ry(0.3 + 0.2*i) q[i]; rz(0.1*i*i) q[i]; }
    qft q[0..6];
    ctrl(q[8], q[1]) rx(0.7) q[4];                 // long-range multi-controlled
    ctrl(q[0]) swap q[2], q[7];
    compute { h q[3]; cnot q[3], q[5]; } action { ctrl(q[5], q[6], q[7]) z q[8]; } uncompute;
    iqft q[3..9];
    cphase(pi/3) q[0], q[8];
"#;

#[test]
fn soa_and_mps_are_equivalent_with_enough_chi() {
    let mut exact = run(MIXED_CIRCUIT, BackendKind::ExactSoa);
    let mut mps = run(MIXED_CIRCUIT, BackendKind::Mps);
    assert!((exact.backend.norm_sqr() - 1.0).abs() < 1e-5);
    assert!((mps.backend.norm_sqr() - 1.0).abs() < 1e-9);
    let mut worst = 0f64;
    for i in 0..(1u64 << 9) {
        worst = worst.max((exact.backend.amplitude(i) - mps.backend.amplitude(i)).abs());
    }
    assert!(worst < 1e-5, "SoA vs MPS amplitudes differ by {worst}");

    // The telemetry (reduced matrices) must match too.
    let (a, b) = (exact.backend.snapshot(8), mps.backend.snapshot(8));
    assert!((b.fidelity - 1.0).abs() < 1e-6, "with χ = 64 and 9 qubits it must not truncate");
    for (x, y) in a.qubits.iter().zip(&b.qubits) {
        for (u, v) in [(x.p1, y.p1), (x.x, y.x), (x.y, y.y), (x.z, y.z), (x.purity, y.purity)] {
            assert!((u - v).abs() < 1e-4, "{x:?} vs {y:?}");
        }
    }
    assert_eq!(a.top[0].index, b.top[0].index);
}

#[test]
fn fusion_does_not_change_the_state() {
    let base = compile(MIXED_CIRCUIT, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
    let exec = |p: qr2_lang::Program| {
        let n = p.n_qubits;
        let mut m = Machine::new(Arc::new(p), create_backend(BackendKind::ExactSoa, n, &EngineConfig::default()).unwrap(), Some(1));
        m.run_to_end().unwrap();
        m
    };
    let n_base = base.ops.len();
    let mut a = exec(base);
    // Levels 1Q, 2Q and cones of 3–4 qubits (8×8 and 16×16 matrices).
    let mut prev = n_base;
    for k in 1..=4 {
        let fused = compile(MIXED_CIRCUIT, &CompileOptions { fusion: Fusion::Global, fuse_max_qubits: k, ..CompileOptions::exact() }).unwrap();
        assert!(fused.ops.len() <= prev, "k={k}: more fusion cannot give more ops");
        prev = fused.ops.len();
        if k >= 3 {
            assert!(fused.ops.iter().any(|o| matches!(o.kind, OpKind::GateK { .. })), "k={k}: there must be dense blocks");
        }
        let mut b = exec(fused);
        for i in 0..(1u64 << 9) {
            assert!((a.backend.amplitude(i) - b.backend.amplitude(i)).abs() < 1e-5, "k={k}");
        }
    }
    assert!(prev * 3 < n_base, "k=4 fusion must compress heavily: {prev} vs {n_base}");
}

#[test]
fn tiled_cache_blocking_matches_the_reference() {
    // Same random circuit, delivered in batches, with buffers for 1, 3 and 7 high qubits.
    for (n, tile) in [(16u32, 10usize), (18, 12), (18, 16)] {
        let ops = random_ops(n, 200, 7 + n as u64);
        let mut tiled = CpuSoaBackend::new(n as usize, tile).unwrap();
        let mut slow = Naive::new(n as usize);
        let refs: Vec<&OpKind> = ops.iter().collect();
        for chunk in refs.chunks(37) {
            tiled.apply_batch(chunk).unwrap();
        }
        ops.iter().for_each(|op| slow.apply(op));
        let worst = slow.0.iter().enumerate().map(|(i, s)| (tiled.amplitude(i as u64) - *s).abs()).fold(0f64, f64::max);
        assert!(worst < 2e-5, "n={n}: maximum difference {worst}");
    }
}

/// Every pair of qubits (each distance has its own vector code) with every shape
/// of matrix, from states too small for a vector on.
#[test]
fn every_position_and_shape_of_a_gate() {
    let mut rng = Rng64::new(3);
    let id = [[C64::ONE, C64::ZERO], [C64::ZERO, C64::ONE]];
    for n in [2usize, 3, 4, 5, 7, 15] {
        let mut fast = CpuSoaBackend::new(n, 0).unwrap();
        let mut slow = Naive::new(n);
        let mut both = |op: OpKind| {
            fast.apply(&op).unwrap();
            slow.apply(&op);
        };
        (0..n as u32).for_each(|q| both(OpKind::Gate { name: "u", m: random_u(&mut rng), target: q, controls: vec![] }));
        let near = |q: usize| n < 15 || q < 5 || q > 12;
        for a in (0..n).filter(|&q| near(q)) {
            let real = gate_ry(rng.next_f64() * 6.0);
            let zero_one = mat2_mul(&gate_x(), &gate_rz(1.0));
            for m in [random_u(&mut rng), real, gate_rz(0.7), gate_z(), gate_x(), zero_one] {
                both(OpKind::Gate { name: "g", m, target: a as u32, controls: vec![] });
                for b in (0..n).filter(|&q| q != a && near(q)) {
                    both(OpKind::Gate { name: "g", m, target: a as u32, controls: vec![b as u32] });
                }
            }
            for b in (0..n).filter(|&q| q != a && near(q)) {
                let (u, v) = (random_u(&mut rng), random_u(&mut rng));
                let (on_a, on_b) = (mat4_embed_1q(&u, false), mat4_embed_1q(&v, true));
                let entangled = mat4_mul(&mat4_controlled(&u, true), &mat4_mul(&on_a, &on_b));
                let diagonal = mat4_mul(&mat4_controlled(&gate_rz(0.4), true), &mat4_embed_1q(&gate_rz(1.1), false));
                for m in [entangled, diagonal, on_a, on_b, mat4_controlled(&v, true), mat4_controlled(&v, false), mat4_embed_1q(&id, false)] {
                    both(OpKind::Gate2 { a: a as u32, b: b as u32, m: Box::new(m) });
                }
                both(OpKind::Swap { a: a as u32, b: b as u32, controls: vec![] });
            }
        }
        let worst = slow.0.iter().enumerate().map(|(i, s)| (fast.amplitude(i as u64) - *s).abs()).fold(0f64, f64::max);
        assert!(worst < 2e-5, "n={n}: maximum difference {worst}");
    }
}

/// Many measurements in a row are written to memory only once: with qubits inside
/// and outside a chunk, repeated ones and reads in between.
#[test]
fn measurements_in_a_row_match_the_reference() {
    for n in [5usize, 16] {
        let mut rng = Rng64::new(n as u64);
        for round in 0..6 {
            let ops = random_ops(n as u32, 40, 100 + round);
            let (mut fast, mut slow) = (CpuSoaBackend::new(n, 16).unwrap(), Naive::new(n));
            fast.apply_batch(&ops.iter().collect::<Vec<_>>()).unwrap();
            ops.iter().for_each(|op| slow.apply(op));
            for step in 0..12 {
                let q = (rng.next_u64() % n as u64) as usize;
                let weight = |s: &Naive, bit: usize| s.0.iter().enumerate().filter(|(i, _)| i >> q & 1 == bit).map(|(_, a)| a.norm_sqr()).sum::<f64>();
                let p1 = weight(&slow, 1);
                assert!((fast.prob_one(q) - p1).abs() < 1e-5, "n={n} round {round} step {step}: P(1) of qubit {q}");
                let outcome = (rng.next_f64() < p1) as usize;
                let scale = 1.0 / weight(&slow, outcome).sqrt();
                slow.0.iter_mut().enumerate().for_each(|(i, a)| *a = if i >> q & 1 == outcome { *a * C64::new(scale, 0.0) } else { C64::ZERO });
                fast.collapse(q, outcome as u8);
                match rng.next_u64() % 4 {
                    0 => {
                        let op = OpKind::Gate { name: "h", m: gate_h(), target: q as u32, controls: vec![] };
                        fast.apply(&op).unwrap();
                        slow.apply(&op);
                    }
                    1 => assert!((fast.norm_sqr() - 1.0).abs() < 1e-5),
                    _ => {}
                }
            }
            let worst = slow.0.iter().enumerate().map(|(i, s)| (fast.amplitude(i as u64) - *s).abs()).fold(0f64, f64::max);
            assert!(worst < 2e-5, "n={n} round {round}: maximum difference {worst}");
        }
    }
}

#[test]
fn an_impossible_collapse_does_not_bring_back_a_discarded_branch() {
    let mut b = CpuSoaBackend::new(2, 0).unwrap();
    for q in 0..2 {
        b.apply(&OpKind::Gate { name: "h", m: qr2_lang::math::gate_h(), target: q, controls: vec![] }).unwrap();
    }
    b.collapse(0, 0);
    b.collapse(0, 1);
    assert_eq!(b.prob_one(1), 0.0);
    b.collapse(1, 0);
    assert!((0..4).all(|i| b.amplitude(i).abs() == 0.0));
}

/// A state that does not fit in the bond is approximate, and says so.
#[test]
fn many_runs_report_the_fidelity() {
    let src = "qreg q[8]; creg c[8]; for r in 0..6 { for i in 0..8 { ry(0.7 * i + r + 0.3) q[i]; } for i in 0..7 { cnot q[i], q[i + 1]; } } measure q -> c;";
    let program = Arc::new(compile(src, &CompileOptions::mps()).unwrap());
    let run = |kind, chi_max| qr2_engine::run_shots(&program, kind, &EngineConfig { chi_max, ..EngineConfig::default() }, None, 1, 20, 2, 1 << 30).unwrap().fidelity;
    for kind in [BackendKind::Mps, BackendKind::Camps] {
        assert!(run(kind, 16) > 0.999_999, "{kind:?}");
        assert!(run(kind, 2) < 0.99, "{kind:?}");
    }
}

/// The GPU applies many gates per dispatch, on pieces of 2^12 amplitudes: states
/// below, equal to and above that size, with blocks of up to 4 qubits.
#[test]
fn metal_sweeps_match_the_cpu() {
    if !qr2_engine::metal_available() {
        return;
    }
    for n in [5u32, 11, 12, 13, 17] {
        let mut ops = random_ops(n, 150, 50 + n as u64);
        let mut rng = Rng64::new(n as u64);
        for k in [3u32, 4] {
            // A dense block: the product of gates on every qubit and between neighbours.
            let src = format!("qreg q[{n}]; for r in 0..3 {{ for i in 0..{k} {{ ry(0.3 + i + r) q[(i * 3 + 1) % {n}]; }} for i in 0..{} {{ cnot q[(i * 3 + 1) % {n}], q[(i * 3 + 4) % {n}]; }} }}", k - 1);
            let fused = compile(&src, &CompileOptions { fusion: Fusion::Global, fuse_max_qubits: k as usize, ..CompileOptions::exact() }).unwrap();
            for op in fused.ops {
                ops.insert(n as usize + (rng.next_u64() % 100) as usize, op.kind);
            }
        }
        assert!(ops.iter().any(|op| matches!(op, OpKind::GateK { .. })));
        let mut cpu = CpuSoaBackend::new(n as usize, 0).unwrap();
        let mut gpu = create_backend(BackendKind::Metal, n as usize, &EngineConfig::default()).unwrap();
        ops.iter().for_each(|op| cpu.apply(op).unwrap());
        for chunk in ops.iter().collect::<Vec<_>>().chunks(90) {
            gpu.apply_batch(chunk).unwrap();
        }
        let worst = (0..1u64 << n).map(|i| (cpu.amplitude(i) - gpu.amplitude(i)).abs()).fold(0f64, f64::max);
        assert!(worst < 2e-5, "n={n}: maximum difference {worst}");
    }
}

/// Bloch vectors of every qubit against the definition, for states of one piece
/// and of many (each qubit takes a different path).
#[test]
fn telemetry_of_every_qubit_matches_the_definition() {
    for (n, kind) in [(2u32, BackendKind::ExactSoa), (4, BackendKind::ExactSoa), (6, BackendKind::ExactSoa), (18, BackendKind::ExactSoa), (6, BackendKind::BlockFp16), (15, BackendKind::BlockFp16)] {
        let ops: Vec<OpKind> = if n == 2 { vec![OpKind::Gate { name: "h", m: gate_h(), target: 0, controls: vec![] }, OpKind::Gate { name: "g", m: gate_ry(0.7), target: 1, controls: vec![0] }] } else { random_ops(n, 60, n as u64) };
        let mut backend = create_backend(kind, n as usize, &EngineConfig::default()).unwrap();
        let mut slow = Naive::new(n as usize);
        backend.apply_batch(&ops.iter().collect::<Vec<_>>()).unwrap();
        ops.iter().for_each(|op| slow.apply(op));
        let snap = backend.snapshot(4);
        assert!((snap.norm_sqr - 1.0).abs() < 2e-3 && snap.qubits.len() == n as usize);
        let tolerance = if kind == BackendKind::ExactSoa { 1e-5 } else { 2e-3 };
        for (q, seen) in snap.qubits.iter().enumerate() {
            let (mut p1, mut c) = (0.0, C64::ZERO);
            for (i, a) in slow.0.iter().enumerate() {
                if i >> q & 1 == 1 {
                    p1 += a.norm_sqr();
                } else {
                    let b = slow.0[i | 1 << q];
                    c = c + C64::new(a.re * b.re + a.im * b.im, a.re * b.im - a.im * b.re);
                }
            }
            for (got, want) in [(seen.p1, p1), (seen.x, 2.0 * c.re), (seen.y, 2.0 * c.im), (seen.z, 1.0 - 2.0 * p1)] {
                assert!((got as f64 - want).abs() < tolerance, "{kind:?}, {n} qubits, qubit {q}: {got} and not {want}");
            }
        }
    }
}

/// `x -> a·x mod N` on registers of every kind: scattered, reversed, with
/// controls below, inside and above.
#[test]
fn modular_multiplication_moves_the_right_amplitudes() {
    let n = 16u32;
    for (targets, controls) in [((0..14).collect::<Vec<u32>>(), vec![15u32]), ((2..16).collect(), vec![0]), ((0..14).rev().collect(), vec![]), ((0..16).filter(|q| ![3, 9].contains(q)).collect(), vec![9, 3]), (vec![1, 15, 4, 8], vec![0, 14])] {
        let (size, a) = if targets.len() == 4 { (15u64, 7u64) } else { (15_251, 1234) };
        let ops = random_ops(n, 30, 5);
        let mut fast = HybridOracleBackend::new(n as usize, 16).unwrap();
        fast.apply_batch(&ops.iter().collect::<Vec<_>>()).unwrap();
        let before: Vec<C64> = (0..1u64 << n).map(|i| fast.amplitude(i)).collect();
        fast.apply(&OpKind::ModMul { a, n: size, targets: targets.clone(), controls: controls.clone() }).unwrap();
        for (i, old) in before.iter().enumerate() {
            let x = targets.iter().enumerate().fold(0u64, |x, (k, t)| x | ((i >> t & 1) as u64) << k);
            let mut to = i;
            if x < size && controls.iter().all(|c| i >> c & 1 == 1) {
                let y = a * x % size;
                targets.iter().enumerate().for_each(|(k, t)| to = to & !(1 << t) | ((y >> k & 1) as usize) << t);
            }
            assert_eq!(fast.amplitude(to as u64), *old, "{targets:?} {controls:?}: {i} -> {to}");
        }
    }
}

#[test]
fn dense_k_qubit_kernel() {
    // Blocks of 3 and 4 qubits at low, high and mixed positions, sequential and parallel n.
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
            // Dense unitary = product of embedded gates; the reference applies them one by one.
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
        assert!(worst < 1e-5, "n={n}: maximum difference {worst}");
    }
}

/// Shor's QPE with a full counting register: same source, two compilations.
fn shor_qpe(n_mod: u64, a: u64, n: u32, m: u32) -> String {
    format!(
        "let N = {n_mod}; let a = {a}; qreg cnt[{m}]; qreg work[{n}];
         h cnt; x work[0];
         for k in 0..{m} {{ ctrl(cnt[k]) mod_mul(pow_mod(a, 2**k, N), N) work; }}
         iqft cnt;"
    )
}

fn oracle_vs_gates(n_mod: u64, a: u64, n: u32, m: u32) {
    let src = shor_qpe(n_mod, a, n, m);
    let mut hybrid = run(&src, BackendKind::HybridOracle);
    let mut gates = run(&src, BackendKind::ExactSoa);
    let shared = (n + m) as u64;
    assert_eq!(gates.program.n_qubits as u64, shared + n as u64 + 2, "Beauregard ancillas");
    // The ancillas take the high bits and must return to |0>: the whole norm
    // lives in the first 2^(n+m) indices and, amplitude by amplitude (magnitude
    // and PHASE), it matches the oracle.
    let (mut worst, mut weight) = (0f64, 0f64);
    for i in 0..(1u64 << shared) {
        let g = gates.backend.amplitude(i);
        weight += g.norm_sqr();
        worst = worst.max((g - hybrid.backend.amplitude(i)).abs());
    }
    assert!((weight - 1.0).abs() < 1e-4, "N={n_mod}: the ancillas did not return to |0> (weight {weight})");
    assert!(worst < 2e-4, "N={n_mod}: oracle and gates differ by {worst}");
    assert!((gates.backend.norm_sqr() - 1.0).abs() < 1e-4);
}

#[test]
fn mod_mul_gates_match_the_oracle_n15() {
    oracle_vs_gates(15, 7, 4, 8);
    oracle_vs_gates(15, 2, 4, 4);
}

#[test]
fn mod_mul_gates_match_the_oracle_n21_and_n35() {
    oracle_vs_gates(21, 2, 5, 6);
    oracle_vs_gates(35, 3, 6, 5);
}

#[test]
fn mod_mul_gates_match_the_oracle_n143() {
    oracle_vs_gates(143, 5, 8, 4);
}

#[test]
fn oracle_is_the_correct_permutation() {
    // |x> → |7x mod 15> for x < 15, identity for x = 15; controlled by c.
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
fn born_measurement_and_collapse() {
    // H|0> measured many times: ~50/50.
    let mut ones = 0;
    for seed in 0..400 {
        let mut m = machine("qreg q[1]; creg c[1]; h q[0]; measure q[0] -> c[0];", BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        ones += m.clbits;
    }
    assert!((150..250).contains(&ones), "suspicious bias: {ones}/400");

    // Bell: the outcomes always agree; after measuring, the state stays normalized.
    for kind in [BackendKind::ExactSoa, BackendKind::Mps] {
        for seed in 0..20 {
            let mut m = machine("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;", kind, seed);
            m.run_to_end().unwrap();
            assert!(m.clbits == 0 || m.clbits == 3);
            assert!((m.backend.norm_sqr() - 1.0).abs() < 1e-5);
        }
    }

    // measure_reset recycles the qubit: it always ends in |0>.
    for seed in 0..10 {
        let mut m = machine("qreg q[1]; creg c[1]; h q[0]; measure_reset q[0] -> c[0];", BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        assert!(m.backend.prob_one(0) < 1e-9);
    }
}

#[test]
fn teleportation_rebuilds_the_state() {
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
            // If the teleportation worked, undoing the preparation leaves Bob in |0>.
            assert!(m.backend.prob_one(2) < 1e-6, "seed {seed}: Bob did not receive the state");
        }
    }
    assert!(seen.len() >= 3, "several measurement outcomes should be seen");
}

#[test]
fn step_and_breakpoints() {
    let mut m = machine("qreg q[3];\nh q;\nbreakpoint \"hello\";\nqft q;\nx q[0];", BackendKind::ExactSoa, 1);
    assert_eq!(m.step_statement().unwrap(), Event::Advanced); // `h q;` = 3 ops, 1 statement
    assert_eq!(m.pc, 3);
    assert_eq!(m.step_statement().unwrap(), Event::Breakpoint { msg: "hello".into(), line: 3 });
    assert_eq!(m.step_statement().unwrap(), Event::Advanced); // the whole qft at once
    assert_eq!(m.last_line, 4);
    assert_eq!(m.step_statement().unwrap(), Event::Finished);
    m.reset();
    let ev = m.run_slice(std::time::Duration::from_secs(5), true).unwrap();
    assert!(matches!(ev, Event::Breakpoint { .. }));
    assert_eq!(m.run_slice(std::time::Duration::from_secs(5), true).unwrap(), Event::Finished);
}

#[test]
fn mps_ghz_of_60_qubits() {
    let src = "qreg q[60]; h q[0]; for i in 0..59 { cnot q[i], q[i+1]; }";
    let mut m = run(src, BackendKind::Mps);
    let snap = m.backend.snapshot(8);
    // 2^60 dense amplitudes would be ~9 exabytes; the MPS uses a few KB.
    assert!(m.backend.memory_bytes() < 64 * 1024, "MPS memory: {} bytes", m.backend.memory_bytes());
    assert_eq!(snap.bonds.len(), 59);
    for b in &snap.bonds {
        assert_eq!(b.chi, 2);
        assert!((b.entropy - 1.0).abs() < 1e-6, "S = 1 bit at every cut of a GHZ");
    }
    for q in &snap.qubits {
        assert!((q.purity - 0.5).abs() < 1e-6 && (q.p1 - 0.5).abs() < 1e-6);
    }
    // Sampling finds exactly |00…0> and |11…1>, each with P = ½.
    assert_eq!(snap.top.len(), 2);
    let all_ones = (1u64 << 60) - 1;
    assert!(snap.top.iter().all(|t| (t.index == 0 || t.index == all_ones) && (t.prob - 0.5).abs() < 1e-6));
    assert!((snap.spectrum[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);

    // "Spooky action": collapsing qubit 0 fixes the other 59 instantly.
    m.backend.collapse(0, 1);
    let snap = m.backend.snapshot(4);
    assert!(snap.qubits.iter().all(|q| (q.p1 - 1.0).abs() < 1e-6 && (q.purity - 1.0).abs() < 1e-6));
    assert!(snap.bonds.iter().all(|b| b.chi == 1 && b.entropy.abs() < 1e-6));
    assert_eq!(snap.top[0].index, all_ones);
}

#[test]
fn mps_truncation_reduces_the_fidelity() {
    // A strongly entangling circuit does not fit in χ = 2: the fidelity must drop.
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
    assert!((f_full - 1.0).abs() < 1e-9 && chi_full > 2, "required χ = {chi_full}");
    assert!(f_trunc < 0.999 && chi_trunc <= 2, "truncated fidelity = {f_trunc}");
}

// ---------------------------------------------------------------------------
// Phase 1.5: alternative backends against CpuSoaBackend
// ---------------------------------------------------------------------------

const QFT_12: &str = "qreg q[12]; x q[0]; x q[3]; x q[7]; h q[10]; qft q; rz(0.3) q[5]; iqft q[2..12];";

/// Compares measurement probabilities (per-qubit marginals and those of the
/// dominant basis states) of `kind` against the reference f32 statevector.
fn same_probabilities(src: &str, kind: BackendKind, tol: f64) -> f64 {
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
    assert!(worst < tol, "{kind:?}: probabilities differ by {worst} (tolerance {tol})");
    (other.backend.norm_sqr() - 1.0).abs()
}

#[test]
fn blockfp16_matches_soa_on_qft_and_shor() {
    let drift = same_probabilities(QFT_12, BackendKind::BlockFp16, 1e-3);
    assert!(drift < 1e-3, "QFT norm drift: {drift}");
    let drift = same_probabilities(MIXED_CIRCUIT, BackendKind::BlockFp16, 1e-3);
    assert!(drift < 1e-3, "mixed-circuit norm drift: {drift}");
    // Shor N = 15 with pure gates: 18 qubits, ~1500 gates.
    let drift = same_probabilities(&shor_qpe(15, 7, 4, 8), BackendKind::BlockFp16, 1e-3);
    assert!(drift < 5e-3, "Shor norm drift: {drift}");
}

#[test]
fn blockfp16_does_not_underflow_and_uses_half_the_ram() {
    // Uniform superposition of 22 qubits: each amplitude is 2^-11, and with more
    // qubits it would fall below the smallest normal f16 (2^-14). The per-block
    // `scale` keeps the full mantissa whatever the global magnitude.
    let n = 22;
    let mut m = run(&format!("qreg q[{n}]; h q;"), BackendKind::BlockFp16);
    assert!((m.backend.norm_sqr() - 1.0).abs() < 1e-6);
    let want = (0.5f64).powi(n / 2);
    assert!((m.backend.amplitude(123_456).re - want).abs() < want * 1e-6);
    let dense = 8usize << n;
    assert!(m.backend.memory_bytes() * 100 < dense * 51, "50% de un statevector f32~must take ~50% of an f32 statevector~50% de un statevector f32");
    // Measurement and collapse on a low qubit (inside the block) and a high one (block index).
    for q in [3usize, 20] {
        m.backend.collapse(q, 1);
        assert!((m.backend.prob_one(q) - 1.0).abs() < 1e-6 && (m.backend.norm_sqr() - 1.0).abs() < 1e-4);
    }
    // Small states (less than one block) work too.
    let mut m = run("qreg q[3]; h q[0]; cnot q[0], q[1]; cnot q[1], q[2];", BackendKind::BlockFp16);
    assert!((m.backend.amplitude(7).norm_sqr() - 0.5).abs() < 1e-3);
}

#[test]
fn metal_matches_soa_on_qft_and_shor() {
    if !metal_available() {
        eprintln!("no Metal GPU on this machine: test skipped");
        return;
    }
    for src in [QFT_12, MIXED_CIRCUIT, &shor_qpe(15, 7, 4, 8)] {
        let drift = same_probabilities(src, BackendKind::Metal, 1e-5);
        assert!(drift < 1e-4, "norm drift on the GPU: {drift}");
    }
    // Dense blocks of 3–4 qubits and large batches in a single command buffer.
    let fused = compile(MIXED_CIRCUIT, &CompileOptions { fusion: Fusion::Global, fuse_max_qubits: 4, ..CompileOptions::exact() }).unwrap();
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
    // Measurement + collapse on shared memory, without copies.
    gpu.backend.collapse(2, 1);
    assert!((gpu.backend.prob_one(2) - 1.0).abs() < 1e-6 && (gpu.backend.norm_sqr() - 1.0).abs() < 1e-5);
}

// ---------------------------------------------------------------------------
// Clifford (tableau) and CAMPS
// ---------------------------------------------------------------------------

/// Random circuit in `.qr2` syntax; `non_clifford` adds t, rotations and cphase.
fn random_program(n: u64, steps: usize, seed: u64, non_clifford: bool) -> String {
    let mut rng = Rng64::new(seed);
    let mut src = format!("qreg q[{n}];\n");
    for _ in 0..steps {
        let a = rng.next_u64() % n;
        let b = (a + 1 + rng.next_u64() % (n - 1)) % n;
        let ang = rng.next_f64() * 6.0;
        src += &match rng.next_u64() % if non_clifford { 16 } else { 11 } {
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
fn clifford_tableau_matches_statevector() {
    for seed in 0..6 {
        let src = random_program(8, 120, seed, false);
        let (mut a, mut b) = (run(&src, BackendKind::ExactSoa), run(&src, BackendKind::Clifford));
        let (sa, sb) = (a.backend.snapshot(0), b.backend.snapshot(8));
        for (x, y) in sa.qubits.iter().zip(&sb.qubits) {
            assert!((x.p1 - y.p1).abs() < 1e-5 && (x.x - y.x).abs() < 1e-5 && (x.y - y.y).abs() < 1e-5, "seed {seed}");
        }
        // Magnitude of the amplitudes: inside and outside the support.
        for i in 0..256u64 {
            assert!((a.backend.amplitude(i).abs() - b.backend.amplitude(i).abs()).abs() < 1e-5, "seed {seed}, |amp({i})|");
        }
        // Every sample in the top-K falls in the support with the right probability.
        for t in &sb.top {
            assert!((a.backend.amplitude(t.index).norm_sqr() - t.prob as f64).abs() < 1e-5);
        }
        // Collapse in both and compare again.
        let q = (seed % 8) as usize;
        let outcome = (a.backend.prob_one(q) > 0.75) as u8;
        a.backend.collapse(q, outcome);
        b.backend.collapse(q, outcome);
        for k in 0..8 {
            assert!((a.backend.prob_one(k) - b.backend.prob_one(k)).abs() < 1e-5, "seed {seed}: post-collapse q{k}");
        }
    }
}

#[test]
fn clifford_ghz_of_500_qubits_and_rejection_of_non_clifford() {
    let mut m = run("qreg q[500]; creg c[2]; h q[0]; for i in 0..499 { cnot q[i], q[i+1]; } measure q[17] -> c[0]; measure q[499] -> c[1];", BackendKind::Clifford);
    // GHZ: a single coin decides all 500 qubits.
    let c = m.creg("c").unwrap();
    assert!(c == 0 || c == 3, "the two ends of the GHZ must agree: {c}");
    for q in [0usize, 250, 498] {
        assert_eq!(m.backend.prob_one(q), if c == 3 { 1.0 } else { 0.0 });
    }
    assert!(m.backend.memory_bytes() < 300_000, "130 KB~the 500-qubit tableau takes ~130 KB~130 KB");
    let p = compile("qreg q[2]; h q[0]; t q[0];", &CompileOptions::clifford()).unwrap();
    let mut m = Machine::new(Arc::new(p), create_backend(BackendKind::Clifford, 2, &EngineConfig::default()).unwrap(), Some(1));
    assert!(m.run_to_end().unwrap_err().0.contains("Clifford"));
}

#[test]
fn camps_matches_statevector() {
    for seed in 0..5 {
        let src = random_program(7, 90, 100 + seed, true);
        let (mut a, mut b) = (run(&src, BackendKind::ExactSoa), run(&src, BackendKind::Camps));
        // The amplitudes match up to the global phase the tableau absorbs.
        let k = (0..128u64).max_by(|&i, &j| a.backend.amplitude(i).norm_sqr().total_cmp(&a.backend.amplitude(j).norm_sqr())).unwrap();
        let ph = a.backend.amplitude(k) * b.backend.amplitude(k).inv();
        assert!((ph.abs() - 1.0).abs() < 1e-4, "seed {seed}: |global phase| = {}", ph.abs());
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
            assert!((a.backend.prob_one(k) - b.backend.prob_one(k)).abs() < 1e-4, "seed {seed}: post-collapse q{k}");
        }
    }
    same_probabilities(QFT_12, BackendKind::Camps, 1e-4);
}

#[test]
fn camps_absorbs_clifford_entanglement() {
    // GHZ of 80 qubits + a layer of T + partial un-GHZ. For a plain MPS the GHZ
    // costs χ = 2 at every cut; in CAMPS the GHZ lives in the tableau and the T
    // (diagonal) become rotations of a single string: χ ≤ 2 and the
    // inner MPS starts at χ = 1.
    let ghz = "qreg q[80]; h q[0]; for i in 0..79 { cnot q[i], q[i+1]; }";
    let mut m = run(ghz, BackendKind::Camps);
    let s = m.backend.snapshot(4);
    assert!(s.bonds.iter().all(|b| b.chi == 1), "a pure Clifford circuit must not touch the MPS");
    assert!(s.qubits.iter().all(|q| (q.p1 - 0.5).abs() < 1e-9 && q.purity < 0.51));
    assert!(s.top.iter().all(|t| (t.prob - 0.5).abs() < 1e-6 && (t.index == 0 || t.index == u64::MAX)));
    let mut m = run(&format!("{ghz} t q[40]; rz(0.3) q[7]; creg c[2]; measure q[3] -> c[0]; measure q[77] -> c[1];"), BackendKind::Camps);
    let c = m.creg("c").unwrap();
    assert!(c == 0 || c == 3);
    assert!(m.backend.snapshot(0).bonds.iter().all(|b| b.chi <= 2));
}

#[test]
fn mps_with_qr_and_configurable_cutoff() {
    // Moving the center by QR changes neither the state nor the λ.
    let mut m = run(MIXED_CIRCUIT, BackendKind::Mps);
    let mut r = run(MIXED_CIRCUIT, BackendKind::ExactSoa);
    for q in [8usize, 0, 4, 7, 1] {
        assert!((m.backend.prob_one(q) - r.backend.prob_one(q)).abs() < 1e-6);
    }
    for i in (0..512u64).step_by(7) {
        assert!((m.backend.amplitude(i) - r.backend.amplitude(i)).abs() < 1e-6);
    }
    // An aggressive cutoff discards more weight than a fine one.
    let fid = |cutoff: f64| {
        let p = compile(MIXED_CIRCUIT, &CompileOptions::mps()).unwrap();
        let cfg = EngineConfig { svd_cutoff: cutoff, ..EngineConfig::default() };
        let mut m = Machine::new(Arc::new(p), create_backend(BackendKind::Mps, 9, &cfg).unwrap(), Some(1));
        m.run_to_end().unwrap();
        m.backend.snapshot(0).fidelity
    };
    assert!(fid(1e-12) > 0.999999 && fid(1e-3) < fid(1e-12));
}

// ---------------------------------------------------------------------------
// OpenQASM: same state as the equivalent .qr2, and export → import is faithful
// ---------------------------------------------------------------------------

/// Largest amplitude difference between two programs, ignoring the global phase.
fn distance(a: &str, b: &str) -> f64 {
    let (mut x, mut y) = (run(a, BackendKind::ExactSoa), run(b, BackendKind::ExactSoa));
    assert_eq!(x.program.n_qubits, y.program.n_qubits);
    let dim = 1u64 << x.program.n_qubits;
    let pivot = (0..dim).max_by(|&i, &j| x.backend.amplitude(i).abs().total_cmp(&x.backend.amplitude(j).abs())).unwrap();
    let phase = y.backend.amplitude(pivot) * x.backend.amplitude(pivot).inv();
    let phase = phase.scale(1.0 / phase.abs());
    (0..dim).map(|i| (x.backend.amplitude(i) * phase - y.backend.amplitude(i)).abs()).fold(0.0, f64::max)
}

#[test]
fn qasm_standard_gates_match_the_native_ones() {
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
    let native = "qreg q[4]; h q;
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
    assert!(distance(qasm, native) < 1e-6);
}

#[test]
fn qasm_user_defined_gate_and_broadcast() {
    // A QFT written the way Qiskit exports it: custom gates, parameters and loops.
    let qasm = r#"OPENQASM 3.0;
include "stdgates.inc";
gate rot(k) c, t { cp(2 * pi / 2 ** k) c, t; }
gate my_qft a, b, c {
  h c; rot(2) b, c; rot(3) a, c;
  h b; rot(2) a, b;
  h a;
  swap a, c;
}
gate global_phase a { gphase(pi / 3); x a; }
qubit[3] q;
qubit[3] r;
x q[0]; x q[2];
my_qft q[0], q[1], q[2];
cx q, r;                 // broadcast: three CNOTs, one per index
ctrl @ global_phase q[0], r[1];
for int i in [2:-1:0] { rz(pi / (i + 1)) r[i]; }
for int j in {0, 2} { h r[j]; }
"#;
    let native = "qreg q[3]; qreg r[3]; x q[0]; x q[2]; qft q; cnot q, r;
        phase(pi/3) q[0]; cnot q[0], r[1];
        rz(pi/3) r[2]; rz(pi/2) r[1]; rz(pi) r[0]; h r[0]; h r[2];";
    assert!(distance(qasm, native) < 1e-6);
}

#[test]
fn qasm_teleportation_with_feed_forward_and_reset() {
    // Mid-circuit measurements, conditional corrections and `reset`.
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
ry(-1.1) q[2];           // undoes the teleported state: q[2] returns to |0>
reset q[0]; reset q[1];
r = measure q[2];
if (m == 3 && r == 0) { x q[0]; }
"#;
    for seed in 0..12 {
        let mut m = machine(qasm, BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        assert_eq!(m.creg("r"), Some(0), "the teleportation must be exact (seed {seed})");
        // After the `reset`s, q[1] and q[2] are in |0>; q[0] is flipped only if m == 3.
        let expected = u64::from(m.creg("m") == Some(3));
        assert!((m.backend.amplitude(expected).abs() - 1.0).abs() < 1e-5, "seed {seed}");
    }
}

#[test]
fn exporting_and_importing_qasm_preserves_the_circuit() {
    // With the same seed, the original and its OpenQASM round trip must
    // measure the same and end in the same state.
    let programs = [
        "qreg q[5]; creg c[5]; h q; qft q; ctrl(q[0], q[1], q[2]) x q[3]; aqft(2) q[1..5]; measure q[0] -> c[0];
         if (c[0] == 1) { ry(0.3) q[1]; swap q[1], q[4]; } ctrl(q[4]) swap q[1], q[2]; inv { sx q[3]; u(0.2, 1.4, -0.6) q[2]; }
         ctrl(q[1]) { u(1.0, 0.3, 0.8) q[2]; gphase(0.7) q[2]; } measure_reset q[3] -> c[3]; if (c == 9) x q[0];",
        "qreg w[4]; qreg k[1]; creg f[3]; x w[0]; for i in 0..3 { h k[0]; ctrl(k[0]) mod_mul(pow_mod(7, 2**(2-i), 15), 15) w;
         for j in 0..i { if (f[j] == 1) phase(-pi / 2**(i-j)) k[0]; } h k[0]; measure_reset k[0] -> f[i]; }",
    ];
    for src in programs {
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
            assert_eq!(pair[0].clbits, pair[1].clbits, "same measurements (seed {seed})\n{text}");
            let n = pair[0].program.n_qubits;
            for q in 0..n {
                let (a, b) = (pair[0].backend.prob_one(q), pair[1].backend.prob_one(q));
                assert!((a - b).abs() < 1e-5, "qubit {q}: {a} vs {b}\n{text}");
            }
            let overlap = (0..1u64 << n).fold(C64::ZERO, |acc, i| acc + pair[0].backend.amplitude(i).conj() * pair[1].backend.amplitude(i));
            assert!((overlap.abs() - 1.0).abs() < 1e-4, "fidelity {}\n{text}", overlap.abs());
        }
    }
}

// ---------------------------------------------------------------------------
// Backward debugger
// ---------------------------------------------------------------------------

/// Program with everything that complicates going back: mid-circuit measurements,
/// classical control, reset and breakpoints.
const JOURNEY: &str = "qreg q[4]; creg c[3];
h q[0]; cnot q[0], q[1]; ry(0.7) q[2];
breakpoint \"one\";
measure q[0] -> c[0];
if (c[0] == 1) x q[3];
h q[2]; cnot q[2], q[3]; t q[3];
breakpoint \"two\";
measure_reset q[2] -> c[1];
ry(1.1) q[2]; cnot q[2], q[1];
measure q[1] -> c[2];
h q[3];";

fn amplitudes(m: &mut Machine) -> Vec<C64> {
    (0..1u64 << m.program.n_qubits).map(|b| m.backend.amplitude(b)).collect()
}

#[test]
fn going_back_returns_exactly_the_state_of_that_moment() {
    for kind in [BackendKind::ExactSoa, BackendKind::Mps, BackendKind::BlockFp16] {
        for seed in 1..6 {
            // Reference run: the state is recorded at every point.
            let mut m = machine(JOURNEY, kind, seed);
            let total = m.program.ops.len();
            let mut history = vec![(amplitudes(&mut m), m.clbits)];
            while !m.finished() {
                m.exec_next().unwrap();
                history.push((amplitudes(&mut m), m.clbits));
            }
            // From the end, jump back to every point and compare.
            for target in (0..total).rev() {
                m.rewind_to(target as u64).unwrap();
                assert_eq!((m.pc, m.clbits), (target, history[target].1), "{kind:?} seed {seed}");
                let now = amplitudes(&mut m);
                let diff = now.iter().zip(&history[target].0).map(|(a, b)| (*a - *b).norm_sqr()).sum::<f64>();
                // FP16 compression is lossy: repeating in different batches rounds differently.
                let tolerance = if kind == BackendKind::BlockFp16 { 1e-5 } else { 1e-9 };
                assert!(diff < tolerance, "{kind:?} seed {seed} pc {target}: difference {diff}");
            }
            // And from the beginning, running again gives the same ending: same timeline.
            m.run_to_end().unwrap();
            assert_eq!(m.clbits, history[total].1, "{kind:?} seed {seed}");
        }
    }
}

#[test]
fn going_back_remembers_manual_collapses_and_navigates_by_statement() {
    let mut m = machine("qreg q[2]; creg c[2];\nh q[0]; h q[1];\nbreakpoint \"a\";\ncz q[0], q[1];\nbreakpoint \"b\";\nmeasure q -> c;", BackendKind::ExactSoa, 9);
    while m.pc < 3 {
        m.exec_next().unwrap(); // until after breakpoint "a"
    }
    let outcome = m.measure(0, false).unwrap(); // user click on q[0]
    m.run_to_end().unwrap();
    assert_eq!(m.clbits & 1, outcome as u64);
    let end = m.clbits;
    // Previous breakpoint from the end: "b". One further back: "a".
    assert_eq!(m.prev_breakpoint(), 5);
    m.rewind_to(5).unwrap();
    assert_eq!(m.prev_breakpoint(), 3);
    // The manual collapse happened at pc = 3: on returning to pc = 5 it still holds.
    assert!((m.backend.prob_one(0) - outcome as f64).abs() < 1e-6);
    // Step back: undoes the `cz` statement (pc 3) and stops before it.
    assert_eq!(m.prev_statement(), 4);
    m.rewind_to(4).unwrap();
    assert_eq!(m.prev_statement(), 3);
    m.run_to_end().unwrap();
    assert_eq!(m.clbits, end);
}

// ---------------------------------------------------------------------------
// Run-time control flow
// ---------------------------------------------------------------------------

#[test]
fn while_repeats_until_a_one_is_measured() {
    // "Repeat until it comes out": the number of iterations depends on the measurements.
    let src = "qreg q[1]; creg c[1]; int rounds = 0;
while (c[0] == 0) {
  h q[0];
  measure_reset q[0] -> c[0];
  rounds = rounds + 1;
}";
    let mut distinct = std::collections::BTreeSet::new();
    for seed in 1..40 {
        let mut m = machine(src, BackendKind::ExactSoa, seed);
        m.run_to_end().unwrap();
        assert_eq!(m.clbits, 1, "seed {seed}");
        assert!(m.vars[0] >= 1);
        // Each iteration is 5 operations (while, h, measure, assignment, end) and the exit, 1 more.
        assert_eq!(m.ticks, 1 + 5 * m.vars[0] as u64 + 1, "seed {seed}");
        distinct.insert(m.vars[0]);
    }
    assert!(distinct.len() >= 3, "the number of iterations should vary: {distinct:?}");
}

/// Programs whose final basis state is known: on every backend, and again after
/// a trip through OpenQASM.
#[test]
fn programs_with_a_known_answer() {
    let q3 = |body: &str| format!("OPENQASM 3.0; include \"stdgates.inc\"; {body}");
    let cases: Vec<(String, usize)> = vec![
        // The branch of an `if` is chosen once, even if its body measures into the condition.
        ("qreg q[2]; creg c[1]; if (c[0] == 0) { x q[0]; measure q[0] -> c[0]; x q[1]; }".into(), 3),
        ("qreg q[2]; creg c[2]; c = 3; if (c == 3) measure q -> c; if (c == 0) { x q[0]; }".into(), 1),
        ("qreg q[2]; creg c[1]; c = 1; if (c[0] == 1) { measure q[0] -> c[0]; } if (c[0] == 1) { x q[1]; }".into(), 0),
        (q3("qubit[2] q; bit c; x q[0]; c = measure q[0]; if (c) { c = measure q[1]; x q[1]; }"), 3),
        // Conditions that are not `creg == constant`.
        ("qreg q[1]; creg c[2]; if (c[0] == c[1]) x q[0];".into(), 1),
        ("qreg q[1]; creg c[2]; int k = 0; if (c == k) x q[0];".into(), 1),
        ("qreg q[1]; int a[2]; if (a[1] == 0) x q[0];".into(), 1),
        ("qreg q[2]; int a[2]; a[1] = 2; switch (a[1]) { case 0 { x q[0]; } case 2 { x q[1]; } }".into(), 2),
        // An empty selection does nothing, also through a subroutine.
        ("qreg q[3]; def f a { h a; x a; } f q[1..1]; x q[2];".into(), 4),
        // Constants: no overflow in shifts, no evaluation of what is not needed.
        ("qreg q[1]; if ((1 << 64) == 2 ** 64 && (5 << 62) == 5 * 2 ** 62) x q[0];".into(), 1),
        ("qreg q[1]; let xs = [1, 0, 1]; let i = 3; if (i < 3 && xs[i] == 1) h q[0]; if (i == 3 || xs[i] == 1) x q[0];".into(), 1),
        ("qreg q[1]; if ((1 | 3 ^ 1) == 3) x q[0];".into(), 1),
        // The arguments of a `def` hide the registers of the same name.
        (q3("qubit[2] r; qubit[3] q; def f(qubit[3] r) { x r; } f(q);"), 28),
        (q3("qubit[2] q; def f(qubit q) { x q; } f(q[1]);"), 2),
        (q3("qubit[2] q; def f(qubit a) { x a; } x q[-1]; f(q[-2]);"), 3),
        // `reset` of a slice; ranges below zero, and empty.
        (q3("qubit[3] q; x q; reset q[0:1];"), 4),
        (q3("qubit[3] q; def f(qubit[2] r) { reset r; } x q; f(q[1:2]);"), 1),
        (q3("qubit[3] q; for int i in [-1:1] { x q[i + 1]; } for int i in [0:-2] { x q[0]; }"), 7),
        // Precedence of the bitwise operators in OpenQASM 3.
        (q3("qubit[2] q; if ((1 | 3 ^ 1) == 3) x q[0]; if (1 | 0 == 1) x q[1];"), 3),
    ];
    for (src, want) in &cases {
        let exported = qr2_lang::export_qasm(src, Default::default()).unwrap_or_else(|e| panic!("{src}: {e}"));
        for text in [src, &exported] {
            for kind in [BackendKind::ExactSoa, BackendKind::Mps, BackendKind::Clifford, BackendKind::Camps, BackendKind::BlockFp16, BackendKind::HybridOracle] {
                let mut m = run(text, kind);
                let n = m.program.n_qubits;
                let got = (0..n).fold(0, |all, q| all | (m.measure(q, false).unwrap() as usize) << q);
                assert_eq!(got, *want, "{kind:?}: {text}");
            }
        }
    }
}

/// Expressions of OpenQASM that must give the same rotation as a plain number.
#[test]
fn qasm_gates_do_not_capture_the_variables_of_the_caller() {
    let angle = |src: &str| {
        let mut m = run(src, BackendKind::ExactSoa);
        let a = amplitudes(&mut m);
        2.0 * (-a[1].im as f64).atan2(a[0].re as f64)
    };
    let close = |src: &str, want: f64| {
        let off = (angle(src) - want).rem_euclid(4.0 * std::f64::consts::PI);
        assert!(off < 1e-5 || off > 4.0 * std::f64::consts::PI - 1e-5, "{src}: {} instead of {want}", angle(src));
    };
    // In OpenQASM 2, `^` is a power.
    close("OPENQASM 2.0; include \"qelib1.inc\"; qreg q[1]; rx(2^3) q[0];", 8.0);
    close("OPENQASM 2.0; include \"qelib1.inc\"; qreg q[1]; rx(pi/2^2) q[0];", std::f64::consts::FRAC_PI_4);
    let q3 = "OPENQASM 3.0; include \"stdgates.inc\"; qubit[1] q; ";
    close(&format!("{q3} gate g(t) a {{ for int i in [0:1] {{ rx(t) a; }} }} for int i in [3:3] {{ g(i) q[0]; }}"), 6.0);
    close(&format!("{q3} gate g(t) a {{ for int i in {{1, 2}} {{ rx(t * i) a; }} }} for int i in {{2}} {{ g(i) q[0]; }}"), 6.0);
    close(&format!("{q3} const float th = 1.0; gate g a {{ rx(th) a; }} for int th in [3:3] {{ g q[0]; rx(th) q[0]; }}"), 4.0);
    close(&format!("{q3} const float th = 1.0; gate g a {{ rx(th) a; }} def f(float th, qubit b) {{ g b; rx(th) b; }} f(2.0, q[0]);"), 3.0);
}

/// Short programs that need more gates than fit in memory end in a message.
#[test]
fn programs_that_explode_are_stopped() {
    let nested = format!("qreg q[1]; {}x q[0];{}", "compute { ".repeat(40), " } action { x q[0]; } uncompute;".repeat(40));
    for (src, options) in [
        (nested.as_str(), CompileOptions::exact()),
        ("qreg q[30]; for i in 0..20000 { qft q; }", CompileOptions::exact()),
        ("qreg q[28]; ctrl(q[0..27]) x q[27];", CompileOptions::mps()),
    ] {
        assert!(compile(src, &options).unwrap_err().msg.contains("exceeds"), "{src}");
    }
    let e = compile("qreg q[2]; creg c[1]; compute { if (c[0] == 1) x q[0]; } action { c = 0; } uncompute;", &CompileOptions::exact()).unwrap_err();
    assert!(e.msg.contains("uncompute"), "{e}");
    // A register called like the one the compiler adds.
    let text = qr2_lang::export_qasm("qreg anc[1]; qreg return[2]; creg duration[1]; x return[0]; mod_mul(2, 3) return; measure return[1] -> duration[0];", Default::default()).unwrap();
    compile(&text, &CompileOptions::exact()).unwrap_or_else(|e| panic!("{e}\n{text}"));
}

#[test]
fn if_else_switch_def_and_arrays_at_run_time() {
    let src = "qreg q[3]; creg c[3]; creg r[2];
let angles = [0, pi, pi];
int a[3]; int i = 0; int sum = 0;
def prepare(theta) t { ry(theta) t; }
for k in 0..3 { prepare(angles[k]) q[k]; }
measure q -> c;
while (i < 3) {
  a[i] = (c >> i) & 1;
  sum = sum + a[i];
  i = i + 1;
}
if (sum == 2 && a[0] == 0) { r[0] = 1; } else { r[0] = 0; }
switch (c) {
  case 0, 1 { r[1] = 0; }
  case 6 { r[1] = 1; }
  default { r[1] = 0; }
}";
    for kind in [BackendKind::ExactSoa, BackendKind::Mps, BackendKind::Clifford] {
        let mut m = machine(src, kind, 3);
        m.run_to_end().unwrap();
        // q = |0 1 1> → c = 6; a = [0, 1, 1]; sum = 2.
        assert_eq!(m.creg("c"), Some(6), "{kind:?}");
        assert_eq!((m.vars[0..3].to_vec(), m.vars[3], m.vars[4]), (vec![0, 1, 1], 3, 2), "{kind:?}");
        assert_eq!(m.creg("r"), Some(3), "{kind:?}");
    }
}

#[test]
fn fusion_does_not_cross_jumps_and_run_time_errors_are_reported() {
    // With and without fusion the result is the same even though the body repeats.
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
    assert!(fused.program.ops.len() < plain.program.ops.len(), "fusion should act inside the body");
    // Index out of range and division by zero: an error with the line, not a panic.
    let mut m = machine("qreg q[1]; int a[2]; int i = 5;\na[i] = 1;", BackendKind::ExactSoa, 1);
    assert!(m.run_to_end().unwrap_err().to_string().contains("line 2"));
    let mut m = machine("qreg q[1]; int z = 0; int w = 0;\nw = 7 / z;", BackendKind::ExactSoa, 1);
    assert!(m.run_to_end().unwrap_err().to_string().contains("division by zero"));
    // Running again finds the same error: the failed statement is not skipped.
    let at = (m.pc, m.ticks);
    assert!(m.run_to_end().unwrap_err().to_string().contains("division by zero"));
    assert_eq!((m.pc, m.ticks), at);
    // The one division whose result does not fit in 64 bits.
    let mut m = machine("qreg q[1]; int a = 1; int b = 0; int c = 0;\na = a << 63; b = a / (0 - 1); c = a % (0 - 1);", BackendKind::ExactSoa, 1);
    m.run_to_end().unwrap();
    assert_eq!(m.vars, [i64::MIN, i64::MIN, 0]);
}

#[test]
fn going_back_inside_a_loop() {
    let src = "qreg q[1]; creg c[1]; int n = 0;
while (n < 4) {
  h q[0];
  measure q[0] -> c[0];
  breakpoint \"iteration\";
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
    // It is only possible to go backwards: the moments are visited from last to first.
    for target in (0..total).rev().step_by(3) {
        m.rewind_to(target).unwrap();
        assert_eq!((m.pc, m.clbits, m.vars.clone()), history[target as usize], "moment {target}");
    }
    m.run_to_end().unwrap();
    assert_eq!((m.ticks, m.clbits), (total, history[total as usize].1));
    // The previous breakpoint, from the end, is the one in the fourth iteration (n is still 3).
    let stop = m.prev_breakpoint();
    m.rewind_to(stop).unwrap();
    assert_eq!((m.vars[0], m.clbits), (3, history[total as usize].1));
    // And the one before that, in the third.
    let stop = m.prev_breakpoint();
    m.rewind_to(stop).unwrap();
    assert_eq!(m.vars[0], 2);
}

// ---------------------------------------------------------------------------
// Noise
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
fn noise_has_the_expected_statistics() {
    // A random X/Y/Z with probability p: X and Y flip the bit → 2p/3.
    let src = "qreg q[1]; creg c[1]; id q[0]; measure q[0] -> c[0];";
    for kind in [BackendKind::ExactSoa, BackendKind::Clifford] {
        let flips = (0..3000).filter(|&s| {
            let mut m = noisy(src, kind, s, NoiseModel { p1: 0.3, p2: 0.0, readout: 0.0, damping: 0.0 });
            m.run_to_end().unwrap();
            m.clbits == 1
        }).count() as f64 / 3000.0;
        assert!((flips - 0.2).abs() < 0.03, "{kind:?}: {flips}");
    }
    // The readout error does not touch the state: only the recorded bit.
    let wrong = (0..3000).filter(|&s| {
        let mut m = noisy(src, BackendKind::ExactSoa, s, NoiseModel { p1: 0.0, p2: 0.0, readout: 0.1, damping: 0.0 });
        m.run_to_end().unwrap();
        assert!(m.backend.prob_one(0) < 1e-12);
        m.clbits == 1
    }).count() as f64 / 3000.0;
    assert!((wrong - 0.1).abs() < 0.025, "{wrong}");
    // 2-qubit gates use their own rate, per qubit.
    let pair = "qreg q[2]; creg c[2]; cnot q[0], q[1]; measure q -> c;";
    let hit = (0..3000).filter(|&s| {
        let mut m = noisy(pair, BackendKind::ExactSoa, s, NoiseModel { p1: 0.0, p2: 0.3, readout: 0.0, damping: 0.0 });
        m.run_to_end().unwrap();
        m.clbits != 0
    }).count() as f64 / 3000.0;
    assert!((hit - (1.0 - 0.8 * 0.8)).abs() < 0.03, "{hit}");
    // Without noise (or with everything at zero) the machine is the usual one.
    let mut m = noisy(src, BackendKind::ExactSoa, 1, NoiseModel { p1: 0.0, p2: 0.0, readout: 0.0, damping: 0.0 });
    assert!(m.noise().is_none());
    m.run_to_end().unwrap();
    assert_eq!((m.clbits, m.noise_events), (0, 0));
}

#[test]
fn going_back_with_noise_repeats_the_same_errors() {
    let src = "qreg q[3]; creg c[3]; for i in 0..6 { h q; cnot q[0], q[1]; cnot q[1], q[2]; measure q[i % 3] -> c[i % 3]; }";
    let noise = NoiseModel { p1: 0.2, p2: 0.2, readout: 0.2, damping: 0.0 };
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
            assert_eq!((m.clbits, m.noise_events), (*bits, *events), "seed {seed}, moment {target}");
            for (b, a) in amps.iter().enumerate() {
                assert!((m.backend.amplitude(b as u64) - *a).norm_sqr() < 1e-18);
            }
        }
        // And forwards again, the same trajectory.
        m.run_to_end().unwrap();
        assert_eq!((m.clbits, m.noise_events), (end_bits, end_events), "seed {seed}");
    }
}

#[test]
fn repetition_code_protects_below_the_threshold() {
    let src = include_str!("../../oxid-qr2d/examples_qr2/14_noise_and_correction.qr2");
    let rate = |p1: f64| {
        let (mut plain, mut coded) = (0, 0);
        for seed in 0..1500 {
            let mut m = noisy(src, BackendKind::Clifford, seed, NoiseModel { p1, p2: 0.0, readout: 0.0, damping: 0.0 });
            m.run_to_end().unwrap();
            plain += (m.creg("plain") != Some(1)) as u32;
            coded += (m.creg("logical") != Some(1)) as u32;
        }
        (plain as f64 / 1500.0, coded as f64 / 1500.0)
    };
    let (plain, coded) = rate(0.04);
    assert!(plain > 0.06 && coded < plain / 2.0, "at 4 %: lone {plain}, encoded {coded}");
    // Without noise neither fails.
    assert_eq!(rate(0.0), (0.0, 0.0));
}

// ---------------------------------------------------------------------------
// Many cheap shots
// ---------------------------------------------------------------------------

fn shots_of(src: &str, kind: BackendKind, noise: Option<NoiseModel>, shots: u64, threads: usize) -> ShotsReport {
    let options = if kind == BackendKind::Clifford { CompileOptions::clifford() } else if kind == BackendKind::Mps && noise.is_none() { CompileOptions::mps() } else if noise.is_some() { CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() } } else { CompileOptions::exact() };
    let p = Arc::new(compile(src, &options).unwrap());
    run_shots(&p, kind, &EngineConfig::default(), noise, 7, shots, threads, 1 << 30).unwrap()
}

/// The same seed must give the same counts on a laptop and on a workstation.
#[test]
fn counts_do_not_depend_on_the_number_of_threads() {
    let src = "qreg q[3]; creg c[3]; h q[0]; cnot q[0], q[1]; measure q[1] -> c[1]; ry(0.7) q[2]; cnot q[1], q[2]; measure q -> c;";
    let noise = NoiseModel { p1: 0.02, p2: 0.05, readout: 0.01, damping: 0.03 };
    for (kind, noise) in [(BackendKind::ExactSoa, Some(noise)), (BackendKind::ExactSoa, None), (BackendKind::Mps, Some(noise))] {
        let reference = shots_of(src, kind, noise, 1000, 1);
        assert_eq!(reference.strategy, "trajectories");
        for threads in [2, 3, 7] {
            let other = shots_of(src, kind, noise, 1000, threads);
            assert_eq!((&other.counts, other.noise_events), (&reference.counts, reference.noise_events), "{kind:?} with {threads} threads");
        }
    }
    // Fewer runs than threads, or none.
    for shots in [0, 1, 2, 255, 257] {
        assert_eq!(shots_of(src, BackendKind::ExactSoa, None, shots, 0).counts.values().sum::<u64>(), shots);
    }
}

/// Matrix product states number the qubits in another order when the gates act on
/// distant ones: with every kind of noise, on each operation and each qubit its own, the
/// counts are those of the whole state.
#[test]
fn the_order_of_the_qubits_does_not_change_the_counts() {
    use qr2_engine::{Decay, SiteNoise};
    let src = "qreg q[8]; creg c[8]; for i in 0..8 { ry(0.3 + 0.25*i) q[i]; } for r in 0..2 { for i in 0..7 { cnot q[(3*i)%8], q[(3*i+3)%8]; ry(0.4) q[(3*i)%8]; } }
        measure q[5] -> c[0]; if (c[0] == 1) { h q[2]; } measure_reset q[5] -> c[1]; cnot q[2], q[7]; for i in 2..8 { measure q[i-2] -> c[i]; }";
    let p = Arc::new(compile(src, &CompileOptions { fusion: Fusion::Off, arity2: true, ..CompileOptions::exact() }).unwrap());
    let sites: Vec<SiteNoise> = p.ops.iter().enumerate().map(|(i, op)| {
        let quantum = !op.is_classical();
        SiteNoise {
            decay: if quantum { op.wires().map(|q| (q, Decay::during(1e-6 * (1.0 + q as f64), 60e-6, if q % 2 == 0 { 40e-6 } else { 100e-6 }))).collect() } else { vec![] },
            depolarize: if op.is_unitary() { 0.004 * (i % 4) as f64 } else { 0.0 },
            flip: if matches!(op.kind, qr2_lang::OpKind::Measure { .. }) { [0.01, 0.05] } else { [0.0; 2] },
        }
    }).collect();
    let go = std::sync::atomic::AtomicBool::new(false);
    let model = NoiseModel { p1: 0.01, p2: 0.03, readout: 0.02, damping: 0.02 };
    let shots = 60_000;
    let run = |kind, seed, own: bool| {
        let cfg = EngineConfig::default();
        if own { qr2_engine::run_shots_sites(&p, kind, &cfg, &sites, seed, shots, 1 << 30, &go).unwrap() } else { run_shots(&p, kind, &cfg, Some(model), seed, shots, 0, 1 << 30).unwrap() }
    };
    for own in [true, false] {
        let (exact, chain) = (run(BackendKind::ExactSoa, 1, own), run(BackendKind::Mps, 2, own));
        let (mut chi2, mut cells) = (0.0, 0.0);
        for bits in 0..256 {
            let (a, b) = (*exact.counts.get(&bits).unwrap_or(&0) as f64, *chain.counts.get(&bits).unwrap_or(&0) as f64);
            if a + b >= 20.0 {
                chi2 += (a - b).powi(2) / (a + b);
                cells += 1.0;
            }
        }
        assert!(cells > 60.0 && chi2 < cells + 5.0 * f64::sqrt(2.0 * cells), "own noise {own}: chi-squared {chi2:.1} over {cells} outcomes");
    }
}

/// Threads wait for the groups of runs that others leave: one that fails, or a stop,
/// must end them all. And with decisions the runs split into thousands of groups, that
/// change hands: the counts are still the same with any number of threads.
#[test]
fn threads_that_share_runs_end_together() {
    let steps = "for d in 0..9 { for i in 0..9 { ry(0.4 + 0.2*i + 0.1*d) q[i]; } for i in 0..8 { cz q[i], q[i+1]; } measure q[d] -> c[d]; if (c[d] == 1) { x q[d]; } }";
    let program = |rest: &str| Arc::new(compile(&format!("qreg q[9]; creg c[9]; int n = 0; int a[4]; {steps} {rest}"), &CompileOptions::exact()).unwrap());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = |p: &Arc<_>, seed, threads| qr2_engine::run_shots_unless(p, BackendKind::ExactSoa, &EngineConfig::default(), None, seed, 3000, threads, 1 << 30, &stop);
    let fine = program("measure q -> c;");
    // Only the few runs that measured seven ones or more fail.
    let fails = program("for i in 0..9 { if (c[i] == 1) { n = n + 1; } } if (n > 6) { a[n] = 1; }");
    for seed in 0..12 {
        let one = run(&fine, seed, 1).unwrap();
        assert_eq!(one.counts.values().sum::<u64>(), 3000);
        for threads in [2, 8] {
            assert_eq!(run(&fine, seed, threads).unwrap().counts, one.counts, "seed {seed}, {threads} threads");
            assert!(run(&fails, seed, threads).unwrap_err().0.contains("line"), "seed {seed}, {threads} threads");
        }
    }
    let endless = program("while (n < 1) { h q[0]; }");
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert_eq!(run(&endless, 1, 8).unwrap_err().0, "stopped");
    });
}

/// Density matrix of `n` qubits: the exact answer that trajectories sample.
/// `rho[row + (column << n)]`, so `U ρ U†` is `U` on the rows and `U*` on the columns.
struct Density {
    n: usize,
    rho: Vec<C64>,
}

impl Density {
    fn sandwich(&self, m: &Mat2, target: usize, controls: usize) -> Vec<C64> {
        let mut v = self.rho.clone();
        for (shift, conjugate) in [(0, false), (self.n, true)] {
            let (bit, need) = (1usize << (target + shift), controls << shift);
            let k = m.map(|r| r.map(|z| if conjugate { z.conj() } else { z }));
            for i in (0..v.len()).filter(|i| i & bit == 0 && i & need == need) {
                let (a, b) = (v[i], v[i | bit]);
                v[i] = k[0][0] * a + k[0][1] * b;
                v[i | bit] = k[1][0] * a + k[1][1] * b;
            }
        }
        v
    }
    /// `ρ → Σ w K ρ K†` on one qubit.
    fn channel(&mut self, q: usize, kraus: &[(f64, Mat2)]) {
        let mut sum = vec![C64::ZERO; self.rho.len()];
        for (w, k) in kraus {
            for (s, v) in sum.iter_mut().zip(self.sandwich(k, q, 0)) {
                *s = *s + v.scale(*w);
            }
        }
        self.rho = sum;
    }
    fn noisy_run(program: &qr2_lang::Program, noise: NoiseModel) -> Vec<f64> {
        let n = program.n_qubits;
        let mut d = Density { n, rho: vec![C64::ZERO; 1 << (2 * n)] };
        d.rho[0] = C64::ONE;
        let real = |a: f64, b: f64, c: f64, e: f64| [[C64::new(a, 0.0), C64::new(b, 0.0)], [C64::new(c, 0.0), C64::new(e, 0.0)]];
        for op in &program.ops {
            let OpKind::Gate { m, target, controls, .. } = &op.kind else { continue };
            d.rho = d.sandwich(m, *target as usize, controls.iter().map(|c| 1usize << c).sum());
            let p = if controls.is_empty() { noise.p1 } else { noise.p2 };
            for q in op.qubits() {
                d.channel(q as usize, &[(1.0 - p, mat2_identity()), (p / 3.0, gate_x()), (p / 3.0, gate_y()), (p / 3.0, gate_z())]);
            }
            let g = noise.damping;
            for q in op.qubits() {
                d.channel(q as usize, &[(1.0, real(1.0, 0.0, 0.0, (1.0 - g).sqrt())), (1.0, real(0.0, g.sqrt(), 0.0, 0.0))]);
            }
        }
        // Readout: each bit is recorded wrong with the same probability.
        let ideal: Vec<f64> = (0..1usize << n).map(|i| d.rho[i | (i << n)].re).collect();
        (0..1usize << n).map(|seen| ideal.iter().enumerate().map(|(i, p)| {
            let wrong = (seen ^ i).count_ones() as i32;
            p * noise.readout.powi(wrong) * (1.0 - noise.readout).powi(n as i32 - wrong)
        }).sum()).collect()
    }
}

#[test]
fn trajectories_reproduce_the_density_matrix() {
    let mut rng = Rng64::new(2024);
    let shots = 20_000;
    for case in 0..12 {
        let clifford = case % 3 == 2;
        let mut src = String::from("qreg q[3]; creg c[3]; ");
        for _ in 0..14 {
            let a = rng.next_u64() % 3;
            let b = (a + 1 + rng.next_u64() % 2) % 3;
            let angle = rng.next_f64() * 6.0 - 3.0;
            src += &match rng.next_u64() % if clifford { 4 } else { 7 } {
                0 => format!("h q[{a}]; "),
                1 => format!("s q[{a}]; "),
                2 => format!("cnot q[{a}], q[{b}]; "),
                3 => format!("cz q[{a}], q[{b}]; "),
                4 => format!("ry({angle}) q[{a}]; "),
                5 => format!("ctrl(q[{a}]) rx({angle}) q[{b}]; "),
                _ => format!("t q[{a}]; "),
            };
        }
        src += "measure q -> c;";
        let noise = NoiseModel { p1: 0.03, p2: 0.06, readout: 0.02, damping: if clifford { 0.0 } else { 0.08 } };
        let program = compile(&src, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let exact = Density::noisy_run(&program, noise);
        assert!((exact.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        let kinds = if clifford { [BackendKind::ExactSoa, BackendKind::Clifford] } else { [BackendKind::ExactSoa, BackendKind::Mps] };
        for kind in kinds {
            let report = shots_of(&src, kind, Some(noise), shots, 0);
            // Pearson's statistic with 7 degrees of freedom: over 40 once in a million.
            let chi2: f64 = exact.iter().enumerate().map(|(i, p)| {
                let (want, got) = (p * shots as f64, *report.counts.get(&(i as u64)).unwrap_or(&0) as f64);
                (got - want).powi(2) / want
            }).sum();
            assert!(chi2 < 40.0, "{kind:?}: χ² = {chi2:.1} in {src}\n{exact:.4?}\n{:?}", report.counts);
        }
    }
}

#[test]
fn sampling_the_final_state_gives_the_same_statistics_as_repeating() {
    // ry(1.0) → P(1) = sin²(0.5) ≈ 0.2298, entangled with a second qubit, and a third at 50/50.
    let src = "qreg q[3]; creg c[3]; ry(1.0) q[0]; cnot q[0], q[1]; h q[2]; breakpoint \"x\"; measure q[0] -> c[2]; measure q[1] -> c[0]; measure q[2] -> c[1];";
    let n = 40_000;
    let fast = shots_of(src, BackendKind::ExactSoa, None, n, 0);
    assert_eq!(fast.strategy, "sampled");
    // CAMPS cannot sample: same program by trajectories.
    let slow = shots_of(src, BackendKind::Camps, None, n, 0);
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
    // A mid-circuit measurement, an `if` or a `while` force simulating every shot.
    for src in ["qreg q[2]; creg c[2]; h q[0]; measure q[0] -> c[0]; h q[1]; measure q[1] -> c[1];", "qreg q[1]; creg c[1]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) x q[0];", "qreg q[1]; creg c[1]; h q[0]; measure_reset q[0] -> c[0];"] {
        assert_eq!(shots_of(src, BackendKind::ExactSoa, None, 50, 0).strategy, "trajectories", "{src}");
    }
}

/// Every backend that samples, against the probabilities of its own final state.
#[test]
fn sampling_follows_the_probabilities_on_every_backend() {
    // 10 qubits: four blocks of the compressed state vector.
    let mut src = String::from("qreg q[10]; creg c[10]; for i in 0..10 { ry(0.3 + 0.25 * i) q[i]; }\n");
    (0..9).for_each(|i| src += &format!("cnot q[{i}], q[{}]; ry(0.7) q[{}]; ", i + 1, i));
    let measured = format!("{src}\nmeasure q -> c;");
    let shots = 200_000u64;
    let mut state = machine(&src, BackendKind::ExactSoa, 1);
    state.run_to_end().unwrap();
    let exact: Vec<f64> = (0..1024).map(|i| state.backend.amplitude(i).norm_sqr()).collect();
    let mut kinds = vec![BackendKind::ExactSoa, BackendKind::HybridOracle, BackendKind::BlockFp16, BackendKind::Mps];
    if qr2_engine::metal_available() {
        kinds.push(BackendKind::Metal);
    }
    for kind in kinds {
        let report = shots_of(&measured, kind, None, shots, 0);
        assert_eq!((report.strategy, report.counts.values().sum::<u64>()), ("sampled", shots), "{kind:?}");
        // Pearson's statistic over the outcomes expected at least 10 times.
        let (mut chi2, mut cells) = (0.0, 0.0);
        for (i, p) in exact.iter().enumerate().filter(|(_, p)| *p * shots as f64 >= 10.0) {
            let (want, got) = (p * shots as f64, *report.counts.get(&(i as u64)).unwrap_or(&0) as f64);
            chi2 += (got - want).powi(2) / want;
            cells += 1.0;
        }
        assert!(cells > 100.0 && chi2 < cells + 6.0 * f64::sqrt(2.0 * cells), "{kind:?}: χ² = {chi2:.1} with {cells} cells");
    }
    // 60 qubits in a tensor network: correlations from end to end, and an even split.
    let ghz = shots_of("qreg q[60]; creg c[60]; h q[0]; for i in 0..59 { cnot q[i], q[i + 1]; } measure q -> c;", BackendKind::Mps, None, 10_000, 0);
    assert_eq!(ghz.counts.keys().copied().collect::<Vec<_>>(), [0, (1 << 60) - 1]);
    assert!((ghz.counts[&0] as f64 - 5000.0).abs() < 300.0);
    let even = shots_of("qreg q[60]; creg c[60]; h q; measure q -> c;", BackendKind::Mps, None, 4000, 0);
    assert_eq!(even.counts.len(), 4000, "2^60 outcomes: no repetitions");
    for q in 0..60 {
        let ones = even.counts.keys().filter(|k| *k >> q & 1 == 1).count() as f64;
        assert!((ones - 2000.0).abs() < 200.0, "qubit {q}: {ones} ones in 4000");
    }
}

#[test]
fn parallel_trajectories_do_not_change_the_statistics() {
    let src = include_str!("../../oxid-qr2d/examples_qr2/14_noise_and_correction.qr2");
    let noise = Some(NoiseModel { p1: 0.04, p2: 0.0, readout: 0.0, damping: 0.0 });
    let p = Arc::new(compile(src, &CompileOptions::clifford()).unwrap());
    let rate = |r: &ShotsReport| {
        let total: u64 = r.counts.values().sum();
        let bad = |name: &str| r.counts.iter().filter(|(bits, _)| p.creg_value(name, **bits) != Some(1)).map(|(_, n)| n).sum::<u64>() as f64 / total as f64;
        (bad("plain"), bad("logical"))
    };
    let one = shots_of(src, BackendKind::Clifford, noise, 6000, 1);
    let many = shots_of(src, BackendKind::Clifford, noise, 6000, 0);
    assert_eq!((one.threads, one.strategy), (1, "trajectories"));
    assert_eq!(many.counts.values().sum::<u64>(), 6000);
    let ((p1, c1), (p2, c2)) = (rate(&one), rate(&many));
    assert!((p1 - p2).abs() < 0.02 && (c1 - c2).abs() < 0.015, "1 thread {p1}/{c1}, several {p2}/{c2}");
    assert!(c2 < p2 / 2.0 && many.noise_events > 0);
    // Same seed and same threads → exactly the same result.
    assert_eq!(shots_of(src, BackendKind::Clifford, noise, 500, 2).counts, shots_of(src, BackendKind::Clifford, noise, 500, 2).counts);
}

/// Runs simulated together until something random tells them apart, against the
/// same program one run at a time, on every backend: measurements in the middle,
/// decisions, a loop that ends by chance, resets, and all the kinds of noise.
#[test]
fn runs_that_share_their_past_give_the_same_statistics() {
    let src = "qreg q[4]; creg c[4]; creg ok[1]; int n = 0;
        ry(1.1) q[0]; cnot q[0], q[1]; measure q[1] -> c[0]; if (c[0] == 1) { h q[2]; }
        h q[3]; measure_reset q[3] -> ok[0];
        while (ok[0] == 0 && n < 3) { ry(0.8) q[3]; cnot q[3], q[2]; measure_reset q[3] -> ok[0]; n = n + 1; }
        ry(0.5) q[1]; cnot q[1], q[2]; measure q[1] -> c[1]; h q[2]; measure q[2] -> c[2]; measure q[0] -> c[3];";
    let shots = 20_000;
    let all = NoiseModel { p1: 0.03, p2: 0.05, readout: 0.04, damping: 0.05 };
    let kinds = [BackendKind::ExactSoa, BackendKind::HybridOracle, BackendKind::BlockFp16, BackendKind::Mps];
    for noise in [None, Some(all)] {
        let options = CompileOptions { fusion: Fusion::Off, arity2: true, ..CompileOptions::exact() };
        let program = Arc::new(compile(src, &options).unwrap());
        let mut alone = std::collections::BTreeMap::new();
        for seed in 0..shots {
            let mut m = Machine::new(program.clone(), create_backend(BackendKind::ExactSoa, 4, &EngineConfig::default()).unwrap(), Some(seed));
            m.set_noise(noise);
            m.run_to_end().unwrap();
            *alone.entry(m.clbits).or_insert(0u64) += 1;
        }
        for kind in kinds {
            let report = run_shots(&program, kind, &EngineConfig::default(), noise, 5, shots, 0, 1 << 30).unwrap();
            assert_eq!(report.counts.values().sum::<u64>(), shots);
            // Two samples of the same distribution: chi-squared over the outcomes that are not rare.
            let (mut chi2, mut cells) = (0.0, 0.0);
            for (bits, &a) in &alone {
                let b = *report.counts.get(bits).unwrap_or(&0);
                if a + b >= 20 {
                    chi2 += (a as f64 - b as f64).powi(2) / (a + b) as f64;
                    cells += 1.0;
                }
            }
            assert!(cells > 8.0 && chi2 < cells + 5.0 * f64::sqrt(2.0 * cells), "{kind:?}, noise {noise:?}: chi-squared {chi2:.1} over {cells} outcomes");
        }
    }
}

/// Translates `src` to native gates on a line and checks that only
/// `rz/sx/x/cz` between neighbors come out (and `rzz`, `rx` on a device with
/// fractional gates, with `rzz` in `(0, π/2]`) and that the final state is the
/// same (up to a global phase and the rearrangement left by routing).
fn native_matches(src: &str) {
    native_matches_on(src, false);
    native_matches_on(src, true);
}

fn native_matches_on(src: &str, fractional: bool) {
    use qr2_lang::isa::{final_positions, to_isa, Target};
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let program = compile(src, &opts).unwrap();
    let n = program.n_qubits;
    let target = Target { fractional, ..Target::line(n) };
    let isa = to_isa(&program, &target, false, false).unwrap();
    // The header, and the definition of `rzz` that goes with it (Qiskit's).
    if isa.fractional_gates > 0 {
        assert!(isa.qasm.contains(qr2_lang::isa::RZZ_DEFINITION));
    }
    for line in isa.qasm.lines().skip(2).filter(|l| !l.starts_with("gate ") && !l.starts_with("  ") && *l != "}" && !l.starts_with("qubit[")) {
        let gate = line.split(|c| c == ' ' || c == '(').next().unwrap();
        let allowed = matches!(gate, "rz" | "sx" | "x" | "cz") || fractional && matches!(gate, "rzz" | "rx");
        assert!(allowed, "non-native gate `{line}` in `{src}` (fractional: {fractional})");
        if gate == "cz" || gate == "rzz" {
            let qubits = line.split_once(')').map_or(line, |(_, rest)| rest);
            let idx: Vec<i64> = qubits.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
            let place = |k: usize| isa.physical[idx[k] as usize] as i64;
            assert_eq!((place(0) - place(1)).abs(), 1, "`{line}` is not between neighbors");
        }
        if gate == "rzz" {
            let theta: f64 = line[4..line.find(')').unwrap()].parse().unwrap();
            assert!(theta > 0.0 && theta <= std::f64::consts::FRAC_PI_2 + 1e-9, "`{line}`: IBM accepts rzz only in (0, π/2]");
        }
    }
    let pos = final_positions(&program, &target).unwrap();
    let mut a = run(src, BackendKind::ExactSoa);
    let mut b = run(&isa.qasm, BackendKind::ExactSoa);
    // Basis index of the original → index on the line after routing.
    let moved = |x: u64| (0..n).fold(0u64, |y, l| y | (((x >> l) & 1) << pos[l]));
    let big = (0..1u64 << n).max_by(|x, y| a.backend.amplitude(*x).norm_sqr().total_cmp(&a.backend.amplitude(*y).norm_sqr())).unwrap();
    let (ra, rb) = (a.backend.amplitude(big), b.backend.amplitude(moved(big)));
    assert!((ra.abs() - rb.abs()).abs() < 1e-5, "different magnitudes in `{src}` (fractional: {fractional})");
    let phase = rb * ra.conj().scale(1.0 / ra.norm_sqr());
    for x in 0..1u64 << n {
        let d = (a.backend.amplitude(x) * phase - b.backend.amplitude(moved(x))).abs();
        assert!(d < 1e-4, "`{src}` (fractional: {fractional}): amplitude {x} differs by {d}");
    }
}

/// Random circuits (fixed seed): 60 programs of 2 to 6 qubits with every
/// gate the translator claims to support, mixed indiscriminately.
#[test]
fn native_circuit_withstands_random_circuits() {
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
        let caught = std::panic::catch_unwind(|| native_matches(&src));
        assert!(caught.is_ok(), "case {case} fails:\n{src}");
    }
}

/// Gates with many controls, decomposed for a device: the borrowed qubits are
/// in any state and come back as they were, whatever the number to spare.
#[test]
fn many_controls_cost_little_and_mean_the_same() {
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    for (controls, most) in [(2usize, 6usize), (3, 20), (4, 46), (5, 92), (6, 166)] {
        for spare in 0..=4 {
            for (gate, pairs) in [("x", most), ("z", most), ("ry(0.7)", 2 * most), ("cphase", 2 * most)] {
                let n = controls + 1 + spare;
                let list = (0..controls).map(|i| format!("q[{i}]")).collect::<Vec<_>>();
                let last = format!("q[{controls}]");
                let apply = if gate == "cphase" { format!("ctrl({}) cphase(0.9) {}, {last};", list[1..].join(", "), list[0]) } else { format!("ctrl({}) {gate} {last};", list.join(", ")) };
                let src = format!("qreg q[{n}]; for i in 0..{n} {{ ry(1.7 + 0.1 * i) q[i]; rz(0.3 * i) q[i]; }} for i in 0..{} {{ cnot q[i], q[i+1]; }} {apply}", n - 1);
                let program = compile(&src, &opts).unwrap();
                let count = program.ops.iter().filter(|o| matches!(&o.kind, qr2_lang::OpKind::Gate { controls, .. } if controls.len() == 1)).count() - (n - 1);
                assert!(count <= pairs, "{controls} controls on `{gate}` with {spare} to spare: {count} two-qubit gates");
                let mut a = run(&src, BackendKind::ExactSoa);
                let backend = create_backend(BackendKind::ExactSoa, program.n_qubits, &EngineConfig::default()).unwrap();
                let mut b = Machine::new(Arc::new(program), backend, Some(1));
                b.run_to_end().unwrap();
                for x in 0..1u64 << n {
                    let d = (a.backend.amplitude(x) - b.backend.amplitude(x)).abs();
                    assert!(d < 1e-5, "{controls} controls on `{gate}` with {spare} to spare: amplitude {x} differs by {d}");
                }
            }
        }
    }
}

/// The translator to native gates (`rz`, `sx`, `x`, `cz` between neighbors
/// on a line) does not change the physics: same state, up to a global phase and
/// the qubit rearrangement left by routing.
#[test]
fn native_circuit_gives_the_same_state() {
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
        native_matches(src);
    }
    let silent = compile("qreg q[1]; h q[0];", &opts).unwrap();
    assert!(to_isa(&silent, &Target::line(4), true, true).unwrap_err().contains("measure"));
}

/// Counts of the program's own bits (`c` in the translated circuit), whatever
/// hidden registers the reading back adds (`_reset`).
fn counts_of(program: &qr2_lang::Program, shots: u64) -> std::collections::BTreeMap<u64, u64> {
    let (start, size) = program.cregs.iter().find(|r| r.name == "c").map_or((0, program.n_clbits as u32), |r| (r.start, r.size));
    let report = qr2_engine::run_shots(&std::sync::Arc::new(program.clone()), BackendKind::ExactSoa, &EngineConfig::default(), None, 5, shots, 0, 1 << 30).unwrap();
    let mut out = std::collections::BTreeMap::new();
    for (bits, n) in report.counts {
        *out.entry((bits >> start) & ((1u64 << size) - 1)).or_insert(0) += n;
    }
    out
}

/// Decisions at run time reach the device as `if` blocks. Simulated again,
/// the translated circuit gives the same distribution as the program, and
/// what IBM's hardware does not run is refused with the reason.
#[test]
fn decisions_at_run_time_survive_the_translation() {
    use qr2_lang::isa::{to_isa, Target};
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let programs = [
        // Teleportation with its corrections: the last bit is always 0.
        "qreg q[3]; creg c[3]; ry(1.1) q[0]; h q[1]; cnot q[1], q[2]; cnot q[0], q[1]; h q[0]; measure q[0] -> c[0]; measure q[1] -> c[1]; if (c[1] == 1) { x q[2]; } if (c[0] == 1) { z q[2]; } ry(-1.1) q[2]; measure q[2] -> c[2];",
        // A decided `cnot` between qubits that are apart on the row.
        "qreg q[4]; creg c[4]; h q[0]; measure q[0] -> c[0]; x q[3]; if (c[0] == 1) { cnot q[0], q[3]; } h q[1]; measure q -> c;",
        // `if / else` on the whole register.
        "qreg q[2]; creg c[2]; h q; measure q -> c; if (c == 3) { x q[0]; } else { x q[1]; h q[0]; } measure q -> c;",
        // Two registers, a test on part of the bits, a reset, and a bit that is 0.
        "qreg q[3]; creg a[1]; creg b[2]; h q[0]; h q[1]; measure q[0] -> a[0]; measure_reset q[1] -> b[0]; if (b == 1) { x q[2]; } else { h q[2]; } if (a == 0) { x q[1]; } measure q[2] -> b[1];",
    ];
    for src in programs {
        let program = compile(src, &opts).unwrap();
        let isa = to_isa(&program, &Target::line(program.n_qubits), false, true).unwrap_or_else(|e| panic!("`{src}`: {e}"));
        assert!(isa.conditionals > 0 && isa.qasm.contains("if ("), "{}", isa.qasm);
        // Nothing moves inside a decision.
        let mut depth = 0;
        for line in isa.qasm.lines() {
            depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
            assert!(depth <= 1, "nested block in\n{}", isa.qasm);
        }
        let native = compile(&isa.qasm, &CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() }).unwrap_or_else(|e| panic!("{}\n{}", e.msg, isa.qasm));
        let shots = 6000;
        let (want, got) = (counts_of(&program, shots), counts_of(&native, shots));
        let keys: std::collections::BTreeSet<u64> = want.keys().chain(got.keys()).copied().collect();
        let distance: f64 = keys.iter().map(|k| (*want.get(k).unwrap_or(&0) as f64 - *got.get(k).unwrap_or(&0) as f64).abs()).sum::<f64>() / (2.0 * shots as f64);
        assert!(distance < 0.04, "`{src}`: distributions differ by {distance}: {want:?} vs {got:?}\n{}", isa.qasm);
    }
    // Teleportation always delivers the state: the last bit is never 1.
    let teleport = compile(programs[0], &opts).unwrap();
    let isa = to_isa(&teleport, &Target::line(3), false, true).unwrap();
    assert!(isa.qasm.contains("if (c[1]) {") && isa.qasm.contains("if (c[0]) {"), "{}", isa.qasm);
    let native = compile(&isa.qasm, &CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() }).unwrap();
    assert!(counts_of(&native, 2000).keys().all(|bits| bits >> 2 == 0));
    // Written as Qiskit writes them.
    let whole = to_isa(&compile(programs[2], &opts).unwrap(), &Target::line(2), true, true).unwrap();
    assert!(whole.qasm.contains("if (c == 3) {") && whole.qasm.contains("} else {") && whole.qasm.contains("\n  x $"), "{}", whole.qasm);
    let parts = to_isa(&compile(programs[3], &opts).unwrap(), &Target::line(3), true, true).unwrap();
    assert!(parts.qasm.contains("if (c[1] && !c[2]) {") && parts.qasm.contains("if (!c[0]) {"), "{}", parts.qasm);
    // What the hardware does not run.
    let refused = |src: &str| to_isa(&compile(src, &opts).unwrap(), &Target::line(4), true, true).unwrap_err();
    assert!(refused("qreg q[1]; creg c[1]; measure q[0] -> c[0]; while (c == 1) { x q[0]; measure q[0] -> c[0]; }").contains("loop"));
    assert!(refused("qreg q[2]; creg c[2]; measure q -> c; if (c[0] == 1) { x q[0]; } else { if (c[1] == 1) { x q[1]; } } measure q -> c;").contains("inside another"));
    assert!(refused("qreg q[1]; creg c[1]; int n = 0; measure q[0] -> c[0]; n = n + 1; measure q[0] -> c[0];").contains("int"));
    assert!(refused("qreg q[4]; creg c[2]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) { cnot q[0], q[1]; cnot q[1], q[3]; cnot q[3], q[0]; } else { x q[1]; } measure q[3] -> c[1];").contains("neighbours"));
}

/// With noise, running in batches gives exactly the same run as executing
/// one gate at a time: same drawn errors, same measured bits, same
/// state. (The batch is cut where an error falls; see `Machine::exec_batch`.)
#[test]
fn with_noise_a_batch_equals_going_one_gate_at_a_time() {
    // 12 qubits, so that the run-time fusion is on; the gates act on the first 6.
    let src = "qreg q[6]; qreg idle[6]; creg c[6]; h q; \
        cnot q[0], q[1]; t q[1]; ry(0.3) q[2]; cz q[2], q[3]; rx(1.1) q[3]; rz(0.4) q[3]; ccx q[0], q[1], q[4]; \
        measure q[0] -> c[0]; if (c == 1) { x q[5]; } h q[5]; s q[5]; cnot q[5], q[2]; qft q; \
        swap q[1], q[4]; h q; measure q -> c;";
    let noise = Some(qr2_engine::NoiseModel { p1: 0.03, p2: 0.06, readout: 0.02, damping: 0.0 });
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
        assert_eq!(one.clbits, batch.clbits, "seed {seed}: different bits");
        assert_eq!(one.noise_events, batch.noise_events, "seed {seed}: different number of errors");
        for x in 0..64u64 {
            let d = (one.backend.amplitude(x) - batch.backend.amplitude(x)).abs();
            assert!(d < 1e-4, "seed {seed}: amplitude {x} differs by {d}");
        }
        total_events += batch.noise_events;
    }
    assert!(total_events > 200, "the test has to exercise real errors (there were {total_events})");
}

/// Per-operation noise does what it says: without noise it reproduces the
/// ideal case, asymmetric readout biases in the right direction, and a certain
/// error after a gate always leaves a trace.
#[test]
fn per_operation_noise() {
    use qr2_engine::{run_shots_sites, Decay, SiteNoise};
    use std::sync::atomic::AtomicBool;
    let go = AtomicBool::new(false);
    let cfg = EngineConfig::default();
    let compile_plain = |src: &str| Arc::new(compile(src, &CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() }).unwrap());
    // 1. Without noise: a Bell pair gives only 00 and 11.
    let bell = compile_plain("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;");
    let quiet = vec![SiteNoise::default(); bell.ops.len()];
    let r = run_shots_sites(&bell, BackendKind::ExactSoa, &cfg, &quiet, 3, 4000, 1 << 30, &go).unwrap();
    assert_eq!(r.noise_events, 0);
    assert_eq!(r.counts.keys().copied().collect::<Vec<_>>(), vec![0b00, 0b11]);
    assert!((r.counts[&0] as f64 / 4000.0 - 0.5).abs() < 0.04);
    // 2. Asymmetric readout: |1> reads as 0 30 % of the time; |0> is never misread.
    let one = compile_plain("qreg q[2]; creg c[2]; x q[0]; measure q -> c;");
    let mut sites = vec![SiteNoise::default(); one.ops.len()];
    for (site, op) in sites.iter_mut().zip(&one.ops) {
        if matches!(op.kind, OpKind::Measure { .. }) {
            site.flip = [0.0, 0.3];
        }
    }
    let r = run_shots_sites(&one, BackendKind::ExactSoa, &cfg, &sites, 5, 20_000, 1 << 30, &go).unwrap();
    assert!(r.counts.keys().all(|k| k & 0b10 == 0), "the qubit in |0> should never read as 1");
    assert!((*r.counts.get(&0).unwrap_or(&0) as f64 / 20_000.0 - 0.3).abs() < 0.02);
    // 3. A certain Pauli after the only gate: X or Y (2 out of 3) undo the `x`.
    let mut sites = vec![SiteNoise::default(); one.ops.len()];
    sites[0].depolarize = 1.0;
    let r = run_shots_sites(&one, BackendKind::ExactSoa, &cfg, &sites, 9, 12_000, 1 << 30, &go).unwrap();
    assert_eq!(r.noise_events, 12_000);
    assert!((*r.counts.get(&0).unwrap_or(&0) as f64 / 12_000.0 - 2.0 / 3.0).abs() < 0.03);
    // 4. Waiting with loss of phase before the second `h`: h·Z·h = X.
    let wait = compile_plain("qreg q[1]; creg c[1]; h q[0]; h q[0]; measure q -> c;");
    let mut sites = vec![SiteNoise::default(); wait.ops.len()];
    sites[1].decay = vec![(0, Decay { flip: 0.25, ..Default::default() })];
    let r = run_shots_sites(&wait, BackendKind::ExactSoa, &cfg, &sites, 2, 20_000, 1 << 30, &go).unwrap();
    assert!((*r.counts.get(&1).unwrap_or(&0) as f64 / 20_000.0 - 0.25).abs() < 0.02);
    // Time takes the energy with T1 and the phase with T2, whichever is longer.
    let excited = compile_plain("qreg q[1]; creg c[1]; x q[0]; x q[0]; x q[0]; measure q -> c;");
    for (t1, t2) in [(100e-6f64, 60e-6f64), (100e-6, 100e-6), (100e-6, 150e-6), (100e-6, 400e-6)] {
        let gap: f64 = 50e-6;
        for (program, expected) in [(&excited, (-gap / t1).exp()), (&wait, (1.0 - (-gap / f64::min(t2, 2.0 * t1)).exp()) / 2.0)] {
            let mut decayed = vec![SiteNoise::default(); program.ops.len()];
            let at = program.ops.len() - if program.ops.len() == 4 { 1 } else { 2 };
            decayed[at].decay = vec![(0, Decay::during(gap, t1, t2))];
            let r = run_shots_sites(program, BackendKind::ExactSoa, &cfg, &decayed, 4, 40_000, 1 << 30, &go).unwrap();
            let ones = *r.counts.get(&1).unwrap_or(&0) as f64 / 40_000.0;
            assert!((ones - expected).abs() < 0.012, "T1 {t1}, T2 {t2}: {ones} instead of {expected}");
        }
    }
    // 5. A model of another size is rejected.
    // With matrix product states, the same noise: here with qubits that are not neighbours,
    // a decision, and coherence that lasts more and less than the energy.
    let src = "qreg q[4]; creg c[4]; h q[0]; cnot q[0], q[3]; ry(0.9) q[1]; cnot q[1], q[2]; cnot q[3], q[1]; ry(0.4) q[2]; cnot q[2], q[0]; measure q[0] -> c[0]; if (c[0] == 1) { h q[1]; } h q[3]; measure q[1] -> c[1]; measure q[2] -> c[2]; measure q[3] -> c[3];";
    let mixed = Arc::new(qr2_lang::compile(src, &CompileOptions { fusion: Fusion::Off, arity2: true, ..CompileOptions::exact() }).unwrap());
    for (t1, t2) in [(1.0, 1.7), (1.0, 0.6)] {
        let sites: Vec<SiteNoise> = mixed.ops.iter().map(|op| SiteNoise { decay: op.qubits().iter().map(|q| (*q, Decay::during(0.15, t1, t2))).collect(), depolarize: 0.05, flip: [0.03, 0.08] }).collect();
        let run = |kind| run_shots_sites(&mixed, kind, &cfg, &sites, 21, 30_000, 1 << 30, &go).unwrap();
        let (whole, bonds) = (run(BackendKind::ExactSoa), run(BackendKind::Mps));
        let d = spread(&whole.counts, &bonds.counts, 30_000);
        assert!(d < 0.02 && bonds.fidelity > 0.999, "T2 = {t2}·T1: matrix product states differ by {d}");
        // Out of time before the first run: nothing, and no error.
        let none = qr2_engine::run_shots_sites_until(&mixed, BackendKind::Mps, &cfg, &sites, 1, 100, 1 << 30, Some(std::time::Instant::now()), &go).unwrap();
        assert!(none.counts.is_empty());
    }
    assert!(run_shots_sites(&wait, BackendKind::ExactSoa, &cfg, &[], 1, 10, 1 << 30, &go).is_err());
    // Stopped from outside: an error at once, not half a histogram.
    let halt = AtomicBool::new(true);
    assert_eq!(run_shots_sites(&wait, BackendKind::ExactSoa, &cfg, &sites, 2, u64::MAX / 2, 1 << 30, &halt).unwrap_err().0, "stopped");
}

/// Amplitude damping against the exact channel. After `k` waits of strength γ:
/// P(1) of |1> is (1−γ)^k, and the coherence of |+> is (1−γ)^(k/2), so that
/// `h · id^k · h` gives 0 with probability (1 + (1−γ)^(k/2))/2.
#[test]
fn amplitude_damping_follows_the_exact_channel() {
    let noise = |damping| Some(qr2_engine::NoiseModel { p1: 0.0, p2: 0.0, readout: 0.0, damping });
    let opts = CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let (gamma, k, shots) = (0.1f64, 5, 40_000u64);
    let wait = "id q[0]; ".repeat(k);
    let mut kinds = vec![BackendKind::ExactSoa, BackendKind::HybridOracle, BackendKind::Mps, BackendKind::BlockFp16];
    if qr2_engine::metal_available() {
        kinds.push(BackendKind::Metal);
    }
    for kind in kinds {
        // The GPU pays a round trip per gate: fewer runs, wider margin.
        let (shots, margin) = if kind == BackendKind::Metal { (300, 0.12) } else { (shots, 0.012) };
        let ones = |src: String| {
            let program = Arc::new(compile(&src, &opts).unwrap());
            let r = qr2_engine::run_shots(&program, kind, &EngineConfig::default(), noise(gamma), 7, shots, 0, 1 << 30).unwrap();
            r.counts.iter().filter(|(bits, _)| *bits & 1 == 1).map(|(_, c)| *c).sum::<u64>() as f64 / shots as f64
        };
        // The preparing gate damps too: k + 1 times in all. (q[1] makes the MPS chain non-trivial.)
        let p = ones(format!("qreg q[2]; creg c[1]; x q[0]; {wait} measure q[0] -> c[0];"));
        let exact = (1.0 - gamma).powi(k as i32 + 1);
        assert!((p - exact).abs() < margin, "{kind:?}: P(1) = {p}, exact {exact}");
        // Coherence. The last h damps its result once more before the measurement.
        let p = ones(format!("qreg q[2]; creg c[1]; h q[0]; {wait} h q[0]; measure q[0] -> c[0];"));
        let exact = (1.0 - (1.0 - gamma).powf((k as f64 + 1.0) / 2.0)) / 2.0 * (1.0 - gamma);
        assert!((p - exact).abs() < margin, "{kind:?}: after the echo P(1) = {p}, exact {exact}");
        // On an entangled pair: every qubit of the gate decays on its own.
        let p = ones("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;".into());
        let exact = 0.5 * (1.0 - gamma).powi(2);
        assert!((p - exact).abs() < margin, "{kind:?}: Bell pair P(1) = {p}, exact {exact}");
    }
    // The norm stays at 1, and stepping, batching and rewinding give the same run.
    let src = "qreg q[3]; creg c[3]; h q; cnot q[0], q[1]; t q[1]; ry(0.7) q[2]; cz q[1], q[2]; id q; h q; measure q -> c;";
    let all = Some(qr2_engine::NoiseModel { p1: 0.1, p2: 0.1, readout: 0.1, damping: 0.2 });
    for seed in 1..60 {
        let mut one = machine(src, BackendKind::ExactSoa, seed);
        one.set_noise(all);
        while !one.finished() {
            one.exec_next().unwrap();
        }
        let mut batch = machine(src, BackendKind::ExactSoa, seed);
        batch.set_noise(all);
        batch.run_to_end().unwrap();
        assert!((batch.backend.norm_sqr() - 1.0).abs() < 1e-5, "seed {seed}: norm {}", batch.backend.norm_sqr());
        assert_eq!((one.clbits, one.noise_events), (batch.clbits, batch.noise_events), "seed {seed}");
        let (end, bits) = (batch.ticks, batch.clbits);
        batch.rewind_to(end / 2).unwrap();
        batch.run_to_end().unwrap();
        assert_eq!(batch.clbits, bits, "seed {seed}: rewinding must not change the run");
    }
    // The Clifford backends refuse it instead of ignoring it.
    for kind in [BackendKind::Clifford, BackendKind::Camps] {
        let program = Arc::new(compile("qreg q[1]; creg c[1]; x q[0]; measure q -> c;", &CompileOptions::clifford()).unwrap());
        let e = qr2_engine::run_shots(&program, kind, &EngineConfig::default(), noise(0.1), 1, 10, 0, 1 << 30).unwrap_err();
        assert!(e.0.contains("damping"), "{e}");
    }
}

/// Fusing at run time does not change the state: 80 random circuits on 5
/// qubits, with every kind of gate, compared amplitude by amplitude.
#[test]
fn run_time_fusion_keeps_the_state() {
    let mut rng = qr2_engine::rng::Rng64::new(99);
    let opts = CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let (mut before, mut after) = (0, 0);
    for case in 0..80 {
        let mut src = String::from("qreg q[5]; ");
        for _ in 0..40 {
            let a = rng.next_u64() % 5;
            let b = (a + 1 + rng.next_u64() % 4) % 5;
            let c = (0..5).find(|x| *x != a && *x != b).unwrap();
            let t = rng.next_f64() * 6.0 - 3.0;
            src += &match rng.next_u64() % 9 {
                0 => format!("h q[{a}]; "),
                1 => format!("ry({t}) q[{a}]; "),
                2 => format!("rz({t}) q[{a}]; "),
                3 | 4 => format!("cnot q[{a}], q[{b}]; "),
                5 => format!("ctrl(q[{a}]) ry({t}) q[{b}]; "),
                6 => format!("swap q[{a}], q[{b}]; "),
                7 => format!("cphase({t}) q[{a}], q[{b}]; "),
                _ => format!("ccx q[{a}], q[{b}], q[{c}]; "),
            };
        }
        let program = compile(&src, &opts).unwrap();
        let ops: Vec<&OpKind> = program.ops.iter().map(|o| &o.kind).collect();
        let fused = qr2_engine::pairs::fuse(&ops, 5);
        (before, after) = (before + ops.len(), after + fused.len());
        let mut plain = create_backend(BackendKind::ExactSoa, 5, &EngineConfig::default()).unwrap();
        let mut quick = create_backend(BackendKind::ExactSoa, 5, &EngineConfig::default()).unwrap();
        plain.apply_batch(&ops).unwrap();
        quick.apply_batch(&fused.iter().collect::<Vec<_>>()).unwrap();
        for x in 0..32 {
            let d = (plain.amplitude(x) - quick.amplitude(x)).abs();
            assert!(d < 1e-5, "case {case}, amplitude {x} differs by {d}:\n{src}");
        }
    }
    println!("{before} gates became {after} blocks");
    assert!(after * 10 < before * 7, "fusion should save a good part of the sweeps: {before} → {after}");
}

// ---------------------------------------------------------------------------
// Corners
// ---------------------------------------------------------------------------

/// Blocks whose amplitudes are almost zero must not turn into NaN.
#[test]
fn fp16_survives_tiny_amplitudes() {
    for src in [
        "qreg q[12]; creg c[2]; rx(pi) q[8]; rx(pi) q[9]; rx(0.000001) q[10]; x q[1]; h q[0]; measure q[1] -> c[0]; measure q[8] -> c[1];",
        "qreg q[12]; creg c[2]; for i in 8..12 { ry(1e-10) q[i]; } x q[1]; x q[2]; measure q[1] -> c[0]; measure q[2] -> c[1];",
    ] {
        let m = run(src, BackendKind::BlockFp16);
        assert_eq!(m.clbits, 3, "{src}");
    }
}

/// Controls above the block size choose blocks instead of growing the buffers.
#[test]
fn fp16_with_many_high_controls_matches_the_exact_state() {
    let body: String = (0..16).map(|i| format!("ry(0.{}) q[{i}];\n", 3 + i)).collect();
    let src = format!("qreg q[16]; {body} ctrl(q[7..16]) x q[2]; ctrl(q[0], q[8..15]) ry(1.1) q[15]; ctrl(q[1], q[7..14]) swap q[14], q[3]; cnot q[15], q[0];");
    let (mut a, mut b) = (run(&src, BackendKind::ExactSoa), run(&src, BackendKind::BlockFp16));
    for basis in 0..1u64 << 16 {
        let (x, y) = (a.backend.amplitude(basis), b.backend.amplitude(basis));
        assert!((x - y).abs() < 2e-3, "amplitude {basis}: {x:?} and {y:?}");
    }
}

/// A gate split for a backend is still one gate for the noise.
#[test]
fn noise_does_not_depend_on_how_a_gate_is_split() {
    let noise = NoiseModel { p1: 0.0, p2: 0.03, readout: 0.0, damping: 0.02 };
    let src = "qreg q[4]; creg c[4]; x q[0]; x q[1]; x q[3]; ctrl(q[0], q[1]) x q[2]; ctrl(q[2]) swap q[1], q[3]; measure q -> c;";
    let shots = 20_000;
    let counts = |options: CompileOptions, kind| {
        let p = Arc::new(compile(src, &CompileOptions { fusion: Fusion::Off, ..options }).unwrap());
        run_shots(&p, kind, &EngineConfig::default(), Some(noise), 3, shots, 0, 1 << 30).unwrap().counts
    };
    let exact = counts(CompileOptions::exact(), BackendKind::ExactSoa);
    let mps = counts(CompileOptions::mps(), BackendKind::Mps);
    let distance = (0..16).map(|k| (*exact.get(&k).unwrap_or(&0) as f64 - *mps.get(&k).unwrap_or(&0) as f64).abs()).sum::<f64>() / (2 * shots) as f64;
    assert!(distance < 0.02, "distance {distance}: {exact:?} and {mps:?}");
}

/// After an error in a batch the machine is where it was.
#[test]
fn a_refused_batch_leaves_the_state_as_it_was() {
    let mut m = machine("qreg q[2]; h q[0]; t q[1]; h q[1];", BackendKind::Clifford, 1);
    for _ in 0..3 {
        assert!(m.run_to_end().is_err());
        assert_eq!((m.pc, m.backend.prob_one(0)), (0, 0.0));
    }
}

/// Half precision writes the collapses to memory all together, later: whatever
/// is looked at in between has to take them into account.
#[test]
fn fp16_measures_like_the_exact_state() {
    for n in [3usize, 8, 9, 13] {
        let src = random_program(n as u64, 60, n as u64, true);
        let mut a = run(&src, BackendKind::ExactSoa);
        let mut b = run(&src, BackendKind::BlockFp16);
        let same = |a: &mut Machine, b: &mut Machine, when: &str| {
            for i in 0..1u64 << n {
                let (x, y) = (a.backend.amplitude(i), b.backend.amplitude(i));
                assert!((x - y).abs() < 3e-3, "{n} qubits, {when}, amplitude {i}: {x:?} and {y:?}");
            }
        };
        same(&mut a, &mut b, "before measuring");
        for round in 0..4usize {
            // High and low qubits in turns, and some twice in a row.
            for k in 0..n.min(5) {
                let q = (k * 7 + round * 3) % n;
                let (p, r) = (a.backend.prob_one(q), b.backend.prob_one(q));
                assert!((p - r).abs() < 3e-3, "{n} qubits, round {round}, qubit {q}: {p} and {r}");
                let outcome = (p > 0.5) as u8;
                // Half of the times without having asked for the probability right before.
                if k % 2 == 1 {
                    b.backend.prob_one((q + 1) % n);
                }
                a.backend.collapse(q, outcome);
                b.backend.collapse(q, outcome);
                assert!((b.backend.prob_one(q) - outcome as f64).abs() < 1e-6);
            }
            if round % 2 == 0 {
                same(&mut a, &mut b, "after measuring");
            }
            assert!((b.backend.fork().unwrap().norm_sqr() - 1.0).abs() < 1e-3);
            for q in 0..n as u32 {
                let op = OpKind::Gate { name: "ry", m: gate_ry(0.7 + q as f64), target: q, controls: if q > 0 { vec![q - 1] } else { vec![] } };
                a.backend.apply(&op).unwrap();
                b.backend.apply(&op).unwrap();
            }
            same(&mut a, &mut b, "after more gates");
        }
    }
}

/// Gates on qubits that do not exist are an error, not a write out of bounds.
#[test]
fn impossible_gates_are_refused() {
    let gate = |target: u32, controls: Vec<u32>| OpKind::Gate { name: "x", m: gate_x(), target, controls };
    let dense = |qubits: Vec<u32>| OpKind::GateK { m: (0..64).map(|i| if i % 9 == 0 { C64::ONE } else { C64::ZERO }).collect::<Vec<_>>().into(), qubits };
    for kind in [BackendKind::ExactSoa, BackendKind::BlockFp16, BackendKind::HybridOracle] {
        let mut b = create_backend(kind, 12, &EngineConfig::default()).unwrap();
        for op in [gate(12, vec![]), gate(3, vec![3]), gate(1, vec![60]), dense(vec![0, 1, 13]), dense(vec![0, 1, 1]), OpKind::Swap { a: 2, b: 2, controls: vec![] }] {
            assert!(b.apply(&op).is_err() && b.apply_batch(&[&op]).is_err(), "{kind:?}: {op:?}");
        }
        b.apply(&dense(vec![0, 1, 11])).unwrap();
        assert!((b.norm_sqr() - 1.0).abs() < 1e-6);
    }
}

/// What a loose cutoff throws away is counted, and the norm stays 1.
#[test]
fn mps_accounts_for_everything_it_cuts() {
    let cfg = EngineConfig { svd_cutoff: 1e-2, ..EngineConfig::default() };
    for seed in 0..40 {
        let mut src = random_program(8, 40, seed, true);
        src.push_str("creg k[1]; measure q[3] -> k[0]; measure q[6] -> k[0];");
        let p = Arc::new(compile(&src, &CompileOptions::mps()).unwrap());
        let mut m = Machine::new(p.clone(), create_backend(BackendKind::Mps, p.n_qubits, &cfg).unwrap(), Some(seed));
        m.run_to_end().unwrap();
        let norm = m.backend.norm_sqr();
        assert!((norm - 1.0).abs() < 1e-9, "seed {seed}: norm {norm}");
    }
}

/// Damping lowers the entanglement, and the panel has to show it.
#[test]
fn mps_entropy_follows_the_damping() {
    let src = "qreg q[2]; h q[0]; cnot q[0], q[1]; id q[0];";
    let seen = (0..20).filter_map(|seed| {
        let p = Arc::new(compile(src, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::mps() }).unwrap());
        let mut m = Machine::new(p.clone(), create_backend(BackendKind::Mps, 2, &EngineConfig::default()).unwrap(), Some(seed));
        m.set_noise(Some(NoiseModel { p1: 0.0, p2: 0.0, readout: 0.0, damping: 0.9 }));
        m.run_to_end().unwrap();
        let s = m.backend.snapshot(4);
        let p1 = (s.qubits[0].p1 as f64).clamp(1e-12, 1.0 - 1e-12);
        let entropy = -p1 * p1.log2() - (1.0 - p1) * (1.0 - p1).log2();
        Some((entropy, s.bonds[0].entropy as f64))
    });
    for (true_entropy, shown) in seen {
        assert!((true_entropy - shown).abs() < 1e-3, "{true_entropy} and {shown}");
    }
}

/// OpenQASM 3 as Qiskit and the standard's own examples write it: no version
/// line, physical qubits, aliases, subroutines that return a value, bits of
/// an integer and timing expressions. Each program measures a known answer.
#[test]
fn openqasm_3_as_others_write_it() {
    let cases: &[(&str, u64)] = &[
        // No `OPENQASM 3.0;`: it is optional.
        ("include \"stdgates.inc\";\nqubit[2] q;\nbit[2] c;\nx q[1];\nc = measure q;", 0b10),
        // Physical qubits and timing, as in a circuit Qiskit transpiled for a device.
        ("OPENQASM 3.0;\nbit[3] c;\ndelay[160dt] $0;\nx $4;\ncx $4, $2;\nc[0] = measure $0;\nc[1] = measure $2;\nc[2] = measure $4;", 0b110),
        // Registers that share bits, written with `let` as Qiskit's exporter does.
        ("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nbit _bit0;\nbit _bit1;\nbit _bit2;\nlet c = {_bit0, _bit1, _bit2};\nlet ends = {c[0], c[2]};\nqubit[3] q;\nlet rev = {q[2], q[0]};\nx rev[0];\nends[1] = measure rev[0];\nif (ends == 2) { x q[1]; }\nc[1] = measure q[1];", 0b110),
        // A slice alias, indexed and as a range.
        ("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[5] work;\nbit[5] c;\nlet tail = work[2:4];\nx tail[1];\nx tail[0:0];\nc = measure work;", 0b01100),
        // A subroutine that returns a measured value, called as an assignment and as a declaration.
        ("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[3] q;\nbit[2] c;\ndef syndrome(qubit[3] d) -> bit {\n  bit b;\n  cx d[0], d[1];\n  b = measure d[1];\n  return b;\n}\ndef flip(qubit a) -> bit {\n  x a;\n  return measure a;\n}\nx q[0];\nc[0] = syndrome(q);\nbit last = flip(q[2]);\nif (last) { x q[1]; }\nc[1] = measure q[1];", 0b01),
        // Bits of an integer, and `~` on a bit.
        ("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[4] q;\nbit[4] c;\nuint[4] n = 10;\nfor uint i in [0:3] { if (bool(n[i])) x q[i]; }\nc = measure q;\nif (~c[0]) { x q[0]; }\nc[0] = measure q[0];", 0b1011),
        // A duration that measures a block.
        ("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit q;\nbit c;\nduration d = 2 * durationof({ x q; });\nx q;\nc = measure q;", 1),
    ];
    for (k, (src, want)) in cases.iter().enumerate() {
        let program = qr2_lang::compile(src, &CompileOptions::exact()).unwrap_or_else(|e| panic!("case {k}: {e}\n{src}"));
        let counts = counts_of(&program, 50);
        assert_eq!(counts.keys().copied().collect::<Vec<_>>(), vec![*want], "case {k}: {counts:?}\n{src}");
    }
    // What stays outside is explained.
    for (src, words) in [
        ("OPENQASM 3.0;\nqubit q;\nx $0;", "cannot also declare qubits"),
        ("OPENQASM 3.0;\nqubit[2] q;\nlet a = q;\nlet a = q[0];", "alias already"),
        ("OPENQASM 3.0;\nqubit[2] q;\nlet a = q[0] ++ q[1];", "`++`"),
        ("OPENQASM 3.0;\nqubit q;\ndef f(qubit a) -> bit { if (true) { return measure a; } bit b; return b; }\nbit r = f(q);", "only a `return` at the end"),
        ("OPENQASM 3.0;\nqubit q;\nbit r;\ndef f(qubit a) -> bit { return measure a; }\nif (f(q)) { x q; }", "call it as a statement of its own"),
        ("OPENQASM 3.0;\nqubit q;\nbit r;\ndef f(qubit a) -> bit { bit b = f(a); return b; }\nr = f(q);", "does it call itself"),
    ] {
        let e = qr2_lang::compile(src, &CompileOptions::exact()).unwrap_err().to_string();
        assert!(e.contains(words), "{src}\n→ {e}");
    }
}

/// Forms of OpenQASM 3 that used to mean something else once imported.
#[test]
fn openqasm_3_forms_that_were_misread() {
    let cases: &[(&str, u64)] = &[
        // Modifiers and gates on slices, qubit by qubit, also on the arguments of a `def`.
        ("qubit[4] q; bit[4] c; x q[0]; ctrl @ x q[0:1], q[2:3]; c = measure q;", 0b0101),
        ("qubit[4] q; bit[4] c; def f(qubit[2] a, qubit[2] b) { ctrl @ x a, b; cx b, a; } x q[1]; f(q[0:1], q[2:3]); c = measure q;", 0b1000),
        ("qubit[4] q; bit[4] c; x q[0:-2]; c = measure q;", 0b0111),
        // A register as a condition: any bit.
        ("qubit[3] q; bit[2] c; bit[3] out; x q[1]; c = measure q[0:1]; if (c) { x q[2]; } out = measure q;", 0b11010),
        ("qubit[2] q; bit[2] c; x q[0]; c = 2; while (c) { x q[1]; c = 0; } c = measure q;", 0b11),
        ("qubit q; bit[1] c; bit d; c[0] = 1; if (c) x q; d = measure q;", 0b11),
        // A subroutine that returns a value, as the only statement of an `if`, an `else` or a `for`.
        ("qubit[2] q; bit[2] c; def f(qubit a) -> bit { x a; bit b; b = measure a; return b; } if (c[0]) c[1] = f(q[1]); if (!c[0]) c[0] = f(q[0]);", 0b10_01),
        ("qubit[2] q; bit[2] c; def f(qubit a) -> bit { x a; bit b; b = measure a; return b; } if (c[0]) x q[1]; else c[1] = f(q[1]);", 0b1_10),
        ("qubit[3] q; bit[3] c; def f(qubit a) -> bit { x a; bit b; b = measure a; return b; } for uint i in [0:1] c[i] = f(q[i]); for uint i in {2} c[i] = f(q[i]);", 0b11_111),
        // Bits declared inside a block, the same name in two of them.
        ("qubit[2] q; bit[2] c; for uint i in [0:1] { bit b; x q[i]; b = measure q[i]; if (b) c[i] = 1; } if (c[0]) { bit b = 0; c[1] = b; }", 0b0_01),
        // A slice with a name counts from its own end.
        ("qubit[5] q; bit[5] c; let s = q[1:3]; x s[-1]; x s[0]; x s[-3:-2]; c = measure q;", 0b01100),
        ("qubit[2] q; bit[4] c; let hi = c[2:3]; x q[0]; hi[1] = measure q[0]; const int k = 1; if (hi[k] == 1) { hi[0] = measure q[0]; }", 0b1100),
        // `~` on a register keeps its size.
        ("qubit q; bit[3] c; c = 5; if (~c == 2) x q; c = 0; c[0] = measure q;", 0b001),
        // Real numbers that were divided as integers.
        ("qubit q; bit c; for float t in {1.0, 3.0} { rx(pi * t / 4) q; } c = measure q;", 0b1),
        ("qubit q; bit[2] n; bit c; gate half(n) a { rx(n / 2 * pi) a; } half(1) q; half(1) q; c = measure q;", 0b100),
        ("qubit q; bit c; const int n = 6; rx(bool(n) * pi) q; c = measure q;", 0b1),
        // Assignments that are the only statement of an `if`, an `else` or a `for`.
        ("qubit q; bit c; int n = 0; if (c) n = 5; else n = 1; for uint i in [0:2] n += 1; if (n == 4) x q; c = measure q;", 0b1),
        // Two conditions that together have more than 64 bits.
        ("qubit q; bit[40] c; c = 3; if (c == 3) { if (c == 3) { x q; } } c = 0; c[0] = measure q;", 0b1),
    ];
    for (k, (src, want)) in cases.iter().enumerate() {
        let program = qr2_lang::compile(&format!("OPENQASM 3.0; include \"stdgates.inc\"; {src}"), &CompileOptions::exact()).unwrap_or_else(|e| panic!("case {k}: {e}\n{src}"));
        let counts = bits_of(&program, 50, 5);
        assert_eq!(counts.keys().copied().collect::<Vec<_>>(), vec![*want], "case {k}: {counts:?}\n{src}");
    }
    for (src, words) in [
        ("qubit[5] q; let s = q[1:2]; x s[2];", "index 2 out of range: the slice has 2"),
        ("qubit[5] q; let s = q[1:2]; for uint i in [0:3] { x s[i]; }", "index 2 out of range: the slice has 2"),
        ("qubit[5] q; let s = q[1:2]; x s[-3];", "index -3 out of range"),
        ("qubit[2] a; qubit[3] b; cx a, b;", "registers of different sizes (2 and 3)"),
    ] {
        let e = qr2_lang::compile(&format!("OPENQASM 3.0; {src}"), &CompileOptions::exact()).unwrap_err().to_string();
        assert!(e.contains(words), "{src}\n→ {e}");
    }
    // A constant used inside a gate is not the parameter of the gate that calls it.
    let one = |src: &str| {
        let program = Arc::new(qr2_lang::compile(&format!("OPENQASM 3.0; include \"stdgates.inc\"; {src}"), &CompileOptions::exact()).unwrap());
        let mut m = Machine::new(program.clone(), create_backend(BackendKind::ExactSoa, program.n_qubits, &EngineConfig::default()).unwrap(), Some(1));
        m.run_to_end().unwrap();
        m.measure(0, false).unwrap()
    };
    assert_eq!(one("const float a = pi; qubit q; gate g x1 { rx(a) x1; } gate k(a) x1 { g x1; } k(0.0) q;"), 1);
    // `id` stays in the program, with the noise a device gives it.
    let program = qr2_lang::compile("OPENQASM 3.0; include \"stdgates.inc\"; qubit q; id q; id q;", &CompileOptions { fusion: qr2_lang::Fusion::Off, ..CompileOptions::exact() }).unwrap();
    assert_eq!(program.ops.len(), 2);
    // A register called like a word of OpenQASM does not take the name of another.
    let text = qr2_lang::export_qasm("qreg input[1]; qreg input_[1]; x input[0];", Default::default()).unwrap();
    assert!(text.contains("qubit[1] input__;") && text.contains("qubit[1] input_;"), "{text}");
    // A full 64-bit register is compared as it is, and said to be too large for the rest.
    let run64 = |test: &str| {
        let src = format!("OPENQASM 3.0; qubit[64] q; bit[64] c; x q[63]; c = measure q; if ({test}) {{ x q[0]; }}");
        let program = Arc::new(qr2_lang::compile(&src, &CompileOptions::clifford()).unwrap());
        let mut m = Machine::new(program.clone(), create_backend(BackendKind::Clifford, program.n_qubits, &EngineConfig::default()).unwrap(), Some(1));
        m.run_to_end().map(|_| m.measure(0, false).unwrap()).map_err(|e| e.to_string())
    };
    assert_eq!(run64("c"), Ok(1));
    assert!(run64("c > 5").unwrap_err().contains("64-bit register"));
}

/// Counts of every classical bit of the program.
fn bits_of(program: &qr2_lang::Program, shots: u64, seed: u64) -> std::collections::BTreeMap<u64, u64> {
    qr2_engine::run_shots(&Arc::new(program.clone()), BackendKind::ExactSoa, &EngineConfig::default(), None, seed, shots, 0, 1 << 30).unwrap().counts
}

/// Total variation distance between two histograms of `shots` runs each.
fn spread(want: &std::collections::BTreeMap<u64, u64>, got: &std::collections::BTreeMap<u64, u64>, shots: u64) -> f64 {
    let keys: std::collections::BTreeSet<u64> = want.keys().chain(got.keys()).copied().collect();
    keys.iter().map(|k| (*want.get(k).unwrap_or(&0) as f64 - *got.get(k).unwrap_or(&0) as f64).abs()).sum::<f64>() / (2.0 * shots as f64)
}

/// The rewrites for devices keep the ideal result: the program, the program
/// with its classical part worked out, and that with its decisions turned
/// into controlled gates give the same distribution of the program's bits.
#[test]
fn rewrites_for_devices_keep_the_ideal_result() {
    use qr2_lang::device::{defer, defer_all, goes_on_after_measuring, unroll};
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let programs = [
        // Teleportation with its corrections.
        "qreg q[3]; creg c[3]; ry(1.1) q[0]; h q[1]; cnot q[1], q[2]; cnot q[0], q[1]; h q[0]; measure q[0] -> c[0]; measure q[1] -> c[1]; if (c[1] == 1) { x q[2]; } if (c[0] == 1) { z q[2]; } ry(-1.1) q[2]; measure q[2] -> c[2];",
        // `if / else` on the whole register, and the qubits measured again.
        "qreg q[2]; creg c[2]; h q; measure q -> c; if (c == 3) { x q[0]; } else { x q[1]; h q[0]; } measure q -> c;",
        // Several bits of two registers, a reset, and a bit that stays 0.
        "qreg q[3]; creg a[1]; creg b[2]; h q[0]; h q[1]; measure q[0] -> a[0]; measure_reset q[1] -> b[0]; if (a[0] == 1 && b[0] == 0) { x q[2]; } else { h q[2]; } if (a == 0) { x q[1]; } measure q[2] -> b[1];",
        // Measured in the middle and used again, deciding nothing; and in a loop, on one bit.
        "qreg q[2]; creg c[3]; ry(1.0) q[0]; measure q[0] -> c[0]; h q[0]; cnot q[0], q[1]; measure q[0] -> c[1]; ry(0.4) q[1]; measure q[1] -> c[2];",
        "qreg q[2]; creg c[1]; creg d[1]; for k in 0..3 { ry(0.9) q[0]; measure q[0] -> c[0]; cnot q[0], q[1]; } measure_reset q[1] -> d[0]; cnot q[0], q[1]; measure q[1] -> c[0];",
        // The same bit measured twice: the program keeps the second one.
        "qreg q[2]; creg c[2]; h q[0]; measure q[0] -> c[0]; ry(0.7) q[0]; cnot q[0], q[1]; measure q[0] -> c[0]; measure q[1] -> c[1];",
        // A `while` with a limit, and an `int` that decides afterwards.
        "qreg q[2]; creg ok[1]; creg f[1]; int n = 0; while (ok[0] == 0 && n < 4) { h q[0]; measure_reset q[0] -> ok[0]; n = n + 1; } x q[1]; if (n == 2) { x q[1]; } measure q[1] -> f[0];",
        // An `int` that adds measured bits, and a bit assigned from it (majority).
        "qreg q[3]; creg out[3]; creg maj[1]; int ones = 0; int spent = 0; h q[0]; ry(1.0) q[1]; ry(2.0) q[2]; measure q -> out; spent = spent + 1; ones = (out & 1) + ((out >> 1) & 1) + ((out >> 2) & 1); if (ones >= 2) { maj[0] = 1; } else { maj[0] = 0; }",
        // A `swap` under a decision, also of two bits.
        "qreg q[4]; creg c[4]; h q[0]; ry(0.8) q[1]; h q[3]; measure q[0] -> c[0]; measure q[3] -> c[3]; if (c[0] == 1) { swap q[1], q[2]; if (c[3] == 1) { swap q[2], q[1]; h q[1]; } } measure q[1] -> c[1]; measure q[2] -> c[2];",
        // `if` inside `if`, three deep, bits read as a number, and a `switch`.
        "qreg q[4]; creg c[4]; h q[0]; h q[1]; h q[2]; measure q[0] -> c[0]; measure q[1] -> c[1]; measure q[2] -> c[2]; if (c[0] == 1) { if (c[1] == 1) { if (c[2] == 0) { x q[3]; } } else { h q[3]; } } measure q[3] -> c[3];",
        "qreg q[4]; creg c[3]; creg d[1]; h q[0]; h q[1]; h q[2]; measure q[0] -> c[0]; measure q[1] -> c[1]; measure q[2] -> c[2]; if (c > 4) { x q[3]; } if (c[0] + c[1] == 1) { h q[3]; } measure q[3] -> d[0];",
        "qreg q[3]; creg c[2]; creg d[1]; h q[0]; h q[1]; measure q[0] -> c[0]; measure q[1] -> c[1]; switch (c) { case 0 { x q[2]; } case 1, 2 { h q[2]; } default { } } measure q[2] -> d[0];",
        // An `int` that counts measured bits.
        "qreg q[4]; creg c[3]; creg d[1]; int ones = 0; h q[0]; h q[1]; h q[2]; for k in 0..3 { measure q[k] -> c[k]; if (c[k] == 1) { ones = ones + 1; } } if (ones >= 2) { x q[3]; } measure q[3] -> d[0];",
        // Measured in more than one of the ways to get there: touched again, reset, and for the last time.
        "qreg q[3]; creg a[2]; creg c[3]; h q[0]; h q[1]; ry(1.2) q[2]; measure q[0] -> a[0]; measure q[1] -> a[1]; if (a[0] == 1 || a[1] == 1) { measure q[2] -> c[0]; h q[2]; measure_reset q[2] -> c[1]; ry(0.8) q[2]; measure q[2] -> c[2]; }",
        // A two-qubit gate and a measurement under a decision of two bits.
        "qreg q[4]; creg c[3]; h q[0]; h q[1]; measure q[0] -> c[0]; measure q[1] -> c[1]; if (c[0] == 1 && c[1] == 1) { h q[2]; cnot q[2], q[3]; measure q[3] -> c[2]; }",
    ];
    let shots = 6000;
    for src in programs {
        let program = compile(src, &opts).unwrap_or_else(|e| panic!("`{src}`: {}", e.msg));
        let want = bits_of(&program, shots, 5);
        let unrolled = unroll(&program).unwrap_or_else(|e| panic!("`{src}`: {e}"));
        assert!(unrolled.program.ops.iter().all(|o| !o.is_classical()), "`{src}`: the classical part is left");
        let read = |fd: &qr2_lang::device::ForDevice| {
            let mut out = std::collections::BTreeMap::new();
            for (bits, n) in bits_of(&fd.program, shots, 9) {
                *out.entry(fd.readout.program_bits(bits)).or_insert(0) += n;
            }
            out
        };
        let got = read(&unrolled);
        let d = spread(&want, &got, shots);
        assert!(d < 0.04, "`{src}` unrolled: distributions differ by {d}: {want:?} vs {got:?}");
        let ended = defer_all(unrolled.clone()).unwrap_or_else(|e| panic!("`{src}`: {e}"));
        assert!(!goes_on_after_measuring(&ended.program), "`{src}`: a measurement is left in the middle");
        let d = spread(&want, &read(&ended), shots);
        assert!(d < 0.04, "`{src}` measured at the end: distributions differ by {d}");
        let deferred = defer(unrolled).unwrap_or_else(|e| panic!("`{src}`: {e}"));
        assert!(deferred.program.ops.iter().all(|o| o.cond.is_none() && !o.is_classical()), "`{src}`: a decision is left");
        let mut written = vec![false; deferred.program.n_clbits];
        for op in &deferred.program.ops {
            if let OpKind::Measure { c, .. } = op.kind {
                assert!(!std::mem::replace(&mut written[c as usize], true), "`{src}`: two measurements write one bit");
            }
        }
        let got = read(&deferred);
        let d = spread(&want, &got, shots);
        assert!(d < 0.04, "`{src}` deferred: distributions differ by {d}: {want:?} vs {got:?}");
    }
    // A loop with no limit cannot be written out, and the reason says what to change.
    let endless = compile("qreg q[1]; creg c[1]; while (c[0] == 0) { h q[0]; measure q[0] -> c[0]; }", &opts).unwrap();
    let why = unroll(&endless).err().unwrap();
    assert!(why.contains("Line 1") && why.contains("fixed limit"), "{why}");
    // Unless it is told where to stop: it is then the same program with that limit.
    use qr2_lang::device::{unroll_up_to, MOST_ROUNDS};
    let read = |fd: &qr2_lang::device::ForDevice| {
        let mut out = std::collections::BTreeMap::new();
        for (bits, n) in bits_of(&fd.program, shots, 9) {
            *out.entry(fd.readout.program_bits(bits)).or_insert(0) += n;
        }
        out
    };
    let body = "{ reset q; ry(0.9) q[0]; cnot q[0], q[1]; measure q[0] -> ok[0]; n = n + 1; } h q[1]; if (n == 2) { x q[1]; } measure q[1] -> d[0];".replace("reset q;", "measure_reset q[0] -> t[0]; measure_reset q[1] -> t[0];");
    let head = "qreg q[2]; creg ok[1]; creg d[1]; creg t[1]; int n = 0;";
    for rounds in [1, 3, 5] {
        let free = compile(&format!("{head} while (ok[0] == 0) {body}"), &opts).unwrap();
        let limited = compile(&format!("{head} while (ok[0] == 0 && n < {rounds}) {body}"), &opts).unwrap();
        let cut = unroll_up_to(&free, rounds).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cut.cut, Some(rounds));
        assert!(cut.notes[0].contains("no limit of its own") && cut.notes[0].contains(&format!("written out {rounds} time")), "{:?}", cut.notes);
        let d = spread(&bits_of(&limited, shots, 5), &read(&cut), shots);
        assert!(d < 0.04, "cut after {rounds}: distributions differ by {d}");
        if rounds < 5 {
            let d = spread(&bits_of(&limited, shots, 5), &read(&defer(cut).unwrap()), shots);
            assert!(d < 0.04, "cut after {rounds} and deferred: distributions differ by {d}");
        }
        // One that has a limit is not cut.
        assert_eq!(unroll_up_to(&limited, 1).unwrap().cut, None);
    }
    // Two of them, one after the other and one inside the other, and more rounds than can be.
    let two = compile("qreg q[2]; creg c[2]; while (c[0] == 0) { h q[0]; measure q[0] -> c[0]; }\nwhile (c[1] == 0) { h q[1]; measure q[1] -> c[1]; }", &opts).unwrap();
    let cut = unroll_up_to(&two, 6).unwrap();
    let got = read(&cut);
    assert!((cut.notes.iter().filter(|n| n.contains("no limit")).count(), got.keys().all(|b| *b < 4)) == (2, true) && *got.get(&3).unwrap() > shots * 9 / 10, "{:?} {got:?}", cut.notes);
    let inside = compile("qreg q[2]; creg c[2]; while (c[0] == 0) { c[1] = 0; while (c[1] == 0) { h q[1]; measure q[1] -> c[1]; } h q[0]; measure q[0] -> c[0]; }", &opts).unwrap();
    assert!(read(&unroll_up_to(&inside, 2).unwrap()).keys().all(|b| *b < 4));
    assert_eq!(unroll_up_to(&endless, 1000).unwrap().cut, Some(MOST_ROUNDS));
}

/// A program that measures nothing gets every qubit measured at the end.
#[test]
fn measuring_everything_when_nothing_is_measured() {
    let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let mut program = compile("qreg q[2]; x q[1];", &opts).unwrap();
    let note = qr2_lang::device::measure_everything(&mut program).unwrap();
    assert!(note.contains("`meas`"), "{note}");
    assert_eq!(program.cregs.last().map(|r| (r.name.as_str(), r.size)), Some(("meas", 2)));
    assert_eq!(bits_of(&program, 100, 1).into_iter().collect::<Vec<_>>(), vec![(0b10, 100)]);
    assert!(qr2_lang::device::measure_everything(&mut program).is_none(), "it measures now");
}
