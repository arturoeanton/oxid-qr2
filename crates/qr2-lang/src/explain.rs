//! What each OpenQASM instruction does, in one line of plain English and with the
//! qubits and bits it names: `ctrl @ x q[0], q[1];` → "X on q[1] when q[0] is 1 (a CNOT)".
//!
//! It reads the text on its own, statement by statement, and never fails: it is for
//! programs that are being read or written, which may not be complete.

use crate::lexer::Pos;
use std::collections::HashMap;

/// The explanation of what is written from `from` up to `to` (included).
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub from: Pos,
    pub to: Pos,
    pub text: String,
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Word,
    Number,
    Text,
    Sign,
    /// `// @qr2 …`
    Directive,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: Kind,
    text: String,
    from: Pos,
    to: Pos,
    /// There is a space before it.
    space: bool,
}

/// An expression with more pieces than this is not taken apart.
const MANY: usize = 200;
/// Longest explanation, in letters.
const LONG: usize = 400;

/// What a name stands for.
#[derive(Clone)]
enum Name {
    /// Qubits, and how many if it is known; `None` in `one` is a single qubit without index.
    Qubits { size: Option<i64>, one: bool },
    Bits { size: Option<i64>, one: bool },
    Const(Option<f64>),
    Value,
    Gate,
}

struct Reader {
    toks: Vec<Tok>,
    i: usize,
    names: HashMap<String, Name>,
    notes: Vec<Note>,
}

/// The explanation of every statement of an OpenQASM program, in order.
pub fn explain(src: &str) -> Vec<Note> {
    let mut r = Reader { toks: tokens(src), i: 0, names: HashMap::new(), notes: Vec::new() };
    while r.i < r.toks.len() {
        let before = r.i;
        r.statement();
        r.i = r.i.max(before + 1);
    }
    r.notes
}

fn tokens(src: &str) -> Vec<Tok> {
    const SIGNS: &[&str] = &["<<=", ">>=", "**=", "&=", "|=", "^=", "%=", "**", "->", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "++", "+=", "-=", "*=", "/="];
    let c: Vec<char> = src.chars().collect();
    let mut out: Vec<Tok> = Vec::new();
    let (mut i, mut line, mut col, mut space) = (0, 1u32, 1u32, false);
    while i < c.len() {
        let rest = |s: &str| c[i..].iter().take(s.len()).copied().eq(s.chars());
        let run = |from: usize, test: &dyn Fn(char) -> bool| c[from..].iter().take_while(|ch| test(**ch)).count();
        let word = |ch: char| ch.is_alphanumeric() || ch == '_';
        let (len, kind) = match c[i] {
            ch if ch.is_whitespace() => (1, None),
            '/' if rest("//") => {
                let len = run(i, &|ch| ch != '\n');
                let text: String = c[i + 2..i + len].iter().collect();
                (len, text.trim_start().starts_with("@qr2 ").then_some(Kind::Directive))
            }
            '/' if rest("/*") => ((i + 2..c.len()).find(|k| c[*k] == '*' && c.get(k + 1) == Some(&'/')).map_or(c.len() - i, |k| k + 2 - i), None),
            ch if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit)) => {
                let mut len = run(i, &|ch| word(ch) || ch == '.');
                if matches!(c[i + len - 1], 'e' | 'E') && matches!(c.get(i + len), Some('+' | '-')) && c.get(i + len + 1).is_some_and(char::is_ascii_digit) {
                    len += 1 + run(i + len + 1, &|ch| ch.is_ascii_digit());
                }
                (len, Some(Kind::Number))
            }
            '"' => (2 + run(i + 1, &|ch| ch != '"' && ch != '\n'), Some(Kind::Text)),
            ch if word(ch) || ch == '#' || ch == '$' => (1 + run(i + 1, &word), Some(Kind::Word)),
            _ => (SIGNS.iter().find(|s| rest(s)).map_or(1, |s| s.len()), Some(Kind::Sign)),
        };
        let end = (i + len.max(1)).min(c.len());
        let from = Pos { line, col };
        let mut to = from;
        for ch in &c[i..end] {
            to = Pos { line, col };
            if *ch == '\n' {
                (line, col) = (line + 1, 1);
            } else {
                col += 1;
            }
        }
        match kind {
            Some(kind) => {
                out.push(Tok { kind, text: c[i..end].iter().collect(), from, to, space });
                space = false;
            }
            None => space = true,
        }
        i = end;
    }
    out
}

/// "a", "a and b", "a, b and c".
fn list(items: &[String], and: &str) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} {and} {last}", first.join(", ")),
    }
}
fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
/// The text as it is written, with `π` for `pi`.
fn text(toks: &[Tok]) -> String {
    let mut out = String::new();
    for (k, t) in toks.iter().enumerate() {
        if k > 0 && t.space {
            out.push(' ');
        }
        out += match t.text.as_str() {
            "pi" => "π",
            "tau" => "2π",
            other => other,
        };
    }
    out
}
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}
/// Splits at the commas (or another sign) that are not inside brackets.
fn split<'a>(toks: &'a [Tok], sign: &str) -> Vec<&'a [Tok]> {
    let (mut out, mut from, mut depth) = (Vec::new(), 0, 0);
    for (k, t) in toks.iter().enumerate() {
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            s if s == sign && depth == 0 => {
                out.push(&toks[from..k]);
                from = k + 1;
            }
            _ => {}
        }
    }
    if from < toks.len() || !out.is_empty() {
        out.push(&toks[from..]);
    }
    out
}
/// The bracket that closes the one at `open`.
fn closing(toks: &[Tok], open: usize) -> usize {
    let mut depth = 0;
    for (k, t) in toks.iter().enumerate().skip(open) {
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            _ => {}
        }
    }
    toks.len().saturating_sub(1)
}

impl Reader {
    fn is(&self, k: usize, text: &str) -> bool {
        self.toks.get(k).is_some_and(|t| t.kind != Kind::Text && t.text == text)
    }
    fn note(&mut self, from: usize, to: usize, text: String) {
        if let (Some(a), Some(b)) = (self.toks.get(from), self.toks.get(to.min(self.toks.len() - 1))) {
            if !text.is_empty() {
                let text = if text.chars().count() > LONG { text.chars().take(LONG).chain(['…']).collect() } else { text };
                self.notes.push(Note { from: a.from, to: b.to, text });
            }
        }
    }

    // ------------------------------------------------------------ values

    /// The value of a simple expression of numbers and constants.
    fn value(&self, toks: &[Tok]) -> Option<f64> {
        if toks.len() > MANY {
            return None;
        }
        let mut at = 0;
        let v = self.sum(toks, &mut at)?;
        (at == toks.len() && v.is_finite()).then_some(v)
    }
    fn sum(&self, t: &[Tok], at: &mut usize) -> Option<f64> {
        let mut v = self.product(t, at)?;
        while let Some(op @ ("+" | "-")) = t.get(*at).map(|t| t.text.as_str()) {
            *at += 1;
            let w = self.product(t, at)?;
            v = if op == "+" { v + w } else { v - w };
        }
        Some(v)
    }
    fn product(&self, t: &[Tok], at: &mut usize) -> Option<f64> {
        let mut v = self.atom(t, at)?;
        while let Some(op @ ("*" | "/" | "%")) = t.get(*at).map(|t| t.text.as_str()) {
            *at += 1;
            let w = self.atom(t, at)?;
            v = match op {
                "*" => v * w,
                "%" => v % w,
                // Between whole numbers the quotient is whole.
                _ if v.fract() == 0.0 && w.fract() == 0.0 => (v / w).trunc(),
                _ => v / w,
            };
        }
        Some(v)
    }
    fn atom(&self, t: &[Tok], at: &mut usize) -> Option<f64> {
        let tok = t.get(*at)?;
        *at += 1;
        let v = match (&tok.kind, tok.text.as_str()) {
            (_, "-") => -self.atom(t, at)?,
            (_, "(") => {
                let v = self.sum(t, at)?;
                if t.get(*at)?.text != ")" {
                    return None;
                }
                *at += 1;
                v
            }
            (Kind::Number, n) => n.replace('_', "").parse().ok()?,
            (Kind::Word, n) => match self.names.get(n)? {
                Name::Const(v) => (*v)?,
                _ => return None,
            },
            _ => return None,
        };
        if t.get(*at).is_some_and(|t| t.text == "**") {
            *at += 1;
            return Some(v.powf(self.atom(t, at)?));
        }
        Some(v)
    }
    fn whole(&self, toks: &[Tok]) -> Option<i64> {
        self.value(toks).filter(|v| v.fract() == 0.0 && v.abs() < 1e15).map(|v| v as i64)
    }

    // ------------------------------------------------------------ operands

    /// A qubit, a bit or a register, in words; and whether it is several.
    fn operand(&self, toks: &[Tok]) -> (String, bool) {
        let Some(first) = toks.first() else { return ("…".into(), false) };
        if let Some(n) = first.text.strip_prefix('$') {
            return (format!("physical qubit {n}"), false);
        }
        let name = self.names.get(&first.text);
        if toks.len() == 1 {
            return match name {
                Some(Name::Qubits { one: false, size }) => (if *size == Some(1) { format!("{}[0]", first.text) } else { format!("every qubit of {}", first.text) }, *size != Some(1)),
                Some(Name::Bits { one: false, size }) => (if *size == Some(1) { format!("{}[0]", first.text) } else { format!("every bit of {}", first.text) }, *size != Some(1)),
                _ => (first.text.clone(), false),
            };
        }
        // A range: `q[0:2]`, `q[0:2:6]`; or a set, `q[{0, 2}]`.
        if toks.len() > 3 && toks[1].text == "[" && closing(toks, 1) == toks.len() - 1 {
            let inside = &toks[2..toks.len() - 1];
            let parts = split(inside, ":");
            if parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() {
                return (format!("{0}[{1}] to {0}[{2}]", first.text, text(parts[0]), text(parts[1])), true);
            }
            if parts.len() > 1 || inside.first().is_some_and(|t| t.text == "{") {
                return (text(toks), true);
            }
        }
        (text(toks), false)
    }
    /// A condition or a value, in words.
    fn said(&self, toks: &[Tok]) -> String {
        if toks.len() > MANY {
            return "a long condition is met".into();
        }
        for (sign, word) in [("||", "or"), ("&&", "and")] {
            let parts = split(toks, sign);
            if parts.len() > 1 {
                return parts.iter().map(|p| self.said(p)).collect::<Vec<_>>().join(&format!(" {word} "));
            }
        }
        for (sign, word) in [("==", "is"), ("!=", "is not"), ("<=", "is at most"), (">=", "is at least"), ("<", "is less than"), (">", "is greater than")] {
            let parts = split(toks, sign);
            if let [a, b] = parts[..] {
                return format!("{} {word} {}", self.read(a), text(b).replace("true", "1").replace("false", "0"));
            }
        }
        match toks {
            [one, rest @ ..] if one.text == "!" => {
                let rest = if rest.first().is_some_and(|t| t.text == "(") && rest.len() > 1 && closing(rest, 0) == rest.len() - 1 { &rest[1..rest.len() - 1] } else { rest };
                if rest.iter().any(|t| matches!(t.text.as_str(), "==" | "&&" | "||" | "<" | ">" | "!=")) { format!("it is false that {}", self.said(rest)) } else { format!("{} is 0", self.read(rest)) }
            }
            [one, ..] if one.text == "(" && toks.len() > 1 && closing(toks, 0) == toks.len() - 1 => format!("({})", self.said(&toks[1..toks.len() - 1])),
            [one] if matches!(one.text.as_str(), "true" | "false") => format!("{} (always)", one.text),
            _ => format!("{} is not 0", self.read(toks)),
        }
    }
    /// A register of bits is read as a number.
    fn read(&self, toks: &[Tok]) -> String {
        match toks {
            [one] if matches!(self.names.get(&one.text), Some(Name::Bits { one: false, size }) if *size != Some(1)) => format!("{}, read as a number,", one.text),
            _ => text(toks),
        }
    }

    // ------------------------------------------------------------ statements

    /// Up to the `;` or the `{` that ends a statement or the head of a block.
    fn end(&self) -> usize {
        let mut depth = 0;
        for k in self.i..self.toks.len() {
            let t = &self.toks[k];
            match t.text.as_str() {
                _ if t.kind == Kind::Text || t.kind == Kind::Directive => {}
                "(" | "[" => depth += 1,
                ")" | "]" => depth -= 1,
                // `in {0, 2}` and `= {1, 2}` are values.
                "{" if depth > 0 || (k > 0 && matches!(self.toks[k - 1].text.as_str(), "in" | "=" | ",")) => depth += 1,
                "}" if depth > 0 => depth -= 1,
                "{" | ";" if depth <= 0 => return k,
                "}" => return k.saturating_sub(1).max(self.i),
                _ => {}
            }
        }
        self.toks.len() - 1
    }

    fn statement(&mut self) {
        let at = self.i;
        let first = self.toks[at].clone();
        if first.kind == Kind::Directive {
            self.note(at, at, directive(&first.text));
            self.i = at + 1;
            return;
        }
        if first.kind != Kind::Word && first.text != "@" {
            self.i = at + 1;
            return;
        }
        let word = first.text.as_str();
        // `if (…)`, `while (…)` and `for … in …` may be followed by a statement without braces.
        if matches!(word, "if" | "while") && self.is(at + 1, "(") {
            let close = at + 1 + closing(&self.toks[at + 1..], 0);
            let said = self.said(&self.toks[at + 2..close.max(at + 2)]);
            let said = if word == "if" { format!("What follows happens only if {said}.") } else { format!("Repeats what follows while {said}. The condition is looked at again before each turn.") };
            self.note(at, close, said.replace(",.", ".").replace(", .", "."));
            self.i = close + 1;
            return;
        }
        if word == "else" {
            self.note(at, at, "Otherwise: this happens when the condition above is not met.".into());
            self.i = at + 1;
            return;
        }
        if word == "for" {
            return self.for_loop(at);
        }
        let end = self.end();
        let toks = self.toks[at..=end].to_vec();
        let body: &[Tok] = if matches!(toks.last().map(|t| t.text.as_str()), Some(";" | "{")) { &toks[..toks.len() - 1] } else { &toks };
        let said = self.explain(word, body);
        self.note(at, end, said);
        self.i = end + 1;
        // The body of a calibration is another language.
        if matches!(word, "defcal" | "cal") && self.is(end, "{") {
            self.i = closing(&self.toks, end) + 1;
        }
    }

    fn for_loop(&mut self, at: usize) {
        let toks = &self.toks;
        let Some(within) = (at..toks.len().min(at + 12)).find(|k| self.is(*k, "in")) else {
            self.i = at + 1;
            return;
        };
        let var = toks[within - 1].text.clone();
        let open = within + 1;
        let (close, turns) = if self.is(open, "[") || self.is(open, "{") {
            let close = open + closing(&toks[open..], 0);
            let inside = &toks[open + 1..close.max(open + 1)];
            let turns = if self.is(open, "{") {
                let parts: Vec<String> = split(inside, ",").iter().map(|p| text(p)).collect();
                format!("{var} = {} ({})", list(&parts, "and"), plural(parts.len(), "time"))
            } else {
                let parts = split(inside, ":");
                let (from, step, to) = match parts[..] {
                    [a, b] => (a, None, b),
                    [a, s, b] => (a, Some(s), b),
                    _ => (inside, None, inside),
                };
                let known = (|| Some((self.whole(from)?, step.map_or(Some(1), |s| self.whole(s))?, self.whole(to)?)))();
                match known {
                    Some((a, s, b)) if s != 0 => {
                        let count = if (b - a) * s.signum() < 0 { 0 } else { (b - a) / s + 1 };
                        let value = |k: i64| (a + k * s).to_string();
                        match count {
                            0 => format!("{var} from {a} to {b}: no turns at all"),
                            1..=4 => format!("{var} = {} ({})", list(&(0..count).map(value).collect::<Vec<_>>(), "and"), plural(count as usize, "time")),
                            _ => format!("{var} = {}, {}, {} … {} ({count} times)", value(0), value(1), value(2), value(count - 1)),
                        }
                    }
                    _ => format!("{var} from {} to {}, both included{}", text(from), text(to), step.map_or(String::new(), |s| format!(", in steps of {}", text(s)))),
                }
            };
            (close, turns)
        } else {
            (open, format!("{var} being each element of {}", toks.get(open).map_or("", |t| t.text.as_str())))
        };
        self.names.insert(var, Name::Value);
        self.note(at, close, format!("Repeats what follows with {turns}."));
        self.i = close + 1;
    }

    /// `[n]` after a type: its size, as text and as a number.
    fn size(&self, toks: &[Tok], at: usize) -> Option<(String, Option<i64>, usize)> {
        if !toks.get(at).is_some_and(|t| t.text == "[") {
            return None;
        }
        let close = at + closing(&toks[at..], 0);
        let inside = &toks[at + 1..close.max(at + 1)];
        Some((text(inside), self.whole(inside), close + 1))
    }

    fn explain(&mut self, word: &str, toks: &[Tok]) -> String {
        let rest = &toks[1..];
        match word {
            "OPENQASM" => format!("The language of this file: OpenQASM, version {}.", text(rest)),
            "include" => match rest.first().map(|t| t.text.trim_matches('"').to_string()).as_deref() {
                Some("stdgates.inc" | "qelib1.inc") => "Brings in the standard gates: h, x, cx, rz, swap…".into(),
                Some("qr2.inc") => "Brings in the gates that oxid-qr2 adds: Fourier transforms (qft_n), modular arithmetic and Grover oracles.".into(),
                Some(other) => format!("Brings in what the file {other} defines."),
                None => String::new(),
            },
            "qubit" | "bit" | "qreg" | "creg" => self.register(word, toks),
            "output" => format!("{} is a result of the program.", rest.last().map_or("It", |t| &t.text)),
            "input" => {
                let name = rest.last().map_or(String::new(), |t| t.text.clone());
                self.names.insert(name.clone(), Name::Value);
                format!("{name} is given from outside each time the program runs.")
            }
            "const" | "int" | "uint" | "float" | "angle" | "bool" | "complex" | "duration" | "stretch" | "array" => self.variable(word, toks),
            "let" => self.alias(rest),
            "gate" | "def" => self.definition(word, rest),
            "defcal" | "cal" | "defcalgrammar" => "A calibration: how a device makes a gate with pulses. A simulator does not need it.".into(),
            "extern" => format!("{} is a function that runs outside this program.", rest.first().map_or("It", |t| &t.text)),
            "pragma" | "#pragma" | "@" => "A note for some tools. The others skip it.".into(),
            "return" => match rest {
                [] => "Ends the subroutine.".into(),
                [m, q @ ..] if m.text == "measure" => format!("Measures {} and gives the result back to the caller.", self.operand(q).0),
                _ => format!("Ends the subroutine and gives back {}.", text(rest)),
            },
            "break" => "Leaves the loop at once.".into(),
            "continue" => "Goes on with the next turn of the loop.".into(),
            "end" => "Ends the program here.".into(),
            "switch" => {
                let inside = if rest.first().is_some_and(|t| t.text == "(") { &rest[1..rest.len().max(2) - 1] } else { rest };
                format!("Chooses one of the cases below by the value of {}.", text(inside))
            }
            "case" => format!("When the value is {}.", list(&split(rest, ",").iter().map(|p| text(p)).collect::<Vec<_>>(), "or")),
            "default" => "When the value is none of the ones above.".into(),
            "measure" => {
                let arrow = split(rest, "->");
                match arrow[..] {
                    [q, c] => self.measure(q, Some(c)),
                    _ => self.measure(rest, None),
                }
            }
            "reset" => {
                let (q, many) = self.operand(rest);
                format!("Puts {q} back to |0>, whatever {} before.", if many { "they were" } else { "it was" })
            }
            "barrier" => {
                let q = if rest.is_empty() { "any qubit".to_string() } else { list(&split(rest, ",").iter().map(|q| self.operand(q).0).collect::<Vec<_>>(), "or") };
                format!("A wall: no tool may move or join gates across this point on {q}. It does nothing to the state.")
            }
            "nop" => format!("Does nothing, but counts {} as used here.", list(&split(rest, ",").iter().map(|q| self.operand(q).0).collect::<Vec<_>>(), "and")),
            "delay" => {
                let (time, next) = self.size(toks, 1).map_or((String::new(), 1), |(t, _, n)| (t, n));
                let q = split(&toks[next..], ",").iter().map(|q| self.operand(q).0).collect::<Vec<_>>();
                format!("Leaves {} alone for {time}. On a device, qubits lose information while they wait.", if q.is_empty() { "every qubit".into() } else { list(&q, "and") })
            }
            "box" => format!("The instructions inside stay together: gates are not moved in or out.{}", self.size(toks, 1).map_or(String::new(), |(t, ..)| format!(" They take {t} in all."))),
            _ => self.action(toks),
        }
    }

    fn register(&mut self, word: &str, toks: &[Tok]) -> String {
        let quantum = word.starts_with('q');
        let old = word.ends_with("reg");
        let (name_at, size) = if old { (1, self.size(toks, 2)) } else { let s = self.size(toks, 1); (s.as_ref().map_or(1, |s| s.2), s) };
        let Some(name) = toks.get(name_at).map(|t| t.text.clone()) else { return String::new() };
        let known = size.as_ref().and_then(|s| s.1);
        self.names.insert(name.clone(), if quantum { Name::Qubits { size: known, one: size.is_none() } } else { Name::Bits { size: known, one: size.is_none() } });
        let what = if quantum { "qubit" } else { "classical bit" };
        let state = if quantum { "|0>" } else { "0" };
        let after = toks.get(name_at + 1..).unwrap_or(&[]);
        let mut out = match (&size, known) {
            (None, _) => format!("One {what} called {name}. It starts {}{state}.", if quantum { "in " } else { "at " }),
            (Some(_), Some(1)) => format!("One {what}, {name}[0]. It starts {}{state}.", if quantum { "in " } else { "at " }),
            (Some((written, ..)), Some(n)) => {
                let n_text = if *written == n.to_string() { written.clone() } else { format!("{written} = {n}") };
                let (between, all) = if n == 2 { ("and", "both") } else { ("to", "all") };
                format!("{n_text} {what}s, {name}[0] {between} {name}[{}]. They {all} start {}{state}.", n - 1, if quantum { "in " } else { "at " })
            }
            (Some((written, ..)), None) => format!("{written} {what}s called {name}, the first one {name}[0]. They all start {}{state}.", if quantum { "in " } else { "at " }),
        };
        match after {
            [eq, m, q @ ..] if !old && eq.text == "=" && m.text == "measure" => {
                let from = self.operand(q).0;
                out = format!("Measures {from} and keeps the result in {}.", if size.is_some() { format!("{name}, {}", if known == Some(1) { "a new bit".to_string() } else { "new classical bits".into() }) } else { format!("{name}, a new classical bit") });
            }
            [eq, v @ ..] if !old && eq.text == "=" && !v.is_empty() => out = format!("{} It is set to {}.", out.split(". ").next().map_or(String::new(), |s| format!("{s}.")), text(v)),
            _ => {}
        }
        out
    }

    fn variable(&mut self, word: &str, toks: &[Tok]) -> String {
        let fixed = word == "const";
        let kind_at = usize::from(fixed);
        let kind = toks.get(kind_at).map_or("", |t| t.text.as_str());
        // `array[int[32], 4] a`: the last size is the number of elements.
        let after = self.size(toks, kind_at + 1).map_or(kind_at + 1, |s| s.2);
        let Some(name) = toks.get(after).map(|t| t.text.clone()) else { return String::new() };
        let value = toks.get(after + 2..).unwrap_or(&[]);
        let written = text(value);
        if fixed {
            let v = self.value(value);
            self.names.insert(name.clone(), Name::Const(v));
            let result = v.map(|v| format!("{v}")).filter(|v| *v != written).map_or(String::new(), |v| format!(" = {v}"));
            return format!("{name} is always {written}{result}: a constant, which the program cannot change.");
        }
        self.names.insert(name.clone(), Name::Value);
        let what = match kind {
            "int" => "a whole number",
            "uint" => "a whole number, 0 or more,",
            "float" => "a number with decimals",
            "angle" => "an angle",
            "bool" => "true or false",
            "duration" | "stretch" => "a time",
            "complex" => "a complex number",
            "array" => {
                let count = self.size(toks, kind_at + 1).and_then(|(..)| split(&toks[kind_at + 2..after - 1], ",").last().map(|t| text(t))).unwrap_or_default();
                return format!("{name} is a list of {count} values, {name}[0] the first.{}", if written.is_empty() { String::new() } else { format!(" It starts as {written}.") });
            }
            _ => "a value",
        };
        match value {
            [] => format!("{name} is {what} that the program can change while it runs.").replace(",.", "."),
            [m, q @ ..] if m.text == "measure" => format!("Measures {} and keeps the result in {name}, {}.", self.operand(q).0, what.trim_end_matches(',')),
            _ => format!("{name} is {what} that starts as {written}. The program can change it while it runs."),
        }
    }

    fn alias(&mut self, rest: &[Tok]) -> String {
        let (Some(name), Some(what)) = (rest.first().map(|t| t.text.clone()), rest.get(2..)) else { return String::new() };
        let parts: Vec<String> = split(what, "++").iter().map(|p| self.operand(p).0).collect();
        self.names.insert(name.clone(), Name::Qubits { size: None, one: false });
        format!("{name} is another name for {}. Nothing is copied.", parts.join(" followed by "))
    }

    fn definition(&mut self, word: &str, rest: &[Tok]) -> String {
        let Some(name) = rest.first().map(|t| t.text.clone()) else { return String::new() };
        self.names.insert(name.clone(), Name::Gate);
        let (params, after) = if rest.get(1).is_some_and(|t| t.text == "(") {
            let close = 1 + closing(&rest[1..], 0);
            (split(&rest[2..close.max(2)], ","), close + 1)
        } else {
            (vec![], 1)
        };
        if word == "gate" {
            let qubits: Vec<String> = split(rest.get(after..).unwrap_or(&[]), ",").iter().map(|q| text(q)).collect();
            for q in &qubits {
                self.names.insert(q.clone(), Name::Qubits { size: Some(1), one: true });
            }
            let angles: Vec<String> = params.iter().map(|p| text(p)).collect();
            for a in &angles {
                self.names.insert(a.clone(), Name::Value);
            }
            let with = if angles.is_empty() { String::new() } else { format!(" and {} ({})", plural(angles.len(), "angle"), angles.join(", ")) };
            return format!("A new gate, {name}, on {} ({}){with}. What is inside happens each time the gate is used.", plural(qubits.len(), "qubit"), qubits.join(", "));
        }
        let mut takes = Vec::new();
        for p in &params {
            let Some(last) = p.last() else { continue };
            let several = p.iter().any(|t| t.text == "[") && matches!(p[0].text.as_str(), "qubit" | "bit");
            let known = self.size(p, 1).and_then(|s| s.1);
            let kind = match p[0].text.as_str() {
                "qubit" => Name::Qubits { size: known, one: !several },
                "bit" => Name::Bits { size: known, one: !several },
                _ => Name::Value,
            };
            self.names.insert(last.text.clone(), kind);
            takes.push(last.text.clone());
        }
        let gives = rest.iter().position(|t| t.text == "->").map_or("", |_| " and gives back a value");
        format!("A subroutine, {name}{}{gives}. What is inside happens each time it is called.", if takes.is_empty() { String::new() } else { format!(", that takes {}", list(&takes, "and")) })
    }

    fn measure(&self, q: &[Tok], c: Option<&[Tok]>) -> String {
        let (from, many) = self.operand(q);
        match c {
            None => format!("Measures {from}. The result is not kept."),
            Some(c) if many => {
                let whole = c.len() == 1;
                format!("Measures {from} and keeps the results, 0 or 1, in {}.", if whole { format!("{}: the first in {0}[0], and so on", c[0].text) } else { self.operand(c).0 })
            }
            Some(c) => format!("Measures {from} and keeps the result, 0 or 1, in {}.", if c.len() == 1 { self.operand(c).0.replace("every bit of ", "") } else { text(c) }),
        }
    }

    /// An assignment, a call, or a gate.
    fn action(&self, toks: &[Tok]) -> String {
        for sign in ["=", "+=", "-=", "*=", "/=", "%=", "**=", "<<=", ">>=", "&=", "|=", "^="] {
            let parts = split(toks, sign);
            let [target, value] = parts[..] else { continue };
            let name = text(target);
            return match (sign, value) {
                (_, [m, q @ ..]) if m.text == "measure" => self.measure(q, Some(target)),
                ("=", [f, open, ..]) if open.text == "(" && matches!(self.names.get(&f.text), Some(Name::Gate)) => format!("Runs the subroutine {} and keeps what it gives back in {name}.", f.text),
                ("=", _) => format!("From now on {name} is {}.", text(value)),
                ("+=", _) => format!("Adds {} to {name}.", text(value)),
                ("-=", _) => format!("Takes {} away from {name}.", text(value)),
                ("*=", _) => format!("Multiplies {name} by {}.", text(value)),
                ("/=", _) => format!("Divides {name} by {}.", text(value)),
                _ => format!("From now on {name} is {name} {} {}.", sign.trim_end_matches('='), text(value)),
            };
        }
        self.gate(toks)
    }

    fn gate(&self, toks: &[Tok]) -> String {
        // Modifiers, from the outside in.
        let (mut k, mut controls, mut inverse, mut powers) = (0, Vec::new(), false, Vec::new());
        while let Some(m) = toks.get(k).filter(|t| matches!(t.text.as_str(), "ctrl" | "negctrl" | "inv" | "pow")) {
            let (arg, next) = if toks.get(k + 1).is_some_and(|t| t.text == "(") {
                let close = k + 1 + closing(&toks[k + 1..], 0);
                (Some(&toks[k + 2..close.max(k + 2)]), close + 1)
            } else {
                (None, k + 1)
            };
            if !toks.get(next).is_some_and(|t| t.text == "@") {
                break;
            }
            match m.text.as_str() {
                "inv" => inverse = !inverse,
                "pow" => powers.push(arg.map_or(String::new(), text)),
                kind => {
                    let n = arg.map_or(Some(1), |a| self.whole(a)).unwrap_or(1).clamp(0, 64);
                    controls.extend((0..n).map(|_| kind == "ctrl"));
                }
            }
            k = next + 1;
        }
        let Some(name) = toks.get(k).filter(|t| t.kind == Kind::Word).map(|t| t.text.as_str()) else { return String::new() };
        let (params, after) = if toks.get(k + 1).is_some_and(|t| t.text == "(") {
            let close = k + 1 + closing(&toks[k + 1..], 0);
            (split(&toks[k + 2..close.max(k + 2)], ",").iter().map(|p| text(p)).collect::<Vec<_>>(), close + 1)
        } else {
            (vec![], k + 1)
        };
        let args: Vec<(String, bool)> = split(toks.get(after..).unwrap_or(&[]), ",").iter().map(|q| self.operand(q)).collect();
        let known = !matches!(self.names.get(name), Some(Name::Gate));
        // `f(q, 3);` is a call, with everything between its brackets.
        if args.is_empty() && name != "gphase" {
            return if params.is_empty() { String::new() } else { format!("Runs the subroutine {name} with {}.", list(&params, "and")) };
        }
        // Gates that carry their own controls: `cx` is `ctrl @ x`.
        let (base, own) = if !known { (name, 0) } else {
            match name {
                "cx" | "CX" | "cnot" => ("x", 1),
                "cy" => ("y", 1),
                "cz" => ("z", 1),
                "ch" => ("h", 1),
                "cp" | "cphase" | "cu1" => ("p", 1),
                "crx" => ("rx", 1),
                "cry" => ("ry", 1),
                "crz" => ("rz", 1),
                "cu" | "cu3" => ("U", 1),
                "csx" => ("sx", 1),
                "cswap" => ("swap", 1),
                "ccx" | "toffoli" => ("x", 2),
                "c3x" => ("x", 3),
                "c4x" => ("x", 4),
                other => (other, 0),
            }
        };
        controls.extend((0..own).map(|_| true));
        let split_at = controls.len().min(args.len());
        let (when, on) = args.split_at(split_at);
        let many = on.iter().any(|a| a.1) || when.iter().any(|a| a.1);
        let target = list(&on.iter().map(|a| a.0.clone()).collect::<Vec<_>>(), "and");
        let angle = |k: usize| params.get(k).map_or("…", String::as_str);
        // The inverse of some gates is known by another description.
        let own_inverse = known && matches!(base, "x" | "y" | "z" | "h" | "id" | "swap");
        let turned = |a: &str| if inverse && !own_inverse { a.strip_prefix('-').filter(|r| !r.contains([' ', '+', '-'])).map_or(if a.contains([' ', '+', '-']) { format!("-({a})") } else { format!("-{a}") }, str::to_string) } else { a.to_string() };
        let phase = |by: String| format!("Turns the phase of the |1> part of {target} by {by}");
        let mut simple = known;
        let said = match base {
            _ if !known => { simple = false; String::new() }
            "x" => if controls.is_empty() { format!("X on {target}: 0 becomes 1 and 1 becomes 0") } else { format!("X on {target}") },
            "y" => if controls.is_empty() { format!("Y on {target}: a flip of the bit and of the phase") } else { format!("Y on {target}") },
            "z" => if controls.is_empty() { format!("Z on {target}: the sign of its |1> part changes") } else { format!("Z on {target}") },
            "h" => if controls.is_empty() { format!("Hadamard on {target}: |0> or |1> becomes an equal mix of both, and a second H undoes it") } else { format!("Hadamard on {target}") },
            "s" => phase(turned("π/2")),
            "sdg" => phase(turned("-π/2")),
            "t" => phase(turned("π/4")),
            "tdg" => phase(turned("-π/4")),
            "p" | "phase" | "u1" => phase(turned(angle(0))),
            "sx" => format!("Half of an X on {target}{}: two of them make a whole one", if inverse { ", undone" } else { "" }),
            "sxdg" => format!("Half of an X on {target}{}", if inverse { "" } else { ", undone" }),
            "rx" | "ry" | "rz" => format!("Rotates {target} by {} around the {} axis", turned(angle(0)), base[1..].to_uppercase()),
            "rxx" | "ryy" | "rzz" => format!("Rotates {target} together by {} around the {} axis, which entangles them", turned(angle(0)), base[1..].to_uppercase()),
            "id" => format!("Does nothing to {target}"),
            "swap" => match on { [a, b] => format!("Swaps {} and {}", a.0, b.0), _ => format!("Swaps {target}") },
            "U" | "u" | "u3" if params.len() >= 3 => { simple = false; format!("Any one-qubit gate, on {target}: θ = {}, φ = {}, λ = {}{}", angle(0), angle(1), angle(2), params.get(3).map_or(String::new(), |g| format!(", and a phase of {g}"))) }
            "gphase" => if when.is_empty() { format!("Turns the phase of the whole state by {}. No measurement can see it", turned(angle(0))) } else { format!("Turns the phase by {}", turned(angle(0))) },
            _ => { simple = false; library(base, &params, on).unwrap_or_default() }
        };
        let described = !said.is_empty();
        let mut out = if described { said } else { format!("The gate {name}{} on {target}", if params.is_empty() { String::new() } else { format!(" ({})", params.join(", ")) }) };
        if inverse && !simple {
            out = format!("The inverse of this: {}", small(&out));
        }
        if powers.len() > 4 {
            powers = vec!["of several numbers, one after another,".into()];
        }
        for p in powers.iter().rev() {
            out = match p.parse::<u32>() {
                Ok(n) => format!("{} in a row: {}", plural(n as usize, "time"), small(&out)),
                Err(_) => format!("The power {p} of this: {}", small(&out)),
            };
        }
        if !when.is_empty() {
            let ones: Vec<String> = when.iter().zip(&controls).filter(|(_, one)| **one).map(|(a, _)| a.0.clone()).collect();
            let zeros: Vec<String> = when.iter().zip(&controls).filter(|(_, one)| !**one).map(|(a, _)| a.0.clone()).collect();
            let pairs = on.iter().any(|a| a.1);
            let is = |v: &[String], state: u8| if v.is_empty() { None } else if let Some(one) = v.first().filter(|o| v.len() == 1 && when.iter().any(|a| a.1 && a.0 == **o)) {
                // One use of the gate for each qubit of the register.
                Some(if pairs { format!("the matching one in {} is {state}", one.trim_start_matches("every qubit of ")) } else { format!("a qubit of {} is {state}, once for each of them", one.trim_start_matches("every qubit of ")) })
            } else if v.len() == 1 && !v[0].starts_with("every") && !v[0].contains(" to ") { Some(format!("{} is {state}", v[0])) } else { Some(format!("{} are {state}", list(v, "and"))) };
            out += &format!(" when {}", [is(&ones, 1), is(&zeros, 0)].into_iter().flatten().collect::<Vec<_>>().join(" and "));
            if powers.is_empty() && zeros.is_empty() && known && !many {
                out += match (base, when.len()) {
                    ("x", 1) => " (a CNOT)",
                    ("x", 2) => " (a Toffoli)",
                    ("swap", 1) => " (a Fredkin)",
                    _ => "",
                };
            }
        }
        // A whole register: one after another, or pair by pair.
        if many && args.len() > 1 && !out.contains("matching") {
            out += if args.iter().filter(|a| a.1).count() > 1 { ". They go in pairs: first with first, second with second…" } else { "" };
        }
        if out.ends_with('…') || out.ends_with('.') { out } else { capital(&out) + "." }
    }
}

/// In the middle of a sentence. The names of the gates stay as they are.
fn small(s: &str) -> String {
    let mut c = s.chars();
    match (c.next(), c.clone().next()) {
        (Some(f), Some(next)) if next != ' ' && !s.starts_with("Hadamard") => f.to_lowercase().chain(c).collect(),
        _ => s.to_string(),
    }
}

/// The gates of `qr2.inc`.
fn library(name: &str, params: &[String], on: &[(String, bool)]) -> Option<String> {
    let numbers: Vec<&str> = name.split('_').filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).collect();
    let kind = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    let all: Vec<String> = on.iter().map(|q| q.0.clone()).collect();
    let span = |v: &[String]| if v.len() > 2 { format!("{} to {}", v[0], v[v.len() - 1]) } else { list(v, "and") };
    let size: usize = numbers.last()?.parse().ok()?;
    Some(match (kind, &numbers[..]) {
        ("qft", [_]) => format!("Quantum Fourier transform of {}", span(&all)),
        ("fourier", [_]) => format!("Quantum Fourier transform of {}, without the swaps at its end", span(&all)),
        ("add", [_]) => format!("Adds the number of the angle {} to {}, which are in Fourier space", params.first()?, span(&all)),
        ("cadd_mod" | "ccadd_mod", [_]) => {
            let c = if kind == "cadd_mod" { 1 } else { 2 };
            let (when, rest) = all.split_at(c.min(all.len()));
            format!("Adds a number to {}, modulo another, when {} {} 1. {} is a helper", span(&rest[..size.min(rest.len())]), list(when, "and"), if c == 1 { "is" } else { "are" }, all.last()?)
        }
        ("cmod_mul", [a, n]) if all.len() > 4 => format!("Multiplies the number in {} by {a}, modulo {n}, when {} is 1. The other qubits are helpers", span(&all[1..5]), all[0]),
        ("mod_exp", [a, n]) if all.len() > 5 => format!("Multiplies the number in {} by {a} to the power x, modulo {n}, with x in {}. The other qubits are helpers", span(&all[2..6]), span(&all[..2])),
        ("oracle", [_]) => {
            let bits: Vec<Option<u32>> = params.iter().map(|p| match p.as_str() { "π" => Some(1), "0" => Some(0), _ => None }).collect();
            let value = bits.iter().enumerate().try_fold(0u32, |v, (k, b)| b.map(|b| v | b << k));
            format!("Changes the sign of {} in {}: the one that is searched for", value.map_or("one value".to_string(), |v| format!("the value {v}")), span(&all))
        }
        ("diffuser", [_]) => format!("Reflects every amplitude of {} about their average: the marked value grows", span(&all)),
        _ => return None,
    })
}

fn directive(comment: &str) -> String {
    let rest = comment.trim_start_matches('/').trim_start().trim_start_matches("@qr2").trim();
    let (word, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    match word {
        "breakpoint" => "The IDE stops here and shows this message. For other tools it is only a comment.".into(),
        "ui" => "The form that oxid-qr2 shows next to the program. For other tools it is only a comment.".into(),
        "default" => format!("The value used for {} when nobody gives one.", arg.split_whitespace().next().unwrap_or("it")),
        "param" => format!("{} is a parameter in `.qr2`, although here it is a constant.", arg.split_whitespace().next().unwrap_or("This")),
        "formula" => "How the next constant was worked out in `.qr2`.".into(),
        "source" => "The `.qr2` that the lines below were written from. oxid-qr2 uses it on the way back.".into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said of the last statement.
    fn last(src: &str) -> String {
        explain(src).last().unwrap().text.clone()
    }

    #[test]
    fn gates_with_their_qubits() {
        for (code, said) in [
            ("ctrl @ x q[0], q[1];", "X on q[1] when q[0] is 1 (a CNOT)."),
            ("cx q[0], q[1];", "X on q[1] when q[0] is 1 (a CNOT)."),
            ("ctrl(2) @ x q[0], q[1], q[2];", "X on q[2] when q[0] and q[1] are 1 (a Toffoli)."),
            ("ctrl @ negctrl @ x q[0], q[1], q[2];", "X on q[2] when q[0] is 1 and q[1] is 0."),
            ("cx q, r;", "X on every qubit of r when the matching one in q is 1."),
            ("cx q, r[0];", "X on r[0] when a qubit of q is 1, once for each of them."),
            ("inv @ s q[0];", "Turns the phase of the |1> part of q[0] by -π/2."),
            ("cp(-pi/4) q[0], q[1];", "Turns the phase of the |1> part of q[1] by -π/4 when q[0] is 1."),
            ("pow(3) @ x q[0];", "3 times in a row: X on q[0]: 0 becomes 1 and 1 becomes 0."),
            ("rx(pi/2) $4;", "Rotates physical qubit 4 by π/2 around the X axis."),
            ("cswap q[0], q[1], q[2];", "Swaps q[1] and q[2] when q[0] is 1 (a Fredkin)."),
            ("gate mine a, b { cx a, b; }\nmine q[0], q[1];", "The gate mine on q[0] and q[1]."),
            // A gate of the program hides the standard one.
            ("gate h a { x a; }\nh q[0];", "The gate h on q[0]."),
            ("inv @ qft_3 q[0], q[1], q[2];", "The inverse of this: quantum Fourier transform of q[0] to q[2]."),
            ("oracle_3(pi, 0, pi) q[0], q[1], q[2];", "Changes the sign of the value 5 in q[0] to q[2]: the one that is searched for."),
        ] {
            assert_eq!(last(&format!("qubit[4] q;\nqubit[4] r;\n{code}")), said, "{code}");
        }
    }

    #[test]
    fn everything_else() {
        for (code, said) in [
            ("const int n = 3;\nqubit[n + 1] q;", "n + 1 = 4 qubits, q[0] to q[3]. They all start in |0>."),
            ("bit c = measure q[1];", "Measures q[1] and keeps the result in c, a new classical bit."),
            ("c = measure q;", "Measures every qubit of q and keeps the results, 0 or 1, in c: the first in c[0], and so on."),
            ("measure q[0] -> c[0];", "Measures q[0] and keeps the result, 0 or 1, in c[0]."),
            ("reset q[0];", "Puts q[0] back to |0>, whatever it was before."),
            ("barrier q[0], q[1];", "A wall: no tool may move or join gates across this point on q[0] or q[1]. It does nothing to the state."),
            ("if (c == 2) {", "What follows happens only if c, read as a number, is 2."),
            ("if (!c[0] && c[1]) {", "What follows happens only if c[0] is 0 and c[1] is not 0."),
            ("for uint i in [0:2:6] {", "Repeats what follows with i = 0, 2, 4 and 6 (4 times)."),
            ("for int i in {1, 5} {", "Repeats what follows with i = 1 and 5 (2 times)."),
            ("while (c[0] == 0) {", "Repeats what follows while c[0] is 0. The condition is looked at again before each turn."),
            ("switch (c) {", "Chooses one of the cases below by the value of c."),
            ("case 1, 2 {", "When the value is 1 or 2."),
            ("let pair = q[0:1];", "pair is another name for q[0] to q[1]. Nothing is copied."),
            ("delay[100ns] q[0];", "Leaves q[0] alone for 100ns. On a device, qubits lose information while they wait."),
            ("input float theta;", "theta is given from outside each time the program runs."),
            ("uint[8] k = 1;", "k is a whole number, 0 or more, that starts as 1. The program can change it while it runs."),
            ("k <<= 1;", "From now on k is k << 1."),
        ] {
            assert_eq!(last(&format!("qubit[4] q;\nbit[4] c;\n{code}")), said, "{code}");
        }
    }

    #[test]
    fn never_fails_and_says_where() {
        let src = "OPENQASM 3.0;\nqubit[2] q; /* α */ h q[0]; cx q[0],\n  q[1];\n";
        let notes = explain(src);
        let at = |n: &Note| (n.from.line, n.from.col, n.to.line, n.to.col);
        assert_eq!(notes.iter().map(at).collect::<Vec<_>>(), [(1, 1, 1, 13), (2, 1, 2, 11), (2, 21, 2, 27), (2, 29, 3, 7)]);
        // Cut at any point, or with any piece missing.
        let full = "gate g(a) x, y { ctrl(2) @ inv @ U(a, 0, -pi) x, y; }\ndef f(int[4] n, qubit[2] q) -> bit { return measure q[0]; }\nfor int i in [0:3] { if (c[i] == 1) x q[i]; else pow(2) @ z q; }\nswitch (c) { case 1 { } default { } }\nlet a = q[0:1] ++ r; delay[10ns] q; bit[3] c = \"101\"; const int z = (1 + 2) ** 3 / 2; oracle_3(pi) q;";
        let chars: Vec<char> = full.chars().collect();
        for k in 0..=chars.len() {
            explain(&chars[..k].iter().collect::<String>());
            explain(&chars[k..].iter().collect::<String>());
            for len in [1, 2, 5] {
                explain(&chars[..k].iter().chain(chars.iter().skip(k + len)).collect::<String>());
            }
        }
    }

    fn dump(path: &std::path::Path) {
        let src = std::fs::read_to_string(path).unwrap();
        let rows: Vec<&str> = src.lines().collect();
        println!("=== {}", path.display());
        for n in explain(&src) {
            let row = rows[n.from.line as usize - 1].trim();
            println!("{:<60} | {}", row.chars().take(60).collect::<String>(), n.text);
        }
    }
    #[test]
    #[ignore]
    fn show() {
        for d in std::env::var("DIRS").unwrap().split(':') {
            let mut files: Vec<_> = std::fs::read_dir(d).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "qasm") && p.metadata().unwrap().len() < 60000).collect();
            files.sort();
            files.iter().for_each(|f| dump(f));
        }
    }
}
