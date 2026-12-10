//! graph-view: a deterministic force-directed layout for a notes graph.
//!
//! Pure data in, layout out — no IO, no rendering, no clock, no randomness.
//! The owning app feeds it [`GraphData`] built from its index (mapping note
//! ids to node indices once, at index-build time), calls
//! [`ForceLayout::tick`] while [`ForceLayout::settled`] is false, and draws
//! [`ForceLayout::positions`]. When `settled()` becomes true the app can
//! stop ticking entirely (the demo's time subscription does exactly that),
//! so a settled graph costs zero CPU.
//!
//! # Force model (per tick, all forces computed from the same snapshot)
//!
//! * Spring on each edge: `SPRING_K * (dist - REST_LENGTH)` along the edge,
//!   attractive when stretched past `REST_LENGTH`, repulsive when compressed.
//! * Repulsion between every pair of nodes: `REPULSION / (dist^2 + 100)`
//!   (softening `100 = 10^2` keeps coincident nodes finite).
//! * Centering: `CENTER_K * position` toward the origin, so repulsion
//!   cannot fling the graph off to infinity.
//! * Integration: `v = (v + F) * DAMPING`, speed capped at
//!   `MAX_VELOCITY`, then `p += v`. Fixed timestep of 1: `tick()` is a
//!   pure function of the layout state and the data passed in.
//!
//! Determinism: no HashMap iteration, no parallelism, no floats from the
//! environment — two layouts built from the same data evolve bit-identically.
//!
//! Complexity: O(n^2 + m) per tick in nodes `n` and edges `m`. That is
//! ~2M pair interactions per tick at n = 2000 (a few ms in release mode;
//! see REPORT.md), acceptable for a notes graph at 30–60 ticks/sec while
//! animating, and zero once settled. A spatial grid would speed up the
//! common case but is deliberately not included: it would change the
//! force field (long-range repulsion is part of the look) and break the
//! simple determinism story. Add one only if profiles demand it.

/// Spring stiffness: force per unit of stretch beyond/past the rest length.
pub const SPRING_K: f32 = 0.03;
/// Preferred edge length in layout units.
pub const REST_LENGTH: f32 = 120.0;
/// Coulomb-style repulsion strength; force is `REPULSION / (d^2 + 100)`.
pub const REPULSION: f32 = 5_000.0;
/// Softening added to squared distances in the repulsion term (10^2).
pub const REPULSION_SOFTENING: f32 = 100.0;
/// Pull toward the origin per unit of distance from it.
pub const CENTER_K: f32 = 0.002;
/// Velocity multiplier each tick (0.85 = 15% energy loss per tick).
pub const DAMPING: f32 = 0.85;
/// Hard cap on speed, layout units per tick; tames close-node repulsion.
pub const MAX_VELOCITY: f32 = 15.0;
/// [`ForceLayout::settled`] threshold on the fastest node's speed.
pub const SETTLE_EPSILON: f32 = 0.15;
/// [`ForceLayout::settled`] threshold on the largest total force any node
/// felt in the last tick. Needed alongside the velocity condition: a
/// freshly seeded (or just-dragged) layout has zero velocities but is not
/// at equilibrium, so velocity alone would report "settled" before the
/// first tick. See [`ForceLayout::settled`].
pub const SETTLE_FORCE_EPSILON: f32 = 0.3;

/// One node of the graph. `id` is the caller's stable identifier (a note
/// path, a UUID, ...); `label` is what a view may draw. The layout itself
/// only cares about node order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
}

impl GraphNode {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

/// The graph to lay out. Edges are **node indices** into `nodes`, not ids:
/// the caller maps ids to indices once when building its index, and the
/// simulation then never pays for lookups. Self-loops and out-of-range
/// indices are ignored by the simulation; duplicate edges act as parallel
/// springs (counted twice) — inputs should deduplicate if that is unwanted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GraphData {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<(usize, usize)>,
}

impl GraphData {
    pub fn new(nodes: Vec<GraphNode>, edges: Vec<(usize, usize)>) -> Self {
        Self { nodes, edges }
    }

    /// Link count per node (index-aligned with `nodes`). Invalid indices
    /// and self-loops are skipped. Views typically size nodes by this.
    pub fn degrees(&self) -> Vec<usize> {
        let mut degrees = vec![0; self.nodes.len()];
        for &(a, b) in &self.edges {
            if a != b && a < degrees.len() && b < degrees.len() {
                degrees[a] += 1;
                degrees[b] += 1;
            }
        }
        degrees
    }
}

/// Positions and velocities evolved by [`ForceLayout::tick`].
#[derive(Debug, Clone, Default)]
pub struct ForceLayout {
    positions: Vec<(f32, f32)>,
    velocities: Vec<(f32, f32)>,
    /// Largest total force magnitude applied in the most recent tick;
    /// `INFINITY` before the first tick (seeded != settled).
    max_force: f32,
}

impl ForceLayout {
    /// New layout with deterministic seed placement: node `i` at angle
    /// `2*pi*i/n - pi/2` on a circle of radius `60*sqrt(n)` (node 0 at the
    /// top). No randomness anywhere, so `new` on the same data always
    /// produces the same start.
    pub fn new(data: &GraphData) -> Self {
        let n = data.nodes.len();
        Self {
            positions: (0..n).map(|i| seed_position(i, n)).collect(),
            velocities: vec![(0.0, 0.0); n],
            // Empty layout is trivially settled (matches Default); a
            // seeded non-empty layout needs a confirming tick.
            max_force: if n == 0 { 0.0 } else { f32::INFINITY },
        }
    }

    /// Advance the simulation by one step (see module docs for the model).
    ///
    /// `data` must describe the same nodes, in the same order, that this
    /// layout was built from. If the node count grew, new nodes are seeded
    /// on the same circle at their index and existing ones keep their
    /// state; if it shrank, surplus state is dropped. Rebuilding with
    /// `new` is the cleaner option after wholesale index changes.
    pub fn tick(&mut self, data: &GraphData) {
        let n = data.nodes.len();
        while self.positions.len() < n {
            let i = self.positions.len();
            self.positions.push(seed_position(i, n));
        }
        self.positions.truncate(n);
        self.velocities.resize(n, (0.0, 0.0));
        if n == 0 {
            self.max_force = 0.0;
            return;
        }

        let mut forces = vec![(0.0f32, 0.0f32); n];

        // Repulsion, every pair (O(n^2)).
        for i in 0..n {
            for j in (i + 1)..n {
                let (xi, yi) = self.positions[i];
                let (xj, yj) = self.positions[j];
                let (dx, dy) = (xj - xi, yj - yi);
                let d2 = dx * dx + dy * dy;
                // Coincident nodes: separate deterministically along +x.
                let (dx, dy, d) = if d2 < 1e-8 {
                    (1.0, 0.0, 1.0)
                } else {
                    (dx, dy, d2.sqrt())
                };
                let f = REPULSION / (d2 + REPULSION_SOFTENING) / d;
                forces[i].0 -= dx * f;
                forces[i].1 -= dy * f;
                forces[j].0 += dx * f;
                forces[j].1 += dy * f;
            }
        }

        // Springs on edges.
        for &(a, b) in &data.edges {
            if a == b || a >= n || b >= n {
                continue;
            }
            let (xa, ya) = self.positions[a];
            let (xb, yb) = self.positions[b];
            let (dx, dy) = (xb - xa, yb - ya);
            let d = (dx * dx + dy * dy).sqrt().max(1e-4);
            let f = SPRING_K * (d - REST_LENGTH) / d;
            forces[a].0 += dx * f;
            forces[a].1 += dy * f;
            forces[b].0 -= dx * f;
            forces[b].1 -= dy * f;
        }

        // Centering, then integrate (Jacobi: forces all from the snapshot
        // above, positions move only here).
        let mut max_force: f32 = 0.0;
        for i in 0..n {
            let (x, y) = self.positions[i];
            let (fx, fy) = (forces[i].0 - CENTER_K * x, forces[i].1 - CENTER_K * y);
            max_force = max_force.max((fx * fx + fy * fy).sqrt());
            let (mut vx, mut vy) = self.velocities[i];
            vx = (vx + fx) * DAMPING;
            vy = (vy + fy) * DAMPING;
            let speed = (vx * vx + vy * vy).sqrt();
            if speed > MAX_VELOCITY {
                let s = MAX_VELOCITY / speed;
                vx *= s;
                vy *= s;
            }
            self.velocities[i] = (vx, vy);
            self.positions[i] = (x + vx, y + vy);
        }
        self.max_force = max_force;
    }

    /// Current positions, index-aligned with `GraphData::nodes`.
    pub fn positions(&self) -> &[(f32, f32)] {
        &self.positions
    }

    /// True when the layout has stopped moving: every node's speed is
    /// below [`SETTLE_EPSILON`] *and* the largest force in the last tick
    /// was below [`SETTLE_FORCE_EPSILON`], so the app can stop ticking
    /// (and its redraw subscription) until something changes. The force
    /// condition matters at the boundaries: a fresh layout and a
    /// just-released drag have zero velocities but are not at
    /// equilibrium. Trivially true for an empty layout.
    pub fn settled(&self) -> bool {
        self.max_force < SETTLE_FORCE_EPSILON
            && self
                .velocities
                .iter()
                .all(|&(vx, vy)| vx * vx + vy * vy < SETTLE_EPSILON * SETTLE_EPSILON)
    }

    /// Teleport node `idx` to `pos` and zero its velocity — the drag
    /// operation. The caller pins the node by calling this after every
    /// `tick` (and on every pointer move) for as long as it is dragged;
    /// other nodes keep simulating around it. Out-of-range is a no-op.
    pub fn set_position(&mut self, idx: usize, pos: (f32, f32)) {
        if idx < self.positions.len() {
            self.positions[idx] = pos;
            self.velocities[idx] = (0.0, 0.0);
            // Invalidate the settled verdict: the teleport may have
            // moved the node far from equilibrium, so the next
            // `settled()` check must wait for one confirming tick
            // (otherwise a tick-while-!settled() caller never resumes).
            self.max_force = f32::INFINITY;
        }
    }
}

/// Deterministic seed spot for node `i` of `n`: on a circle, node 0 at top.
fn seed_position(i: usize, n: usize) -> (f32, f32) {
    if n <= 1 {
        return (0.0, 0.0);
    }
    let radius = 60.0 * (n as f32).sqrt();
    let angle = 2.0 * std::f32::consts::PI * i as f32 / n as f32 - std::f32::consts::FRAC_PI_2;
    (radius * angle.cos(), radius * angle.sin())
}

pub mod widget;

pub use widget::{
    node_radius, should_open, CanvasState, GraphCanvas, GraphEvent, Viewport,
    CLICK_THRESHOLD_PX, LABEL_DEGREE, LABEL_ZOOM,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn data(n: usize, edges: &[(usize, usize)]) -> GraphData {
        GraphData::new(
            (0..n)
                .map(|i| GraphNode::new(format!("n{i}"), format!("Node {i}")))
                .collect(),
            edges.to_vec(),
        )
    }

    fn dist(p: &[(f32, f32)], a: usize, b: usize) -> f32 {
        let dx = p[a].0 - p[b].0;
        let dy = p[a].1 - p[b].1;
        (dx * dx + dy * dy).sqrt()
    }

    #[test]
    fn connected_nodes_move_closer() {
        let d = data(2, &[(0, 1)]);
        let mut l = ForceLayout::new(&d);
        l.set_position(0, (-300.0, 0.0));
        l.set_position(1, (300.0, 0.0));
        let d0 = dist(l.positions(), 0, 1);
        for _ in 0..20 {
            l.tick(&d);
        }
        let d1 = dist(l.positions(), 0, 1);
        assert!(d1 < d0 * 0.8, "distance should shrink: {d0} -> {d1}");
    }

    #[test]
    fn disconnected_nodes_stay_apart() {
        // No edge: repulsion must hold them apart (not collapse together).
        let d = data(2, &[]);
        let mut l = ForceLayout::new(&d);
        l.set_position(0, (-60.0, 0.0));
        l.set_position(1, (60.0, 0.0));
        for _ in 0..30 {
            l.tick(&d);
        }
        let d1 = dist(l.positions(), 0, 1);
        assert!(d1 > 120.0, "repulsion should push apart past 120, got {d1}");
        assert!(d1 < 300.0, "and not explode, got {d1}");
    }

    #[test]
    fn settles_eventually_for_small_spring_graph() {
        let d = data(4, &[(0, 1), (1, 2), (2, 3)]);
        let mut l = ForceLayout::new(&d);
        let mut ticks = 0;
        while !l.settled() && ticks < 2_000 {
            l.tick(&d);
            ticks += 1;
        }
        assert!(l.settled(), "not settled after {ticks} ticks");
    }

    #[test]
    fn deterministic_same_data_same_result() {
        let mut edges: Vec<(usize, usize)> = (0..20).map(|i| (i, (i + 1) % 20)).collect();
        edges.push((0, 10));
        edges.push((3, 17));
        let d = data(20, &edges);
        let mut a = ForceLayout::new(&d);
        let mut b = ForceLayout::new(&d);
        for _ in 0..50 {
            a.tick(&d);
            b.tick(&d);
        }
        assert_eq!(a.positions(), b.positions());
        // Sanity: the sim actually moved something in those 50 ticks.
        let fresh = ForceLayout::new(&d);
        assert_ne!(a.positions(), fresh.positions());
    }

    #[test]
    fn fresh_layout_is_not_settled() {
        // Zero velocities at seeding must not read as "settled": the
        // springs are stretched on the seed circle, so ticking is needed.
        let d = data(2, &[(0, 1)]);
        let l = ForceLayout::new(&d);
        assert!(!l.settled());
    }

    #[test]
    fn empty_and_single_node_are_safe() {
        let empty = GraphData::default();
        let mut l = ForceLayout::new(&empty);
        l.tick(&empty);
        assert!(l.settled());
        assert!(l.positions().is_empty());

        let one = data(1, &[]);
        let mut l = ForceLayout::new(&one);
        for _ in 0..100 {
            l.tick(&one);
        }
        assert!(l.settled(), "single node should settle at the origin");
        let p = l.positions()[0];
        assert!(p.0.abs() < 1.0 && p.1.abs() < 1.0, "got {p:?}");
    }

    #[test]
    fn set_position_invalidates_settled() {
        // Regression (wave-2 audit): teleporting a settled layout's node
        // must clear the settled verdict until a confirming tick,
        // because max_force would otherwise be stale from before the move.
        let d = data(2, &[(0, 1)]);
        let mut l = ForceLayout::new(&d);
        let mut ticks = 0;
        while !l.settled() && ticks < 2_000 {
            l.tick(&d);
            ticks += 1;
        }
        assert!(l.settled(), "not settled after {ticks} ticks");
        l.set_position(0, (500.0, 0.0));
        assert!(!l.settled(), "teleport must invalidate settled verdict");
    }

    #[test]
    fn empty_layout_is_settled_immediately() {
        // new(&empty) must agree with Default: settled from the start,
        // no confirming tick needed (nothing to simulate).
        let empty = GraphData::default();
        assert!(ForceLayout::new(&empty).settled());
        assert!(ForceLayout::default().settled());
        assert_eq!(
            ForceLayout::new(&empty).settled(),
            ForceLayout::default().settled()
        );
    }

    #[test]
    fn set_position_ignores_out_of_range_and_invalid_edges() {
        let d = data(2, &[(0, 0), (0, 99), (1, 42)]);
        let mut l = ForceLayout::new(&d);
        l.set_position(99, (1.0, 1.0));
        l.tick(&d); // must not panic on self-loop / out-of-range edges
        assert_eq!(l.positions().len(), 2);
        // Self-loop and out-of-range edges contribute no degree either.
        assert_eq!(d.degrees(), vec![0, 0]);
    }
}
