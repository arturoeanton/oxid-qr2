//! Exercises with an automatic grader, in the style of Microsoft's Quantum
//! Katas (see `exercises/README.md` for the attribution).
//!
//! Every `.qr2` in `exercises/` holds the whole exercise: a header, the code
//! the student starts from and, after the line `//! solution`, a solution.
//!
//! ```text
//! //! topic: Several qubits
//! //! title: A Bell pair
//! //! task: What has to be achieved.
//! //! hint: One line per hint, from vague to concrete.
//! //! check: state | unitary | outputs
//! //! forbid: swap, cswap                 (optional: words the answer cannot use)
//! //! given: secret                       (optional: params that are not for the answer)
//! //! language: OpenQASM | .qr2             (optional: the one the answer must be written in)
//! //! keep: yes                           (optional: the starting code must stay as it is; implied by `given`)
//! //! case: label | param b=1 | start x q[0]; | expect c=1 | moved q -> q | zero q[0]
//! //! why: What was learnt, shown once it is solved.
//! ```
//!
//! | Check | It passes when |
//! |---|---|
//! | `state` | from the initial state it leaves the same state as the solution |
//! | `unitary` | it does the same as the solution to every basis state and to entangled inputs |
//! | `outputs` | in every `case`, with several measurement seeds, all its conditions hold |
//!
//! States are compared up to a global phase, which nothing can observe.

use crate::examples::header;
use qr2_engine::{create_backend, BackendKind, EngineConfig, Machine};
use qr2_lang::math::C64;
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, OpKind, Program};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

include!(concat!(env!("OUT_DIR"), "/exercises.rs"));

const MARK: &str = "//! solution";
/// Qubits an answer may use, helpers included. The exercises need five at most.
const MAX_QUBITS: usize = 12;
/// Time for grading one answer: a `while` may never end.
const TIME_LIMIT: Duration = Duration::from_secs(3);
/// How far from 1 a fidelity may be. The simulator works in single precision,
/// which stays below 1e-6 here; an angle off by one degree gives 8e-5.
const TOLERANCE: f64 = 1e-5;
/// Runs of every case with measurements, each one with its own seed.
const SEEDS: u64 = 16;

pub struct Exercise {
    pub id: String,
    pub topic: String,
    pub title: String,
    pub task: String,
    pub hints: Vec<String>,
    pub why: String,
    pub starter: String,
    pub solution: String,
    check: String,
    forbid: Vec<String>,
    given: Vec<String>,
    keep: bool,
    /// The language of the answer, if it has to be one of the two.
    openqasm: Option<bool>,
    cases: Vec<Case>,
}

#[derive(Default)]
struct Case {
    label: String,
    params: Vec<(String, f64)>,
    start: String,
    /// Register and the value it must have.
    expect: Vec<(String, u64)>,
    /// The state that started in the first place must end in the second one.
    moved: Vec<(String, String)>,
    /// These qubits must end in `|0>`.
    zero: Vec<String>,
}

fn headers(source: &str, key: &str) -> Vec<String> {
    source.lines().filter_map(|l| header(l, key)).collect()
}

fn words(list: Option<String>) -> Vec<String> {
    list.unwrap_or_default().split(',').map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect()
}

fn case(text: &str) -> Option<Case> {
    let mut parts = text.split(" | ");
    let mut c = Case { label: parts.next()?.trim().into(), ..Case::default() };
    for part in parts {
        let (kind, rest) = part.trim().split_once(' ')?;
        match kind {
            "param" => {
                for pair in rest.split_whitespace() {
                    let (name, value) = pair.split_once('=')?;
                    c.params.push((name.into(), value.parse().ok()?));
                }
            }
            "start" => c.start = rest.into(),
            "expect" => {
                let (name, value) = rest.split_once('=')?;
                c.expect.push((name.trim().into(), value.trim().parse().ok()?));
            }
            "moved" => {
                let (from, to) = rest.split_once("->")?;
                c.moved.push((from.trim().into(), to.trim().into()));
            }
            "zero" => c.zero.push(rest.trim().into()),
            _ => return None,
        }
    }
    Some(c)
}

pub fn all() -> Vec<Exercise> {
    FILES
        .iter()
        .map(|(name, text)| {
            let (first, solution) = text.split_once(MARK).unwrap_or((text, ""));
            let starter: String = first.lines().skip_while(|l| l.starts_with("//!")).map(|l| format!("{l}\n")).collect();
            let one = |key| header(first, key).unwrap_or_default();
            Exercise {
                id: name.trim_end_matches(".qr2").into(),
                topic: one("topic"),
                title: one("title"),
                task: one("task"),
                hints: headers(first, "hint"),
                why: one("why"),
                starter: format!("{}\n", starter.trim()),
                solution: format!("{}\n", solution.trim()),
                check: one("check"),
                forbid: words(header(first, "forbid")),
                given: words(header(first, "given")),
                keep: header(first, "given").or(header(first, "keep")).is_some(),
                openqasm: header(first, "language").map(|l| l == "OpenQASM"),
                cases: headers(first, "case").iter().map(|c| case(c).unwrap_or_else(|| panic!("{name}: wrong case `{c}`"))).collect(),
            }
        })
        .collect()
}

pub fn find(id: &str) -> Result<Exercise, String> {
    all().into_iter().find(|e| e.id == id).ok_or_else(|| format!("there is no exercise `{id}`"))
}

/// What the IDE shows. The solution travels too: this is a tool to learn with,
/// not an exam.
pub fn list() -> Value {
    all().iter().map(|e| json!({"id": e.id, "topic": e.topic, "title": e.title, "task": e.task, "hints": e.hints, "why": e.why, "source": e.starter, "solution": e.solution})).collect()
}

/// The verdict on an answer.
#[derive(Debug, Default)]
pub struct Verdict {
    pub passed: bool,
    /// One sentence: what happened.
    pub message: String,
    /// The numbers behind it, one per line (expected state, state obtained…).
    pub details: Vec<String>,
    /// Line of the program to look at, if there is one.
    pub line: Option<u32>,
}

impl Verdict {
    fn fail(message: impl Into<String>, details: Vec<String>) -> Verdict {
        Verdict { passed: false, message: message.into(), details, line: None }
    }
    pub fn json(&self) -> Value {
        json!({"passed": self.passed, "message": self.message, "details": self.details, "line": self.line})
    }
}

/// Grades `source` as an answer to the exercise `id`. `Err` is only for an
/// exercise that does not exist: a program that does not compile is a verdict.
pub fn check(id: &str, source: &str) -> Result<Verdict, String> {
    let e = find(id)?;
    Ok(e.grade(source).unwrap_or_else(|v| v))
}

fn compiled(source: &str, params: &[(String, f64)]) -> Result<Arc<Program>, Verdict> {
    let options = CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    compile_with(source, &options, CompileEnv { params, assets: None })
        .map(Arc::new)
        .map_err(|d| Verdict { line: Some(d.line), ..Verdict::fail(format!("It does not compile yet. Line {}: {}", d.line, d.msg), vec![]) })
}

/// `qreg a[1]; qreg b[2];` of the registers written in the program.
fn declarations(p: &Program) -> String {
    p.qregs.iter().filter(|r| !r.ancilla).map(|r| format!("qreg {}[{}]; ", r.name, r.size)).collect()
}

/// `q` or `q[1]` → indices of its qubits.
fn place(p: &Program, name: &str) -> Vec<usize> {
    let (reg, index) = match name.split_once('[') {
        Some((reg, i)) => (reg, i.trim_end_matches(']').parse::<u32>().ok()),
        None => (name, None),
    };
    let r = p.qregs.iter().find(|r| r.name == reg).unwrap_or_else(|| panic!("no register {name}"));
    match index {
        Some(i) => vec![(r.start + i) as usize],
        None => (r.start..r.start + r.size).map(|q| q as usize).collect(),
    }
}

/// Runs `program` from the state that `prep` (gates on the same registers)
/// leaves. Returns the final state and the classical bits.
fn execute(program: &Arc<Program>, prep: &Program, seed: u64, deadline: Instant) -> Result<(Vec<C64>, u64), Verdict> {
    let problem = |e: String| Verdict::fail(format!("The program stopped: {e}"), vec![]);
    let mut backend = create_backend(BackendKind::ExactSoa, program.n_qubits, &EngineConfig::default()).map_err(|e| problem(e.0))?;
    for op in &prep.ops {
        backend.apply(&op.kind).map_err(|e| problem(e.0))?;
    }
    let mut machine = Machine::new(Arc::clone(program), backend, Some(seed));
    while !machine.finished() {
        if Instant::now() >= deadline {
            return Err(Verdict::fail(format!("The program did not finish in {} seconds. Is there a `while` whose condition never becomes false?", TIME_LIMIT.as_secs()), vec![]));
        }
        machine.run_slice(Duration::from_millis(50), false).map_err(|e| Verdict { line: Some(machine.last_line), ..problem(e.0) })?;
    }
    let state = (0..1u64 << program.n_qubits).map(|i| machine.backend.amplitude(i)).collect();
    Ok((state, machine.clbits))
}

fn size(c: C64) -> f64 {
    c.re * c.re + c.im * c.im
}

/// `<a|b>`
fn overlap(a: &[C64], b: &[C64]) -> C64 {
    a.iter().zip(b).fold(C64::ZERO, |sum, (x, y)| C64::new(sum.re + x.re * y.re + x.im * y.im, sum.im + x.re * y.im - x.im * y.re))
}

/// `0.707|00> + 0.707i|11>`, turned so that the first amplitude is positive.
/// The state may be shorter than 1 (a helper qubit took part of it).
fn show(state: &[C64], qubits: usize) -> String {
    let Some(first) = state.iter().find(|a| size(**a) > 1e-4) else { return "0".into() };
    let r = size(*first).sqrt();
    let (c, s) = (first.re / r, -first.im / r);
    let mut out = String::new();
    let shown: Vec<(usize, C64)> = state.iter().map(|a| C64::new(a.re * c - a.im * s, a.re * s + a.im * c)).enumerate().filter(|(_, a)| size(*a) > 1e-4).collect();
    for (i, a) in shown.iter().take(8) {
        let (re, im) = (if a.re.abs() < 5e-4 { 0.0 } else { a.re }, if a.im.abs() < 5e-4 { 0.0 } else { a.im });
        let (minus, number) = match (re != 0.0, im != 0.0) {
            (true, false) => (re < 0.0, format!("{:.3}", re.abs())),
            (false, _) => (im < 0.0, format!("{:.3}i", im.abs())),
            _ => (false, format!("({re:.3}{}{:.3}i)", if im < 0.0 { "−" } else { "+" }, im.abs())),
        };
        out += match (out.is_empty(), minus) {
            (true, false) => "",
            (true, true) => "−",
            (false, false) => " + ",
            (false, true) => " − ",
        };
        out += &format!("{}|{i:0qubits$b}>", if number == "1.000" { "" } else { &number });
    }
    if shown.len() > 8 {
        out += " + …";
    }
    out
}

/// Gates that take `|0…0>` to a generic entangled state of `names`: no gate
/// mistake survives several of these.
fn scramble(names: &[String], seed: u64) -> String {
    let mut rng = qr2_engine::rng::Rng64::new(seed);
    let mut out = String::new();
    for _ in 0..2 {
        for q in names {
            out += &format!("ry({:.4}) {q}; rz({:.4}) {q}; ", 0.3 + 2.4 * rng.next_f64(), 0.3 + 5.0 * rng.next_f64());
        }
        for pair in names.windows(2) {
            out += &format!("cnot {}, {}; ", pair[0], pair[1]);
        }
    }
    out
}

/// The words and symbols of a program, each with its line, without comments.
/// It also reads what the compiler of QR2 cannot (OpenQASM, or a half-written
/// program), so there is no way around the rules of an exercise.
fn tokens(source: &str) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = vec![];
    let (mut rest, mut line) = (source, 1);
    while let Some(c) = rest.chars().next() {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let (end, code) = if rest.starts_with("//") {
            (rest.find('\n').unwrap_or(rest.len()), false)
        } else if let Some(comment) = rest.strip_prefix("/*") {
            (comment.find("*/").map_or(rest.len(), |i| i + 4), false)
        } else if c == '"' {
            (rest[1..].find('"').map_or(rest.len(), |i| i + 2), true)
        } else if word(c) {
            (rest.find(|c| !word(c)).unwrap_or(rest.len()), true)
        } else {
            (c.len_utf8(), !c.is_whitespace())
        };
        if code {
            out.push((rest[..end].into(), line));
        }
        line += rest[..end].matches('\n').count() as u32;
        rest = &rest[end..];
    }
    out
}

/// How many times `word` appears in the code, and the line of the last one.
fn uses(source: &str, word: &str) -> (usize, u32) {
    let found: Vec<u32> = tokens(source).into_iter().filter(|(w, _)| w == word).map(|(_, line)| line).collect();
    (found.len(), found.last().copied().unwrap_or(0))
}

/// Is all the code of `starter` still in `source`, in the same order and
/// outside any block? New code goes where a comment says so. The value of a
/// `param` may change: the grader tries its own.
fn keeps(starter: &str, source: &str) -> bool {
    const HERE: &str = "Your code here";
    let text = |t: &str| tokens(t).into_iter().map(|(w, _)| w).collect::<Vec<_>>();
    let mut answer = text(source);
    let mut parts: Vec<Vec<String>> = vec![vec![]];
    for line in starter.lines() {
        match line.contains(HERE) {
            true => parts.push(vec![]),
            false => parts.last_mut().unwrap().extend(text(line)),
        }
    }
    let without_value = |code: &mut Vec<String>, name: &str| {
        if let Some(i) = code.windows(3).position(|w| w[0] == "param" && w[1] == name && w[2] == "=") {
            let end = code[i..].iter().position(|w| w == ";").map_or(code.len(), |k| i + k);
            code.drain(i + 3..end);
        }
    };
    let names: Vec<String> = parts[0].windows(2).filter(|w| w[0] == "param").map(|w| w[1].clone()).collect();
    for name in &names {
        without_value(&mut parts[0], name);
        without_value(&mut answer, name);
    }
    let mut from = 0;
    parts.iter().filter(|p| !p.is_empty()).all(|part| {
        let depth = |i: usize| answer[..i].iter().fold(0i32, |d, w| d + i32::from(w == "{") - i32::from(w == "}"));
        let found = (from..answer.len()).find(|&i| answer[i..].starts_with(part) && depth(i) == 0);
        from = found.map_or(from, |i| i + part.len());
        found.is_some()
    })
}

impl Exercise {
    /// Both arms are verdicts: `Err` is the shortcut for the first thing wrong.
    fn grade(&self, source: &str) -> Result<Verdict, Verdict> {
        let deadline = Instant::now() + TIME_LIMIT;
        match self.openqasm {
            Some(true) if !qr2_lang::qasm::is_qasm(source) => return Err(Verdict::fail("Write this one in OpenQASM 3: the program starts with `OPENQASM 3.0;`.", vec![])),
            Some(false) if qr2_lang::qasm::is_qasm(source) => return Err(Verdict::fail("Write this one in .qr2: the program starts with its registers, `qreg q[2];`, without `OPENQASM 3.0;`.", vec![])),
            _ => {}
        }
        for word in &self.forbid {
            let (n, line) = uses(source, word);
            if n > 0 {
                return Err(Verdict { line: Some(line), ..Verdict::fail(format!("`{word}` is not allowed in this exercise (line {line})."), vec![]) });
            }
        }
        for word in &self.given {
            let (n, line) = uses(source, word);
            if n > uses(&self.starter, word).0 {
                return Err(Verdict { line: Some(line), ..Verdict::fail(format!("Your code cannot use `{word}`: finding it out is the exercise."), vec![]) });
            }
        }
        if self.keep && !keeps(&self.starter, source) {
            return Err(Verdict::fail("Keep the code that was already written as it was, and add yours where the comments say.", vec![]));
        }
        // An exercise without cases has one: from |0…0>, with nothing injected.
        let single = [Case::default()];
        let cases = if self.cases.is_empty() { &single[..] } else { &self.cases[..] };
        for case in cases {
            self.grade_case(case, source, deadline)?;
        }
        Ok(Verdict { passed: true, message: "Correct.".into(), details: vec![], line: None })
    }

    fn grade_case(&self, case: &Case, source: &str, deadline: Instant) -> Result<(), Verdict> {
        let reference = compiled(&self.solution, &case.params).unwrap_or_else(|v| panic!("{}: {}", self.id, v.message));
        for (name, _) in &case.params {
            if uses(source, name).0 == 0 {
                return Err(Verdict::fail(format!("The line `param {name} = …;` is missing. The grader needs it to try other values."), vec![]));
            }
        }
        let answer = compiled(source, &case.params)?;
        // The registers of the exercise come first, so that qubit k is the same one in both.
        let given: Vec<_> = reference.qregs.iter().filter(|r| !r.ancilla).map(|r| (&r.name, r.start, r.size)).collect();
        if !given.iter().all(|g| answer.qregs.iter().any(|r| (&r.name, r.start, r.size) == *g)) {
            return Err(Verdict::fail(format!("Keep the registers of the exercise as they were, before any other: {}", if self.openqasm == Some(true) { reference.qregs.iter().filter(|r| !r.ancilla).map(|r| format!("qubit[{}] {};", r.size, r.name)).collect::<Vec<_>>().join(" ") } else { declarations(&reference).trim().to_string() }), vec![]));
        }
        if let Some(r) = reference.cregs.iter().find(|r| !answer.cregs.iter().any(|a| (&a.name, a.size) == (&r.name, r.size))) {
            return Err(Verdict::fail(format!("Keep `{}`: it is where the result goes.", if self.openqasm == Some(true) { format!("bit[{}] {};", r.size, r.name) } else { format!("creg {}[{}];", r.name, r.size) }), vec![]));
        }
        if answer.n_qubits > MAX_QUBITS {
            return Err(Verdict::fail(format!("The program uses {} qubits, and the grader accepts up to {MAX_QUBITS}.", answer.n_qubits), vec![]));
        }
        let n = given.iter().map(|g| g.2 as usize).sum::<usize>();
        let registers = declarations(&reference);
        let prepare = |start: &str| compiled(&format!("{registers}{start}"), &[]).unwrap_or_else(|v| panic!("{}: {start}: {}", self.id, v.message));

        if self.check == "outputs" {
            return self.grade_outputs(case, &answer, &prepare(&case.start), deadline);
        }
        if let Some(op) = answer.ops.iter().find(|o| matches!(o.kind, OpKind::Measure { .. })) {
            return Err(Verdict { line: Some(op.line), ..Verdict::fail(format!("Do not measure here (line {}): the task asks for a state or an operation, and measuring destroys it.", op.line), vec![]) });
        }
        // (what the input is called, gates that prepare it)
        let mut inputs = vec![(String::new(), String::new())];
        if self.check == "unitary" {
            let names: Vec<String> = reference.qregs.iter().filter(|r| !r.ancilla).flat_map(|r| (0..r.size).map(move |i| format!("{}[{i}]", r.name))).collect();
            let on = |gate: &str, chosen: &dyn Fn(usize) -> bool| names.iter().enumerate().filter(|(i, _)| chosen(*i)).map(|(_, q)| format!("{gate} {q}; ")).collect::<String>();
            inputs = (0..1usize << n).map(|x| (format!("|{x:0n$b}>"), on("x", &|i| x >> i & 1 == 1))).collect();
            inputs.push((format!("|{}>", "+".repeat(n)), on("h", &|_| true)));
            inputs.extend((1..=3).map(|k| ("an entangled input".into(), scramble(&names, k))));
        }
        for (label, start) in inputs {
            let prep = prepare(&start);
            let (want, _) = execute(&reference, &prep, 1, deadline)?;
            let (got, _) = execute(&answer, &prep, 1, deadline)?;
            // The part in which the qubits added by the answer are back in |0>.
            let main = &got[..want.len()];
            let returned: f64 = main.iter().map(|a| size(*a)).sum();
            let input = if label.is_empty() { String::new() } else { format!("With the input {label}: ") };
            if returned < 1.0 - TOLERANCE {
                return Err(Verdict::fail(format!("{input}{}he qubits you added do not end in |0>, so they are still entangled with the result or were left changed.", if input.is_empty() { "T" } else { "t" }), vec![]));
            }
            if size(overlap(&want, main)) < 1.0 - TOLERANCE {
                let mut details = vec![format!("expected  {}", show(&want, n)), format!("yours     {}", show(main, n))];
                if n > 1 {
                    details.push(format!("In the kets, {}[0] is the digit on the right.", given[0].0));
                }
                let message = match (label.is_empty(), label.starts_with('|')) {
                    (true, _) => "Not yet: the final state is a different one.".into(),
                    (_, true) => format!("Not yet: with the input {label} it leaves a different state."),
                    _ => "Almost: it works on the basis states and fails on a superposition. A sign or a phase must be wrong.".to_string(),
                };
                return Err(Verdict::fail(message, details));
            }
        }
        Ok(())
    }

    fn grade_outputs(&self, case: &Case, answer: &Arc<Program>, prep: &Program, deadline: Instant) -> Result<(), Verdict> {
        let before = {
            let empty = compiled(&declarations(prep), &[])?;
            execute(&empty, prep, 1, deadline)?.0
        };
        let at = |name: &str| place(prep, name);
        for seed in 1..=SEEDS {
            let (state, bits) = execute(answer, prep, seed, deadline)?;
            let note = |text: String| Verdict::fail(format!("Not yet. When {}: {text}", case.label), vec![]);
            for (name, want) in &case.expect {
                let got = answer.creg_value(name, bits).unwrap_or(0);
                if got != *want {
                    let when = if seed == 1 { "" } else { " in one of the runs" };
                    return Err(Verdict { details: vec![format!("expected  {name} = {want}"), format!("yours     {name} = {got}{when}")], ..note(format!("`{name}` should be {want}.")) });
                }
            }
            for q in case.zero.iter().flat_map(|name| at(name)) {
                let one: f64 = state.iter().enumerate().filter(|(i, _)| i >> q & 1 == 1).map(|(_, a)| size(*a)).sum();
                if one > TOLERANCE {
                    return Err(Verdict { details: vec![format!("probability of |1> at the end: {one:.3}")], ..note(format!("{} does not always end in |0>.", prep.qubit_labels()[q])) });
                }
            }
            for (from, to) in &case.moved {
                let fidelity = moved(&before, &at(from), &state, &at(to));
                if fidelity < 1.0 - TOLERANCE {
                    let text = if from == to { format!("the state of `{to}` did not survive.") } else { format!("the state of `{from}` did not arrive at `{to}`.") };
                    return Err(Verdict { details: vec![format!("fidelity with the original state: {fidelity:.3} (it should be 1)")], ..note(text) });
                }
            }
        }
        Ok(())
    }
}

/// Fidelity between the state the qubits `from` had in `before` (the others
/// were in `|0>`) and the one the qubits `to` have in `after`, whatever
/// happened to the rest: `<ψ| ρ_to |ψ>`.
fn moved(before: &[C64], from: &[usize], after: &[C64], to: &[usize]) -> f64 {
    let spread = |x: usize, places: &[usize]| places.iter().enumerate().fold(0, |sum, (k, q)| sum | (x >> k & 1) << q);
    let psi: Vec<C64> = (0..1usize << from.len()).map(|x| before[spread(x, from)]).collect();
    let mask = spread(usize::MAX, to);
    (0..after.len())
        .filter(|rest| rest & mask == 0)
        .map(|rest| {
            let part: Vec<C64> = (0..psi.len()).map(|x| after[rest | spread(x, to)]).collect();
            size(overlap(&psi, &part))
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The grader accepts every solution, and rejects every exercise as it is
    /// handed out.
    #[test]
    fn solutions_pass_and_starters_do_not() {
        let all = all();
        assert!(all.len() >= 28);
        for e in &all {
            let good = check(&e.id, &e.solution).unwrap();
            assert!(good.passed, "{}: {} {:?}", e.id, good.message, good.details);
            let empty = check(&e.id, &e.starter).unwrap();
            assert!(!empty.passed, "{}: the starting code already passes", e.id);
            assert!(!empty.message.contains("compile"), "{}: {}", e.id, empty.message);
        }
    }

    #[test]
    fn every_exercise_is_complete_and_in_english() {
        for e in all() {
            assert!([&e.topic, &e.title, &e.task, &e.why].iter().all(|t| !t.is_empty()), "{}: a header is missing", e.id);
            assert!(!e.hints.is_empty() && !e.starter.contains("//!"), "{}", e.id);
            assert!(["state", "unitary", "outputs"].contains(&e.check.as_str()) && (e.check == "outputs") == !e.cases.is_empty(), "{}", e.id);
        }
        for (name, text) in FILES {
            let padded = format!(" {} ", text.to_lowercase());
            assert!(![" que ", " los ", " las ", " para ", " del "].iter().any(|w| padded.contains(w)), "{name} has text in Spanish");
        }
    }

    fn verdict(id: &str, source: &str) -> Verdict {
        check(id, source).unwrap()
    }

    #[test]
    fn other_correct_answers_pass() {
        // Up to a global phase, by another road, or with a helper that is returned.
        assert!(verdict("103_minus", "qreg q[1]; h q[0]; z q[0];").passed);
        assert!(verdict("101_flip", "qreg q[1]; y q[0];").passed);
        assert!(verdict("207_cz", "qreg q[2]; h q[0]; cnot q[1], q[0]; h q[0];").passed);
        assert!(verdict("205_w", "qreg q[3]; qreg a[1]; ry(2 * asin(sqrt(1/3))) q[2]; x q[2]; ctrl(q[2]) h q[1]; x q[2]; x a[0]; cnot q[1], a[0]; cnot q[2], a[0]; swap a[0], q[0];").passed);
        assert!(verdict("304_clean_up", "qreg q[1]; creg c[1]; measure q[0] -> c[0]; while (c[0] == 1) { h q[0]; measure q[0] -> c[0]; }").passed);
    }

    #[test]
    fn an_answer_in_the_language_that_is_asked() {
        // From `.qr2` to OpenQASM: any OpenQASM that does the same, and only OpenQASM.
        let v = verdict("701_write_openqasm", "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[3] q;\nh q[0]; ctrl @ x q[0], q[1]; cx q[1], q[2]; h q[2]; ccx q[0], q[1], q[2]; h q[2];");
        assert!(v.passed, "{} {:?}", v.message, v.details);
        let v = verdict("701_write_openqasm", "qreg q[3]; h q[0]; cnot q[0], q[1]; cnot q[1], q[2]; ctrl(q[0], q[1]) z q[2];");
        assert!(v.message.contains("in OpenQASM 3"), "{}", v.message);
        // The usual slip: a range with the end of `.qr2`.
        let v = verdict("701_write_openqasm", "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[3] q;\nh q[0]; for int i in [0:2] { cx q[i], q[i + 1]; }");
        assert!(!v.passed && v.line == Some(4), "{}", v.message);
        assert!(verdict("701_write_openqasm", "OPENQASM 3.0;\nqubit[2] q;").message.contains("qubit[3] q;"));
        // And back.
        let v = verdict("702_read_openqasm", "qreg q[2]; ry(pi/3) q[0]; cnot q[0], q[1]; h q[0]; ctrl(q[1]) h q[0]; cnot q[0], q[1]; ry(-pi/2) q[0];");
        assert!(v.passed, "{} {:?}", v.message, v.details);
        let v = verdict("702_read_openqasm", "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q; x q[0];");
        assert!(v.message.contains("in .qr2"), "{}", v.message);
        // Decisions: the two corrections exchanged do not work.
        let half = find("703_decide_in_openqasm").unwrap().starter;
        let with = |end: &str| verdict("703_decide_in_openqasm", &format!("{half}\n{end}"));
        assert!(with("c = measure q[0:1]; if (c[1]) x q[2]; if (c[0]) z q[2];").passed);
        assert!(!with("c = measure q[0:1]; if (c[0]) x q[2]; if (c[1]) z q[2];").passed);
    }

    #[test]
    fn verdicts_say_what_is_wrong() {
        let v = verdict("102_plus", "qreg q[1]; x q[0]; h q[0];");
        assert!(!v.passed);
        assert_eq!(v.details, ["expected  0.707|0> + 0.707|1>", "yours     0.707|0> − 0.707|1>"]);
        // Right on the basis states, wrong on superpositions: only the phase is off.
        let v = verdict("206_swap", "qreg q[2]; cnot q[0], q[1]; cnot q[1], q[0]; cnot q[0], q[1]; cz q[0], q[1];");
        assert!(!v.passed && v.message.contains("|++>"), "{}", v.message);
        assert!(verdict("206_swap", "qreg q[2];\nswap q[0], q[1];").message.contains("not allowed"));
        // A comment is not code.
        assert!(verdict("206_swap", "// swap\nqreg q[2]; cnot q[0], q[1]; cnot q[1], q[0]; cnot q[0], q[1];").passed);
        let v = verdict("101_flip", "qreg q[1];\nxx q[0];");
        assert_eq!(v.line, Some(2));
        assert!(verdict("101_flip", "qreg r[1]; x r[0];").message.contains("Keep the registers"));
        assert!(verdict("101_flip", "qreg q[1]; creg c[1]; x q[0]; measure q[0] -> c[0];").message.contains("Do not measure"));
        assert!(verdict("101_flip", "qreg q[1]; qreg a[1]; x q[0]; h a[0];").message.contains("you added"));
        assert!(verdict("101_flip", "qreg q[1]; qreg a[20]; x q[0];").message.contains("up to 12"));
        assert!(verdict("505_grover", &find("505_grover").unwrap().solution.replace("measure", "x q[marked]; measure")).message.contains("cannot use `marked`"));
        assert!(check("999_nothing", "").is_err());
    }

    /// Guessing is not enough, and an answer that never ends is cut off.
    #[test]
    fn luck_and_endless_loops_do_not_pass() {
        assert!(!verdict("301_plus_or_minus", "qreg q[1]; creg c[1]; measure q[0] -> c[0];").passed);
        assert!(!verdict("303_parity", "qreg q[2]; qreg helper[1]; creg c[1]; creg d[2]; measure q -> d; if (d == 1) { x helper[0]; } if (d == 2) { x helper[0]; } measure helper[0] -> c[0];").passed);
        let v = verdict("304_clean_up", "qreg q[1]; creg c[1]; while (c[0] == 0) { x q[0]; x q[0]; }");
        assert!(v.message.contains("did not finish"), "{}", v.message);
    }
    /// The code that comes with an exercise is part of the question.
    #[test]
    fn the_given_code_cannot_be_removed_or_disabled() {
        let edited = |id: &str, from: &str, to: &str| {
            let solution = find(id).unwrap().solution;
            assert!(solution.contains(from), "{id}: `{from}`");
            verdict(id, &solution.replacen(from, to, 1))
        };
        assert!(edited("601_bit_flip", "{ x q[i]; }", "{ }").message.contains("Keep the code"));
        assert!(edited("601_bit_flip", "for i in 0..3 {", "/* for i in 0..3 {").message.contains("Keep the code"));
        assert!(edited("505_grover", "param marked = 2;", "param marked = 2; param mine = marked;").message.contains("cannot use"));
        let oracle = "if (f == 1) { cnot q[0], out[0]; }";
        assert!(edited("502_deutsch", oracle, &format!("if (0 == 1) {{ {oracle}")).message.contains("Keep the code"));
        assert!(!edited("401_superdense", "measure bob[0] -> c[1];", "").passed);
        // Another value of the parameter, other spaces and comments: all the same.
        assert!(edited("601_bit_flip", "param error = 0;", "param  error=2 ; // mine").passed);
    }

    /// The rules hold for OpenQASM too, where the lexer of QR2 stops at `@`.
    #[test]
    fn rules_apply_to_openqasm() {
        let v = verdict("206_swap", "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q;\nqubit[1] a;\nctrl @ x a[0], q[0];\nswap q[0], q[1];");
        assert!(v.message.contains("not allowed"), "{}", v.message);
        assert_eq!(v.line, Some(6));
        assert_eq!(uses("a /* a\na */ a // a\n\"a\" a_ a", "a"), (3, 3));
    }
}
