//! Checks the Rust study bridge ([`study_ops`]) against what
//! `@pond-ts/financial/process` wrote into
//! `packages/financial/test/fixtures/process-parity.json` (regenerate it
//! with `node packages/financial/scripts/parity/generate.mjs`).
//!
//! The study maths itself is checked bit for bit elsewhere (pond-rs's own
//! study parity); this checks the bridge on top: each op's `describe()`
//! entry, its spec id, and a run of every study through a [`Host`].

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use pond_process::{
    Host, ProcessError, Registry, RunResult, UNBRIDGED_STUDIES, spec_id, study_ops,
};
use pond_rs::{JsonOptions, TimeSeries};
use serde_json::{Map, Value, json};

fn fixture() -> &'static Value {
    static FIXTURE: OnceLock<Value> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/financial/test/fixtures/process-parity.json"
        );
        let text = std::fs::read_to_string(path).expect("read process-parity.json");
        serde_json::from_str(&text).expect("parse process-parity.json")
    })
}

fn registry() -> Arc<Registry> {
    let mut registry = Registry::standard();
    for def in study_ops() {
        registry
            .define(def)
            .expect("a study op is a valid definition");
    }
    Arc::new(registry)
}

/// Every number as an `f64`, so `3` and `3.0` compare equal, and `-0` as
/// `0`, which is what `JSON.stringify` writes for it.
fn norm(v: &Value) -> Value {
    match v {
        Value::Number(n) => {
            let x = n.as_f64().unwrap();
            json!(if x == 0.0 { 0.0 } else { x })
        }
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), norm(v))).collect()),
        other => other.clone(),
    }
}

fn caught(e: &ProcessError) -> Value {
    json!({ "code": e.code(), "name": e.name(), "message": e.message })
}

/// The deterministic part of a response (`response` in `process.mjs`).
fn response(result: &RunResult) -> Value {
    let mut out = result.to_wire(None);
    for node in out["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().shift_remove("ms");
    }
    if let Some(columns) = &result.columns {
        let cells: Map<String, Value> = columns
            .iter()
            .map(|(name, col)| {
                let cells = col
                    .iter()
                    .map(|v| if v.is_finite() { json!(v) } else { Value::Null })
                    .collect();
                (name.clone(), Value::Array(cells))
            })
            .collect();
        out["columns"] = Value::Object(cells);
    }
    out
}

#[test]
fn unbridged_matches() {
    let want = fixture()["unbridged"].as_object().unwrap();
    assert_eq!(UNBRIDGED_STUDIES.len(), want.len());
    for (name, why) in UNBRIDGED_STUDIES {
        assert_eq!(want[*name].as_str(), Some(*why), "{name}");
    }
}

/// A `describe()` entry with the keys inside each param's own entry
/// sorted. Their order carries nothing and differs between TypeScript's
/// ops (each lists them as its author wrote them), while the order of the
/// params themselves is what a reader sees and must match.
fn sorted_param_keys(entry: &Value) -> Value {
    let mut out = entry.clone();
    if let Some(params) = out.get_mut("params").and_then(Value::as_object_mut) {
        for p in params.values_mut() {
            if let Value::Object(m) = p {
                m.sort_keys();
            }
        }
    }
    out
}

#[test]
fn describe_matches() {
    let want = fixture()["describe"].as_array().unwrap();
    let got = registry().describe();
    let names = |v: &[Value]| v.iter().map(|d| d["name"].clone()).collect::<Vec<_>>();
    assert_eq!(names(&got), names(want), "op names, in order");
    for (g, w) in got.iter().zip(want) {
        // As text, so the order of the params, and of every key outside a
        // param's own entry, counts too.
        assert_eq!(
            sorted_param_keys(&norm(g)).to_string(),
            sorted_param_keys(&norm(w)).to_string(),
            "describe of {}",
            w["name"]
        );
    }
}

#[test]
fn runs_match() {
    runs_match_on(1);
}

#[test]
fn runs_match_on_four_threads() {
    runs_match_on(4);
}

fn runs_match_on(threads: usize) {
    let registry = registry();
    let input = TimeSeries::from_json_value(&fixture()["input"], &JsonOptions::default())
        .expect("input series");
    let mut host = Host::new(registry.clone(), HashMap::new())
        .with_threads(threads)
        .with_parallel_min_rows(0);
    host.add("d", Arc::new(input));
    // Columns with no numbers in them, which compare nothing but shape.
    let mut empty = vec![];
    for case in fixture()["runs"].as_array().unwrap() {
        let spec = &case["spec"];
        let label = spec.to_string();
        let id = match spec_id(&registry, spec, true) {
            Ok(id) => json!({ "id": id }),
            Err(e) => json!({ "error": caught(&e) }),
        };
        match case.get("id") {
            Some(want) => assert_eq!(&id["id"], want, "id of {label}"),
            None => assert_eq!(id["error"], case["error"], "id error of {label}"),
        }
        let request = json!({
            "from": "d",
            "process": [spec],
            "select": [{ "on": spec }],
            "onError": "collect",
            "assemble": false,
        });
        let got = match host.run(&request) {
            Ok(r) => json!({ "result": response(&r) }),
            Err(e) => json!({ "error": caught(&e) }),
        };
        match case.get("result") {
            Some(want) => {
                assert_eq!(norm(&got["result"]), norm(want), "run of {label}");
                for (name, cells) in want["columns"].as_object().into_iter().flatten() {
                    if cells.as_array().unwrap().iter().all(Value::is_null) {
                        empty.push(name.clone());
                    }
                }
            }
            None => assert_eq!(got["error"], case["error"], "run error of {label}"),
        }
    }
    // Only zigZag's default run: the bars never swing 5%, and a 1% run
    // covers its numbers.
    let zz = "p1:zigZag(high+low;deviation=5)";
    assert_eq!(
        empty,
        [
            format!("{zz}Pivot"),
            format!("{zz}Direction"),
            format!("{zz}Line")
        ],
        "every other column has numbers to compare"
    );
}

fn input_series() -> Arc<TimeSeries> {
    Arc::new(
        TimeSeries::from_json_value(&fixture()["input"], &JsonOptions::default()).expect("input"),
    )
}

/// The columns a one-step request hands back, as cells.
fn columns_of(registry: Registry, spec: Value) -> Vec<Value> {
    let mut host = Host::new(Arc::new(registry), HashMap::new());
    host.add("bars", input_series());
    let result = host
        .run(&json!({
            "from": "bars",
            "process": [spec.clone()],
            "select": [{ "on": spec }],
            "assemble": false,
        }))
        .expect("run");
    result
        .columns
        .unwrap()
        .iter()
        .map(|(_, c)| {
            Value::Array(
                c.iter()
                    .map(|v| if v.is_finite() { json!(v) } else { Value::Null })
                    .collect(),
            )
        })
        .collect()
}

fn descriptor(name: &str) -> &'static pond_rs::financial::catalog::StudyDescriptor {
    pond_rs::financial::catalog::STUDIES
        .iter()
        .find(|d| d.name == name)
        .unwrap()
}

/// A host's own declaration (another name, role and output names) runs
/// the same study code and gives what the bridge gives.
#[test]
fn study_run_takes_the_hosts_own_names() {
    let d = descriptor("bollinger");
    let run = pond_process::study_run(d, &["input"]).unwrap();
    let mut def = pond_process::Def::op("bands", "own", "Bollinger, our way.")
        .param("period", pond_process::ParamDef::int(20.0).min(1.0))
        .param("stdDev", pond_process::ParamDef::num(2.0).min(0.0))
        .input("input");
    for o in d.outputs {
        def = def.output(if o.id.is_empty() { "Value" } else { o.id }, "inherit");
    }
    let mut own = Registry::new();
    own.define(def.run(move |ctx| run(ctx))).unwrap();
    let mut bridged = Registry::new();
    bridged.define(pond_process::study_op(d).unwrap()).unwrap();
    let got = columns_of(own, json!({ "op": "bands", "inputs": ["close"] }));
    let want = columns_of(bridged, json!({ "op": "bollinger", "inputs": ["close"] }));
    assert_eq!(got.len(), d.outputs.len());
    assert_eq!(got, want);
}

/// A study the bridge refuses runs once the host gives its setting a
/// default, and matches the study called directly.
#[test]
fn study_run_runs_a_study_the_bridge_refuses() {
    let d = descriptor("swingIndex");
    let limit = d
        .params
        .iter()
        .find(|p| p.name == "limit")
        .and_then(|p| match p.kind {
            pond_rs::financial::catalog::ParamKind::Number { example, .. } => example,
            _ => None,
        })
        .expect("an example limit");
    let run = pond_process::study_run(d, &[]).unwrap();
    let mut def = pond_process::Def::op("swingIndex", "own", "Swing index, our limit.")
        .param("limit", pond_process::ParamDef::num(limit).min(0.0));
    for i in d.inputs {
        def = def.input(i.role);
    }
    def = def.output("", "inherit");
    let mut own = Registry::new();
    own.define(def.run(move |ctx| run(ctx))).unwrap();
    let inputs: Vec<&str> = d.inputs.iter().map(|i| i.default.unwrap()).collect();
    let got = columns_of(own, json!({ "op": "swingIndex", "inputs": inputs }));

    let mut options = Map::new();
    options.insert("limit".into(), json!(limit));
    options.insert("output".into(), json!("si"));
    let direct = d.run(&input_series(), &options).unwrap();
    let want: Vec<Value> = direct
        .column("si")
        .unwrap()
        .numbers()
        .unwrap()
        .values()
        .iter()
        .map(|v| if v.is_finite() { json!(v) } else { Value::Null })
        .collect();
    assert_eq!(got, vec![Value::Array(want)]);
    assert!(got[0].as_array().unwrap().iter().any(|v| !v.is_null()));
}

#[test]
fn study_run_refuses_a_role_list_of_the_wrong_length() {
    let e = pond_process::study_run(descriptor("atr"), &["x"])
        .err()
        .unwrap();
    assert_eq!(
        e.message,
        "atr reads 3 input(s) (high, low, close), but 1 role name(s) were given"
    );
}

#[test]
fn study_run_refuses_a_session_study() {
    let e = pond_process::study_run(descriptor("pivotPoints"), &[])
        .err()
        .unwrap();
    assert_eq!(
        e.message,
        "pivotPoints needs sessions, which the Rust bridge does not take yet"
    );
}

/// A role name the op does not declare is an error from the run, not a
/// panic: the names came from the host.
#[test]
fn study_run_reports_a_role_the_op_does_not_declare() {
    let d = descriptor("sma");
    let run = pond_process::study_run(d, &["inptu"]).unwrap();
    let def = pond_process::Def::op("avg", "own", "A typo.")
        .param("period", pond_process::ParamDef::int(20.0).min(1.0))
        .input("input")
        .output("", "inherit");
    let mut own = Registry::new();
    own.define(def.run(move |ctx| run(ctx))).unwrap();
    let mut host = Host::new(Arc::new(own), HashMap::new());
    host.add("bars", input_series());
    let spec = json!({ "op": "avg", "inputs": ["close"] });
    let result = host.run(&json!({
        "from": "bars",
        "process": [spec.clone()],
        "select": [{ "on": spec }],
        "assemble": false,
    }));
    let text = format!("{result:?}");
    assert!(
        text.contains("sma: the op has no input role 'inptu'"),
        "{text}"
    );
}
