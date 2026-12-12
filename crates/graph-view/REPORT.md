# graph-view — wave-1 subagent E report

Standalone Cargo project: deterministic force-directed layout (lib) + iced canvas demo (bin `demo-graph`). No file IO, no dependency on other agents' crates. Everything lives in `/tmp/opencode/wave1/graph-view`.

## ⚠ Compile/test status: NOT VERIFIED LOCALLY

**Stopped by orchestrator order due to laptop overload — no cargo command was run in the final round, and this report claims no verified build.** The code below is finished as written, but the final on-disk form has not been re-verified after the stop order. (Exploratory in-session runs earlier in development are *not* relied on here; treat all status as unverified pending the runs below.)

**The main orchestrator / CI must run, in `/tmp/opencode/wave1/graph-view`:**

```bash
cargo test --lib        # 7 unit tests in src/lib.rs must pass
cargo check --all-targets   # lib + demo-graph bin must type-check (iced 0.14)
# recommended extras, time permitting:
cargo test              # also builds the bin test harness (0 tests expected)
cargo run --bin demo-graph   # GUI smoke test: window opens, graph animates then settles; Ctrl-C / close to quit
```

Notes for whoever runs these: first build downloads + compiles ~379 crates (iced/wgpu) — expect several minutes and ~1–2 GB in `target/`. `/tmp` on this laptop is a 3.9G tmpfs shared across wave-1 agents; `[profile.dev] debug = 0, incremental = false` in `Cargo.toml` exists solely to make the dev build fit there (see Blockers) and may be removed on a machine with room.

### Known risks (code read back by author; none confirmed fixed/unfixed without a build)

1. **iced 0.14 API surface in `src/main.rs` was written against the locally fetched iced 0.14 registry sources** (`canvas::Program` with `update -> Option<canvas::Action<Message>>`, `Action::publish/capture/request_redraw`, `iced::time::every`, `iced::application(boot, update, view)` builder). The concrete impl is `impl Program<AppMessage> for GraphCanvas<'_>` (non-generic — an earlier generic-over-`Message` draft was wrong and was corrected in source, but the corrected form is exactly what CI must re-confirm). Borrowed snapshot (`GraphCanvas<'a>` holding slices into app state, passed to `iced::widget::canvas(...)` in `view`) is the main lifetime risk if iced's widget tree demands more than the code assumes.
2. **`smol` feature choice:** iced 0.14 only provides `iced::time::every` on tokio/smol backends (thread-pool's `time` module is empty in the fetched sources). `Cargo.toml` enables `features = ["canvas", "smol"]` on the single `iced` dependency (no tokio, per constraints). Backend selection precedence in iced_futures is tokio > smol > thread-pool, so `smol` should be picked — CI `cargo check --all-targets` will confirm `iced::time::every` resolves.
3. **`settled()` semantics deviate from the literal spec** ("max velocity below epsilon"): shipped code requires max speed `< SETTLE_EPSILON` **and** last tick's max total force `< SETTLE_FORCE_EPSILON`. Reason (found by reading/probing during development): a freshly seeded layout has zero velocities but stretched springs, so velocity-only `settled()` is true at boot and a gated subscription would never start ticking. Test `fresh_layout_is_not_settled` pins this; it is among the tests CI must run.
4. **Settle-time heuristics were tuned from a standalone probe** (deleted; see Perf). The 150-node demo graph was observed to need ~1.2k ticks to settle — the bulk relaxation is a slow collective mode, so tunnelling constants may need re-tuning if CI finds a test bound exceeded (`settles_eventually_for_small_spring_graph` allows 2,000 ticks for a 4-node graph).
5. **GUI behaviour is unverified in final form:** drag/pan/zoom/hover, label LOD, and the gated subscription are implemented as described below but only a CI/manual launch can confirm event routing (`cursor.position_in(bounds)`, `Action::publish(...).and_capture()`) behaves as expected at runtime. The demo also assumes the canvas is the full-window root widget (coordinates are canvas-relative) and fits the viewport once for the initial 1200×800 window — window *resize* does not refit (pan/zoom still work).
6. **Disk:** if CI runs on this laptop's `/tmp`, a cold build may again hit "No space left on device" alongside other agents' `target/` dirs; the slim dev profile mitigates but does not eliminate this. Prefer running verification on a machine/CI with real disk.

No `demo-graph` (or cargo/rustc) process was left running by this subagent at stop time.

## Files

| File | Contents |
|---|---|
| `Cargo.toml` | Package `graph-view` (lib `graph_view` + bin `demo-graph`). Only dependency: `iced 0.14` with features `canvas`, `smol` (see Deps in Integration). Slim `[profile.dev]` as discussed above. |
| `src/lib.rs` (367 lines) | `GraphNode`, `GraphData`, `ForceLayout`, force-model constants, 7 unit tests. |
| `src/main.rs` (443 lines) | `demo-graph`: iced app, `GraphCanvas` canvas `Program`, interactions, gated time subscription, synthetic 150-node demo data (hand-rolled LCG). |
| `Cargo.lock` | Generated during development builds. |
| `.gitignore` | `/target`. |

## Lib API (verbatim from `src/lib.rs`)

```rust
pub const SPRING_K: f32 = 0.03;
pub const REST_LENGTH: f32 = 120.0;
pub const REPULSION: f32 = 5_000.0;
pub const REPULSION_SOFTENING: f32 = 100.0;
pub const CENTER_K: f32 = 0.002;
pub const DAMPING: f32 = 0.85;
pub const MAX_VELOCITY: f32 = 15.0;
pub const SETTLE_EPSILON: f32 = 0.15;
pub const SETTLE_FORCE_EPSILON: f32 = 0.3;

pub struct GraphNode {
    pub id: String,
    pub label: String,
}
impl GraphNode {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self;
}

pub struct GraphData {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<(usize, usize)>,   // node indices, see note below
}
impl GraphData {
    pub fn new(nodes: Vec<GraphNode>, edges: Vec<(usize, usize)>) -> Self;
    pub fn degrees(&self) -> Vec<usize>;   // per-node link count, skips invalid/self edges
}

pub struct ForceLayout { /* positions, velocities, last max-force */ }
impl ForceLayout {
    pub fn new(data: &GraphData) -> Self;
    pub fn tick(&mut self, data: &GraphData);
    pub fn positions(&self) -> &[(f32, f32)];
    pub fn settled(&self) -> bool;
    pub fn set_position(&mut self, idx: usize, pos: (f32, f32));
}
```

**Edge representation decision:** index-based (`Vec<(usize, usize)>`). Rationale: the caller already maintains an index mapping note ids → positions; converting once at index-build time means the O(n²) inner loop never does string/hash lookups. Self-loops and out-of-range indices are ignored by simulation and `degrees()`; duplicate edges act as parallel springs (deduplicate at index-build if unwanted).

**Tests written** (deterministic, no timing assertions; CI to execute): connected nodes move closer; disconnected nodes stay apart under repulsion; small spring graph settles eventually; determinism (two layouts from same data, 50 ticks, identical positions); fresh layout is not settled; empty/single-node safety; `set_position` out-of-range + invalid edges + degrees.

## Force model

Per tick (fixed step 1, all forces from one snapshot, then integrate — Jacobi-style, in `ForceLayout::tick`):

- **Spring** per edge: `SPRING_K * (dist − REST_LENGTH)` along the edge. Attractive when stretched, repulsive when compressed.
- **Repulsion** per node pair: `REPULSION / (dist² + REPULSION_SOFTENING)` — Coulomb-like with softening so coincident nodes stay finite (exact coincidences separate deterministically along +x).
- **Centering**: `CENTER_K * position` toward origin — keeps repulsion from flinging the graph away; also defines the disconnected-pair equilibrium (~170 units apart for an isolated pair).
- **Integrate**: `v = (v + F) * DAMPING`, speed capped at `MAX_VELOCITY`, `p += v`. The cap keeps close-node repulsion spikes from exploding the sim.

| Constant | Value | Why |
|---|---|---|
| `SPRING_K` | 0.03 | At 100 u stretch → force 3.0/tick. Lively but stable with damping 0.85; lone-pair equilibrium ≈130 u (spring inward balances repulsion outward) — slightly above `REST_LENGTH`, typical for force layouts. |
| `REST_LENGTH` | 120.0 | Target visual edge length in layout units (before demo zoom scaling). |
| `REPULSION` | 5_000.0 | At 120 u apart: 0.35/tick outward (gentle); at 20 u: ~10/tick (strong uncrowding, tamed by velocity cap). |
| `REPULSION_SOFTENING` | 100.0 (=10²) | Bounds force at coincidence to 50.0 instead of ∞. |
| `CENTER_K` | 0.002 | Weak gravity: at radius 700 → 1.4/tick inward; anchors the graph without noticeably compressing it (vs typical spring forces ~3). |
| `DAMPING` | 0.85 | 15%/tick energy loss. Lower values (0.7–0.75) were probed during development and settled *slower* (overdamped creep), hence 0.85. |
| `MAX_VELOCITY` | 15.0 u/tick | Stability cap; also bounds fly-across-screen speed after drag-release. |
| `SETTLE_EPSILON` | 0.15 u/tick | At demo fit-zoom ≈0.1 px/frame — invisible. |
| `SETTLE_FORCE_EPSILON` | 0.3 force/tick | Equilibrium gate for `settled()`; see deviation note under Known risks #3. |

**Determinism:** no HashMap iteration, no parallelism, no clock, no rand. `new` seeds node `i` at angle `2πi/n − π/2`, radius `60·√n` (n=1 → origin). Same input ⇒ bit-identical trajectories (asserted by test).

**Settle time (probed during development, unverified — re-check in CI):** the 4-node test graph settles well within its 2,000-tick bound; the 150-node demo graph needed ~1,202 ticks (~20 s at 60 Hz), mostly sub-perceptual creep after the visible relaxation — loosening thresholds/damping changed this little because the slow mode is stiffness-bound (collective graph-wide relaxation). If the app wants a harder freeze sooner, add a tick budget by policy downstream.

## Demo (`demo-graph`, src/main.rs)

- **Drawing** (`GraphCanvas` implements `iced::widget::canvas::Program<AppMessage>`): edges as 1px lines at constant alpha 0.35 (edges are unweighted in `GraphData`; weight→alpha would slot in at the single stroke construction in `draw`); nodes as filled circles sized by degree (`radius_px = 4 + 0.9·min(degree,14)`, screen-space so grabbable at any zoom); hovered/dragged node orange with a ring stroke.
- **Label LOD rule** (constants `LABEL_ZOOM = 1.0`, `LABEL_DEGREE = 8`): label shown iff `scale ≥ LABEL_ZOOM` **or** `degree ≥ LABEL_DEGREE` **or** node is hovered/dragged. At initial fit (scale < 1) only hubs with degree ≥ 8 are labelled (in dev probing, 9 of 150 nodes; planted hubs reach degree 22).
- **Interactions:** drag node (press within disc radius + 6px slack; node pinned via `set_position` on every pointer move **and** re-pinned after every tick while dragging, so the sim runs around it but never fights the pointer); drag empty space to pan; wheel zoom around cursor (world point under cursor stays fixed; scale clamped 0.05–8.0); pointer cursor over nodes, grabbing while dragging/panning (`mouse_interaction`, same hit test). Hover/drag transient state lives in the canvas `Program::State` (`CanvasState`); layout/viewport mutations go through messages (`AppMessage::Tick/DragNode/DragEnd/PanStart/Pan/PanEnd/Zoom`) to the owning app — the pattern an app shell should copy.
- **Animation loop (CPU economy, structural):**
  ```rust
  fn subscription(app: &App) -> Subscription<AppMessage> {
      if app.layout.settled() && app.dragging.is_none() && !app.panning {
          Subscription::none()
      } else {
          iced::time::every(Duration::from_millis(16)).map(|_| AppMessage::Tick)
      }
  }
  ```
  Settled + no gesture ⇒ no subscription, no ticks, no redraws.
- **Demo data:** 150 nodes (`Note 000`…), ~333 edges (dev-probed count). Deterministic hand-rolled LCG (seed 42): 5 hubs × 18 link attempts + 260 random pairs, deduplicated via `HashSet` then **sorted** (identical graph across runs despite HashSet iteration order). No `rand` crate.

## Performance notes (2000 nodes) — indicative, to be re-measured in CI

During development a throwaway probe (standalone `rustc -O` build of `src/lib.rs`, deleted afterwards) measured ~19 ms/tick optimized at 2000 nodes / 6000 edges on this laptop (~257 ms/tick under dev opt-level 0 — do not judge large graphs by the dev profile). Implications to re-confirm in CI:

- Complexity is O(n² + m)/tick by design (2M pairs at n=2000). At ~19 ms/tick a 60 Hz loop overruns at n=2000 — **tick at 30 Hz for large graphs** (33 ms budget); motion just plays slower, nothing breaks. At n≤500 optimized tick cost should be ≲1.5 ms and 60 Hz comfortable. Demo (150 nodes) is ≲0.1 ms/tick optimized.
- **No spatial grid, deliberately:** it would change the force field (long-range repulsion is part of the look) and complicate exact determinism. YAGNI at the stated ≤2000-node requirement; `tick`'s signature leaves room to add one later behind the same API.
- Rendering: one canvas `Path` per edge/node per frame with geometry rebuilt every redraw — fine at demo scale; at 2000 nodes the shell should consider a single multi-segment edge path and/or `canvas::Cache` cleared on tick.

## Integration notes for the app shell

1. **Feed real data:** from the notes index build `GraphData { nodes: index.order().map(|id| GraphNode::new(id, title(id))), edges: links mapped id→index }`, deduplicating edges. Call `ForceLayout::new(&data)` once per graph session; rebuild (or rely on `tick`'s resize-seeding) when the node set changes wholesale. `tick` tolerates count changes (new indices seeded on the circle, surplus dropped) but index *reordering* teleports nodes — rebuild on reorder.
2. **Tick loop:** exactly the demo's gated-subscription pattern above. On `Tick`: `layout.tick(&data)`, then re-pin the dragged node if any (`layout.set_position(idx, drag_world)`); refresh `data.degrees()` only when edges change (cache it in app state, as the demo does, for node sizing/labels).
3. **Coordinate transform:** demo uses `screen = world * scale + offset` with the canvas as full-window root widget; initial fit computed from position bounds for a fixed 1200×800 window. Copy `GraphCanvas`'s structure: snapshot borrowed from app state in `view()` (zero-copy per frame), raw canvas events → messages, app owns layout + viewport.
4. **Deps:** only `iced 0.14`, with features `canvas` (widget module is feature-gated in 0.14, not in defaults) and `smol` (`iced::time::every` exists only on tokio/smol backends; smol chosen to honour the no-tokio constraint — a feature of the same single dependency, no new direct crate). The shell needs the same two features in its own `Cargo.toml`.
5. **Initial view:** `ForceLayout::new` + the demo's fit-to-bounds snippet (positions min/max → scale/offset) gives a sane first frame at any graph size.

## Limits / blockers

- **Verification blocked by orchestrator stop order (laptop overload)** — see top of this report for the exact commands CI must run and the known risks. This is the primary blocker.
- **`/tmp` disk pressure:** 3.9G tmpfs shared across wave-1 agents; a cold iced+wgpu build needs ~1–2 GB in `target/`. The slim `[profile.dev]` in `Cargo.toml` mitigates; removing it on a roomy machine is fine.
- **Settle tail:** large graphs take ~10³ ticks to fully settle (probed); subscription stops correctly afterwards, but a hard freeze sooner requires a downstream tick budget.
- **Resize:** viewport fit is computed once for the initial window size; resizing afterwards does not refit. Shell should refit/preserve centre on resize events.
- **Labels** can overlap at high zoom (no collision avoidance; all labelled once `scale ≥ 1.0`).
- **No weighted edges** (alpha constant), **no touch gestures**, **no enter/exit animation** — extension points, none required.
- **Minimal API (ponytail):** no `velocities()` getter, no spatial grid, no `rand`, no runtime deps in the lib.
- Demo assumes desktop mouse input and a dark theme for its fixed canvas colours.

---

## WAVE 2B — widget extraction (appended; integrator codes against this section)

**Status: NOT VERIFIED LOCALLY (no cargo run this round, per laptop constraint).** CI must run, from the workspace root (`~/Documents/notes`):

```bash
cargo test -p graph-view --lib            # layout tests + Viewport::fit tests
cargo check -p graph-view --all-targets   # lib (widget) + demo-graph bin
```

**Preserved intact:** the wave-2 audit fixes from commit `7b606b2` in `src/lib.rs` — `set_position` invalidating `max_force` (`= f32::INFINITY`) and the empty-layout `max_force = 0.0` in `new()`, plus their tests (`set_position_invalidates_settled`, `empty_layout_is_settled_immediately`) — were present on read-back and are untouched. The lib.rs diff this round is only: `pub mod widget;` + one `pub use widget::{...}` re-export line. All pre-existing layout tests remain.

### What moved

Everything canvas-related left `src/main.rs` for the new library module **`src/widget.rs`** (re-exported at the crate root): `Viewport`, `GraphCanvas`, `CanvasState`, `GraphEvent`, the `canvas::Program` impl, `node_radius`, and the LOD constants. The demo is now only an embedding app (state + tick/viewport policy + subscription + demo data) and behaves as before (see Demo preservation).

### Final public signatures (verbatim — code against exactly this)

```rust
// crate root re-exports (also available as graph_view::widget::*):
pub use widget::{
    node_radius, CanvasState, GraphCanvas, GraphEvent, Viewport, LABEL_DEGREE, LABEL_ZOOM,
};

pub const LABEL_ZOOM: f32 = 1.0;      // labels for all nodes at/above this viewport scale
pub const LABEL_DEGREE: usize = 8;    // labels for hubs at/above this degree, any zoom
pub fn node_radius(degree: usize) -> f32;   // 4.0 + 0.9 * min(degree, 14), screen px

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub scale: f32,
    pub offset: (f32, f32),           // screen = world * scale + offset
}
impl Viewport {
    pub fn fit(positions: &[(f32, f32)], size: (f32, f32)) -> Self;
    pub fn to_screen(&self, world: (f32, f32)) -> (f32, f32);
    pub fn to_world(&self, screen: (f32, f32)) -> (f32, f32);
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GraphEvent {
    Tick,                                            // never published by the canvas; app-side only
    DragNode { idx: usize, pos: (f32, f32) },        // pos: canvas-relative cursor, on press + each move
    DragEnd,
    OpenNode(usize),                                 // click: press+release within CLICK_THRESHOLD_PX on same node (since 41b3f85); app opens the note
    PanStart { pos: (f32, f32) },                    // pos: canvas-relative press point
    Pan { pos: (f32, f32) },                         // pos: canvas-relative CURRENT pointer pos (absolute)
    PanEnd,
    Zoom { delta: f32, cursor: (f32, f32) },         // delta: multiplicative factor, canvas-clamped [0.5, 2.0]; cursor: canvas-relative anchor
}

#[derive(Debug, Clone, Default)]
pub struct CanvasState {                 // the Program::State
    pub hovered: Option<usize>,
    pub dragging: Option<usize>,         // node index; NO grab offset (node centres on cursor, as demo)
    pub panning_last: Option<iced::Point>,
}

#[derive(Debug, Clone, Copy)]
pub struct GraphCanvas<'a> {
    pub data: &'a GraphData,
    pub layout: &'a ForceLayout,
    pub degrees: &'a [usize],
    pub viewport: Viewport,              // copied snapshot taken in view()
}

impl<Message> iced::widget::canvas::Program<Message> for GraphCanvas<'_>
where
    Message: From<GraphEvent>,
{
    type State = CanvasState;
    // update(): mouse/wheel -> Option<Action<Message>> publishing the GraphEvents above.
    // draw(): viewport-transformed edges, degree-sized circles, LOD labels, hover/drag highlight.
    // mouse_interaction(): Pointer over node, Grabbing while dragging/panning.
}
```

**Required embedder glue:** the app's message type must implement `From<GraphEvent>` (conventionally a `Msg::Graph(GraphEvent)` variant + `#[derive...] impl From<GraphEvent> for Msg`). The canvas publishes `Message::from(GraphEvent::…)`; `GraphEvent::Tick` exists for the app's own subscription to send through the same channel but is never emitted by the canvas `update()`.

**`Viewport::fit` semantics (the one form chosen — associated fn, no free fn):** bounds = min/max over *all* positions; `scale = min(size.x/span.x, size.y/span.y)` considering only axes with span > 0 (zero-span axis does not constrain); `offset` centres the bounds midpoint: `offset = (size/2 − mid·scale)` per axis. No margin, no scale clamp inside `fit`. Edge cases: empty positions → `scale = 1.0, offset = (0.0, 0.0)`; single/coincident points → `scale = 1.0`, point centred. Assumes finite positions and `scale != 0.0` for `to_world`. New pure tests in `widget.rs`: `fit_empty_is_identity`, `fit_single_point_centres_at_scale_one`, `fit_two_points_centroid_maps_to_centre` (numerical, incl. round-trip), `fit_zero_span_axis_does_not_constrain`, `fit_uses_all_points_extremes` — all deterministic f32-epsilon asserts.

**Event semantics the integrator must match:**
- All `pos`/`cursor` values are **canvas-relative screen pixels** (origin at canvas bounds top-left). Convert to world with `viewport.to_world(pos)` before `layout.set_position(...)`.
- `Pan{pos}` is **absolute**, not a delta (deviation from the demo's internal `Pan(dx,dy)` message): record `PanStart.pos` (and each `Pan.pos`) in app state and apply `offset += pos − last`.
- `Zoom.delta` is a **multiplicative factor** (~1.13/notch, clamped [0.5, 2.0] by the canvas per event), not raw wheel units. Keep the world point under `cursor` fixed (demo code in `src/main.rs` is the reference implementation) and clamp the app's own scale range.
- Dragging has **no grab offset**: on press the app sets the node position to the world point under the cursor (demo behaviour preserved); re-pin via `set_position` after every tick while dragging so the sim doesn't fight the pointer.
- Click vs drag: a press released within `CLICK_THRESHOLD_PX` of the press point and still hitting the same node publishes `OpenNode(idx)` instead of `DragEnd` (since `41b3f85`; `src/widget.rs:188`, published at `src/widget.rs:365`); no drag-state cleanup is needed for a click. The app's `Message::Graph` arm opens `graph_data.nodes[idx]` in Editor mode (`crates/app/src/lib.rs:2880`).

### Demo preservation notes (`src/main.rs` refactored, same behaviour)

- App state now holds `viewport: Viewport` (was `offset`+`scale` fields) plus `pan_last: Option<(f32,f32)>` for absolute-`Pan` delta computation; `dragging`/`drag_world`/`panning` unchanged. `AppMessage` is now `Tick | Graph(GraphEvent)` with the `From<GraphEvent>` impl; `update` handles `GraphEvent::Tick` identically to `Tick` (shared `tick()` helper: `layout.tick(&data)` then re-pin dragged node via `set_position`).
- Boot fit preserved: `Viewport::fit(positions, (1200−80, 800−80))`, then `offset += (40, 40)` (the old 80px margin) and scale clamped to the demo's `[0.05, 8.0]` — identical framing for the demo graph. **Resize refit remains the caller's job** (documented limit): neither widget nor demo refits on window resize; embedders should call `Viewport::fit` on first frame/resize if they want refitting.
- Gated time subscription unchanged (`iced::time::every(16ms)` only while `!settled()` or a gesture is active). Demo data generation (LCG seed 42, hubs, sorted edges) byte-identical. `main()` unchanged. Widget code removed from the binary: node-radius/LOD logic, hit-testing, drawing, cursor interaction now come from the lib with identical constants/colours/thresholds.

### Deviations from the stage-A sketch (deliberate, integrator please note)

1. `Program` impl carries the bound `Message: From<GraphEvent>` (sketch omitted it; required for a generic `Message` to construct/publish `GraphEvent`s).
2. `CanvasState.dragging` is `Option<usize>` with no grab-offset field — mirrors demo exactly (node centres on cursor).
3. `Pan{pos}` absolute-position semantics (above) instead of the demo's internal delta message.
4. `Viewport::fit` has no margin/clamp (demo applies both); added `to_screen`/`to_world` helpers and `LABEL_ZOOM`/`LABEL_DEGREE`/`node_radius` as public lib items so embedders share the demo's exact thresholds/sizing.

### Known risks to verify in CI (this round was documentation/code-only, no cargo)

- iced 0.14 `canvas::Program<Message>` generic impl with `From` bound + borrowed `GraphCanvas<'_>` inside `Element` — the main type-check risk (`cargo check -p graph-view --all-targets`).
- Runtime event routing (hit-test vs. last-view snapshot, `cursor.position_in(bounds)`, `Action::publish(...).and_capture()`) — needs the demo GUI smoke run.
- `Viewport::fit` test expectations were hand-computed; run `cargo test -p graph-view --lib` to confirm.
