//! Python 3.14 `except A, B:` without parentheses (PEP 758). The index reads such a file as CPython does: the definitions
//! after the clause keep the lines and signatures they have in the same file written with parentheses, a change inside
//! such a file is a change of the right symbol, and a clause CPython refuses is still a fault.

mod common;

use common::{line_of, snapshot_of, write};
use hypertrial_contracts::{RelPath, Symbol};
use hypertrial_repository::{
    ChangeSource, Python, Snapshot, SymbolChangeKind, SymbolIndex, SymbolKind, apply_change,
    code_changed_outside_definitions,
};
use std::fs;
use tempfile::TempDir;

const PATH: &str = "src/demo/clauses.py";

/// The rest of the file, after the clause: a function and a class with a method.
const AFTER: &str =
    "\n\ndef after():\n    return 1\n\n\nclass Later:\n    def method(self):\n        return 2\n";

/// A file with `clause` on line 3, followed by [`AFTER`].
fn file(clause: &str) -> String {
    format!("try:\n    pass\n{clause}\n    pass\n{AFTER}")
}

/// The index of a one-file snapshot holding `text` at [`PATH`]. The `TempDir` keeps the snapshot alive.
fn index_of(text: &str) -> (TempDir, SymbolIndex) {
    let (dir, snapshot) = snapshot_of(&[(PATH, text)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    (dir, index)
}

/// A definition's symbol, kind, lines (start and end) and token signature.
type Shape = (String, SymbolKind, (u32, u32), Option<String>);

/// Each definition's shape, in the index's order.
fn shape(index: &SymbolIndex) -> Vec<Shape> {
    index
        .definitions()
        .map(|definition| {
            (
                definition.symbol.to_string(),
                definition.kind,
                (definition.lines.start(), definition.lines.end()),
                index.signature(definition).map(str::to_owned),
            )
        })
        .collect()
}

fn has_definition(index: &SymbolIndex, name: &str) -> bool {
    index
        .definitions()
        .any(|definition| definition.symbol.to_string() == name)
}

#[test]
fn definitions_after_a_bare_clause_match_the_parenthesised_file() {
    let bare = file("except ValueError, KeyError:");
    let parenthesised = file("except (ValueError, KeyError):");
    let (_bare_dir, bare_index) = index_of(&bare);
    let (_parens_dir, parens_index) = index_of(&parenthesised);
    assert!(bare_index.faults().is_empty(), "{:?}", bare_index.faults());
    assert_eq!(shape(&bare_index), shape(&parens_index));
    let after = line_of(&bare, "def after");
    let after_definition = bare_index
        .definitions()
        .find(|definition| definition.symbol.to_string() == "demo.clauses.after")
        .expect("after is defined");
    assert_eq!(after_definition.lines.start(), after);
    assert_eq!(after_definition.lines.end(), after + 1);
}

#[test]
fn a_clause_inside_a_definition_has_the_signature_of_the_parenthesised_one() {
    let body = "def guarded():\n    try:\n        pass\n    except ValueError, KeyError:\n        pass\n    return 1\n";
    let bare = body.to_owned();
    let parenthesised = body.replace(
        "except ValueError, KeyError:",
        "except (ValueError, KeyError):",
    );
    let (_bare_dir, bare_index) = index_of(&bare);
    let (_parens_dir, parens_index) = index_of(&parenthesised);
    assert!(bare_index.faults().is_empty(), "{:?}", bare_index.faults());
    assert_eq!(shape(&bare_index), shape(&parens_index));
}

#[test]
fn a_bom_crlf_and_non_ascii_clause_keep_the_later_lines() {
    let text = "\u{feff}# caf\u{e9}\r\ntry:\r\n    pass\r\nexcept \u{c4}, B:\r\n    pass\r\n\r\n\r\ndef after():\r\n    return 1\r\n";
    let parenthesised = text.replace("except \u{c4}, B:", "except (\u{c4}, B):");
    let (_dir, index) = index_of(text);
    let (_parens_dir, parens_index) = index_of(&parenthesised);
    assert!(index.faults().is_empty(), "{:?}", index.faults());
    assert_eq!(shape(&index), shape(&parens_index));
    let after = index
        .definitions()
        .find(|definition| definition.symbol.to_string() == "demo.clauses.after")
        .expect("after is defined");
    assert_eq!(after.lines.start(), 8, "the def is on line 8");
}

#[test]
fn a_change_inside_a_bare_clause_file_is_a_change_of_its_symbol() {
    let base_text = file("except ValueError, KeyError:");
    let changed_text = base_text.replace("return 1", "return 3");
    let (dir, base) = snapshot_of(&[(PATH, &base_text)]);
    let source = dir.path().join("changed-src");
    fs::create_dir(&source).expect("changed dir");
    write(&source, PATH, &changed_text);
    let out = dir.path().join("changed-out");
    let change = apply_change(&base, ChangeSource::Directory(&source), &out, &[&Python])
        .expect("the change applies");
    assert!(change.base_faults.is_empty() && change.changed_faults.is_empty());
    assert_eq!(change.symbols.len(), 1, "{:?}", change.symbols);
    let symbol = &change.symbols[0];
    assert_eq!(
        symbol.symbol,
        Symbol::new("demo.clauses.after").expect("a symbol")
    );
    assert_eq!(symbol.kind, SymbolChangeKind::BodyChanged);
    assert_eq!(symbol.path, RelPath::new(PATH).expect("a path"));
}

#[test]
fn a_change_to_the_clause_is_outside_every_definition() {
    let base_text = file("except ValueError, KeyError:");
    let changed_text = file("except ValueError, OSError:");
    let (dir, base) = snapshot_of(&[(PATH, &base_text)]);
    let source = dir.path().join("changed-src");
    fs::create_dir(&source).expect("changed dir");
    write(&source, PATH, &changed_text);
    let out = dir.path().join("changed-out");
    let change = apply_change(&base, ChangeSource::Directory(&source), &out, &[&Python])
        .expect("the change applies");
    let outside: Snapshot = change.changed;
    let found = code_changed_outside_definitions(&base, &outside, &[&Python])
        .expect("the outside code compares");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, RelPath::new(PATH).expect("a path"));
    assert_eq!(found[0].class, None);
}

#[test]
fn clauses_python_accepts_parse_with_no_fault() {
    let clauses = [
        "except A, B:",
        "except* A, B:",
        "except A, B, C:",
        "except A,:",
        "except A, B,:",
        "except A, B :",
        "except A, \\\n    B:",
        "except A, B:  # a comment",
        "except (A), B:",
        "except f(a, b), C:",
        "except d[a, b], C:",
        "except A, {1: 2}:",
        "except lambda: x, B:",
        "except A, lambda: x:",
        "except lambda x, y: x, B:",
        "except A, B if C else D:",
    ];
    for clause in clauses {
        let (_dir, index) = index_of(&file(clause));
        assert!(
            index.faults().is_empty(),
            "{clause:?}: {:?}",
            index.faults()
        );
        assert!(has_definition(&index, "demo.clauses.after"), "{clause:?}");
        assert!(
            has_definition(&index, "demo.clauses.Later.method"),
            "{clause:?}"
        );
    }
}

#[test]
fn clauses_python_refuses_stay_faults_on_the_clause_line() {
    let clauses = [
        "except A, B as e:",
        "except* A, B as e:",
        "except A, *B:",
        "except A, x:=1:",
        "except A, B;:",
        "except , B:",
        "except A B:",
        "except A, B",
    ];
    for clause in clauses {
        let (_dir, index) = index_of(&file(clause));
        let faults = index.faults();
        assert_eq!(faults.len(), 1, "{clause:?}: {faults:?}");
        assert_eq!(faults[0].path.as_str(), PATH, "{clause:?}");
        assert!(
            faults[0].line.is_some(),
            "{clause:?} names a line: {faults:?}"
        );
        assert!(
            index
                .faulted_paths()
                .contains(&RelPath::new(PATH).expect("a path"))
        );
    }
}

#[test]
fn names_strings_and_comments_that_look_like_a_clause_are_read_as_before() {
    let text = "exception, except_ = 1, 2\n\
                x.except_, y = 1, 2\n\
                match, case, type = 1, 2, 3\n\
                s = \"except A, B:\"\n\
                # except A, B:\n\
                def f():\n    return 1\n";
    let (_dir, index) = index_of(text);
    assert!(index.faults().is_empty(), "{:?}", index.faults());
    assert!(has_definition(&index, "demo.clauses.f"));
}
