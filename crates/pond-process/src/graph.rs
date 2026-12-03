//! A bound graph (`graph.ts`): one dataset plus every node compiled
//! against it, each node's value kept until the data changes or the byte
//! budget drops it.
//!
//! A graph may also be several sources behind one join node
//! ([`BoundGraph::joined`], `join.rs`): it then reads the join's aligned
//! series, and a new series for one source recomputes only the nodes that
//! read that source (or every node, when the aligned timestamps moved).
//!
//! One difference from `@pond-ts/process`, which does not change an
//! answer: no ranged recompute (`setSourceFrom` / `runRange`); a data
//! change recomputes whole.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pond_rs::{ColumnKind, TimeSeries};
use serde_json::Value;

use crate::context::OpContext;
use crate::error::{ErrorKind, ProcessError, Result};
use crate::identity::{is_picked, spec_id, spec_of};
use crate::join::{
    JoinInfo, JoinPolicy, SOURCE_SEPARATOR, align, assemble_joined, check_join, check_source,
    join_id,
};
use crate::registry::{Def, Params, Registry};

/// What a computed node holds.
#[derive(Debug, Clone)]
pub(crate) enum Held {
    /// One column per declared output, NaN for a gap.
    Columns(Vec<Arc<Vec<f64>>>),
    /// A fold's fact.
    Fact(Value),
}

/// One input of a compiled node.
#[derive(Debug, Clone)]
struct Bound {
    /// The column name the op reads: a raw column, or the upstream
    /// output's column name.
    column: String,
    /// For a nested input: the upstream id and which of its outputs.
    nested: Option<(String, usize)>,
}

#[derive(Debug, Clone)]
enum State {
    /// Never computed.
    Fresh,
    /// Computed (or failed) against what it read then: the key stamp,
    /// then per input the stamp of the source a raw column comes from or
    /// the version of the upstream node ([`BoundGraph::seen`]). A failure
    /// is kept and handed back until something it reads changes, as a
    /// pond node keeps its error.
    Done {
        seen: Vec<u64>,
        result: std::result::Result<Arc<Held>, ProcessError>,
    },
}

/// One compiled spec.
#[derive(Debug, Clone)]
pub(crate) struct Compiled {
    pub id: String,
    pub spec: Value,
    pub params: Params,
    pub def: Arc<Def>,
    pub fold: bool,
    bound: Vec<Bound>,
    upstream: Vec<String>,
    dependents: HashSet<String>,
    state: State,
    /// Changes each time the node computes, so a node reading it can tell.
    version: u64,
    /// `touched` when the node was last brought up to date.
    checked: u64,
    /// The last value computed successfully; what the byte budget counts.
    kept: Option<Arc<Held>>,
}

/// Where a raw column's numbers live.
#[derive(Debug, Clone)]
enum Raw {
    /// A number column of the bound series, read in place.
    Column(usize),
    /// Converted once from a boolean or other column.
    Converted(Arc<Vec<f64>>),
}

/// One node `prepare` computed: its job index, result and milliseconds.
type Finished = (usize, Result<Arc<Held>>, f64);

/// One input as `compute` reads it.
enum Input {
    Column(usize),
    Held(Arc<Vec<f64>>),
}

/// One dataset and the nodes compiled against it.
#[derive(Debug)]
pub struct BoundGraph {
    pub(crate) registry: Arc<Registry>,
    pub(crate) units: Arc<HashMap<String, String>>,
    budget_bytes: Option<usize>,
    /// Threads `prepare` may use; 1 computes nothing ahead of `pull`.
    threads: usize,
    parallel_min_rows: usize,
    /// The most steps one wave of the last `prepare` held (tests read it).
    pub(crate) widest_wave: usize,
    /// Nodes `prepare` computed in this run, with how long each took, so
    /// the run reports them as computed (not cached) with their own time.
    prepared: HashMap<String, f64>,
    series: Arc<TimeSeries>,
    /// The join, for a graph over several sources.
    join: Option<JoinInfo>,
    /// A joined graph's sources, sorted by key; empty otherwise.
    sources: Vec<(String, Arc<TimeSeries>)>,
    /// The aligned timestamps the join last produced.
    joined_keys: Vec<i64>,
    /// Per source, bumped when its aligned columns changed. A single
    /// source graph has none: every raw column reads `generation`.
    stamps: HashMap<String, u64>,
    /// Where node versions come from, so no two computes share one.
    versions: u64,
    /// Bumped by every new series. A node pulled since reports itself
    /// cached, even when a joined source it does not read moved (its
    /// value is then handed back without computing), as in TypeScript.
    touched: u64,
    /// Why a joined graph's sources cannot be aligned now.
    broken: Option<ProcessError>,
    columns: Vec<String>,
    /// How each raw column is read: a number column in place, anything
    /// else converted once (`numbers_of`).
    raw: HashMap<String, Raw>,
    /// Bumped when the data's timestamps may have moved: every new series
    /// for a single-source graph, and a join whose aligned keys changed.
    generation: u64,
    nodes: HashMap<String, Compiled>,
    /// Compile order, for `ids`.
    order: Vec<String>,
    /// Least recently used first.
    lru: Vec<String>,
    evicted: usize,
}

/// A column's cells as numbers: NaN for a gap, 1/0 for true/false, NaN
/// for anything that is not a number (`readNumbers` in `basic-ops.ts`).
fn numbers_of(column: &pond_rs::Column, rows: usize) -> Vec<f64> {
    match column.kind() {
        ColumnKind::Number => column
            .numbers()
            .map(|c| c.values().to_vec())
            .unwrap_or_default(),
        ColumnKind::Boolean => {
            let c = column.booleans().expect("a boolean column");
            (0..rows)
                .map(|i| match c.get(i) {
                    Some(true) => 1.0,
                    Some(false) => 0.0,
                    None => f64::NAN,
                })
                .collect()
        }
        _ => vec![f64::NAN; rows],
    }
}

impl BoundGraph {
    /// Binds `series`. `budget_bytes` caps what node values may hold, LRU.
    pub fn new(
        series: Arc<TimeSeries>,
        registry: Arc<Registry>,
        units: Arc<HashMap<String, String>>,
        budget_bytes: Option<usize>,
    ) -> Self {
        let mut graph = BoundGraph {
            registry,
            units,
            budget_bytes,
            threads: 1,
            parallel_min_rows: 0,
            widest_wave: 0,
            prepared: HashMap::new(),
            series: series.clone(),
            join: None,
            sources: vec![],
            joined_keys: vec![],
            stamps: HashMap::new(),
            versions: 0,
            touched: 0,
            broken: None,
            columns: vec![],
            raw: HashMap::new(),
            generation: 0,
            nodes: HashMap::new(),
            order: vec![],
            lru: vec![],
            evicted: 0,
        };
        graph.load(series);
        graph
    }

    fn load(&mut self, series: Arc<TimeSeries>) {
        self.columns = series
            .columns()
            .iter()
            .map(|c| c.name().to_string())
            .collect();
        self.raw = series
            .columns()
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let raw = if c.kind() == ColumnKind::Number {
                    Raw::Column(i)
                } else {
                    Raw::Converted(Arc::new(numbers_of(c, series.len())))
                };
                (c.name().to_string(), raw)
            })
            .collect();
        self.series = series;
    }

    /// Binds several sources behind one join node (`bind(record, { join })`
    /// in `@pond-ts/process`). The graph reads one aligned series whose
    /// columns are `KEY:column`, or the plain name for the source
    /// `policy.keep_names` names. The order `sources` come in does not
    /// matter.
    pub fn joined(
        sources: Vec<(String, Arc<TimeSeries>)>,
        policy: JoinPolicy,
        registry: Arc<Registry>,
        units: Arc<HashMap<String, String>>,
        budget_bytes: Option<usize>,
    ) -> Result<Self> {
        check_join(&sources, &policy)?;
        let mut sources = sources;
        sources.sort_by(|a, b| crate::js::utf16_cmp(&a.0, &b.0));
        let names: Vec<String> = sources.iter().map(|(k, _)| k.clone()).collect();
        let info = JoinInfo {
            id: join_id(&names, &policy),
            policy,
            sources: names,
        };
        let empty = TimeSeries::new(info.id.clone(), vec![], vec![])
            .map_err(|e| ProcessError::new(ErrorKind::Process, e.to_string()))?;
        let mut graph = BoundGraph::new(Arc::new(empty), registry, units, budget_bytes);
        graph.stamps = info.sources.iter().map(|k| (k.clone(), 0)).collect();
        graph.sources = sources;
        graph.join = Some(info);
        graph.realign(None);
        Ok(graph)
    }

    /// Lines a joined graph's sources up again after `changed` (or all of
    /// them) moved. Sources that cannot be aligned (an inner join over a
    /// repeated timestamp) leave the graph refusing every run until a new
    /// series fixes them, as `@pond-ts/process` throws on each read.
    fn realign(&mut self, changed: Option<&str>) {
        let join = self.join.as_ref().expect("a joined graph");
        let built = align(&self.sources, &join.policy).and_then(|alignment| {
            let series = assemble_joined(
                &self.sources,
                &alignment,
                &join.id,
                join.policy.keep_names.as_deref(),
            )?;
            Ok((alignment.keys, series))
        });
        let everything = match (&built, changed) {
            (Ok((keys, _)), Some(_)) => self.broken.is_some() || *keys != self.joined_keys,
            _ => true,
        };
        if everything {
            self.generation += 1;
            for stamp in self.stamps.values_mut() {
                *stamp += 1;
            }
        } else if let Some(key) = changed {
            *self.stamps.entry(key.to_string()).or_default() += 1;
        }
        match built {
            Ok((keys, series)) => {
                self.broken = None;
                self.joined_keys = keys;
                self.load(Arc::new(series));
            }
            Err(e) => self.broken = Some(e),
        }
    }

    /// `Err` while a joined graph's sources cannot be aligned: every run
    /// fails with it until a new series fixes them.
    pub fn check(&self) -> Result<()> {
        match &self.broken {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    /// The join, for a graph over several sources.
    pub fn join(&self) -> Option<&JoinInfo> {
        self.join.as_ref()
    }

    /// Replaces the data. Every node recomputes on its next pull. A joined
    /// graph refuses: name the source with [`BoundGraph::set_joined_source`].
    pub fn set_source(&mut self, series: Arc<TimeSeries>) -> Result<()> {
        if let Some(join) = &self.join {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "this binding joins {} — name the source: setSource(key, series)",
                    quoted(&join.sources)
                ),
            ));
        }
        self.load(series);
        self.generation += 1;
        self.touched += 1;
        Ok(())
    }

    /// Replaces one source of a joined graph. Only the nodes reading that
    /// source recompute, unless the aligned timestamps moved, which every
    /// node reads.
    pub fn set_joined_source(&mut self, key: &str, series: Arc<TimeSeries>) -> Result<()> {
        let Some(join) = &self.join else {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "setSource('{key}', …) names a source, but this binding has one — pass the series alone"
                ),
            ));
        };
        let Some(at) = self.sources.iter().position(|(k, _)| k == key) else {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "'{key}' is not a source of this binding — sources are {}",
                    quoted(&join.sources)
                ),
            ));
        };
        check_source(key, &series)?;
        if Arc::ptr_eq(&self.sources[at].1, &series) {
            return Ok(());
        }
        self.sources[at].1 = series;
        self.touched += 1;
        self.realign(Some(key));
        Ok(())
    }

    /// The change stamp of the source a raw column comes from.
    fn stamp_of(&self, column: &str) -> u64 {
        let Some(join) = &self.join else {
            return self.generation;
        };
        // A plain name in a joined graph is a kept name: its source is the
        // kept one.
        let source = match column.find(SOURCE_SEPARATOR) {
            Some(at) => &column[..at],
            None => join.policy.keep_names.as_deref().unwrap_or(column),
        };
        self.stamps.get(source).copied().unwrap_or(self.generation)
    }

    /// What a node reads now: the key stamp, then per input its source's
    /// stamp or its upstream node's version.
    fn seen(&self, node: &Compiled) -> Vec<u64> {
        std::iter::once(self.generation)
            .chain(node.bound.iter().map(|b| match &b.nested {
                None => self.stamp_of(&b.column),
                Some((up, _)) => self.nodes.get(up).map_or(u64::MAX, |u| u.version),
            }))
            .collect()
    }

    fn next_version(&mut self) -> u64 {
        self.versions += 1;
        self.versions
    }

    /// The bound data.
    pub fn series(&self) -> &Arc<TimeSeries> {
        &self.series
    }

    /// The value column names.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Ids compiled now, in compile order.
    pub fn ids(&self) -> Vec<String> {
        self.order.clone()
    }

    /// How many nodes the budget has dropped.
    pub fn evictions(&self) -> usize {
        self.evicted
    }

    fn touch(&mut self, id: &str) {
        self.lru.retain(|x| x != id);
        self.lru.push(id.to_string());
    }

    /// A compiled node, marking it recently used.
    pub(crate) fn get(&mut self, id: &str) -> Option<&Compiled> {
        if self.nodes.contains_key(id) {
            self.touch(id);
        }
        self.nodes.get(id)
    }

    /// Whether a node's next pull is not served from cache, as a run
    /// reports it: never pulled, or new data arrived since (whether or not
    /// it changed what this node reads).
    pub(crate) fn is_dirty(&self, id: &str) -> bool {
        match self.nodes.get(id) {
            Some(node) => !matches!(node.state, State::Done { .. }) || node.checked != self.touched,
            None => true,
        }
    }

    /// Whether a node will compute on its next pull: something it reads
    /// changed, or will once its upstream computes.
    fn needs_compute(&self, id: &str) -> bool {
        self.needs_compute_in(id, &mut HashMap::new())
    }

    /// [`BoundGraph::needs_compute`], remembering each node's answer so a
    /// step read by many others is checked once.
    fn needs_compute_in(&self, id: &str, memo: &mut HashMap<String, bool>) -> bool {
        if let Some(&known) = memo.get(id) {
            return known;
        }
        let answer = match self.nodes.get(id) {
            Some(node) => match &node.state {
                State::Done { .. } if node.checked == self.touched => false,
                State::Done { seen, .. } => {
                    node.bound.iter().any(|b| match &b.nested {
                        Some((up, _)) => self.needs_compute_in(up, memo),
                        None => false,
                    }) || *seen != self.seen(node)
                }
                State::Fresh => true,
            },
            None => true,
        };
        memo.insert(id.to_string(), answer);
        answer
    }

    fn forget(&mut self, id: &str) {
        let Some(compiled) = self.nodes.remove(id) else {
            return;
        };
        self.order.retain(|x| x != id);
        self.lru.retain(|x| x != id);
        for up in &compiled.upstream {
            if let Some(u) = self.nodes.get_mut(up) {
                u.dependents.remove(id);
            }
        }
    }

    /// Every raw input in the spec's whole closure must be a column.
    fn check_raw_inputs(&self, spec: &Value) -> Result<()> {
        self.check()?;
        let op_name = spec.get("op").and_then(Value::as_str).unwrap_or_default();
        let def = self.registry.get(op_name)?;
        let inputs = spec
            .get("inputs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (i, raw) in inputs.iter().enumerate() {
            let Some(name) = raw.as_str() else {
                self.check_raw_inputs(spec_of(raw))?;
                continue;
            };
            if self.columns.iter().any(|c| c == name) {
                continue;
            }
            let role = def
                .inputs
                .get(i)
                .map_or_else(|| i.to_string(), |d| d.role.clone());
            let have = if self.columns.is_empty() {
                "none".to_string()
            } else {
                self.columns
                    .iter()
                    .map(|c| format!("'{c}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return Err(ProcessError::new(
                ErrorKind::UnknownColumn,
                format!(
                    "'{op_name}' names '{name}' for input '{role}', which is not a column of the bound series — columns are {have}"
                ),
            ));
        }
        Ok(())
    }

    /// Compiles a spec and its inputs into nodes, memoized by id. Returns
    /// the id.
    pub(crate) fn compile(&mut self, spec: &Value) -> Result<String> {
        let id = spec_id(&self.registry, spec, true)?;
        if self.nodes.contains_key(&id) {
            // Re-checked when warm too: new data may have dropped a column.
            if let Err(e) = self.check_raw_inputs(spec) {
                self.forget(&id);
                return Err(e);
            }
            self.touch(&id);
            return Ok(id);
        }
        let registry = self.registry.clone();
        let op_name = spec["op"].as_str().unwrap_or_default();
        let def = registry.get(op_name)?.clone();
        let params =
            registry.resolve_params(&def, spec.get("params").and_then(Value::as_object), true)?;
        registry.check_arity(&def, spec.get("inputs"))?;
        self.check_raw_inputs(spec)?;
        let inputs = spec["inputs"].as_array().cloned().unwrap_or_default();

        // Typed inputs: an op may demand a unit its input must carry.
        for (i, input_def) in def.inputs.iter().enumerate() {
            let Some(want) = &input_def.unit else {
                continue;
            };
            let raw = &inputs[i];
            let got = match raw.as_str() {
                Some(name) => self.units.get(name).cloned(),
                None => {
                    let from = spec_of(raw);
                    let up = registry.get(from["op"].as_str().unwrap_or_default())?;
                    let index = if is_picked(raw) {
                        let output = raw
                            .get("output")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match up.outputs().iter().position(|o| o.id == output) {
                            Some(n) => n,
                            // Named by the binding pass below.
                            None => continue,
                        }
                    } else {
                        0
                    };
                    unit_of(&registry, from, &self.units, index)
                }
            };
            if got.as_deref() != Some(want.as_str()) {
                let name = match raw.as_str() {
                    Some(n) => n.to_string(),
                    None => {
                        let mut n = spec_id(&registry, spec_of(raw), true)?;
                        if is_picked(raw) {
                            n.push('#');
                            n.push_str(&crate::js::js_string(&raw["output"]));
                        }
                        n
                    }
                };
                return Err(ProcessError::new(
                    ErrorKind::Unit,
                    format!(
                        "{op_name} needs a '{want}' input for '{}', but '{name}' is '{}'",
                        input_def.role,
                        got.as_deref().unwrap_or("unitless")
                    ),
                ));
            }
        }

        // Bind each input.
        let mut bound = Vec::with_capacity(inputs.len());
        for (i, raw) in inputs.iter().enumerate() {
            let role = &def.inputs[i].role;
            if let Some(name) = raw.as_str() {
                bound.push(Bound {
                    column: name.to_string(),
                    nested: None,
                });
                continue;
            }
            let from = spec_of(raw);
            let from_op = from["op"].as_str().unwrap_or_default();
            let up_def = registry.get(from_op)?;
            if up_def.is_fold() {
                return Err(ProcessError::new(
                    ErrorKind::Process,
                    format!(
                        "'{from_op}' produces a fact, not a series, so it cannot be the '{role}' input of '{op_name}' — surface it in outputs instead"
                    ),
                ));
            }
            let declared = up_def.outputs();
            let index = if is_picked(raw) {
                let output = crate::js::js_string(&raw["output"]);
                match declared.iter().position(|o| o.id == output) {
                    Some(n) => n,
                    None => {
                        let have = declared
                            .iter()
                            .map(|o| format!("'{}'", o.id))
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(ProcessError::new(
                            ErrorKind::Process,
                            format!("'{from_op}' has no output '{output}' (has {have})"),
                        ));
                    }
                }
            } else {
                0
            };
            let up_id = self.compile(from)?;
            bound.push(Bound {
                column: format!("{up_id}{}", declared[index].id),
                nested: Some((up_id, index)),
            });
        }

        let upstream: Vec<String> = bound
            .iter()
            .filter_map(|b| b.nested.as_ref().map(|n| n.0.clone()))
            .collect();
        for up in &upstream {
            if let Some(u) = self.nodes.get_mut(up) {
                u.dependents.insert(id.clone());
            }
        }
        let fold = def.is_fold();
        self.nodes.insert(
            id.clone(),
            Compiled {
                id: id.clone(),
                spec: spec.clone(),
                params,
                def,
                fold,
                bound,
                upstream,
                dependents: HashSet::new(),
                state: State::Fresh,
                version: 0,
                checked: 0,
                kept: None,
            },
        );
        self.order.push(id.clone());
        self.touch(&id);
        Ok(id)
    }

    /// Lets [`BoundGraph::prepare`] compute independent nodes on up to
    /// `threads` threads, once the bound series has at least `min_rows`
    /// rows. Below that, starting the threads costs more than they save.
    pub(crate) fn set_threads(&mut self, threads: usize, min_rows: usize) {
        self.threads = threads.max(1);
        self.parallel_min_rows = min_rows;
    }

    /// How long `prepare` took to compute `id` in this run, if it did.
    pub(crate) fn take_prepared(&mut self, id: &str) -> Option<f64> {
        self.prepared.remove(id)
    }

    /// Computes every stale node `ids` depend on, and `ids` themselves,
    /// ahead of the run's own pulls, independent nodes at the same time on
    /// up to `threads` threads. A node computes only once everything it
    /// reads is ready, and not at all when something it reads failed, as
    /// in [`BoundGraph::pull`]; each node's code is the same and sees the
    /// same inputs, so every answer is the same as on one thread. The
    /// run's pulls then find each node done.
    ///
    /// One thing differs from one thread: under `onError: "throw"` a run
    /// stops at its first failure, and nodes it never reached stay
    /// uncomputed; here they are computed, so a later run reports them as
    /// cached.
    pub(crate) fn prepare(&mut self, ids: &[String]) {
        self.prepared.clear();
        self.widest_wave = 0;
        if self.threads < 2 || self.series.len() < self.parallel_min_rows {
            return;
        }
        // Stale nodes in dependency order, inputs first.
        let mut order: Vec<String> = vec![];
        let mut seen: HashSet<String> = HashSet::new();
        fn visit(g: &BoundGraph, id: &str, seen: &mut HashSet<String>, order: &mut Vec<String>) {
            if !seen.insert(id.to_string()) || !g.needs_compute(id) {
                return;
            }
            let Some(node) = g.nodes.get(id) else { return };
            for b in &node.bound {
                if let Some((up, _)) = &b.nested {
                    visit(g, up, seen, order);
                }
            }
            order.push(id.to_string());
        }
        for id in ids {
            visit(self, id, &mut seen, &mut order);
        }
        // Each node's level: one past the deepest stale input.
        let mut level: HashMap<String, usize> = HashMap::new();
        for id in &order {
            let l = self.nodes[id]
                .bound
                .iter()
                .filter_map(|b| b.nested.as_ref().and_then(|(up, _)| level.get(up)))
                .map(|l| l + 1)
                .max()
                .unwrap_or(0);
            level.insert(id.clone(), l);
        }
        let depth = level.values().max().map_or(0, |l| l + 1);
        for l in 0..depth {
            let wave: Vec<&String> = order.iter().filter(|id| level[*id] == l).collect();
            // Inputs for each node whose upstream all succeeded.
            let mut jobs: Vec<(String, Vec<Input>, Vec<u64>)> = vec![];
            'nodes: for id in wave {
                let mut inputs = vec![];
                for b in &self.nodes[id].bound {
                    match &b.nested {
                        None => inputs.push(match &self.raw[&b.column] {
                            Raw::Column(i) => Input::Column(*i),
                            Raw::Converted(v) => Input::Held(v.clone()),
                        }),
                        Some((up, index)) => match &self.nodes[up].state {
                            State::Done {
                                result: Ok(held), ..
                            } if !self.needs_compute(up) => match &**held {
                                Held::Columns(cols) => {
                                    inputs.push(Input::Held(cols[*index].clone()))
                                }
                                Held::Fact(_) => unreachable!("a fold is never an input"),
                            },
                            _ => continue 'nodes,
                        },
                    }
                }
                jobs.push((id.clone(), inputs, self.seen(&self.nodes[id])));
            }
            self.widest_wave = self.widest_wave.max(jobs.len());
            let next = std::sync::atomic::AtomicUsize::new(0);
            let done: std::sync::Mutex<Vec<Finished>> = std::sync::Mutex::new(vec![]);
            let work = || {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((id, inputs, _)) = jobs.get(i) else {
                        break;
                    };
                    let t0 = std::time::Instant::now();
                    let result = compute(&self.nodes[id], inputs, &self.series).map(Arc::new);
                    let ms = t0.elapsed().as_secs_f64() * 1e3;
                    done.lock()
                        .expect("no worker panicked")
                        .push((i, result, ms));
                }
            };
            if jobs.len() < 2 {
                // One step alone: no thread to start.
                work();
            } else {
                std::thread::scope(|scope| {
                    for _ in 0..self.threads.min(jobs.len()) {
                        scope.spawn(work);
                    }
                });
            }
            for (i, result, ms) in done.into_inner().expect("no worker panicked") {
                let (id, _, seen) = &jobs[i];
                let version = self.next_version();
                let node = self.nodes.get_mut(id).expect("still compiled");
                if let Ok(held) = &result {
                    node.kept = Some(held.clone());
                }
                node.version = version;
                node.state = State::Done {
                    seen: seen.clone(),
                    result,
                };
                self.prepared.insert(id.clone(), ms);
                // What it read was current too; a pull of it stops here.
                self.mark_checked(id);
            }
        }
    }

    /// Brings a node up to date and returns its value, or the error it
    /// (or something upstream of it) failed with.
    pub(crate) fn pull(&mut self, id: &str) -> Result<Arc<Held>> {
        let node = self.nodes.get(id).ok_or_else(|| {
            ProcessError::new(ErrorKind::Process, format!("'{id}' is not in this plan"))
        })?;
        // Brought up to date since the last new data: nothing it reads can
        // have moved. Checking this first keeps a pull linear in the steps
        // it reads, however many of them share an input.
        if let State::Done { result, .. } = &node.state
            && node.checked == self.touched
        {
            return result.clone();
        }
        let bound = node.bound.clone();
        // Upstream first. A failure there leaves this node as it was.
        let mut inputs: Vec<Input> = Vec::with_capacity(bound.len());
        for b in &bound {
            match &b.nested {
                None => inputs.push(match &self.raw[&b.column] {
                    Raw::Column(i) => Input::Column(*i),
                    Raw::Converted(v) => Input::Held(v.clone()),
                }),
                Some((up, index)) => match &*self.pull(up)? {
                    Held::Columns(cols) => inputs.push(Input::Held(cols[*index].clone())),
                    Held::Fact(_) => unreachable!("a fold is never an input"),
                },
            }
        }
        let node = &self.nodes[id];
        let seen = self.seen(node);
        // Upstream is current now, so this node is dirty only if what it
        // reads moved: a tick in another joined source leaves it warm.
        if let State::Done {
            seen: before,
            result,
        } = &node.state
            && *before == seen
        {
            let result = result.clone();
            self.nodes.get_mut(id).expect("still compiled").checked = self.touched;
            return result;
        }
        let result = compute(node, &inputs, &self.series).map(Arc::new);
        let version = self.next_version();
        let touched = self.touched;
        let node = self.nodes.get_mut(id).expect("still compiled");
        if let Ok(held) = &result {
            node.kept = Some(held.clone());
        }
        node.version = version;
        node.checked = touched;
        node.state = State::Done {
            seen,
            result: result.clone(),
        };
        result
    }

    /// Records a node, and everything it reads, as up to date with the
    /// latest data. A node already recorded has its inputs recorded too:
    /// every path that sets `checked` keeps that true.
    fn mark_checked(&mut self, id: &str) {
        let touched = self.touched;
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        if node.checked == touched {
            return;
        }
        node.checked = touched;
        let ups: Vec<String> = node
            .bound
            .iter()
            .filter_map(|b| b.nested.as_ref().map(|(up, _)| up.clone()))
            .collect();
        for up in ups {
            self.mark_checked(&up);
        }
    }

    fn bytes_of(&self, compiled: &Compiled) -> usize {
        match compiled.kept.as_deref() {
            Some(Held::Columns(cols)) => cols.iter().map(|c| c.len() * 8).sum(),
            _ => 0,
        }
    }

    /// Bytes held across every node value.
    pub fn retained_bytes(&self) -> usize {
        self.nodes.values().map(|c| self.bytes_of(c)).sum()
    }

    /// Drops least-recently-used nodes until inside the byte budget,
    /// skipping any node another node still reads.
    pub(crate) fn enforce_budget(&mut self) {
        let Some(budget) = self.budget_bytes else {
            return;
        };
        let mut total = self.retained_bytes();
        let mut progress = true;
        while progress && total > budget {
            progress = false;
            for id in self.lru.clone() {
                if total <= budget {
                    break;
                }
                let Some(compiled) = self.nodes.get(&id) else {
                    continue;
                };
                if !compiled.dependents.is_empty() {
                    continue;
                }
                total -= self.bytes_of(compiled);
                self.forget(&id);
                self.evicted += 1;
                progress = true;
            }
        }
    }
}

fn quoted(keys: &[String]) -> String {
    keys.iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Runs one node's op or fold over its inputs.
fn compute(node: &Compiled, inputs: &[Input], series: &TimeSeries) -> Result<Held> {
    let def = &node.def;
    let roles: Vec<String> = def.inputs.iter().map(|i| i.role.clone()).collect();
    let times = series.key().begin();
    let ctx = OpContext {
        roles: &roles,
        inputs: inputs
            .iter()
            .map(|input| match input {
                Input::Column(i) => series.columns()[*i]
                    .numbers()
                    .expect("a number column")
                    .values(),
                Input::Held(v) => v.as_slice(),
            })
            .collect(),
        params: &node.params,
        id: &node.id,
        times,
        series,
    };
    if node.fold {
        let fold = def
            .fold
            .as_ref()
            .ok_or_else(|| ProcessError::thrown(format!("fold '{}' has no code", def.name)))?;
        return fold(&ctx).map(Held::Fact);
    }
    let run = def
        .run
        .as_ref()
        .ok_or_else(|| ProcessError::thrown(format!("op '{}' has no code", def.name)))?;
    let produced = run(&ctx)?;
    let declared = def.outputs();
    if produced.len() != declared.len() {
        return Err(ProcessError::new(
            ErrorKind::Process,
            format!(
                "op '{}' declares {} output(s) but returned {} for '{}'",
                def.name,
                declared.len(),
                produced.len(),
                node.id
            ),
        ));
    }
    let length = times.len();
    let mut columns = Vec::with_capacity(produced.len());
    for (n, col) in produced.into_iter().enumerate() {
        if col.len() != length {
            let key = if declared[n].id.is_empty() {
                "value"
            } else {
                declared[n].id.as_str()
            };
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "op '{}' returned {} row(s) for output '{key}' of '{}', expected {length} — an output must match the bound series length, with warm-up as gaps",
                    def.name,
                    col.len(),
                    node.id
                ),
            ));
        }
        columns.push(Arc::new(col));
    }
    Ok(Held::Columns(columns))
}

/// The unit of output `index` of a spec: declared, or input 0's
/// (`unitOf` in `identity.ts`). `None` is unitless.
pub(crate) fn unit_of(
    registry: &Registry,
    spec: &Value,
    units: &HashMap<String, String>,
    index: usize,
) -> Option<String> {
    let def = registry.get(spec["op"].as_str().unwrap_or_default()).ok()?;
    let declared = match &def.shape {
        crate::registry::Shape::Fold { unit } => unit.clone(),
        crate::registry::Shape::Op { outputs } => outputs
            .get(index)
            .map_or_else(|| "inherit".into(), |o| o.unit.clone()),
    };
    if declared != "inherit" {
        return Some(declared);
    }
    let src = spec.get("inputs")?.as_array()?.first()?;
    if let Some(name) = src.as_str() {
        return units.get(name).cloned();
    }
    let upstream = spec_of(src);
    let index = if is_picked(src) {
        let up = registry
            .get(upstream["op"].as_str().unwrap_or_default())
            .ok()?;
        let output = crate::js::js_string(&src["output"]);
        up.outputs()
            .iter()
            .position(|o| o.id == output)
            .unwrap_or(0)
    } else {
        0
    };
    unit_of(registry, upstream, units, index)
}
