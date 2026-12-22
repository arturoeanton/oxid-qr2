//! Kernels del statevector con layout **Struct of Arrays** y paralelismo sin locks.
//!
//! ## Por qué SoA y no `Vec<Complex<f32>>` (AoS)
//! Con AoS la memoria queda `re0 im0 re1 im1 …`. Un registro NEON de 128 bits
//! carga 4 `f32`: dos complejos *intercalados*, y para multiplicar hay que
//! des-intercalarlos (shuffles) en cada iteración. Con SoA (`re[]` e `im[]`
//! separados) cada registro carga 4 partes reales contiguas y otro 4
//! imaginarias: el producto complejo son `mul`/`fma` verticales puros, que
//! LLVM auto-vectoriza sin ayuda. Además muchas compuertas (X, CNOT, swap)
//! sólo *mueven* amplitudes: en SoA eso es un `memcpy` por arreglo.
//!
//! ## Precisión simple de punta a punta
//! Las amplitudes se guardan en `f32` (mitad de RAM ⇒ +1 qubit) y los
//! productos matriz×amplitud también se hacen en `f32`: así un registro NEON
//! procesa 4 amplitudes por instrucción en vez de 2, sin conversiones. Es lo
//! que hacen los simuladores de alto rendimiento en modo `complex64`. El
//! error por compuerta es del orden de un ULP (~10⁻⁷) y no tiene sesgo, así
//! que tras miles de compuertas la deriva de la norma sigue por debajo de
//! 10⁻⁵ (el IDE la muestra en vivo). Las sumas que se *acumulan* sobre todo
//! el estado (probabilidades, norma) sí se hacen en `f64`.
//!
//! ## Cómo se paraleliza sin data races
//! Una compuerta sobre el qubit `t` mezcla la amplitud `i` (bit `t` = 0) con
//! `i + 2^t`. El arreglo se parte en bloques de `2^{t+1}`; cada bloque se
//! divide con `split_at_mut` en mitad baja y mitad alta, que son `&mut`
//! *disjuntos*: el compilador prueba la ausencia de races.
//! * **stride bajo** (bloques chicos): `rayon` reparte *bloques enteros* entre hilos.
//! * **stride alto** (pocos bloques gigantes): se paraleliza *dentro* del
//!   bloque, repartiendo trozos alineados de ambas mitades.

//!
//! Todos los kernels son funciones libres sobre un par de slices `(re, im)`:
//! el mismo código sirve para el estado completo ([`crate::soa`]), para un
//! *tile* que entra en caché (cache-blocking), para un grupo de bloques
//! descomprimidos ([`crate::fp16`]) y para la memoria compartida con la GPU
//! ([`crate::metal`]).

use crate::telemetry::BasisEntry;
use qr2_lang::math::*;
use qr2_lang::OpKind;
use rayon::prelude::*;

/// Tamaño de trozo para repartir trabajo: 16 Ki amplitudes = 64 KiB por arreglo (entra en L1/L2).
pub const CHUNK: usize = 1 << 14;
/// Por debajo de esto no vale la pena despertar al pool de hilos.
pub const SEQ_MAX: usize = 1 << 14;
/// Mínimo de bloques para paralelizar "por bloques" cuando son más grandes que `CHUNK`.
const MIN_PAR_BLOCKS: usize = 16;

// ---------------------------------------------------------------------------
// Drivers: recorren el arreglo entregando pares (mitad baja, mitad alta)
// ---------------------------------------------------------------------------

/// Llama `f(base, re_lo, im_lo, re_hi, im_hi)` para trozos disjuntos que
/// cubren todo el estado. El elemento `j` de `*_lo` es la amplitud de índice
/// global `base + j` (bit `t` = 0) y su pareja `base + j + 2^t` es el elemento
/// `j` de `*_hi`. Siempre `base` es múltiplo del largo del trozo.
pub fn drive_pairs<F>(re: &mut [f32], im: &mut [f32], t: usize, par: bool, f: F)
where
    F: Fn(usize, &mut [f32], &mut [f32], &mut [f32], &mut [f32]) + Sync + Send,
{
    let n = re.len();
    let half = 1usize << t;
    let block = half << 1;
    let seq = |base: usize, r: &mut [f32], i: &mut [f32]| {
        for (bi, (rb, ib)) in r.chunks_mut(block).zip(i.chunks_mut(block)).enumerate() {
            let (rl, rh) = rb.split_at_mut(half);
            let (il, ih) = ib.split_at_mut(half);
            f(base + bi * block, rl, il, rh, ih);
        }
    };
    if !par || n <= SEQ_MAX {
        seq(0, re, im);
    } else if block <= CHUNK || n / block >= MIN_PAR_BLOCKS {
        // Stride bajo: cada hilo recibe uno o más bloques completos.
        let c = block.max(CHUNK);
        re.par_chunks_mut(c).zip(im.par_chunks_mut(c)).enumerate().for_each(|(ci, (r, i))| seq(ci * c, r, i));
    } else {
        // Stride alto: pocos bloques enormes; paralelizar dentro de cada uno.
        for (bi, (rb, ib)) in re.chunks_mut(block).zip(im.chunks_mut(block)).enumerate() {
            let (rl, rh) = rb.split_at_mut(half);
            let (il, ih) = ib.split_at_mut(half);
            (rl.par_chunks_mut(CHUNK), il.par_chunks_mut(CHUNK), rh.par_chunks_mut(CHUNK), ih.par_chunks_mut(CHUNK))
                .into_par_iter()
                .enumerate()
                .for_each(|(ci, (a, b, c, d))| f(bi * block + ci * CHUNK, a, b, c, d));
        }
    }
}

pub type Sum4 = [f64; 4];
pub fn add4(a: Sum4, b: Sum4) -> Sum4 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]
}

/// Versión de sólo lectura de [`drive_pairs`] que reduce sumando 4 acumuladores `f64`.
pub fn fold_pairs<F>(re: &[f32], im: &[f32], t: usize, par: bool, f: F) -> Sum4
where
    F: Fn(&[f32], &[f32], &[f32], &[f32]) -> Sum4 + Sync + Send,
{
    let n = re.len();
    let half = 1usize << t;
    let block = half << 1;
    let seq = |r: &[f32], i: &[f32]| {
        let mut acc = [0.0; 4];
        for (rb, ib) in r.chunks(block).zip(i.chunks(block)) {
            let (rl, rh) = rb.split_at(half);
            let (il, ih) = ib.split_at(half);
            acc = add4(acc, f(rl, il, rh, ih));
        }
        acc
    };
    if !par || n <= SEQ_MAX {
        seq(re, im)
    } else if block <= CHUNK || n / block >= MIN_PAR_BLOCKS {
        let c = block.max(CHUNK);
        re.par_chunks(c).zip(im.par_chunks(c)).map(|(r, i)| seq(r, i)).reduce(|| [0.0; 4], add4)
    } else {
        let mut acc = [0.0; 4];
        for (rb, ib) in re.chunks(block).zip(im.chunks(block)) {
            let (rl, rh) = rb.split_at(half);
            let (il, ih) = ib.split_at(half);
            let part = (rl.par_chunks(CHUNK), il.par_chunks(CHUNK), rh.par_chunks(CHUNK), ih.par_chunks(CHUNK))
                .into_par_iter()
                .map(|(a, b, c, d)| f(a, b, c, d))
                .reduce(|| [0.0; 4], add4);
            acc = add4(acc, part);
        }
        acc
    }
}

/// Recorre, dentro de un trozo `[base, base+len)`, las corridas contiguas de
/// índices cuyos bits de control (`cmask`) están todos en 1.
/// Sin controles es una única corrida: el lazo interno queda vectorizable.
#[inline]
fn control_runs(base: usize, len: usize, cmask: usize, mut body: impl FnMut(usize, usize)) {
    let hi = cmask & !(len - 1);
    if base & hi != hi {
        return; // un control "alto" está en 0 para todo el trozo: no hay nada que hacer
    }
    let lo = cmask & (len - 1);
    if lo == 0 {
        body(0, len);
        return;
    }
    let run = 1usize << lo.trailing_zeros();
    let mut s = 0;
    while s < len {
        if s & lo == lo {
            body(s, s + run);
        }
        s += run;
    }
}

/// Las 8 mitades de un cuarteto de amplitudes para una compuerta de 2 qubits
/// `(lo, hi)`: índice `bit_lo + 2·bit_hi`, primero las partes reales y luego las imaginarias.
type Quad<'a> = [&'a mut [f32]; 8];

fn quads_inner<F: Fn(Quad)>(r0: &mut [f32], i0: &mut [f32], r1: &mut [f32], i1: &mut [f32], hl: usize, f: &F) {
    let it = r0.chunks_mut(2 * hl).zip(i0.chunks_mut(2 * hl)).zip(r1.chunks_mut(2 * hl)).zip(i1.chunks_mut(2 * hl));
    for (((a, b), c), d) in it {
        let (a0, a1) = a.split_at_mut(hl);
        let (b0, b1) = b.split_at_mut(hl);
        let (c0, c1) = c.split_at_mut(hl);
        let (d0, d1) = d.split_at_mut(hl);
        f([a0, a1, c0, c1, b0, b1, d0, d1]);
    }
}

fn quads_seq<F: Fn(Quad)>(re: &mut [f32], im: &mut [f32], hl: usize, hh: usize, f: &F) {
    for (rb, ib) in re.chunks_mut(2 * hh).zip(im.chunks_mut(2 * hh)) {
        let (r0, r1) = rb.split_at_mut(hh);
        let (i0, i1) = ib.split_at_mut(hh);
        quads_inner(r0, i0, r1, i1, hl, f);
    }
}

/// Driver para compuertas de 2 qubits `lo < hi`: mismo principio que
/// [`drive_pairs`] pero con dos niveles de `split_at_mut` (tres regímenes
/// según qué tan altos sean ambos strides).
fn drive_quads<F>(re: &mut [f32], im: &mut [f32], lo: usize, hi: usize, par: bool, f: F)
where
    F: Fn(Quad) + Sync + Send,
{
    let n = re.len();
    let (hl, hh) = (1usize << lo, 1usize << hi);
    let block = 2 * hh;
    if !par || n <= SEQ_MAX {
        quads_seq(re, im, hl, hh, &f);
    } else if block <= CHUNK || n / block >= MIN_PAR_BLOCKS {
        let c = block.max(CHUNK);
        re.par_chunks_mut(c).zip(im.par_chunks_mut(c)).for_each(|(r, i)| quads_seq(r, i, hl, hh, &f));
    } else {
        for (rb, ib) in re.chunks_mut(block).zip(im.chunks_mut(block)) {
            let (r0, r1) = rb.split_at_mut(hh);
            let (i0, i1) = ib.split_at_mut(hh);
            if 2 * hl <= CHUNK || hh / (2 * hl) >= MIN_PAR_BLOCKS {
                let c = (2 * hl).max(CHUNK);
                (r0.par_chunks_mut(c), i0.par_chunks_mut(c), r1.par_chunks_mut(c), i1.par_chunks_mut(c))
                    .into_par_iter()
                    .for_each(|(a, b, c, d)| quads_inner(a, b, c, d, hl, &f));
            } else {
                // Ambos qubits altos: 8 mitades grandes, se trocean todas en paralelo.
                let it = r0.chunks_mut(2 * hl).zip(i0.chunks_mut(2 * hl)).zip(r1.chunks_mut(2 * hl)).zip(i1.chunks_mut(2 * hl));
                for (((a, b), c), d) in it {
                    let (a0, a1) = a.split_at_mut(hl);
                    let (b0, b1) = b.split_at_mut(hl);
                    let (c0, c1) = c.split_at_mut(hl);
                    let (d0, d1) = d.split_at_mut(hl);
                    (
                        a0.par_chunks_mut(CHUNK),
                        a1.par_chunks_mut(CHUNK),
                        c0.par_chunks_mut(CHUNK),
                        c1.par_chunks_mut(CHUNK),
                        b0.par_chunks_mut(CHUNK),
                        b1.par_chunks_mut(CHUNK),
                        d0.par_chunks_mut(CHUNK),
                        d1.par_chunks_mut(CHUNK),
                    )
                        .into_par_iter()
                        .for_each(|(p0, p1, p2, p3, p4, p5, p6, p7)| f([p0, p1, p2, p3, p4, p5, p6, p7]));
                }
            }
        }
    }
}

/// Compuerta de 1 qubit con máscara de controles. Elige el kernel más
/// barato según la estructura de la matriz.
pub fn gate1(re: &mut [f32], im: &mut [f32], m: &Mat2, t: usize, cmask: usize, par: bool) {
    let [[m00, m01], [m10, m11]] = *m;
    let zero = |c: C64| c.re == 0.0 && c.im == 0.0;
    if zero(m01) && zero(m10) {
        // --- Diagonal: no mezcla amplitudes, sólo las multiplica por una fase.
        let scale_lo = m00 != C64::ONE;
        let mul = |r: &mut [f32], i: &mut [f32], c: C64| {
            let (cr, ci) = (c.re as f32, c.im as f32);
            for (a, b) in r.iter_mut().zip(i.iter_mut()) {
                let (x, y) = (*a, *b);
                *a = cr * x - ci * y;
                *b = cr * y + ci * x;
            }
        };
        drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
            control_runs(base, rl.len(), cmask, |s, e| {
                if scale_lo {
                    mul(&mut rl[s..e], &mut il[s..e], m00);
                }
                // `phase(θ)`, `Z`, `S`, `T`: la mitad |0> ni se toca.
                mul(&mut rh[s..e], &mut ih[s..e], m11);
            });
        });
    } else if zero(m00) && zero(m11) && m01 == C64::ONE && m10 == C64::ONE {
        // --- X / CNOT / Toffoli: permutación pura, es un intercambio de memoria.
        drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
            control_runs(base, rl.len(), cmask, |s, e| {
                rl[s..e].swap_with_slice(&mut rh[s..e]);
                il[s..e].swap_with_slice(&mut ih[s..e]);
            });
        });
    } else {
        // --- General 2×2: (a, b) → (m00·a + m01·b, m10·a + m11·b).
        // Cuatro flujos de `f32` contiguos y sin dependencias entre vueltas:
        // LLVM lo vectoriza de a 4 amplitudes.
        let f = |c: C64| (c.re as f32, c.im as f32);
        let ((ar_, ai_), (br_, bi_), (cr_, ci_), (dr_, di_)) = (f(m00), f(m01), f(m10), f(m11));
        drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
            control_runs(base, rl.len(), cmask, |s, e| {
                let (rl, il, rh, ih) = (&mut rl[s..e], &mut il[s..e], &mut rh[s..e], &mut ih[s..e]);
                let n = rl.len();
                let (il, rh, ih) = (&mut il[..n], &mut rh[..n], &mut ih[..n]);
                for j in 0..n {
                    let (xr, xi, yr, yi) = (rl[j], il[j], rh[j], ih[j]);
                    rl[j] = ar_ * xr - ai_ * xi + br_ * yr - bi_ * yi;
                    il[j] = ar_ * xi + ai_ * xr + br_ * yi + bi_ * yr;
                    rh[j] = cr_ * xr - ci_ * xi + dr_ * yr - di_ * yi;
                    ih[j] = cr_ * xi + ci_ * xr + dr_ * yi + di_ * yr;
                }
            });
        });
    }
}


/// Compuerta densa 4×4 sobre `(a, b)` (índice de base `bit_a + 2·bit_b`).
pub fn gate2(re: &mut [f32], im: &mut [f32], a: usize, b: usize, m: &Mat4, par: bool) {
    // Normalizamos a (lo, hi) con lo < hi.
    let m = if a < b { *m } else { mat4_swap_qubits(m) };
    let (lo, hi) = (a.min(b), a.max(b));
    // La matriz, partida en partes real e imaginaria `f32`. Los ceros se
    // conservan como ceros exactos: muchas 4×4 fusionadas son ralas.
    let (mut mr, mut mi) = ([[0f32; 4]; 4], [[0f32; 4]; 4]);
    for row in 0..4 {
        for col in 0..4 {
            mr[row][col] = m[row][col].re as f32;
            mi[row][col] = m[row][col].im as f32;
        }
    }
    drive_quads(re, im, lo, hi, par, |q: Quad| {
        let [r0, r1, r2, r3, i0, i1, i2, i3] = q;
        let n = r0.len();
        // Mismo largo para los ocho flujos: sin chequeos de límites, el lazo
        // queda vectorizable (cada vuelta es independiente de las demás).
        let (r1, r2, r3, i0, i1, i2, i3) = (&mut r1[..n], &mut r2[..n], &mut r3[..n], &mut i0[..n], &mut i1[..n], &mut i2[..n], &mut i3[..n]);
        for j in 0..n {
            let vr = [r0[j], r1[j], r2[j], r3[j]];
            let vi = [i0[j], i1[j], i2[j], i3[j]];
            let row = |k: usize| {
                let (a, b) = (&mr[k], &mi[k]);
                (
                    a[0] * vr[0] - b[0] * vi[0] + a[1] * vr[1] - b[1] * vi[1] + a[2] * vr[2] - b[2] * vi[2] + a[3] * vr[3] - b[3] * vi[3],
                    a[0] * vi[0] + b[0] * vr[0] + a[1] * vi[1] + b[1] * vr[1] + a[2] * vi[2] + b[2] * vr[2] + a[3] * vi[3] + b[3] * vr[3],
                )
            };
            let (o0, o1, o2, o3) = (row(0), row(1), row(2), row(3));
            r0[j] = o0.0;
            i0[j] = o0.1;
            r1[j] = o1.0;
            i1[j] = o1.1;
            r2[j] = o2.0;
            i2[j] = o2.1;
            r3[j] = o3.0;
            i3[j] = o3.1;
        }
    });
}


/// Matriz de densidad reducida del qubit `k` por traza parcial.
///
/// `ρ_k[s][s'] = Σ_resto ψ(s, resto) · conj(ψ(s', resto))`. Cada par
/// `(lo, hi)` del driver es justamente `(ψ(0,resto), ψ(1,resto))` para un
/// `resto` fijo, así que basta acumular `|lo|²`, `|hi|²` y `conj(lo)·hi`.
pub fn reduced_density(re: &[f32], im: &[f32], k: usize, par: bool) -> Sum4 {
    fold_pairs(re, im, k, par, |rl, il, rh, ih| {
        let (mut p0, mut p1, mut re10, mut im10) = (0f64, 0f64, 0f64, 0f64);
        for (((a, b), c), d) in rl.iter().zip(il).zip(rh).zip(ih) {
            let (ar, ai, br, bi) = (*a as f64, *b as f64, *c as f64, *d as f64);
            p0 += ar * ar + ai * ai;
            p1 += br * br + bi * bi;
            re10 += ar * br + ai * bi; // Re(conj(a)·b)
            im10 += ar * bi - ai * br; // Im(conj(a)·b)
        }
        [p0, p1, re10, im10]
    })
}


pub fn top_states(re: &[f32], im: &[f32], k: usize) -> Vec<BasisEntry> {
    if k == 0 {
        return vec![];
    }
    // Cada trozo conserva sus k mejores; luego se mezclan.
    let merge = |mut a: Vec<(f32, usize)>, b: Vec<(f32, usize)>| {
        a.extend(b);
        a.sort_unstable_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
        a.truncate(k);
        a
    };
    let best = re
        .par_chunks(CHUNK)
        .zip(im.par_chunks(CHUNK))
        .enumerate()
        .map(|(ci, (r, i))| {
            let mut local: Vec<(f32, usize)> = Vec::with_capacity(k + 1);
            let mut floor = 1e-9f32;
            for j in 0..r.len() {
                let p = r[j] * r[j] + i[j] * i[j];
                if p > floor {
                    local.push((p, ci * CHUNK + j));
                    if local.len() > 4 * k {
                        local.sort_unstable_by(|x, y| y.0.total_cmp(&x.0));
                        local.truncate(k);
                        floor = local[k - 1].0;
                    }
                }
            }
            local.sort_unstable_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
            local.truncate(k);
            local
        })
        .reduce(Vec::new, merge);
    best.into_iter()
        .map(|(p, idx)| BasisEntry { index: idx as u64, prob: p, phase: im[idx].atan2(re[idx]) })
        .collect()
}


/// Puntero compartible entre hilos para kernels cuyos accesos son disjuntos
/// **por construcción aritmética** (no expresable con `split_at_mut`).
#[derive(Clone, Copy)]
pub struct DisjointPtr<T>(*mut T);
// SAFETY: quien lo usa garantiza que hilos distintos tocan índices distintos.
unsafe impl<T> Send for DisjointPtr<T> {}
unsafe impl<T> Sync for DisjointPtr<T> {}
impl<T> DisjointPtr<T> {
    pub fn new(slice: &mut [T]) -> Self {
        DisjointPtr(slice.as_mut_ptr())
    }
    /// # Safety
    /// `i` debe estar en rango y ningún otro hilo puede acceder a `i` a la vez.
    #[inline]
    pub unsafe fn at(&self, i: usize) -> *mut T {
        self.0.add(i)
    }
}

/// Inserta un bit 0 en cada posición de `sorted` (ascendente): convierte el
/// número de grupo `g` en el índice base cuyos qubits activos valen 0.
#[inline]
pub fn insert_zero_bits(mut g: usize, sorted: &[usize]) -> usize {
    for &q in sorted {
        let low = g & ((1usize << q) - 1);
        g = ((g >> q) << (q + 1)) | low;
    }
    g
}

/// Unitaria densa de `k ≤ 4` qubits arbitrarios en **un solo barrido**.
///
/// Indexación plana 1D puramente bitwise: el grupo `g` reúne las `2^k`
/// amplitudes `base(g) | offs[j]`, se multiplican por la matriz y se
/// escriben de vuelta. No hay `reshape` ni vistas multidimensionales.
pub fn gatek(re: &mut [f32], im: &mut [f32], qubits: &[u32], m: &[C64], par: bool) {
    let k = qubits.len();
    assert!((1..=4).contains(&k), "gatek soporta de 1 a 4 qubits");
    let dim = 1usize << k;
    let n = re.len();
    let mut sorted: Vec<usize> = qubits.iter().map(|&q| q as usize).collect();
    sorted.sort_unstable();
    let mut offs = [0usize; 16];
    for (j, off) in offs.iter_mut().enumerate().take(dim) {
        *off = qubits.iter().enumerate().fold(0, |a, (b, &q)| a | ((j >> b) & 1) << q);
    }
    let (pr, pi) = (DisjointPtr::new(re), DisjointPtr::new(im));
    let (mr, mi): (Vec<f32>, Vec<f32>) = m.iter().map(|c| (c.re as f32, c.im as f32)).unzip();
    let body = |g: usize| {
        let base = insert_zero_bits(g, &sorted);
        let (mut vr, mut vi) = ([0f32; 16], [0f32; 16]);
        // SAFETY: `base` tiene ceros en los qubits activos y `offs[j]` sólo
        // enciende esos bits, así que los conjuntos {base(g) | offs[j]} de
        // grupos distintos son disjuntos y todos < n = 2^(bits de g + k).
        unsafe {
            for j in 0..dim {
                vr[j] = *pr.at(base | offs[j]);
                vi[j] = *pi.at(base | offs[j]);
            }
            for row in 0..dim {
                let (a, b) = (&mr[row * dim..(row + 1) * dim], &mi[row * dim..(row + 1) * dim]);
                let (mut sr, mut si) = (0f32, 0f32);
                for col in 0..dim {
                    sr += a[col] * vr[col] - b[col] * vi[col];
                    si += a[col] * vi[col] + b[col] * vr[col];
                }
                *pr.at(base | offs[row]) = sr;
                *pi.at(base | offs[row]) = si;
            }
        }
    };
    if par && n > SEQ_MAX {
        (0..n >> k).into_par_iter().with_min_len(2048).for_each(body);
    } else {
        (0..n >> k).for_each(body);
    }
}

pub fn mask_of(qubits: &[u32]) -> usize {
    qubits.iter().fold(0usize, |m, &q| m | (1usize << q))
}

/// ¿Es una unitaria que estos kernels saben aplicar sobre un par de slices?
pub fn is_slice_unitary(op: &OpKind) -> bool {
    matches!(op, OpKind::Gate { .. } | OpKind::Gate2 { .. } | OpKind::GateK { .. } | OpKind::Swap { .. })
}

/// Mayor índice de qubit que toca la op (controles incluidos).
pub fn max_qubit(op: &OpKind) -> u32 {
    match op {
        OpKind::Gate { target, controls, .. } => controls.iter().copied().fold(*target, u32::max),
        OpKind::Gate2 { a, b, .. } => *a.max(b),
        OpKind::GateK { qubits, .. } => qubits.iter().copied().max().unwrap_or(0),
        OpKind::Swap { a, b, controls } => controls.iter().copied().fold(*a.max(b), u32::max),
        _ => u32::MAX,
    }
}

/// Aplica una unitaria del bytecode sobre `(re, im)`. Con `par = false` corre
/// en el hilo actual: es lo que usa el cache-blocking sobre un tile.
pub fn apply_unitary(re: &mut [f32], im: &mut [f32], op: &OpKind, par: bool) {
    match op {
        OpKind::Gate { m, target, controls, .. } => gate1(re, im, m, *target as usize, mask_of(controls), par),
        OpKind::Gate2 { a, b, m } => gate2(re, im, *a as usize, *b as usize, m, par),
        OpKind::GateK { qubits, m } => gatek(re, im, qubits, m, par),
        OpKind::Swap { a, b, controls } => {
            // SWAP = 3 CNOT; cada uno es un intercambio de memoria sobre ¼ del estado.
            let (a, b, c) = (*a as usize, *b as usize, mask_of(controls));
            let x = gate_x();
            gate1(re, im, &x, b, c | 1 << a, par);
            gate1(re, im, &x, a, c | 1 << b, par);
            gate1(re, im, &x, b, c | 1 << a, par);
        }
        _ => unreachable!("apply_unitary: filtrar antes con is_slice_unitary"),
    }
}

/// Proyecta el qubit `q` sobre `outcome` y renormaliza por `1/√p`.
pub fn collapse(re: &mut [f32], im: &mut [f32], q: usize, outcome: u8, p: f64, par: bool) {
    let s = if p > 0.0 { (1.0 / p.sqrt()) as f32 } else { 0.0 };
    drive_pairs(re, im, q, par, |_, rl, il, rh, ih| {
        let (keep_r, keep_i, kill_r, kill_i) = if outcome == 0 { (rl, il, rh, ih) } else { (rh, ih, rl, il) };
        keep_r.iter_mut().for_each(|v| *v *= s);
        keep_i.iter_mut().for_each(|v| *v *= s);
        kill_r.fill(0.0);
        kill_i.fill(0.0);
    });
}

/// Sortea índices de la base con probabilidad `|ψ_i|²`, uno por cada número de
/// `draws` (uniformes en [0, 1) y ordenados de menor a mayor).
///
/// Es la inversa de la distribución acumulada, hecha en dos niveles para no
/// recorrer el estado en serie: primero se suma cada bloque en paralelo, y
/// después cada sorteo sólo camina dentro del bloque que le toca. Como los
/// sorteos vienen ordenados, todo es una única pasada hacia adelante.
pub fn sample_sorted(re: &[f32], im: &[f32], draws: &[f64]) -> Vec<u64> {
    const BLOCK: usize = 1 << 14;
    let prob = |i: usize| (re[i] as f64).powi(2) + (im[i] as f64).powi(2);
    let sums: Vec<f64> = re.par_chunks(BLOCK).zip(im.par_chunks(BLOCK)).map(|(r, i)| r.iter().zip(i).map(|(a, b)| (*a as f64).powi(2) + (*b as f64).powi(2)).sum()).collect();
    let total: f64 = sums.iter().sum();
    let mut out = Vec::with_capacity(draws.len());
    // `before`: probabilidad acumulada antes del bloque; `inside`: dentro de él, antes de `at`.
    let (mut block, mut before, mut at, mut inside) = (0usize, 0.0f64, 0usize, 0.0f64);
    for &u in draws {
        let target = u * total;
        while block + 1 < sums.len() && before + sums[block] <= target {
            before += sums[block];
            block += 1;
            at = 0;
            inside = 0.0;
        }
        let (base, len) = (block * BLOCK, BLOCK.min(re.len() - block * BLOCK));
        while at + 1 < len && before + inside + prob(base + at) <= target {
            inside += prob(base + at);
            at += 1;
        }
        out.push((base + at) as u64);
    }
    out
}
