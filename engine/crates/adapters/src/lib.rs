//! The trace adapter of the v2 engine. It runs one structured trace check as three container runs (the body, the failing
//! control and the witness), reads what the reviewed, pinned harness reported, and maps the three runs to one
//! [`hypertrial_contracts::CheckResult`] and the log that backs it. No model-written code runs here: a trace is data,
//! and the harness that interprets it is code this crate embeds and pins by digest.
//!
//! The crate never runs a target itself. It hands the runner a [`RunRequest`](hypertrial_runner::RunRequest) and reads
//! the result. See the crate's `README.md` for the trace semantics, the report, the forgery defence and the threat model.

#![warn(missing_docs)]

pub mod checker;
mod error;
pub mod existing_tests;
pub mod go_execution;
pub mod go_trace;
mod harness;
pub mod lean;
mod report;
mod run;
pub mod spec_trial;
mod stub;
mod trace_file;
mod tree;

pub use error::{AdapterError, Role};
pub use harness::{Harness, PYTHON_SHA256, PYTHON_SOURCE, PythonHarness};
pub use report::{ISOLATION, REPORT_KIND, REPORT_VERSION, RunVerdict};
pub use run::{
    BODY_BEFORE_SUBJECT, CONTROL_OUTSIDE_SUBJECTS, CheckRun, LOG_FORMAT, Purpose, RunInputs,
    run_check, run_check_stubbed,
};
pub use stub::{STUB_LOG_FORMAT, Stub, StubInputs, StubKind, StubRun, StubVerdict};
pub use trace_file::{TRACE_FORMAT, encode as encode_trace, is_package_name};
pub use tree::snapshot_digest;
