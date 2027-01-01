//! Source map and human-readable diagnostics.
use std::io::IsTerminal;

/// Byte range into the global source map (all files share one offset space).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Span {
    pub lo: u32,
    pub hi: u32,
}

impl Span {
    pub fn to(self, o: Span) -> Span {
        Span { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }
}

pub struct SourceFile {
    pub path: String,
    pub text: String,
    pub base: u32,
}

#[derive(Default)]
pub struct SourceMap {
    pub files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn add(&mut self, path: String, text: String) -> usize {
        let base = self.files.last().map_or(0, |f| f.base + f.text.len() as u32 + 1);
        self.files.push(SourceFile { path, text, base });
        self.files.len() - 1
    }
    fn file(&self, pos: u32) -> &SourceFile {
        self.files.iter().rev().find(|f| f.base <= pos).unwrap_or(&self.files[0])
    }
    /// (path, line, column, text of the line, offset of the line in the file)
    fn locate(&self, pos: u32) -> (&str, usize, usize, &str) {
        let f = self.file(pos);
        let off = ((pos - f.base) as usize).min(f.text.len());
        let start = f.text.as_bytes()[..off].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let end = f.text[start..].find('\n').map_or(f.text.len(), |i| start + i);
        let line = f.text.as_bytes()[..start].iter().filter(|&&b| b == b'\n').count() + 1;
        (&f.path, line, off - start, &f.text[start..end])
    }
    pub fn loc(&self, s: Span) -> String {
        let (p, l, c, _) = self.locate(s.lo);
        format!("{p}:{l}:{}", c + 1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Diag {
    pub level: Level,
    pub msg: String,
    pub span: Span,
    pub label: String,
    pub notes: Vec<(Span, String)>,
    pub help: Option<String>,
    /// Why the rule exists, in terms of what would go wrong.
    pub why: Option<String>,
    /// Key for `wanger explain`.
    pub code: Option<&'static str>,
}

impl Diag {
    pub fn error(span: Span, msg: impl Into<String>) -> Diag {
        Diag { level: Level::Error, msg: msg.into(), span, label: String::new(), notes: vec![], help: None, why: None, code: None }
    }
    pub fn warning(span: Span, msg: impl Into<String>) -> Diag {
        Diag { level: Level::Warning, ..Diag::error(span, msg) }
    }
    pub fn label(mut self, s: impl Into<String>) -> Diag {
        self.label = s.into();
        self
    }
    pub fn note(mut self, span: Span, s: impl Into<String>) -> Diag {
        self.notes.push((span, s.into()));
        self
    }
    pub fn why(mut self, s: impl Into<String>) -> Diag {
        self.why = Some(s.into());
        self
    }
    pub fn code(mut self, c: &'static str) -> Diag {
        self.code = Some(c);
        self
    }
    pub fn help(mut self, s: impl Into<String>) -> Diag {
        self.help = Some(s.into());
        self
    }

    pub fn render(&self, sm: &SourceMap) -> String {
        let tty = std::io::stderr().is_terminal();
        let c = |code: &str, s: &str| if tty { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() };
        let (name, color) = match self.level {
            Level::Error => ("error", "1;31"),
            Level::Warning => ("warning", "1;33"),
        };
        let name = self.code.map_or(name.to_string(), |k| format!("{name}[{k}]"));
        let mut out = format!("{}: {}\n", c(color, &name), c("1", &self.msg));
        if sm.files.is_empty() {
            // The main file could not be read, so there is nothing to show.
            return out;
        }
        let mut snippet = |span: Span, label: &str, mark: char, color: &str| {
            let (path, line, col, text) = sm.locate(span.lo);
            let w = line.to_string().len();
            // Columns are counted in characters so carets line up under non-ASCII text.
            let pad = text.get(..col).map_or(col, |s| s.chars().count());
            let end = (col + (span.hi - span.lo) as usize).min(text.len()).max(col);
            let n = text.get(col..end).map_or(1, |s| s.chars().count()).max(1);
            // Show a window of very long lines instead of flooding the terminal.
            let skip = if pad > 100 { pad - 60 } else { 0 };
            let (pad, n) = (pad - skip, n.min(120));
            let shown: String = text.chars().skip(skip).take(160).collect();
            let marks: String = std::iter::repeat(mark).take(n).collect();
            out += &format!("{:w$}{} {path}:{line}:{}\n", "", c("1;34", "-->"), col + 1);
            out += &format!("{:w$} {}\n", "", c("1;34", "|"));
            out += &format!("{} {} {shown}\n", c("1;34", &line.to_string()), c("1;34", "|"));
            out += &format!("{:w$} {} {:pad$}{} {}\n", "", c("1;34", "|"), "", c(color, &marks), c(color, label));
            out.truncate(out.trim_end().len());
            out.push('\n');
        };
        snippet(self.span, &self.label, '^', color);
        for (s, l) in &self.notes {
            snippet(*s, l, '-', "1;34");
        }
        if let Some(w) = &self.why {
            out += &format!("  {} {w}\n", c("1;36", "= why:"));
        }
        if let Some(h) = &self.help {
            out += &format!("  {} {h}\n", c("1;36", "= help:"));
        }
        out
    }
}

/// Closest candidate to `name`, for "did you mean" hints.
pub fn suggest<'a>(name: &str, cands: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let max = (name.len() / 3).max(1);
    cands.map(|c| (distance(name, c), c)).filter(|(d, _)| *d <= max && *d < name.len()).min().map(|(_, c)| c)
}

/// Edit distance where swapping two adjacent letters counts as one edit.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            d[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let sub = d[i - 1][j - 1] + (a[i - 1] != b[j - 1]) as usize;
                let mut v = sub.min(d[i - 1][j] + 1).min(d[i][j - 1] + 1);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    v = v.min(d[i - 2][j - 2] + 1);
                }
                v
            };
        }
    }
    d[a.len()][b.len()]
}

impl SourceMap {
    pub fn text(&self, s: Span) -> &str {
        let f = self.file(s.lo);
        f.text.get((s.lo - f.base) as usize..(s.hi - f.base) as usize).unwrap_or("")
    }
}
