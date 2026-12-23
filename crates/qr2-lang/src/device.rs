//! Rewrites that let a program run on a device that cannot do everything the
//! simulator does. Each one keeps the ideal result: the same registers with the
//! same distribution of values.
//!
//! * [`measure_everything`]: a program that measures nothing gets every qubit
//!   measured at the end, into a new register.
//! * [`unroll`]: the classical part of the program (`if`, `while`, `int`
//!   variables, assignments to bits) is worked out here. Every path that the
//!   measurements can take is followed, each with its own values; what is left
//!   is a list of operations, each one *guarded* by a condition on measured
//!   bits (`op.cond`). Every measurement writes its own hidden bit, and a
//!   [`Readout`] rebuilds the program's bits from them when a result is read.
//!   A `while` is repeated as many times as some path needs, up to a limit.
//! * [`defer`]: the deferred measurement principle. A guard becomes a control:
//!   the measured value is kept in a qubit (the measured one, if nothing touches
//!   it again, or a copy made with a `cx`), the guarded gates are controlled by
//!   it, and it is measured at the end. A `reset` is a copy and a correction.
//!   For devices that run no decisions while the circuit runs.

use crate::ir::{CExpr, Cond, Dest, Flow, Op, OpKind, Program, Reg};
use crate::lower::{lower, ModMulMode};
use crate::math::{gate_x, Mat2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Where one of the program's bits comes from in a result read from the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Zero,
    One,
    /// The value of that hidden bit (one per measurement).
    Hidden(u32),
}

/// One way the program can go: when it applies (an OR of conjunctions of
/// hidden bits, `(bit, value)`) and where each bit of the program comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Branch {
    pub when: Vec<Vec<(u32, bool)>>,
    pub bits: Vec<Source>,
}

/// How the program's bits are rebuilt from the hidden bits the device returns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Readout {
    /// Hidden bits the device returns.
    pub hidden: u32,
    pub branches: Vec<Branch>,
}

impl Readout {
    /// The program's bits for one outcome of the device.
    pub fn program_bits(&self, hidden: u64) -> u64 {
        let holds = |cube: &Vec<(u32, bool)>| cube.iter().all(|(h, v)| ((hidden >> h) & 1 == 1) == *v);
        let Some(branch) = self.branches.iter().find(|b| b.when.iter().any(holds)) else { return 0 };
        branch.bits.iter().enumerate().fold(0, |acc, (i, s)| {
            acc | match s {
                Source::Zero => 0,
                Source::One => 1 << i,
                Source::Hidden(h) => ((hidden >> h) & 1) << i,
            }
        })
    }
}

/// A program rewritten for a device, with how to read its results back.
#[derive(Clone, Debug)]
pub struct ForDevice {
    pub program: Program,
    pub readout: Readout,
    /// What was rewritten, in words, for the dialog.
    pub notes: Vec<String>,
    /// Qubits added to hold measured values.
    pub extra_qubits: usize,
    /// Two-qubit gates added to turn decisions into controls (before routing).
    pub extra_two_qubit_gates: usize,
    /// Rounds written out of the loops that have no limit, if there was any.
    pub cut: Option<usize>,
}

/// Measures every qubit at the end, into a new register, when the program
/// measures nothing. Returns what it did, in words. What a `reset` measures is
/// thrown away, so it does not count.
pub fn measure_everything(program: &mut Program) -> Option<String> {
    let thrown = |c: u32| program.cregs.iter().any(|r| r.name == crate::qasm::RESET_BIT && (r.start..r.start + r.size).contains(&c));
    if program.ops.iter().any(|o| matches!(o.kind, OpKind::Measure { c, .. } if !thrown(c))) {
        return None;
    }
    let qubits: Vec<u32> = program.qregs.iter().filter(|r| !r.ancilla).flat_map(|r| r.start..r.start + r.size).collect();
    let mut name = String::from("meas");
    while program.cregs.iter().chain(&program.qregs).any(|r| r.name == name) {
        name.push('_');
    }
    let start = program.n_clbits as u32;
    let line = program.ops.last().map_or(1, |o| o.line);
    let group = program.ops.iter().map(|o| o.group).max().unwrap_or(0) + 1;
    for (i, q) in qubits.iter().enumerate() {
        program.ops.push(Op { kind: OpKind::Measure { q: *q, c: start + i as u32, reset: false }, line, group, cond: None, conj: false, noise_on: None });
    }
    program.cregs.push(Reg { name: name.clone(), start, size: qubits.len() as u32, ancilla: false });
    program.n_clbits += qubits.len();
    Some(format!("The program measures nothing, so every qubit is measured at the end, into a new register `{name}`."))
}

/// Does the program decide anything while it runs?
pub fn decides(program: &Program) -> bool {
    program.ops.iter().any(|o| o.cond.is_some() || o.is_classical())
}

/// Does some classical bit receive more than one measurement?
pub fn measures_a_bit_twice(program: &Program) -> bool {
    let mut seen = vec![false; program.n_clbits];
    for op in &program.ops {
        if let OpKind::Measure { c, .. } = op.kind {
            if std::mem::replace(&mut seen[c as usize], true) {
                return true;
            }
        }
    }
    false
}

/// Does something happen to a qubit after it was measured? `reset` counts, and
/// so does a qubit measured twice. Such a program cannot leave its readouts for the end as it is.
pub fn goes_on_after_measuring(program: &Program) -> bool {
    let mut measured = vec![false; program.n_qubits];
    for op in &program.ops {
        if matches!(op.kind, OpKind::Breakpoint { .. }) {
            continue;
        }
        if op.qubits().iter().any(|q| measured[*q as usize]) {
            return true;
        }
        if let OpKind::Measure { q, reset, .. } = op.kind {
            if reset {
                return true;
            }
            measured[q as usize] = true;
        }
    }
    false
}

// ───────────────────────────── Guards ─────────────────────────────

/// Most measured bits a decision may depend on, all paths together.
const MAX_DECISIONS: usize = 16;
/// Most different paths followed at once.
const MAX_PATHS: usize = 256;
/// Most rounds of a `while`.
const MAX_ROUNDS: usize = 64;
/// Rounds written out of a `while` that has no limit of its own, unless told otherwise.
pub const ROUNDS: usize = 8;
/// The most that can be asked for: each round decides on one more measured bit.
pub const MOST_ROUNDS: usize = MAX_DECISIONS;
/// The device returns the hidden bits as one 64-bit number.
const MAX_HIDDEN: u32 = 64;
/// How a rejection says that fewer rounds would do; the dialog offers them with a button.
pub const FEWER_ROUNDS: &str = "With the loop written out";
/// Most bits one expression may read in a single decision.
const MAX_READ: usize = 10;

/// A set of outcomes of the decision bits: a truth table over [`MAX_DECISIONS`] variables.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Guard(Vec<u64>);

impl Guard {
    const WORDS: usize = (1 << MAX_DECISIONS) / 64;
    fn all() -> Guard {
        Guard(vec![u64::MAX; Self::WORDS])
    }
    fn none() -> Guard {
        Guard(vec![0; Self::WORDS])
    }
    fn get(&self, m: usize) -> bool {
        (self.0[m / 64] >> (m % 64)) & 1 == 1
    }
    fn set(&mut self, m: usize) {
        self.0[m / 64] |= 1 << (m % 64);
    }
    fn or(&self, o: &Guard) -> Guard {
        Guard(self.0.iter().zip(&o.0).map(|(a, b)| a | b).collect())
    }
    fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }
    fn is_all(&self) -> bool {
        self.0.iter().all(|w| *w == u64::MAX)
    }
    /// Disjoint conjunctions whose OR is the guard, over the first `used`
    /// variables (the rest never constrain it): `(variable, value)`.
    fn cubes(&self, used: usize) -> Vec<Vec<(usize, bool)>> {
        fn walk(t: &[bool], var: usize, lits: &mut Vec<(usize, bool)>, out: &mut Vec<Vec<(usize, bool)>>) {
            if t.iter().all(|b| !b) {
                return;
            }
            if t.iter().all(|b| *b) {
                out.push(lits.clone());
                return;
            }
            let (low, high) = t.split_at(t.len() / 2);
            if low == high {
                return walk(low, var - 1, lits, out);
            }
            for (value, half) in [(false, low), (true, high)] {
                lits.push((var - 1, value));
                walk(half, var - 1, lits, out);
                lits.pop();
            }
        }
        let table: Vec<bool> = (0..1usize << used).map(|m| self.get(m)).collect();
        let mut out = Vec::new();
        walk(&table, used, &mut Vec::new(), &mut out);
        out
    }
}

/// One path through the program's decisions, with its own classical values.
#[derive(Clone)]
struct Path {
    guard: Guard,
    vars: Vec<i64>,
    bits: Vec<Source>,
}

/// Bits of the program an expression reads.
fn bits_read(e: &CExpr, out: &mut Vec<u32>) {
    match e {
        CExpr::Bits { start, size } => out.extend(*start..start + size),
        CExpr::Elem { index, .. } => bits_read(index, out),
        CExpr::Neg(a) | CExpr::Not(a) => bits_read(a, out),
        CExpr::Bin(_, a, b) => {
            bits_read(a, out);
            bits_read(b, out);
        }
        CExpr::Const(_) | CExpr::Var(_) => {}
    }
}

/// `int` slots an expression reads (a whole array when it is indexed).
fn vars_read(e: &CExpr, out: &mut Vec<u32>) {
    match e {
        CExpr::Var(s) => out.push(*s),
        CExpr::Elem { base, len, index } => {
            out.extend(*base..base + len);
            vars_read(index, out);
        }
        CExpr::Neg(a) | CExpr::Not(a) => vars_read(a, out),
        CExpr::Bin(_, a, b) => {
            vars_read(a, out);
            vars_read(b, out);
        }
        CExpr::Const(_) | CExpr::Bits { .. } => {}
    }
}

// ───────────────────────────── Unrolling ─────────────────────────────

struct Unroller<'a> {
    p: &'a Program,
    /// `(id, kind)` of a control flow mark → its index.
    marks: HashMap<(u32, u8), usize>,
    /// `live[pc]`: the `int` slots that may be read from `pc` on before being written.
    live: Vec<Vec<bool>>,
    /// Hidden bits decisions depend on; their position is the guard's variable.
    decision: Vec<u32>,
    out: Vec<Op>,
    hidden: u32,
    rounds: Vec<(u32, usize)>,
    /// Lines of the `while` loops without a limit, cut after `most` rounds.
    cut: Vec<u32>,
    most: usize,
    /// The line of the `while` that went on too long.
    endless: Option<u32>,
    worked_out: bool,
    /// How deep [`Unroller::run`] is: at the top, one path with no guard frees every decision bit.
    depth: usize,
}

fn mark(kind: Flow) -> u8 {
    kind as u8
}

impl<'a> Unroller<'a> {
    fn at(&self, id: u32, kind: Flow) -> Option<usize> {
        self.marks.get(&(id, mark(kind))).copied()
    }

    /// Backwards over the jumps until nothing changes.
    fn liveness(&mut self) {
        let ops = &self.p.ops;
        let n = ops.len();
        let slots = self.p.n_slots;
        let mut live = vec![vec![false; slots]; n + 1];
        let succ = |pc: usize| -> Vec<usize> {
            match &ops[pc].kind {
                OpKind::Flow { kind: Flow::If, id, .. } => {
                    let skip = self.at(*id, Flow::Else).or_else(|| self.at(*id, Flow::EndIf)).map_or(n, |k| k + 1);
                    vec![pc + 1, skip]
                }
                OpKind::Flow { kind: Flow::Else, id, .. } => vec![self.at(*id, Flow::EndIf).unwrap_or(n)],
                OpKind::Flow { kind: Flow::While, id, .. } => vec![pc + 1, self.at(*id, Flow::EndWhile).map_or(n, |k| k + 1)],
                OpKind::Flow { kind: Flow::EndWhile, id, .. } => vec![self.at(*id, Flow::While).unwrap_or(n)],
                _ => vec![pc + 1],
            }
        };
        loop {
            let mut changed = false;
            for pc in (0..n).rev() {
                let mut now = vec![false; slots];
                for s in succ(pc) {
                    for (i, l) in live[s.min(n)].iter().enumerate() {
                        now[i] |= l;
                    }
                }
                let mut reads = Vec::new();
                match &ops[pc].kind {
                    OpKind::Flow { cond: Some(c), .. } => vars_read(c, &mut reads),
                    OpKind::Assign { dest, value } => {
                        match dest {
                            Dest::Var(s) => now[*s as usize] = false,
                            Dest::Elem { index, .. } => vars_read(index, &mut reads),
                            Dest::Bits { .. } => {}
                        }
                        vars_read(value, &mut reads);
                    }
                    _ => {}
                }
                for s in reads {
                    now[s as usize] = true;
                }
                if now != live[pc] {
                    live[pc] = now;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.live = live;
    }

    /// The value of an expression on one path. When it depends on measured
    /// bits the path splits, one part per value, each with its own guard.
    fn values(&mut self, path: Path, reads: &[u32], line: u32, f: &dyn Fn(u64, &[i64]) -> Result<i64, String>) -> Result<Vec<(i64, Path)>, String> {
        let at = |e: String| format!("Line {line}: {e}");
        let constant = |path: &Path| -> u64 {
            path.bits.iter().enumerate().fold(0, |acc, (i, s)| acc | if *s == Source::One { 1 << i } else { 0 })
        };
        let mut hidden: Vec<u32> = reads.iter().filter_map(|b| match path.bits[*b as usize] {
            Source::Hidden(h) => Some(h),
            _ => None,
        }).collect();
        hidden.sort_unstable();
        hidden.dedup();
        if hidden.is_empty() {
            return Ok(vec![(f(constant(&path), &path.vars).map_err(at)?, path)]);
        }
        if hidden.len() > MAX_READ {
            return Err(at(format!("this decision reads {} measured bits at once; a device can follow at most {MAX_READ}. Ask about fewer at a time, for example `if (c[0] == 1 && c[1] == 1)` instead of the whole register.", hidden.len())));
        }
        for h in &hidden {
            if !self.decision.contains(h) {
                if self.decision.len() == MAX_DECISIONS {
                    return Err(at(format!("the program decides on more than {MAX_DECISIONS} measured bits in all, too many to write the paths out for a device. Where a measured bit only flips or turns a qubit, a controlled gate before measuring does the same and decides nothing: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`.")));
                }
                self.decision.push(*h);
            }
        }
        let var_of: Vec<usize> = hidden.iter().map(|h| self.decision.iter().position(|d| d == h).expect("added above")).collect();
        // The value for each combination of the bits read.
        let mut value_of = Vec::with_capacity(1 << hidden.len());
        for a in 0..1u64 << hidden.len() {
            let mut bits = constant(&path);
            for (i, s) in path.bits.iter().enumerate() {
                // Bits it does not read stay 0: they do not change the value.
                if let Some(k) = hidden.iter().position(|x| matches!(s, Source::Hidden(h) if h == x)) {
                    bits |= ((a >> k) & 1) << i;
                }
            }
            value_of.push(f(bits, &path.vars).map_err(at)?);
        }
        let mut guards: Vec<(i64, Guard)> = Vec::new();
        for m in 0..1usize << MAX_DECISIONS {
            if !path.guard.get(m) {
                continue;
            }
            let a = var_of.iter().enumerate().fold(0, |acc, (k, v)| acc | (((m >> v) & 1) << k));
            let value = value_of[a];
            match guards.iter_mut().find(|(v, _)| *v == value) {
                Some((_, g)) => g.set(m),
                None => {
                    let mut g = Guard::none();
                    g.set(m);
                    guards.push((value, g));
                }
            }
        }
        Ok(guards.into_iter().map(|(v, guard)| (v, Path { guard, ..path.clone() })).collect())
    }

    /// Splits the paths by a condition: (true, false).
    fn split(&mut self, paths: Vec<Path>, reads: &[u32], line: u32, f: &dyn Fn(u64, &[i64]) -> Result<i64, String>) -> Result<(Vec<Path>, Vec<Path>), String> {
        let (mut yes, mut no) = (Vec::new(), Vec::new());
        for path in paths {
            for (v, p) in self.values(path, reads, line, f)? {
                if v != 0 { yes.push(p) } else { no.push(p) }
            }
        }
        Ok((yes, no))
    }

    /// Joins the paths that will behave the same from `pc` on.
    fn merge(&self, paths: Vec<Path>, pc: usize) -> Result<Vec<Path>, String> {
        let live = &self.live[pc.min(self.live.len() - 1)];
        let mut out: Vec<Path> = Vec::new();
        for mut p in paths {
            for (s, v) in p.vars.iter_mut().enumerate() {
                if !live[s] {
                    *v = 0;
                }
            }
            match out.iter_mut().find(|o| o.vars == p.vars && o.bits == p.bits) {
                Some(o) => o.guard = o.guard.or(&p.guard),
                None => out.push(p),
            }
        }
        if out.len() > MAX_PATHS {
            return Err(format!("The program can take more than {MAX_PATHS} different paths, too many to write out for a device. Keep fewer variables that change while it runs: for example one counter, `int ones = 0;`, instead of an array."));
        }
        Ok(out)
    }

    /// Writes an operation that the paths run, guarded by their OR.
    fn emit(&mut self, op: &Op, paths: &mut [Path]) -> Result<(), String> {
        let guard = paths.iter().fold(Guard::none(), |g, p| g.or(&p.guard));
        if guard.is_empty() {
            return Ok(());
        }
        let mut kind = op.kind.clone();
        if let OpKind::Measure { c, .. } = &mut kind {
            if self.hidden == MAX_HIDDEN {
                return Err(format!("Line {}: the program makes more than {MAX_HIDDEN} measurements in all, and a device returns at most {MAX_HIDDEN} bits here. Repeat fewer times, for example `for k in 0..8`, or measure only the qubits you need.", op.line));
            }
            for p in paths.iter_mut() {
                p.bits[*c as usize] = Source::Hidden(self.hidden);
            }
            *c = self.hidden;
            self.hidden += 1;
        }
        let new = |cond| Op { kind: kind.clone(), line: op.line, group: op.group, cond, conj: op.conj, noise_on: op.noise_on.clone() };
        if guard.is_all() {
            self.out.push(new(None));
            return Ok(());
        }
        // A `swap` only renames two qubits, which cannot depend on a measurement:
        // under a decision it is written with three gates.
        if let OpKind::Swap { a, b, controls } = &op.kind {
            for (target, control) in [(*a, *b), (*b, *a), (*a, *b)] {
                let mut all = vec![control];
                // Only the middle one needs the controls: without it, the other two undo each other.
                if (target, control) == (*b, *a) {
                    all.extend(controls);
                }
                self.emit(&Op { kind: OpKind::Gate { name: "x", m: gate_x(), target, controls: all }, ..op.clone() }, paths)?;
            }
            return Ok(());
        }
        for cube in guard.cubes(self.decision.len()) {
            let bits = cube.iter().map(|(v, _)| self.decision[*v]).collect();
            let value = cube.iter().enumerate().fold(0, |acc, (i, (_, b))| acc | ((*b as u64) << i));
            self.out.push(new(Some(Cond { bits, value })));
        }
        Ok(())
    }

    fn assign(&mut self, paths: Vec<Path>, dest: &Dest, value: &CExpr, line: u32) -> Result<Vec<Path>, String> {
        let mut out = Vec::new();
        let read = |e: &CExpr| {
            let mut r = Vec::new();
            bits_read(e, &mut r);
            r
        };
        let eval = |e: &CExpr| {
            let e = e.clone();
            move |bits: u64, vars: &[i64]| e.eval(bits, vars)
        };
        for path in paths {
            let indexed = match dest {
                Dest::Elem { base, len, index } => {
                    let mut v = Vec::new();
                    for (i, p) in self.values(path, &read(index), line, &eval(index))? {
                        if i < 0 || i >= *len as i64 {
                            return Err(format!("Line {line}: index {i} out of range (the array has {len} elements)."));
                        }
                        v.push((Some(*base as usize + i as usize), p));
                    }
                    v
                }
                _ => vec![(None, path)],
            };
            for (slot, path) in indexed {
                for (v, mut p) in self.values(path, &read(value), line, &eval(value))? {
                    match dest {
                        Dest::Var(s) => p.vars[*s as usize] = v,
                        Dest::Elem { .. } => p.vars[slot.expect("indexed above")] = v,
                        Dest::Bits { start, size } => {
                            for i in 0..*size {
                                p.bits[(start + i) as usize] = if (v >> i) & 1 == 1 { Source::One } else { Source::Zero };
                            }
                        }
                    }
                    out.push(p);
                }
            }
        }
        Ok(out)
    }

    /// Notes which `while` made the rewrite fail: the innermost one is the first to say so.
    fn goes_on<T>(&mut self, line: u32, too_long: bool, result: Result<T, String>) -> Result<T, String> {
        if too_long && result.is_err() && self.endless.is_none() {
            self.endless = Some(line);
        }
        result
    }

    /// Runs the operations `lo..hi` on every path.
    fn run(&mut self, lo: usize, hi: usize, paths: Vec<Path>) -> Result<Vec<Path>, String> {
        self.depth += 1;
        let out = self.steps(lo, hi, paths);
        self.depth -= 1;
        out
    }

    fn steps(&mut self, lo: usize, hi: usize, mut paths: Vec<Path>) -> Result<Vec<Path>, String> {
        let program: &'a Program = self.p;
        let ops = &program.ops;
        let mut pc = lo;
        while pc < hi && !paths.is_empty() {
            // The paths met again (after a correction of a semiclassical QFT, say):
            // no guard depends on any decision bit, and they can all be reused.
            if self.depth == 1 && paths.len() == 1 && paths[0].guard.is_all() {
                self.decision.clear();
            }
            let op = &ops[pc];
            match &op.kind {
                OpKind::Flow { kind: Flow::If, id, cond, .. } => {
                    let cond = cond.clone().ok_or_else(|| format!("Line {}: internal error, an `if` without a condition.", op.line))?;
                    let (otherwise, end) = (self.at(*id, Flow::Else), self.at(*id, Flow::EndIf).ok_or("internal error: an `if` without its end")?);
                    let mut reads = Vec::new();
                    bits_read(&cond, &mut reads);
                    let (yes, no) = self.split(paths, &reads, op.line, &move |b, v| cond.eval(b, v))?;
                    let mut joined = self.run(pc + 1, otherwise.unwrap_or(end), yes)?;
                    joined.extend(match otherwise {
                        Some(e) => self.run(e + 1, end, no)?,
                        None => no,
                    });
                    paths = self.merge(joined, end + 1)?;
                    pc = end + 1;
                    continue;
                }
                OpKind::Flow { kind: Flow::While, id, cond, .. } => {
                    let cond = cond.clone().ok_or_else(|| format!("Line {}: internal error, a `while` without a condition.", op.line))?;
                    let end = self.at(*id, Flow::EndWhile).ok_or("internal error: a `while` without its end")?;
                    let mut reads = Vec::new();
                    bits_read(&cond, &mut reads);
                    let (mut exits, mut rounds) = (Vec::new(), 0);
                    let (cut, mut too_long) = (self.cut.contains(&op.line), false);
                    let endless = |rounds: usize| format!("Line {}: this `while` can repeat {} times or more, whatever is measured. A device cannot repeat a loop that depends on measurements: give it a fixed limit (`while (… && i < 8)`), or write a `for`.", op.line, rounds);
                    loop {
                        let c = cond.clone();
                        let split = self.split(paths, &reads, op.line, &move |b, v| c.eval(b, v)).map_err(|e| if rounds > 0 { too_long = true; endless(rounds) } else { e });
                        let (yes, no) = self.goes_on(op.line, too_long, split)?;
                        exits.extend(no);
                        if yes.is_empty() {
                            break;
                        }
                        // Out of rounds: whoever would go on leaves the loop as it is.
                        if cut && rounds == self.most {
                            exits.extend(yes);
                            break;
                        }
                        rounds += 1;
                        if rounds > MAX_ROUNDS {
                            return self.goes_on(op.line, true, Err(endless(rounds)));
                        }
                        // Running out of room inside the loop means it goes on too long.
                        let after = self.run(pc + 1, end, yes).map_err(|e| if e.contains(" in all") || e.contains("different paths") { too_long = true; endless(rounds) } else { e });
                        let after = self.goes_on(op.line, too_long, after)?;
                        let merged = self.merge(after, pc).map_err(|_| endless(rounds));
                        paths = self.goes_on(op.line, merged.is_err(), merged)?;
                    }
                    self.rounds.push((op.line, rounds));
                    paths = self.merge(exits, end + 1)?;
                    pc = end + 1;
                    continue;
                }
                OpKind::Flow { .. } => return Err(format!("Line {}: internal error, a loose end of an `if` or a `while`.", op.line)),
                OpKind::Assign { dest, value } => {
                    self.worked_out = true;
                    let dead = |slots: std::ops::Range<u32>| slots.clone().all(|s| !self.live[pc + 1][s as usize]);
                    let skip = match dest {
                        Dest::Var(s) => dead(*s..s + 1),
                        Dest::Elem { base, len, .. } => dead(*base..base + len),
                        Dest::Bits { .. } => false,
                    };
                    if !skip {
                        paths = self.assign(paths, dest, value, op.line)?;
                    }
                }
                OpKind::Breakpoint { .. } => {}
                _ => match &op.cond {
                    Some(cond) => {
                        let (bits, value) = (cond.bits.clone(), cond.value);
                        let test = move |b: u64, _: &[i64]| Ok(bits.iter().enumerate().all(|(i, bit)| ((b >> bit) & 1) == ((value >> i) & 1)) as i64);
                        let (mut yes, no) = self.split(paths, &cond.bits, op.line, &test)?;
                        self.emit(op, &mut yes)?;
                        yes.extend(no);
                        paths = self.merge(yes, pc + 1)?;
                    }
                    None => self.emit(op, &mut paths)?,
                },
            }
            pc += 1;
        }
        Ok(paths)
    }
}

/// Works out the classical part of the program (see the module's comment). A
/// `while` that can go on as long as the measurements say is refused.
pub fn unroll(program: &Program) -> Result<ForDevice, String> {
    unrolled(program, &[], 0).map_err(|(why, _)| why)
}

/// Like [`unroll`], and a `while` without a limit is written out `rounds` times
/// (at most [`MOST_ROUNDS`]): a run that would go on leaves the loop there,
/// with the bits it has. [`ForDevice::cut`] says that it happened.
pub fn unroll_up_to(program: &Program, rounds: usize) -> Result<ForDevice, String> {
    let rounds = rounds.clamp(1, MOST_ROUNDS);
    let mut cut = Vec::new();
    loop {
        match unrolled(program, &cut, rounds) {
            Err((_, Some(line))) if !cut.contains(&line) => cut.push(line),
            done => return done.map_err(|(why, _)| {
                // Would it fit with the loops written out fewer times?
                let fits = if cut.is_empty() { None } else { (1..rounds).rev().find(|r| unrolled(program, &cut, *r).is_ok()) };
                fits.map_or(why.clone(), |r| format!("{why} {FEWER_ROUNDS} {r} times, it fits."))
            }),
        }
    }
}

/// On error, also the line of the `while` to blame, if it was one.
fn unrolled(program: &Program, cut: &[u32], most: usize) -> Result<ForDevice, (String, Option<u32>)> {
    if program.n_clbits > 64 {
        return Err(("Programs with more than 64 classical bits cannot be rewritten for a device yet. Measure only the qubits you need, for example `creg c[2]; measure q[0] -> c[0];`.".into(), None));
    }
    let mut marks = HashMap::new();
    for (i, op) in program.ops.iter().enumerate() {
        if let OpKind::Flow { kind, id, .. } = &op.kind {
            marks.insert((*id, mark(*kind)), i);
        }
    }
    let mut u = Unroller { p: program, marks, live: Vec::new(), decision: Vec::new(), out: Vec::new(), hidden: 0, rounds: Vec::new(), cut: cut.to_vec(), most, endless: None, worked_out: false, depth: 0 };
    u.liveness();
    let start = Path { guard: Guard::all(), vars: vec![0; program.n_slots], bits: vec![Source::Zero; program.n_clbits] };
    let end = u.run(0, program.ops.len(), vec![start]).map_err(|why| (why, u.endless))?;
    let end = u.merge(end, program.ops.len()).map_err(|why| (why, None))?;
    let branches = end
        .iter()
        .map(|p| Branch {
            when: p.guard.cubes(u.decision.len()).into_iter().map(|cube| cube.into_iter().map(|(v, b)| (u.decision[v], b)).collect()).collect(),
            bits: p.bits.clone(),
        })
        .collect();
    let mut notes = Vec::new();
    for (line, rounds) in &u.rounds {
        if cut.contains(line) {
            notes.push(format!("The `while` on line {line} has no limit of its own, and a device needs one: it was written out {rounds} time{}. A run that needs more leaves the loop there, with the bits it has, so the results differ a little from the program's.", if *rounds == 1 { "" } else { "s" }));
            continue;
        }
        notes.push(format!("The `while` on line {line} was written out: it runs at most {rounds} time{}, and the measured bits decide how many.", if *rounds == 1 { "" } else { "s" }));
    }
    notes.dedup();
    if u.worked_out {
        notes.push("The `int` variables and assignments were worked out here, following each path the measurements can take with its own values.".into());
    }
    let hidden = u.hidden;
    if hidden as usize != program.n_clbits || measures_a_bit_twice(program) {
        notes.push(format!("Each measurement writes its own bit ({hidden} in all); the program's registers are rebuilt from them when the results are read."));
    }
    let mut out = program.clone();
    out.ops = u.out;
    out.n_clbits = hidden as usize;
    out.cregs = vec![Reg { name: "c".into(), start: 0, size: hidden, ancilla: false }];
    out.vars = Vec::new();
    out.n_slots = 0;
    Ok(ForDevice { program: out, readout: Readout { hidden, branches }, notes, extra_qubits: 0, extra_two_qubit_gates: 0, cut: (!cut.is_empty()).then_some(most) })
}

// ───────────────────────────── Deferring ─────────────────────────────

fn two_qubit_gates(ops: &[Op]) -> usize {
    ops.iter().filter(|o| matches!(&o.kind, OpKind::Gate { controls, .. } if controls.len() == 1)).count()
}

/// Turns the guards of an unrolled program into controls (see the module's comment).
pub fn defer(unrolled: ForDevice) -> Result<ForDevice, String> {
    deferred(unrolled, false)
}

/// Like [`defer`], and no measurement is left in the middle, not even one that
/// decides nothing: each measured qubit that goes on being used takes one more.
pub fn defer_all(unrolled: ForDevice) -> Result<ForDevice, String> {
    deferred(unrolled, true)
}

fn deferred(unrolled: ForDevice, all: bool) -> Result<ForDevice, String> {
    let p = &unrolled.program;
    let ops = &p.ops;
    let n = p.n_qubits as u32;
    let mut last_touch = vec![None; p.n_qubits];
    for (i, op) in ops.iter().enumerate() {
        for q in op.qubits() {
            last_touch[q as usize] = Some(i);
        }
    }
    let guarded: std::collections::HashSet<u32> = ops.iter().filter_map(|o| o.cond.as_ref()).flat_map(|c| c.bits.iter().copied()).collect();
    // A measurement that several paths make is written once per path, into one bit.
    let mut writes: HashMap<u32, u32> = HashMap::new();
    for op in ops {
        if let OpKind::Measure { c, .. } = op.kind {
            *writes.entry(c).or_insert(0) += 1;
        }
    }
    let mut holder: HashMap<u32, u32> = HashMap::new();
    let mut at_end: Vec<(u32, u32)> = Vec::new();
    let mut next = n;
    // Ancillas of the chains of `ccx` that join several bits of a guard: they go back to |0>.
    let mut free: Vec<u32> = Vec::new();
    let mut out: Vec<Op> = Vec::new();
    let x = gate_x();
    let gate = |src: &Op, m: Mat2, name: &'static str, target: u32, controls: Vec<u32>| Op { kind: OpKind::Gate { name, m, target, controls }, line: src.line, group: src.group, cond: None, conj: false, noise_on: None };
    let mut i = 0;
    while i < ops.len() {
        let cond = ops[i].cond.clone();
        let mut j = i;
        while j < ops.len() && ops[j].cond == cond {
            j += 1;
        }
        // The control that stands for the guard, built before the run and undone after it.
        let mut before: Vec<Op> = Vec::new();
        let mut control: Option<u32> = None;
        if let Some(c) = &cond {
            let mut lits = Vec::new();
            for (k, bit) in c.bits.iter().enumerate() {
                let q = *holder.get(bit).ok_or_else(|| format!("Line {}: internal error, a decision on a bit that was not measured before.", ops[i].line))?;
                if (c.value >> k) & 1 == 0 {
                    before.push(gate(&ops[i], x, "x", q, vec![]));
                }
                lits.push(q);
            }
            let mut acc = lits[0];
            for q in &lits[1..] {
                let t = free.pop().unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
                before.push(gate(&ops[i], x, "x", t, vec![acc, *q]));
                acc = t;
            }
            control = Some(acc);
        }
        out.extend(before.iter().cloned());
        for (k, op) in ops.iter().enumerate().take(j).skip(i) {
            let with = |mut controls: Vec<u32>| {
                controls.extend(control);
                controls
            };
            match &op.kind {
                OpKind::Gate { name, m, target, controls } => out.push(gate(op, *m, name, *target, with(controls.clone()))),
                OpKind::Swap { a, b, controls } => out.push(Op { kind: OpKind::Swap { a: *a, b: *b, controls: with(controls.clone()) }, cond: None, ..op.clone() }),
                OpKind::Measure { q, c, reset } => {
                    let untouched = last_touch[*q as usize] == Some(k);
                    let alone = writes[c] == 1;
                    // Resetting a qubit that is never used again changes nothing.
                    let reset = &(*reset && !untouched);
                    if !reset && untouched && alone {
                        holder.insert(*c, *q);
                        at_end.push((*q, *c));
                    } else if !all && control.is_none() && !guarded.contains(c) {
                        out.push(Op { cond: None, ..op.clone() });
                    } else {
                        // Only one of the paths is taken, so they share the qubit that keeps it.
                        let earlier = holder.get(c).copied();
                        let a = earlier.unwrap_or(next);
                        out.push(gate(op, x, "x", a, with(vec![*q])));
                        if *reset {
                            // Another path may have left a 1 there: then this one corrects nothing.
                            out.push(gate(op, x, "x", *q, if earlier.is_some() { with(vec![a]) } else { vec![a] }));
                        }
                        if earlier.is_none() {
                            next += 1;
                            holder.insert(*c, a);
                            at_end.push((a, *c));
                        }
                    }
                }
                OpKind::Breakpoint { .. } => {}
                _ => return Err(format!("Line {}: this operation cannot be turned into controlled gates.", op.line)),
            }
        }
        // Undone in reverse: the chain first, then the flips.
        let flips: Vec<Op> = before.iter().filter(|o| matches!(&o.kind, OpKind::Gate { controls, .. } if controls.is_empty())).cloned().collect();
        for op in before.iter().rev().filter(|o| matches!(&o.kind, OpKind::Gate { controls, .. } if !controls.is_empty())) {
            out.push(op.clone());
            if let OpKind::Gate { target, .. } = op.kind {
                free.push(target);
            }
        }
        out.extend(flips);
        i = j;
    }
    let line = ops.last().map_or(1, |o| o.line);
    let group = ops.iter().map(|o| o.group).max().unwrap_or(0) + 1;
    for (q, c) in at_end {
        out.push(Op { kind: OpKind::Measure { q, c, reset: false }, line, group, cond: None, conj: false, noise_on: None });
    }
    let before = two_qubit_gates(ops);
    let lowered = lower(out, ModMulMode::Gates, true, true, next).map_err(|d| format!("Line {}: {}", d.line, d.msg))?;
    let extra_qubits = (next - n) as usize;
    let mut program = p.clone();
    program.ops = lowered.ops;
    program.n_qubits = next as usize;
    if extra_qubits > 0 {
        let mut name = String::from("held");
        while program.qregs.iter().chain(&program.cregs).any(|r| r.name == name) {
            name.push('_');
        }
        program.qregs.push(Reg { name, start: n, size: extra_qubits as u32, ancilla: true });
    }
    let extra_two_qubit_gates = two_qubit_gates(&program.ops).saturating_sub(before);
    let mut notes = unrolled.notes;
    if !guarded.is_empty() || extra_qubits > 0 {
        let kept = match extra_qubits {
            0 => "the measured qubits themselves keep their values".to_string(),
            1 => "1 more qubit keeps a measured value".to_string(),
            n => format!("{n} more qubits keep measured values"),
        };
        let what = if guarded.is_empty() { "The measurements in the middle were moved to the end" } else { "The decisions on measured bits became controlled gates" };
        notes.push(format!(
            "{what} (deferred measurement): {kept}, and it takes about {extra_two_qubit_gates} more two-qubit gate{} before routing.",
            if extra_two_qubit_gates == 1 { "" } else { "s" }
        ));
    }
    Ok(ForDevice { program, readout: unrolled.readout, notes, extra_qubits, extra_two_qubit_gates, cut: unrolled.cut })
}
