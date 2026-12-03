//! The long-lived host (`host.ts`) and named data sources (`source.ts`).
//!
//! A [`Host`] keeps one [`BoundGraph`] per dataset and outlives requests,
//! so a second request over the same data is served from what the first
//! one computed. Datasets arrive two ways: added by the host's author
//! ([`Host::add`]), or loaded on demand by a request that names a source
//! ([`Host::run_async`]).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use pond_rs::TimeSeries;
use serde_json::{Map, Value};

use crate::error::{ErrorKind, ProcessError, Result};
use crate::graph::BoundGraph;
use crate::join::JoinPolicy;
use crate::registry::Registry;
use crate::run::{RunResult, run};
use crate::source::{SourceRef, source_id};

/// What a loader hands back: the data, and a token that changes when the
/// data does. An equal revision keeps every cached node.
#[derive(Clone)]
pub struct LoadedSource {
    /// The loaded series.
    pub value: Arc<TimeSeries>,
    /// Changes when the data changes.
    pub revision: String,
}

/// A loader's answer, some time later.
pub type LoadFuture = Pin<Box<dyn Future<Output = Result<LoadedSource>> + Send>>;

/// A loader: the request's params, and the last load of the same source
/// (when there was one), in; the data out.
pub type LoadFn =
    Arc<dyn Fn(&Map<String, Value>, Option<&LoadedSource>) -> LoadFuture + Send + Sync>;

/// Named sources and how to load each.
#[derive(Clone, Default)]
pub struct SourceRegistry {
    sources: Vec<(String, LoadFn)>,
}

impl SourceRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        SourceRegistry::default()
    }

    /// Adds (or replaces) a source.
    pub fn define(mut self, name: impl Into<String>, load: LoadFn) -> Self {
        let name = name.into();
        match self.sources.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = load,
            None => self.sources.push((name, load)),
        }
        self
    }

    /// Loads a source request.
    pub async fn load(
        &self,
        r: &SourceRef,
        previous: Option<&LoadedSource>,
    ) -> Result<LoadedSource> {
        let Some((_, load)) = self.sources.iter().find(|(n, _)| *n == r.source) else {
            let have = self
                .sources
                .iter()
                .map(|(n, _)| format!("'{n}'"))
                .collect::<Vec<_>>();
            let have = if have.is_empty() {
                String::new()
            } else {
                format!(" — have {}", have.join(", "))
            };
            return Err(ProcessError::new(
                ErrorKind::UnknownSource,
                format!("unknown source '{}'{have}", r.source),
            ));
        };
        load(&r.params, previous).await
    }
}

/// One dataset as [`Host::datasets`] reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct DatasetInfo {
    /// The dataset's id.
    pub id: String,
    /// Its row count.
    pub rows: usize,
    /// Its value columns.
    pub columns: Vec<String>,
    /// Nodes compiled against it so far.
    pub nodes: usize,
}

/// Holds datasets and their graphs across requests.
pub struct Host {
    registry: Arc<Registry>,
    units: Arc<HashMap<String, String>>,
    budget_bytes: Option<usize>,
    threads: usize,
    parallel_min_rows: usize,
    max_sources: Option<usize>,
    /// In the order they were first added.
    sources: Vec<(String, Arc<TimeSeries>)>,
    graphs: HashMap<String, BoundGraph>,
    source_registry: Option<SourceRegistry>,
    /// Least recently used first: the order the source cap evicts in.
    loaded: Vec<(String, LoadedSource)>,
}

/// Below this many rows a source runs on one thread even when the host
/// allows more. Measured on 4 cores with the market workload
/// (`examples/measure.rs`, with `MIN_ROWS=0` so threads ran at every
/// size): at 2,520 rows four threads were slower than
/// one (2.5 ms vs 2.0 ms), at 10,000 they broke even, and from 25,000 up
/// they won (4.5 ms vs 3.2 ms, and 19 ms vs 9.6 ms at 100,000).
pub const PARALLEL_MIN_ROWS: usize = 10_000;

impl Host {
    /// A host over a registry of ops. `units` gives a unit to raw columns
    /// (`{"close": "price"}`).
    pub fn new(registry: Arc<Registry>, units: HashMap<String, String>) -> Self {
        Host {
            registry,
            units: Arc::new(units),
            budget_bytes: None,
            threads: 1,
            parallel_min_rows: PARALLEL_MIN_ROWS,
            max_sources: None,
            sources: vec![],
            graphs: HashMap::new(),
            source_registry: None,
            loaded: vec![],
        }
    }

    /// Caps what each graph keeps, in bytes. A host whose plans come from
    /// callers it does not control should set this.
    pub fn with_budget_bytes(mut self, bytes: usize) -> Self {
        self.budget_bytes = Some(bytes);
        self
    }

    /// Lets a run compute the steps that do not depend on each other at
    /// the same time, on up to `n` threads (1, the default, computes them
    /// one by one as TypeScript does). The answers are the same either way.
    /// Sources shorter than [`PARALLEL_MIN_ROWS`] still run on one thread;
    /// [`Host::with_parallel_min_rows`] moves that line.
    pub fn with_threads(mut self, n: usize) -> Self {
        self.threads = n.max(1);
        self.retune();
        self
    }

    /// The fewest rows a source needs before [`Host::with_threads`] takes
    /// effect on it. 0 always uses the threads (the tests do, to run the
    /// parallel path on small data).
    pub fn with_parallel_min_rows(mut self, rows: usize) -> Self {
        self.parallel_min_rows = rows;
        self.retune();
        self
    }

    fn retune(&mut self) {
        for graph in self.graphs.values_mut() {
            graph.set_threads(self.threads, self.parallel_min_rows);
        }
    }

    /// Caps how many loaded sources are kept, dropping the least recently
    /// used. Datasets added with [`Host::add`] never count. A host whose
    /// source requests come from callers it does not control should set
    /// this, or every distinct request keeps another graph.
    pub fn with_max_sources(mut self, n: usize) -> Self {
        self.max_sources = Some(n);
        self
    }

    /// Lets requests name sources to load.
    pub fn with_sources(mut self, sources: SourceRegistry) -> Self {
        self.source_registry = Some(sources);
        self
    }

    /// The op registry.
    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// Adds a dataset, or gives an existing one new data. An existing
    /// graph keeps its nodes; they recompute when next asked for.
    pub fn add(&mut self, id: impl Into<String>, series: Arc<TimeSeries>) -> &mut Self {
        let id = id.into();
        match self.sources.iter_mut().find(|(k, _)| *k == id) {
            Some(slot) => slot.1 = series.clone(),
            None => self.sources.push((id.clone(), series.clone())),
        }
        if let Some(graph) = self.graphs.get_mut(&id)
            && graph.set_source(series).is_err()
        {
            // It was a joined dataset; it is a single one now.
            self.graphs.remove(&id);
        }
        self
    }

    /// Adds a dataset that joins several sources behind one node
    /// ([`BoundGraph::joined`]), or gives an existing one new data. Given
    /// the same keys and policy as before, only the sources whose series
    /// changed are replaced, and only nodes reading them recompute.
    pub fn add_joined(
        &mut self,
        id: impl Into<String>,
        sources: Vec<(String, Arc<TimeSeries>)>,
        policy: JoinPolicy,
    ) -> Result<&mut Self> {
        let id = id.into();
        crate::join::check_join(&sources, &policy)?;
        let same = self
            .graphs
            .get(&id)
            .and_then(|g| g.join())
            .is_some_and(|j| {
                j.policy == policy
                    && j.sources.len() == sources.len()
                    && sources.iter().all(|(k, _)| j.sources.contains(k))
            });
        if same {
            let graph = self.graphs.get_mut(&id).expect("checked");
            for (key, series) in sources {
                graph.set_joined_source(&key, series)?;
            }
        } else {
            let mut graph = BoundGraph::joined(
                sources,
                policy,
                self.registry.clone(),
                self.units.clone(),
                self.budget_bytes,
            )?;
            graph.set_threads(self.threads, self.parallel_min_rows);
            self.graphs.insert(id.clone(), graph);
        }
        let series = self.graphs[&id].series().clone();
        match self.sources.iter_mut().find(|(k, _)| *k == id) {
            Some(slot) => slot.1 = series,
            None => self.sources.push((id, series)),
        }
        Ok(self)
    }

    /// Whether a dataset is held.
    pub fn has(&self, id: &str) -> bool {
        self.sources.iter().any(|(k, _)| k == id)
    }

    /// Every dataset held, in the order first added.
    pub fn datasets(&self) -> Vec<DatasetInfo> {
        self.sources
            .iter()
            .map(|(id, series)| DatasetInfo {
                id: id.clone(),
                rows: series.len(),
                columns: series
                    .columns()
                    .iter()
                    .map(|c| c.name().to_string())
                    .collect(),
                nodes: self.graphs.get(id).map_or(0, |g| g.ids().len()),
            })
            .collect()
    }

    /// The graph for a dataset, built on first use and kept.
    pub fn graph_for(&mut self, id: &str) -> Result<&mut BoundGraph> {
        if !self.graphs.contains_key(id) {
            let Some((_, series)) = self.sources.iter().find(|(k, _)| k == id) else {
                let have = self
                    .sources
                    .iter()
                    .map(|(k, _)| format!("'{k}'"))
                    .collect::<Vec<_>>();
                let have = if have.is_empty() {
                    String::new()
                } else {
                    format!(" — have {}", have.join(", "))
                };
                return Err(ProcessError::new(
                    ErrorKind::UnknownDataset,
                    format!("unknown dataset '{id}'{have}"),
                ));
            };
            let mut graph = BoundGraph::new(
                series.clone(),
                self.registry.clone(),
                self.units.clone(),
                self.budget_bytes,
            );
            graph.set_threads(self.threads, self.parallel_min_rows);
            self.graphs.insert(id.to_string(), graph);
        }
        Ok(self.graphs.get_mut(id).expect("just inserted"))
    }

    /// Forgets a dataset, its graph and everything cached in it. Returns
    /// whether it was held.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.sources.len();
        self.sources.retain(|(k, _)| k != id);
        self.graphs.remove(id);
        self.loaded.retain(|(k, _)| k != id);
        self.sources.len() != before
    }

    /// Runs a request whose `from` names a dataset already held.
    pub fn run(&mut self, request: &Value) -> Result<RunResult> {
        let from = request
            .get("from")
            .map(crate::js::js_string)
            .unwrap_or_default();
        let graph = self.graph_for(&from)?;
        run(graph, request)
    }

    /// Runs a request whose `from` is a dataset id or a source request
    /// (`{ "source": "feed", "params": {…} }`), loading the source first.
    /// The same revision keeps the graph as it was; a new one replaces the
    /// data and its nodes recompute.
    pub async fn run_async(&mut self, request: &Value) -> Result<RunResult> {
        let Some(Value::Object(from)) = request.get("from") else {
            return self.run(request);
        };
        let r = SourceRef {
            source: from
                .get("source")
                .map(crate::js::js_string)
                .unwrap_or_default(),
            params: from
                .get("params")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        };
        let Some(registry) = self.source_registry.clone() else {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "source '{}' cannot load — this host has no source registry",
                    r.source
                ),
            ));
        };
        let id = source_id(&r);
        let at = self.loaded.iter().position(|(k, _)| *k == id);
        let previous = at.map(|i| self.loaded[i].1.clone());
        let loaded = registry.load(&r, previous.as_ref()).await?;
        if let Some(i) = at {
            self.loaded.remove(i);
        }
        match previous {
            Some(p) if p.revision == loaded.revision => self.loaded.push((id.clone(), p)),
            _ => {
                self.loaded.push((id.clone(), loaded.clone()));
                self.add(id.clone(), loaded.value);
            }
        }
        self.enforce_source_cap(&id);
        let mut request = request.clone();
        request["from"] = Value::String(id);
        self.run(&request)
    }

    fn enforce_source_cap(&mut self, current: &str) {
        let Some(max) = self.max_sources else { return };
        while self.loaded.len() > max {
            let oldest = self.loaded[0].0.clone();
            if oldest == current {
                break;
            }
            self.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Registry, basic_ops};
    use pond_rs::JsonOptions;
    use serde_json::json;

    /// Two steps that do not depend on each other share a wave, and the
    /// step that reads both waits for the next one.
    #[test]
    fn independent_steps_share_a_wave() {
        let rows: Vec<Value> = (0..20)
            .map(|i| json!([i as f64 * 1000.0, i as f64, 2.0 * i as f64]))
            .collect();
        let series = TimeSeries::from_json_value(
            &json!({
                "name": "x",
                "schema": [
                    { "name": "time", "kind": "time" },
                    { "name": "a", "kind": "number" },
                    { "name": "b", "kind": "number" },
                ],
                "rows": rows,
            }),
            &JsonOptions::default(),
        )
        .expect("series");
        let mut registry = Registry::new();
        for def in basic_ops() {
            registry.define(def).unwrap();
        }
        let registry = Arc::new(registry);
        let a = json!({ "op": "scale", "params": { "factor": 2 }, "inputs": ["a"] });
        let b = json!({ "op": "scale", "params": { "factor": 3 }, "inputs": ["b"] });
        let both = json!({ "op": "add", "inputs": [a, b] });
        let request = json!({
            "from": "d",
            "process": [both],
            "select": [{ "on": both }, { "on": a }],
            "assemble": false,
        });
        let answer = |threads: usize| {
            let mut host = Host::new(registry.clone(), HashMap::new())
                .with_threads(threads)
                .with_parallel_min_rows(0);
            host.add("d", Arc::new(series.clone()));
            let result = host.run(&request).expect("run");
            let widest = host.graphs.values().map(|g| g.widest_wave).max();
            (result.columns, widest)
        };
        let (one, _) = answer(1);
        let (four, widest) = answer(4);
        assert_eq!(widest, Some(2));
        assert_eq!(one, four);
    }
}
