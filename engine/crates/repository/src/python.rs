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

use crate::error::surfaced;
use crate::language::{
    Binding, BindingRole, Definition, FileFault, Hazard, Language, Scan, SymbolKind, Token, Value,
};
use crate::lines::LineIndex;
use hypertrial_contracts::{LineRange, RelPath, Symbol};
use rustpython_ast::Visitor;
use rustpython_parser::Tok;
use rustpython_parser::ast::{self, Expr, Ranged, Stmt};
use rustpython_parser::lexer::lex;
use rustpython_parser::text_size::TextRange;
use rustpython_parser::{Mode, parse};
use std::collections::{BTreeMap, BTreeSet};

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
                    star_import_lines: Vec::new(),
                    values: Vec::new(),
                    hazards: vec![unread(path, None)],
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
        let mut depth = 0_u32;
        let mut tokens = Vec::new();
        for (token, range) in lex(text, Mode::Module).map_while(Result::ok) {
            match token {
                // Indentation is carried by the depth of each token, not by Indent and Dedent tokens. A block that
                // moves keeps its shape, and a line that starts a block does not take the block's closing token.
                Tok::Indent => depth += 1,
                Tok::Dedent => depth = depth.saturating_sub(1),
                other => tokens.push(Token {
                    line: lines.line_of(range.start().to_usize()),
                    depth,
                    text: format!("{other:?}"),
                }),
            }
        }
        tokens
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
        star_import_lines: Vec::new(),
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
    let mut scan = scanner.finish();
    let mut finder = StaticFinder {
        path,
        lines: &lines,
        frames: Vec::new(),
        hazards: Vec::new(),
        values: Vec::new(),
    };
    for statement in body {
        finder.visit_stmt(statement);
    }
    scan.values = finder.values;
    scan.hazards = finder.hazards;
    scan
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
        star_import_lines: Vec::new(),
        values: Vec::new(),
        hazards: vec![unread(path, line)],
    }
}

/// The hazard of a file the scan could not read in full: its names and values are not known.
fn unread(path: &RelPath, line: Option<u32>) -> Hazard {
    Hazard {
        path: path.clone(),
        line: line.unwrap_or(1),
        what: "a file the scanner could not read in full",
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

/// `prefix.name` as a symbol, or the reason it is not one. A symbol is at most 256 bytes, which is reported as its
/// own reason, so a long name is not mistaken for a name that is not an identifier.
fn qualify(prefix: &Symbol, name: &str) -> Result<Symbol, String> {
    let text = format!("{prefix}.{name}");
    if text.len() > 256 {
        return Err(format!(
            "the symbol {} is {} bytes, over the 256-byte limit, so it has no symbol",
            surfaced(&text),
            text.len()
        ));
    }
    Symbol::new(&text)
        .map_err(|_| format!("the name {name:?} is not an ASCII identifier, so it has no symbol"))
}

/// Whether an `if` test is `TYPE_CHECKING`, which is false at runtime.
fn is_type_checking(test: &Expr) -> bool {
    match test {
        Expr::Name(name) => name.id.as_str() == "TYPE_CHECKING",
        Expr::Attribute(attribute) => attribute.attr.as_str() == "TYPE_CHECKING",
        _ => false,
    }
}

/// Whether a decorator makes the definition a property: `@property`, or `@name.setter`, `@name.getter` or `@name.deleter`.
fn is_property(decorators: &[Expr]) -> bool {
    decorators.iter().any(|decorator| match decorator {
        Expr::Name(name) => matches!(name.id.as_str(), "property" | "cached_property"),
        Expr::Attribute(attribute) => {
            matches!(
                attribute.attr.as_str(),
                "setter" | "getter" | "deleter" | "cached_property"
            )
        }
        _ => false,
    })
}

/// Whether some decorator is one the engine does not recognize. The recognized ones are the property parts, `staticmethod`,
/// `classmethod` and `overload`, by name or as an attribute.
fn unknown_decorator(decorators: &[Expr]) -> bool {
    decorators.iter().any(|decorator| {
        let name = match decorator {
            Expr::Name(name) => name.id.as_str(),
            Expr::Attribute(attribute) => attribute.attr.as_str(),
            _ => return true,
        };
        !matches!(
            name,
            "property"
                | "cached_property"
                | "setter"
                | "getter"
                | "deleter"
                | "staticmethod"
                | "classmethod"
                | "overload"
        )
    })
}

/// The dotted text of a name or an attribute chain, such as `pkg.Base`. Any other expression has none.
fn dotted(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Name(name) => Some(name.id.as_str().to_owned()),
        Expr::Attribute(attribute) => {
            dotted(&attribute.value).map(|head| format!("{head}.{}", attribute.attr.as_str()))
        }
        // A subscripted base, such as `Queue[int]`, is the base it subscripts.
        Expr::Subscript(subscript) => dotted(&subscript.value),
        _ => None,
    }
}

/// The constructs of a module that can give a name a value the scan does not read, and the values it assigns (O75). It
/// visits the whole module, so a hazard in a nested class or function is found too.
struct StaticFinder<'a> {
    path: &'a RelPath,
    lines: &'a LineIndex,
    /// The enclosing scopes, outermost first.
    frames: Vec<Frame>,
    hazards: Vec<Hazard>,
    values: Vec<Value>,
}

/// An enclosing scope: a class body, or a function with its receiver (the first parameter of a method) and its
/// parameters.
enum Frame {
    Class,
    Function {
        receiver: Option<String>,
        parameters: Vec<String>,
    },
}

impl StaticFinder<'_> {
    fn hazard(&mut self, start: usize, what: &'static str) {
        let line = self.lines.line_of(start);
        self.hazards.push(Hazard {
            path: self.path.clone(),
            line,
            what,
        });
    }

    /// Whether `name` is the receiver of an enclosing method.
    fn is_receiver(&self, name: &str) -> bool {
        self.frames.iter().any(|frame| {
            matches!(frame, Frame::Function { receiver: Some(receiver), .. } if receiver == name)
        })
    }

    /// The parameters of the enclosing functions, which are locals of the assignment.
    fn locals(&self) -> Vec<String> {
        self.frames
            .iter()
            .flat_map(|frame| match frame {
                Frame::Function { parameters, .. } => parameters.clone(),
                Frame::Class => Vec::new(),
            })
            .collect()
    }

    /// The frame of a function about to be entered. A method's receiver is its first positional parameter. A definition
    /// named `__getattr__` or `__getattribute__` is a hazard, since it answers names the scan does not read.
    fn enter_function(&mut self, name: &str, arguments: &ast::Arguments, start: usize) -> Frame {
        if name == "__getattr__" || name == "__getattribute__" {
            self.hazard(start, "a definition of __getattr__ or __getattribute__");
        }
        let receiver = if matches!(self.frames.last(), Some(Frame::Class)) {
            arguments
                .posonlyargs
                .first()
                .or_else(|| arguments.args.first())
                .map(|first| first.def.arg.as_str().to_owned())
        } else {
            None
        };
        let parameters = arguments
            .posonlyargs
            .iter()
            .chain(&arguments.args)
            .chain(&arguments.kwonlyargs)
            .map(|parameter| parameter.def.arg.as_str().to_owned())
            .chain(
                arguments
                    .vararg
                    .iter()
                    .map(|arg| arg.arg.as_str().to_owned()),
            )
            .chain(
                arguments
                    .kwarg
                    .iter()
                    .map(|arg| arg.arg.as_str().to_owned()),
            )
            .collect();
        Frame::Function {
            receiver,
            parameters,
        }
    }

    /// Checks an assignment target: an attribute set on anything but a method's receiver can reach any object.
    fn target(&mut self, target: &Expr) {
        match target {
            Expr::Attribute(node) => {
                let receiver =
                    matches!(&*node.value, Expr::Name(name) if self.is_receiver(name.id.as_str()));
                if !receiver {
                    self.hazard(
                        node.range().start().to_usize(),
                        "an attribute set on something other than a method's receiver",
                    );
                }
            }
            Expr::Tuple(node) => node.elts.iter().for_each(|elt| self.target(elt)),
            Expr::List(node) => node.elts.iter().for_each(|elt| self.target(elt)),
            Expr::Starred(node) => self.target(&node.value),
            _ => {}
        }
    }

    /// Records the value an assignment gives its targets: each name it is, or unknown.
    fn assigned(&mut self, value: &Expr) {
        let locals = self.locals();
        let mut names = Vec::new();
        if value_names(value, &locals, &mut names) {
            self.values.extend(names.into_iter().map(Value::Name));
        } else {
            self.values.push(Value::Unknown);
        }
    }
}

/// The names a value may be, pushed to `names`. Returns false when the value is not made of constants and names, such as
/// the result of a call, so it may be any object.
fn value_names(expression: &Expr, locals: &[String], names: &mut Vec<String>) -> bool {
    match expression {
        Expr::Constant(_) => true,
        Expr::Name(name) => {
            if !locals.iter().any(|local| local == name.id.as_str()) {
                names.push(name.id.as_str().to_owned());
            }
            true
        }
        Expr::Attribute(_) => match dotted(expression) {
            Some(text) => {
                names.push(text);
                true
            }
            None => false,
        },
        Expr::Tuple(node) => node.elts.iter().all(|elt| value_names(elt, locals, names)),
        Expr::List(node) => node.elts.iter().all(|elt| value_names(elt, locals, names)),
        Expr::Set(node) => node.elts.iter().all(|elt| value_names(elt, locals, names)),
        Expr::Dict(node) => {
            node.keys
                .iter()
                .flatten()
                .all(|key| value_names(key, locals, names))
                && node
                    .values
                    .iter()
                    .all(|value| value_names(value, locals, names))
        }
        _ => false,
    }
}

/// The hazard a call names, when the call can give a name a value the scan does not read. `getattr` is one only when its
/// name is not a string literal.
fn call_hazard(name: &str, arguments: &[Expr]) -> Option<&'static str> {
    match name {
        "setattr" => Some("a call of setattr"),
        "exec" => Some("a call of exec"),
        "eval" => Some("a call of eval"),
        "globals" => Some("a call of globals"),
        "vars" => Some("a call of vars"),
        "__import__" => Some("a call of __import__"),
        "getattr" => match arguments.get(1) {
            Some(Expr::Constant(constant)) if matches!(constant.value, ast::Constant::Str(_)) => {
                None
            }
            _ => Some("a getattr whose name is not a literal"),
        },
        _ => None,
    }
}

impl Visitor for StaticFinder<'_> {
    fn visit_stmt(&mut self, node: Stmt) {
        let start = node.range().start().to_usize();
        let frame = match &node {
            Stmt::ClassDef(_) => Some(Frame::Class),
            Stmt::FunctionDef(definition) => {
                Some(self.enter_function(definition.name.as_str(), &definition.args, start))
            }
            Stmt::AsyncFunctionDef(definition) => {
                Some(self.enter_function(definition.name.as_str(), &definition.args, start))
            }
            _ => None,
        };
        match &node {
            Stmt::Assign(assign) => {
                assign.targets.iter().for_each(|target| self.target(target));
                self.assigned(&assign.value);
            }
            Stmt::AugAssign(assign) => {
                self.target(&assign.target);
                self.assigned(&assign.value);
            }
            Stmt::AnnAssign(assign) => {
                self.target(&assign.target);
                if let Some(value) = &assign.value {
                    self.assigned(value);
                }
            }
            Stmt::Import(import)
                if import
                    .names
                    .iter()
                    .any(|alias| alias.name.as_str().split('.').next() == Some("importlib")) =>
            {
                self.hazard(start, "an import of importlib");
            }
            Stmt::ImportFrom(import)
                if import.module.as_ref().is_some_and(|module| {
                    module.as_str().split('.').next() == Some("importlib")
                }) =>
            {
                self.hazard(start, "an import of importlib");
            }
            _ => {}
        }
        let entered = frame.is_some();
        if let Some(frame) = frame {
            self.frames.push(frame);
        }
        self.generic_visit_stmt(node);
        if entered {
            self.frames.pop();
        }
    }

    fn visit_expr(&mut self, node: Expr) {
        let start = node.range().start().to_usize();
        match &node {
            Expr::Call(call) => {
                if let Expr::Name(name) = &*call.func
                    && let Some(what) = call_hazard(name.id.as_str(), &call.args)
                {
                    self.hazard(start, what);
                }
            }
            Expr::Name(name) if name.id.as_str() == "importlib" => {
                self.hazard(start, "a use of importlib");
            }
            Expr::Attribute(attribute) if attribute.attr.as_str() == "__dict__" => {
                self.hazard(start, "a use of __dict__");
            }
            Expr::Attribute(attribute)
                if matches!(attribute.attr.as_str(), "__setattr__" | "__delattr__") =>
            {
                self.hazard(start, "a use of __setattr__ or __delattr__");
            }
            _ => {}
        }
        self.generic_visit_expr(node);
    }
}

/// Finds a call to `setattr` and a use of `__dict__`, which can give an instance attributes the scanner does not read.
#[derive(Default)]
struct DynamicFinder {
    found: bool,
}

impl Visitor for DynamicFinder {
    fn visit_expr(&mut self, node: Expr) {
        match &node {
            Expr::Call(call) if matches!(&*call.func, Expr::Name(name) if name.id.as_str() == "setattr") =>
            {
                self.found = true;
            }
            Expr::Attribute(attribute) if attribute.attr.as_str() == "__dict__" => {
                self.found = true
            }
            _ => {}
        }
        self.generic_visit_expr(node);
    }
}

/// Whether a method body calls `setattr` or uses `__dict__`, anywhere in it.
fn uses_dynamic_attributes(body: &[Stmt]) -> bool {
    let mut finder = DynamicFinder::default();
    for statement in body {
        finder.visit_stmt(statement.clone());
    }
    finder.found
}

/// The names assigned as `<receiver>.<name>` in a method body, including in its nested blocks and not in nested
/// definitions.
fn self_assignments(body: &[Stmt], receiver: &str, names: &mut BTreeSet<String>) {
    for statement in body {
        match statement {
            Stmt::Assign(node) => {
                for target in &node.targets {
                    self_target(target, receiver, names);
                }
            }
            Stmt::AugAssign(node) => self_target(&node.target, receiver, names),
            Stmt::AnnAssign(node) => self_target(&node.target, receiver, names),
            Stmt::FunctionDef(_) | Stmt::AsyncFunctionDef(_) | Stmt::ClassDef(_) => {}
            Stmt::If(node) => {
                self_assignments(&node.body, receiver, names);
                self_assignments(&node.orelse, receiver, names);
            }
            other => {
                for nested in nested_bodies(other) {
                    self_assignments(nested, receiver, names);
                }
            }
        }
    }
}

/// Records `<receiver>.<name>` when it is an assignment target, and the names inside a tuple or list target.
fn self_target(target: &Expr, receiver: &str, names: &mut BTreeSet<String>) {
    match target {
        Expr::Attribute(attribute) => {
            if matches!(&*attribute.value, Expr::Name(name) if name.id.as_str() == receiver) {
                names.insert(attribute.attr.as_str().to_owned());
            }
        }
        Expr::Tuple(tuple) => tuple
            .elts
            .iter()
            .for_each(|element| self_target(element, receiver, names)),
        Expr::List(list) => list
            .elts
            .iter()
            .for_each(|element| self_target(element, receiver, names)),
        _ => {}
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
        let property = members.iter().any(|record| record.definition.property);
        let unknown = members
            .iter()
            .any(|record| record.definition.unknown_decorator);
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
            record.definition.property = property;
            record.definition.unknown_decorator = unknown;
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
    star_import_lines: Vec<u32>,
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
                    property: false,
                    bases: Vec::new(),
                    instance_attributes: Vec::new(),
                    unknown_decorator: false,
                    dynamic_attributes: false,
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
            if scope != Scope::Function {
                self.header_bindings(statement, prefix, flow, line);
            }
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
                        self.describe_class(&symbol, class);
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
                    // The else branch of `if TYPE_CHECKING:` runs at runtime, as often as the `if` does.
                    let otherwise = Flow {
                        conditional: flow.conditional,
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
        let symbol = match qualify(prefix, head.name.as_str()) {
            Ok(symbol) => symbol,
            Err(reason) => {
                self.name_fault(line, &reason);
                return None;
            }
        };
        let lines = self.span(head.decorators, head.range)?;
        let (chain, overload) = decorator_flags(head.decorators);
        self.records.push(Record {
            definition: Definition {
                symbol: symbol.clone(),
                kind,
                asynchronous: head.asynchronous,
                property: is_property(head.decorators),
                bases: Vec::new(),
                instance_attributes: Vec::new(),
                unknown_decorator: unknown_decorator(head.decorators),
                dynamic_attributes: false,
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

    /// Sets the bases and the instance attributes of a class that `define` has just recorded.
    fn describe_class(&mut self, symbol: &Symbol, class: &ast::StmtClassDef) {
        if let Some(record) = self
            .records
            .iter_mut()
            .rev()
            .find(|record| &record.definition.symbol == symbol)
        {
            record.definition.bases = class
                .bases
                .iter()
                .map(|base| dotted(base).unwrap_or_default())
                .collect();
            let mut names = BTreeSet::new();
            let mut dynamic = false;
            for statement in &class.body {
                let (arguments, body) = match statement {
                    Stmt::FunctionDef(method) => (&method.args, &method.body),
                    Stmt::AsyncFunctionDef(method) => (&method.args, &method.body),
                    _ => continue,
                };
                // The receiver is the first parameter, whatever it is called.
                let first = arguments
                    .posonlyargs
                    .first()
                    .or_else(|| arguments.args.first());
                if let Some(first) = first {
                    self_assignments(body, first.def.arg.as_str(), &mut names);
                }
                dynamic |= uses_dynamic_attributes(body);
            }
            record.definition.instance_attributes = names.into_iter().collect();
            record.definition.dynamic_attributes = dynamic;
        }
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

    /// Reports a name that cannot be a symbol, with the reason.
    fn name_fault(&mut self, line: u32, reason: &str) {
        self.faults.push(fault(self.path, Some(line), reason));
    }

    /// Records a binding of `name` to `target` from an import.
    fn bind_import(&mut self, prefix: &Symbol, name: &str, target: &str, line: u32, flow: Flow) {
        if !flow.runtime {
            return;
        }
        let symbol = match qualify(prefix, name) {
            Ok(symbol) => symbol,
            Err(reason) => {
                self.name_fault(line, &reason);
                return;
            }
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
        if import.names.iter().any(|alias| alias.name.as_str() == "*") {
            self.star_import_lines.push(line);
        }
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

    /// Records `name` as bound by an assignment at `line`, when it runs at runtime.
    fn bind_name(
        &mut self,
        prefix: &Symbol,
        name: &str,
        line: u32,
        conditional: bool,
        runtime: bool,
    ) {
        if !runtime {
            return;
        }
        match qualify(prefix, name) {
            Ok(symbol) => self.bindings.push(Binding {
                symbol,
                role: BindingRole::Assignment,
                path: self.path.clone(),
                line,
                conditional,
            }),
            Err(reason) => self.name_fault(line, &reason),
        }
    }

    /// Records the names an assignment binds, when it runs at runtime.
    fn assign(&mut self, prefix: &Symbol, target: &Expr, line: u32, flow: Flow) {
        let mut names = Vec::new();
        target_names(target, &mut names);
        for name in names {
            self.bind_name(prefix, &name, line, flow.conditional, flow.runtime);
        }
    }

    /// Records the names a statement binds in its own header, which its nested bodies do not repeat: walrus targets in
    /// its expressions, `for` and `with` targets, `except ... as` names, `match` captures, `del` targets and `type`
    /// aliases. A name bound by a loop, a `with`, a handler or a `match` case is conditional, since the block may not
    /// run. Names bound inside a function do not bind at module or class level, so this is not called there.
    fn header_bindings(&mut self, statement: &Stmt, prefix: &Symbol, flow: Flow, line: u32) {
        let mut walrus = WalrusFinder::default();
        for expression in statement_expressions(statement) {
            walrus.visit_expr(expression.clone());
        }
        for name in &walrus.names {
            self.bind_name(prefix, name, line, flow.conditional, flow.runtime);
        }
        let mut conditional_names = Vec::new();
        let mut plain_names = Vec::new();
        match statement {
            Stmt::For(node) => target_names(&node.target, &mut conditional_names),
            Stmt::AsyncFor(node) => target_names(&node.target, &mut conditional_names),
            Stmt::With(node) => with_targets(&node.items, &mut conditional_names),
            Stmt::AsyncWith(node) => with_targets(&node.items, &mut conditional_names),
            Stmt::Try(node) => handler_names(&node.handlers, &mut conditional_names),
            Stmt::TryStar(node) => handler_names(&node.handlers, &mut conditional_names),
            Stmt::Match(node) => {
                for case in &node.cases {
                    pattern_names(&case.pattern, &mut conditional_names);
                }
            }
            Stmt::Delete(node) => {
                for target in &node.targets {
                    target_names(target, &mut plain_names);
                }
            }
            Stmt::TypeAlias(node) => target_names(&node.name, &mut plain_names),
            _ => {}
        }
        for name in conditional_names {
            self.bind_name(prefix, &name, line, true, flow.runtime);
        }
        for name in plain_names {
            self.bind_name(prefix, &name, line, flow.conditional, flow.runtime);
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
            star_import_lines: self.star_import_lines,
            values: Vec::new(),
            hazards: Vec::new(),
        }
    }
}

/// The expressions a statement evaluates in its own header, not in a nested statement list.
fn statement_expressions(statement: &Stmt) -> Vec<&Expr> {
    let mut found: Vec<&Expr> = Vec::new();
    match statement {
        Stmt::Expr(node) => found.push(node.value.as_ref()),
        Stmt::Assign(node) => found.push(node.value.as_ref()),
        Stmt::AugAssign(node) => found.push(node.value.as_ref()),
        Stmt::AnnAssign(node) => found.extend(node.value.as_deref()),
        Stmt::Return(node) => found.extend(node.value.as_deref()),
        Stmt::Raise(node) => {
            found.extend(node.exc.as_deref());
            found.extend(node.cause.as_deref());
        }
        Stmt::Assert(node) => {
            found.push(node.test.as_ref());
            found.extend(node.msg.as_deref());
        }
        Stmt::If(node) => found.push(node.test.as_ref()),
        Stmt::While(node) => found.push(node.test.as_ref()),
        Stmt::For(node) => found.push(node.iter.as_ref()),
        Stmt::AsyncFor(node) => found.push(node.iter.as_ref()),
        Stmt::With(node) => found.extend(node.items.iter().map(|item| &item.context_expr)),
        Stmt::AsyncWith(node) => found.extend(node.items.iter().map(|item| &item.context_expr)),
        Stmt::Match(node) => {
            found.push(node.subject.as_ref());
            found.extend(node.cases.iter().filter_map(|case| case.guard.as_deref()));
        }
        _ => {}
    }
    found
}

/// Finds the targets of walrus assignments in an expression. A lambda has its own scope, so it is not entered.
#[derive(Default)]
struct WalrusFinder {
    names: Vec<String>,
}

impl Visitor for WalrusFinder {
    fn visit_expr(&mut self, node: Expr) {
        match node {
            Expr::NamedExpr(named) => {
                if let Expr::Name(name) = *named.target {
                    self.names.push(name.id.as_str().to_owned());
                }
                self.visit_expr(*named.value);
            }
            Expr::Lambda(_) => {}
            other => self.generic_visit_expr(other),
        }
    }
}

/// The names bound by `with ... as` targets.
fn with_targets(items: &[ast::WithItem], out: &mut Vec<String>) {
    for item in items {
        if let Some(target) = &item.optional_vars {
            target_names(target, out);
        }
    }
}

/// The names bound by `except ... as` clauses.
fn handler_names(handlers: &[ast::ExceptHandler], out: &mut Vec<String>) {
    for handler in handlers {
        let ast::ExceptHandler::ExceptHandler(handler) = handler;
        if let Some(name) = &handler.name {
            out.push(name.as_str().to_owned());
        }
    }
}

/// The names a `match` pattern captures.
fn pattern_names(pattern: &ast::Pattern, out: &mut Vec<String>) {
    match pattern {
        ast::Pattern::MatchAs(node) => {
            if let Some(inner) = &node.pattern {
                pattern_names(inner, out);
            }
            if let Some(name) = &node.name {
                out.push(name.as_str().to_owned());
            }
        }
        ast::Pattern::MatchStar(node) => {
            if let Some(name) = &node.name {
                out.push(name.as_str().to_owned());
            }
        }
        ast::Pattern::MatchMapping(node) => {
            for inner in &node.patterns {
                pattern_names(inner, out);
            }
            if let Some(rest) = &node.rest {
                out.push(rest.as_str().to_owned());
            }
        }
        ast::Pattern::MatchSequence(node) => {
            for inner in &node.patterns {
                pattern_names(inner, out);
            }
        }
        ast::Pattern::MatchClass(node) => {
            for inner in node.patterns.iter().chain(&node.kwd_patterns) {
                pattern_names(inner, out);
            }
        }
        ast::Pattern::MatchOr(node) => {
            for inner in &node.patterns {
                pattern_names(inner, out);
            }
        }
        ast::Pattern::MatchValue(_) | ast::Pattern::MatchSingleton(_) => {}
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
