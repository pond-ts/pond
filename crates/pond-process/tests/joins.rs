//! What a joined graph recomputes when one source changes. The parity
//! fixture checks answers and what a run reports as cached; it cannot see
//! whether an op actually ran, so these count.

use std::collections::HashMap;
use std::sync::Arc;

use pond_process::{Def, Host, JoinPolicy, Registry, run};
use pond_rs::{Column, TimeSeries};
use serde_json::{Value, json};

const DAY: i64 = 86_400_000;

fn series(name: &str, days: &[i64], base: f64) -> Arc<TimeSeries> {
    Arc::new(
        TimeSeries::new(
            name,
            days.iter().map(|d| d * DAY).collect(),
            vec![Column::optional(
                "close",
                days.iter().map(|d| base + *d as f64).collect::<Vec<f64>>(),
            )],
        )
        .unwrap(),
    )
}

/// A registry whose one op, `copy`, counts its runs per column it reads.
fn counting() -> (Arc<Registry>, Arc<std::sync::Mutex<HashMap<String, usize>>>) {
    let runs: Arc<std::sync::Mutex<HashMap<String, usize>>> = Arc::default();
    let seen = runs.clone();
    let mut registry = Registry::new();
    registry
        .define(
            Def::op("copy", "test", "Its input, counted.")
                .input("source")
                .output("", "inherit")
                .run(move |ctx| {
                    let input = ctx.input("source");
                    // The id names the column read: p1:copy(<column>;).
                    let id = ctx.id.to_string();
                    *seen.lock().unwrap().entry(id).or_default() += 1;
                    Ok(vec![input.to_vec()])
                }),
        )
        .unwrap();
    (Arc::new(registry), runs)
}

fn request(columns: &[&str]) -> Value {
    let process: Vec<Value> = columns
        .iter()
        .map(|c| json!({ "op": "copy", "inputs": [c] }))
        .collect();
    json!({ "process": process.clone(), "select": process.iter().map(|p| json!({ "on": p })).collect::<Vec<_>>(), "assemble": false })
}

fn count(runs: &std::sync::Mutex<HashMap<String, usize>>, column: &str) -> usize {
    runs.lock()
        .unwrap()
        .get(&format!("p1:copy({column};)"))
        .copied()
        .unwrap_or(0)
}

#[test]
fn a_new_series_in_one_leg_leaves_the_other_warm() {
    let (registry, runs) = counting();
    let mut host = Host::new(registry, HashMap::new());
    let price = series("price", &[0, 1, 2, 3, 4], 100.0);
    let spy = series("SPY", &[1, 3, 4], 400.0);
    let policy = JoinPolicy::asof("price").keep_names("price");
    host.add_joined(
        "j",
        vec![("price".into(), price.clone()), ("SPY".into(), spy)],
        policy.clone(),
    )
    .unwrap();
    let req = request(&["close", "SPY:close"]);
    let mut req = req;
    req["from"] = json!("j");
    host.run(&req).unwrap();
    assert_eq!((count(&runs, "close"), count(&runs, "SPY:close")), (1, 1));

    // New values in SPY, and a day filled: as-of keys are price's, so
    // they do not move.
    let spy2 = series("SPY", &[1, 2, 3, 4], 500.0);
    host.add_joined(
        "j",
        vec![
            ("price".into(), price.clone()),
            ("SPY".into(), spy2.clone()),
        ],
        policy.clone(),
    )
    .unwrap();
    let result = host.run(&req).unwrap();
    assert_eq!((count(&runs, "close"), count(&runs, "SPY:close")), (1, 2));
    // TypeScript reports both as not cached: the run pulled them after new
    // data, though only one computed.
    assert!(result.nodes.iter().all(|n| n["cached"] == json!(false)));

    // The kept leg moves: what reads it recomputes, the other stays.
    let price2 = series("price", &[0, 1, 2, 3, 4], 200.0);
    host.add_joined(
        "j",
        vec![("price".into(), price2), ("SPY".into(), spy2)],
        policy,
    )
    .unwrap();
    host.run(&req).unwrap();
    assert_eq!((count(&runs, "close"), count(&runs, "SPY:close")), (2, 2));
}

#[test]
fn keys_that_move_recompute_everything() {
    let (registry, runs) = counting();
    let mut host = Host::new(registry, HashMap::new());
    let price = series("price", &[0, 1, 2, 3, 4], 100.0);
    let policy = JoinPolicy::inner();
    host.add_joined(
        "j",
        vec![
            ("price".into(), price.clone()),
            ("SPY".into(), series("SPY", &[1, 3], 400.0)),
        ],
        policy.clone(),
    )
    .unwrap();
    let mut req = request(&["price:close", "SPY:close"]);
    req["from"] = json!("j");
    host.run(&req).unwrap();
    // SPY gains a day the inner join keeps: every column moves.
    host.add_joined(
        "j",
        vec![
            ("price".into(), price),
            ("SPY".into(), series("SPY", &[1, 2, 3], 400.0)),
        ],
        policy,
    )
    .unwrap();
    host.run(&req).unwrap();
    assert_eq!(
        (count(&runs, "price:close"), count(&runs, "SPY:close")),
        (2, 2)
    );
    assert_eq!(host.graph_for("j").unwrap().series().len(), 3);
}

#[test]
fn a_joined_graph_names_the_source_to_replace() {
    let (registry, _) = counting();
    let mut graph = pond_process::BoundGraph::joined(
        vec![
            ("b".into(), series("b", &[0, 1], 1.0)),
            ("a".into(), series("a", &[0, 1], 2.0)),
        ],
        JoinPolicy::inner(),
        registry,
        Arc::new(HashMap::new()),
        None,
    )
    .unwrap();
    assert_eq!(graph.join().unwrap().sources, vec!["a", "b"]);
    let e = graph.set_source(series("a", &[0], 1.0)).unwrap_err();
    assert_eq!(
        e.message,
        "this binding joins 'a', 'b' — name the source: setSource(key, series)"
    );
    let e = graph
        .set_joined_source("c", series("c", &[0], 1.0))
        .unwrap_err();
    assert_eq!(
        e.message,
        "'c' is not a source of this binding — sources are 'a', 'b'"
    );
    // The graph runs through `run` like any other.
    let mut req = request(&["a:close", "b:close"]);
    req["from"] = json!("ignored");
    let result = run(&mut graph, &req).unwrap();
    assert_eq!(result.nodes.len(), 2);
}

#[test]
fn a_plain_dataset_can_replace_a_joined_one() {
    let (registry, _) = counting();
    let mut host = Host::new(registry, HashMap::new());
    host.add_joined(
        "j",
        vec![
            ("a".into(), series("a", &[0, 1], 1.0)),
            ("b".into(), series("b", &[0, 1], 2.0)),
        ],
        JoinPolicy::inner(),
    )
    .unwrap();
    host.add("j", series("plain", &[0, 1, 2], 1.0));
    let mut req = request(&["close"]);
    req["from"] = json!("j");
    let result = host.run(&req).unwrap();
    assert!(result.skipped.is_empty());
    assert!(host.graph_for("j").unwrap().join().is_none());
}

#[test]
fn a_nested_step_over_the_untouched_source_stays_warm() {
    let (registry, runs) = counting();
    let mut host = Host::new(registry, HashMap::new());
    let price = series("price", &[0, 1, 2, 3], 100.0);
    let policy = JoinPolicy::asof("price").keep_names("price");
    host.add_joined(
        "j",
        vec![
            ("price".into(), price.clone()),
            ("SPY".into(), series("SPY", &[1, 3], 400.0)),
        ],
        policy.clone(),
    )
    .unwrap();
    let inner = json!({ "op": "copy", "inputs": ["close"] });
    let outer = json!({ "op": "copy", "inputs": [inner] });
    let req = json!({
        "from": "j",
        "process": [outer.clone()],
        "select": [{ "on": outer }],
        "assemble": false,
    });
    host.run(&req).unwrap();
    host.add_joined(
        "j",
        vec![
            ("price".into(), price),
            ("SPY".into(), series("SPY", &[1, 2, 3], 500.0)),
        ],
        policy,
    )
    .unwrap();
    host.run(&req).unwrap();
    assert_eq!(count(&runs, "close"), 1);
    assert_eq!(count(&runs, "p1:copy(close;)"), 1);
}

/// A byte budget that drops every step: each run recomputes from scratch
/// and still gives what a fresh host gives.
#[test]
fn eviction_in_a_joined_graph_gives_fresh_answers() {
    let sources = |spy: f64| {
        vec![
            ("price".into(), series("price", &[0, 1, 2, 3], 100.0)),
            ("SPY".into(), series("SPY", &[1, 3], spy)),
        ]
    };
    let policy = JoinPolicy::asof("price").keep_names("price");
    let mut req = request(&["close", "SPY:close"]);
    req["from"] = json!("j");
    let (registry, _) = counting();
    let mut tight = Host::new(registry.clone(), HashMap::new()).with_budget_bytes(0);
    tight
        .add_joined("j", sources(400.0), policy.clone())
        .unwrap();
    tight.run(&req).unwrap();
    assert!(tight.graph_for("j").unwrap().evictions() > 0);
    tight
        .add_joined("j", sources(500.0), policy.clone())
        .unwrap();
    let got = tight.run(&req).unwrap().columns;
    let mut fresh = Host::new(registry, HashMap::new());
    fresh.add_joined("j", sources(500.0), policy).unwrap();
    let want = fresh.run(&req).unwrap().columns;
    assert!(got.as_ref().is_some_and(|c| c.len() == 2));
    let text = |c: Option<Vec<(String, Arc<Vec<f64>>)>>| format!("{c:?}");
    assert_eq!(text(got), text(want));
}
