//! demo-graph: iced canvas front-end for the `graph_view` force layout.
//!
//! The canvas widget itself now lives in the library
//! (`graph_view::GraphCanvas`); this binary is just the embedding app:
//! it owns the data/layout/viewport, ticks the layout from a gated time
//! subscription, and applies the widget's [`GraphEvent`]s.
//!
//! Interactions: drag a node to move it (the layout keeps running around
//! it, the dragged node is pinned), click a node (press+release without
//! dragging) to "open" it — the demo has no note to open, so it records
//! the label in `last_opened` and prints it to stderr — drag empty space
//! to pan, mouse wheel zooms around the cursor, hovered nodes get a
//! pointer cursor.
//!
//! Animation economy: the time subscription exists **only** while the
//! layout is not settled or a gesture is active (see `subscription`).
//! Once [`ForceLayout::settled`] flips true the subscription is dropped
//! and the app idles at zero CPU until the next interaction.

use graph_view::{ForceLayout, GraphCanvas, GraphData, GraphEvent, GraphNode, Viewport};
use iced::{Element, Length, Subscription, Theme};
use std::collections::HashSet;
use std::time::Duration;

/// Assumed window size for the initial fit-to-view (the window is created
/// at exactly this size via `.window_size(..)` in `main`).
const WINDOW_W: f32 = 1200.0;
const WINDOW_H: f32 = 800.0;

const MIN_SCALE: f32 = 0.05;
const MAX_SCALE: f32 = 8.0;

#[derive(Debug, Clone)]
enum AppMessage {
    /// One simulation step (time subscription, ~60 Hz while !settled).
    Tick,
    /// A canvas widget event, wrapped via `From<GraphEvent>`.
    Graph(GraphEvent),
}

impl From<GraphEvent> for AppMessage {
    fn from(event: GraphEvent) -> Self {
        AppMessage::Graph(event)
    }
}

struct App {
    data: GraphData,
    layout: ForceLayout,
    degrees: Vec<usize>,
    /// World→screen transform (`screen = world * scale + offset`,
    /// canvas-relative pixels; the canvas fills the whole window).
    viewport: Viewport,
    dragging: Option<usize>,
    /// World position the dragged node is pinned to.
    drag_world: (f32, f32),
    panning: bool,
    /// Last canvas-relative pan position, for delta computation from the
    /// widget's absolute `Pan{pos}` events.
    pan_last: Option<(f32, f32)>,
    /// Label of the last clicked node (`OpenNode`), for demo visibility.
    /// The demo window title is a static string (see `main`), so this is
    /// surfaced via `eprintln!` in `update` rather than the title bar.
    last_opened: Option<String>,
}

fn boot() -> App {
    let data = demo_data();
    let layout = ForceLayout::new(&data);
    let degrees = data.degrees();

    // Fit the seeded circle into the window with an 80px margin, once at
    // boot (the known limit: later window resizes do not refit). This is
    // the pre-extraction fit expressed via `Viewport::fit`: fit into the
    // margin-reduced box, then shift by the margin and clamp the scale
    // to the demo's zoom range.
    let mut viewport = Viewport::fit(
        layout.positions(),
        (WINDOW_W - 80.0, WINDOW_H - 80.0),
    );
    viewport.offset.0 += 40.0;
    viewport.offset.1 += 40.0;
    viewport.scale = viewport.scale.clamp(MIN_SCALE, MAX_SCALE);

    App {
        data,
        layout,
        degrees,
        viewport,
        dragging: None,
        drag_world: (0.0, 0.0),
        panning: false,
        pan_last: None,
        last_opened: None,
    }
}

fn tick(app: &mut App) {
    app.layout.tick(&app.data);
    // The dragged node is pinned: ticking must not fight the pointer.
    if let Some(idx) = app.dragging {
        app.layout.set_position(idx, app.drag_world);
    }
}

fn update(app: &mut App, message: AppMessage) {
    match message {
        AppMessage::Tick | AppMessage::Graph(GraphEvent::Tick) => tick(app),
        AppMessage::Graph(GraphEvent::DragNode { idx, pos }) => {
            let world = app.viewport.to_world(pos);
            app.dragging = Some(idx);
            app.drag_world = world;
            app.layout.set_position(idx, world);
        }
        AppMessage::Graph(GraphEvent::DragEnd) => app.dragging = None,
        AppMessage::Graph(GraphEvent::OpenNode(idx)) => {
            // Demo stand-in for "open this note": record + log the label.
            // (A real embedding app would map idx -> note id here.)
            let label = app
                .data
                .nodes
                .get(idx)
                .map(|n| format!("{} ({})", n.label, n.id))
                .unwrap_or_else(|| format!("<no node at index {idx}>"));
            app.last_opened = Some(label.clone());
            eprintln!("graph demo: OpenNode({idx}) -> {label}");
        }
        AppMessage::Graph(GraphEvent::PanStart { pos }) => {
            app.panning = true;
            app.pan_last = Some(pos);
        }
        AppMessage::Graph(GraphEvent::Pan { pos }) => {
            if let Some(last) = app.pan_last {
                app.viewport.offset.0 += pos.0 - last.0;
                app.viewport.offset.1 += pos.1 - last.1;
            }
            app.pan_last = Some(pos);
        }
        AppMessage::Graph(GraphEvent::PanEnd) => {
            app.panning = false;
            app.pan_last = None;
        }
        AppMessage::Graph(GraphEvent::Zoom { delta, cursor }) => {
            // `delta` is the multiplicative factor from the canvas
            // (already clamped per-event); keep the world point under
            // the cursor fixed on screen and clamp the scale range.
            let world = app.viewport.to_world(cursor);
            app.viewport.scale =
                (app.viewport.scale * delta).clamp(MIN_SCALE, MAX_SCALE);
            app.viewport.offset = (
                cursor.0 - world.0 * app.viewport.scale,
                cursor.1 - world.1 * app.viewport.scale,
            );
        }
    }
}

fn view(app: &App) -> Element<'_, AppMessage> {
    let graph = GraphCanvas {
        data: &app.data,
        layout: &app.layout,
        degrees: &app.degrees,
        viewport: app.viewport,
    };
    iced::widget::canvas(graph)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// The animation loop, gated: at most one 16ms time subscription while the
/// layout is unsettled or a drag/pan gesture is active, none otherwise.
/// This is the CPU-economy requirement made structural — when
/// `settled()` the app receives no ticks and iced redraws nothing.
fn subscription(app: &App) -> Subscription<AppMessage> {
    if app.layout.settled() && app.dragging.is_none() && !app.panning {
        Subscription::none()
    } else {
        iced::time::every(Duration::from_millis(16)).map(|_| AppMessage::Tick)
    }
}

// ---------------------------------------------------------------------------
// Demo data: synthetic, fully deterministic (hand-rolled LCG, no `rand`).
// ---------------------------------------------------------------------------

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 11
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn demo_data() -> GraphData {
    const N: usize = 150;
    let mut rng = Lcg(42);
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    let add = |seen: &mut HashSet<(usize, usize)>, a: usize, b: usize| {
        if a != b {
            seen.insert((a.min(b), a.max(b)));
        }
    };

    // A few hubs (nodes 0..5) with many links each — these start out
    // labelled (degree >= LABEL_DEGREE) and drawn largest.
    for hub in 0..5 {
        for _ in 0..18 {
            let target = rng.below(N);
            add(&mut seen, hub, target);
        }
    }
    // Background random-ish edges.
    for _ in 0..260 {
        let (a, b) = (rng.below(N), rng.below(N));
        add(&mut seen, a, b);
    }

    let mut edges: Vec<(usize, usize)> = seen.into_iter().collect();
    edges.sort_unstable(); // HashSet order -> stable, reproducible graph

    GraphData::new(
        (0..N)
            .map(|i| GraphNode::new(format!("note-{i:03}"), format!("Note {i:03}")))
            .collect(),
        edges,
    )
}

fn main() -> iced::Result {
    iced::application(boot, update, view)
        .title("Graph View — demo")
        .theme(Theme::Dark)
        .window_size((WINDOW_W, WINDOW_H))
        .subscription(subscription)
        .run()
}
