//! The Wanger compiler: source text to LLVM IR.
//!
//! parser (lexer) -> check (types, generics) -> borrowck (ownership) -> codegen.
//! `parallel` checks `parallel for` for data races and `ranges` finds removable safety checks.
pub mod ast;
pub mod borrowck;
pub mod check;
pub mod codegen;
pub mod diag;
pub mod explain;
pub mod fmt;
pub mod hir;
pub mod lexer;
pub mod parallel;
pub mod parser;
pub mod ranges;
pub mod target;

use codegen::Options;
use diag::{Diag, Level, SourceMap, Span};
use std::path::{Path, PathBuf};

const STD: &str = include_str!("../std/prelude.wr");

/// Compile `file` and everything it imports. `read` returns the text of a file.
/// The result is LLVM IR, or `None` if any diagnostic is an error.
pub fn compile(file: &Path, read: &dyn Fn(&Path) -> Result<String, String>, opt: &Options, sm: &mut SourceMap) -> (Option<String>, Vec<Diag>) {
    let mut mods: Vec<ast::Module> = vec![];
    let mut diags: Vec<Diag> = vec![];
    let dir = file.parent().unwrap_or(Path::new(""));
    let mut todo: Vec<(String, PathBuf, Option<Span>)> = vec![(String::new(), file.to_path_buf(), None)];
    while let Some((name, path, from)) = todo.pop() {
        if mods.iter().any(|m| m.name == name) {
            continue;
        }
        let text = match read(&path) {
            Ok(t) if t.len() < (1 << 28) => t,
            r => {
                let e = r.err().unwrap_or("source file is too large".into());
                diags.push(match from {
                    None => Diag::error(Span::default(), format!("cannot read {}: {e}", path.display())),
                    Some(s) => Diag::error(s, format!("cannot import `{name}`")).label(format!("{}: {e}", path.display())),
                });
                continue;
            }
        };
        let i = sm.add(path.display().to_string(), text);
        let f = &sm.files[i];
        match parser::parse_module(&name, &f.text, f.base) {
            Ok(m) => {
                todo.extend(m.imports.iter().map(|(n, s)| (n.clone(), dir.join(format!("{n}.wr")), Some(*s))));
                mods.push(m);
            }
            Err(d) => diags.push(d),
        }
    }
    let mut ir = None;
    if diags.is_empty() {
        let i = sm.add("<std>".into(), STD.into());
        mods.push(parser::parse_module(check::STD, STD, sm.files[i].base).unwrap_or_else(|d| panic!("standard library: {}", d.render(sm))));
        let (prog, ds) = check::check(&mods, opt.tests, opt.check_std);
        diags.extend(ds);
        if !has_errors(&diags) {
            for f in prog.funcs.iter().flatten() {
                diags.extend(borrowck::check(f));
            }
        }
        if !has_errors(&diags) {
            ir = Some(codegen::generate(&prog, sm, opt));
        }
    }
    diags.sort_by_key(|d| d.span);
    (ir, diags)
}

pub fn has_errors(d: &[Diag]) -> bool {
    d.iter().any(|d| d.level == Level::Error)
}
