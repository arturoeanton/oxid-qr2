//! Fusion at run time, for noisy runs.
//!
//! With noise the compiler must not fuse: every gate is a place where an error
//! may happen. But once a run has drawn its errors, the gates between two of
//! them are plain unitaries, and nothing stops the engine from multiplying
//! them. This is the same idea as the compiler's fusion (`qr2_lang::dag`),
//! limited to blocks of two qubits so that it costs little: it is repeated on
//! every run, because every run has its errors in different places.

use qr2_lang::math::*;
use qr2_lang::OpKind;

/// Below this many qubits a sweep of the state is cheaper than multiplying
/// matrices. Measured on an M4 with random circuits of depth 20 and 1 % of
/// two-qubit error: 0.9× at 4 qubits, 1.1× at 8, 1.4× at 12, 1.6× at 16 to 20.
pub const MIN_QUBITS: usize = 8;

enum Block<'a> {
    /// A gate on its own: it is passed on as it was, with its fast kernel.
    Single(&'a OpKind, Option<Matrix>),
    Fused(Matrix),
    /// Swallowed by a later block.
    Gone,
}

#[derive(Clone, Copy)]
enum Matrix {
    One(u32, Mat2),
    /// Basis index = `bit_a + 2·bit_b`, as in `OpKind::Gate2`.
    Two(u32, u32, Mat4),
}

fn matrix(op: &OpKind) -> Option<Matrix> {
    match op {
        OpKind::Gate { m, target, controls, .. } => match controls[..] {
            [] => Some(Matrix::One(*target, *m)),
            [c] => Some(Matrix::Two(c, *target, mat4_controlled(m, true))),
            _ => None,
        },
        OpKind::Swap { a, b, controls } if controls.is_empty() => Some(Matrix::Two(*a, *b, mat4_swap())),
        OpKind::Gate2 { a, b, m } => Some(Matrix::Two(*a, *b, **m)),
        _ => None,
    }
}

/// Rewrites a list of unitaries as an equivalent one with blocks of up to two qubits.
pub fn fuse(ops: &[&OpKind], n_qubits: usize) -> Vec<OpKind> {
    let mut blocks: Vec<Block> = Vec::with_capacity(ops.len());
    // Last block on each qubit. A block that is the last one on all its qubits
    // can slide to the end of the list without changing the circuit.
    let mut last: Vec<Option<usize>> = vec![None; n_qubits];
    for &op in ops {
        let Some(gate) = matrix(op) else {
            let at = blocks.len();
            blocks.push(Block::Single(op, None));
            // Large gates are a wall on every qubit: simple, and they are rare.
            last.fill(Some(at));
            continue;
        };
        let known = |i: Option<usize>, blocks: &[Block]| {
            i.and_then(|i| match blocks[i] {
                Block::Single(_, m) => m.map(|m| (i, m)),
                Block::Fused(m) => Some((i, m)),
                Block::Gone => None,
            })
        };
        match gate {
            Matrix::One(q, m) => {
                if let Some((i, before)) = known(last[q as usize], &blocks) {
                    blocks[i] = Block::Fused(match before {
                        Matrix::One(_, b) => Matrix::One(q, mat2_mul(&m, &b)),
                        Matrix::Two(a, b, w) => Matrix::Two(a, b, mat4_mul(&mat4_embed_1q(&m, q == b), &w)),
                    });
                    continue;
                }
                last[q as usize] = Some(blocks.len());
            }
            Matrix::Two(a, b, m) => {
                let (on_a, on_b) = (known(last[a as usize], &blocks), known(last[b as usize], &blocks));
                if let (Some((i, Matrix::Two(c, d, w))), Some((j, _))) = (on_a, on_b) {
                    if i == j {
                        // The same pair, perhaps written the other way round.
                        let m = if (c, d) == (a, b) { m } else { mat4_swap_qubits(&m) };
                        blocks[i] = Block::Fused(Matrix::Two(c, d, mat4_mul(&m, &w)));
                        continue;
                    }
                }
                let mut fused = m;
                let mut absorbed = false;
                for (found, is_b) in [(on_a, false), (on_b, true)] {
                    if let Some((i, Matrix::One(_, u))) = found {
                        fused = mat4_mul(&fused, &mat4_embed_1q(&u, is_b));
                        blocks[i] = Block::Gone;
                        absorbed = true;
                    }
                }
                (last[a as usize], last[b as usize]) = (Some(blocks.len()), Some(blocks.len()));
                if absorbed {
                    blocks.push(Block::Fused(Matrix::Two(a, b, fused)));
                    continue;
                }
            }
        }
        blocks.push(Block::Single(op, Some(gate)));
    }
    blocks
        .into_iter()
        .filter_map(|b| match b {
            Block::Single(op, _) => Some(op.clone()),
            Block::Fused(Matrix::One(target, m)) => Some(OpKind::Gate { name: "u", m, target, controls: vec![] }),
            Block::Fused(Matrix::Two(a, b, m)) => Some(OpKind::Gate2 { a, b, m: Box::new(m) }),
            Block::Gone => None,
        })
        .collect()
}
