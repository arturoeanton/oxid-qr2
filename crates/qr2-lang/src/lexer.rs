//! Lexer escrito a mano para `.qr2`.
//!
//! Detalle sutil: `0..n` debe tokenizarse como `0`, `..`, `n` y no como el
//! flotante `0.` seguido de `.n`. Por eso un punto sólo se consume como parte
//! de un número si lo sigue un dígito.

use crate::Diag;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    /// Cadena cruda multilínea `""" ... """` (sin escapes): HTML embebido.
    RawStr(String),
    /// Símbolos y operadores: `; , ( ) [ ] { } = == != < > <= >= + - * / % ** << >> & .. ->`
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub pos: Pos,
}

const SYMBOLS: &[&str] = &[
    // Los de 2 caracteres primero: el match es "el más largo gana".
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
        // Comentarios `// ...` y `/* ... */`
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
                    return Err(Diag::new(start, "comentario `/*` sin cerrar"));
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
            // Exponente científico: 1e-3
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
            let v: f64 = s.parse().map_err(|_| Diag::new(pos, format!("número inválido `{s}`")))?;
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
                return Err(Diag::new(pos, "cadena multilínea sin cerrar (falta `\"\"\"`)"));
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
                    return Err(Diag::new(pos, "cadena sin cerrar (falta `\"`)"));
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
            return Err(Diag::new(pos, format!("carácter inesperado `{c}`")));
        }
    }
    out.push(Token { tok: Tok::Eof, pos: Pos { line, col } });
    Ok(out)
}
