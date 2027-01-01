//! Indentation-aware lexer.
use crate::diag::{Diag, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum FPiece {
    Lit(String),
    /// Source range of the embedded expression (global offsets) and precision.
    Expr(Span, Option<u32>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(u64),
    Float(f64),
    Str(String),
    FStr(Vec<FPiece>),
    /// Keyword or punctuation.
    P(&'static str),
    Newline,
    Indent,
    Dedent,
    Eof,
}

const KEYWORDS: &[&str] = &[
    "def", "struct", "const", "import", "unsafe", "extern", "return", "if", "elif", "else", "while", "for", "in",
    "parallel", "break", "continue", "pass", "assert", "and", "or", "not", "True", "False", "mut", "own",
];

// Longest first.
const PUNCT: &[&str] = &[
    "+%=", "-%=", "*%=", "//=", "<<=", ">>=", "+%", "-%", "*%", "//", "<<", ">>", "==", "!=", "<=", ">=", "->", "+=",
    "-=", "*=", "/=", "%=", "&=", "|=", "^=", "+", "-", "*", "/", "%", "&", "|", "^", "<", ">", "=", "(", ")", "[",
    "]", ",", ":", ".", "?",
];

/// Lex `text[from..to]`. With `inline`, no layout tokens are produced (f-string interiors).
pub fn lex(text: &str, base: u32, from: usize, to: usize, inline: bool) -> Result<Vec<(Tok, Span)>, Diag> {
    let b = &text.as_bytes()[..to];
    let sp = |lo: usize, hi: usize| Span { lo: base + lo as u32, hi: base + hi as u32 };
    let mut out: Vec<(Tok, Span)> = vec![];
    let mut indents = vec![0usize];
    let mut depth = 0usize;
    let mut i = from;
    let mut line_start = !inline;
    while i < b.len() {
        if line_start && depth == 0 {
            let s = i;
            while i < b.len() && b[i] == b' ' {
                i += 1;
            }
            if i < b.len() && b[i] == b'\t' {
                return Err(Diag::error(sp(i, i + 1), "tabs are not allowed in indentation")
                    .help("indent with 4 spaces; mixing tabs and spaces makes block structure ambiguous"));
            }
            if i >= b.len() {
                break;
            }
            if matches!(b[i], b'\n' | b'\r' | b'#') {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                i += 1;
                continue;
            }
            let w = i - s;
            if w > *indents.last().unwrap() {
                indents.push(w);
                out.push((Tok::Indent, sp(s, i)));
            }
            while w < *indents.last().unwrap() {
                indents.pop();
                out.push((Tok::Dedent, sp(i, i)));
            }
            if w != *indents.last().unwrap() {
                return Err(Diag::error(sp(s, i), "inconsistent indentation")
                    .help("this line does not line up with any enclosing block"));
            }
            line_start = false;
        }
        let c = b[i];
        let s = i;
        match c {
            b' ' | b'\r' | b'\t' => i += 1,
            b'\n' => {
                i += 1;
                if depth == 0 && !inline {
                    out.push((Tok::Newline, sp(s, s)));
                    line_start = true;
                }
            }
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let t = string(b, &mut i, &sp)?;
                out.push((Tok::Str(t), sp(s, i)));
            }
            b'f' if i + 1 < b.len() && matches!(b[i + 1], b'"' | b'\'') => {
                let t = fstring(text, b, &mut i, &sp)?;
                out.push((Tok::FStr(t), sp(s, i)));
            }
            _ if c.is_ascii_alphabetic() || c == b'_' => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let w = &text[s..i];
                let t = match KEYWORDS.iter().find(|k| **k == w) {
                    Some(k) => Tok::P(k),
                    None => Tok::Ident(w.to_string()),
                };
                out.push((t, sp(s, i)));
            }
            _ if c.is_ascii_digit() => {
                let t = number(text, b, &mut i).map_err(|m| Diag::error(sp(s, i), m))?;
                out.push((t, sp(s, i)));
            }
            _ => {
                let Some(p) = PUNCT.iter().find(|p| b[i..].starts_with(p.as_bytes())) else {
                    let ch = text[i..].chars().next().unwrap();
                    let d = Diag::error(sp(i, i + ch.len_utf8()), format!("unexpected character `{ch}`"));
                    return Err(match ch {
                        ';' => d.help("statements end at the end of the line; no semicolons needed"),
                        '{' | '}' => d.help("blocks are written with `:` and indentation"),
                        '!' => d.help("use `not` for logical negation"),
                        _ => d,
                    });
                };
                i += p.len();
                match *p {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                out.push((Tok::P(p), sp(s, i)));
            }
        }
    }
    let end = sp(b.len(), b.len());
    if !inline {
        if !matches!(out.last(), None | Some((Tok::Newline, _))) {
            out.push((Tok::Newline, end));
        }
        for _ in 1..indents.len() {
            out.push((Tok::Dedent, end));
        }
    }
    out.push((Tok::Eof, end));
    Ok(out)
}

fn number(text: &str, b: &[u8], i: &mut usize) -> Result<Tok, String> {
    let s = *i;
    if b[s] == b'0' && s + 1 < b.len() && matches!(b[s + 1], b'x' | b'b') {
        let radix = if b[s + 1] == b'x' { 16 } else { 2 };
        *i += 2;
        while *i < b.len() && (b[*i].is_ascii_alphanumeric() || b[*i] == b'_') {
            *i += 1;
        }
        let d = text[s + 2..*i].replace('_', "");
        return u64::from_str_radix(&d, radix).map(Tok::Int).map_err(|_| "invalid integer literal".into());
    }
    let digits = |i: &mut usize| {
        while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
            *i += 1;
        }
    };
    digits(i);
    let mut float = false;
    if *i + 1 < b.len() && b[*i] == b'.' && b[*i + 1].is_ascii_digit() {
        float = true;
        *i += 1;
        digits(i);
    }
    if *i < b.len() && matches!(b[*i], b'e' | b'E') {
        float = true;
        *i += 1;
        if *i < b.len() && matches!(b[*i], b'+' | b'-') {
            *i += 1;
        }
        digits(i);
    }
    if *i < b.len() && (b[*i].is_ascii_alphabetic() || b[*i] == b'_') {
        *i += 1;
        return Err("invalid number literal".into());
    }
    let d = text[s..*i].replace('_', "");
    if float {
        d.parse().map(Tok::Float).map_err(|_| "invalid float literal".into())
    } else {
        d.parse().map(Tok::Int).map_err(|_| "integer literal is too large for `int` (64-bit)".into())
    }
}

/// Decodes one escape or plain character at `*i` into `buf`.
fn one_char(b: &[u8], i: &mut usize, buf: &mut Vec<u8>, sp: &dyn Fn(usize, usize) -> Span) -> Result<(), Diag> {
    if b[*i] != b'\\' {
        buf.push(b[*i]);
        *i += 1;
        return Ok(());
    }
    let e = b.get(*i + 1).copied().unwrap_or(b' ');
    buf.push(match e {
        b'n' => b'\n',
        b't' => b'\t',
        b'r' => b'\r',
        b'0' => 0,
        b'\\' | b'"' | b'\'' => e,
        _ => {
            return Err(Diag::error(sp(*i, *i + 1), "unknown escape sequence")
                .help("supported escapes: \\n \\t \\r \\0 \\\\ \\\" \\'"))
        }
    });
    *i += 2;
    Ok(())
}

fn string(b: &[u8], i: &mut usize, sp: &dyn Fn(usize, usize) -> Span) -> Result<String, Diag> {
    let (s, q) = (*i, b[*i]);
    *i += 1;
    let mut buf = vec![];
    loop {
        match b.get(*i) {
            None | Some(b'\n') => return Err(Diag::error(sp(s, *i), "unterminated string literal")),
            Some(c) if *c == q => break,
            _ => one_char(b, i, &mut buf, sp)?,
        }
    }
    *i += 1;
    Ok(String::from_utf8(buf).unwrap())
}

fn fstring(text: &str, b: &[u8], i: &mut usize, sp: &dyn Fn(usize, usize) -> Span) -> Result<Vec<FPiece>, Diag> {
    let (s, q) = (*i, b[*i + 1]);
    *i += 2;
    let mut out = vec![];
    let mut buf = vec![];
    loop {
        match b.get(*i) {
            None | Some(b'\n') => return Err(Diag::error(sp(s, *i), "unterminated f-string")),
            Some(c) if *c == q => break,
            Some(b'{') | Some(b'}') if b.get(*i + 1) == Some(&b[*i]) => {
                buf.push(b[*i]);
                *i += 2;
            }
            Some(b'}') => return Err(Diag::error(sp(*i, *i + 1), "single `}` in f-string").help("write `}}` for a literal brace")),
            Some(b'{') => {
                if !buf.is_empty() {
                    out.push(FPiece::Lit(String::from_utf8(std::mem::take(&mut buf)).unwrap()));
                }
                let (open, mut depth, mut colon) = (*i, 0i32, None);
                *i += 1;
                let st = *i;
                loop {
                    match b.get(*i) {
                        None | Some(b'\n') => return Err(Diag::error(sp(open, open + 1), "unclosed `{` in f-string")),
                        Some(c) if *c == q => {
                            return Err(Diag::error(sp(open, *i + 1), "unclosed `{` in f-string")
                                .help("inside the braces, use the other quote character"))
                        }
                        Some(b'(' | b'[') => depth += 1,
                        Some(b')' | b']') => depth -= 1,
                        Some(b':') if depth == 0 && colon.is_none() => colon = Some(*i),
                        Some(b'}') if depth == 0 => break,
                        _ => {}
                    }
                    *i += 1;
                }
                let end = colon.unwrap_or(*i);
                let prec = match colon {
                    None => None,
                    Some(c) => {
                        let spec = &text[c + 1..*i];
                        let p = spec.strip_prefix('.').and_then(|r| r.strip_suffix('f')).and_then(|n| n.parse::<u32>().ok());
                        match p {
                            Some(p) if p <= 60 => Some(p),
                            _ => {
                                return Err(Diag::error(sp(c + 1, *i), format!("unsupported format spec `{spec}`"))
                                    .help("only fixed precision for floats is supported, e.g. `{x:.3f}`"))
                            }
                        }
                    }
                };
                if text[st..end].trim().is_empty() {
                    return Err(Diag::error(sp(open, *i + 1), "empty expression in f-string"));
                }
                out.push(FPiece::Expr(sp(st, end), prec));
                *i += 1;
            }
            _ => one_char(b, i, &mut buf, sp)?,
        }
    }
    *i += 1;
    if !buf.is_empty() {
        out.push(FPiece::Lit(String::from_utf8(buf).unwrap()));
    }
    Ok(out)
}
