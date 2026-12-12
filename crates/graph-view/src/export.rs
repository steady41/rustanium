//! Standalone SVG export of a graph layout.
//!
//! Pure string rendering for SVG — no IO, no new dependencies — so
//! the embedding app can save or share the current graph as a standalone
//! `.svg` file. With the `png-export` feature, the same SVG string is
//! additionally rasterized to PNG bytes via resvg (see
//! [`render_png`]). Visual choices mirror the canvas widget
//! ([`crate::widget`]): node radii come from `node_radius`, label LOD
//! from `LABEL_ZOOM`/`LABEL_DEGREE`, and colours from the shared
//! `*_RGB`/`*_RGBA` constants in `crate::widget`, so export and canvas
//! cannot silently drift apart.
//!
//! Output is deterministic: nodes and edges are emitted in input order,
//! coordinates are formatted with two decimals, and no hash-map iteration
//! is involved.

use crate::widget::{
    node_radius, Viewport, EDGE_STROKE_RGBA, LABEL_DEGREE, LABEL_TEXT_RGB, LABEL_ZOOM,
    NODE_FILL_RGB,
};
use crate::{ForceLayout, GraphData};

/// How node labels are chosen in the export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LabelMode {
    /// Same LOD rule as the canvas: label iff
    /// `viewport.scale >= LABEL_ZOOM || degree >= LABEL_DEGREE`.
    #[default]
    Auto,
    /// Label every (valid) node.
    All,
    /// Label no nodes.
    None,
}

/// Options for [`render_svg`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvgExportOptions {
    pub width: u32,
    pub height: u32,
    /// Optional background colour inserted verbatim as the `fill` of a
    /// full-size `<rect>` (e.g. `"#22242B"`). **Caller responsibility:**
    /// the string is not sanitised — a value containing `"` or markup
    /// will break (or inject into) the SVG. Pass a plain CSS colour.
    pub background: Option<String>,
    pub show_labels: LabelMode,
}

fn rgb_hex(rgb: (f32, f32, f32)) -> String {
    fn channel(c: f32) -> u8 {
        (c * 255.0).round().clamp(0.0, 255.0) as u8
    }
    format!("#{:02X}{:02X}{:02X}", channel(rgb.0), channel(rgb.1), channel(rgb.2))
}

fn fmt2(v: f32) -> String {
    format!("{v:.2}")
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn finite(p: (f32, f32)) -> bool {
    p.0.is_finite() && p.1.is_finite()
}

/// Render `data`/`layout` to a standalone SVG string using `viewport`
/// (world → screen transform, same mapping the canvas applies) and the
/// given `opts` size/label options.
///
/// Validity rules (mirroring `GraphData::degrees` and the canvas):
/// self-loops and out-of-range edge indices are skipped; nodes whose
/// layout position is missing or non-finite (`NaN`/`±∞` in either
/// coordinate) are skipped, as are edges touching them; a `degrees`
/// slice shorter than `data.nodes` treats missing entries as degree 0.
/// An empty (or all-invalid) graph yields a valid SVG containing only
/// the optional background rect.
pub fn render_svg(
    data: &GraphData,
    layout: &ForceLayout,
    degrees: &[usize],
    viewport: Viewport,
    opts: &SvgExportOptions,
) -> String {
    let positions = layout.positions();
    // Screen point per node index (None = missing/non-finite position).
    let screen: Vec<Option<(f32, f32)>> = (0..data.nodes.len())
        .map(|i| {
            positions
                .get(i)
                .copied()
                .filter(|&p| finite(p))
                .map(|p| viewport.to_screen(p))
        })
        .collect();
    let degree_of = |i: usize| degrees.get(i).copied().unwrap_or(0);

    let edge = EDGE_STROKE_RGBA;
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\">\n",
        opts.width, opts.height, opts.width, opts.height
    ));
    if let Some(bg) = &opts.background {
        out.push_str(&format!(
            "<rect x=\"0.00\" y=\"0.00\" width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
            fmt2(opts.width as f32),
            fmt2(opts.height as f32),
            bg
        ));
    }

    for &(a, b) in &data.edges {
        if a == b {
            continue;
        }
        let (Some(pa), Some(pb)) = (
            screen.get(a).copied().flatten(),
            screen.get(b).copied().flatten(),
        ) else {
            continue;
        };
        out.push_str(&format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{}\" stroke-opacity=\"{}\" stroke-width=\"1\"/>\n",
            fmt2(pa.0),
            fmt2(pa.1),
            fmt2(pb.0),
            fmt2(pb.1),
            rgb_hex((edge.0, edge.1, edge.2)),
            edge.3
        ));
    }

    let node_fill = rgb_hex(NODE_FILL_RGB);
    for (i, node) in data.nodes.iter().enumerate() {
        let Some(center) = screen[i] else { continue };
        out.push_str(&format!(
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{}\"/>\n",
            fmt2(center.0),
            fmt2(center.1),
            fmt2(node_radius(degree_of(i))),
            node_fill
        ));
    }

    let label_fill = rgb_hex(LABEL_TEXT_RGB);
    for (i, node) in data.nodes.iter().enumerate() {
        let show = match opts.show_labels {
            LabelMode::Auto => {
                viewport.scale >= LABEL_ZOOM || degree_of(i) >= LABEL_DEGREE
            }
            LabelMode::All => true,
            LabelMode::None => false,
        };
        if !show {
            continue;
        }
        let Some(center) = screen[i] else { continue };
        let x = center.0 + node_radius(degree_of(i)) + 4.0;
        out.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"{}\" dominant-baseline=\"central\">{}</text>\n",
            fmt2(x),
            fmt2(center.1),
            label_fill,
            escape_xml(&node.label)
        ));
    }

    out.push_str("</svg>\n");
    out
}

/// Render with a viewport fitted to the finite layout positions for the
/// given pixel size (`Viewport::fit` semantics, no margin), `Auto`
/// labels, and no background. Non-finite positions are excluded from
/// the fit bounds as well as from the drawing.
pub fn render_svg_fitted(
    data: &GraphData,
    layout: &ForceLayout,
    degrees: &[usize],
    width: u32,
    height: u32,
) -> String {
    let finite_positions: Vec<(f32, f32)> = layout
        .positions()
        .iter()
        .copied()
        .filter(|&p| finite(p))
        .collect();
    let viewport = Viewport::fit(&finite_positions, (width as f32, height as f32));
    render_svg(
        data,
        layout,
        degrees,
        viewport,
        &SvgExportOptions {
            width,
            height,
            background: None,
            show_labels: LabelMode::Auto,
        },
    )
}

/// Errors from PNG raster export ([`render_png`]/[`render_png_fitted`],
/// feature `png-export`).
#[cfg(feature = "png-export")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// Requested width or height was zero.
    ZeroSize,
    /// The generated SVG failed to parse in usvg. Carries the parser's
    /// message; not expected for our own [`render_svg`] output.
    SvgParse(String),
    /// Pixmap allocation or PNG encoding failed. Carries a message.
    Render(String),
}

#[cfg(feature = "png-export")]
impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExportError::ZeroSize => write!(f, "export size must be non-zero"),
            ExportError::SvgParse(msg) => write!(f, "SVG parse failed: {msg}"),
            ExportError::Render(msg) => write!(f, "PNG render failed: {msg}"),
        }
    }
}

#[cfg(feature = "png-export")]
impl std::error::Error for ExportError {}

/// Sans families probed (in order) for PNG label rendering. The
/// first probe whose CSS query finds a face wins; the *face's own*
/// family name is used (a generic `SansSerif` fallback hit returns
/// whatever family actually matched).
#[cfg(feature = "png-export")]
const SANS_PREFERENCE: &[&str] = &[
    "Inter",
    "DejaVu Sans",
    "Noto Sans",
    "Liberation Sans",
    "Arial",
];

/// Pick a usable sans family from `db`, or `None` when it has no
/// faces (fontless headless system — callers fall back to usvg's
/// default resolvers and labels may come out blank, never an error).
#[cfg(feature = "png-export")]
fn pick_sans_family(db: &fontdb::Database) -> Option<String> {
    for &name in SANS_PREFERENCE {
        let families = [fontdb::Family::Name(name), fontdb::Family::SansSerif];
        let query = fontdb::Query {
            families: &families,
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        };
        if let Some(id) = db.query(&query) {
            if let Some(face) = db.face(id) {
                if let Some((family, _lang)) = face.families.first() {
                    return Some(family.clone());
                }
            }
        }
    }
    None
}

/// Process-global font database with system fonts loaded (once).
/// First call pays `load_system_fonts` (fontdb docs: ~20ms hot /
/// ~860ms cold disk cache for ~1900 faces on the author's machine);
/// later calls clone the Arc. The generic sans-serif family is set
/// to [`pick_sans_family`]'s winner so both usvg's `sans-serif`
/// resolution and `Options::font_family` land on a real face.
#[cfg(feature = "png-export")]
fn shared_font_db() -> std::sync::Arc<fontdb::Database> {
    static FONT_DB: std::sync::OnceLock<std::sync::Arc<fontdb::Database>> =
        std::sync::OnceLock::new();
    FONT_DB
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            if let Some(family) = pick_sans_family(&db) {
                db.set_sans_serif_family(family);
            }
            std::sync::Arc::new(db)
        })
        .clone()
}

/// Rasterize an SVG string (as produced by [`render_svg`], including
/// its `<?xml?>` header — usvg parses the full document) to PNG bytes
/// at `width`×`height` pixels. The SVG's viewBox is already in pixel
/// coordinates, so the resvg transform is the identity.
///
/// Fonts (usvg 0.51): there is no `Options.fontdb` field — fonts are
/// supplied via `Resolvers.font`, here a
/// `usvg::FontdbResolver::new(|| shared_font_db())` over the shared
/// system-font database, with `Options::font_family` set to the
/// probed sans family so `font-family="sans-serif"` in the SVG
/// resolves. When the database has no usable sans face, this falls
/// back to usvg's default resolvers (previous behaviour: labels may
/// be blank, everything else still renders, no error).
#[cfg(feature = "png-export")]
fn rasterize_svg(svg: &str, width: u32, height: u32) -> Result<Vec<u8>, ExportError> {
    if width == 0 || height == 0 {
        return Err(ExportError::ZeroSize);
    }
    let db = shared_font_db();
    let mut options = resvg::usvg::Options::default();
    let tree_result = if let Some(family) = pick_sans_family(&db) {
        options.font_family = family;
        let resolver = resvg::usvg::FontdbResolver::new(shared_font_db);
        let resolvers = resvg::usvg::Resolvers {
            font: &resolver,
            ..Default::default()
        };
        resvg::usvg::Tree::from_str(svg, &options, &resolvers)
    } else {
        resvg::usvg::Tree::from_str(svg, &options, &resvg::usvg::Resolvers::default())
    };
    let tree = tree_result.map_err(|e| ExportError::SvgParse(e.to_string()))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).ok_or_else(|| {
        ExportError::Render(format!("pixmap allocation failed for {width}x{height}"))
    })?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    pixmap
        .encode_png()
        .map_err(|e| ExportError::Render(e.to_string()))
}

/// Render [`render_svg`] output rasterized to PNG bytes. Same
/// validity/LOD/colour semantics as [`render_svg`].
///
/// Labels render via the shared system font database (see
/// `rasterize_svg`); on a fontless system they may come out blank
/// while lines/circles/background still render. See FONTDB_FIX.md.
#[cfg(feature = "png-export")]
pub fn render_png(
    data: &GraphData,
    layout: &ForceLayout,
    degrees: &[usize],
    viewport: Viewport,
    opts: &SvgExportOptions,
) -> Result<Vec<u8>, ExportError> {
    let svg = render_svg(data, layout, degrees, viewport, opts);
    rasterize_svg(&svg, opts.width, opts.height)
}

/// Fitted-viewport PNG variant (mirrors [`render_svg_fitted`] optics).
#[cfg(feature = "png-export")]
pub fn render_png_fitted(
    data: &GraphData,
    layout: &ForceLayout,
    degrees: &[usize],
    width: u32,
    height: u32,
) -> Result<Vec<u8>, ExportError> {
    let svg = render_svg_fitted(data, layout, degrees, width, height);
    rasterize_svg(&svg, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GraphNode;

    fn graph(n: usize, edges: &[(usize, usize)], labels: &[&str]) -> (GraphData, ForceLayout) {
        let data = GraphData::new(
            (0..n)
                .map(|i| GraphNode::new(format!("n{i}"), labels[i].to_string()))
                .collect(),
            edges.to_vec(),
        );
        (data.clone(), ForceLayout::new(&data))
    }

    fn opts(mode: LabelMode) -> SvgExportOptions {
        SvgExportOptions {
            width: 800,
            height: 600,
            background: None,
            show_labels: mode,
        }
    }

    fn placed(
        data: GraphData,
        spots: &[(f32, f32)],
    ) -> (GraphData, ForceLayout) {
        let mut layout = ForceLayout::new(&data);
        for (i, &p) in spots.iter().enumerate() {
            layout.set_position(i, p);
        }
        (data, layout)
    }

    #[test]
    fn svg_header_and_viewbox() {
        let (data, layout) = graph(1, &[], &["Only"]);
        let svg = render_svg(&data, &layout, &[0], Viewport::fit(layout.positions(), (800.0, 600.0)), &opts(LabelMode::None));
        assert!(svg.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(svg.contains("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 800 600\" width=\"800\" height=\"600\">"));
        assert!(svg.trim_end().ends_with("</svg>"));
    }

    #[test]
    fn node_circles_count_valid_nodes() {
        let (data, layout) = graph(3, &[], &["A", "B", "C"]);
        let svg = render_svg(&data, &layout, &[0, 1, 2], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &opts(LabelMode::None));
        assert_eq!(svg.matches("<circle").count(), 3);
    }

    #[test]
    fn edge_lines_skip_invalid_and_self() {
        let (data, layout) = graph(3, &[(0, 1), (0, 0), (0, 99), (2, 1)], &["A", "B", "C"]);
        let svg = render_svg(&data, &layout, &[0, 0, 0], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &opts(LabelMode::None));
        assert_eq!(svg.matches("<line").count(), 2);
    }

    #[test]
    fn label_escaping() {
        let (data, layout) = graph(1, &[], &["A & B <C> \"D\" 'E'"]);
        let svg = render_svg(&data, &layout, &[0], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &opts(LabelMode::All));
        assert!(svg.contains("A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;"));
        assert!(!svg.contains("<C>"));
    }

    #[test]
    fn auto_lod_hub_labelled_leaf_not_at_tiny_scale() {
        let (data, layout) = graph(2, &[(0, 1)], &["HubNode", "LeafNode"]);
        let vp = Viewport { scale: 0.01, offset: (0.0, 0.0) };
        let svg = render_svg(&data, &layout, &[8, 0], vp, &opts(LabelMode::Auto));
        assert!(svg.contains(">HubNode</text>"), "degree >= LABEL_DEGREE must label: {svg}");
        assert!(!svg.contains(">LeafNode</text>"));
        // Same slice zoomed in labels the leaf too (scale >= LABEL_ZOOM).
        let zoomed = render_svg(&data, &layout, &[8, 0], Viewport { scale: LABEL_ZOOM, offset: (0.0, 0.0) }, &opts(LabelMode::Auto));
        assert!(zoomed.contains(">LeafNode</text>"));
    }

    #[test]
    fn label_mode_all_and_none_override() {
        let (data, layout) = graph(2, &[(0, 1)], &["Alpha", "Beta"]);
        let vp = Viewport { scale: 0.01, offset: (0.0, 0.0) };
        let all = render_svg(&data, &layout, &[0, 0], vp, &opts(LabelMode::All));
        assert!(all.contains(">Alpha</text>") && all.contains(">Beta</text>"));
        let none = render_svg(&data, &layout, &[99, 99], Viewport { scale: 5.0, offset: (0.0, 0.0) }, &opts(LabelMode::None));
        assert!(!none.contains("<text"));
    }

    #[test]
    fn fitted_render_recenters_symmetric_pair() {
        let (data, layout) = placed(
            GraphData::new(
                vec![GraphNode::new("a", "A"), GraphNode::new("b", "B")],
                vec![(0, 1)],
            ),
            &[(-100.0, 0.0), (100.0, 0.0)],
        );
        let fitted = render_svg_fitted(&data, &layout, &[1, 1], 400, 300);
        // fit: scale = 400/200 = 2, midpoint (0,0) -> centres at x=200:
        // node cx = 0.00 and 400.00, cy = 150.00.
        assert!(fitted.contains("cx=\"0.00\" cy=\"150.00\""), "{fitted}");
        assert!(fitted.contains("cx=\"400.00\" cy=\"150.00\""), "{fitted}");
        let identity = render_svg(
            &data,
            &layout,
            &[1, 1],
            Viewport { scale: 1.0, offset: (0.0, 0.0) },
            &SvgExportOptions { width: 400, height: 300, background: None, show_labels: LabelMode::None },
        );
        assert_ne!(fitted, identity);
    }

    #[test]
    fn empty_graph_valid_svg() {
        let data = GraphData::default();
        let layout = ForceLayout::default();
        let mut o = opts(LabelMode::All);
        o.background = Some("#112233".to_string());
        let svg = render_svg(&data, &layout, &[], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &o);
        assert!(svg.starts_with("<?xml"));
        assert_eq!(svg.matches("<circle").count(), 0);
        assert_eq!(svg.matches("<line").count(), 0);
        assert_eq!(svg.matches("<text").count(), 0);
        assert!(svg.contains("fill=\"#112233\""));
    }

    #[test]
    fn non_finite_nodes_and_edges_skipped() {
        let (data, layout) = placed(
            GraphData::new(
                vec![
                    GraphNode::new("ok", "OkNode"),
                    GraphNode::new("nan", "NanNode"),
                    GraphNode::new("inf", "InfNode"),
                ],
                vec![(0, 1), (0, 2)],
            ),
            &[(10.0, 10.0), (f32::NAN, 0.0), (f32::INFINITY, 0.0)],
        );
        let svg = render_svg(&data, &layout, &[2, 1, 1], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &opts(LabelMode::All));
        assert_eq!(svg.matches("<circle").count(), 1);
        assert_eq!(svg.matches("<line").count(), 0);
        assert!(svg.contains(">OkNode</text>"));
        assert!(!svg.contains("NanNode") && !svg.contains("InfNode"));
        assert!(!svg.contains("NaN") && !svg.contains("inf"));
    }

    #[test]
    fn short_degrees_slice_treated_as_zero() {
        let (data, layout) = graph(2, &[(0, 1)], &["A", "B"]);
        let svg = render_svg(&data, &layout, &[], Viewport { scale: 0.01, offset: (0.0, 0.0) }, &opts(LabelMode::Auto));
        // node_radius(0) = 4.0 for both; no labels at tiny scale.
        assert_eq!(svg.matches("r=\"4.00\"").count(), 2);
        assert!(!svg.contains("<text"));
    }

    #[test]
    fn background_rect_inserted_verbatim_when_present() {
        let (data, layout) = graph(1, &[], &["Only"]);
        let mut o = opts(LabelMode::None);
        let plain = render_svg(&data, &layout, &[0], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &o);
        assert!(!plain.contains("<rect"));
        o.background = Some("#AABBCC".to_string());
        let with_bg = render_svg(&data, &layout, &[0], Viewport { scale: 1.0, offset: (0.0, 0.0) }, &o);
        assert!(with_bg.contains("<rect x=\"0.00\" y=\"0.00\" width=\"800.00\" height=\"600.00\" fill=\"#AABBCC\"/>"));
    }

    #[cfg(feature = "png-export")]
    fn png_dims(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "PNG magic");
        assert_eq!(&png[12..16], b"IHDR");
        (
            u32::from_be_bytes([png[16], png[17], png[18], png[19]]),
            u32::from_be_bytes([png[20], png[21], png[22], png[23]]),
        )
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn png_magic_and_ihdr_dims_match_opts() {
        let (data, layout) = graph(2, &[(0, 1)], &["A", "B"]);
        let png = render_png(
            &data,
            &layout,
            &[1, 1],
            Viewport {
                scale: 1.0,
                offset: (0.0, 0.0),
            },
            &opts(LabelMode::None),
        )
        .expect("png render");
        assert_eq!(png_dims(&png), (800, 600));
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn png_zero_size_is_err() {
        let (data, layout) = graph(1, &[], &["A"]);
        let mut o = opts(LabelMode::None);
        o.width = 0;
        assert_eq!(
            render_png(
                &data,
                &layout,
                &[0],
                Viewport {
                    scale: 1.0,
                    offset: (0.0, 0.0)
                },
                &o
            ),
            Err(ExportError::ZeroSize)
        );
        assert_eq!(
            render_png_fitted(&data, &layout, &[0], 0, 300),
            Err(ExportError::ZeroSize)
        );
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn png_empty_graph_still_encodes() {
        let data = GraphData::default();
        let layout = ForceLayout::default();
        let mut o = opts(LabelMode::All);
        o.width = 320;
        o.height = 200;
        o.background = Some("#112233".to_string());
        let png = render_png(
            &data,
            &layout,
            &[],
            Viewport {
                scale: 1.0,
                offset: (0.0, 0.0),
            },
            &o,
        )
        .expect("empty graph encodes");
        assert_eq!(png_dims(&png), (320, 200));
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn png_fitted_dims_match_request() {
        let (data, layout) = graph(2, &[(0, 1)], &["A", "B"]);
        let png = render_png_fitted(&data, &layout, &[1, 1], 400, 300).expect("fitted png");
        assert_eq!(png_dims(&png), (400, 300));
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn pick_sans_family_empty_db_is_none() {
        let db = fontdb::Database::new();
        assert_eq!(pick_sans_family(&db), None);
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn shared_font_db_is_one_global_arc() {
        // Non-panic + same allocation across calls. Face count is
        // environment-dependent (fontless CI runners may have none),
        // so no `> 0` assertion — see FONTDB_FIX.md.
        let a = shared_font_db();
        let b = shared_font_db();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        // Probe must not panic on whatever loaded; when it finds a
        // family, that family must exist in the db.
        if let Some(family) = pick_sans_family(&a) {
            assert!(a.faces().any(|f| f
                .families
                .iter()
                .any(|(name, _lang)| name.as_str() == family.as_str())));
        }
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn png_with_labels_encodes() {
        // Exercises the font-resolver path (labels on): must encode
        // successfully with or without system fonts present.
        let (data, layout) = graph(2, &[(0, 1)], &["Alpha", "Beta"]);
        let png = render_png(
            &data,
            &layout,
            &[1, 1],
            Viewport {
                scale: 1.0,
                offset: (0.0, 0.0),
            },
            &opts(LabelMode::All),
        )
        .expect("labelled png encodes");
        assert_eq!(png_dims(&png), (800, 600));
    }

    #[cfg(feature = "png-export")]
    #[test]
    fn png_output_is_deterministic() {
        let (data, layout) = graph(2, &[(0, 1)], &["A", "B"]);
        let vp = Viewport {
            scale: 1.0,
            offset: (0.0, 0.0),
        };
        let a = render_png(&data, &layout, &[1, 1], vp, &opts(LabelMode::None)).expect("first");
        let b = render_png(&data, &layout, &[1, 1], vp, &opts(LabelMode::None)).expect("second");
        assert_eq!(a, b);
    }
}
