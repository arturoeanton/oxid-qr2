//! A better order of the qubits for matrix product states.
//!
//! In a matrix product state the qubits form a chain, and a gate on two that are
//! `d` places apart costs `2·d − 1` decompositions: one of them travels to the
//! other and back. The order of the program is seldom the best one, above all in a
//! circuit translated for a chip, whose couplings form a plane and not a line.
//! With repeated runs only the classical bits are seen, so the qubits can be
//! numbered in any order.

use crate::shots::SiteNoise;
use crate::sweep::remap;
use qr2_lang::{OpKind, Program};
use std::collections::BTreeMap;

/// The search takes a time that grows with the square of the qubits. Up to here it
/// is a few milliseconds.
const MOST: usize = 256;

/// The program with its qubits in an order in which gates act on closer ones, with
/// the noise of its operations. `None` if it would hardly change anything.
pub(crate) fn rearranged(program: &Program, sites: &[SiteNoise]) -> Option<(Program, Vec<SiteNoise>)> {
    let place = closer(program)?;
    let to = |q: u32| place[q as usize];
    let mut program = program.clone();
    for op in &mut program.ops {
        op.kind = match &op.kind {
            OpKind::Measure { q, c, reset } => OpKind::Measure { q: to(*q), c: *c, reset: *reset },
            // Neither exists in a program for this backend.
            OpKind::ModMul { .. } | OpKind::Qft { .. } => return None,
            other => remap(other, &to),
        };
        op.noise_on.iter_mut().flatten().for_each(|q| *q = to(*q));
    }
    let mut sites = sites.to_vec();
    sites.iter_mut().flat_map(|s| &mut s.decay).for_each(|(q, _)| *q = to(*q));
    Some((program, sites))
}

/// The new place of each qubit.
fn closer(program: &Program) -> Option<Vec<u32>> {
    let n = program.n_qubits;
    if !(3..=MOST).contains(&n) {
        return None;
    }
    let mut pairs: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    for op in program.ops.iter().filter(|op| op.is_unitary()) {
        let qubits: Vec<usize> = op.wires().map(|q| q as usize).collect();
        for (i, &a) in qubits.iter().enumerate() {
            for &b in &qubits[i + 1..] {
                *pairs.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }
    let mut near: Vec<Vec<(usize, u64)>> = vec![Vec::new(); n];
    for (&(a, b), &times) in &pairs {
        near[a].push((b, times));
        near[b].push((a, times));
    }
    let length = |place: &[usize]| pairs.iter().map(|(&(a, b), times)| place[a].abs_diff(place[b]) as u64 * times).sum::<u64>();
    let own: Vec<usize> = (0..n).collect();
    let before = length(&own);
    // The program's own order, and the best of going out from each qubit in waves
    // (Cuthill-McKee): each of them improved by moving one qubit at a time.
    let waves = (0..n).map(|first| waves(first, &near)).min_by_key(|place| length(place))?;
    let best = [own, waves].into_iter().map(|place| improved(place, &near)).min_by_key(|place| length(place))?;
    (length(&best) * 10 < before * 9).then(|| best.into_iter().map(|p| p as u32).collect())
}

/// The place of each qubit when they are visited in waves from `first`.
fn waves(first: usize, near: &[Vec<(usize, u64)>]) -> Vec<usize> {
    let n = near.len();
    let mut place = vec![usize::MAX; n];
    let mut order = Vec::with_capacity(n);
    for start in std::iter::once(first).chain(0..n) {
        if place[start] != usize::MAX {
            continue;
        }
        let mut at = order.len();
        place[start] = at;
        order.push(start);
        while let Some(&q) = order.get(at) {
            let mut next: Vec<usize> = near[q].iter().map(|(p, _)| *p).filter(|p| place[*p] == usize::MAX).collect();
            next.sort_by_key(|p| near[*p].len());
            for p in next {
                place[p] = order.len();
                order.push(p);
            }
            at += 1;
        }
    }
    place
}

/// Moves qubits one at a time to wherever they make the total shorter, while any does.
fn improved(mut place: Vec<usize>, near: &[Vec<(usize, u64)>]) -> Vec<usize> {
    let n = place.len();
    let mut order = vec![0; n];
    place.iter().enumerate().for_each(|(q, &p)| order[p] = q);
    // What changing the places of the neighbors at `p` and `p + 1` adds to the length.
    let change = |place: &[usize], order: &[usize], p: usize| -> i64 {
        let (left, right) = (order[p], order[p + 1]);
        let side = |q: usize, other: usize, from: usize, to: usize| near[q].iter().filter(|(x, _)| *x != other).map(|(x, times)| (place[*x].abs_diff(to) as i64 - place[*x].abs_diff(from) as i64) * *times as i64).sum::<i64>();
        side(left, right, p, p + 1) + side(right, left, p + 1, p)
    };
    fn exchange(place: &mut [usize], order: &mut [usize], p: usize) {
        order.swap(p, p + 1);
        (place[order[p]], place[order[p + 1]]) = (p, p + 1);
    }
    for _ in 0..30 {
        let mut moved = false;
        for q in 0..n {
            let home = place[q];
            let (mut best, mut target) = (0i64, home);
            // To the end, to the start, and to the best place seen.
            let mut sum = 0;
            for p in home..n - 1 {
                sum += change(&place, &order, p);
                exchange(&mut place, &mut order, p);
                if sum < best {
                    (best, target) = (sum, p + 1);
                }
            }
            for p in (0..n - 1).rev() {
                sum += change(&place, &order, p);
                exchange(&mut place, &mut order, p);
                if sum < best {
                    (best, target) = (sum, p);
                }
            }
            (0..target).for_each(|p| exchange(&mut place, &mut order, p));
            moved |= best < 0;
        }
        if !moved {
            break;
        }
    }
    place
}

#[cfg(test)]
mod tests {
    use super::*;
    use qr2_lang::{compile, CompileOptions};

    fn program(src: &str) -> Program {
        compile(src, &CompileOptions::mps()).unwrap()
    }

    #[test]
    fn a_shuffled_chain_is_found() {
        // Neighbors in the chain are 7 apart in the program (modulo 40).
        let shuffled = program("qreg q[40]; for r in 0..3 { for i in 0..39 { cz q[(7*i)%40], q[(7*(i+1))%40]; h q[(7*i)%40]; } }");
        let place = closer(&shuffled).unwrap();
        for i in 0..39u32 {
            let (a, b) = (place[(7 * i % 40) as usize], place[(7 * (i + 1) % 40) as usize]);
            assert_eq!(a.abs_diff(b), 1);
        }
        let mut seen = place.clone();
        seen.sort_unstable();
        assert_eq!(seen, (0..40).collect::<Vec<u32>>());
    }

    #[test]
    fn a_program_in_order_stays_as_it_is() {
        assert!(closer(&program("qreg q[30]; for i in 0..29 { cz q[i], q[i+1]; h q[i]; }")).is_none());
        assert!(closer(&program("qreg q[30]; h q;")).is_none());
    }
}
