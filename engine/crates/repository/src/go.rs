//! Conservative Go indexing for linux/arm64 and cgo disabled. Target code is never run.
//! Package symbols start with `go` followed by snapshot-relative directory components.

use crate::language::{
    Binding, BindingRole, Definition, FileFault, Language, Scan, SymbolKind, Token,
};
use hypertrial_contracts::{LineRange, RelPath, Symbol};
use std::collections::BTreeSet;
use tree_sitter::{Node, ParseOptions, Parser, Tree};

const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_PROGRESS_CALLBACKS: usize = 100_000;
const MAX_SIGNATURE_WORK: usize = 100_000;

/// Go package scanner for the fixed linux/arm64, cgo-disabled configuration.
#[derive(Debug, Clone, Copy, Default)]
pub struct Go;

impl Language for Go {
    fn name(&self) -> &'static str {
        "go"
    }

    fn recognizes(&self, path: &RelPath) -> bool {
        let path = path.as_str();
        let Some(file) = path.rsplit('/').next() else {
            return false;
        };
        if !file.ends_with(".go") || file.ends_with("_test.go") || file.starts_with(['.', '_']) {
            return false;
        }
        if path
            .split('/')
            .any(|p| p == "vendor" || p == "testdata" || p.starts_with(['.', '_']))
        {
            return false;
        }
        matches_pinned_suffix(file)
    }

    fn scan(&self, path: &RelPath, text: &str) -> Scan {
        let Some(scope) = scope(path) else {
            return failed(
                path,
                None,
                "package directory cannot be represented as a symbol",
            );
        };
        let Some(tree) = parse(text) else {
            return failed(
                path,
                Some(scope),
                "Go parser refused the source or exceeded its limit",
            );
        };
        let root = tree.root_node();
        if root.has_error() {
            return failed(path, Some(scope), "Go syntax is incomplete or invalid");
        }
        if package_name(root, text).is_none() {
            return failed(
                path,
                Some(scope),
                "Go package or top-level declarations are invalid",
            );
        }
        if text.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("//go:build") || line.starts_with("// +build")
        }) {
            return failed(
                path,
                Some(scope),
                "Go build expressions are not yet evaluated",
            );
        }
        let mut scan = Scan {
            module: Some(scope.clone()),
            definitions: Vec::new(),
            bindings: Vec::new(),
            faults: Vec::new(),
            star_import_lines: Vec::new(),
        };
        let mut cursor = root.walk();
        for node in root.named_children(&mut cursor) {
            match node.kind() {
                "function_declaration" => {
                    record_function(&mut scan, path, &scope, node, text, false)
                }
                "method_declaration" => record_function(&mut scan, path, &scope, node, text, true),
                "type_declaration" => {
                    record_declarations(&mut scan, path, &scope, node, text, true)
                }
                "var_declaration" | "const_declaration" => {
                    record_declarations(&mut scan, path, &scope, node, text, false)
                }
                "import_declaration" if has_cgo(node, text) => {
                    scan.faults.push(fault(path, "cgo imports are unsupported"))
                }
                _ => {}
            }
        }
        // The index visits the lines within each definition, not the entire file for every
        // definition. Bound both those visits and the number of distinct declaration lines
        // multiplied by the number of definitions. The latter preserves a conservative
        // bound for files with many separate declarations.
        let starts: BTreeSet<_> = scan.definitions.iter().map(|d| d.lines.start()).collect();
        let span_work = scan.definitions.iter().fold(0usize, |work, definition| {
            let span = definition.lines.end() - definition.lines.start() + 1;
            work.saturating_add(usize::try_from(span).unwrap_or(usize::MAX))
        });
        let declaration_work = scan.definitions.len().saturating_mul(starts.len());
        if span_work > MAX_SIGNATURE_WORK || declaration_work > MAX_SIGNATURE_WORK {
            scan.faults
                .push(fault(path, "Go signature work exceeds its limit"));
        }
        scan
    }

    fn significant_tokens(&self, text: &str) -> Vec<Token> {
        // Go inserts semicolons at line endings. Keep lines including comments and layout so a semantic change
        // cannot disappear. This can report extra changes when only comments or layout change.
        text.split_inclusive('\n')
            .enumerate()
            .map(|(line, content)| Token {
                line: u32::try_from(line + 1).unwrap_or(u32::MAX),
                depth: 0,
                text: content.to_owned(),
            })
            .collect()
    }

    fn atomic_scope(&self, path: &RelPath) -> Option<Symbol> {
        scope(path)
    }

    fn package_identity(&self, text: &str) -> Option<String> {
        let tree = parse(text)?;
        package_name(tree.root_node(), text).map(str::to_owned)
    }
}

fn package_name<'a>(root: Node<'_>, text: &'a str) -> Option<&'a str> {
    if root.has_error() {
        return None;
    }
    let mut package = None;
    let mut declarations = false;
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        match node.kind() {
            "comment" => {}
            "package_clause" if package.is_none() && !declarations => {
                let mut inner = node.walk();
                let name = node
                    .named_children(&mut inner)
                    .find(|n| n.kind() == "package_identifier")?
                    .utf8_text(text.as_bytes())
                    .ok()?;
                if name.is_empty() || name == "_" {
                    return None;
                }
                package = Some(name);
            }
            "import_declaration" if package.is_some() && !declarations => {}
            "function_declaration"
            | "method_declaration"
            | "type_declaration"
            | "var_declaration"
            | "const_declaration"
                if package.is_some() =>
            {
                declarations = true;
            }
            _ => return None,
        }
    }
    package
}

fn parse(text: &str) -> Option<Tree> {
    if text.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_go::LANGUAGE.into()).ok()?;
    let bytes = text.as_bytes();
    let mut count = 0usize;
    let mut stop = |_state: &tree_sitter::ParseState| {
        count += 1;
        count > MAX_PROGRESS_CALLBACKS
    };
    let mut input = |offset: usize, _| &bytes[offset.min(bytes.len())..];
    parser.parse_with_options(
        &mut input,
        None,
        Some(ParseOptions::new().progress_callback(&mut stop)),
    )
}

fn scope(path: &RelPath) -> Option<Symbol> {
    let parent = path
        .as_str()
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent);
    if parent.split('/').any(|part| part.contains('.')) {
        return None;
    }
    let name = if parent.is_empty() {
        "go".to_owned()
    } else {
        format!("go.{}", parent.replace('/', "."))
    };
    Symbol::new(&name).ok()
}

fn matches_pinned_suffix(file: &str) -> bool {
    const OS: &[&str] = &[
        "aix",
        "android",
        "darwin",
        "dragonfly",
        "freebsd",
        "illumos",
        "ios",
        "js",
        "linux",
        "netbsd",
        "openbsd",
        "plan9",
        "solaris",
        "wasip1",
        "windows",
        "zos",
    ];
    const ARCH: &[&str] = &[
        "386",
        "amd64",
        "amd64p32",
        "arm",
        "arm64",
        "loong64",
        "mips",
        "mips64",
        "mips64le",
        "mipsle",
        "mips64p32",
        "mips64p32le",
        "ppc",
        "ppc64",
        "ppc64le",
        "riscv",
        "riscv64",
        "s390",
        "s390x",
        "sparc",
        "sparc64",
        "wasm",
    ];
    let stem = file.split('.').next().unwrap_or(file);
    let Some((_, suffix)) = stem.split_once('_') else {
        return true;
    };
    let mut parts: Vec<_> = suffix.split('_').collect();
    if parts.last() == Some(&"test") {
        parts.pop();
    }
    let Some(last) = parts.last().copied() else {
        return true;
    };
    if OS.contains(&last) {
        return last == "linux";
    }
    if ARCH.contains(&last) {
        if last != "arm64" {
            return false;
        }
        if parts.len() > 1 && OS.contains(&parts[parts.len() - 2]) {
            return parts[parts.len() - 2] == "linux";
        }
    }
    true
}

fn failed(path: &RelPath, module: Option<Symbol>, message: &str) -> Scan {
    Scan {
        module,
        definitions: Vec::new(),
        bindings: Vec::new(),
        faults: vec![fault(path, message)],
        star_import_lines: Vec::new(),
    }
}

fn fault(path: &RelPath, message: &str) -> FileFault {
    FileFault {
        path: path.clone(),
        line: None,
        message: message.to_owned(),
    }
}

fn name_of<'a>(node: Node<'_>, text: &'a str, field: &str) -> Option<&'a str> {
    node.child_by_field_name(field)?
        .utf8_text(text.as_bytes())
        .ok()
}

fn record_function(
    scan: &mut Scan,
    path: &RelPath,
    scope: &Symbol,
    node: Node<'_>,
    text: &str,
    method: bool,
) {
    let Some(name) = name_of(node, text, "name") else {
        scan.faults.push(fault(path, "function name missing"));
        return;
    };
    if node.child_by_field_name("body").is_none() {
        scan.faults.push(fault(path, "Go declaration has no body"));
        return;
    }
    let qualified = if method {
        let Some(receiver) = receiver_type(node, text) else {
            scan.faults
                .push(fault(path, "unsupported Go method receiver"));
            return;
        };
        format!("{scope}.{receiver}.{name}")
    } else {
        format!("{scope}.{name}")
    };
    let kind = if method {
        SymbolKind::Method
    } else {
        SymbolKind::Function
    };
    record(
        scan,
        path,
        node,
        &qualified,
        kind,
        !method && name == "init",
    );
}

fn receiver_type<'a>(node: Node<'_>, text: &'a str) -> Option<&'a str> {
    let receiver = node.child_by_field_name("receiver")?;
    let mut cursor = receiver.walk();
    let param = receiver
        .named_children(&mut cursor)
        .find(|n| n.kind() == "parameter_declaration")?;
    let mut ty = param.child_by_field_name("type")?;
    if ty.kind() == "pointer_type" {
        ty = ty.named_child(0)?;
    }
    if ty.kind() == "generic_type" {
        ty = ty.child_by_field_name("type")?;
    }
    (ty.kind() == "type_identifier")
        .then(|| ty.utf8_text(text.as_bytes()).ok())
        .flatten()
}

fn record_declarations(
    scan: &mut Scan,
    path: &RelPath,
    scope: &Symbol,
    node: Node<'_>,
    text: &str,
    is_type: bool,
) {
    let mut cursor = node.walk();
    let mut pending: Vec<_> = node.named_children(&mut cursor).collect();
    while let Some(declaration) = pending.pop() {
        if matches!(
            declaration.kind(),
            "type_spec_list" | "var_spec_list" | "const_spec_list"
        ) {
            let mut cursor = declaration.walk();
            pending.extend(declaration.named_children(&mut cursor));
        } else if is_type && declaration.kind() == "type_spec" {
            if let Some(name) = name_of(declaration, text, "name") {
                record(
                    scan,
                    path,
                    declaration,
                    &format!("{scope}.{name}"),
                    SymbolKind::GoType,
                    false,
                );
            } else {
                scan.faults.push(fault(path, "Go type name missing"));
            }
        } else if matches!(declaration.kind(), "type_alias" | "var_spec" | "const_spec") {
            let mut inner = declaration.walk();
            for identifier in declaration.children_by_field_name("name", &mut inner) {
                if let Ok(name) = identifier.utf8_text(text.as_bytes()) {
                    bind_assignment(
                        scan,
                        path,
                        identifier.start_position().row,
                        &format!("{scope}.{name}"),
                    );
                }
            }
        }
    }
}

fn record(
    scan: &mut Scan,
    path: &RelPath,
    node: Node<'_>,
    name: &str,
    kind: SymbolKind,
    conditional: bool,
) {
    let Ok(symbol) = Symbol::new(name) else {
        scan.faults.push(fault(
            path,
            "Go identifier cannot be represented as a symbol",
        ));
        return;
    };
    let start = u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX);
    let end = u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX);
    let Ok(lines) = LineRange::new(start, end.max(start)) else {
        scan.faults
            .push(fault(path, "Go definition has invalid lines"));
        return;
    };
    scan.bindings.push(Binding {
        symbol: symbol.clone(),
        role: BindingRole::Definition,
        path: path.clone(),
        line: start,
        conditional,
    });
    scan.definitions.push(Definition {
        symbol,
        kind,
        asynchronous: false,
        property: false,
        cached_property: false,
        bases: Vec::new(),
        instance_attributes: Vec::new(),
        unknown_decorator: false,
        dynamic_attributes: false,
        path: path.clone(),
        lines,
    });
}

fn bind_assignment(scan: &mut Scan, path: &RelPath, row: usize, name: &str) {
    let Ok(symbol) = Symbol::new(name) else {
        scan.faults
            .push(fault(path, "Go binding cannot be represented as a symbol"));
        return;
    };
    scan.bindings.push(Binding {
        symbol,
        role: BindingRole::Assignment,
        path: path.clone(),
        line: u32::try_from(row + 1).unwrap_or(u32::MAX),
        conditional: false,
    });
}

fn has_cgo(node: Node<'_>, text: &str) -> bool {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "import_spec"
            && current
                .child_by_field_name("path")
                .and_then(|p| p.utf8_text(text.as_bytes()).ok())
                .is_some_and(|p| p == "\"C\"" || p == "`C`")
        {
            return true;
        }
        let mut cursor = current.walk();
        stack.extend(current.named_children(&mut cursor));
    }
    false
}
