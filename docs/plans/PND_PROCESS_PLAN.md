# PND_PROCESS_PLAN — `@pond-ts/process`, the declarative processing graph

> **Frozen 2026-11-24.** Open tasks from this plan moved to Linear (project map in
> [PLAN.md](../../PLAN.md); old IDs → issues in
> [linear-migration.md](../archive/linear-migration.md)). Each issue carries its
> task's write-up from here and keeps the `[PND-…]` tag in its title. This file
> stays as the reasoning behind shipped work. Do not add tasks or outcomes here.

> Breakout plan for the **`@pond-ts/process`** roadmap section in
> [PLAN.md](../../PLAN.md). Design rationale lives in the RFC
> ([docs/rfcs/process.md](../rfcs/process.md)); this file carries the
> per-task detail, the measurements each task is sized against, and what
> "done" means.

## How the measurements were produced

Every number below came from a runnable script, not an estimate. They are
on `main` under `packages/process/scripts/` (landed with
[#544](https://github.com/pond-ts/pond/pull/544)), and each is
self-contained — run them after `npm run build --workspaces`:

| Script                       | Answers                                                         |
| ---------------------------- | --------------------------------------------------------------- |
| `rfc543-plan-layer.mjs`      | Appendix A end-to-end; identity, units, JSON round trip         |
| `rfc543-step0.mjs`           | Proving-path step 0 — forked series, 2-input op, graph vs fold  |
| `rfc543-mcp-workload.mjs`    | MCP flurries at 1M rows; the assembly tax and its bridge        |
| `rfc543-ui-workloads.mjs`    | Interactive params, hot leading edge, value representation      |
| `rfc543-multisource.mjs`     | Separate graphs vs one graph; invalidation at N sources         |
| `rfc543-ranged-dirty.mjs`    | Join-as-a-node, dirty per column, dirty per range               |
| `rfc543-param-ins.mjs`       | Content-addressed vs params-as-Ins; selective Out invalidation  |
| `rfc543-op-cache.mjs`        | Two modes of In; node-level cache; per-op vs engine-wide budget |
| `rfc543-column-values.mjs`   | Boxed arrays vs columns as node values; read-path timings       |
| `rfc543-worker-transfer.mjs` | Cost of crossing a worker boundary per representation           |
| `demo-m3-render-path.mjs`    | What it costs to get a node's column onto a chart (M3)          |

If the package is restructured or withdrawn (see [PND-PROCSUB]), these
should move with it — they are the evidence base for every decision here.

**Two measurement traps, both hit while producing these numbers**, worth
knowing before trusting or extending them:

1. Comparing two representations inside one process gives GC-dominated,
   sometimes negative deltas. Run one configuration per process, with
   `--expose-gc` and an explicit `global.gc()` before reading
   `memoryUsage()`.
2. `Float64Array` backing stores are **not** in `heapUsed` — they land in
   `arrayBuffers` / `external`. Reading heap alone once reported an
   identical 21 MB for two configurations that actually differed by
   300 MB. Report `heapUsed` when the question is GC pressure and
   `arrayBuffers` / `rss` when it is footprint; they answer different
   questions and the gap between them is the whole point of
   [PND-PROCCOL].

## 2026-08 external audit (Codex): publication-readiness hardening

An adversarial pre-publication audit answered "not yet" on publishing —
low-level engine solid, plan/host surface with paths that return wrong
data or accept invalid plans silently. Every blocking finding was
reproduced against the tree, and all landed as one hardening PR (#575)
with regressions. The recurring shape is worth keeping: **each was a
validation that existed somewhere adjacent** — assembly checked lengths
but `assemble: false` skipped assembly; `unitOf` in `identity.ts` was
picked-output-aware while `graph.ts` kept its own copy that was not; the
fact loop honoured `onError` while the column loop did not; `specId`
folds params in while the builders' derived fold slots did not. A
guarantee implemented twice is implemented once.

Fixed (P1): picked-output unit validation read `outputs[0]` (both
rejection directions wrong, one silent); `Registry.define()` accepted
duplicate input roles / output ids (both collapse rather than fail at
run time), invalid defaults, and `dependsOn` naming unknown params; op
result lengths were unchecked at the producer; the column-selection loop
escaped `onError` and a selector naming a nonexistent output surfaced
_nothing_; and the [PND-PROCCACHE] budget was unreachable from `Host` —
`budgetBytes` now passes through (per graph), plus `Host.remove(id)` as
the explicit lifecycle end. Follow-ups: fold slots in both builders now
key by params (`shape({points:100})` after `({points:20})` silently kept
20); `shape` uses a `ceil` stride (399 rows at 200 points returned all
399); fact provenance (`id`/`name`/`op`/`unit`) wins over a fold body's
fields; `columnBytes` sums chunked columns instead of reporting 0 —
"free" to a byte budget; the nested JSON Schema can express
`PickedOutput`; CI's package-content check covers `@pond-ts/process`.

**The re-review round caught the fixes' own gaps**, which is the reason
to keep running it: `columnBytes` still undercounted — it priced the
logical length where core documents `_values` as possibly **oversized**
(a one-row column on a 1000-slot buffer retains 8,000 bytes, not 8),
and a chunked column's offset index and real bitmap bytes went
uncounted. The `budgetBytes` doc claimed datasets are only
author-added, which `runAsync` falsifies: it binds a graph per distinct
caller-supplied `SourceRef`. `maxSources` now caps registry-loaded
sources LRU (author datasets exempt), and `remove()` racing an
in-flight load wins — the landing load discards rather than
resurrects. And the fold-slot fix had not canonicalized defaults:
`shape()` vs `shape({points: 40})` split slots the fluent layer now
unifies (the plain builder cannot — no registry — so `normalize` labels
a computation with the first slot that names it, deterministically).

Still open from the audit, tracked where they already live: units in the
schema projection ([PND-PROCSCHEMA]), and the identity-vs-lifetime
policy question ([PND-PROCIDENT]) — the budget is now reachable
everywhere, but choosing a default for interactive hosts remains that
ticket's call.

---

## 2026-08 Tidal adoption friction: the two edges a real consumer found

Tidal moved its derive seam onto `@pond-ts/process@0.61.0` and filed
[`docs/notes/tidal-process-adoption-friction-2026-08.md`](../notes/tidal-process-adoption-friction-2026-08.md)
after the first adoption day — two items, both probe-verified against the
published dist, neither blocking. **Both shipped** (PR #667). Both are
the shape the audit above already named: _a validation that existed
somewhere adjacent_, and _a guarantee the consumer had to re-implement_.

**1. A raw string input naming an absent column was never checked.**
Reproduced exactly: bind `[time, x]`, run a plan whose op reads `'nope'`,
and the op's `run` executes with `ctx.inputs.input === 'nope'` and
`ctx.series` un-widened. Whatever it returns is appended under the spec's
id; `skipped` stays empty and `onError` never engages. An op that doesn't
defend its own inputs therefore produces a plausible column of garbage.

The sharpening the note didn't have: **`expandSlots` already rejects
exactly this, against exactly this column list** (it computes
`graph.series.schema.slice(1)` to catch a slot/column collision, and
checks input references against it in the same pass). So the slot request
form caught it and the nested `plan: [...]` form did not — the two forms
disagreed about what a valid plan was. `BoundGraph.compile` now runs the
check, throwing `UnknownColumnError` (its own class: a persisted plan
outliving a column is the one compile failure a consumer routinely
expects and wants to branch on). Placed **after** params/arity and
**before** the typed-unit check, whose answer for an absent column is
`'unitless'` — true, and the wrong problem.

Decisions inside the fix:

- **The key/time column is not accepted.** `series.column('time')` is
  `undefined` at runtime and rejected at the type level, so a plan naming
  it was already broken; `expandSlots` excludes it for the same reason.
- **Compile-time, not pull-time** — but on the **warm** path as well as
  the cold one. The first cut checked only on a cache miss and the plan
  recorded the gap as an accepted residual ("`setSource` may narrow the
  schema under a compiled node, which stays a pull failure"). **That was
  wrong twice over**, and the Codex review of #667 reproduced it: it is
  not a pull failure at all — the warm node recomputes against an
  un-widened series and emits the garbage column with `skipped: []`, so
  the original bug survived intact through the memo — and `setSource`
  replacing data under compiled nodes is a _supported_ lifecycle
  (`Host.add`, an async source refresh), not an exotic case. `compile`
  now checks before returning a cached node, and **forgets** the node
  when the check fails: leaving it in place meant `graph.get` still
  handed it to `run`'s selector pass, which pulled it and produced the
  column anyway. The lesson worth keeping: _a validation placed after a
  memo lookup is not a validation._
- **The whole spec closure, not one level.** The typed-unit pass resolves
  a nested input's unit before recursion reaches the nested spec, so a
  missing column under a **typed** parent surfaced as `UnitError` — "is
  'unitless'", true and the wrong problem, and missing the one class the
  consumer branches on (Codex, #667).

**2. `specId` validated params, so an invalid spec could not be named.**
Reproduced: `specId(registry, {op:'sma', params:{period:0}})` throws
`ParamError`. Identity was coupled to validity precisely where a consumer
needs identity most — the failure paths. Shipped as the note's own first
suggestion, `specId(registry, spec, { validate: false })`, with
`Registry.resolveParams` taking the same option so default-application
stays implemented once.

**The first cut of this was wrong, and both reviews caught it.** `esc`
is `String(v)`, which erases type — so `{period: '20'}` encoded exactly
as the legal `{period: 20}`, and the broken spec **named the working
node**. Strict mode never had that problem because `checkParam` rejects
the string before it is encoded; leniency removed the guard while the
encoding still assumed it. Since the id is the column name, the cache key
_and_ the provenance citation, that is a correctness bug — and a JSON or
form round trip turning a number into a string is the exact case the mode
exists for. Two measures, both confined to the unvalidated branch so no
valid id moves: the id is marked **`p1?:`** rather than `p1:` (so it can
never equal a valid id whatever its params say, and the mark rides _up_ a
chain), and within that branch params are encoded type-preservingly, keys
included — leniency carries an **undeclared** key through, and a key
spelled `a=1,b` would otherwise forge the encoding of two params.

The property that makes it safe, and is pinned by test: **a valid spec
has the same id under either mode**. Canonicalization is the same code
path and `checkParam` never coerces, so a consumer may key on the lenient
id and still hit the node `compile` mints — no second cache line. An
undeclared param is **carried, not dropped**: two differently-broken
specs must stay two ids, or one UI state keys onto both.

**3. `Skipped.code` — the item the round-trip found, which neither the
note nor the fix had.** Asking the consumer to check the shape before
opening the PR turned up the gap that would have made item 1's new error
class useless to them: **Tidal reads `RunResult.skipped`, not thrown
errors.** They run `onError: 'skip'`, and `Skipped` carried only
`{spec?, select?, reason}` — so `instanceof`, the discriminator the class
exists to provide, never reaches the caller who needs it, and the only
thing left to branch on is prose whose wording is not a contract. Their
UI genuinely distinguishes the two: a spec skipped for a missing column
is a dimmed-but-removable chip, a spec with bad persisted params is a
broken one offering removal.

So every `Skipped` now carries `code`, from a new `ProcessError.code`.
Two decisions inside it:

- **A literal per class, not `constructor.name`.** `ProcessError` already
  sets `name` from `new.target.name`, and a consumer's minifier may
  rename the class — leaving the discriminator as `'t'` in a production
  build, silently. A `static override readonly code = '…'` per subclass
  is one line and cannot be renamed. Every error class in the package
  declares one, so the field means something for every failure kind
  rather than only the new one.
- **Absent when the throw did not come from this package.** An op that
  blows up is not a plan-layer failure, and saying so by omission is
  more useful than inventing a code for it.
- **The throw policy raises the original error.** `fail` rebuilt it as a
  base `ProcessError` from its message, so `onError: 'throw'` — the
  default — erased the very class this work added, and the documented
  "`code` matches what a throw would have carried" was false in one
  direction (Codex, #667). It now rethrows the caught object.

**Considered and not done:**

- **A separate `specName()`.** Two names for one id, and the option is
  visible at the call site where the leniency matters. The consumer
  confirmed: they wrap identity in one `deriveId` facade, so there is a
  single call site to thread `{ validate: false }` through.
- **The same option on `explain()`.** It has the identical coupling — it
  resolves params too, so it throws on the same broken spec. Left alone
  as speculative, and the consumer confirmed no live need: rejected chips
  are labelled from the config's stored label, built at add-time, not
  from `explain()` at render time. One line away if that changes, and
  worth doing then for the symmetry (identity **and** description total,
  validity `compile`'s job).
- **Making `specId` total by default.** Tempting — `compile` still
  validates, so the throw is not load-bearing for correctness, and
  `normalize`'s slot pass would then fail per-spec into `skipped` rather
  than failing the whole request. Deferred as a behaviour change to a
  published function with no consumer asking for it; revisit if the
  per-spec attribution is wanted on its own merits.
- **Eagerly re-validating every node on `setSource`.** The check runs
  when a spec is next compiled — which `run` does for every plan entry,
  every request — rather than sweeping all nodes on each source swap. A
  caller holding a `Compiled` handle across a swap and pulling it
  directly still bypasses it; that handle is already documented as
  non-durable under a budget, and a sweep costs every swap to close a
  path nothing uses.

**What the review pass was worth.** Three of the five findings above are
review output, not authoring output, and two were **high severity**: the
id collision (Layer 2 _and_ Codex, independently) and the warm-node hole
(Codex alone), which was the original bug still live behind the fix that
claimed to close it. The other two — the throw policy erasing the class,
and `static override readonly code = '…'` inferring a literal type so a
consumer subclass fails TS2417 — were Codex alone. The pattern to keep:
**the author's own confidence was highest exactly where the defects
were**, since both high-severity findings sat inside claims the PR body
asserted as guarantees. Where a PR makes a non-collision or
always-checked claim, that claim is the thing to attack.

### The bump found three more (Tidal, on 0.62.0)

Tidal adopted `0.62.0` same-day (tidal PR #133) and probe-verified the
shipped guarantees — valid ids byte-identical, `corpusStudy` pre-check
deleted, `p1?:` adopted as their `isBrokenId`, `Skipped.code` closing
their "ghost spread" debt. Three items came back, all confirmed:

1. **Arity was not part of validity in either mode.** `{op:'sma',
params:{period:20}}` with no `inputs` named as `p1:sma(;period=20)` —
   a _valid_ id for a spec that cannot compile. Partly self-inflicted:
   the `?? []` added in #667 to make lenient mode survive a dropped key
   turned a `TypeError` into a clean valid-looking id, and its comment
   claimed strict mode "reaches `compile`'s arity check instead", which
   it does not — `compile` reads `spec.inputs.length` _before_ checking
   arity. Arity is decidable from the registry alone, so it belongs to
   what identity can judge: `ArityError`, raised by `Registry.checkArity`,
   used by both `specId` and `compile`.
2. **That spec then failed as a codeless raw `TypeError`** escaping the
   plan layer — and under the `Skipped.code` contract shipped one day
   earlier, an absent `code` means _op code threw_. So the field's first
   week included a case where it lied about which layer failed. Fixed by
   (1); the class of lesson is that **a contract about "who failed" is
   only as good as the layer's ability to fail deliberately.**
3. **The plan pass normalized the echoed spec.** `params: null` echoed as
   `params: {}`, whose recomputed id is the _defaulted spec's valid id_ —
   the same collision class the #667 reviews caught in `specId`,
   reintroduced through the echo, and unmarked. The selector pass echoed
   the original all along, so the two passes disagreed about what the
   caller sent. `Skipped.spec` is now verbatim, with `params` / `inputs`
   typed `unknown` — the honest type for an echo of arbitrary JSON, and a
   deliberate source break called out in the changelog.

Also closed while there: lenient `specId` was only total over well-typed
`Spec`s, and threw `TypeError` on `params: null`, `inputs: [null]`, and a
non-array `inputs` — shapes `run` itself survives. Totality that stops at
the type boundary is not totality, because **the reason to reach for
leniency is a persisted object that no longer fits the type.**

**The meta-observation, three rounds in.** Each round's fix introduced or
exposed the next round's defect in the same place: identity naming things
it should not. #667 fixed "invalid params get a valid id" and left "no
inputs gets a valid id"; the review fixed the collision in `specId` and
left the same collision in the `Skipped` echo. The invariant worth
stating once, rather than rediscovering: **anything that mints a `p1:`
id, or hands a consumer something they will mint one from, must have
judged everything decidable without data — op, params, arity, shape.**

**The process note.** Both items arrived as a filed friction doc, and
the two questions worth asking were about **shape**, not about whether
the pain was real — one confirmed the API form the consumer wanted
(options arg, not an alias), and the other surfaced `Skipped.code`, which
neither side had written down. The consumer also reports the compile-time
check lands where they needed it: their interim per-op guard comes out on
the release bump, keeping the ops' natural throws as cheap invariants.
Both fixes are exercised by Tidal's derive seam (TDL-PROCESS stage 1,
tidal PR #130) as soon as they ship.

---

## Tasks

### [PND-PROCIDENT] — Node identity and lifetime: content-addressed, or params-as-Ins?

_Supersedes an earlier "add an LRU eviction policy" framing, which
misdiagnosed the cause. Recorded here rather than silently rewritten,
because the wrong diagnosis is instructive._

**The original observation:** a user dragging a study's `period` through
20 positions left 20 permanently-cached nodes and +457 MB. **The wrong
conclusion:** the graph needs eviction.

**What review established.** That leak was not the graph. It was the plan
layer's global `specId -> node` map, in which every slider position is a
new id and nothing is ever dropped. The engine itself already localizes
caching to a node's products — `Outlet` holds its own `#value` /
`#version` and `produce()` bumps only on change (`src/port.ts`). There is
no global store in the engine to leak; the prototype added one.

**The real question is how identity is assigned**, and the two answers
have different lifetimes:

- **Content-addressed** (params are part of the id). Accumulates by
  design: a later question repeating an earlier one _should_ hit cache.
  Correct for the MCP shape, where questions pile up and overlap.
- **Params-as-Ins** (a param arrives through an inlet; changing it
  invalidates the node's Outs rather than minting a node). Bounded by the
  plan's shape rather than the history of values passed through. Correct
  for the interactive shape, where a superseded slider position is
  worthless.

Measured, 200-position sweep at 200k rows, one mode per process:

|                   | nodes | heap  | arrayBuffers | rss    |
| ----------------- | ----- | ----- | ------------ | ------ |
| content-addressed | 200   | 21 MB | 310 MB       | 452 MB |
| params-as-Ins     | 1     | 21 MB | 6 MB         | 234 MB |

~50× less buffer memory, and **flat in sweep length instead of linear**.

**The opposition dissolves — two modes of In.** Review proposed keeping
params as Ins _and_ letting a node hold an internal cache keyed by them,
bounded by a preallocated capacity rather than by history:

- a **value In** holds a value and drives downstream invalidation;
  superseded values are discarded;
- a **cache-key In** additionally keys a node-level cache, because
  repeats are expected, and is evicted under a budget.

That gives the MCP shape its repeat hits and the interactive shape its
bounded memory, without choosing. Measured on a repeat-heavy access
pattern (120 accesses over 7 distinct periods, 200k rows):

| mode                 | time  | computes | hits | evictions |
| -------------------- | ----- | -------- | ---- | --------- |
| value In only        | 57 ms | 98       | 0    | 0         |
| cache-key In (cap 8) | 4 ms  | 7        | 91   | 0         |
| cache-key In (cap 3) | 30 ms | 56       | 42   | 53        |

**14.3× when capacity covers the working set**, and the capacity-3 row is
the warning: undersized, it thrashes back to 1.9×.

A cache hit does **not** cut the downstream cascade, and should not —
going back to `period=20` genuinely changes what a consumer must see, so
rerunning is correct. What the cache saves is the study recompute, which
is the expensive half.

So a plan with `sma(20)` and `sma(50)` has two entries and two nodes
either way, while a slider passing through 30 values has one node and at
most `capacity` cached results.

**Measurement trap, for whoever picks this up:** `Float64Array` backing
stores are not in `heapUsed`. Reading heap alone reported 21 MB for both
modes and hid a 300 MB difference. Use `arrayBuffers` / `rss`, one
configuration per process. This gets sharper under [PND-PROCCOL].

**Decided for the conversational shape, by watching (M5).** A four-turn
refinement against a real model, 150k bars, one long-lived host
(`apps/process-demo/scripts/refinement-run.mjs`):

| turn                       | plan       | node                   | total     |
| -------------------------- | ---------- | ---------------------- | --------- |
| "a 50-bar moving average…" | `sma(50)`  | **computed** 64.729 ms | 75.071 ms |
| "smoother"                 | `ema(50)`  | **computed** 16.001 ms | 21.225 ms |
| "try 200 instead"          | `ema(200)` | **computed** 17.999 ms | 25.892 ms |
| "back to how it was"       | `sma(50)`  | **cached** 0.004 ms    | 2.811 ms  |

**27× end to end on the return trip, and the node itself is a straight
cache hit.** That is the whole argument for content-addressing in one
run: `sma(50)` was never invalidated by the detour through `ema(200)` —
it was simply not asked for — so coming back is free. Under
params-as-Ins the same conversation is one node whose param changed
twice, and the fourth turn recomputes.

And the bill is visible in the same run: **three nodes resident
afterwards**, one per distinct spec the conversation passed through.
Nothing evicts the detour. So the conversational shape wants
content-addressing _and_ [PND-PROCCACHE]'s engine-wide budget; it does
not want params-as-Ins.

The interactive-slider shape still wants the opposite, which is what the
two-modes-of-In proposal above is for. M5 does not overturn that — it
establishes that the two shapes are genuinely different, with a measured
case for each.

**Done when:** identity and node lifetime are a stated, tested policy, and
a 200-position sweep at 1M rows holds steady-state memory under whichever
policy the interactive consumer gets.

---

### [PND-PROCCACHE] — Op-level result cache under an engine-wide budget

Falls out of [PND-PROCIDENT]'s two modes of In. An op that expects repeat
values on a param should memoize on it — but **where the budget lives is
not the op's call.**

Measured, 20 nodes each holding 5 entries of a 200k-row result:

| policy      | entries | arrayBuffers |
| ----------- | ------- | ------------ |
| per-op cap  | 100     | 157 MB       |
| engine-wide | 10      | 35 MB        |

A per-op capacity is a per-op promise; nothing supervises the total, so
memory scales with node count. The split that works:

- **The decision to cache is per-op.** Only the op knows what is
  expensive and which Ins genuinely key the result (a `period` does, a
  display flag does not).
- **The capacity is engine-wide.** One LRU shared across nodes, so the
  process has a bound rather than a sum of promises.

**Shape:** declare it on the port — `port({ cacheKey: true })` — plus a
graph-level budget, and have the engine build the key and consult the LRU
around `compute`. That keeps every op from hand-rolling the same cache,
and each hand-rolled one is a place to leak. Prototype in
`rfc543-op-cache.mjs` (`withOpCache` + `CacheBudget`) is ~40 lines and
sized the numbers above.

**Closed: bytes.** [PND-PROCCOL] landed and made `columnBytes` reportable
over node values, so the meaningful unit is available. Entries were never
the unit anyone has a limit in — one node over 1M rows outweighs fifty
over 5,000.

**Shipped as** `bind(series, { registry, budgetBytes })`, LRU, enforced
after each `run`, with `retainedBytes` / `evictions` / `enforceBudget()`
to observe it. 60 distinct params × 200k rows: **147 → 26 MB rss**, 60
nodes → 7, repeats still hitting with no eviction churn.

**What was not built, deliberately:** the per-op `port({ cacheKey: true })`
declaration. `specId` is content-addressed over op, params and inputs, so
the same question already hits the same node — a per-op key would be a
second key beside a correct one. Only the capacity half was missing.

**One constraint the prototype did not have:** eviction skips any node
whose consumer still holds its outlet. Dropping such a node frees nothing
(the consumer holds the reference) and forces a recompile on the next
pull, so LRU order alone is not a safe eviction order in a DAG.

**Done when:** an op opts in by declaration, the budget is graph-level and
configurable, and a repeat-heavy sweep holds steady-state memory while
still hitting cache.

---

### [PND-PROCSEL] — Selective Out invalidation: document it, and give ops the hook

**Already works on the engine as it stands**, which was not expected and
should be written down before someone "fixes" it away.

A node may decide, per-Out, what a change touched. Worked example: a
bollinger-shaped node where `middle` depends only on `period`, and
`upper`/`lower` on `period` + `stdDev`. Changing `stdDev` alone:

    middle version 1 -> 1   (unchanged — its consumer did not rerun)
    upper  version 1 -> 2   (changed — its consumer reran)

The mechanism is that the op returns the **same array instance** for
`middle` when `period` did not move, so `produce()`'s `Object.is` check
declines the version bump and everything downstream of that Out skips.

**This sharpens the RFC's v3 correction.** "The version-stamp cutoff
cannot fire" holds for whole-series values compared by identity. Per-Out,
with a cooperating op, the cutoff **is** the mechanism that expresses
selective invalidation — so it should be described that way rather than
written off at this layer.

**Shape:** the registry should let an op declare which params each output
depends on, so the plan layer can do this for the corpus instead of every
op hand-rolling an instance-reuse cache. `outputs: [{ id: 'Middle',
dependsOn: ['period'] }, …]` is enough to generate it. Composes with
[PND-PROCJOIN]'s per-column dirty, which is the same idea one level up.

**Done when:** the corpus's multi-output studies (bollinger, envelope)
invalidate per-output, driven by declaration rather than by hand.

**Outcome so far (checked 2026-11-13).** The hook shipped with the plan
layer: `OutputDef.dependsOn` (`plan/types.ts`) names the params an output
reads, `define` refuses a `dependsOn` that names an unknown param (#575),
and `website/docs/process/registry.mdx` documents it, which covers the
"document it" half. Not done: nothing declares it outside the tests. The
finance bridge (`studyOps()` in `@pond-ts/financial/process`) registers
`bollinger`, `envelope` and the other multi-output studies without
`dependsOn`, so a param edit there still re-versions every output. That is
what PLAN.md's entry now holds.

---

### [PND-PROCCOL] — Node values are columns, not JS arrays

**Partly landed.** `packColumn` / `columnBytes` / `appendColumn` ship in
`src/column.ts` with 11 tests. What remains is the plan layer using them,
which waits on [PND-PROCSUB].

An op computes a study by calling the corpus, which returns a
`TimeSeries` whose new column is already packed. The naive adapter
unpacks that into a boxed `Array<number | undefined>` as the node value.
Keeping the `Column` instead avoids the unpack.

Measured on **real study output** — 20 SMAs over 500k rows, one mode per
process. This supersedes an earlier synthetic figure (160 MB vs 3 MB
heap) which overstated the effect:

|              | heapUsed | arrayBuffers | rss    |
| ------------ | -------- | ------------ | ------ |
| boxed arrays | 271 MB   | 39 MB        | 466 MB |
| columns      | 42 MB    | 93 MB        | 353 MB |

**6.5× less GC-managed heap** (which is what becomes pause time) and
**1.3× smaller overall** — the bytes move to `arrayBuffers` rather than
vanishing. Both framings matter; neither alone is honest.

**A read-speed claim in the original ticket was wrong.** It asserted the
boxed form "re-boxes on every later scan". Measured, folding a max over
500k cells:

    max over boxed array        0.91 ms
    max over column.scan        4.27 ms
    max over buffer + bitmap    0.96 ms

The representation is **not** faster to read — a direct buffer walk only
reaches parity with the boxed array. And `Column.scan()` is **4.7×
slower than either**, because it takes a callback per cell. So the case
for columns here is memory and sizeability, not read throughput, and any
reduction on the hot path should walk `toFloat64Array()` plus the
validity bits rather than call `scan`. Worth carrying to core, whose
design principles recommend `scan` as the columnar read path.

**Why it is still a force multiplier.** A boxed array has no knowable
retained size, so a bytes-bounded cache ([PND-PROCCACHE]) cannot exist
over it; `columnBytes` reported 77 MB across the 20 values above. And
preallocated packed buffers are what lift the ranged-recompute ceiling
([PND-PROCRANGE], where reallocation was 99% of residual per-tick cost).

**A third argument, which only appears once execution crosses a thread.**
If the graph lives in a worker ([PND-DEMOM1]), every answer is
marshalled. 500k values: **48.6 ms** boxed, **0.8 ms** as a
structured-cloned `Float64Array`, **0.5 ms** transferred — 63× and 99×.
A boxed array is cloned element by element and re-boxed on arrival; a
packed column is one buffer, and a transferred one changes owner without
a copy. At 48.6 ms per answer the worker topology would spend more time
marshalling than computing, so **that topology cannot ship without this
ticket**.

**Core gap found while building this.** `withColumn` takes values, not a
column, and rejects non-finite cells — so a **gapless** column
round-trips through `toFloat64Array()` with no boxing, but a column with
a warm-up gap must be boxed on the way back in. Core appends columns
directly (`withColumnAppended`) but does not expose it. Until it does,
`appendColumn` pays one boxing pass for gapped columns, which is most
studies — another reason assembly should be requested rather than assumed
([PND-PROCTERM]). Also note `createValidityBitmap` is internal;
`ValidityBitmap` is a structural interface, so `packColumn` implements it
outside core rather than reaching in.

**The remainder, decided in M3.** The demo plan framed the last open
question as a fork — an assembled `TimeSeries` versus per-column arrays
into a chart layer. **It is not a fork, and the framing was wrong.**

`@pond-ts/charts` already traverses columnar: the key axis is a zero-copy
`subarray` over the key buffer (`charts/src/data.ts:244`), values land in
a `Float64Array`, d3-shape passes typed arrays through untouched, and no
per-row object is allocated anywhere on the render path. The layers'
`series` + `column` signature was never the problem.

What was wrong was assembling on the **producer** side. A `TimeSeries`
cannot cross a wire, so a server that builds one has done work its
consumer can never use. The answer is that **columns are the wire shape
and the assembled series is the in-process convenience**:

- `run({ assemble: false })` skips `appendColumn` entirely;
- `RunResult.columns` hands back the resolved columns by name;
- the consumer calls `TimeSeries.fromColumns`, which **adopts a
  `Float64Array` zero-copy** and reads NaN as a gap — so reassembly on
  the far side costs nothing.

Measured (`scripts/demo-m3-render-path.mjs`), per column:

| rows | `appendColumn` gapless | `appendColumn` gapped | charts' `read(i)` walk |
| ---- | ---------------------- | --------------------- | ---------------------- |
| 150k | 1.16 ms                | 2.38 ms               | 0.73 ms                |
| 1M   | 7.64 ms                | 22.44 ms              | 5.24 ms                |

**2.9× for the gapped path at 1M, and every rolling study is gapped** —
the boxing fallback is the common case, not the edge, and it exists only
because core's `withColumn` takes values rather than a column. Exposing
`withColumnAppended` would remove it; until then `assemble: false` avoids
it altogether for a wire consumer.

**What actually dominates is transport, and that is the new finding.** A
bollinger plus an RSI at 150k rows is 5.72 MB of buffers — ~7.6 MB once
base64'd into JSON — against 5 ms to encode and ~0 ms to resolve warm.
Drawing costs transport, not compute. And it is **forced by charts
decimating client-side**: the layer needs the whole column to choose which
pixels survive, so the whole column has to arrive.

That is a second, independent argument for the worker topology, parallel
to the one already recorded here: the same buffers _transfer_ in 0.5 ms
with no copy. Over HTTP they are 7.6 MB of base64 per redraw. The
alternative for a server topology is decimating server-side to viewport
resolution, which is a real option ([PND-PROCTERM]'s `shape` reduction is
the token-metered version of it) but changes who owns the zoom.

**Core gap, seen from a second direction.** `toFloat64Array()` writes `0`
for a missing cell, so a producer cannot use the bulk reader for a gapped
column _even in Node_ — a warm-up would draw as a plunge to zero rather
than as absent. The `missing` option charts F-2 asks for is needed by
anything that materializes a column, not just charts.

**Done when:** the plan layer's node values are columns, and no
`Array`-of-`undefined` sits on a hot path.

---

### [PND-PROCTERM] — Assemble only when asked; facts and plots read node values

The terminal currently rebuilds a `TimeSeries` so a reduction has a
column to read. That is pure overhead for both real consumers, and two
independent workloads say so:

- **MCP / agent**, 60 questions at 1M rows:

  |                           | total   | median    |
  | ------------------------- | ------- | --------- |
  | assemble, then reduce     | 9539 ms | 67.245 ms |
  | reduce off cached values  | 184 ms  | 3.260 ms  |
  | + memoize by node version | 22 ms   | 0.004 ms  |

  **52× from skipping assembly, 441× with fact memoization.** Answers
  verified identical across all three paths.

- **Interactive UI**, per slider tick at 500k rows: arrays-out median
  48.1 ms / p95 179 ms, versus assembled 51.6 ms / p95 375 ms.

**The fact-cache key is `node.out.value.version`,** and it invalidates
correctly on data change (asserted). This is worth stating precisely
because the RFC's v3 correction is right that the version-stamp _cutoff_
cannot fire for series values — but the version is still an ideal
_validity token_ for anything derived from that node. Different job, same
mechanism. A fold can emulate it with a hand-maintained generation
counter; the graph derives it, and hand-maintained invalidation is the
class of bookkeeping that produced both cache bugs found in v1.

**Shape:** `select` entries resolve against node values directly.
Assembly into one `TimeSeries` becomes an explicit request
(`columns: true`), and A.3's "every resolved column appended" contract
holds only for that path.

**Sharp edge already found:** "needed" is not the same as "selected with
`columns: true`". A reduction reads a column, so its spec must be
resolved too, and `crossings`'s `against` names a second one. An earlier
prototype assembled only the column-selectors and produced a fact with
_no value_ rather than an error — silent, which is worse than a throw.
The terminal must compute the closure of every id any selector mentions.

**Done when:** a facts-only request touches no `TimeSeries` construction,
and a mixed request assembles exactly the closure it needs.

---

### [PND-PROCJOIN] — Join as a node; alignment policy in the id

"One graph per binding" is right for independent plans and has one
specific failure: **it cannot hold a spec whose inputs come from two
sources.** Spread, ratio, beta-vs-benchmark are ordinary finance, not a
corner. Under separate graphs the combination has nowhere to live, so the
consumer does it by hand — and that hand-rolled version has no `specId`,
no cache, no `explain`, no units. Exactly the glue the RFC exists to
delete.

Worse, the obvious hand-roll is **wrong**: two instruments do not share a
time base (halts, holidays, venues). With MSFT missing two sessions,
`AAPL[5]` is 2026-01-10 while `MSFT[5]` is 2026-01-11, so index-wise
combination silently pairs different dates and returns plausible numbers.

**Two findings that shape the design:**

1. **No engine change is needed for multi-source.** `Graph` is a
   read-only view with no per-graph boundary, so nodes already connect
   across bindings; `Graph.from` discovered all 6 nodes spanning two
   sources. Multi-source is a plan-layer decision — `bind({ AAPL: …,
MSFT: … })` with `SOURCE:column` refs, which keeps `specId`
   content-addressed and gives the cross-source spec a real identity:
   `p1:ratio(AAPL:close+MSFT:close;how=inner,period=3)`.
2. **Alignment is semantic and must be a parameter in the id**, because
   it changes the answer: inner join left 4 undefined, as-of left 2. A
   library that picks a default silently picks wrong for someone.

Making the join a **node** (n series in, one aligned column set out) means
alignment happens once, is cached, has an id, and appears in `explain` —
instead of every 2-input op re-implementing it. Per-column dirty then
falls out: a tick in B recomputed `sma(B)` and the ratio and left
`sma(A)` untouched, though both read the same join node.

**Trap for the implementer:** `toRows()` boxes each key as a `Time`
object, so a `Map` keyed on it never matches and a join silently yields
all-`undefined`. Use `keyColumn()`, which yields raw numbers and is the
columnar path regardless.

**Done when:** a cross-source spec resolves, caches, and explains like any
other, with the join policy visible in its id.

**Outcome (shipped, wave "Path to 1.0").** `bind({ KEY: series, … },
{ registry, join })` — n source nodes feed **one join node** (a real
`derive`, so it memoizes and `Graph.from` finds it), which emits one aligned
series with `KEY:column` columns. Everything above it is the ordinary
single-series `BoundGraph`, which is why no op, fold, `run` or slot code
changed. Decisions, with the reasoning:

- **The policy lives on the binding, and its id is the join's id**
  (`p1:join(AAPL+MSFT;how=inner)`, `graph.join.id`), not inside every spec
  id. The aligned row base is a property of the binding, not of one spec —
  under inner, even `sma(AAPL:close)` changes when MSFT gains a session —
  and spec ids were already scoped to their binding. Folding the policy into
  each spec id would have suggested two policies could coexist in one
  graph, which would need two row bases. The prototype's
  `ratio(…;how=inner)` sketch was rejected for that reason.
- **No default policy.** `inner` or `asof` + an explicit `base`; omitting
  either throws. A defaulted `base` (first record key) was rejected for the
  same reason as a defaulted `how`.
- **Inner rejects a repeated timestamp** rather than picking a partner.
  As-of is row-wise (pandas `merge_asof`): the latest row at or before the
  base key, missing before a source's first row.
- **Per-source invalidation (Tidal's ask)** without an engine change: the
  join stamps each source when its aligned columns moved (its own data, or
  the shared key base), and a node whose raw-input stamps and nested inputs
  are all unchanged hands back its previous output objects, which the
  outlets' `Object.is` sees as no change. Measured (`scripts/perf-join.mjs`,
  2 legs × 5 SMAs, 100k rows, compare-leg tick): joined inner 22.3 ms vs the
  hand-joined single-binding workaround 31.9 ms; as-of 17.5 vs 31.8. The
  join alone re-aligns in 6.2 ms (O(Σ rows) pointer walk + gather; the key
  read is zero-copy off `TimeKeyColumn.begin`).
- **Binding keys are host names** (`primary`, `compare`), never data
  identities — Tidal's §6 holds as long as callers keep it that way.

**Not done, deliberately:** `setSourceFrom` on a joined binding throws
(a source row is not an aligned row; translating the claim is its own
ticket). `Host`/`Envelope.from` does not accept a joined binding yet — the
array-`from` widening the host comment anticipates is the next step. The
multi-input **unit rule** Tidal raised (§2: `'inherit'` reads input 0, so
`diff` of mismatched units silently carries one) is untouched and wants its
own ticket.

**Follow-up (2026-11-29): `keepNames`.** A consumer moving an existing
chart onto the join found that qualifying *every* source renames the
columns its saved specs already read (`close` → `price:close`). The join
now takes `keepNames: KEY`: that source's columns keep their own names,
the others are still `KEY:column`. Decisions:

- **In the id.** It changes the column names every spec above the join
  reads, so two bindings that differ only in it must not share an id:
  `p1:join(MSFT+price;base=price,how=asof,keepNames=price)`.
- **One source only.** Two plain-named sources would collide on any shared
  column name (`close`), which is the case the qualifying exists for.
- **A kept name may not contain `:` or be `time`**, so it can never equal
  another source's qualified name or the key. Refused at bind, not
  resolved by a rule.
- **Per-source invalidation follows the name.** A plain column's stamp is
  the kept source's (`#stampOf`), so a tick in the other leg leaves specs
  on kept columns warm, and a tick in the kept leg reaches them; the test
  for the second fails without that change.
- **Not taken:** a general rename map (`{ price: { close: 'close' } }`).
  One source kept is the whole ask, and a map would need its own collision
  rules.

---

### [PND-PROCHIST] — `requiredHistory(plan)`

The hot leading edge is the design's worst performance cliff: an 8-study
stack over 500k rows costs **765 ms/tick**, saturating at ~1.3 ticks/sec.
The same stack over a 5,000-row tail runs at **5.4 ms/tick**.

The RFC frames the window as the consumer's call. It should not be a
guess: **the registry knows every op's lookback, so the minimum safe tail
is derivable.** For the measured stack the plan maximum is 200 bars, so
`display range + 200` is provably sufficient.

**Shape:** fold lookbacks over the spec tree, taking the max across the
plan and summing along nesting. IIR ops (`ema`) have no exact finite
warm-up; 4× period is the usual engineering answer and should be declared
per-op rather than assumed by the folder.

**Done when:** `requiredHistory(plan)` returns a bar count a consumer can
slice against, with per-op lookback declared in the registry.

---

### [PND-PROCRANGE] — Dirty per range, and per column

The largest available win, and the one that makes the graph categorically
better than a fold plus a memo. A source records _which rows_ changed; a
node declares its lookback, so an upstream dirty range `[a,b)` becomes
`[a-lookback, b)` here and only that slice recomputes.

Measured, 500k rows, 5 studies, 20 ticks:

|                 | median         |
| --------------- | -------------- |
| full recompute  | 319.5 ms/tick  |
| dirty-per-range | 12.485 ms/tick |

**26×, identical results**, cells recomputed 52,501,050 → 2,507,700.
Verified on a 2-deep chain (sma-of-sma, 25 appends) against a
from-scratch pass.

**The ceiling is far higher than 26×.** Most of the residual 12.5 ms was
the prototype reallocating its output array as length grew; with
preallocated capacity buffers the same five studies run at **0.044
ms/tick**, i.e. ~7000× — which is why [PND-PROCCOL] should land first.

**Locality must be a declared per-op property.** A windowed op (`sma20`)
costs 0.286 ms/tick; a global one (`percentileRank` over all history)
costs 773 ms/tick because its lookback is genuinely `Infinity`. That is
the correct default: an op that declines to declare a lookback gets a
full pass and simply no speedup, never a wrong answer.

**Cost, stated plainly:** the engine's `markDirty()` carries no payload
today, and a node's `compute` is a pure function of its inputs rather
than an incremental update over its previous output. The second is the
deeper change — it makes nodes accumulators rather than views, which is a
real shift in the contract and should be weighed against pond's
"transforms are views or accumulators" principle rather than slipped in.

**Blocked by [PND-PROCKERN].**

**Outcome (shipped, #571 then #573).** The mechanism shipped first
(`graph.setSourceFrom(series, changedFrom)` plus an opt-in `OpDef.runRange`
that receives the previous output as an argument): 209 → 55 ms/tick, 4×,
bit-identical to a from-scratch pass. The rest of the projected win came
from the capacity-buffer contract the PLAN.md entry still asked for:
`ctx.out` (#573) hands an op a buffer that already holds the rows it keeps,
values and validity both, so the op writes only `[from, to)`;
`prepareRange` / `sealRange` / `RangeOutput` are on the package surface.
500k rows × 5 studies: **209 → 6.5 ms/tick (32×)**, bit-identical every
tick, past the 26× this section projected. Why it is a contract and not a
convention: copying the prefix as a typed-array block got 13× and 1,875
wrong cells, because packed storage then held `0` at a missing cell (since
[PND-NANREP] a gap is `NaN` in the buffer, but the contract stands).
Review fixes in the same PR: an unviewable prefix falls back to a full run
instead of sealing `[0, from)` as missing; a multi-output op that leaves an
output unwritten is a `ProcessError`; `ctx.out` is lazy. Detail in the
CHANGELOG entry and the #573 commit. The PLAN.md entry was removed on
2026-11-13; it still listed the contract as remaining.

---

### [PND-PROCKERN] — A ranged entry point for the financial kernels

Gating dependency for [PND-PROCRANGE]. The kernels are whole-series —
`rollingValues(series, column, reducer, period)`,
`emaValues(series, column, period)` — with no range parameter, so **no
existing op can fill a slice** and none of the ranged speedup is
reachable through the corpus.

**Shape:** a range-aware kernel entry (`rollingValuesInto(out, src,
reducer, period, lo, hi)` or similar) that writes into a caller-owned
buffer. Lands in `@pond-ts/financial`, not here, and is worth doing on
its own merits — it removes a full-array allocation per study call.

**Done when:** at least one corpus study can recompute `[lo, hi)` and
match a from-scratch pass exactly.

---

### [PND-PROCREG] — Plan rehydration across processes

Ids round-trip as strings; a compiled node graph does not. For the
tool-server shape this is fine (plans arrive as specs and compile per
request). For persisted saved views it means recompiling from the stored
plan, which is cheap but should be stated rather than discovered.

Deliberately **not** a `Graph.toJSON`/`fromJSON` pair: half a
serialization format is worse than none. If it lands, the shape is a
`kind` → factory registry plus per-node config in the dump.

**Verified already:** a plan parsed from a JSON string resolves; ids are
stable across param key order and a stringify/parse cycle; an omitted
param collides with its explicit default. Those last two are load-bearing
and should be **requirements, not accidents** — a persisted saved view and
a freshly composed request must land on the same cache entry, which means
`specId` canonicalizes post-defaults with sorted keys.

**Confirmed in an app (M2).** `apps/process-demo` posts a JSON envelope to
a process that never saw the composer, and the plan compiles against a
graph the request did not build. Nothing here needed adding — which is the
result. The remaining half of "plans as data across a boundary" is whether
the _schema_ travels as well as the plan does: see [PND-PROCSCHEMA].

---

### [PND-PROCSCHEMA] — The schema projection is the agent's contract

`registry.toJsonSchema()` is what a caller composes against. If it is
under-specified the caller needs prose hand-holding, and the registry has
failed at its fourth job. M2 put a model-shaped caller in front of it —
the tool schema is the projection, nothing more — and turned up three
things, two already fixed.

**1. `$ref` is root-relative, so the projection was not embeddable.**
`landed` — `toJsonSchema({ base })`. The recursion that makes nesting
expressible (`#/items`, so an input may be a column name _or_ another
spec) resolves against the **document root**. Dropping the projection into
a tool's `input_schema` under `properties.process` left `#/items` pointing
at nothing, and nothing complains: JSON Schema does not require a `$ref`
to resolve, so the failure is silent and shows up as a caller that cannot
express nesting. `base` names the pointer the subschema will live at, and
`$schema` is now emitted only at the root. The demo's own request schema
`$ref`s a _second_ time into `#/properties/process/items` so a selector
names a spec inline, which is the same recursion paying off twice.

**2. The projection does not carry units — in either direction.** Not the
unit an output produces, and not the unit an input _demands_. So a caller
reading only the schema cannot know that `annualise` refuses a raw price,
and will emit a plan that fails the typed-input check. The demo works
around it by rendering `describe()` as a table in the prompt, which is
exactly the "prose hand-holding" this ticket exists to detect. **Open
question, and the real decision:** projecting units into JSON Schema means
either a `description` string per property (advisory, unvalidated, but
free) or a discriminated encoding a validator could enforce (expensive,
and JSON Schema is a projection, not the authority). The measured cost of
_not_ doing it is one skipped spec and one retry, and the reason it
produces is good — see 3.

**3. The reasons are self-correctable; the cascade is noise.** Three
deliberate errors in one plan came back as three distinct entries, each
naming both sides:

```
annualise needs a 'variance' input for 'source', but 'px' is 'USD'
sma.period=1 is below minimum 2
unknown op 'hullMA' — have 'sma', 'ema', 'delta', 'roc', 'rsi', 'stddev', …
```

`unknown op` listing the alternatives is the one that matters most and was
already right. The wart: when a _selector_ names a spec that failed to
compile, the caller gets a second entry — `'p1:annualise(px;…)' is not in
this plan` — for one mistake. It is accurate, and it may still mislead a
caller into fixing two things. Deferred rather than changed mid-milestone;
the fix, if it lands, is to mark the second entry as a consequence of the
first rather than to suppress it.

Also landed alongside, both found by having a UI render the response:

- **`explain` covered only the plan's top level**, while `nodes` covers
  the whole closure — so a nested node's badge rendered a raw id. Now
  populated for every id in `nodes`. M4's pipeline labels read the same
  map, so this would have surfaced there anyway, later.
- **`skipped.spec` dropped `inputs`.** A plan may hold two specs of the
  same op; `{op, params}` alone does not say which one to fix.

### Answered (M5): yes for nesting, after three tries at the recursion

Run against a real model with a real key. **The projection is sufficient
for the thing it was built for**: given the schema and nothing teaching it
a nesting concept, the caller composed `ema(sma(px))` unaided, and later
`annualise(variance(roc(px)))`. The recursive `$ref` does its job.

Getting that recursion to _travel_ took three shapes, and only the third
works:

| ref                           | outcome                                          |
| ----------------------------- | ------------------------------------------------ |
| `#/items`                     | dangles once nested — silently (M2)              |
| `#/properties/process/items`  | passes local validators, **API rejects it** (M5) |
| `#/$defs/spec` + hoisted defs | travels                                          |

The middle row is the instructive one: _"reference can only point to
definitions defined at the top level of the schema."_ So `base` was the
wrong idea and is gone; `toJsonSchema({ defs })` emits the definition and
the caller lifts `$defs` to its own root.

**Three portability rules, none caught by a client-side validator.** Each
came back as a 400 from a live call, and each had passed the SDK's own
`toStrictJsonSchema` locally (`scripts/strict-schema-probe.mts` records
that probe):

- unions must be `anyOf`, not `oneOf` (_"'oneOf' is not permitted"_);
- a `const` must carry its `type` (_"schema must have a 'type' key"_);
- a `$ref` must point at a top-level definition.

**Optionality is where the projection and strict mode genuinely
disagree.** Strict structured outputs require every declared property to
be listed in `required`; the registry's defaults live in _optionality_
("params you omit take their declared defaults"). The resolution is the
one strict mode intends — every param **required and nullable**, `null`
meaning "use the default" — so the default survives as a value the caller
can name rather than a property it can leave out. Handled in the adapter
rather than the projection, because the projection is not strict-mode's
to shape.

**Two prose rules the schema could not express, and the caller broke
both.** This is the finding that generalizes:

- _"every spec you name in `select` must also appear in `process`"_ — it
  selected a `zscore` it had not listed, and got a skip instead of an
  answer;
- _`columns` and `reduce` are exclusive_ — it asked for both, and the
  reduction was silently dropped, so a question got no fact rather than
  an error.

Both are now **fixed in code rather than documented in prose**: an inline
spec resolves whether or not the plan also lists it, and a selector asking
for both gets both. A constraint a schema cannot express will be
violated; the answer is to remove the constraint, not to write it down.

**Still open:** units. The projection carries none, in either direction,
so the demo still renders `describe()` as a table in the prompt. Nothing
in M5 forced a decision, so it stays as recorded above.

**Done when:** a caller composes a plan with at least one nested spec from
the projection alone, with no unit table in the prompt — or the decision is
recorded that units stay out of the projection and belong in `describe()`.

---

### [PND-PROCSLOT] — Caller-assigned slots: separate topology from value

**The observation, from reading a composed plan:** params are part of a
node's id, but they do not change the topology. Move a `period` from 20 to
50 and the plan is structurally identical — same ops, same edges, same
shape — yet every id downstream of the change is different. The format is
using **one identity for two jobs**.

This is [PND-PROCIDENT] restated as a _format_ question rather than an
engine one, which is the more useful framing: the conflation originates in
how a plan is written, not in how the graph stores things.

**Two identities, and they want to be separate:**

|           | Example                               | Stable under a param edit? | Job                              |
| --------- | ------------------------------------- | -------------------------- | -------------------------------- |
| **Slot**  | `bb`                                  | yes                        | names a position in the topology |
| **Value** | `p1:bollinger(px;period=20,stdDev=2)` | no                         | keys the cache                   |

Today only the second exists, and it does both jobs.

**What slots fix, concretely.**

- **`on` stops restating whole specs.** A selector on a three-deep chain
  currently repeats the entire nested structure, and twice over if it wants
  both a column and a fact. `{ "on": "bb" }` replaces it.
- **Refinement becomes a patch.** "Make it 50" is
  `nodes.bb.params.period = 50` rather than a regenerated plan — a diff
  that can be validated against what is already resolved, and far cheaper
  for a model to emit.
- **Sharing becomes declared rather than coincidental.** Two identical
  inline specs dedupe today _because their hashes collide_. That works, but
  it is emergent; `["sma1", "sma1"]` states it.
- **The pipeline view stops re-laying-out on a param change.** Same slots →
  same dagre layout → the badge flips amber and nothing moves. That is a
  far better rendering of "only this recomputed" than the whole graph
  jumping, and M4's view currently does the jumping.
- **Named outputs make a response directly consumable.** Facts come back
  keyed `p1:bollinger(px;period=20,stdDev=2)Upper`, so a requester parses
  an id to find what it asked for. Naming the surfaced outputs removes
  that step — and maps exactly onto the consumer: a Tidal **card** is a
  named output, and on a data refresh it keeps its identity and updates in
  place instead of being re-keyed.

**What must not break.** Content addressing is what makes the cache work
_across_ requests, sessions and callers: a saved view composed months ago
and a freshly composed one land on the same node because the id is
derived, not assigned. Slots are session-local — one caller's `bb` means
nothing to another's.

M5 measured what that is worth. "Back to how it was" returned in
**2.811 ms against 75.071 ms cold**, and only because the original node was
still resident under its content-addressed id. If slots _replaced_ content
addressing, that return would recompute.

So: **slots are an alias layer; `specId` stays the cache key.** Both
belong in the response, so a consumer can key its UI on the slot and its
cache reasoning on the id.

**Proposed shape:**

```jsonc
{
  "from": "ACME_5m",
  "as": "bands_and_stretch",
  "nodes": {
    "bb": { "op": "bollinger", "params": { "period": 20 }, "in": ["px"] },
    "z": { "op": "zscore", "params": { "period": 20 }, "in": ["px"] },
  },
  "outputs": {
    "upper_band": { "on": "bb", "output": "Upper", "reduce": "last" },
    "stretch": { "on": "z", "reduce": "percentileRank" },
    "band_series": { "on": "bb", "columns": true },
  },
}
```

`as` names the request; `outputs` names its parts.

**Decision — connections live on the node, not in a separate `edges`
list.** A separate edge list can express graphs the ops cannot accept
(wrong input count, edges to nowhere), so it has to be validated against
the node definitions anyway; arity is a per-op property and belongs where
it can be checked once. The case for a standalone edge list is a **full
node editor**, where a user drags connections independently of nodes —
and the consumer does not want one. Tidal adds studies onto raw metrics
and adds cards over facts; it does not rewire a DAG by hand. Revisit only
if that changes.

**Open — how an input reference is disambiguated.** An input string is a
source column name today. With slots it could be either, and a slot named
`px` would shadow the column. Cheapest resolution is to reject slot ids
that collide with a bound source's column names at compile time, with a
reason naming both sides. A sigil (`"@bb"`) also works but introduces
syntax to a format that currently has none. Prefer the validation.

**Migration.** Additive: `nodes` + `outputs` alongside the existing
`process` + `select`, with the old form retained until the composer and
the demo have moved. `specId` and the whole resolution path are unchanged
— this is a naming layer over them, not a replacement.

**Done when:** a plan authored with slots resolves to the same node ids as
the equivalent nested plan; a param edit changes an id but not a slot; the
response reports both; and a follow-up expressed as a patch hits cache
exactly as the full re-compose does.

**Landed.** Expansion only — a slot graph becomes the nested `Spec` form
the resolver already handles, so ids match by construction and neither
`compile` nor `specId` learned anything. Verified at 150k bars
(`apps/process-demo/scripts/slots-equivalence.mts`): a nested plan
computes in 52.8 + 13.8 ms, and the slot form of the same graph returns
**every node cached at 0.002 ms** — the cache one built is the cache the
other hits. A `period` edit from 50 to 80 moves both ids and leaves the
slots `avg` / `smooth` untouched.

The collision decision was taken as written: a slot may not take a
column's name, and the reason names both sides. Cycles report as a path
(`slot cycle: a → b → a`) rather than a stack overflow. `on` still
accepts an id string, so a follow-up can cite what the last response
returned without re-deriving it.

The PLAN.md entry, which still called the slot-versus-column question open,
was removed on 2026-11-13: the collision rule above settled it.

---

### [PND-PROCBUILD] — A programmable API that emits a plan

Plans-as-data is right for a wire format and required for a cache key, but
it is not how an application wants to _author_ a graph. A consumer
building studies over its own metrics in application code should not be
assembling nested JSON by hand.

**Slots are what make this possible**, which is why it depends on
[PND-PROCSLOT] rather than standing alone: a builder needs a stable handle
to refer back to, and a content-addressed id cannot be one — it changes
the moment a param does. A slot is exactly a handle.

```ts
const g = plan('ACME_5m');
const bb = g.add('bb', 'bollinger', { period: 20 }, ['px']);
const z = g.add('z', 'zscore', { period: 20 }, ['px']);

g.expose('upper_band', bb.output('Upper').last());
g.expose('stretch', z.percentileRank());
g.expose('band_series', bb.columns());

await host.run(g.toJSON()); // the same envelope a model would emit
```

**The builder emits the plan; it does not replace it.** One resolution
path, one cache, one thing to test — and a graph built in code and one
composed by a model land on the same nodes. That is also the cheapest way
to keep the two honest: the builder's output is a plan, so the existing
plan tests cover it.

**Open questions.**

- **How typed?** The registry already carries `ParamDef` per op, so
  `params` could be typed per op name via a generated or inferred map.
  That is the difference between a convenience wrapper and something worth
  the dependency — but it constrains how ops are registered, and the
  registry is currently a runtime object.
- **Where it lives.** A builder that imports the registry is a different
  dependency shape from one that takes a registry as an argument. The
  latter keeps `@pond-ts/process` free of the op corpus; see
  [PND-PROCSUB].
- **Does it need to resolve?** A builder that can answer "what id will
  this be" locally would let a consumer pre-compute cache keys — but that
  means shipping `specId` to the client, which may be fine and may be a
  compatibility surface nobody wants to own.

**Done when:** a graph built in application code and the equivalent
model-composed JSON resolve to identical node ids, and the builder has no
resolution logic of its own.

**Landed**, both conditions met and pinned by tests: `toJSON()` is
compared field-for-field against the hand-written envelope, and the two
are run against the same graph to confirm identical ids and facts. The
builder holds no registry reference, so op names and params are still
diagnosed in exactly one place.

`add` returns a handle rather than a name, and a handle is what you pass
as another node's input — which is the compile-time half of the argument
for slots. Slot names are required rather than derived: a counter would
renumber the moment a node is inserted above it, destroying the stability
the slot exists to provide.

**Typed authoring landed in the follow-up pass.** `Registry.define()` now
accumulates each definition's literal type and `process(registry, from)` reads
that type into a fluent facade:

```ts
const graph = process(
  registry,
  marketBars.ref({
    symbol: 'ACME',
    interval: '5m',
  }),
);
const bands = graph.column('close').bollinger({
  as: 'bands',
  period: 20,
  stdDev: 2,
});
const request = graph.outputs({
  bands: bands.columns(),
  upper: bands.output('Upper').columns(),
  latest: bands.output('Upper').last(),
});
```

Op names are methods, params are inferred from `ParamDef`, extra inputs use
their declared role names, output suffixes are a literal union, and folds are
terminal handles. The facade still emits the exact slot envelope: no ids,
resolution, or cache logic moved into authoring. The emitted declarations pin
invalid params, suffixes, and missing secondary inputs with
`@ts-expect-error` consumer tests.

The implementation uses a small proxy on a column reference to project the
runtime registry as methods. This was chosen over generating a second financial
API because the registry is already the vocabulary authority; a generated
facade would recreate the drift risk this package is meant to remove. Unknown
wire plans still validate at runtime. `specId` deliberately does not move into
the builder: a caller that needs ids reads the resolved response, keeping the
encoding free to evolve behind its version prefix.

---

### [PND-PROCSOURCE] — Harden opaque asynchronous source bindings

The fluent pass exposed that `from: 'ACME_5m'` assumed a dataset had already
been loaded into the host. Application code wants the same graph over a remote
call without putting a URL, token, callback, or executable loader in the plan.

**First slice landed.** `defineSource` produces a typed `{ source, params }`
reference and keeps its async loader on a `SourceRegistry`; `Host.runAsync`
loads it, keys a long-lived graph by canonical source identity, and only calls
`setSource` when the loader's required `revision` changes. Equal revisions
therefore revalidate remotely while preserving all node caches. Param key order
does not affect source identity, and value types are encoded so `1` and `"1"`
cannot collide. Concurrent requests for the same source identity share one
in-flight load and one revision update, preventing duplicate invalidation and a
stale response winning a race. Local string datasets and synchronous `Host.run`
are unchanged.
An end-to-end tutorial covering the registry, fluent graph, remote binding,
column/fact selection, cache diagnostics, and refinement now lives at
`website/docs/process/tutorial.mdx`. The tutorial has since grown into a
full six-page section (`index`, `plans`, `registry`, `requests`, `host`,
`performance`) documenting the plan-layer consumer surface — the data
model and identity, the registry and its JSON Schema projection, request
forms and error policies, host/source lifecycle including the audit's
`budgetBytes` / `maxSources` dials, and the caching/ranged-recompute
story with its honest numbers. The pages were `unlisted` while the
package stayed private; the publication pass (v0.55.0) listed them, added
the sidebar category and the TypeDoc API reference, and swapped the WIP
cautions for experimental notes.

The revision is intentionally supplied by the adapter — ETag, cursor, object
version, or another stable token — because the host cannot cheaply or honestly
derive freshness from a `TimeSeries`.

**Remaining before this is a durable remote-execution surface:**

- thread cancellation through a coalesced load without one caller cancelling
  work another caller still needs;
- separate caller freshness policy (`cache-only`, max-age, revalidate, reload)
  from the processing plan;
- project source names and param schemas for a remote/model composer without
  exposing loaders;
- measure polling and refresh workloads, and state what a loader promises when
  a revision is equal.

**Done when:** freshness is explicit and tested, the source catalog is
embeddable beside the op schema, and equal revisions are demonstrated to keep
both source and node work flat.

---

### [PND-PROCSUB] — Substrate and packaging decision — RESOLVED

**Resolved at first publish (v0.55.0, 2026-08): one package,
`@pond-ts/process`, published experimental, with the graph substrate kept
and the engine still exported.** The audit hardening wave (#575) was the
gate that made publishing defensible; the docs section leads with the
fluent plan layer as the consumer surface, and the engine remains
available for the consumer the plan layer cannot express. Narrowing the
export surface to plan-layer-only remains possible pre-1.0 if the engine
surface draws no consumers — that would be an ordinary deprecation
decision, not a packaging one.

The pre-decision record, kept because the measurements remain the
substrate's evidence base:

The RFC's v3 concludes **one package**, with the engine relocated to
`src/engine/` and dropped from `index.ts`. [#544](https://github.com/pond-ts/pond/pull/544)
currently proposes it as a published package, and its own framing is that
it should be "reconsidered or withdrawn if the RFC lands on a different
substrate."

Evidence for keeping the graph substrate, now that it has been measured
against real workload shapes rather than assumed:

- **MCP flurries, 1M rows:** graph 3058 ms vs fold+memo 4153 ms over a
  60-question session — 1.34–1.40× across runs. The crossover is real:
  0.86× at 200k rows, 1.40× at 1M.
- **Interactive params:** graph 48.1 ms median/tick vs fold 73.0 ms.
- **Multi-source:** a tick in one of N sources dirties 1/N of the
  studies, against N/N for a generation counter. Measured at N = 2, 5, 20.

And the honest counterweight: **the advantage is exactly 1/N and is zero
at N = 1.** A single-binding, single-source workload sees no invalidation
benefit at all — which is why an earlier single-binding benchmark found
none and wrongly concluded the substrate did not earn its keep. The graph
earns its keep in proportion to how many sources share a cache.

Two of the engine's headline properties really are unavailable here and
should not be cited in its favour: connect-time **cycle rejection** is
unreachable (a content-addressed spec cannot be cyclic, since an id
containing itself is unconstructible), and **typed ports** are erased
(params arrive as `JsonValue` off a wire).

A third — the **version-stamp cutoff** — was listed alongside them, and
that was too strong. It cannot fire for whole-series values compared by
identity, which is what the RFC's v3 correction says and is right. But
per-Out, with an op that returns the same instance for an output a change
did not touch, the cutoff is exactly the mechanism that expresses
selective invalidation, and it is demonstrated working
([PND-PROCSEL]). So the small core is node identity, per-Out memoized
values, a validity token, dirty propagation, **and a working per-Out
change test** — more than the original framing credited.

Note also that the +457 MB once cited against the graph was a plan-layer
artifact, not an engine property — see [PND-PROCIDENT].

**Decide:** publish vs internal module. #544 has since merged as a
**WIP, `private: true`, unpublished** package, explicitly to iterate in
the open rather than to ship; this ticket still owns whether it stays a
package or relocates under the plan layer as `src/engine/`.

---

### [PND-LIVESRC] — `LiveAggregation` does not satisfy core's `LiveSource`

Core-side, surfaced by building the live binding. `LiveAggregation` has
`name` / `schema` / `length` / `at`, but its `on('event', fn)` overload
hands the listener a widened `ClosedEvent` rather than a schema-narrowed
`EventForSchema<Out>`, so assigning one to `LiveSource<Out>` is a type
error. The binding currently declares its own looser contract to accept
both raw buffers and incremental operators.

Either narrow the `'event'` overload on the aggregation classes, or
document that `LiveSource` is the buffer/view contract only and give the
incremental operators a named contract of their own. Touches a public
type, so it needs human sign-off per [CLAUDE.md](../../CLAUDE.md).

**Related measurement:** binding a live _aggregation_ rather than the
buffer is ~229× per pull at 50k events, because a pull materializes
bucket count rather than event count. That path exposes **closed buckets
only** — the in-progress bucket is invisible until an event crosses its
end — so it must remain a documented consumer choice, never a default.

**Outcome (branch `claude/1.0-live-agg-listeners`, 1.0 review):** took the
first option — narrowed the overload. `LiveAggregation`'s `'event'` and
`'bucket'` listeners and `LiveRollingAggregation`'s `'event'` listener now
receive `EventForSchema<Out>`, the type `at()` / `closed()` already used, so
both operators are assignable to `LiveSource<Out>` (pinned in
`packages/core/test-d/live-aggregation-source.test-d.ts`). A separate named
contract was rejected: the operators already had every `LiveSource` member,
only the listener's parameter was wrong, and a second contract would be new
vocabulary for one cast. Shipped alongside the same 1.0 item's listener
cleanup: every `on()` overload on both classes returns an unsubscribe
function (`'bucket'` / `'update'` returned `this`), and the `'close'` alias
for `'event'` was removed. `GraphSource` in `@pond-ts/process` keeps its
`any` listener parameter (it never reads the event); collapsing it onto
`LiveSource` is now possible but was left out of scope.

---

### [PND-PROCHELD] — A caller cannot ask what is already resident

Found by closing the demo's answer loop (M6). Asked a follow-up — "is
that high or low compared with the rest of the history?" — the model
replied that it **could not** compare against the previous turn's value,
because it did not have that result in hand. Those nodes were still
resident and would have cost nothing to re-read. It simply had no reason
to believe re-asking was cheap.

One line of prompt — "the cache outlives the turn; if an earlier result
would help, ask for it again" — turned the same follow-up from a refusal
into a full comparison at **`computed=2, cached=3`**. That fix works and
is also the evidence that something is missing: the capability was there
the whole time, and the only way to reach it was to tell a model it
existed.

**The gap.** A response reports `cached` per node _after_ the work is
requested. Nothing lets a caller ask, before composing, **what the host
already holds**. An agent that could see the resident set would plan
differently — reach for the study it already has rather than the
equivalent one it would have to build, and stop treating a comparison
against last turn as unavailable.

**What it is not.** Not a cache API, and not the eviction budget — that
is [PND-PROCCACHE], and this ticket must not quietly become it. This is a
read-only view: names, and enough lineage to recognise one.

**Open questions.**

- **What is a name here?** A `specId` is exact and unreadable; a `label`
  is readable and ambiguous. The demo's slots are caller-local and mean
  nothing across sessions, so they cannot be it.
- **Whose residency?** `host.datasets` already reports a node _count_ per
  dataset. The natural home is the same place, but a count was enough for
  a badge and is not enough for this.
- **Does it scale?** After a slider drag the demo held 55 nodes; a long
  session holds far more, and a list of every resident node is not a
  thing to put in a context window. Some projection — by op, by family,
  by what a plan would reuse — is probably the real shape, and finding it
  is most of the work.

**Done when:** a composing agent, given the resident view and no prompt
instruction about caching, re-reads an earlier turn's node instead of
declining to compare.

---

### [PND-PROCFOLD] — Reductions are nodes

**Landed.** `last`, `extremes`, `percentileRank` and `shape` were a fixed
`reduce` enum on the selector, computed after the graph had finished.
That put the one thing every caller actually reads outside the memo:

```
warm, 3 studies + 3 facts, 150k rows   11.60 ms
warm, zero facts                        0.75 ms
                                       ────────
the reductions                         10.85 ms   every request, forever
  last          0.89 ms
  extremes      1.21 ms
  percentileRank 6.57 ms
```

Every node cached, and `percentileRank` still densified 150,000 values
and filtered them twice. The library's whole claim is memoization, and it
stopped one step short of the output.

A **fold** is now an ordinary registry entry — `{kind: 'fold', inputs,
unit, fold}` — compiled into a node with a fact outlet instead of column
outlets. Same `specId`, same version check, same badge row. It is always
a leaf: a fact cannot feed anything, and naming a fold as an op's input
is rejected at compile time with both sides named.

```
warm, same 3 facts   0.13 ms
the facts now cost   0.09 ms   (was 10.85)
```

**120× on the warm path**, and `percentileRank` from 6.57 ms to 0.01 ms.
In the demo a repeated question went from 199.31 ms to **0.664 ms, `0
computed, 8 cached`** — a number that was previously impossible to reach
because three of those eight were not cacheable at all.

**What else it fixed, which is the better argument.**

- **One vocabulary.** A consumer adds a reduction with `define`, not by
  editing this library. `describe()` reports `kind`, so a picker knows
  what can be wired onward.
- **Provenance.** A fact's id is now
  `p1:percentileRank(p1:annualise(…);)`. Two callers asking the same
  question share the answer; before, the reduction appeared in no id at
  all.
- **`outputs` means what it says.** A selector is `{on, output?}` — it
  points at a node and names it. No `reduce`, no `points`, no
  `columns: true`. What comes back is whatever that node produces.
- **`shape`'s `points` is a param**, so it lands in the id and two
  callers asking for 40 points share one node rather than computing it
  twice.

**A gap it exposed, fixed alongside.** Removing `select.output` left no
way to read a band's middle or lower line — a nested input had always
read output 0, so `sma` of a Bollinger could only ever smooth `Upper`.
Nobody hit it while a selector could pick at the end. `Input` now admits
`{from, output}`, spelled `slot#Output` in the flat slot form, and it is
in the id: reading a different output is a different computation.

**And a second-order one.** The first live plan using it wrote
`bb.Upper`, which threw a 500 — slot expansion runs before the error
policy, so a mistyped input was the one class of bad plan an agent could
not read and retry against. It is collectable now, the message names the
`#` spelling when a reference looks like an attempt at one, and the
convention is in the **schema description** rather than only the system
prompt. With that in place the model composed `bb#Upper`, `bb#Middle` and
`bb#Lower` in one plan, first try.

---

### [PND-PROCDRAW] — Surfacing carries no intent

Found by reading an answer that said _"I also included the band series
output for plotting."_ It had not. It had added three `shape` folds — one
each over `bb#Upper`, `bb#Middle` and `bb#Lower`, forty points apiece —
and called 120 numbers a plot. Nothing draws a `shape`.

The band **was** on screen, because the demo adds a `columns` selector for
every non-fold slot behind the agent's back, and `Figure` renders three
outputs as a `BandChart` without being told an op name. So the claim was
wrong and accidentally true at once, which is the worst version.

**The gap.** A selector says _what to surface_; it cannot say _why_.
`{on: 'bb'}` means "give me what this node produces", and whether that
becomes a chart, a table or nothing is entirely the consumer's business.
An agent that wants a curve on screen has no way to ask for one, so it
reaches for the nearest thing it can name — and `shape` is a sampled list
that exists for a completely different reason.

Half of this is a prompt bug and is fixed: the brief had conflated "I
cannot read a column" with "do not ask for one", when the server strips
columns before the agent sees them and surfacing a study is free. With
that corrected the same request produces two nodes rather than five, and
the band reaches the output panel rather than only the workbook.

The other half is real and unbuilt.

**Why it is worth more than it looks.** Today `outputs` serves two
readers with opposite appetites — an agent that wants a few numbers, and
a renderer that wants every row — and the server reconciles them by
quietly dropping columns on the way to the model. That reconciliation
stops working when the two readers are **the same party**: an MCP client
whose responses may carry markup, rendering pond charts in the reply
itself. Then "surface this so it can be seen" is something the requester
genuinely means, and there is nowhere to put it.

**Open questions.**

- **Where does intent live?** `{on, draw: true}` is the obvious spelling
  and probably too binary — "as a band", "against this other series",
  "the last 200 bars" are all things a requester means by "show me".
  A flag that immediately wants three modifiers is a flag in the wrong
  place.
- **Who renders?** `Figure` deciding band-vs-line from `outs.length`
  proves the response already carries enough to draw correctly without op
  knowledge. That argues the renderer can stay a consumer. But if a
  response is to _contain_ a chart, something has to own that, and
  `@pond-ts/process` depending on `@pond-ts/charts` is a dependency
  direction worth refusing on purpose.
- **What crosses the wire?** Not rendered pixels and not 150,000 points
  of JSON. The frames path already answers this — base64 `Float64Array`
  plus a validity bitmap, adopted zero-copy by `TimeSeries.fromColumns`
  ([PND-PROCCOL]) — so a renderable response is the existing wire shape
  plus a rendering shell, not a new transport.
- **Does `shape` survive?** It exists because a model pays per point. If
  the model can hand back a chart instead of describing one, `shape`
  narrows to its honest use — _the agent itself_ needing a trajectory to
  reason about — which is a smaller job than it currently advertises.

**Done when:** a requester can express "show this" without the consumer
having to guess, and an agent that wants a band on screen names one
rather than approximating it with a fold.

### [PND-PROCPAR] — Worker-thread parallel node execution

**Where it came from.** The polars comparison
(`packages/financial/scripts/perf-vs-polars.mjs`) left one gap no planned
kernel work touches: 10 threads take the strategy pass to 18.95 ms, 3.39×
ahead. The question "can Node Worker Threads close that?" was assessed and
measured 2026-07 — full write-up in
[worker-threads-assessment-2026-07.md](../notes/worker-threads-assessment-2026-07.md),
reproducible spike committed at
[`spikes/worker-threads/`](../../spikes/worker-threads/).

**The measured facts.**

- polars' own st→mt split says **only inter-operator parallelism pays** at
  500k rows: `sma`/`ema`/reductions gain 1.00× from 10 threads; every win
  is a multi-output expression (`bollinger` 3.13×, stack 4.08×).
- Node's fixed costs are noise at query scale: 10 µs dispatch/join round
  trip, 72 µs 8-way fan-out join, pool spin-up ≤ 84 ms once.
- **The real 5-study stack, real pond kernels, one study per worker over
  SAB-resident inputs: 66.27 → 27.41 ms (2.42×), bit-identical answers**,
  against a 22.91 ms critical path (`bollinger`).
- `TimeSeries.fromColumns` already adopts SAB-backed views zero-copy —
  the input-residency door exists today, unmodified.
- Jobs below ~10 ms don't amortize scheduling jitter (four ~1 ms jobs
  scaled 1.4×); intra-kernel chunking reaches ~2× but reopens the
  last-ulp/fixed-grid determinism question for a shape polars itself
  doesn't parallelize — wrong first move.

**Why this is a process ticket, not a core one.** Parallelism needs
computation to cross an isolate boundary, and closures can't. The plan
layer already made the three commitments that solve it: plans are JSON
data + a registry both isolates import; `specId` is simultaneously dedup
(shared `rollingMean(close,20)` between `bollinger` and `zScore` is one
node), cache key (an agent's repeated sub-expressions skip dispatch
entirely), and deterministic merge; `packColumn` / `appendColumn` /
`columnBytes` are the wire shape for outputs. Scheduling-order
independence means answers never vary with worker count or completion
order.

**Scope, in order:**

1. **Async engine seam** — `run()`'s synchronous memoized pull becomes a
   ready-set loop over the compiled DAG (dispatch ready nodes, mark
   dependents on completion), per-node timing badges as cost estimates
   for critical-path-first order. `RunResult` unchanged; worker failures
   map onto the collectable error policy.
2. **Financial op pack** — the studies as registry ops decomposed over
   shared rolling primitives. This is where the dedup win lives:
   mean20/std20 computed once takes the stack's estimated critical path
   to ~15 ms (polars-mt territory) — estimate, unlike the 2.42×, which
   is measured.
3. **Pool plumbing** — lifecycle, per-isolate JIT warm-up (the tier-up
   cliff applies per worker), source-version invalidation broadcast, the
   SAB residency convention at ingest. Cache stays main-side; workers
   are stateless compute.

**Also in scope as the possibly-larger win:** the throughput shape —
whole queries per worker for concurrent agent load, near-linear, no
decomposition logic, no semantics questions. May land first precisely
because it is simpler.

**Sequencing.** Queues behind [PND-PROCIDENT] like every interactive
consumer, and behind [PND-PROCCOL] for the same marshalling reason the
demo's worker topology is coupled to it (48.6 ms boxed vs 0.5 ms
transferred per 500k-value answer). This ticket arriving is the friction
signal the RFC model wants — a consumer with measurements — not a queue
jump.

### [PND-PROCPAR] — Worker threads: throughput half SHIPPED, latency half open

Two shapes, and the ticket is only half done. Assessment:
[worker-threads-assessment-2026-07.md](../notes/worker-threads-assessment-2026-07.md).

**Shipped — `HostPool`, `@pond-ts/process/pool`.** N workers, each a
long-lived `Host`; the pool is a router. Nothing in the engine changed,
which is the point: a plan is JSON, a registry is a module _both_
isolates import (functions cannot be cloned, so the caller names a setup
module rather than passing a value), and a result's columns cross as
transferable buffers via `columnBuffers` / `columnFromBuffers`.

Measured (32 requests/batch, 8 workers, median of 3 distinct batches):

| workload | per request | speedup   |
| -------- | ----------- | --------- |
| distinct | 0.5 ms      | **4.02×** |
| distinct | 1.1 ms      | 3.14×     |
| distinct | 2.8 ms      | 3.39×     |
| distinct | 10.3 ms     | 3.17×     |
| repeated | ~0 ms       | **0.01×** |

**Cache-hit rate decides it, not request size.** On distinct work the pool
wins 3.1–4.0× at every size swept; on repeated work it is catastrophic,
because in-process a re-asked question is a memo hit returning the same
column object for nothing while a pool copies and ships every answer
regardless, and each worker warms its own graph. Pooling and caching
compete rather than compose.

An earlier reading of this table reported a **crossover** — the pool
losing below ~2 ms per request. That was a warm-up artifact, and from a
cause this repo had already written down: one warm-up request per worker
leaves it running unoptimised code while the in-process baseline is fully
JIT-warm, and V8's optimising tier is a cliff near 800 iterations
([blocked-summation.md](../notes/blocked-summation.md)). Third time that
cliff has produced a false result in this codebase; the benchmark now
medians over distinct batches with warm-up plans outside every timed
batch, and says so in its header.

**The op matters more than the worker count.** The same rolling mean,
32 requests over 2M rows:

| op output              | in-process | pool(8) | speedup |
| ---------------------- | ---------- | ------- | ------- |
| boxed (`new Array`)    | 1849 ms    | 632 ms  | 2.92×   |
| typed (`Float64Array`) | **482 ms** | 121 ms  | 3.98×   |

Fixing the op was worth 3.8× on one thread — more than eight workers
bought the unfixed one. Boxing also parallelises worse, contending on
memory bandwidth and per-isolate GC, which is the one resource extra
workers cannot add. Corollary worth keeping: **a high pool speedup can be
a symptom of a slow op.**

Two bugs found while building it, both worth knowing:

- A worker that died **before** any request left the pool silently
  broken — only in-flight requests were rejected, so everything sent
  afterwards hung forever. The pool now latches a fatal state and fails
  fast. It deliberately does not self-heal: replacing a worker would
  discard its warm graph without telling anyone.
- Locating the worker entry relative to `import.meta.url` resolves to a
  `.ts` file when the package is loaded from source (a test runner, a
  bundler), which no worker can execute. Now a named error at `start`
  rather than a hang.

**Open — the latency half.** Splitting one composite query's nodes across
workers (spike: 2.42× on the 5-study stack, bit-identical answers) needs
an engine change the spike did not surface: `Node.compute` is the only
producer of a node's value and is contractually pure, so **a result
computed in another isolate has nowhere to land**. Required, in order:

1. **A value-injection seam** on the node layer — set an output plus its
   version without running `compute`, without breaking the
   input-version-compare that makes the memo correct. This is the real
   blocker and deserves its own design pass.
2. **A ready-set scheduler** over the compiled DAG. Cheaper than it
   sounds: `run()`'s `warm(id)` is already the single point where compute
   happens, and warming in topological order makes every subsequent pull
   shallow.
3. **The financial studies as registry ops** over shared rolling
   primitives, so `bollinger` and `zScore` dedup their mean/std nodes by
   `specId` — the estimated ~15 ms critical path that would put the stack
   in polars-mt territory.

Sequencing note: the throughput half shipped ahead of [PND-PROCIDENT]
because it needed nothing from the engine. The latency half does not get
that exemption.

---

### [PND-PROCAGENTDOCS] — what agents could not learn from the docs

Found by the R5 agent trial (2026-11-21,
`crates/pond-process/bench/agent-trial/README.md`): ten agents answered
four questions by writing requests, given only `requests.md` and the
registry's `describe()`. All ten got every answer, but each had to guess or
test the following, the same on both engines:

- **No JSON request in `requests.md`.** It shows `host.run({...})` calls.
  Nine of ten said they had to guess the JSON shape and that `from` names
  the dataset; their guesses were right. A short "the request as JSON"
  example would settle it.
- **Fact shapes.** `describe()` lists `outputs: []` for every fold, so a
  caller learns what `extremes`, `shareTrue` or `last` return only by
  asking. A fold entry could carry its fact's fields.
- **Definitions missing from summaries.** `historicalVolatility` does not
  say it divides by n and returns a decimal (all ten tested it by hand);
  `rsi` does not say how its first average is seeded; `percentChange` does
  not say it is already × 100; `extremes` does not say which date wins a
  tie.
- **Rounding.** Facts carry six significant digits and nothing says so.
- **Units after `scale`.** A volatility in percent comes back `delta`, a
  hand-built percent change `ratio`. `scale`'s summary already warns.
- **A slot named like a source column** (`low`) refuses the whole request,
  even under `onError: 'collect'`, so one bad name loses every fact.

## Moved from PLAN.md — 2026-09-23 cleanup

PLAN.md holds future work only, so these write-ups of shipped (or partly
shipped) tasks were moved here **verbatim** when it was cleaned up on
2026-09-23. Where a PLAN.md entry remains, it now carries only what is still
open; the text below is the entry as it read before the cleanup.

### [PND-PROCCACHE] — as it read in PLAN.md

- **[PND-PROCCACHE]** — **Shipped**, and half of it turned out to be already
  built. `bind(…, { budgetBytes })` caps retained node values engine-wide,
  LRU, enforced after each run; `retainedBytes` / `evictions` observe it.
  60 distinct params × 200k rows, one process per configuration:
  **arrayBuffers 104 → 42 MB** (2.5×), retained 93 → 11 MB, 60 nodes → 7,
  with repeats still hitting and no eviction churn. **No rss figure**: the
  replacement 1.2× did not survive re-measurement either — across five
  forked pairs bounded rss exceeded unbounded in two. Freed buffers are not
  promptly returned to the OS and the bound series is the floor, so rss
  cannot support a direction at this scale.

  **Two review findings worth keeping.** Eviction originally deleted the
  node from `#nodes` and stopped there — but `Outlet.#downstream` is a
  strong `Set<Inlet>` with a back-reference, so an evicted node stayed
  reachable from the source and **nothing was freed**; re-asking an evicted
  spec compiled a _second_ node onto the same source, growing memory without
  bound while `ids.length` stayed flat. Every test in the suite passed
  throughout, because they all asserted the graph's own bookkeeping.
  Eviction now disconnects the inlets, and there is a test that counts what
  is actually attached to the source outlet.

  And the first headline number here was **5.6× of pure measurement-order
  artifact**: two configurations timed in one process, the second starting
  from the first's heap. The benchmark now forks a process per
  configuration. Same class of error as a JIT warm-up, one level up — and
  the correction needed a second correction, because the replacement rss
  figure was not reproducible either. The lesson is narrower than "fork the
  process": **rss is the wrong instrument for this question**, since a
  freed buffer need not be returned to the OS. Measure `arrayBuffers`.

  **The half not to rebuild:** the ticket wanted an op to declare which Ins
  key its result. `specId` is already content-addressed over op, params and
  inputs, so the same question hits the same node by construction — a per-op
  key would sit beside a correct one. What was genuinely missing is the
  capacity, and the ticket is right that it cannot be the op's: a per-op cap
  is a per-op promise and nothing supervises the total.

  **The open question is closed: bytes, not entries.** Entries are not the
  unit anyone has a limit in (one node over 1M rows outweighs fifty over
  5,000), and bytes only became knowable once [PND-PROCCOL] made node values
  columns. Eviction skips a node whose consumer still holds its outlet —
  dropping it frees nothing and forces a recompile.

### [PND-PROCCOL] — as it read in PLAN.md

- **[PND-PROCCOL]** — **Shipped.** Node _column_ outputs were already packed;
  what stayed boxed was the **fold context**, which densified an
  `Array<number | undefined>` per input per version. `columnView` gives folds
  a zero-copy borrowed view, `FoldContext.numeric(role)` hands it over, and
  `FoldContext.values` became a **lazy getter** so an untouched role costs
  nothing. All four built-in folds migrated. 20 folds × 500k rows: warm run
  **606 → 383 ms**, heap at peak **35 → 25 MB**, rss **204 → 173 MB**.

  **The result is about fold shape, not representation, and the distinction
  is the reusable part.** Columnar is _not_ faster to read — a buffer walk
  reaches parity with a boxed array, and `Column.scan()` is **4.7× slower
  than either** because it takes a callback per cell. The 1.58× is the
  densify disappearing for folds that read a few cells: `last` reads **one**
  and was paying to densify 500,000. A whole-column fold gets the memory win
  and nothing else. Core's design principles recommend `scan` as the
  columnar read path, which is worth revisiting on this evidence.

  Also worth keeping: measuring `heapUsed` _after_ a `gc()` reported ~0 MB
  for both paths and said nothing, because the densified arrays are garbage
  the moment the fold returns. What costs pause time is garbage produced,
  not bytes retained — so the benchmark samples the heap before collecting.

### [PND-PROCTERM] — as it read in PLAN.md

- **[PND-PROCTERM]** — **Shipped**, though the win was not where the ticket
  looked. It framed this as the _terminal_ rebuilding a series so a
  reduction had a column to read — and that part was already handled: a
  facts-only request has an empty `needed` set and assembles nothing. The
  live cost was one layer down, in **every node's `compute`**, which widened
  the source with `appendColumn` per nested input so an op could call the
  corpus normally. A fold needs no series at all; the column it reads is
  already in its inputs.

  What made it expensive is a core gap: `appendColumn` **boxes a gapped
  column**, because core's `withColumn` takes values rather than a column —
  22.4 ms per column at 1M rows, and every rolling study is gapped. The
  costly path was the ordinary one. Exposing `withColumnAppended` would
  remove the fallback for column-producing ops too, which still pay it.

  20 folds × 500k rows: **383 → 129 ms** (2.96×), rss 173 → 113 MB; with
  [PND-PROCCOL] together, **606 → 129 ms**. The old 52×/441× figures were
  measured against a different baseline (whole-series assembly per
  reduction, at 1M rows) and are not comparable to these.

  Reductions read node values directly, and a renderer pulls
  per-study arrays. Sharp edge: the terminal must resolve the closure of every
  id a selector mentions, including `crossings`' `against` — assembling only
  the column-selectors yields a fact with no value rather than an error.

### [PND-PROCHIST] — as it read in PLAN.md

- **[PND-PROCHIST]** — **Shipped.** `requiredHistory(registry, plan)` plus a
  per-op `OpDef.lookback`. On an 8-study stack over 500k rows with a 5,000-row
  display: **97 → 1.3 ms/tick, 75×** (10 → 773 ticks/sec), **zero truncated
  cells** at the derived tail and **exactly one** at a tail one row shorter —
  so the bound is tight rather than merely safe, which is the half of the
  acceptance bar that arithmetic alone would have passed.

  Two design calls worth keeping. Lookbacks **sum along a nested chain**
  (`sma(20)` over `sma(50)` is 69, not 50); a max under-provisions by exactly
  the amount that yields defined, plausible, truncated answers. And an
  undeclared lookback reports `known: false` naming the op instead of
  defaulting to zero — a missing declaration and an element-wise op are the
  same value with opposite meanings.

  **Interaction with [PND-PROCKERN], found by measuring rather than
  predicted:** a sliced tail agrees to ≤5.8e-13, _not_ bit-for-bit. Slicing
  builds a new shorter series, which re-indexes every row, and the rolling
  kernel pins its accumulator rebuilds to absolute row index. So PROCKERN's
  bit-identity covers **a range of the same column** — which is what
  PROCRANGE does — and does not extend to a re-indexed copy. Worth stating
  before PROCRANGE lands, because the two are easy to conflate.

### [PND-PROCRANGE] — as it read in PLAN.md

- **[PND-PROCRANGE]** — **Mechanism shipped; the ceiling is not reached.**
  `setSourceFrom(series, changedFrom)` plus an opt-in `OpDef.runRange`.
  500k rows, 5 studies, 20 ticks: **209 → 55 ms/tick (4×)**, bit-identical to
  a from-scratch pass every tick.

  **The purity question resolved better than expected.** Rather than
  `markDirty()` carrying a payload and `compute` reading its own last output
  as state, the previous output is passed **as an argument** — so an op stays
  a pure function of declared inputs and `explain` keeps describing what a
  value depends on. The mutable part lives in the graph, which is a cache and
  was already stateful. No purity was traded.

  **Opt-in, and that is the safety property.** An incremental result must be
  bit-identical to a from-scratch one or answers depend on edit history —
  invisible to any test that only computes from scratch. True for
  [PND-PROCKERN]'s range-exact kernel; **false** for `median`, percentiles,
  `min`, `max`. Declaring nothing means full recomputes: correct, slower.

  **Remaining, and it is the larger half of the projected win:** 4× against a
  projected 26×/~7000×. The gap is in the _op_, not the graph — a `runRange`
  that copies the whole prefix out of `previous` before patching is O(n) per
  tick, which is what the plan meant by "reallocating its output array". This
  needs a **capacity-buffer contract** so an op can extend the previous column
  rather than rebuild it, on top of [PND-PROCCOL]'s packed values.

  **A correction to the plan's range formula.** It said an upstream dirty
  range `[a,b)` becomes `[a-lookback, b)`. For a **trailing** window a change
  at row `r` dirties output cells `[r, r+period)` — _forward_ — and since the
  graph always recomputes to the series end, `[changedFrom, length)` already
  covers it. Removing the backward widening fails no trailing-window test,
  which is how this was found. The widening is kept because it is what makes a
  **non-causal** op correct, and the graph cannot tell the two apart; there is
  now a centered-window test that fails without it.

### [PND-PROCKERN] — as it read in PLAN.md

- **[PND-PROCKERN]** — **Shipped**, and it turned out to be a correctness
  task wearing a performance task's clothes. `rollingMeanSdInto` in
  `packages/financial/src/kernels/ranged.ts` fills any `[lo, hi)` with the
  exact bits a full pass writes — a 100-row fill is **3964× cheaper** than
  recomputing the column and **bit-identical**, which is the ceiling
  [PND-PROCRANGE] can now aim at.

  **The finding that reorders PROCRANGE:** a ranged recompute on the old
  sweep differed on _every cell_ of the range (~1e-10 relative), because an
  accumulator carries rounding history from row 0. PROCRANGE's recorded "26×
  with identical results" was therefore not achievable as specified — the
  value would have depended on which ranges happened to be dirty, i.e. on
  edit history rather than data. Two callers with the same data would
  disagree. Fixed by rebuilding the accumulators every `period` rows and
  pinning the rebuilds to **absolute** row index, so a ranged sweep
  reconstructs the state a full sweep held; read-back is ≤ `2·period`.

  Three things came free, and one nearly went wrong:
  - **`withWorkers` is now bit-identical** to sequential for every study, at
    any magnitude. The whole per-study accuracy table collapses — chunk
    boundaries stopped existing rather than being characterised better.
  - **Everything got faster**: `bollinger(20)` **46.5 → 18.4 ms** (avg and σ
    fuse into one sweep instead of core running two reducers), `envelope`
    13.1 → 10.6, `sma` 6.7 → 6.2, the 5-study stack 58.3 → 49.9.
  - **Accuracy improved at every magnitude**, 3.6e-3 → 4.4e-16 at 1e15 —
    which retires the `bollinger` instability logged as debt below.
  - **The near-miss:** aligning the rebuilds _without_ also shifting the
    frame made large-magnitude σ **worse** (3.6e-3 → 1.7e-2), because
    rebuilding more often only re-does ill-conditioned arithmetic more
    often. Caught by measuring rather than reasoning. The two are one
    change, not two.

### [PND-PROCPAR] — as it read in PLAN.md

- **[PND-PROCPAR]** — Worker-thread parallelism. Two shapes; the **throughput**
  half has shipped and the **latency** half has not.

  **Shipped: `HostPool` (`@pond-ts/process/pool`)** — whole requests routed
  across workers, each holding a long-lived `Host`. No engine change: a plan
  is JSON, a registry is a module both isolates import, and a result's columns
  travel as transferable buffers. Measured
  (`packages/process/scripts/perf-pool.mjs`): **3.1–4.0× on distinct requests**
  at every size from 0.5 to 10 ms each — but **~0.01× on repeated ones**, where
  the in-process memo returns the same column for nothing and a pool ships
  every answer regardless. **Cache-hit rate decides it, not request size**; an
  earlier "crossover below 2 ms" reading was a warm-up artifact (one warm-up
  request per worker against a JIT-warm baseline — the same V8 tier cliff
  `blocked-summation.md` documents). Also measured: the same op writing a
  `Float64Array` rather than `new Array(n)` beats eight workers on the boxed
  version from a single thread, so op shape matters more than worker count.

  **Also open: parallel-scan kernels ([PND-SCANKERN], new).** The note's
  "sequential recurrences cannot be helped" was wrong. `y[i] = a·y[i-1] + b[i]`
  is the textbook parallel-scan case; measured (`spikes/parallel-scan/`) EMA
  over 2M rows goes **4.45 → 1.42 ms (3.14×)** with **99.91% of cells
  bit-identical** — a decaying recurrence's correction term underflows to zero
  a few hundred cells into each chunk, so most cells are literally the same
  arithmetic. Two barriers, no log-depth tree. Needs **no process-engine
  change** (raw workers over a `SharedArrayBuffer`), so it belongs to the
  kernels and is not blocked behind the injection seam. Costs: ~72 µs per
  barrier, so it needs work above ~150 µs and will not pay below ~100k rows;
  and SAB-backed (or copied) inputs. The prize is not `ema` — already 2.08 ms
  — but that the same reasoning reaches the operations that _are_ slow, and
  that "inherently sequential" is a far weaker claim than it looks.

  **Rolling windows partition — SHIPPED as [PND-SCANKERN].**
  `withWorkers` in `@pond-ts/financial/parallel` (Node-only, opt-in at ingest;
  studies stay synchronous via `Atomics.wait`, which is also why it is absent
  in browsers). One accelerator hook on `rollingColumns` serves `sma`,
  `envelope`, `bollinger` and `zScore`. Measured over 500k bars, 8 workers:
  1.83× / 1.32× / 1.86× / 2.45×, three-study stack 1.98×. Answers shift
  slightly — 3.9e-14 to 5.1e-13 for everything except **`zScore` at 2.6e-6
  across ~0.8% of cells**, which divides by a near-zero rolling σ; documented
  as the reason the opt-in is a choice rather than a default. Below 100k rows a
  registered series still runs sequentially, bit-identical. The bare kernel
  partitions 13.8× (`spikes/parallel-rolling/`); the gap to the shipped numbers
  is the arena copies and each study's own pointwise arithmetic, both of which
  stay on the main thread so that one hook can serve every study without a
  second copy of any study's logic. Remaining in this family: `ema` /
  `cumulative` via parallel scan (`spikes/parallel-scan/`, 3.14× measured,
  99.91% bit-identical), not yet wired to a study.

  **Remaining: the latency half** — split one composite query's nodes across
  workers (spike measured 2.42× on the 5-study stack, bit-identical). Blocked
  on an engine change the spike did not surface: a node's value can only be
  produced by its own `compute`, which is contractually pure, so a result
  computed in another isolate **has nowhere to land**. That injection seam, plus
  a ready-set scheduler over the compiled DAG and the financial studies as
  registry ops over shared rolling primitives (mean/std dedup → estimated ~15 ms
  critical path, polars-mt territory), is the rest of this ticket. Full
  assessment:
  [worker-threads-assessment-2026-07.md](docs/notes/worker-threads-assessment-2026-07.md).

### [PND-PROCKIT] — Finance kit for an MCP server

**Why.** Peter, 2026-11-08: the process library is going to carry financial
operations, asked for by agents through an MCP server. A catalogue of 48
realistic agent questions, each written as a graph
([finance-process-graphs-2026-11.md](../notes/finance-process-graphs-2026-11.md)),
found 8 expressible with the four standard folds and the study catalog, 16
blocked only by pieces every server would write for itself, and 24 blocked by
the library's shape (no date window, no row-count change, one dataset per
request, no fan-out across tickers). Peter chose to ship the 16's pieces
first: no design change, and every later step needs them.

**Outcome (shipped).** Three opt-in sets:

- `BASIC_OPS` (`plan/basic-ops.ts`): `add`, `subtract`, `multiply`, `divide`,
  `scale`, `shift`, `compare`, `compareColumns`, `and`, `or`, `cumulative`,
  `hold`.
- `SUMMARY_FOLDS` (`plan/summary-folds.ts`): `mean`, `stdev`, `sum`, `count`,
  `percentile`, `shareTrue`, `lastTrue`, `lastChange`, `events`, `meanWhere`,
  `change`.
- `studyOps()` in `@pond-ts/financial/process`: the catalog bridge, with
  params, which had lived only in `catalog-process.test.ts` with `params: {}`.

Plus a behaviour change: a fact on an intraday series now prints the UTC
instant, not just the day (intraday answers had no time). The format is
chosen per series, not per row, so an intraday bar on 00:00 UTC does not
print as a bare date beside instants (Layer-2 review).

Decisions, with the reasoning:

- **Not pre-registered.** `createRegistry()` feeds `describe()` and
  `toJsonSchema()`, which a consumer hands to a model; 23 new entries would
  change every existing consumer's prompt. A loop of `define` opts in.
- **A signal is a number**, true where defined and non-zero. Comparisons write
  1/0, so they chain into `and`/`or`, into `meanWhere` (where a 1/0 source is a
  hit rate) and into the event folds, without a boolean column kind.
- **`stdev` is the population figure and `percentile` is linear in `q` 0–100**,
  matching pond's reducers, so a fact and an `aggregate` agree. A Sharpe ratio
  over daily returns wants the sample figure; at the hundreds of rows such
  questions use, the difference is under 1%, and it is named in the summary.
- **`shift` declares only its backward reach** as `lookback`. A negative shift
  reads rows after each row, which `requiredHistory` cannot express; a caller
  slicing a tail for live use would lose those rows' answers, which is the
  honest result (the future is not there yet).
- **`cumulative` and `hold` declare no lookback**: their reach is unbounded,
  and unknown is the documented answer for that.
- **Bridge: a required tuning param takes its catalog `example` as default.**
  Process needs a default; the value lands in the spec id and `explain`, so it
  is never hidden. **Not for an instrument setting** (Layer-2 review):
  `swingIndex` / `accumulativeSwingIndex` `limit` (the limit move) and
  `tradeVolumeIndex` `minTick` (the tick size) have no value right for every
  market, so those three are left out rather than run against an invented
  contract spec. A server that knows its instrument can write that one op
  itself. Optional params (only `balanceOfPower.period`) are dropped
  with the params that `require` them. Output columns are named by the spec id
  so a study's default name cannot collide with a source column.
  `anchoredVwap` is left out (an instant is not a param kind); all four are
  listed in `UNBRIDGED_STUDIES`; `pivotPoints`' camarilla `R4`/`S4` are not reachable
  (only the default method's seven outputs are declared).
- **`@pond-ts/process` is an optional peer of `@pond-ts/financial`**, types
  only; nothing in the bridge imports it at run time.

**Perf** (`scripts/perf-kit.mjs`, 1M one-minute bars, per-node ms from the
host's own badge, median of 5, cold host). First version → shipped:

| Node                                       | First   | Shipped | What changed                                                                                                                               |
| ------------------------------------------ | ------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `add` / `subtract` / `multiply` / `divide` | 25–31   | 4–7     | one loop per op, not a shared loop calling a callback (megamorphic); hand the buffer to `Float64Column` instead of `packColumn` copying it |
| `compare` / `compareColumns`               | 17 / 29 | 11 / 13 | the same, plus branch-free masking (`+(a > b) + (a − a) + (b − b)`)                                                                        |
| `and` / `or`                               | 42 / 37 | 22 / 18 | the same; the op alone is 7.7 ms, the rest is the graph appending two step outputs to the series first                                     |
| `events`                                   | 36      | 9       | count, then date only the newest `limit`                                                                                                   |
| `shareTrue` / `meanWhere`                  | 17 / 23 | 10 / 14 | read the packed buffer directly, branch-free counts                                                                                        |
| `percentile`                               | 163     | 22      | typed buffer, then two order statistics by quickselect instead of a sort (142 ms with the sort)                                            |
| `extremes` (unchanged floor)               | 19      | 14      | — run-to-run noise is about ±4 ms                                                                                                          |

**The catalogue's graphs, end to end** (`packages/financial/scripts/perf-graphs.mjs`,
2026-11-08, after #927 merged). The 23 catalogue graphs the kit can express
(the 8 "Works" and 15 of the 16 "Server adds"; #46 needs a gap-finding fold
that is not built), written as the slot requests an agent would send, timed
through `host.run` on 1M one-minute bars (695 one-day sessions for the session
studies). _First_ is each graph's first run, graphs in table order in one fresh
process, so only the earliest graph using an op meets it uncompiled (#24 and
#43 reuse #1's `rsi`, #45 reuses #23's cross); _warm_ is the median of 7 on a
fresh host after 5 passes over all 23; _nodes_ is the median, over the same 7,
of the host's own per-node timings summed. Run-to-run noise on this machine is
about ±30%.

| #   | Question                                                   | Steps | First ms | Warm ms | Nodes ms | Slowest node ms |
| --- | ---------------------------------------------------------- | ----- | -------- | ------- | -------- | --------------- |
| 1   | 14-day RSI now; overbought?                                | 3     | 127      | 70      | 69       | rsi 52          |
| 2   | Position inside Bollinger bands                            | 2     | 109      | 63      | 63       | pb 55           |
| 3   | % above 50 and 200 day averages                            | 8     | 180      | 138     | 133      | s50 44          |
| 4   | MACD and side of signal                                    | 6     | 160      | 108     | 103      | m 79            |
| 5   | Trend strength (ADX)                                       | 3     | 171      | 161     | 160      | dm 103          |
| 6   | ATR as % of price                                          | 4     | 96       | 58      | 53       | atr 28          |
| 8   | How unusual is volume today                                | 3     | 94       | 83      | 82       | z 56            |
| 10  | 30-day annualised volatility                               | 2     | 73       | 78      | 77       | hv 54           |
| 13  | Biggest one-bar drop and gain                              | 2     | 40       | 32      | 32       | ext 22          |
| 14  | Rolling 252-bar return line                                | 2     | 16       | 16      | 14       | ret 11          |
| 15  | Share of bars that closed up                               | 3     | 46       | 26      | 25       | ret 11          |
| 16  | One-bar 95% VaR                                            | 2     | 47       | 27      | 27       | var 13          |
| 23  | Last golden cross                                          | 2     | 87       | 77      | 74       | x 73            |
| 24  | Every time RSI fell below 30                               | 3     | 101      | 63      | 62       | rsi 43          |
| 26  | Did close break its 20-bar high                            | 4     | 272      | 237     | 236      | dc 204          |
| 27  | SuperTrend direction and last flip                         | 3     | 83       | 75      | 74       | st 66           |
| 28  | Bars with 3x volume and a >3% drop                         | 7     | 163      | 126     | 121      | avgv 41         |
| 29  | Close vs session VWAP                                      | 3     | 144      | 68      | 68       | vw 51           |
| 32  | Today's pivot points                                       | 8     | 198      | 122     | 120      | pp 99           |
| 43  | Average 10-bar return after RSI<30                         | 5     | 142      | 94      | 90       | rsi 49          |
| 44  | Hit rate of a higher close 5 bars after a lower-band break | 6     | 191      | 121     | 120      | bb 61           |
| 45  | 50/200 crossover vs buy and hold                           | 11    | 264      | 177     | 175      | x 76            |
| 48  | Flag possible unadjusted splits                            | 5     | 110      | 60      | 57       | big 18          |

All 23 as one request (97 slots, 88 distinct nodes once shared ones
like `rsi(14)` and `percentChange(1)` merge): 1905 ms, against
2083 ms for the 23 sent one by one.

What it showed:

- **The plan layer costs little.** Warm time is within 1–6 ms of the summed
  node timings on every graph; the time is in the studies. Calling the same
  studies directly (no plan) gives the same numbers (Donchian 181 ms, ADX
  120 ms, pivot points 133 ms, RSI 56 ms).
- **`percentile` was the one slow fold** (142 ms, a full sort for two
  values); now quickselect, 22 ms, checked against a sort on ties, runs, gaps
  and signed zeros. An organ-pipe input (rises then falls) defeats the
  median-of-three pivot and takes the sort fallback: ~79 ms at 1M rows
  (Layer-2 review), still under the old sort; the test covers that path.
- **The slowest graph is Donchian's 20-bar high (#26, ~230 ms)**, because
  `highestLowestValues` runs on core's general rolling `max`/`min` (~80 ms
  per column at 1M rows, against ~40 ms for `avg`). This is the standing note
  in PND_FINANCIAL_PLAN ("a monotonic-deque fast path for core's rolling
  min/max would lift stochastics/%R/Donchian ~2×"). **Done 2026-11-08** (see
  PND_FINANCIAL_PLAN, "Core rolling min/max fast path"): #26 237 → 118 ms.

**Left open:** [PND-PROCWINDOW], [PND-PROCMULTI] and [PND-PROCFAN], now
broken into tasks in [PND_PROCFIN_PLAN.md](PND_PROCFIN_PLAN.md).
