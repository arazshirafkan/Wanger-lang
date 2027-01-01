//! `wanger fmt`: canonical spacing and indentation.
//!
//! Works line by line on tokens. Line breaks, comments and the text of every token are kept; only
//! white space between tokens changes. The result is lexed again and compared before it is accepted.
use crate::diag::{Diag, Span};
use crate::lexer::{lex, Tok};

struct Token<'a> {
    text: &'a str,
    /// Identifier, literal or closing bracket: something that can be called, indexed or subtracted from.
    value: bool,
    /// Identifier, number or string.
    word: bool,
    lo: usize,
    hi: usize,
    level: usize,
}

fn tokens(src: &str) -> Result<Vec<Token<'_>>, Diag> {
    let mut level = 0usize;
    let mut out = vec![];
    for (t, s) in lex(src, 0, 0, src.len(), false)? {
        let (lo, hi) = (s.lo as usize, s.hi as usize);
        match &t {
            Tok::Newline | Tok::Eof => {}
            Tok::Indent => level += 1,
            Tok::Dedent => level = level.saturating_sub(1),
            _ => {
                let word = !matches!(t, Tok::P(_));
                let value = word || matches!(t, Tok::P(")" | "]" | "?" | "True" | "False"));
                out.push(Token { text: &src[lo..hi], value, word, lo, hi, level });
            }
        }
    }
    Ok(out)
}

/// Position inside the innermost open bracket.
struct Open {
    /// An index or slice, where `:` has no space after it.
    square: bool,
    /// A `:` was seen since the last comma: `x: int = 3` rather than `x=3`.
    typed: bool,
}

pub fn format(src: &str) -> Result<String, Diag> {
    let toks = tokens(src)?;
    let mut out = String::new();
    let mut k = 0;
    let mut open: Vec<Open> = vec![];
    // Original indentation of each enclosing block, to place comments.
    let mut widths: Vec<usize> = vec![0];
    let mut base = 0;
    let mut blank = false;
    let mut pos = 0;
    for line in src.split_inclusive('\n') {
        let (start, end) = (pos, pos + line.len());
        pos = end;
        let first = k;
        while k < toks.len() && toks[k].lo < end {
            if toks[k].hi > end {
                let span = Span { lo: toks[k].lo as u32, hi: toks[k].hi as u32 };
                return Err(Diag::error(span, "cannot format a token that spans lines"));
            }
            k += 1;
        }
        let here = &toks[first..k];
        let comment = src[here.last().map_or(start, |t| t.hi)..end].trim();
        if here.is_empty() && comment.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if std::mem::take(&mut blank) {
            out.push('\n');
        }
        let width = line.len() - line.trim_start_matches(' ').len();
        if let (Some(t), true) = (here.first(), open.is_empty()) {
            base = t.level;
            widths.truncate(base + 1);
            widths.resize(base + 1, width);
            widths[base] = width;
        }
        let level = match here.first() {
            // A comment belongs to the block it lines up with, or else to the code below it.
            None if open.is_empty() => {
                let next = toks.get(k).map_or(0, |t| t.level);
                let at = widths.iter().position(|w| *w == width).filter(|l| *l >= next);
                at.unwrap_or(next)
            }
            first => {
                let closing = here.iter().take_while(|t| matches!(t.text, ")" | "]")).count();
                base + open.len() - if first.is_some() { closing.min(open.len()) } else { 0 }
            }
        };
        out.push_str(&"    ".repeat(level));
        for (i, t) in here.iter().enumerate() {
            let prev = i.checked_sub(1).map(|p| &here[p]);
            if let Some(p) = prev {
                let before = i.checked_sub(2).map(|q| &here[q]).or(first.checked_sub(1).filter(|_| i == 1 && !open.is_empty()).map(|q| &toks[q]));
                if space(before, p, t, open.last()) || p.hi < t.lo && merges(p.text, t.text) {
                    out.push(' ');
                }
            }
            out.push_str(t.text);
            match t.text {
                "(" | "[" => {
                    // `def f[T: Order](...)` declares type parameters.
                    let declares = i == 2 && matches!(here[0].text, "def" | "struct" | "enum" | "interface");
                    open.push(Open { square: t.text == "[" && !declares, typed: false })
                }
                ")" | "]" => {
                    open.pop();
                }
                "," => open.last_mut().into_iter().for_each(|o| o.typed = false),
                ":" => open.last_mut().into_iter().for_each(|o| o.typed = true),
                _ => {}
            }
        }
        if !comment.is_empty() {
            if let Some(t) = here.last() {
                // At least two spaces; more are kept, since comments may be aligned.
                let gap = src[t.hi..end].len() - src[t.hi..end].trim_start_matches(' ').len();
                out.push_str(&" ".repeat(gap.max(2)));
            }
            out.push_str(comment);
        }
        out.push('\n');
    }
    let same = tokens(&out).is_ok_and(|t| t.len() == toks.len() && t.iter().zip(&toks).all(|(a, b)| a.text == b.text && a.level == b.level));
    if !same {
        return Err(Diag::error(Span::default(), "formatting would change the program; please report this file as a bug"));
    }
    Ok(out)
}

/// Would `a` and `b` read as something else without the space the author put between them?
/// Only happens in invalid programs, such as `f(x= =1)` or `0. 5`, which must not turn into valid ones.
fn merges(a: &str, b: &str) -> bool {
    let number = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    let sign = |s: &str| s.chars().all(|c| c.is_ascii_punctuation() && !"()[]\"'".contains(c));
    let joined = format!("{a}{b}");
    number(a) && b == "." || a == "." && number(b) || sign(a) && sign(b) && !tokens(&joined).is_ok_and(|t| t.len() == 2 && t[0].text == a)
}

/// Is there a space between `a` and `b`? `before` precedes `a`.
fn space(before: Option<&Token>, a: &Token, b: &Token, open: Option<&Open>) -> bool {
    let operand = |t: Option<&Token>| t.is_some_and(|t| t.value);
    match (a.text, b.text) {
        _ if a.word && b.word => true,
        ("(" | "[" | ".", _) | (_, ")" | "]" | "," | "." | "?") => false,
        // Slices: `xs[a:b]`
        (":", _) | (_, ":") if open.is_some_and(|o| o.square) => false,
        (_, ":") => false,
        (":" | ",", _) => true,
        // Named arguments: `f(x=1)`
        ("=", _) | (_, "=") => !open.is_some_and(|o| !o.square && !o.typed),
        // Sign rather than subtraction
        ("-", _) if !a.word => operand(before),
        (_, "(" | "[") => !a.value,
        _ => true,
    }
}
