//! Adapter for `graph_view`'s canvas widget: keeps every assumption
//! about E's lib-widget API (struct-literal snapshot, `Viewport::fit`,
//! `GraphEvent` conversion via `From`) in this one small module, so a
//! stage-B contract fix-up touches only this file (plus the
//! `Message::Graph` arm in `lib.rs`).
//!
//! Verified against the landed `graph-view` sources: `GraphCanvas`
//! fields `data`/`layout`/`degrees`/`viewport`, `Program<Message>`
//! with `Message: From<GraphEvent>`, `Viewport: Copy` with
//! `fit`/`to_world`. Event application (tick/pin/pan/zoom) lives in
//! `lib.rs`'s `Message::Graph` arm, mirroring E's demo `update`.

use graph_view::{ForceLayout, GraphCanvas, GraphData, Viewport};
use iced::widget::canvas;
use iced::{Element, Fill};

use crate::Message;

/// Build the graph canvas element from borrowed app state.
pub fn canvas<'a>(
    data: &'a GraphData,
    layout: &'a ForceLayout,
    degrees: &'a [usize],
    viewport: Viewport,
) -> Element<'a, Message> {
    canvas::canvas(GraphCanvas {
        data,
        layout,
        degrees,
        viewport,
    })
    .width(Fill)
    .height(Fill)
    .into()
}

/// First-show fit, mirroring E's demo: fit into a margin-reduced
/// assumed pane box (the real center-pane size is not known in
/// `update`/`view` without a resize subscription), shift by the
/// margin, clamp the scale to the app zoom range.
pub fn fit(positions: &[(f32, f32)]) -> Viewport {
    let mut viewport = Viewport::fit(positions, (700.0, 540.0));
    viewport.offset.0 += 40.0;
    viewport.offset.1 += 30.0;
    viewport.scale = viewport.scale.clamp(0.05, 8.0);
    viewport
}
