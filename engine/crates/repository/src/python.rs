//! Python: `.py` files, parsed with `rustpython-parser`, a pure-Rust parser. Target code is never executed.
//!
//! Module names come from paths under a package root. A file under `src/` is named relative to `src/`; any other
//! file is named relative to the snapshot root. Each directory and the file stem then form dot-separated parts, and
//! `__init__.py` names its package. A file whose path does not form a module name is reported as a fault, not
//! skipped. See the crate's README for the rule in full.
//!
//! Parsing is bounded before it starts. A token pre-scan refuses files with more than [`MAX_TOKENS`] tokens, bracket
//! nesting deeper than 200, or indentation deeper than 100, which keeps every recursive walk of the parser and of the
//! AST within a fixed stack. The parse then runs on a thread with a large stack, so a stack overflow, which would
//! abort the process, cannot happen within those bounds.

use crate::language::{
    Binding, BindingRole, Definition, FileFault, Language, Scan, SymbolKind, Token,
};
use crate::lines::LineIndex;
use hypertrial_contracts::{LineRange, RelPath, Symbol};
use rustpython_parser::Tok;
use rustpython_parser::ast::{self, Expr, Ranged, Stmt};
use rustpython_parser::lexer::lex;
use rustpython_parser::text_size::TextRange;
use rustpython_parser::{Mode, parse};
use std::collections::BTreeMap;

/// The most tokens a Python file may have. A file over this is reported as a fault, not parsed.
pub const MAX_TOKENS: usize = 100_000;

/// The deepest bracket nesting a file may have. CPython refuses the same depth.
const MAX_BRACKET_DEPTH: usize = 200;

/// The deepest indentation a file may have. CPython refuses the same depth.
const MAX_INDENT_DEPTH: usize = 100;

/// The deepest statement nesting the walker follows. An `elif` is one level deeper than the `if` it extends, so this
/// also bounds an `elif` chain. Deeper statements are not read, and the file gets a fault.
const MAX_NESTING: usize = 1000;

/// The stack of the thread that parses a file. Measured: a 100,000-level nesting of operators, attributes or `elif`
/// clauses fits in 256 MiB, so the bounded inputs fit in this with room to spare.
const PARSE_STACK_BYTES: usize = 512 * 1024 * 1024;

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
        let (module, is_package) = match module_of(path) {
            Ok(found) => found,
            Err(reason) => {
                return Scan {
                    module: None,
                    definitions: Vec::new(),
                    bindings: Vec::new(),
                    faults: vec![fault(path, None, &reason)],
                };
            }
        };
        let outcome = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(PARSE_STACK_BYTES)
                .spawn_scoped(scope, || scan_module(path, &module, is_package, text))
                .map_err(|error| format!("could not start the parser thread: {error}"))?
                .join()
                .map_err(|_| "the parser thread failed".to_owned())
        });
        match outcome {
            Ok(scan) => scan,
            Err(message) => faulted(path, Some(&module), None, &message),
        }
    }

    fn significant_tokens(&self, text: &str) -> Vec<Token> {
        let lines = LineIndex::new(text);
        lex(text, Mode::Module)
            .map_while(Result::ok)
            .map(|(token, range)| Token {
                line: lines.line_of(range.start().to_usize()),
                text: format!("{token:?}"),
            })
            .collect()
    }
}

/// Where a statement sits, which decides whether a `def` is a method and whether imports and assignments bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Module,
    Class,
    Function,
}

/// Whether a statement runs unconditionally in its block, and whether it runs at runtime at all.
#[derive(Debug, Clone, Copy)]
struct Flow {
    conditional: bool,
    runtime: bool,
}

/// The parts of a definition's head: its name, decorators and extent.
struct Head<'b> {
    name: &'b ast::Identifier,
    asynchronous: bool,
    decorators: &'b [Expr],
    range: TextRange,
}

/// A definition as found, before chains of its parts are folded.
struct Record {
    definition: Definition,
    /// Has a decorator that makes it a part of a property or overload chain.
    chain: bool,
    /// Has an `@overload` decorator.
    overload: bool,
    conditional: bool,
    runtime: bool,
}

/// Parses one file. Runs on the parser thread, after the module name is known.
fn scan_module(path: &RelPath, module: &Symbol, is_package: bool, text: &str) -> Scan {
    if let Some(reason) = precheck(text) {
        return faulted(path, Some(module), None, &reason);
    }
    let lines = LineIndex::new(text);
    let body = match parse(text, Mode::Module, path.as_str()) {
        Ok(ast::Mod::Module(module_ast)) => module_ast.body,
        Ok(_) => {
            return faulted(
                path,
                Some(module),
                None,
                "the parser returned something other than a module",
            );
        }
        Err(error) => {
            let line = lines.line_of(usize::from(error.offset));
            return faulted(path, Some(module), Some(line), &error.error.to_string());
        }
    };
    let mut scanner = Scanner {
        path,
        lines: &lines,
        module,
        is_package,
        records: Vec::new(),
        bindings: Vec::new(),
        faults: Vec::new(),
        depth: 0,
        too_deep_reported: false,
    };
    scanner.record_module();
    scanner.walk(
        &body,
        module,
        Scope::Module,
        Flow {
            conditional: false,
            runtime: true,
        },
    );
    scanner.finish()
}

/// Checks the file's size and nesting from its tokens, before any parser recursion. Returns the reason to refuse.
/// Stops at the first lexical error, which the parser then reports.
fn precheck(text: &str) -> Option<String> {
    let mut tokens = 0_usize;
    let mut brackets = 0_usize;
    let mut indent = 0_usize;
    for item in lex(text, Mode::Module) {
        let Ok((token, _)) = item else {
            return None;
        };
        tokens += 1;
        if tokens > MAX_TOKENS {
            return Some(format!(
                "the file has more than {MAX_TOKENS} tokens, which is over the parsing limit"
            ));
        }
        match token {
            Tok::Lpar | Tok::Lsqb | Tok::Lbrace => {
                brackets += 1;
                if brackets > MAX_BRACKET_DEPTH {
                    return Some(format!(
                        "brackets nest deeper than {MAX_BRACKET_DEPTH} levels"
                    ));
                }
            }
            Tok::Rpar | Tok::Rsqb | Tok::Rbrace => brackets = brackets.saturating_sub(1),
            Tok::Indent => {
                indent += 1;
                if indent > MAX_INDENT_DEPTH {
                    return Some(format!(
                        "indentation is deeper than {MAX_INDENT_DEPTH} levels"
                    ));
                }
            }
            Tok::Dedent => indent = indent.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// A scan that reports one fault and names the module.
fn faulted(path: &RelPath, module: Option<&Symbol>, line: Option<u32>, message: &str) -> Scan {
    Scan {
        module: module.cloned(),
        definitions: Vec::new(),
        bindings: Vec::new(),
        faults: vec![fault(path, line, message)],
    }
}

/// The fault for one place in a file.
fn fault(path: &RelPath, line: Option<u32>, message: &str) -> FileFault {
    FileFault {
        path: path.clone(),
        line,
        message: message.to_owned(),
    }
}

/// The module a path names, and whether it is a package's `__init__.py`. The `Err` is the reason it names none.
fn module_of(path: &RelPath) -> Result<(Symbol, bool), String> {
    let mut parts: Vec<&str> = path.as_str().split('/').collect();
    if parts.len() > 1 && parts.first() == Some(&"src") {
        parts.remove(0);
    }
    let file = parts.pop().unwrap_or_default();
    let stem = file.strip_suffix(".py").unwrap_or(file);
    let is_package = stem == "__init__";
    if !is_package {
        parts.push(stem);
    }
    if parts.is_empty() {
        return Err(
            "a __init__.py at the package root names no module; put it in a package directory"
                .to_owned(),
        );
    }
    if let Some(part) = parts.iter().find(|part| Symbol::new(part).is_err()) {
        return Err(format!(
            "the path part {part:?} is not an ASCII identifier, so the file names no module"
        ));
    }
    let module = Symbol::new(&parts.join("."))
        .map_err(|_| "the module name is too long to be a symbol".to_owned())?;
    Ok((module, is_package))
}

/// `prefix.name`, when both parts make a symbol.
fn qualify(prefix: &Symbol, name: &str) -> Option<Symbol> {
    Symbol::new(&format!("{prefix}.{name}")).ok()
}

/// Whether an `if` test is `TYPE_CHECKING`, which is false at runtime.
fn is_type_checking(test: &Expr) -> bool {
    match test {
        Expr::Name(name) => name.id.as_str() == "TYPE_CHECKING",
        Expr::Attribute(attribute) => attribute.attr.as_str() == "TYPE_CHECKING",
        _ => false,
    }
}

/// Whether the decorators make the definition a part of a property or overload chain, and whether one is `overload`.
fn decorator_flags(decorators: &[Expr]) -> (bool, bool) {
    let mut chain = false;
    let mut overload = false;
    for decorator in decorators {
        let (is_chain, is_overload) = match decorator {
            Expr::Name(name) => match name.id.as_str() {
                "property" => (true, false),
                "overload" => (true, true),
                _ => (false, false),
            },
            Expr::Attribute(attribute) => match attribute.attr.as_str() {
                "setter" | "getter" | "deleter" => (true, false),
                "overload" => (true, true),
                _ => (false, false),
            },
            _ => (false, false),
        };
        chain |= is_chain;
        overload |= is_overload;
    }
    (chain, overload)
}

/// The names an assignment target binds, which are plain names, possibly inside tuples, lists or starred items.
fn target_names(target: &Expr, out: &mut Vec<String>) {
    match target {
        Expr::Name(name) => out.push(name.id.as_str().to_owned()),
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|item| target_names(item, out)),
        Expr::List(list) => list.elts.iter().for_each(|item| target_names(item, out)),
        Expr::Starred(starred) => target_names(&starred.value, out),
        _ => {}
    }
}

/// Folds a property or overload chain into one definition: all its parts, of one name in one file, unconditional.
/// A chain is every part a property or overload decorator marks, or the overloads with their one plain implementation.
fn fold_chains(records: Vec<Record>) -> Vec<Record> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, record) in records.iter().enumerate() {
        if record.definition.kind != SymbolKind::Module {
            groups
                .entry(record.definition.symbol.to_string())
                .or_default()
                .push(index);
        }
    }
    let mut slots: Vec<Option<Record>> = records.into_iter().map(Some).collect();
    for indexes in groups.values().filter(|indexes| indexes.len() > 1) {
        let members: Vec<&Record> = indexes.iter().filter_map(|&i| slots[i].as_ref()).collect();
        let plain = members.iter().filter(|record| !record.chain).count();
        let overloads = members.iter().any(|record| record.overload);
        let foldable = members
            .iter()
            .all(|record| !record.conditional && record.runtime)
            && (plain == 0 || (plain == 1 && overloads));
        if !foldable {
            continue;
        }
        let start = members
            .iter()
            .map(|record| record.definition.lines.start())
            .min()
            .unwrap_or(1);
        let end = members
            .iter()
            .map(|record| record.definition.lines.end())
            .max()
            .unwrap_or(start);
        let Ok(lines) = LineRange::new(start, end) else {
            continue;
        };
        let first = indexes[0];
        for &index in &indexes[1..] {
            slots[index] = None;
        }
        if let Some(record) = slots[first].as_mut() {
            record.definition.lines = lines;
            record.chain = true;
        }
    }
    slots.into_iter().flatten().collect()
}

/// Walks one parsed module and collects its definitions and bindings.
struct Scanner<'a> {
    path: &'a RelPath,
    lines: &'a LineIndex,
    module: &'a Symbol,
    is_package: bool,
    records: Vec<Record>,
    bindings: Vec<Binding>,
    faults: Vec<FileFault>,
    depth: usize,
    too_deep_reported: bool,
}

impl Scanner<'_> {
    /// The 1-based line of a byte offset.
    fn line_at(&self, range: TextRange) -> u32 {
        self.lines.line_of(range.start().to_usize())
    }

    /// Records the module itself as a definition spanning the whole file, and as its binding.
    fn record_module(&mut self) {
        let count = self.lines.line_count().max(1);
        if let Ok(lines) = LineRange::new(1, count) {
            self.records.push(Record {
                definition: Definition {
                    symbol: self.module.clone(),
                    kind: SymbolKind::Module,
                    asynchronous: false,
                    path: self.path.clone(),
                    lines,
                },
                chain: false,
                overload: false,
                conditional: false,
                runtime: true,
            });
        }
    }

    /// Visits a statement list in source order. Past `MAX_NESTING` the list is not read, and the file gets one fault.
    fn walk(&mut self, body: &[Stmt], prefix: &Symbol, scope: Scope, flow: Flow) {
        if self.depth >= MAX_NESTING {
            if !self.too_deep_reported {
                self.too_deep_reported = true;
                let line = body.first().map_or(1, |first| self.line_at(first.range()));
                self.faults.push(fault(
                    self.path,
                    Some(line),
                    &format!("statements nest deeper than {MAX_NESTING} levels, so the rest of the file is not read"),
                ));
            }
            return;
        }
        self.depth += 1;
        for statement in body {
            let line = self.line_at(statement.range());
            match statement {
                Stmt::FunctionDef(def) => self.function(
                    prefix,
                    scope,
                    Head {
                        name: &def.name,
                        asynchronous: false,
                        decorators: &def.decorator_list,
                        range: def.range(),
                    },
                    &def.body,
                    flow,
                ),
                Stmt::AsyncFunctionDef(def) => self.function(
                    prefix,
                    scope,
                    Head {
                        name: &def.name,
                        asynchronous: true,
                        decorators: &def.decorator_list,
                        range: def.range(),
                    },
                    &def.body,
                    flow,
                ),
                Stmt::ClassDef(class) => {
                    let head = Head {
                        name: &class.name,
                        asynchronous: false,
                        decorators: &class.decorator_list,
                        range: class.range(),
                    };
                    if let Some(symbol) = self.define(prefix, &head, SymbolKind::Class, flow) {
                        let inner = Flow {
                            conditional: false,
                            runtime: flow.runtime,
                        };
                        self.walk(&class.body, &symbol, Scope::Class, inner);
                    }
                }
                Stmt::If(node) if is_type_checking(&node.test) => {
                    let inside = Flow {
                        conditional: true,
                        runtime: false,
                    };
                    self.walk(&node.body, prefix, scope, inside);
                    let otherwise = Flow {
                        conditional: true,
                        runtime: flow.runtime,
                    };
                    self.walk(&node.orelse, prefix, scope, otherwise);
                }
                Stmt::If(node) => {
                    let inside = Flow {
                        conditional: true,
                        runtime: flow.runtime,
                    };
                    self.walk(&node.body, prefix, scope, inside);
                    self.walk(&node.orelse, prefix, scope, inside);
                }
                Stmt::Import(import) if scope != Scope::Function => {
                    for alias in &import.names {
                        let full = alias.name.as_str();
                        let (bound, target) = match &alias.asname {
                            Some(asname) => (asname.as_str(), full),
                            None => {
                                let first = full.split('.').next().unwrap_or(full);
                                (first, first)
                            }
                        };
                        self.bind_import(prefix, bound, target, line, flow);
                    }
                }
                Stmt::ImportFrom(import) if scope != Scope::Function => {
                    self.import_from(prefix, import, line, flow);
                }
                Stmt::Assign(assign) if scope != Scope::Function => {
                    for target in &assign.targets {
                        self.assign(prefix, target, line, flow);
                    }
                }
                Stmt::AnnAssign(assign) if scope != Scope::Function && assign.value.is_some() => {
                    self.assign(prefix, &assign.target, line, flow);
                }
                Stmt::AugAssign(assign) if scope != Scope::Function => {
                    self.assign(prefix, &assign.target, line, flow);
                }
                other => {
                    let inside = Flow {
                        conditional: true,
                        runtime: flow.runtime,
                    };
                    for nested in nested_bodies(other) {
                        self.walk(nested, prefix, scope, inside);
                    }
                }
            }
        }
        self.depth -= 1;
    }

    /// Records one `def`, then visits its body.
    fn function(
        &mut self,
        prefix: &Symbol,
        scope: Scope,
        head: Head<'_>,
        body: &[Stmt],
        flow: Flow,
    ) {
        let kind = if scope == Scope::Class {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        if let Some(symbol) = self.define(prefix, &head, kind, flow) {
            let inner = Flow {
                conditional: false,
                runtime: flow.runtime,
            };
            self.walk(body, &symbol, Scope::Function, inner);
        }
    }

    /// Records a definition, and returns its qualified name. A name that is not an ASCII identifier is reported as a
    /// fault, and that definition alone is left out.
    fn define(
        &mut self,
        prefix: &Symbol,
        head: &Head<'_>,
        kind: SymbolKind,
        flow: Flow,
    ) -> Option<Symbol> {
        let line = self.line_at(head.range);
        let Some(symbol) = qualify(prefix, head.name.as_str()) else {
            self.name_fault(head.name.as_str(), line);
            return None;
        };
        let lines = self.span(head.decorators, head.range)?;
        let (chain, overload) = decorator_flags(head.decorators);
        self.records.push(Record {
            definition: Definition {
                symbol: symbol.clone(),
                kind,
                asynchronous: head.asynchronous,
                path: self.path.clone(),
                lines,
            },
            chain,
            overload,
            conditional: flow.conditional,
            runtime: flow.runtime,
        });
        Some(symbol)
    }

    /// The lines from the first decorator, or the keyword, through the statement's last line.
    fn span(&mut self, decorators: &[Expr], range: TextRange) -> Option<LineRange> {
        let mut start = range.start().to_usize();
        for decorator in decorators {
            start = start.min(decorator.range().start().to_usize());
        }
        let end = range.end().to_usize().max(start + 1) - 1;
        let first = self.lines.line_of(start);
        let last = self.lines.line_of(end).max(first);
        if let Ok(lines) = LineRange::new(first, last) {
            Some(lines)
        } else {
            self.faults
                .push(fault(self.path, Some(first), "a definition has no lines"));
            None
        }
    }

    /// Reports a name that cannot be a symbol.
    fn name_fault(&mut self, name: &str, line: u32) {
        self.faults.push(fault(
            self.path,
            Some(line),
            &format!("the name {name:?} is not an ASCII identifier, so it has no symbol"),
        ));
    }

    /// Records a binding of `name` to `target` from an import.
    fn bind_import(&mut self, prefix: &Symbol, name: &str, target: &str, line: u32, flow: Flow) {
        if !flow.runtime {
            return;
        }
        let Some(symbol) = qualify(prefix, name) else {
            self.name_fault(name, line);
            return;
        };
        let Ok(target) = Symbol::new(target) else {
            self.faults.push(fault(
                self.path,
                Some(line),
                &format!("the import target {target:?} is not a symbol"),
            ));
            return;
        };
        self.bindings.push(Binding {
            symbol,
            role: BindingRole::Import { target },
            path: self.path.clone(),
            line,
            conditional: flow.conditional,
        });
    }

    /// Records the names of a `from ... import ...`. A relative module is resolved against the file's own package.
    /// A star import binds names this scan cannot see, so it binds nothing here.
    fn import_from(
        &mut self,
        prefix: &Symbol,
        import: &ast::StmtImportFrom,
        line: u32,
        flow: Flow,
    ) {
        let level = import.level.as_ref().map_or(0, |level| level.to_u32());
        let mut package: Vec<&str> = self.module.as_str().split('.').collect();
        if !self.is_package {
            package.pop();
        }
        let base: Vec<&str> = if level == 0 {
            Vec::new()
        } else {
            let drop = usize::try_from(level - 1).unwrap_or(usize::MAX);
            match package.len().checked_sub(drop) {
                Some(keep) if keep > 0 => package[..keep].to_vec(),
                _ => return,
            }
        };
        let mut target_module: Vec<&str> = base;
        if let Some(module) = &import.module {
            target_module.extend(module.as_str().split('.'));
        }
        if target_module.is_empty() {
            return;
        }
        let target_module = target_module.join(".");
        for alias in &import.names {
            if alias.name.as_str() == "*" {
                continue;
            }
            let bound = alias.asname.as_ref().unwrap_or(&alias.name);
            let target = format!("{target_module}.{}", alias.name.as_str());
            self.bind_import(prefix, bound.as_str(), &target, line, flow);
        }
    }

    /// Records the names an assignment binds, when it runs at runtime.
    fn assign(&mut self, prefix: &Symbol, target: &Expr, line: u32, flow: Flow) {
        if !flow.runtime {
            return;
        }
        let mut names = Vec::new();
        target_names(target, &mut names);
        for name in names {
            let Some(symbol) = qualify(prefix, &name) else {
                self.name_fault(&name, line);
                continue;
            };
            self.bindings.push(Binding {
                symbol,
                role: BindingRole::Assignment,
                path: self.path.clone(),
                line,
                conditional: flow.conditional,
            });
        }
    }

    /// Folds the chains, turns each runtime definition into a binding, and returns the scan.
    fn finish(self) -> Scan {
        let records = fold_chains(self.records);
        let mut bindings = self.bindings;
        let mut definitions = Vec::with_capacity(records.len());
        for record in records {
            if record.runtime {
                bindings.push(Binding {
                    symbol: record.definition.symbol.clone(),
                    role: BindingRole::Definition,
                    path: self.path.clone(),
                    line: record.definition.lines.start(),
                    conditional: record.conditional,
                });
            }
            definitions.push(record.definition);
        }
        definitions.sort_by(|left, right| {
            left.lines
                .start()
                .cmp(&right.lines.start())
                .then_with(|| left.symbol.cmp(&right.symbol))
        });
        bindings.sort_by_key(|binding| binding.line);
        Scan {
            module: Some(self.module.clone()),
            definitions,
            bindings,
            faults: self.faults,
        }
    }
}

/// The statement lists nested in a compound statement that is not a definition or an import.
fn nested_bodies(statement: &Stmt) -> Vec<&[Stmt]> {
    match statement {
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
