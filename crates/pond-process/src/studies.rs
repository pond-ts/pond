//! The study catalog as ops: the port of `@pond-ts/financial/process`.
//!
//! Every study in pond-rs's catalog (`pond_rs::financial::catalog`) becomes
//! an op with the same params, input roles, outputs and units as the
//! TypeScript bridge gives it, so a plan naming `sma` or `bollinger` gets
//! the same id, the same `describe()` entry and the same numbers in either
//! language. The rules are the bridge's own:
//!
//! - column inputs become input roles, in the catalog's order;
//! - a param with no default takes its catalog `example` as the default;
//! - an `optional` param is left out, with any param that `requires` it;
//! - output columns are named by the spec id;
//! - on a multi-output study a bare suffix becomes `"value"`;
//! - the studies the bridge cannot express are left out
//!   ([`UNBRIDGED_STUDIES`]), and so are the session studies, which need a
//!   calendar this port does not take yet.

use pond_rs::Column;
use pond_rs::financial::catalog::{
    ParamKind, STUDIES, StudyAnchor, StudyDescriptor, StudyNaming, StudyOutput,
};
use serde_json::{Map, json};

use crate::context::{OpContext, RunFn};
use crate::error::ProcessError;
use crate::registry::{Def, ParamDef};

/// Studies the bridge cannot express, and why: the same list, word for
/// word, as `UNBRIDGED_STUDIES` in `@pond-ts/financial/process`.
pub const UNBRIDGED_STUDIES: &[(&str, &str)] = &[
    (
        "anchoredVwap",
        "its anchor is an instant, and a process param can only be a number, a fixed choice or a flag",
    ),
    (
        "swingIndex",
        "its `limit` is the instrument's limit move, which has no honest default and process cannot require",
    ),
    (
        "accumulativeSwingIndex",
        "its `limit` is the instrument's limit move, which has no honest default and process cannot require",
    ),
    (
        "tradeVolumeIndex",
        "its `minTick` is the instrument's tick size, which has no honest default and process cannot require",
    ),
];

fn unbridged(name: &str) -> Option<&'static str> {
    UNBRIDGED_STUDIES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, why)| *why)
}

fn outlet_id(d: &StudyDescriptor, o: &StudyOutput) -> &'static str {
    if d.outputs.len() > 1 && o.id.is_empty() {
        "value"
    } else {
        o.id
    }
}

fn to_param(kind: &ParamKind) -> ParamDef {
    match *kind {
        ParamKind::Number {
            integer,
            default,
            example,
            min,
            max,
            suggest,
        } => {
            let d = default
                .or(example)
                .expect("a catalog number param has a default or an example");
            let mut p = if integer {
                ParamDef::int(d)
            } else {
                ParamDef::num(d)
            };
            if let Some(v) = min {
                p = p.min(v);
            }
            if let Some(v) = max {
                p = p.max(v);
            }
            if let Some((lo, hi)) = suggest {
                p = p.suggest(lo, hi);
            }
            p
        }
        ParamKind::Enum {
            of,
            default,
            example,
        } => {
            let d = default
                .or(example)
                .expect("a catalog menu param has a default or an example");
            ParamDef::choice(d, of)
        }
    }
}

/// The params the bridge keeps, in the catalog's order.
fn kept_params(d: &StudyDescriptor) -> Vec<(&'static str, ParamDef)> {
    let dropped: Vec<&str> = d
        .params
        .iter()
        .filter(|p| p.optional)
        .map(|p| p.name)
        .collect();
    d.params
        .iter()
        .filter(|p| !dropped.contains(&p.name))
        .filter(|p| p.requires.is_none_or(|r| !dropped.contains(&r)))
        .map(|p| (p.name, to_param(&p.kind)))
        .collect()
}

fn thrown(e: pond_rs::PondError) -> ProcessError {
    ProcessError::thrown(e.to_string())
}

/// The code that runs one study, on its own, for a host that declares the
/// op itself: its own output names and units, its own input role names, or
/// a default for a param the bridge refuses to invent (`swingIndex`'s
/// `limit`). [`study_op`] is this code under the catalog's declaration.
///
/// `roles` are the input role names the host declared, in the catalog's
/// input order; empty means the catalog's own. A name the op does not
/// declare is an error when the op runs. The study is given every
/// catalog param the op's params carry, by the catalog's key, and its
/// outputs come back in the catalog's order, so declare them in that order.
/// Fails for a session study, which needs a calendar this port does not
/// take yet, and for a `roles` list of the wrong length.
pub fn study_run(d: &'static StudyDescriptor, roles: &[&str]) -> Result<RunFn, ProcessError> {
    if d.anchor == Some(StudyAnchor::Session) {
        return Err(ProcessError::thrown(format!(
            "{} needs sessions, which the Rust bridge does not take yet",
            d.name
        )));
    }
    let roles: Vec<String> = if roles.is_empty() {
        d.inputs.iter().map(|i| i.role.to_string()).collect()
    } else if roles.len() == d.inputs.len() {
        roles.iter().map(|r| r.to_string()).collect()
    } else {
        return Err(ProcessError::thrown(format!(
            "{} reads {} input(s) ({}), but {} role name(s) were given",
            d.name,
            d.inputs.len(),
            d.inputs
                .iter()
                .map(|i| i.role)
                .collect::<Vec<_>>()
                .join(", "),
            roles.len()
        )));
    };
    Ok(std::sync::Arc::new(move |ctx| run_study(d, &roles, ctx)))
}

/// Runs one study on the op's inputs. The inputs become a series whose
/// columns are named by the catalog's roles, so the study is told
/// `"high": "high"` whatever the host called them.
fn run_study(
    d: &'static StudyDescriptor,
    roles: &[String],
    ctx: &OpContext,
) -> Result<Vec<Vec<f64>>, ProcessError> {
    // The bound series' key is shared, not copied: only the inputs are.
    let mut series = ctx.series.select(&[]).map_err(thrown)?;
    for (i, role) in d.inputs.iter().zip(roles) {
        // Checked here rather than through `ctx.input`, which panics: the
        // names came from the host, so a mismatch is an error to report.
        let at = ctx.roles.iter().position(|r| r == role).ok_or_else(|| {
            ProcessError::thrown(format!(
                "{}: the op has no input role '{role}' — the roles given to study_run must be the op's own",
                d.name
            ))
        })?;
        series = series
            .with_column(Column::optional_raw(i.role, ctx.inputs[at].to_vec()))
            .map_err(thrown)?;
    }
    let mut options = Map::new();
    for p in d.params {
        if let Some(v) = ctx.params.get(p.name) {
            options.insert(p.name.into(), v.clone());
        }
    }
    for i in d.inputs {
        options.insert(i.role.into(), json!(i.role));
    }
    let names: Vec<String> = match d.naming {
        StudyNaming::Output(_) => {
            options.insert("output".into(), json!(ctx.id));
            vec![ctx.id.to_string()]
        }
        StudyNaming::Prefix(_) => {
            options.insert("prefix".into(), json!(ctx.id));
            d.outputs
                .iter()
                .map(|o| format!("{}{}", ctx.id, o.id))
                .collect()
        }
    };
    let out = d
        .run(&series, &options)
        .map_err(|e| ProcessError::thrown(e.to_string()))?;
    names
        .iter()
        .map(|name| {
            let col = out
                .column(name)
                .map_err(|e| ProcessError::thrown(e.to_string()))?;
            let numbers = col
                .numbers()
                .map_err(|e| ProcessError::thrown(e.to_string()))?;
            Ok(numbers.values().to_vec())
        })
        .collect()
}

/// One study as an op. Fails for an unbridged study or a session study.
pub fn study_op(d: &'static StudyDescriptor) -> Result<Def, ProcessError> {
    if let Some(why) = unbridged(d.name) {
        return Err(ProcessError::thrown(format!("{}: {why}", d.name)));
    }
    if d.anchor == Some(StudyAnchor::Session) {
        return Err(ProcessError::thrown(format!(
            "{} needs sessions, which the Rust bridge does not take yet",
            d.name
        )));
    }
    let params = kept_params(d);
    let run = study_run(d, &[])?;
    let mut def = Def::op(d.name, d.family.as_str(), d.summary);
    for (key, p) in params {
        def = def.param(key, p);
    }
    for i in d.inputs {
        def = def.input(i.role);
    }
    for o in d.outputs {
        def = def.output(outlet_id(d, o), o.unit.as_str());
    }
    Ok(def.run(move |ctx| run(ctx)))
}

/// Every bridgeable study as an op, in catalog order: the same list
/// `studyOps()` gives in TypeScript when no sessions are passed.
pub fn study_ops() -> Vec<Def> {
    STUDIES
        .iter()
        .filter(|d| unbridged(d.name).is_none() && d.anchor != Some(StudyAnchor::Session))
        .map(|d| study_op(d).expect("filtered to bridgeable studies"))
        .collect()
}
