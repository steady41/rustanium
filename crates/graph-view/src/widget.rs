//! iced canvas widget for [`crate::ForceLayout`]: drawing + pointer
//! interaction, extracted from the demo (wave 2B) so applications embed
//! the widget instead of re-implementing it. The widget is a pure
//! translator: it owns no layout state and no viewport policy. Each frame
//! the app hands it borrowed snapshots (`data`, `layout`, `degrees`, a
//! [`Viewport`] copy); raw canvas events come back out as [`GraphEvent`]s
//! wrapped in the app's message type; the app applies them (tick the
//! layout, pin dragged nodes, update the viewport).
//!
//! Message plumbing: the `Program` impl is generic over the app's message
//! type with the bound `Message: From<GraphEvent>`. Embedders add e.g.
//! `enum Msg { Graph(GraphEvent), ... }` plus
//! `impl From<GraphEvent> for Msg`, and the canvas publishes
//! `Msg::from(GraphEvent::...)`. [`GraphEvent::Tick`] is part of the enum
//! for the app's convenience (its own time subscription can send it) but
//! the canvas itself **never** publishes `Tick` — `update` handles only
//! mouse/wheel events.
//!
//! Coordinates: every [`GraphEvent`] position is canvas-relative screen
//! pixels (origin at the canvas bounds' top-left). The app converts to
//! world coordinates with [`Viewport::to_world`].
//!
//! Resize: the widget stores no size and never refits. The caller owns
//! refitting — call [`Viewport::fit`] on the first frame and again on
//! resize if it wants the graph re-fitted (the demo fits once at boot for
//! its fixed 1200×800 window and leaves it at that).

use crate::{ForceLayout, GraphData};
use iced::mouse::{Button, Cursor, Event as MouseEvent, Interaction, ScrollDelta};
use iced::widget::canvas::{self, Action, Path, Program, Stroke, Style, Text};
use iced::{Color, Event, Pixels, Point, Rectangle, Theme};

/// Label LOD: labels appear once the view scale reaches this zoom.
pub const LABEL_ZOOM: f32 = 1.0;
/// Label LOD: labels appear for nodes with at least this degree (hubs),
/// regardless of zoom.
pub const LABEL_DEGREE: usize = 8;

/// Edge stroke colour (RGBA floats in [0, 1]). Shared with the SVG
/// exporter (`crate::export`) so canvas and export cannot drift.
pub const EDGE_STROKE_RGBA: (f32, f32, f32, f32) = (0.55, 0.60, 0.75, 0.65);
/// Base node fill colour (RGB floats in [0, 1]), shared with `crate::export`.
pub const NODE_FILL_RGB: (f32, f32, f32) = (0.36, 0.56, 0.88);
/// Hovered/dragged node fill colour (RGB floats in [0, 1]).
pub const NODE_FILL_ACTIVE_RGB: (f32, f32, f32) = (1.0, 0.62, 0.20);
/// Label text colour (RGB floats in [0, 1]), shared with `crate::export`.
pub const LABEL_TEXT_RGB: (f32, f32, f32) = (0.92, 0.94, 1.0);

/// Screen-space node radius in pixels for a given degree. Deliberately
/// zoom-independent (nodes stay grabbable at any zoom); capped so mega-hubs
/// don't swallow the canvas.
pub fn node_radius(degree: usize) -> f32 {
    4.0 + (degree.min(14) as f32) * 0.9
}

/// Screen-space movement budget (canvas-relative px) for a press on a
/// node to count as a click publishing [`GraphEvent::OpenNode`] rather
/// than the start of a drag. Movement of exactly this distance is already
/// a drag (see [`should_open`]). Screen space — not world space — because
/// node radii are screen-space and zoom-independent (`node_radius`), so
/// the budget means the same thing at every zoom.
pub const CLICK_THRESHOLD_PX: f32 = 6.0;

/// Extra slack (px) added to [`node_radius`] when hit-testing, so nodes
/// stay easy to press/hover beyond their drawn disc. Shared by press and
/// release hit tests (both go through `GraphCanvas::hit`).
const HIT_PADDING_PX: f32 = 6.0;

/// Pure click-vs-drag decision: true iff the pointer travelled strictly
/// less than `threshold` px from `press_pos` to `release_pos` (Euclidean,
/// screen/canvas-relative coordinates). Exactly `threshold` is a drag,
/// not a click. A non-positive threshold never counts as a click.
/// Squared-distance comparison — no `sqrt` needed.
pub fn should_open(press_pos: (f32, f32), release_pos: (f32, f32), threshold: f32) -> bool {
    if threshold <= 0.0 {
        return false;
    }
    let dx = release_pos.0 - press_pos.0;
    let dy = release_pos.1 - press_pos.1;
    dx * dx + dy * dy < threshold * threshold
}

/// Pure draw-culling test for an edge segment (PERF.md finding (f)
/// step 2): true iff the segment's bounding box, expanded by
/// `half_width` on every side (the stroke half-width, so line caps
/// stay covered), intersects the canvas-local rectangle
/// `[0, width] x [0, height]`. Frame coordinates are canvas-local
/// (the widget's `draw` runs translated by `bounds.x/y`), so that
/// rectangle is exactly the widget's visible area. Both endpoints may
/// be outside while the segment crosses the canvas — the bbox test
/// keeps those. Boundary contact counts as visible (strict
/// inequalities). Purely draw-side: physics and hit-testing are
/// untouched, so culling cannot change the simulation.
pub fn segment_visible(a: Point, b: Point, width: f32, height: f32, half_width: f32) -> bool {
    let min_x = a.x.min(b.x) - half_width;
    let max_x = a.x.max(b.x) + half_width;
    let min_y = a.y.min(b.y) - half_width;
    let max_y = a.y.max(b.y) + half_width;
    !(max_x < 0.0 || min_x > width || max_y < 0.0 || min_y > height)
}

/// Pure draw-culling test for a node disc (PERF.md finding (f) step 2):
/// true iff the disc of `radius` around `center` intersects the
/// canvas-local rectangle `[0, width] x [0, height]` (see
/// [`segment_visible`] for the coordinate convention). Tangent discs
/// count as visible. Callers pass the disc's full outer radius (for
/// the active ring: path radius + half the ring stroke width).
pub fn disc_visible(center: Point, radius: f32, width: f32, height: f32) -> bool {
    !(center.x + radius < 0.0
        || center.x - radius > width
        || center.y + radius < 0.0
        || center.y - radius > height)
}

/// World→screen transform: `screen = world * scale + offset`, both in
/// canvas-relative pixels. Copyable snapshot policy owned by the app;
/// the canvas only reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub scale: f32,
    pub offset: (f32, f32),
}

impl Viewport {
    /// Fit the bounds of `positions` into a `size` (width, height) box,
    /// no margin: `scale = min(size.x / span.x, size.y / span.y)` over the
    /// axes with a non-zero span, and `offset` centres the bounds'
    /// midpoint in the box.
    ///
    /// Edge cases: empty `positions` → `scale = 1.0`, `offset = (0.0, 0.0)`.
    /// A single point (or all points coincident) → `scale = 1.0` with the
    /// point centred. A zero-span axis does not constrain the scale.
    /// Positions are assumed finite. Callers wanting a margin fit into a
    /// reduced `size` and shift `offset`, as the demo does.
    pub fn fit(positions: &[(f32, f32)], size: (f32, f32)) -> Self {
        let Some(&(first_x, first_y)) = positions.first() else {
            return Self {
                scale: 1.0,
                offset: (0.0, 0.0),
            };
        };
        let (mut min_x, mut min_y) = (first_x, first_y);
        let (mut max_x, mut max_y) = (first_x, first_y);
        for &(x, y) in &positions[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let span_x = max_x - min_x;
        let span_y = max_y - min_y;
        let sx = if span_x > 0.0 && size.0 > 0.0 {
            size.0 / span_x
        } else {
            f32::INFINITY
        };
        let sy = if span_y > 0.0 && size.1 > 0.0 {
            size.1 / span_y
        } else {
            f32::INFINITY
        };
        let mut scale = sx.min(sy);
        if !scale.is_finite() {
            scale = 1.0;
        }
        let mid_x = (min_x + max_x) * 0.5;
        let mid_y = (min_y + max_y) * 0.5;
        Self {
            scale,
            offset: (size.0 * 0.5 - mid_x * scale, size.1 * 0.5 - mid_y * scale),
        }
    }

    /// World point → canvas-relative screen point.
    pub fn to_screen(&self, world: (f32, f32)) -> (f32, f32) {
        (
            world.0 * self.scale + self.offset.0,
            world.1 * self.scale + self.offset.1,
        )
    }

    /// Canvas-relative screen point → world point (inverse of
    /// [`Viewport::to_screen`]; assumes `scale != 0.0`).
    pub fn to_world(&self, screen: (f32, f32)) -> (f32, f32) {
        (
            (screen.0 - self.offset.0) / self.scale,
            (screen.1 - self.offset.1) / self.scale,
        )
    }
}

/// Events the canvas publishes to the embedding app. All positions are
/// canvas-relative screen pixels (see module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GraphEvent {
    /// One simulation step. Never produced by the canvas itself; the
    /// app's own time subscription sends it (the demo does).
    Tick,
    /// The dragged node `idx` should move to the world position under
    /// the cursor at `pos` (convert with [`Viewport::to_world`], then
    /// [`ForceLayout::set_position`]). Published once movement from the
    /// press point exceeds [`CLICK_THRESHOLD_PX`] (i.e. the press becomes
    /// a drag, not a click) and on every move while dragging. A press
    /// released within the threshold publishes no `DragNode` at all —
    /// see [`GraphEvent::OpenNode`].
    DragNode { idx: usize, pos: (f32, f32) },
    /// Node drag ended (left button released while dragging). Not
    /// published for a click: a click never started a drag, so there is
    /// no `DragEnd` — it publishes [`GraphEvent::OpenNode`] instead.
    DragEnd,
    /// The node `idx` was clicked: pressed on it and released (left
    /// button) still within [`CLICK_THRESHOLD_PX`] of the press point
    /// and still hitting the same node (same padded hit test as press).
    /// Published on release, instead of `DragEnd`. The embedding app
    /// decides what opening means (e.g. open the corresponding note);
    /// `idx` is an index into `GraphData::nodes` — embedders must keep
    /// their id mapping aligned with that order. No `DragNode` precedes
    /// this event for a click, so embedders need no drag-state cleanup
    /// for it beyond any `OpenNode`-specific handling.
    OpenNode(usize),
    /// Pan press at canvas-relative `pos` (empty space). The app records
    /// `pos` as its pan reference.
    PanStart { pos: (f32, f32) },
    /// Pan move: current canvas-relative pointer position (absolute —
    /// the app computes the delta against its recorded reference and
    /// adds it to its viewport offset).
    Pan { pos: (f32, f32) },
    /// Pan ended (left button released while panning).
    PanEnd,
    /// Wheel zoom: `delta` is a multiplicative scale factor (1.0 = no
    /// change, > 1.0 = zoom in; the canvas clamps it to [0.5, 2.0] per
    /// event), anchored at canvas-relative `cursor`. The app keeps the
    /// world point under `cursor` fixed and clamps its own scale range.
    Zoom { delta: f32, cursor: (f32, f32) },
}

/// Transient interaction state owned by the canvas widget (the
/// `Program::State`). `dragging` holds the dragged node index with **no
/// grab offset** — the node centres under the cursor, matching the demo.
/// `pressed`/`press_pos` hold a click candidate: a press on a node that
/// has not (yet) become a drag. It is promoted to `dragging` on the
/// first move beyond [`CLICK_THRESHOLD_PX`] from `press_pos` (clearing
/// the candidate, so a later release can never publish `OpenNode`), or
/// resolved as a click on release within the threshold.
#[derive(Debug, Clone, Default)]
pub struct CanvasState {
    pub hovered: Option<usize>,
    pub dragging: Option<usize>,
    pub panning_last: Option<Point>,
    /// Node pressed but not yet dragged (click candidate), if any.
    pub pressed: Option<usize>,
    /// Canvas-relative press position for `pressed`.
    pub press_pos: Option<Point>,
}

/// Borrowed snapshot the canvas draws and hit-tests. Rebuilt by the app
/// in `view()` each frame from its own state (zero-copy).
#[derive(Debug, Clone, Copy)]
pub struct GraphCanvas<'a> {
    pub data: &'a GraphData,
    pub layout: &'a ForceLayout,
    pub degrees: &'a [usize],
    pub viewport: Viewport,
}

impl GraphCanvas<'_> {
    fn screen(&self, world: (f32, f32)) -> Point {
        let (x, y) = self.viewport.to_screen(world);
        Point::new(x, y)
    }

    /// Nearest node whose (slightly padded) disc contains `rel`
    /// (canvas-relative), if any.
    fn hit(&self, rel: Point) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (i, &p) in self.layout.positions().iter().enumerate() {
            let s = self.screen(p);
            let d = (s.x - rel.x).powi(2) + (s.y - rel.y).powi(2);
            let r = node_radius(self.degrees.get(i).copied().unwrap_or(0)) + HIT_PADDING_PX;
            if d <= r * r && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }
}

impl<Message> Program<Message> for GraphCanvas<'_>
where
    Message: From<GraphEvent>,
{
    type State = CanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<Message>> {
        let to_rel = |p: Point| Point::new(p.x - bounds.x, p.y - bounds.y);
        match event {
            Event::Mouse(MouseEvent::CursorMoved { position }) => {
                let rel = to_rel(*position);
                if let Some(idx) = state.dragging {
                    state.hovered = Some(idx);
                    let ev = GraphEvent::DragNode {
                        idx,
                        pos: (rel.x, rel.y),
                    };
                    return Some(Action::publish(Message::from(ev)).and_capture());
                }
                if state.panning_last.is_some() {
                    state.panning_last = Some(rel);
                    let ev = GraphEvent::Pan {
                        pos: (rel.x, rel.y),
                    };
                    return Some(Action::publish(Message::from(ev)).and_capture());
                }
                if let (Some(idx), Some(start)) = (state.pressed, state.press_pos) {
                    if should_open((start.x, start.y), (rel.x, rel.y), CLICK_THRESHOLD_PX) {
                        // Still a click candidate: swallow the move, keep
                        // the node highlighted, publish nothing yet.
                        state.hovered = Some(idx);
                        return Some(Action::request_redraw().and_capture());
                    }
                    // Threshold exceeded: promote the click candidate to
                    // a drag. Clearing `pressed` here is what guarantees
                    // a drag can never also publish OpenNode on release,
                    // even if the pointer later returns near the press
                    // point. From here on the node follows the cursor
                    // exactly as before this feature.
                    state.dragging = Some(idx);
                    state.pressed = None;
                    state.press_pos = None;
                    state.hovered = Some(idx);
                    let ev = GraphEvent::DragNode {
                        idx,
                        pos: (rel.x, rel.y),
                    };
                    return Some(Action::publish(Message::from(ev)).and_capture());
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
                        // Click candidate only: record the press and
                        // capture, but do not start dragging or publish
                        // DragNode yet. Promotion to a drag happens in
                        // CursorMoved once movement exceeds
                        // CLICK_THRESHOLD_PX; a release within the
                        // threshold publishes OpenNode instead.
                        state.pressed = Some(idx);
                        state.press_pos = Some(rel);
                        state.hovered = Some(idx);
                        Some(Action::request_redraw().and_capture())
                    }
                    None => {
                        state.pressed = None;
                        state.press_pos = None;
                        state.panning_last = Some(rel);
                        let ev = GraphEvent::PanStart {
                            pos: (rel.x, rel.y),
                        };
                        Some(Action::publish(Message::from(ev)).and_capture())
                    }
                }
            }
            Event::Mouse(MouseEvent::ButtonReleased(Button::Left)) => {
                // Resolve any click candidate first (cleared either way).
                // A candidate that was promoted to a drag has already
                // been cleared, so `pressed` here means "never dragged".
                let pressed = state.pressed.take();
                let press_pos = state.press_pos.take();
                if state.dragging.take().is_some() {
                    Some(Action::publish(Message::from(GraphEvent::DragEnd)).and_capture())
                } else if let (Some(idx), Some(start)) = (pressed, press_pos) {
                    // Click iff still within the threshold of the press
                    // point AND the release still hits the same node
                    // under the same padded hit test used at press
                    // (`node_radius` + HIT_PADDING_PX, via `hit`).
                    let is_click = cursor.position_in(bounds).is_some_and(|rel| {
                        self.hit(rel) == Some(idx)
                            && should_open(
                                (start.x, start.y),
                                (rel.x, rel.y),
                                CLICK_THRESHOLD_PX,
                            )
                    });
                    if is_click {
                        Some(
                            Action::publish(Message::from(GraphEvent::OpenNode(idx)))
                                .and_capture(),
                        )
                    } else {
                        None
                    }
                } else if state.panning_last.take().is_some() {
                    Some(Action::publish(Message::from(GraphEvent::PanEnd)).and_capture())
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
                let ev = GraphEvent::Zoom {
                    delta: factor,
                    cursor: (rel.x, rel.y),
                };
                Some(Action::publish(Message::from(ev)).and_capture())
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
        let positions = self.layout.positions();

        // Edges first (under the nodes). GraphData edges are unweighted,
        // so alpha is a constant 0.65 here; weighted edges would map
        // weight -> alpha at exactly this spot.
        let edge_stroke = Stroke {
            style: Style::Solid(Color::from_rgba(
                EDGE_STROKE_RGBA.0,
                EDGE_STROKE_RGBA.1,
                EDGE_STROKE_RGBA.2,
                EDGE_STROKE_RGBA.3,
            )),
            width: 1.0,
            ..Default::default()
        };
        for &(a, b) in &self.data.edges {
            if let (Some(&pa), Some(&pb)) = (positions.get(a), positions.get(b)) {
                let sa = self.screen(pa);
                let sb = self.screen(pb);
                // Draw culling (finding (f) step 2): skip building the
                // path when the segment's bbox (expanded by the stroke
                // half-width) misses the canvas entirely. Invisible
                // either way; labels below are NOT culled (see there).
                if segment_visible(sa, sb, bounds.width, bounds.height, edge_stroke.width * 0.5) {
                    frame.stroke(&Path::line(sa, sb), edge_stroke);
                }
            }
        }

        // Nodes: circles sized by degree; hovered/dragged highlighted.
        for (i, &p) in positions.iter().enumerate() {
            let center = self.screen(p);
            let r = node_radius(self.degrees.get(i).copied().unwrap_or(0));
            let active = state.hovered == Some(i) || state.dragging == Some(i);
            if disc_visible(center, r, bounds.width, bounds.height) {
                let color = if active {
                    Color::from_rgb(
                        NODE_FILL_ACTIVE_RGB.0,
                        NODE_FILL_ACTIVE_RGB.1,
                        NODE_FILL_ACTIVE_RGB.2,
                    )
                } else {
                    Color::from_rgb(NODE_FILL_RGB.0, NODE_FILL_RGB.1, NODE_FILL_RGB.2)
                };
                frame.fill(&Path::circle(center, r), color);
            }
            // Ring outer radius = path radius (r + 3.0) + half stroke (0.75).
            if active && disc_visible(center, r + 3.0 + 0.75, bounds.width, bounds.height) {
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
        // Deliberately NOT culled by the tests above: label text extends
        // right of the node centre (see `position` below), so a
        // centre-based test could clip labels entering from the left
        // edge or belonging to a just-offscreen hovered node.
        for (i, node) in self.data.nodes.iter().enumerate() {
            let degree = self.degrees.get(i).copied().unwrap_or(0);
            let show = self.viewport.scale >= LABEL_ZOOM
                || degree >= LABEL_DEGREE
                || state.hovered == Some(i)
                || state.dragging == Some(i);
            if !show {
                continue;
            }
            let Some(&p) = positions.get(i) else {
                continue;
            };
            let s = self.screen(p);
            let r = node_radius(degree);
            frame.fill_text(Text {
                content: node.label.clone(),
                position: Point::new(s.x + r + 4.0, s.y - 6.0),
                color: Color::from_rgb(LABEL_TEXT_RGB.0, LABEL_TEXT_RGB.1, LABEL_TEXT_RGB.2),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn assert_point_close(got: (f32, f32), want: (f32, f32)) {
        assert!(
            close(got.0, want.0) && close(got.1, want.1),
            "got {got:?}, want {want:?}"
        );
    }

    #[test]
    fn fit_empty_is_identity() {
        let v = Viewport::fit(&[], (400.0, 300.0));
        assert_eq!(v.scale, 1.0);
        assert_eq!(v.offset, (0.0, 0.0));
    }

    #[test]
    fn fit_single_point_centres_at_scale_one() {
        let v = Viewport::fit(&[(10.0, 20.0)], (400.0, 300.0));
        assert_eq!(v.scale, 1.0);
        assert_point_close(v.to_screen((10.0, 20.0)), (200.0, 150.0));
    }

    #[test]
    fn fit_two_points_centroid_maps_to_centre() {
        let v = Viewport::fit(&[(-100.0, -50.0), (100.0, 50.0)], (400.0, 300.0));
        // span 200x100 into 400x300: scale = min(2, 3) = 2, midpoint (0,0).
        assert!(close(v.scale, 2.0), "scale {}", v.scale);
        assert_point_close(v.to_screen((0.0, 0.0)), (200.0, 150.0));
        assert_point_close(v.to_screen((-100.0, -50.0)), (0.0, 50.0));
        assert_point_close(v.to_screen((100.0, 50.0)), (400.0, 250.0));
        // Round-trip through to_world.
        assert_point_close(v.to_world(v.to_screen((-33.0, 17.0))), (-33.0, 17.0));
    }

    #[test]
    fn fit_zero_span_axis_does_not_constrain() {
        // Horizontal pair: span_y = 0, so only the x axis sets the scale.
        let v = Viewport::fit(&[(0.0, 0.0), (200.0, 0.0)], (400.0, 300.0));
        assert!(close(v.scale, 2.0), "scale {}", v.scale);
        assert_point_close(v.to_screen((0.0, 0.0)), (0.0, 150.0));
        assert_point_close(v.to_screen((200.0, 0.0)), (400.0, 150.0));
    }

    #[test]
    fn fit_uses_all_points_extremes() {
        // The far corner (400,100) must land on the right edge: nothing is
        // dropped from the bounds computation.
        let v = Viewport::fit(&[(0.0, 0.0), (10.0, 0.0), (400.0, 100.0)], (200.0, 200.0));
        assert!(close(v.scale, 0.5), "scale {}", v.scale);
        assert_point_close(v.to_screen((400.0, 100.0)), (200.0, 125.0));
        assert_point_close(v.to_screen((0.0, 0.0)), (0.0, 75.0));
    }

    // -- click-vs-drag (`should_open` / hit radius) -------------------------
    //
    // The pure threshold decision is unit-tested here including the
    // boundary. The widget event routing itself (press/move/release
    // state transitions in `Program::update`) is not covered by unit
    // tests — it needs a running iced app (CI compile check + manual
    // click/drag/pan exercise).

    #[test]
    fn should_open_zero_and_small_movement() {
        assert!(should_open((10.0, 10.0), (10.0, 10.0), CLICK_THRESHOLD_PX));
        assert!(should_open((10.0, 10.0), (13.0, 14.0), CLICK_THRESHOLD_PX)); // dist 5 < 6
        assert!(should_open((0.0, 0.0), (-3.0, 4.0), CLICK_THRESHOLD_PX)); // dist 5 < 6
        assert!(should_open((0.0, 0.0), (5.0, 0.0), 6.0));
    }

    #[test]
    fn should_open_exact_threshold_is_a_drag() {
        // Boundary: distance == threshold does NOT open.
        assert!(!should_open((0.0, 0.0), (6.0, 0.0), CLICK_THRESHOLD_PX));
        assert!(!should_open((0.0, 0.0), (0.0, -6.0), CLICK_THRESHOLD_PX));
        assert!(!should_open((0.0, 0.0), (7.0, 0.0), CLICK_THRESHOLD_PX));
        assert!(!should_open((0.0, 0.0), (10.0, 10.0), CLICK_THRESHOLD_PX));
    }

    #[test]
    fn should_open_nonpositive_threshold_never_opens() {
        assert!(!should_open((1.0, 1.0), (1.0, 1.0), 0.0));
        assert!(!should_open((1.0, 1.0), (1.0, 1.0), -1.0));
    }

    #[test]
    fn click_threshold_is_6px() {
        assert_eq!(CLICK_THRESHOLD_PX, 6.0);
    }

    #[test]
    fn edge_stroke_rgba_pins_a11y_r9_alpha() {
        // A11Y R9: edges carry connection information, so the stroke
        // composited over SURFACE_CANVAS (#22242B) must reach 3:1
        // (WCAG 1.4.11). alpha 0.35 was 1.84:1; 0.65 is 3.15:1
        // (minimum passing alpha ~0.622). RGB unchanged.
        assert_eq!(EDGE_STROKE_RGBA, (0.55, 0.60, 0.75, 0.65));
    }

    #[test]
    fn hit_uses_drawn_radius_plus_padding() {
        // One degree-0 node at the world origin; identity viewport, so
        // world == canvas-relative screen coords. Drawn radius is
        // node_radius(0) == 4.0; hit radius adds HIT_PADDING_PX (6.0),
        // i.e. 10.0. This locks the radius the release hit test reuses.
        let data = GraphData::new(vec![crate::GraphNode::new("n0", "N0")], Vec::new());
        let layout = ForceLayout::new(&data); // single node seeds at (0, 0)
        let canvas = GraphCanvas {
            data: &data,
            layout: &layout,
            degrees: &[0],
            viewport: Viewport {
                scale: 1.0,
                offset: (0.0, 0.0),
            },
        };
        assert_eq!(node_radius(0), 4.0);
        assert_eq!(canvas.hit(Point::new(0.0, 0.0)), Some(0));
        assert_eq!(canvas.hit(Point::new(9.0, 0.0)), Some(0)); // within 4 + 6
        assert_eq!(canvas.hit(Point::new(11.0, 0.0)), None); // outside 4 + 6
    }

    // -- draw culling (`segment_visible` / `disc_visible`) ------------------
    //
    // Canvas-local visible rectangle is [0, 400] x [0, 300] in these
    // tests. The predicates are pure; the `draw` wiring itself needs a
    // running iced renderer (same limitation as the hit routing above).

    #[test]
    fn segment_visible_outside_and_crossing() {
        // Fully left of / below the canvas (half-width 0.5).
        assert!(!segment_visible(
            Point::new(-50.0, 10.0),
            Point::new(-10.0, 20.0),
            400.0,
            300.0,
            0.5
        ));
        assert!(!segment_visible(
            Point::new(10.0, 310.0),
            Point::new(20.0, 400.0),
            400.0,
            300.0,
            0.5
        ));
        // Both endpoints outside, but the segment crosses the canvas:
        // its bbox overlaps, so it must stay visible.
        assert!(segment_visible(
            Point::new(-50.0, -50.0),
            Point::new(450.0, 350.0),
            400.0,
            300.0,
            0.5
        ));
        // Fully inside.
        assert!(segment_visible(
            Point::new(10.0, 10.0),
            Point::new(20.0, 20.0),
            400.0,
            300.0,
            0.5
        ));
    }

    #[test]
    fn segment_visible_half_width_and_boundary() {
        // Endpoint 0.4px inside the left edge's half-width band: visible.
        assert!(segment_visible(
            Point::new(-20.0, 10.0),
            Point::new(-0.4, 10.0),
            400.0,
            300.0,
            0.5
        ));
        // 0.6px past the edge: outside the expanded bbox.
        assert!(!segment_visible(
            Point::new(-20.0, 10.0),
            Point::new(-0.6, 10.0),
            400.0,
            300.0,
            0.5
        ));
        // Tangent (max_x + half_width == 0) counts as visible.
        assert!(segment_visible(
            Point::new(-20.0, 10.0),
            Point::new(-0.5, 10.0),
            400.0,
            300.0,
            0.5
        ));
    }

    #[test]
    fn disc_visible_radius_and_boundary() {
        assert!(disc_visible(Point::new(-3.0, 10.0), 4.0, 400.0, 300.0));
        assert!(!disc_visible(Point::new(-5.0, 10.0), 4.0, 400.0, 300.0));
        // Tangent (centre.x + radius == 0) counts as visible.
        assert!(disc_visible(Point::new(-4.0, 10.0), 4.0, 400.0, 300.0));
        assert!(!disc_visible(Point::new(410.0, 10.0), 4.0, 400.0, 300.0));
        assert!(disc_visible(Point::new(200.0, 150.0), 4.0, 400.0, 300.0));
    }
}
