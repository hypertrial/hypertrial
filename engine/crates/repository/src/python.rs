//! Python: `.py` files, parsed with `rustpython-parser`, a pure-Rust parser. Target code is never executed.
//!
//! A file's module name comes from its path: a leading `src/` is dropped, each directory and the file stem become
//! dot-separated parts, and `__init__.py` names its package. A file whose path does not form a module name defines
//! no symbols and is not reported. See the crate's README for the rules this module does not follow.

use crate::language::{Alias, Definition, FileFault, Language, Scan, SymbolKind};
use crate::lines::LineIndex;
use hypertrial_contracts::{LineRange, RelPath, Symbol};
use rustpython_parser::ast::{self, Ranged, Stmt};
use rustpython_parser::{Mode, parse};

/// The Python language.
#[derive(Debug, Clone, Copy, Default)]
pub struct Python;

impl Language for Python {
    fn name(&self) -> &'static str {
        "python"
    }

    fn recognizes(&self, path: &RelPath) -> bool {
        path.as_str().ends_with(".py")
    }

    fn scan(&self, path: &RelPath, text: &str) -> Scan {
        let Some((module, is_package)) = module_of(path) else {
            return Scan {
                module: None,
                definitions: Vec::new(),
                aliases: Vec::new(),
                fault: None,
            };
        };
        let lines = LineIndex::new(text);
        let parsed = match parse(text, Mode::Module, path.as_str()) {
            Ok(ast::Mod::Module(module_ast)) => module_ast.body,
            Ok(_) => {
                return faulted(
                    path,
                    module,
                    None,
                    "the parser returned something other than a module",
                );
            }
            Err(error) => {
                let line = lines.line_of(usize::from(error.offset));
                return faulted(path, module, Some(line), &error.error.to_string());
            }
        };
        let mut scanner = Scanner {
            path,
            lines: &lines,
            module: &module,
            is_package,
            definitions: Vec::new(),
            aliases: Vec::new(),
        };
        let module_lines = LineRange::new(1, lines.line_count().max(1));
        let outcome = module_lines
            .map_err(|_| fault(path, None, "a module has no lines"))
            .and_then(|range| scanner.module_definition(range))
            .and_then(|()| scanner.walk(&parsed, &module, Scope::Module, true));
        match outcome {
            Ok(()) => {
                let Scanner {
                    definitions,
                    aliases,
                    ..
                } = scanner;
                Scan {
                    module: Some(module),
                    definitions,
                    aliases,
                    fault: None,
                }
            }
            Err(fault) => Scan {
                module: Some(module),
                definitions: Vec::new(),
                aliases: Vec::new(),
                fault: Some(fault),
            },
        }
    }
}

/// Where a statement sits, which decides whether a `def` is a method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Module,
    Class,
    Function,
}

/// The fault for one file, with the line when there is one.
fn fault(path: &RelPath, line: Option<u32>, message: &str) -> FileFault {
    FileFault {
        path: path.clone(),
        line,
        message: message.to_owned(),
    }
}

/// A scan that reports a fault and keeps the module name.
fn faulted(path: &RelPath, module: Symbol, line: Option<u32>, message: &str) -> Scan {
    Scan {
        module: Some(module),
        definitions: Vec::new(),
        aliases: Vec::new(),
        fault: Some(fault(path, line, message)),
    }
}

/// The module a path names, and whether it is a package's `__init__.py`. `None` when the path names no module.
fn module_of(path: &RelPath) -> Option<(Symbol, bool)> {
    let mut parts: Vec<&str> = path.as_str().split('/').collect();
    if parts.len() > 1 && parts.first() == Some(&"src") {
        parts.remove(0);
    }
    let file = parts.pop()?;
    let stem = file.strip_suffix(".py")?;
    let is_package = stem == "__init__";
    if !is_package {
        parts.push(stem);
    }
    if parts.is_empty() {
        return None;
    }
    let module = Symbol::new(&parts.join(".")).ok()?;
    Some((module, is_package))
}

/// Walks a parsed module and collects its definitions and re-exports.
struct Scanner<'a> {
    path: &'a RelPath,
    lines: &'a LineIndex,
    module: &'a Symbol,
    is_package: bool,
    definitions: Vec<Definition>,
    aliases: Vec<Alias>,
}

impl Scanner<'_> {
    /// Records the module itself as a definition spanning the whole file.
    fn module_definition(&mut self, lines: LineRange) -> Result<(), FileFault> {
        self.definitions.push(Definition {
            symbol: self.module.clone(),
            kind: SymbolKind::Module,
            asynchronous: false,
            path: self.path.clone(),
            lines,
        });
        Ok(())
    }

    /// Visits `body`. `top` is true only for the module's own statements, since only those bind re-exports.
    fn walk(
        &mut self,
        body: &[Stmt],
        prefix: &Symbol,
        scope: Scope,
        top: bool,
    ) -> Result<(), FileFault> {
        for statement in body {
            match statement {
                Stmt::FunctionDef(def) => self.function(
                    prefix,
                    scope,
                    &def.name,
                    false,
                    &def.decorator_list,
                    def.range(),
                    &def.body,
                )?,
                Stmt::AsyncFunctionDef(def) => self.function(
                    prefix,
                    scope,
                    &def.name,
                    true,
                    &def.decorator_list,
                    def.range(),
                    &def.body,
                )?,
                Stmt::ClassDef(class) => {
                    let symbol = self.define(
                        prefix,
                        &class.name,
                        SymbolKind::Class,
                        false,
                        self.span(&class.decorator_list, class.range())?,
                    )?;
                    self.walk(&class.body, &symbol, Scope::Class, false)?;
                }
                Stmt::ImportFrom(import) if top => self.import_from(import)?,
                other => {
                    for nested in nested_bodies(other) {
                        self.walk(nested, prefix, scope, false)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Records one `def`, then visits its body with the function as the new prefix.
    #[allow(clippy::too_many_arguments)]
    fn function(
        &mut self,
        prefix: &Symbol,
        scope: Scope,
        name: &ast::Identifier,
        asynchronous: bool,
        decorators: &[ast::Expr],
        range: rustpython_parser::text_size::TextRange,
        body: &[Stmt],
    ) -> Result<(), FileFault> {
        let kind = if scope == Scope::Class {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let lines = self.span(decorators, range)?;
        let symbol = self.define(prefix, name, kind, asynchronous, lines)?;
        self.walk(body, &symbol, Scope::Function, false)
    }

    /// Adds a definition named `name` under `prefix`, and returns its qualified name.
    fn define(
        &mut self,
        prefix: &Symbol,
        name: &ast::Identifier,
        kind: SymbolKind,
        asynchronous: bool,
        lines: LineRange,
    ) -> Result<Symbol, FileFault> {
        let symbol = qualify(prefix, name.as_str()).map_err(|()| {
            fault(
                self.path,
                Some(lines.start()),
                "a definition's qualified name is not a representable symbol",
            )
        })?;
        self.definitions.push(Definition {
            symbol: symbol.clone(),
            kind,
            asynchronous,
            path: self.path.clone(),
            lines,
        });
        Ok(symbol)
    }

    /// Records the names of a top-level `from ... import ...`, resolving relative module names against the
    /// file's own package. Star imports bind no fixed name and are skipped.
    fn import_from(&mut self, import: &ast::StmtImportFrom) -> Result<(), FileFault> {
        let level = import.level.as_ref().map_or(0, |level| level.to_u32());
        let package: Vec<&str> = {
            let mut parts: Vec<&str> = self.module.as_str().split('.').collect();
            if !self.is_package {
                parts.pop();
            }
            parts
        };
        let base: Vec<&str> = if level == 0 {
            Vec::new()
        } else {
            let drop = usize::try_from(level - 1).unwrap_or(usize::MAX);
            match package.len().checked_sub(drop) {
                Some(keep) if keep > 0 => package[..keep].to_vec(),
                _ => return Ok(()),
            }
        };
        let mut target_parts = base;
        if let Some(module) = &import.module {
            target_parts.extend(module.as_str().split('.'));
        }
        if target_parts.is_empty() {
            return Ok(());
        }
        let target_module = target_parts.join(".");
        for alias in &import.names {
            if alias.name.as_str() == "*" {
                continue;
            }
            let bound = alias.asname.as_ref().unwrap_or(&alias.name);
            let name = qualify(self.module, bound.as_str());
            let target = Symbol::new(&format!("{target_module}.{}", alias.name.as_str()));
            match (name, target) {
                (Ok(name), Ok(target)) => self.aliases.push(Alias { name, target }),
                _ => {
                    return Err(fault(
                        self.path,
                        None,
                        "a re-exported name is not a representable symbol",
                    ));
                }
            }
        }
        Ok(())
    }

    /// The lines from the first decorator (or the `def` or `class` keyword) through the last line of the
    /// statement.
    fn span(
        &self,
        decorators: &[ast::Expr],
        range: rustpython_parser::text_size::TextRange,
    ) -> Result<LineRange, FileFault> {
        let mut start = range.start().to_usize();
        for decorator in decorators {
            start = start.min(decorator.range().start().to_usize());
        }
        let end = range.end().to_usize().max(start + 1) - 1;
        let first = self.lines.line_of(start);
        let last = self.lines.line_of(end).max(first);
        LineRange::new(first, last)
            .map_err(|_| fault(self.path, Some(first), "a definition has no lines"))
    }
}

/// `prefix.name`, or `name` when `prefix` is empty, checked as a symbol.
fn qualify(prefix: &Symbol, name: &str) -> Result<Symbol, ()> {
    Symbol::new(&format!("{prefix}.{name}")).map_err(|_| ())
}

/// The statement lists nested in a compound statement that is not a definition, such as `if`, `try` and `with`.
fn nested_bodies(statement: &Stmt) -> Vec<&[Stmt]> {
    match statement {
        Stmt::If(node) => vec![&node.body, &node.orelse],
        Stmt::For(node) => vec![&node.body, &node.orelse],
        Stmt::AsyncFor(node) => vec![&node.body, &node.orelse],
        Stmt::While(node) => vec![&node.body, &node.orelse],
        Stmt::With(node) => vec![&node.body],
        Stmt::AsyncWith(node) => vec![&node.body],
        Stmt::Try(node) => try_bodies(&node.body, &node.handlers, &node.orelse, &node.finalbody),
        Stmt::TryStar(node) => {
            try_bodies(&node.body, &node.handlers, &node.orelse, &node.finalbody)
        }
        Stmt::Match(node) => node.cases.iter().map(|case| case.body.as_slice()).collect(),
        _ => Vec::new(),
    }
}

/// The statement lists of a `try` statement: its body, each handler's body, `else` and `finally`.
fn try_bodies<'a>(
    body: &'a [Stmt],
    handlers: &'a [ast::ExceptHandler],
    orelse: &'a [Stmt],
    finalbody: &'a [Stmt],
) -> Vec<&'a [Stmt]> {
    let mut bodies = vec![body, orelse, finalbody];
    for handler in handlers {
        let ast::ExceptHandler::ExceptHandler(handler) = handler;
        bodies.push(&handler.body);
    }
    bodies
}
