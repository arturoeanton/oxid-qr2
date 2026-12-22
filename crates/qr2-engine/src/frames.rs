//! Marcos de Pauli: millones de corridas de un circuito de Clifford con ruido.
//!
//! ## La idea
//! Con ruido de Pauli (errores X, Y, Z sorteados), dos corridas del mismo
//! circuito de Clifford difieren en un **Pauli**: el que resulta de empujar
//! sus errores hasta el final. Si `|ψ_ref>` es una corrida de referencia, la
//! corrida `k` es `F_k |ψ_ref>`, y a `F_k` (el *marco*) le alcanzan dos bits
//! por qubit, sin signo. Cada compuerta de Clifford lo transforma con XORs:
//!
//! ```text
//!   H(a):      x_a ↔ z_a
//!   S(a):      z_a ^= x_a
//!   CNOT(a,b): x_b ^= x_a ;  z_a ^= z_b
//! ```
//!
//! Medir `Z_q` da el resultado de la referencia, dado vuelta si el marco
//! tiene X (o Y) en `q`. Como sólo hay bits, se guardan 64 corridas en cada
//! palabra de 64 bits y cada compuerta cuesta un XOR por palabra: la
//! simulación del tableau se hace UNA vez y las corridas salen casi gratis.
//!
//! ## Las mediciones al azar
//! Si una medición sale al azar, la referencia eligió un resultado y todas
//! las corridas lo heredarían. El truco (el de Stim, Gidney 2021): al
//! empezar, y después de cada medición, se agrega a cada marco una `Z` al
//! azar sobre el qubit. No cambia el estado (`Z|0> = |0>`, y tras medir el
//! qubit está en `|0>` o `|1>`), pero cuando más adelante una medición sale
//! al azar, esa `Z` empujada hasta ahí la da vuelta con probabilidad ½, con
//! las correlaciones correctas entre mediciones.
//!
//! ## Qué programas entran
//! Compuertas de Clifford, mediciones (también `measure_reset`) y compuertas
//! de Pauli condicionadas a bits medidos (`if (c == 1) x q;`): ésas se
//! aplican sólo a las corridas donde la condición se cumple, comparando con
//! lo que hizo la referencia. Un `while`, un `switch` o una asignación en
//! ejecución hacen que cada corrida siga su propio camino: ahí se vuelve a
//! las trayectorias de [`crate::shots`].

use crate::clifford::CliffordTableauBackend;
use crate::machine::NoiseModel;
use crate::pauli::{clifford_gates, single_pauli, CliffGate};
use crate::rng::Rng64;
use crate::shots::ShotsReport;
use crate::StateBackend;
use qr2_lang::{Cond, OpKind, Program};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Una operación del programa, ya resuelta por la corrida de referencia.
enum Step {
    Gate {
        gates: Vec<CliffGate>,
        /// Qubits que pueden recibir un error, y con qué probabilidad cada uno.
        qubits: Vec<u32>,
        p: f64,
        /// Sólo en compuertas condicionadas (que son siempre un Pauli):
        /// la condición, el Pauli y si la referencia lo aplicó.
        cond: Option<(Cond, (u32, bool, bool), bool)>,
    },
    Measure {
        q: u32,
        c: u32,
        reset: bool,
        /// Lo que midió la referencia.
        reference: bool,
    },
}

/// Corre el programa `shots` veces con marcos de Pauli. `None` si el
/// programa no es de Clifford o toma decisiones en ejecución.
pub fn run_frames(program: &Program, noise: Option<NoiseModel>, seed: u64, shots: u64, max_threads: usize) -> Option<ShotsReport> {
    let steps = plan(program, noise, seed)?;
    let n = program.n_qubits;
    let readout = noise.map_or(0.0, |m| m.readout);
    // Cada bloque guarda dos bits por qubit y por corrida: que entre en caché.
    let words = ((1usize << 16) / n.max(1)).clamp(1, 256);
    let per_chunk = 64 * words as u64;
    let chunks = shots.div_ceil(per_chunk) as usize;
    let cores = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(1);
    let threads = (if max_threads == 0 { cores } else { max_threads.min(cores) }).min(chunks).max(1);
    let next = AtomicUsize::new(0);
    let work = || {
        let (mut counts, mut events) = (HashMap::<u64, u64>::new(), 0u64);
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= chunks {
                break;
            }
            let count = per_chunk.min(shots - i as u64 * per_chunk) as usize;
            // La semilla depende del bloque, no del hilo: el resultado no cambia con los hilos.
            let mut rng = Rng64::new(seed ^ (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            events += run_chunk(&steps, n, program.n_clbits, count, readout, &mut rng, &mut counts);
        }
        (counts, events)
    };
    let parts: Vec<(HashMap<u64, u64>, u64)> = if threads == 1 {
        vec![work()]
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            handles.into_iter().map(|h| h.join().expect("un hilo de marcos de Pauli terminó con pánico")).collect()
        })
    };
    let (mut counts, mut noise_events) = (BTreeMap::new(), 0);
    for (part, events) in parts {
        noise_events += events;
        for (k, v) in part {
            *counts.entry(k).or_default() += v;
        }
    }
    Some(ShotsReport { counts, strategy: "frames", threads, noise_events })
}

/// La corrida de referencia, sin ruido, sobre el tableau.
fn plan(program: &Program, noise: Option<NoiseModel>, seed: u64) -> Option<Vec<Step>> {
    if program.n_clbits > 64 {
        return None;
    }
    let mut t = CliffordTableauBackend::new(program.n_qubits).ok()?;
    let mut rng = Rng64::new(seed ^ 0xF4A3_E5F4_A3E5_0001);
    let mut clbits = 0u64;
    let mut steps = Vec::with_capacity(program.ops.len());
    for op in &program.ops {
        match &op.kind {
            OpKind::Breakpoint { .. } => {}
            OpKind::Flow { .. } | OpKind::Assign { .. } => return None,
            &OpKind::Measure { q, c, reset } => {
                if op.cond.is_some() {
                    return None;
                }
                let p1 = t.prob_one(q as usize);
                let outcome = if p1 == 0.5 { (rng.next_u64() & 1) as u8 } else { (p1 > 0.5) as u8 };
                t.collapse(q as usize, outcome);
                if reset && outcome == 1 {
                    t.apply(&OpKind::Gate { name: "x", m: qr2_lang::math::gate_x(), target: q, controls: vec![] }).ok()?;
                }
                clbits = (clbits & !(1u64 << c)) | (outcome as u64) << c;
                steps.push(Step::Measure { q, c, reset, reference: outcome == 1 });
            }
            unitary => {
                let gates = clifford_gates(unitary)?;
                let cond = match &op.cond {
                    None => None,
                    // Condicionada: sólo un Pauli, que en el marco es un XOR por corrida.
                    Some(c) => Some((c.clone(), single_pauli(unitary)?, holds(c, clbits))),
                };
                if cond.as_ref().is_none_or(|&(_, _, ran)| ran) {
                    gates.iter().for_each(|&g| t.apply_clifford(g));
                }
                let qubits = op.qubits();
                let p = noise.map_or(0.0, |m| if qubits.len() == 1 { m.p1 } else { m.p2 });
                steps.push(Step::Gate { gates, qubits, p, cond });
            }
        }
    }
    Some(steps)
}

/// La misma regla que la máquina: los bits de `c`, leídos LSB primero, valen `c.value`.
fn holds(c: &Cond, clbits: u64) -> bool {
    c.bits.iter().enumerate().fold(0u64, |v, (i, &b)| v | ((clbits >> b) & 1) << i) == c.value
}

/// Ídem para 64 corridas a la vez: bit `s` encendido si se cumple en la corrida `s`.
fn holds_mask(c: &Cond, rec: &[u64], w: usize, k: usize) -> u64 {
    if c.value.checked_shr(c.bits.len() as u32).unwrap_or(0) != 0 {
        return 0;
    }
    c.bits.iter().enumerate().fold(!0u64, |m, (i, &b)| {
        let r = rec[b as usize * w + k];
        m & if (c.value >> i) & 1 == 1 { r } else { !r }
    })
}

/// Llama a `f(i)` para cada `i < len` que sale con probabilidad `p`,
/// saltando directo al próximo con una distribución geométrica: con `p`
/// chico cuesta un sorteo por error, no uno por corrida.
fn for_each_hit(p: f64, len: usize, rng: &mut Rng64, mut f: impl FnMut(usize, &mut Rng64)) {
    if p <= 0.0 || len == 0 {
        return;
    }
    if p >= 1.0 {
        (0..len).for_each(|i| f(i, rng));
        return;
    }
    let log_q = (1.0 - p).ln();
    let mut i = 0usize;
    loop {
        let skip = ((1.0 - rng.next_f64()).ln() / log_q).floor();
        if skip >= (len - i) as f64 {
            return;
        }
        i += skip as usize;
        f(i, rng);
        i += 1;
        if i >= len {
            return;
        }
    }
}

/// Simula `count` corridas (64 por palabra) y las suma a `counts`.
/// Devuelve cuántos errores se inyectaron.
fn run_chunk(steps: &[Step], n: usize, n_clbits: usize, count: usize, readout: f64, rng: &mut Rng64, counts: &mut HashMap<u64, u64>) -> u64 {
    let w = count.div_ceil(64);
    let mut x = vec![0u64; n * w];
    // Una Z al azar en cada qubit: no cambia |0…0>, y aleatoriza las mediciones que salen al azar.
    let mut z: Vec<u64> = (0..n * w).map(|_| rng.next_u64()).collect();
    let mut rec = vec![0u64; n_clbits * w];
    let mut events = 0u64;
    let mut mask = vec![!0u64; w];
    for step in steps {
        match step {
            Step::Gate { gates, qubits, p, cond } => {
                match cond {
                    None => {
                        for &g in gates {
                            conjugate(&mut x, &mut z, w, g);
                        }
                        mask.fill(!0);
                    }
                    Some((c, (q, px, pz), ran)) => {
                        let base = *q as usize * w;
                        for k in 0..w {
                            mask[k] = holds_mask(c, &rec, w, k);
                            // Difiere de la referencia donde una corrida la aplicó y la otra no.
                            let flip = if *ran { !mask[k] } else { mask[k] };
                            if *px {
                                x[base + k] ^= flip;
                            }
                            if *pz {
                                z[base + k] ^= flip;
                            }
                        }
                    }
                }
                // Despolarización: un X, Y o Z al azar sobre cada qubit, sólo donde la compuerta corrió.
                for &q in qubits {
                    let base = q as usize * w;
                    for_each_hit(*p, count, rng, |s, rng| {
                        let bit = 1u64 << (s % 64);
                        if mask[s / 64] & bit == 0 {
                            return;
                        }
                        match rng.next_u64() % 3 {
                            0 => x[base + s / 64] ^= bit,
                            1 => {
                                x[base + s / 64] ^= bit;
                                z[base + s / 64] ^= bit;
                            }
                            _ => z[base + s / 64] ^= bit,
                        }
                        events += 1;
                    });
                }
            }
            &Step::Measure { q, c, reset, reference } => {
                let (base, out) = (q as usize * w, c as usize * w);
                let reference = if reference { !0u64 } else { 0 };
                for k in 0..w {
                    rec[out + k] = x[base + k] ^ reference;
                    if reset {
                        x[base + k] = 0;
                    }
                    // Tras medir, el qubit está en |0> o |1>: otra Z al azar no lo cambia.
                    z[base + k] = rng.next_u64();
                }
                // Error de lectura: el estado colapsó bien, pero se anota el bit contrario.
                for_each_hit(readout, count, rng, |s, _| {
                    rec[out + s / 64] ^= 1u64 << (s % 64);
                    events += 1;
                });
            }
        }
    }
    for s in 0..count {
        let (k, bit) = (s / 64, s % 64);
        let bits = (0..n_clbits).fold(0u64, |acc, c| acc | ((rec[c * w + k] >> bit) & 1) << c);
        *counts.entry(bits).or_default() += 1;
    }
    events
}

/// Conjuga los marcos de todas las corridas por una compuerta de Clifford (sin signos).
fn conjugate(x: &mut [u64], z: &mut [u64], w: usize, g: CliffGate) {
    match g {
        CliffGate::H(a) => {
            let a = a as usize * w;
            x[a..a + w].swap_with_slice(&mut z[a..a + w]);
        }
        CliffGate::S(a) => {
            let a = a as usize * w;
            for k in 0..w {
                z[a + k] ^= x[a + k];
            }
        }
        CliffGate::Cx(a, b) => {
            let (a, b) = (a as usize * w, b as usize * w);
            for k in 0..w {
                x[b + k] ^= x[a + k];
                z[a + k] ^= z[b + k];
            }
        }
    }
}
