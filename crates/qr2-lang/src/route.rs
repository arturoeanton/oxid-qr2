//! Where each qubit of a program sits on a chip, and which `swap`s bring
//! together the ones that must meet.
//!
//! A chip only joins some pairs of qubits. First, the pairs that the program
//! needs are looked for in the chip as they are ([`embed`]): when they fit, no
//! `swap` is needed. Otherwise the circuit is routed as SABRE does (Li, Ding
//! and Xie, 2019): the gates that can run are run, and when none can, the `swap`
//! that leaves the next gates closest is added. Routing the circuit forwards and
//! backwards a few times finds a good place to start. Many starts are tried,
//! always the same ones, so a program always translates in the same way.

use crate::isa::{Calibration, Target, UNUSABLE};
use crate::watch::{Stage, Watch};
use crate::{OpKind, Program};
use std::collections::BTreeMap;

/// What one layer of two-qubit gates costs an idle qubit, next to the error of
/// a gate: some 70 ns against a coherence time of around 200 µs.
const IDLE: f64 = 0.00035;
/// The error taken for a coupling or a readout without calibration.
const CZ: f64 = 0.003;
const READOUT: f64 = 0.01;
/// Gates ahead of the ones that wait, for the look-ahead.
const AHEAD: usize = 20;
const NOWHERE: u32 = u32::MAX;

/// The part of the chip that works: its largest connected piece.
pub(crate) struct Chip {
    adj: Vec<Vec<u32>>,
    /// Error of each coupling, and distance between any two qubits (`n × n`).
    error: Vec<f32>,
    dist: Vec<f32>,
    readout: Vec<f64>,
    /// The qubits of that piece.
    alive: Vec<u32>,
    n: usize,
}

impl Chip {
    pub fn new(target: &Target, cal: Option<&Calibration>) -> Chip {
        let n = target.n_qubits;
        let readout: Vec<f64> = (0..n as u32).map(|q| cal.and_then(|c| c.readout(q)).unwrap_or(READOUT)).collect();
        let mut adj = vec![Vec::new(); n];
        let mut error = vec![1.0f32; n * n];
        for &(a, b) in &target.edges {
            let (ua, ub) = (a as usize, b as usize);
            let e = cal.and_then(|c| c.cz(a, b)).unwrap_or(CZ);
            if ua >= n || ub >= n || ua == ub || e >= UNUSABLE || readout[ua] >= UNUSABLE || readout[ub] >= UNUSABLE || adj[ua].contains(&b) {
                continue;
            }
            adj[ua].push(b);
            adj[ub].push(a);
            error[ua * n + ub] = e as f32;
            error[ub * n + ua] = e as f32;
        }
        let mut piece = vec![usize::MAX; n];
        let mut alive: Vec<u32> = Vec::new();
        for start in 0..n {
            if piece[start] != usize::MAX || readout[start] >= UNUSABLE {
                continue;
            }
            piece[start] = start;
            let mut found = vec![start as u32];
            let mut k = 0;
            while k < found.len() {
                for &q in &adj[found[k] as usize] {
                    if piece[q as usize] == usize::MAX {
                        piece[q as usize] = start;
                        found.push(q);
                    }
                }
                k += 1;
            }
            if found.len() > alive.len() {
                alive = found;
            }
        }
        // A step through a bad coupling counts as a little more than one.
        let mut known: Vec<f32> = alive.iter().flat_map(|&a| adj[a as usize].iter().map(move |&b| (a, b))).map(|(a, b)| error[a as usize * n + b as usize]).collect();
        known.sort_by(f32::total_cmp);
        let median = known.get(known.len() / 2).copied().unwrap_or(CZ as f32).max(1e-6);
        let mut dist = vec![f32::INFINITY; n * n];
        for &s in &alive {
            let row = &mut dist[s as usize * n..(s as usize + 1) * n];
            row[s as usize] = 0.0;
            let mut queue = std::collections::VecDeque::from([s]);
            while let Some(a) = queue.pop_front() {
                for &b in &adj[a as usize] {
                    let step = 1.0 + 0.1 * (error[a as usize * n + b as usize] / median - 1.0).clamp(0.0, 5.0);
                    if row[a as usize] + step < row[b as usize] - 1e-6 {
                        row[b as usize] = row[a as usize] + step;
                        queue.push_back(b);
                    }
                }
            }
        }
        alive.sort_unstable();
        Chip { adj, error, dist, readout, alive, n }
    }

    pub fn size(&self) -> usize {
        self.alive.len()
    }
    fn joined(&self, a: u32, b: u32) -> bool {
        self.adj[a as usize].contains(&b)
    }
    fn dist(&self, a: u32, b: u32) -> f32 {
        self.dist[a as usize * self.n + b as usize]
    }
    /// Error of the `cz` between two neighbours.
    pub fn error(&self, a: u32, b: u32) -> f64 {
        self.error[a as usize * self.n + b as usize] as f64
    }
    pub fn readout(&self, q: u32) -> f64 {
        self.readout[q as usize]
    }
}

/// How likely something is to fail, roughly: the errors of `gates` (pairs with
/// how many each has) and readouts, and the wait of `qubits` during `layers`.
pub(crate) fn failure(chip: &Chip, gates: impl Iterator<Item = (u32, u32, usize)>, reads: impl Iterator<Item = u32>, qubits: usize, layers: usize) -> f64 {
    let lost = |e: f64| -(1.0 - e.min(0.99)).ln();
    gates.map(|(a, b, k)| k as f64 * lost(chip.error(a, b))).sum::<f64>() + reads.map(|q| lost(chip.readout(q))).sum::<f64>() + IDLE * (qubits * layers) as f64 / 2.0
}

/// One thing to write, in order.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    /// Operation number `k` of the program.
    Op(u32),
    /// Swap what two neighbouring physical qubits hold.
    Swap(u32, u32),
}

/// A placement and what to do from it.
pub(crate) struct Plan {
    /// Physical qubit where each wire starts.
    pub layout: Vec<u32>,
    pub steps: Vec<Step>,
}

/// Wires of every operation: `(target, control)`. An explicit `swap` only
/// renames, so from there on its two qubits are on each other's wires.
/// Also returns the wire of each qubit at the end.
pub(crate) fn wires(program: &Program) -> (Vec<(u32, u32)>, Vec<usize>) {
    let mut wire: Vec<usize> = (0..program.n_qubits).collect();
    let of = program.ops.iter().map(|op| match &op.kind {
        OpKind::Gate { target, controls, .. } => (wire[*target as usize] as u32, controls.first().map_or(NOWHERE, |c| wire[*c as usize] as u32)),
        OpKind::Measure { q, .. } => (wire[*q as usize] as u32, NOWHERE),
        OpKind::Swap { a, b, controls } if controls.is_empty() => {
            wire.swap(*a as usize, *b as usize);
            (NOWHERE, NOWHERE)
        }
        _ => (NOWHERE, NOWHERE),
    }).collect();
    (of, wire)
}

/// Gates that run together: consecutive ones on the same pair of wires, with
/// the one-qubit operations around them.
struct Node {
    a: u32,
    b: u32,
    ops: Vec<u32>,
    gates: usize,
    before: Vec<u32>,
    after: Vec<u32>,
}

/// The program as what the router needs: pairs that meet, and what waits for what.
pub(crate) struct Circuit {
    n: usize,
    nodes: Vec<Node>,
    /// Operations on wires that meet nobody (or, in a program that decides, the last ones).
    loose: Vec<u32>,
    measured: Vec<bool>,
}

impl Circuit {
    pub fn new(program: &Program) -> Circuit {
        let (of, _) = wires(program);
        let n = program.n_qubits;
        // With decisions, everything stays in the order it was written.
        let mut written = vec![false; program.n_clbits];
        let ordered = program.ops.iter().any(|o| {
            let twice = matches!(o.kind, OpKind::Measure { c, .. } if std::mem::replace(&mut written[c as usize], true));
            twice || o.cond.is_some() || o.is_classical()
        });
        let mut nodes: Vec<Node> = Vec::new();
        let mut last: Vec<Option<u32>> = vec![None; n];
        let mut waiting: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut measured = vec![false; n];
        let mut since: Vec<u32> = Vec::new();
        for (k, op) in program.ops.iter().enumerate() {
            let (t, c) = of[k];
            let k = k as u32;
            if matches!(op.kind, OpKind::Measure { .. }) {
                measured[t as usize] = true;
            }
            if ordered {
                since.push(k);
                if c != NOWHERE {
                    let at = nodes.len() as u32;
                    let before = if at > 0 { vec![at - 1] } else { Vec::new() };
                    nodes.push(Node { a: t, b: c, ops: std::mem::take(&mut since), gates: 1, before, after: Vec::new() });
                }
            } else if c != NOWHERE {
                let (la, lb) = (last[t as usize], last[c as usize]);
                if la.is_some() && la == lb {
                    let node = &mut nodes[la.unwrap() as usize];
                    node.ops.push(k);
                    node.gates += 1;
                    continue;
                }
                let mut ops = std::mem::take(&mut waiting[t as usize]);
                ops.append(&mut waiting[c as usize]);
                ops.sort_unstable();
                ops.push(k);
                let at = nodes.len() as u32;
                nodes.push(Node { a: t, b: c, ops, gates: 1, before: la.into_iter().chain(lb).collect(), after: Vec::new() });
                last[t as usize] = Some(at);
                last[c as usize] = Some(at);
            } else if t != NOWHERE {
                match last[t as usize] {
                    Some(at) => nodes[at as usize].ops.push(k),
                    None => waiting[t as usize].push(k),
                }
            }
        }
        for k in 0..nodes.len() {
            for p in nodes[k].before.clone() {
                nodes[p as usize].after.push(k as u32);
            }
        }
        let mut loose = if ordered { since } else { waiting.concat() };
        loose.sort_unstable();
        Circuit { n, nodes, loose, measured }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// The pairs that meet, with how many gates each has.
    fn pairs(&self) -> BTreeMap<(u32, u32), usize> {
        let mut out = BTreeMap::new();
        for node in &self.nodes {
            *out.entry((node.a.min(node.b), node.a.max(node.b))).or_insert(0) += node.gates;
        }
        out
    }
}

/// Finds places for `n` things so that every pair of `pairs` is a coupling of
/// the chip, with the least error (each pair counts as many times as it is
/// used). A search with pruning and a limit of steps: `None` does not prove
/// that there is none.
fn embed(chip: &Chip, n: usize, pairs: &BTreeMap<(u32, u32), usize>, reads: &[bool], budget: usize) -> Option<Vec<u32>> {
    if n > chip.size() {
        return None;
    }
    let mut adj: Vec<Vec<(u32, f64)>> = vec![Vec::new(); n];
    for (&(a, b), &k) in pairs {
        adj[a as usize].push((b, k as f64));
        adj[b as usize].push((a, k as f64));
    }
    let widest = chip.alive.iter().map(|&q| chip.adj[q as usize].len()).max().unwrap_or(0);
    if adj.iter().any(|v| v.len() > widest) {
        return None;
    }
    // Each one after some neighbour of its own, starting from the busiest; the ones alone at the end.
    let mut order: Vec<u32> = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    while order.len() < n {
        let next = (0..n).filter(|v| !seen[*v]).max_by_key(|&v| (adj[v].iter().filter(|(u, _)| seen[*u as usize]).count(), adj[v].len(), std::cmp::Reverse(v)))?;
        seen[next] = true;
        order.push(next as u32);
    }
    struct Search<'a> {
        chip: &'a Chip,
        adj: &'a [Vec<(u32, f64)>],
        reads: &'a [bool],
        order: &'a [u32],
        place: Vec<u32>,
        used: Vec<bool>,
        best: Option<(f64, Vec<u32>)>,
        budget: usize,
    }
    impl Search<'_> {
        fn cost(&self, v: usize, q: u32) -> Option<f64> {
            let mut cost = if self.reads[v] { self.chip.readout(q) } else { 0.0 };
            let mut degree = 0;
            for &(u, k) in &self.adj[v] {
                let at = self.place[u as usize];
                if at == NOWHERE {
                    degree += 1;
                } else if self.chip.joined(at, q) {
                    cost += k * self.chip.error(at, q);
                } else {
                    return None;
                }
            }
            // Room left for the neighbours that are still to come.
            (self.chip.adj[q as usize].iter().filter(|x| !self.used[**x as usize]).count() >= degree).then_some(cost)
        }
        fn go(&mut self, k: usize, cost: f64) {
            if self.best.as_ref().is_some_and(|(b, _)| cost >= *b) {
                return;
            }
            if k == self.order.len() {
                self.best = Some((cost, self.place.clone()));
                return;
            }
            if self.budget == 0 {
                return;
            }
            self.budget -= 1;
            let v = self.order[k] as usize;
            let anchor = self.adj[v].iter().map(|(u, _)| self.place[*u as usize]).find(|p| *p != NOWHERE);
            let mut options: Vec<(f64, u32)> = anchor.map_or(&self.chip.alive, |p| &self.chip.adj[p as usize]).iter().filter(|q| !self.used[**q as usize]).filter_map(|&q| self.cost(v, q).map(|c| (c, q))).collect();
            options.sort_by(|x, y| x.0.total_cmp(&y.0));
            if self.adj[v].is_empty() {
                options.truncate(1); // alone: the best that is left will do
            }
            for (c, q) in options {
                self.used[q as usize] = true;
                self.place[v] = q;
                self.go(k + 1, cost + c);
                self.place[v] = NOWHERE;
                self.used[q as usize] = false;
            }
        }
    }
    if n == 0 {
        return Some(Vec::new());
    }
    let mut search = Search { chip, adj: &adj, reads, order: &order, place: vec![NOWHERE; n], used: vec![false; chip.n], best: None, budget: 0 };
    let first = order[0] as usize;
    // The same number of steps from every place, so that no part of the chip is left out.
    for &q in &chip.alive {
        search.budget = (budget / chip.alive.len()).max(n + 1);
        if let Some(c) = search.cost(first, q) {
            search.used[q as usize] = true;
            search.place[first] = q;
            search.go(1, c);
            search.place[first] = NOWHERE;
            search.used[q as usize] = false;
        }
    }
    search.best.map(|b| b.1)
}

/// Small deterministic random numbers (xorshift).
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }
}

/// How the look-ahead weighs what it sees; every start uses one.
#[derive(Clone, Copy)]
struct Taste {
    /// Weight of the gates that come later, next to the ones that wait.
    ahead: f32,
    /// How much cheaper a swap is when it shares a `cz` with the gate before it.
    share: f32,
}

struct Routed {
    steps: Vec<Step>,
    end: Vec<u32>,
}

/// Swaps what neighbours `p` and `q` hold.
fn exchange(p: u32, q: u32, at: &mut [u32], holds: &mut [u32], partner: &mut [u32], steps: Option<&mut Vec<Step>>) {
    if let Some(steps) = steps {
        steps.push(Step::Swap(p, q));
    }
    let (x, y) = (holds[p as usize], holds[q as usize]);
    holds[p as usize] = y;
    holds[q as usize] = x;
    if x != NOWHERE {
        at[x as usize] = q;
    }
    if y != NOWHERE {
        at[y as usize] = p;
    }
    partner[p as usize] = q;
    partner[q as usize] = p;
}

/// Routes the circuit from `layout`, forwards or `backwards`. Steps are only kept when asked for.
fn route(circuit: &Circuit, chip: &Chip, layout: &[u32], backwards: bool, keep: bool, taste: Taste, dice: &mut Dice, watch: &Watch) -> Routed {
    let nodes = &circuit.nodes;
    let (before, after): (fn(&Node) -> &Vec<u32>, fn(&Node) -> &Vec<u32>) = if backwards { (|n| &n.after, |n| &n.before) } else { (|n| &n.before, |n| &n.after) };
    let mut missing: Vec<u32> = nodes.iter().map(|n| before(n).len() as u32).collect();
    let mut at = layout.to_vec();
    let mut holds = vec![NOWHERE; chip.n];
    for (w, &q) in at.iter().enumerate() {
        holds[q as usize] = w as u32;
    }
    let mut steps = Vec::new();
    let mut front: Vec<u32> = (0..nodes.len() as u32).filter(|k| missing[*k as usize] == 0).collect();
    // The last coupling used by each qubit: a swap right there shares a `cz`.
    let mut partner = vec![NOWHERE; chip.n];
    let mut decay = vec![1.0f32; chip.n];
    let (mut stuck, mut rounds) = (0usize, 0usize);
    let mut ahead: Vec<u32> = Vec::new();
    let (mut near, mut far) = (Vec::new(), Vec::new());
    let mut mark = vec![0u32; nodes.len()];
    let mut stamp = 0u32;
    let mut turns = 0usize;
    while !front.is_empty() {
        turns += 1;
        // Stopped: what is returned is not used.
        if turns % 256 == 0 && watch.stopped() {
            break;
        }
        let mut ran = false;
        let mut k = 0;
        while k < front.len() {
            let node = &nodes[front[k] as usize];
            let (p, q) = (at[node.a as usize], at[node.b as usize]);
            if !chip.joined(p, q) {
                k += 1;
                continue;
            }
            ran = true;
            if keep {
                steps.extend(node.ops.iter().map(|o| Step::Op(*o)));
            }
            partner[p as usize] = q;
            partner[q as usize] = p;
            front.swap_remove(k);
            for &next in after(node) {
                missing[next as usize] -= 1;
                if missing[next as usize] == 0 {
                    front.push(next);
                }
            }
            k = 0;
        }
        if front.is_empty() {
            break;
        }
        if ran {
            stuck = 0;
            decay.iter_mut().for_each(|d| *d = 1.0);
            ahead.clear();
            stamp += 1;
            let mut queue: std::collections::VecDeque<u32> = front.iter().copied().collect();
            'look: while let Some(k) = queue.pop_front() {
                for &next in after(&nodes[k as usize]) {
                    if mark[next as usize] != stamp {
                        mark[next as usize] = stamp;
                        ahead.push(next);
                        queue.push_back(next);
                        if ahead.len() >= AHEAD {
                            break 'look;
                        }
                    }
                }
            }
        }
        stuck += 1;
        if stuck > 3 * chip.n {
            // Going round in circles: the first one that waits goes straight there.
            let node = &nodes[front[0] as usize];
            while !chip.joined(at[node.a as usize], at[node.b as usize]) {
                let (p, goal) = (at[node.a as usize], at[node.b as usize]);
                let q = *chip.adj[p as usize].iter().min_by(|x, y| (chip.dist(p, **x) + chip.dist(**x, goal)).total_cmp(&(chip.dist(p, **y) + chip.dist(**y, goal)))).expect("the piece is connected");
                exchange(p, q, &mut at, &mut holds, &mut partner, keep.then_some(&mut steps));
            }
            continue;
        }
        let mut best = (f32::INFINITY, 0u32, 0u32);
        let mut ties = 1;
        // Where the pairs in sight are now, and how far apart: a swap changes few of them.
        let place = |list: &[u32], out: &mut Vec<(u32, u32, f32)>| {
            out.clear();
            out.extend(list.iter().map(|k| {
                let node = &nodes[*k as usize];
                let (x, y) = (at[node.a as usize], at[node.b as usize]);
                (x, y, chip.dist(x, y))
            }));
        };
        place(&front, &mut near);
        place(&ahead, &mut far);
        for &k in &front {
            let node = &nodes[k as usize];
            for p in [at[node.a as usize], at[node.b as usize]] {
                for &q in &chip.adj[p as usize] {
                    let moved = |x: u32| if x == p { q } else if x == q { p } else { x };
                    let total = |list: &[(u32, u32, f32)]| list.iter().map(|&(x, y, d)| {
                        let still = (x != p) & (x != q) & (y != p) & (y != q);
                        if still { d } else { chip.dist(moved(x), moved(y)) }
                    }).sum::<f32>() / list.len().max(1) as f32;
                    let mut score = (total(&near) + taste.ahead * total(&far)) * decay[p as usize].max(decay[q as usize]);
                    score += 0.2 * chip.error(p, q).min(0.1) as f32;
                    if partner[p as usize] == q && partner[q as usize] == p {
                        score -= taste.share / front.len() as f32;
                    }
                    if score < best.0 - 1e-5 {
                        best = (score, p, q);
                        ties = 1;
                    } else if score < best.0 + 1e-5 {
                        ties += 1;
                        if dice.roll(ties) == 0 {
                            best = (score, p, q);
                        }
                    }
                }
            }
        }
        let (_, p, q) = best;
        exchange(p, q, &mut at, &mut holds, &mut partner, keep.then_some(&mut steps));
        rounds += 1;
        decay[p as usize] += 0.001;
        decay[q as usize] += 0.001;
        if rounds % 5 == 0 {
            decay.iter_mut().for_each(|d| *d = 1.0);
        }
    }
    if keep {
        steps.extend(circuit.loose.iter().map(|o| Step::Op(*o)));
    }
    Routed { steps, end: at }
}

/// A first placement: the busiest wire at `start`, and the others one by one
/// where they are closest to the ones they meet.
fn first_layout(circuit: &Circuit, pairs: &BTreeMap<(u32, u32), usize>, chip: &Chip, start: u32) -> Vec<u32> {
    let n = circuit.n;
    let mut w = vec![Vec::new(); n];
    for (&(a, b), &k) in pairs {
        w[a as usize].push((b as usize, k as f32));
        w[b as usize].push((a as usize, k as f32));
    }
    let mut place = vec![NOWHERE; n];
    let mut free = chip.alive.clone();
    let mut tied = vec![0.0f32; n];
    let mut q = start;
    let mut v = (0..n).max_by(|a, b| w[*a].iter().map(|x| x.1).sum::<f32>().total_cmp(&w[*b].iter().map(|x| x.1).sum::<f32>())).unwrap_or(0);
    for step in 0..n {
        if step > 0 {
            v = (0..n).filter(|v| place[*v] == NOWHERE).max_by(|a, b| tied[*a].total_cmp(&tied[*b]).then(b.cmp(a))).expect("one is left");
            let cost = |q: u32| w[v].iter().filter(|(u, _)| place[*u] != NOWHERE).map(|(u, k)| k * chip.dist(q, place[*u])).sum::<f32>() + 0.01 * chip.dist(q, start) + chip.readout(q) as f32;
            q = *free.iter().min_by(|a, b| cost(**a).total_cmp(&cost(**b))).expect("the program fits");
        }
        place[v] = q;
        free.retain(|x| *x != q);
        for &(u, k) in &w[v] {
            tied[u] += k;
        }
    }
    place
}

/// How bad a plan looks, without writing it: errors of its gates (a swap is
/// three, or one when it shares a `cz`), readouts and waiting.
fn weigh(circuit: &Circuit, chip: &Chip, plan: &Plan, of: &[(u32, u32)]) -> f64 {
    let mut at = plan.layout.clone();
    let mut holds = vec![NOWHERE; chip.n];
    for (w, &q) in at.iter().enumerate() {
        holds[q as usize] = w as u32;
    }
    let mut gates: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    let mut partner = vec![NOWHERE; chip.n];
    let mut layer = vec![0usize; chip.n];
    let mut run = |p: u32, q: u32, k: usize| {
        *gates.entry((p, q)).or_insert(0) += k;
        let l = layer[p as usize].max(layer[q as usize]) + k;
        layer[p as usize] = l;
        layer[q as usize] = l;
    };
    for step in &plan.steps {
        match *step {
            Step::Op(k) => {
                let (t, c) = of[k as usize];
                if c != NOWHERE {
                    let (p, q) = (at[t as usize], at[c as usize]);
                    run(p, q, 1);
                    partner[p as usize] = q;
                    partner[q as usize] = p;
                }
            }
            Step::Swap(p, q) => {
                let shared = partner[p as usize] == q && partner[q as usize] == p;
                run(p, q, if shared { 1 } else { 3 });
                exchange(p, q, &mut at, &mut holds, &mut partner, None);
            }
        }
    }
    let reads = (0..circuit.n).filter(|w| circuit.measured[*w]).map(|w| at[w]);
    let layers = layer.iter().copied().max().unwrap_or(0);
    failure(chip, gates.iter().map(|(&(a, b), &k)| (a, b, k)), reads, circuit.n, layers)
}

/// The same plan on other qubits of the chip that are joined in the same way and fail less.
fn move_to_better(circuit: &Circuit, chip: &Chip, plan: Plan, of: &[(u32, u32)]) -> Plan {
    let mut used: Vec<u32> = plan.layout.clone();
    let mut at = plan.layout.clone();
    let mut pairs: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for step in &plan.steps {
        let (p, q, k) = match *step {
            Step::Op(k) if of[k as usize].1 != NOWHERE => (at[of[k as usize].0 as usize], at[of[k as usize].1 as usize], 1),
            Step::Op(_) => continue,
            Step::Swap(p, q) => {
                for x in at.iter_mut() {
                    *x = if *x == p { q } else if *x == q { p } else { *x };
                }
                used.extend([p, q]);
                (p, q, 3)
            }
        };
        *pairs.entry((p.min(q), p.max(q))).or_insert(0) += k;
    }
    used.sort_unstable();
    used.dedup();
    let index = |q: u32| used.binary_search(&q).expect("it is used") as u32;
    let mut reads = vec![false; used.len()];
    for w in (0..circuit.n).filter(|w| circuit.measured[*w]) {
        reads[index(at[w]) as usize] = true;
    }
    let small = pairs.iter().map(|(&(a, b), &k)| ((index(a), index(b)), k)).collect();
    let Some(place) = embed(chip, used.len(), &small, &reads, 150_000) else { return plan };
    let to = |q: u32| place[index(q) as usize];
    Plan {
        layout: plan.layout.iter().map(|q| to(*q)).collect(),
        steps: plan.steps.iter().map(|s| match *s {
            Step::Swap(p, q) => Step::Swap(to(p), to(q)),
            op => op,
        }).collect(),
    }
}

/// `f(0), f(1)…` on every core, in order.
pub(crate) fn side_by_side<T: Send>(count: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(count);
    if workers < 2 {
        return (0..count).map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done: Vec<(usize, T)> = std::thread::scope(|s| {
        let all: Vec<_> = (0..workers).map(|_| s.spawn(|| {
            let mut mine = Vec::new();
            loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if k >= count {
                    return mine;
                }
                mine.push((k, f(k)));
            }
        })).collect();
        all.into_iter().flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    done.sort_by_key(|d| d.0);
    done.into_iter().map(|d| d.1).collect()
}

/// The best few plans for the program, the most promising first. Empty when it
/// does not fit on the part of the chip that works.
pub(crate) fn plans(program: &Program, circuit: &Circuit, chip: &Chip, keep: usize, watch: &Watch) -> Vec<Plan> {
    let n = circuit.n;
    if n == 0 || n > chip.size() {
        return Vec::new();
    }
    let (of, _) = wires(program);
    let pairs = circuit.pairs();
    if let Some(layout) = embed(chip, n, &pairs, &circuit.measured, 300_000) {
        let steps = circuit.nodes.iter().flat_map(|node| &node.ops).chain(&circuit.loose).map(|o| Step::Op(*o)).collect();
        return vec![Plan { layout, steps }];
    }
    // The work grows with the program: a large one gets fewer starts.
    let starts = (1_000_000 / circuit.len().max(1)).clamp(2, 150);
    watch.begin(Stage::Placing, starts as u64, 0);
    let mut found: Vec<(f64, Plan)> = side_by_side(starts, |k| {
        // Each start has its own dice: the result does not depend on the threads.
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15u64.wrapping_mul(2 * k as u64 + 1));
        let taste = Taste { ahead: [0.5, 0.8, 0.3][k % 3], share: [0.0, 0.5][k % 2] };
        let start = chip.alive[dice.roll(chip.alive.len())];
        let mut layout = first_layout(circuit, &pairs, chip, start);
        for _ in 0..2 {
            layout = route(circuit, chip, &layout, false, false, taste, &mut dice, watch).end;
            layout = route(circuit, chip, &layout, true, false, taste, &mut dice, watch).end;
        }
        let steps = route(circuit, chip, &layout, false, true, taste, &mut dice, watch).steps;
        let plan = Plan { layout, steps };
        if watch.stopped() {
            return None;
        }
        watch.finish_one();
        Some((weigh(circuit, chip, &plan, &of), plan))
    }).into_iter().flatten().collect();
    if watch.stopped() {
        return Vec::new();
    }
    found.sort_by(|x, y| x.0.total_cmp(&y.0));
    found.truncate(keep);
    found.into_iter().map(|(_, plan)| move_to_better(circuit, chip, plan, &of)).collect()
}
