//! Hand-written lexer for `.qr2`.
//!
//! Subtle detail: `0..n` must be tokenized as `0`, `..`, `n` and not as the
//! float `0.` followed by `.n`. That is why a dot is only consumed as part
//! of a number if a digit follows it.

use crate::Diag;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    /// Raw multi-line string `""" ... """` (no escapes): embedded HTML.
    RawStr(String),
    /// Symbols and operators: `; , ( ) [ ] { } = == != < > <= >= + - * / % ** << >> & .. ->`
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub pos: Pos,
}

const SYMBOLS: &[&str] = &[
    // The 2-character ones first: matching is "longest wins".
    "==", "!=", "<=", ">=", "**", "<<", ">>", "..", "->", "&&", "||", ";", ",", "(", ")", "[", "]", "{", "}", "=", "<", ">", "+",
    "-", "*", "/", "%", "&", "|", "^", "!",
];

pub fn lex(src: &str) -> Result<Vec<Token>, Diag> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line, mut col) = (0usize, 1u32, 1u32);

    macro_rules! adv {
        () => {{
            if chars[i] == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
        }};
    }

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            adv!();
            continue;
        }
        // Comments `// ...` and `/* ... */`
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                adv!();
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let start = Pos { line, col };
            adv!();
            adv!();
            loop {
                if i + 1 >= chars.len() {
                    return Err(Diag::new(start, "unclosed `/*` comment"));
                }
                if chars[i] == '*' && chars[i + 1] == '/' {
                    adv!();
                    adv!();
                    break;
                }
                adv!();
            }
            continue;
        }
        let pos = Pos { line, col };
        if c.is_ascii_alphabetic() || c == '_' {
            let mut s = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                s.push(chars[i]);
                adv!();
            }
            out.push(Token { tok: Tok::Ident(s), pos });
            continue;
        }
        if c.is_ascii_digit() {
            let mut s = String::new();
            while i < chars.len() && chars[i].is_ascii_digit() {
                s.push(chars[i]);
                adv!();
            }
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                s.push('.');
                adv!();
                while i < chars.len() && chars[i].is_ascii_digit() {
                    s.push(chars[i]);
                    adv!();
                }
            }
            // Scientific exponent: 1e-3
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    while i < j {
                        s.push(chars[i]);
                        adv!();
                    }
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        s.push(chars[i]);
                        adv!();
                    }
                }
            }
            let v: f64 = s.parse().map_err(|_| Diag::new(pos, format!("invalid number `{s}`")))?;
            out.push(Token { tok: Tok::Num(v), pos });
            continue;
        }
        if c == '"' && chars[i..].starts_with(&['"', '"', '"']) {
            (0..3).for_each(|_| adv!());
            let start = i;
            while i < chars.len() && !chars[i..].starts_with(&['"', '"', '"']) {
                adv!();
            }
            if i >= chars.len() {
                return Err(Diag::new(pos, "unclosed multi-line string (missing `\"\"\"`)"));
            }
            let s: String = chars[start..i].iter().collect();
            (0..3).for_each(|_| adv!());
            out.push(Token { tok: Tok::RawStr(s), pos });
            continue;
        }
        if c == '"' {
            adv!();
            let mut s = String::new();
            loop {
                if i >= chars.len() {
                    return Err(Diag::new(pos, "unclosed string (missing `\"`)"));
                }
                match chars[i] {
                    '"' => {
                        adv!();
                        break;
                    }
                    '\\' if i + 1 < chars.len() => {
                        adv!();
                        s.push(match chars[i] {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                        adv!();
                    }
                    ch => {
                        s.push(ch);
                        adv!();
                    }
                }
            }
            out.push(Token { tok: Tok::Str(s), pos });
            continue;
        }
        let mut matched = false;
        for sym in SYMBOLS {
            let sc: Vec<char> = sym.chars().collect();
            if i + sc.len() <= chars.len() && chars[i..i + sc.len()] == sc[..] {
                for _ in 0..sc.len() {
                    adv!();
                }
                out.push(Token { tok: Tok::Sym(sym), pos });
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(Diag::new(pos, format!("unexpected character `{c}`")));
        }
    }
    out.push(Token { tok: Tok::Eof, pos: Pos { line, col } });
    Ok(out)
}
