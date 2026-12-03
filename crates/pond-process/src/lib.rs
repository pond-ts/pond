//! Computations as data over pond-rs: a Rust port of `@pond-ts/process`.
//!
//! A plan is JSON naming ops from a registry. This crate checks it, names
//! every step with the same id `@pond-ts/process` gives it, and (as the
//! port grows) runs it and hands back facts. Every answer is checked
//! against a fixture the TypeScript package writes
//! (`packages/process/test/fixtures/parity.json`), so the two cannot drift
//! apart silently.
//!
//! The port is in progress ([PND-RUST-R5] in the pond plan). So far:
//! registries, param checks, spec ids, lineage text, the basic ops, the
//! standard and summary folds, the run engine (nested and slot requests,
//! every error policy), the long-lived [`Host`] with async sources, and the
//! finance studies ([`study_ops`]), and joins: several sources behind one
//! node, inner or as-of ([`BoundGraph::joined`], [`Host::add_joined`]).

pub mod basic_ops;
pub mod context;
pub mod error;
pub mod folds;
pub mod graph;
pub mod history;
pub mod host;
pub mod identity;
pub mod join;
pub(crate) mod js;
pub mod registry;
pub mod run;
pub mod slots;
pub mod source;
pub mod studies;
pub mod summary_folds;

pub use basic_ops::basic_ops;
pub use context::{FoldContext, FoldFn, OpContext, RunFn};
pub use error::{ErrorKind, ProcessError, Result};
pub use folds::standard_folds;
pub use graph::BoundGraph;
pub use history::{History, required_history};
pub use host::{
    DatasetInfo, Host, LoadFn, LoadFuture, LoadedSource, PARALLEL_MIN_ROWS, SourceRegistry,
};
pub use identity::{explain, spec_id};
pub use join::{JoinHow, JoinInfo, JoinPolicy, SOURCE_SEPARATOR, join_id};
pub use registry::{
    Def, InputDef, Label, LookbackFn, OutputDef, ParamDef, Params, Registry, Shape,
};
pub use run::{RunResult, run};
pub use slots::expand_slots;
pub use source::{SourceRef, source_id};
pub use studies::{UNBRIDGED_STUDIES, study_op, study_ops, study_run};
pub use summary_folds::summary_folds;
