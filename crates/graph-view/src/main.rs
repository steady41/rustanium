//! demo-graph: iced canvas front-end for the `graph_view` force layout.
//!
//! Interactions: drag a node to move it (the layout keeps running around
//! it, the dragged node is pinned), drag empty space to pan, mouse wheel
//! zooms around the cursor, hovered nodes get a pointer cursor.
//!
//! Animation economy: the time subscription exists **only** while the
//! layout is not settled or a gesture is active (see `subscription`).
//! Once [`ForceLayout::settled`] flips true the subscription is dropped
//! and the app idles at zero CPU until the next interaction.

use graph_view::{ForceLayout, GraphData, GraphNode};
use iced::mouse::{Button, Cursor, Event as MouseEvent, Interaction, ScrollDelta};
use iced::widget::canvas::{self, Action, Path, Program, Stroke, Style, Text};
use iced::{Color, Element, Event, Length, Pixels, Point, Rectangle, Subscription, Theme};
use std::collections::HashSet;
use std::time::Duration;

/// Assumed window size for the initial fit-to-view (the window is created
/// at exactly this size via `.window_size(..)` in `main`).
const WINDOW_W: f32 = 1200.0;
const WINDOW_H: f32 = 800.0;

/// Label LOD thresholds. A node's label is drawn only if at least one holds:
/// the view is zoomed in (`scale >= LABEL_ZOOM`), the node is a hub
/// (`degree >= LABEL_DEGREE`), or it is hovered/dragged. At the initial
/// fit for the demo graph (scale < 1) only hubs are labelled, which keeps
/// the opening view readable; zooming past 1.0× fades every label in.
const LABEL_ZOOM: f32 = 1.0;
const LABEL_DEGREE: usize = 8;
const MIN_SCALE: f32 = 0.05;
const MAX_SCALE: f32 = 8.0;

#[derive(Debug, Clone)]
enum AppMessage {
    /// One simulation step (time subscription, ~60 Hz while !settled).
    Tick,
    /// A node drag move (canvas-relative
    DragNode(usize, Point),
    DragEnd,
    PanStart,
    Pan(f32, f32),
    PanEnd,
    /// Zoom around a canvas-relative point by a multiplicative factor.
    Zoom(Point, f32),
}

struct App {
    data: GraphData,
    layout: ForceLayout,
    degrees: Vec<usize>,
    /// Screen transform: `screen = world * scale + offset`
    /// (canvas-relative pixels; the canvas fills the whole window).
    offset: (f32, f32),
    scale: f32,
    dragging: Option<usize>,
    /// World position the dragged node is pinned to.
    drag_world: (f32, f32),
    panning: bool,
}

fn boot() -> App {
    let data = demo_data();
    let layout = ForceLayout::new(&data);
    let degrees = data.degrees();

    // Fit the seeded circle into the window with an 80px margin.
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for &(x, y) in layout.positions() {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let scale = ((WINDOW_W - 80.0) / span_x)
        .min((WINDOW_H - 80.0) / span_y)
        .clamp(MIN_SCALE, MAX_SCALE);
    let offset = (
        (WINDOW_W - span_x * scale) / 2.0 - min_x * scale,
        (WINDOW_H - span_y * scale) / 2.0 - min_y * scale,
    );

    App {
        data,
        layout,
        degrees,
        offset,
        scale,
        dragging: None,
        drag_world: (0.0, 0.0),
        panning: false,
    }
}

fn update(app: &mut App, message: AppMessage) {
    match message {
        AppMessage::Tick => {
            app.layout.tick(&app.data);
            // The dragged node is pinned: ticking must not fight the pointer.
            if let Some(idx) = app.dragging {
                app.layout.set_position(idx, app.drag_world);
            }
        }
        AppMessage::DragNode(idx, rel) => {
            let world = (
                (rel.x - app.offset.0) / app.scale,
                (rel.y - app.offset.1) / app.scale,
            );
            app.dragging = Some(idx);
            app.drag_world = world;
            app.layout.set_position(idx, world);
        }
        AppMessage::DragEnd => app.dragging = None,
        AppMessage::PanStart => app.panning = true,
        AppMessage::Pan(dx, dy) => {
            app.offset.0 += dx;
            app.offset.1 += dy;
        }
        AppMessage::PanEnd => app.panning = false,
        AppMessage::Zoom(rel, factor) => {
            // Keep the world point under the cursor fixed on screen.
            let world = (
                (rel.x - app.offset.0) / app.scale,
                (rel.y - app.offset.1) / app.scale,
            );
            app.scale = (app.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
            app.offset = (
                rel.x - world.0 * app.scale,
                rel.y - world.1 * app.scale,
            );
        }
    }
}

fn view(app: &App) -> Element<'_, AppMessage> {
    let graph = GraphCanvas {
        nodes: &app.data.nodes,
        edges: &app.data.edges,
        degrees: &app.degrees,
        positions: app.layout.positions(),
        offset: app.offset,
        scale: app.scale,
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
// Canvas program: draws a snapshot of the layout, translates raw canvas
// events into `Message`s for the app (which owns the layout + viewport).
// ---------------------------------------------------------------------------

fn node_radius(degree: usize) -> f32 {
    // Screen-space pixels, deliberately zoom-independent so nodes stay
    // grabbable at any zoom; bigger for higher-degree nodes, capped.
    4.0 + (degree.min(14) as f32) * 0.9
}

struct GraphCanvas<'a> {
    nodes: &'a [GraphNode],
    edges: &'a [(usize, usize)],
    degrees: &'a [usize],
    positions: &'a [(f32, f32)],
    offset: (f32, f32),
    scale: f32,
}

impl<'a> GraphCanvas<'a> {
    fn screen(&self, world: (f32, f32)) -> Point {
        Point::new(
            world.0 * self.scale + self.offset.0,
            world.1 * self.scale + self.offset.1,
        )
    }

    /// Nearest node whose (slightly padded) disc contains `rel`, if any.
    fn hit(&self, rel: Point) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (i, &p) in self.positions.iter().enumerate() {
            let s = self.screen(p);
            let d = (s.x - rel.x).powi(2) + (s.y - rel.y).powi(2);
            let r = node_radius(self.degrees.get(i).copied().unwrap_or(0)) + 6.0;
            if d <= r * r && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }
}

/// Transient interaction state owned by the canvas widget.
#[derive(Default)]
struct CanvasState {
    hovered: Option<usize>,
    dragging: Option<usize>,
    panning_last: Option<Point>,
}

impl Program<AppMessage> for GraphCanvas<'_> {
    type State = CanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<AppMessage>> {
        let to_rel = |p: Point| Point::new(p.x - bounds.x, p.y - bounds.y);
        match event {
            Event::Mouse(MouseEvent::CursorMoved { position }) => {
                let rel = to_rel(*position);
                if let Some(idx) = state.dragging {
                    state.hovered = Some(idx);
                    return Some(Action::publish(AppMessage::DragNode(idx, rel)).and_capture());
                }
                if let Some(last) = state.panning_last {
                    state.panning_last = Some(rel);
                    let msg = AppMessage::Pan(rel.x - last.x, rel.y - last.y);
                    return Some(Action::publish(msg).and_capture());
                }
                let hit = self.hit(rel);
                let changed = hit != state.hovered;
                state.hovered = hit;
                changed.then(|| Action::request_redraw())
            }
            Event::Mouse(MouseEvent::ButtonPressed(Button::Left)) => {
                let rel = cursor.position_in(bounds)?;
                match self.hit(rel) {
                    Some(idx) => {
                        state.dragging = Some(idx);
                        state.hovered = Some(idx);
                        Some(Action::publish(AppMessage::DragNode(idx, rel)).and_capture())
                    }
                    None => {
                        state.panning_last = Some(rel);
                        Some(Action::publish(AppMessage::PanStart).and_capture())
                    }
                }
            }
            Event::Mouse(MouseEvent::ButtonReleased(Button::Left)) => {
                if state.dragging.take().is_some() {
                    Some(Action::publish(AppMessage::DragEnd).and_capture())
                } else if state.panning_last.take().is_some() {
                    Some(Action::publish(AppMessage::PanEnd).and_capture())
                } else {
                    None
                }
            }
            Event::Mouse(MouseEvent::CursorLeft) => {
                state.hovered = None;
                None
            }
            Event::Mouse(MouseEvent::WheelScrolled { delta }) => {
                let dy = match delta {
                    ScrollDelta::Lines { y, .. } => y * 40.0,
                    ScrollDelta::Pixels { y, .. } => *y,
                };
                if dy == 0.0 {
                    return None;
                }
                let rel = cursor.position_in(bounds)?;
                // ~40 "units" per wheel notch (lines) or raw pixels:
                // factor = exp(dy * 0.003) ≈ 1.13 per notch, clamped.
                let factor = (dy * 0.003).exp().clamp(0.5, 2.0);
                Some(Action::publish(AppMessage::Zoom(rel, factor)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        // Edges first (under the nodes). GraphData edges are unweighted,
        // so alpha is a constant 0.35 here; weighted edges would map
        // weight -> alpha at exactly this spot.
        let edge_stroke = Stroke {
            style: Style::Solid(Color::from_rgba(0.55, 0.60, 0.75, 0.35)),
            width: 1.0,
            ..Default::default()
        };
        for &(a, b) in self.edges {
            if let (Some(&pa), Some(&pb)) = (self.positions.get(a), self.positions.get(b)) {
                let line = Path::line(self.screen(pa), self.screen(pb));
                frame.stroke(&line, edge_stroke);
            }
        }

        // Nodes: circles sized by degree.
        for (i, &p) in self.positions.iter().enumerate() {
            let center = self.screen(p);
            let r = node_radius(self.degrees.get(i).copied().unwrap_or(0));
            let active = state.hovered == Some(i) || state.dragging == Some(i);
            let color = if active {
                Color::from_rgb(1.0, 0.62, 0.20)
            } else {
                Color::from_rgb(0.36, 0.56, 0.88)
            };
            frame.fill(&Path::circle(center, r), color);
            if active {
                let ring = Path::circle(center, r + 3.0);
                frame.stroke(
                    &ring,
                    Stroke {
                        style: Style::Solid(Color::from_rgba(1.0, 0.72, 0.35, 0.9)),
                        width: 1.5,
                        ..Default::default()
                    },
                );
            }
        }

        // Labels last (on top), LOD-gated: zoomed in OR hub OR hovered/dragged.
        for (i, node) in self.nodes.iter().enumerate() {
            let degree = self.degrees.get(i).copied().unwrap_or(0);
            let show = self.scale >= LABEL_ZOOM
                || degree >= LABEL_DEGREE
                || state.hovered == Some(i)
                || state.dragging == Some(i);
            if !show {
                continue;
            }
            let Some(&p) = self.positions.get(i) else {
                continue;
            };
            let s = self.screen(p);
            let r = node_radius(degree);
            frame.fill_text(Text {
                content: node.label.clone(),
                position: Point::new(s.x + r + 4.0, s.y - 6.0),
                color: Color::from_rgb(0.92, 0.94, 1.0),
                size: Pixels(12.0),
                ..Default::default()
            });
        }

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Interaction {
        if state.dragging.is_some() || state.panning_last.is_some() {
            return Interaction::Grabbing;
        }
        match cursor.position_in(bounds) {
            Some(rel) if self.hit(rel).is_some() => Interaction::Pointer,
            _ => Interaction::default(),
        }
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
