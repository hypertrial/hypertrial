//! Parser limits: hostile input gives a file fault and never aborts the process. Each case here is large enough
//! that an unbounded recursive parse would overflow a default thread stack, so an abort fails the test binary.

mod common;

use common::snapshot_of;
use hypertrial_repository::{Python, SymbolIndex};

/// Builds the index of one module file and returns its faults' messages.
fn faults_of(text: &str) -> Vec<String> {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/hostile.py", text)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the snapshot indexes");
    index
        .faults()
        .iter()
        .map(|fault| fault.message.clone())
        .collect()
}

fn elif_chain(branches: usize) -> String {
    let mut text = String::from("def f(x):\n    if x == 0:\n        return 0\n");
    for index in 1..branches {
        text.push_str(&format!("    elif x == {index}:\n        return {index}\n"));
    }
    text
}

#[test]
fn a_hundred_thousand_deep_elif_chain_is_a_fault_not_an_abort() {
    let faults = faults_of(&elif_chain(100_000));
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("tokens"), "{faults:?}");
}

#[test]
fn a_deep_elif_chain_within_the_token_limit_is_cut_off_by_the_walker() {
    // About 50,000 tokens: under the token limit, so the parser runs, and the walker stops at its nesting limit.
    let faults = faults_of(&elif_chain(5_000));
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("nest deeper"), "{faults:?}");
}

#[test]
fn a_moderate_elif_chain_is_read_in_full() {
    let faults = faults_of(&elif_chain(300));
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn a_hundred_thousand_nested_parentheses_are_a_fault_not_an_abort() {
    let text = format!("x = {}1{}\n", "(".repeat(100_000), ")".repeat(100_000));
    let faults = faults_of(&text);
    assert_eq!(faults.len(), 1, "{faults:?}");
}

#[test]
fn parentheses_within_the_bracket_limit_are_read() {
    let text = format!("x = {}1{}\n", "(".repeat(150), ")".repeat(150));
    let faults = faults_of(&text);
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn a_thousand_nested_defs_are_a_fault_not_an_abort() {
    let mut text = String::new();
    for level in 0..1_000 {
        text.push_str(&format!("{}def f{level}():\n", "    ".repeat(level)));
    }
    text.push_str(&format!("{}pass\n", "    ".repeat(1_000)));
    let faults = faults_of(&text);
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("indentation"), "{faults:?}");
}

#[test]
fn sixty_nested_defs_are_read() {
    let mut text = String::new();
    for level in 0..60 {
        text.push_str(&format!("{}def f{level}():\n", "    ".repeat(level)));
    }
    text.push_str(&format!("{}pass\n", "    ".repeat(60)));
    let faults = faults_of(&text);
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn a_long_operator_chain_within_the_token_limit_is_read() {
    let text = format!("x = 1{}\n", " + 1".repeat(40_000));
    let faults = faults_of(&text);
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn a_long_attribute_chain_within_the_token_limit_is_read() {
    let text = format!("x = a{}\n", ".b".repeat(40_000));
    let faults = faults_of(&text);
    assert!(faults.is_empty(), "{faults:?}");
}
