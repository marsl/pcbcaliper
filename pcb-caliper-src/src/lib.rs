wit_bindgen::generate!({ path: "wit", world: "pcb-caliper-plugin" });

use craft::plugin::types::{Datum, FieldFailure, PluginError, Value as Cell};
use craft::plugin::ui::{self, Column, Declarations, DockZone, Layout, Node, PanelSpec, SelectionMode, TableSpec, UiEvent, Widget};
use craft::plugin::{commands, control, files};
use exports::craft::plugin::entry::Guest;
use exports::craft::plugin::ui_provider::Guest as UiGuest;
use serde_json::{Value, json};
use std::io::Read;

const PANEL_ID: &str = "measure";
const MAX_IMAGE_BYTES: u64 = 24 * 1024 * 1024;
const MAX_FEATURES: usize = 64;

struct Plugin;

impl Guest for Plugin {
    fn execute(entry: String, params: String) -> Result<String, PluginError> {
        let params: Value = serde_json::from_str(&params).map_err(|e| invalid("params", e))?;
        match entry.as_str() {
            "calibrate" => {
                let input = Input::parse(&params)?;
                let trace = params.get("trace").and_then(Value::as_bool).unwrap_or(true);
                let sketch = params.get("sketch").and_then(Value::as_str).unwrap_or("Measured outline").trim().to_string();
                if trace && sketch.is_empty() {
                    return Err(invalid("sketch", "name the sketch to create"));
                }

                control::progress(0.05, "Reading the imported canvas from the design");
                let source = read_canvas(&params)?;
                let canvas = source.name.clone();
                let decoded = decode_image(&source.bytes, &canvas)?;
                let measurement = measure(&input, decoded, canvas.clone())?;
                let scale = measurement.mm_per_px;
                let width = measurement.image.width as f64 * scale;
                let height = measurement.image.height as f64 * scale;
                // Align canvas and sketch, with the canvas bottom-right corner at the coordinate
                // origin: the canvas then spans [-width, 0] x [0, height].
                let center = [-width / 2.0, height / 2.0];
                commands::run(
                    "canvas.edit",
                    &json!({"canvas": canvas, "width": width, "center": center, "angle": 0.0, "flip": false}).to_string(),
                )?;
                let bbox = measurement.bbox_px;
                let origin = [-width + bbox[0] as f64 * scale, (measurement.image.height - (bbox[3] + 1)) as f64 * scale];
                let trace_reply: Option<Value> = if trace {
                    match &measurement.clean_plan {
                        Some(plan) => Some(build_native_sketch(plan, &sketch, origin)?),
                        None => None,
                    }
                } else {
                    None
                };
                show_panel(&measurement)?;
                Ok(json!({
                    "calibrated": {
                        "canvas": canvas,
                        "canvas_width_mm": round3(width),
                        "canvas_height_mm": round3(height),
                        "canvas_center_mm": [round3(center[0]), round3(center[1])],
                        "canvas_bottom_right_mm": [0.0, 0.0],
                        "canvas_angle_deg": 0.0,
                        "sketch_origin_mm": [round3(origin[0]), round3(origin[1])],
                        "image_width_px": measurement.image.width,
                        "image_height_px": measurement.image.height,
                        "mm_per_px": round6(scale),
                        "known_length_mm": round3(input.known_length),
                        "known_span": input.known_span.as_str(),
                    },
                    "trace": trace_reply,
                    "measurement": measurement.to_json(),
                })
                .to_string())
            }
            other => Err(invalid("entry", format!("no entry `{other}`"))),
        }
    }
}

impl UiGuest for Plugin {
    fn describe() -> Declarations {
        let column = |key: &str, label: &str| Column { key: key.into(), label: label.into(), unit: None };
        let table = TableSpec {
            bind: "/rows".into(),
            row_id: "id".into(),
            columns: vec![
                column("item", "Measurement"),
                column("value", "Value"),
                column("x", "X"),
                column("y", "Y"),
                column("note", "Note"),
            ],
            select: SelectionMode::None,
            on_select: None,
            on_edit: None,
        };
        let nodes = vec![
            Node { widget: Widget::Group(vec![1, 2]) },
            Node { widget: Widget::Table(table) },
            Node {
                widget: Widget::Text(
                    "The canvas and sketch are aligned; the canvas bottom-right corner sits at the coordinate origin. Values are in mm."
                        .into(),
                ),
            },
        ];
        let panel = PanelSpec {
            id: PANEL_ID.into(),
            title: "PCB Caliper".into(),
            zones: vec![DockZone::Right, DockZone::Bottom],
            layout: Layout { root: 0, nodes },
        };
        Declarations { ui_version: 1, panels: vec![panel], workspaces: vec![] }
    }

    fn on_event(_event: UiEvent) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_enter(_workspace: String) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_exit(_workspace: String) -> Result<(), PluginError> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    OverallWidth,
    OverallHeight,
    OverallLongest,
    OverallShortest,
    MainWidth,
    MainHeight,
    MainLongest,
    MainShortest,
}

impl Span {
    fn parse(text: &str) -> Result<Self, PluginError> {
        match text {
            "overall_width" => Ok(Self::OverallWidth),
            "overall_height" => Ok(Self::OverallHeight),
            "overall_longest" => Ok(Self::OverallLongest),
            "overall_shortest" => Ok(Self::OverallShortest),
            "main_width" => Ok(Self::MainWidth),
            "main_height" => Ok(Self::MainHeight),
            "main_longest" => Ok(Self::MainLongest),
            "main_shortest" => Ok(Self::MainShortest),
            other => Err(invalid(
                "known_span",
                format!("unknown span `{other}`; use overall_width, overall_height, overall_longest, overall_shortest, main_width, main_height, main_longest or main_shortest"),
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::OverallWidth => "overall_width",
            Self::OverallHeight => "overall_height",
            Self::OverallLongest => "overall_longest",
            Self::OverallShortest => "overall_shortest",
            Self::MainWidth => "main_width",
            Self::MainHeight => "main_height",
            Self::MainLongest => "main_longest",
            Self::MainShortest => "main_shortest",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::OverallWidth => "overall width",
            Self::OverallHeight => "overall height",
            Self::OverallLongest => "overall longest side",
            Self::OverallShortest => "overall shortest side",
            Self::MainWidth => "main body width",
            Self::MainHeight => "main body height",
            Self::MainLongest => "main body longest side",
            Self::MainShortest => "main body shortest side",
        }
    }
}

struct Input {
    known_length: f64,
    known_span: Span,
    known_height: f64,
    known_height_span: Span,
    tolerance: f64,
    min_feature: f64,
}

impl Input {
    fn parse(params: &Value) -> Result<Self, PluginError> {
        let known_length = number(params, "known_length", 40.0);
        if !known_length.is_finite() || known_length <= 0.0 {
            return Err(invalid("known_length", "must be a positive length in mm"));
        }
        let known_span = Span::parse(params.get("known_span").and_then(Value::as_str).unwrap_or("overall_width"))?;
        let known_height = number(params, "known_height", 0.0);
        if !known_height.is_finite() || known_height < 0.0 {
            return Err(invalid("known_height", "must be 0 (off) or a positive length in mm"));
        }
        let known_height_span = Span::parse(params.get("known_height_span").and_then(Value::as_str).unwrap_or("overall_height"))?;
        let tolerance = number(params, "tolerance", 100.0);
        if !tolerance.is_finite() || !(1.0..=300.0).contains(&tolerance) {
            return Err(invalid("tolerance", "must be between 1 and 300"));
        }
        let min_feature = number(params, "min_feature", 1.0);
        if !min_feature.is_finite() || min_feature <= 0.0 {
            return Err(invalid("min_feature", "must be a positive length in mm"));
        }
        Ok(Self { known_length, known_span, known_height, known_height_span, tolerance, min_feature })
    }
}

fn number(params: &Value, key: &str, default: f64) -> f64 {
    params.get(key).and_then(Value::as_f64).unwrap_or(default)
}

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

struct Image {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

#[derive(Clone)]
struct Feature {
    id: usize,
    round: bool,
    center_mm: [f64; 2],
    width_mm: f64,
    height_mm: f64,
    diameter_mm: f64,
    area_mm2: f64,
    fill: f64,
    aspect: f64,
}

struct Measurement {
    image: Image,
    image_file: String,
    background_rgb: [f64; 3],
    calibration: Calibration,
    mm_per_px: f64,
    overall: SpanSize,
    main: SpanSize,
    area_mm2: f64,
    area_px: u64,
    features: Vec<Feature>,
    features_total: usize,
    round_count: usize,
    markings_ignored: usize,
    clean_plan: Option<CleanPlan>,
    /// Inclusive pixel bounding box of the object in the image: [x0, y0, x1, y1].
    bbox_px: [usize; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
struct CleanArc {
    edge: Edge,
    convex: bool,
    center: [f64; 2],
    radius: f64,
}

#[derive(Clone, Copy, Debug)]
struct CleanHole {
    center: [f64; 2],
    diameter: f64,
}

/// Native sketch geometry derived from the silhouette: a body rectangle, circular tabs and
/// semicircular notches on its four edges, and isolated round holes. All coordinates are in mm
/// with the origin at the bottom-left of the overall outline and +Y upwards (sketch coordinates).
#[derive(Clone, Debug)]
struct CleanPlan {
    width: f64,
    height: f64,
    left: f64,
    right: f64,
    bottom: f64,
    top: f64,
    arcs: Vec<CleanArc>,
    holes: Vec<CleanHole>,
    /// When the silhouette is not a rectangle with edge tabs/notches, the simplified outer
    /// contour in sketch coordinates (mm, origin bottom-left, +Y up).
    polygon: Option<Vec<[f64; 2]>>,
}

struct RawRoundHole {
    center_px: [f64; 2],
    diameter_mm: f64,
}

struct DetectedArc {
    center_px: [f64; 2],
    radius_px: f64,
    edge: Edge,
    convex: bool,
}

struct Calibration {
    known_length_mm: f64,
    known_span: &'static str,
    reference_px: f64,
    known_height_mm: f64,
    known_height_span: &'static str,
    height_reference_px: Option<f64>,
    height_mm_per_px: Option<f64>,
    scale_difference_percent: Option<f64>,
    mm_per_px: f64,
    calibrated_image_width_mm: f64,
}

struct SpanSize {
    width_mm: f64,
    height_mm: f64,
    width_px: usize,
    height_px: usize,
}

impl Measurement {
    fn to_json(&self) -> Value {
        let features: Vec<Value> = self
            .features
            .iter()
            .map(|f| {
                json!({
                    "id": f.id,
                    "kind": if f.round { "round" } else { "irregular" },
                    "center_mm": [round3(f.center_mm[0]), round3(f.center_mm[1])],
                    "width_mm": round3(f.width_mm),
                    "height_mm": round3(f.height_mm),
                    "equivalent_diameter_mm": round3(f.diameter_mm),
                    "area_mm2": round3(f.area_mm2),
                    "fill_ratio": round3(f.fill),
                    "aspect_ratio": round3(f.aspect),
                })
            })
            .collect();
        json!({
            "image": {"file": self.image_file, "width_px": self.image.width, "height_px": self.image.height},
            "background_rgb": [round1(self.background_rgb[0]), round1(self.background_rgb[1]), round1(self.background_rgb[2])],
            "calibration": {
                "known_length_mm": round3(self.calibration.known_length_mm),
                "known_span": self.calibration.known_span,
                "reference_px": round2(self.calibration.reference_px),
                "known_height_mm": round3(self.calibration.known_height_mm),
                "known_height_span": self.calibration.known_height_span,
                "height_reference_px": self.calibration.height_reference_px.map(round2),
                "height_mm_per_px": self.calibration.height_mm_per_px.map(round6),
                "scale_difference_percent": self.calibration.scale_difference_percent.map(round3),
                "mm_per_px": round6(self.calibration.mm_per_px),
                "calibrated_image_width_mm": round3(self.calibration.calibrated_image_width_mm),
            },
            "outline": {
                "overall": {
                    "width_mm": round3(self.overall.width_mm),
                    "height_mm": round3(self.overall.height_mm),
                    "width_px": self.overall.width_px,
                    "height_px": self.overall.height_px,
                },
                "main": {
                    "width_mm": round3(self.main.width_mm),
                    "height_mm": round3(self.main.height_mm),
                    "width_px": self.main.width_px,
                    "height_px": self.main.height_px,
                },
                "area_mm2": round2(self.area_mm2),
                "area_px": self.area_px,
            },
            "features_total": self.features_total,
            "round_count": self.round_count,
            "irregular_count": 0,
            "markings_ignored": self.markings_ignored,
            "features": features,
            "clean_sketch": self.clean_plan.as_ref().map(|p| json!({
                "arcs": p.arcs.len(),
                "circles": p.holes.len(),
                "tabs": p.arcs.iter().filter(|a| a.convex).count(),
                "notches": p.arcs.iter().filter(|a| !a.convex).count(),
            })),
            "summary": self.summary(),
        })
    }

    fn summary(&self) -> String {
        let mut text = format!(
            "Overall {:.2} x {:.2} mm (main body {:.2} x {:.2} mm), outline area {:.1} mm^2; {} round openings ({} light markings ignored)",
            self.overall.width_mm,
            self.overall.height_mm,
            self.main.width_mm,
            self.main.height_mm,
            self.area_mm2,
            self.round_count,
            self.markings_ignored
        );
        if self.features_total > self.features.len() {
            text.push_str(&format!(", largest {} listed", self.features.len()));
        }
        text.push('.');
        text
    }

    fn panel_rows(&self) -> Vec<[String; 5]> {
        let mut rows: Vec<[String; 5]> = Vec::new();
        let dash = "—".to_string();
        rows.push([
            "Calibration".into(),
            format!("{:.5} mm/px", self.calibration.mm_per_px),
            dash.clone(),
            dash.clone(),
            format!(
                "{:.2} mm = {:.0} px ({})",
                self.calibration.known_length_mm,
                self.calibration.reference_px,
                self.calibration.known_span_label()
            ),
        ]);
        if let (Some(h_px), Some(h_scale), Some(diff)) = (
            self.calibration.height_reference_px,
            self.calibration.height_mm_per_px,
            self.calibration.scale_difference_percent,
        ) {
            rows.push([
                "Calibration — height".into(),
                format!("{h_scale:.5} mm/px"),
                dash.clone(),
                dash.clone(),
                format!(
                    "{:.2} mm = {:.0} px ({}), combined scale; difference {:.2}%",
                    self.calibration.known_height_mm,
                    h_px,
                    self.calibration.known_height_span_label(),
                    diff
                ),
            ]);
        }
        rows.push([
            "Outline — overall width".into(),
            format!("{:.2} mm", self.overall.width_mm),
            dash.clone(),
            dash.clone(),
            "outer silhouette incl. tabs".into(),
        ]);
        rows.push([
            "Outline — overall height".into(),
            format!("{:.2} mm", self.overall.height_mm),
            dash.clone(),
            dash.clone(),
            "outer silhouette incl. tabs".into(),
        ]);
        rows.push([
            "Outline — main body width".into(),
            format!("{:.2} mm", self.main.width_mm),
            dash.clone(),
            dash.clone(),
            "prevailing outline edges, without tabs".into(),
        ]);
        rows.push([
            "Outline — main body height".into(),
            format!("{:.2} mm", self.main.height_mm),
            dash.clone(),
            dash.clone(),
            "prevailing outline edges, without tabs".into(),
        ]);
        rows.push(["Outline — area".into(), format!("{:.1} mm²", self.area_mm2), dash.clone(), dash.clone(), "inside the outer silhouette".into()]);
        rows.push([
            "Calibrated image width".into(),
            format!("{:.2} mm", self.calibration.calibrated_image_width_mm),
            dash.clone(),
            dash.clone(),
            "full image width at this scale".into(),
        ]);
        for f in &self.features {
            rows.push([
                format!("Round opening {}", f.id),
                format!("Ø {:.2} mm", f.diameter_mm),
                format!("{:.2} mm", f.center_mm[0]),
                format!("{:.2} mm", f.center_mm[1]),
                format!("area {:.2} mm², fill {:.2}", f.area_mm2, f.fill),
            ]);
        }
        rows
    }
}

impl Calibration {
    fn known_span_label(&self) -> &'static str {
        Span::parse(self.known_span).map(Span::label).unwrap_or("overall width")
    }

    fn known_height_span_label(&self) -> &'static str {
        Span::parse(self.known_height_span).map(Span::label).unwrap_or("overall height")
    }
}

fn show_panel(m: &Measurement) -> Result<(), PluginError> {
    let rows = m.panel_rows();
    let mut cells = Vec::with_capacity(rows.len() * 6);
    for (i, row) in rows.iter().enumerate() {
        let mut push = |key: &str, text: &str| {
            cells.push(Datum { path: format!("/rows/{i}/{key}"), value: Cell::Text(text.into()) });
        };
        push("id", &format!("row{i}"));
        push("item", &row[0]);
        push("value", &row[1]);
        push("x", &row[2]);
        push("y", &row[3]);
        push("note", &row[4]);
    }
    ui::clear_data(PANEL_ID)?;
    ui::set_data(PANEL_ID, &cells)?;
    ui::show_panel(PANEL_ID, true)
}

/// Morphological closing with a small disk (dilate then erode), used to reconnect muted board
/// colour regions split by silkscreen lines or small components.
fn morph_close(mask: &[bool], width: usize, height: usize, radius: i32) -> Vec<bool> {
    let mut offsets: Vec<(i32, i32)> = Vec::new();
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= radius * radius {
                offsets.push((dx, dy));
            }
        }
    }
    let n = width * height;
    let mut dilated = vec![false; n];
    for y in 0..height {
        for x in 0..width {
            let mut on = false;
            for &(dx, dy) in &offsets {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx >= 0 && ny >= 0 && nx < width as i32 && ny < height as i32 && mask[ny as usize * width + nx as usize] {
                    on = true;
                    break;
                }
            }
            dilated[y * width + x] = on;
        }
    }
    let mut closed = vec![false; n];
    for y in 0..height {
        for x in 0..width {
            let mut on = true;
            for &(dx, dy) in &offsets {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx >= 0 && ny >= 0 && nx < width as i32 && ny < height as i32 {
                    if !dilated[ny as usize * width + nx as usize] {
                        on = false;
                        break;
                    }
                }
            }
            closed[y * width + x] = on;
        }
    }
    closed
}

fn decode_image(bytes: &[u8], label: &str) -> Result<Image, PluginError> {
    let decoded = image::load_from_memory(bytes).map_err(|e| invalid("canvas", format!("cannot decode the image of canvas `{label}` as PNG or JPEG: {e}")))?;
    if decoded.width() as u64 * decoded.height() as u64 > 30_000_000 {
        return Err(PluginError::Unsupported("the canvas image is larger than 30 megapixels; scale it down before measuring".into()));
    }
    let rgb_image = decoded.to_rgb8();
    Ok(Image { width: rgb_image.width() as usize, height: rgb_image.height() as usize, rgb: rgb_image.into_raw() })
}

fn measure(input: &Input, image: Image, image_file: String) -> Result<Measurement, PluginError> {
    let width = image.width;
    let height = image.height;

    control::progress(0.40, "Finding object outline");
    let bg = background_color(&image);
    let tolerance2 = input.tolerance * input.tolerance;
    let n = width * height;
    let mut diff_mask = vec![false; n];
    let mut chroma_mask = vec![false; n];
    for i in 0..n {
        let r = image.rgb[3 * i] as f64;
        let g = image.rgb[3 * i + 1] as f64;
        let b = image.rgb[3 * i + 2] as f64;
        let dr = r - bg[0];
        let dg = g - bg[1];
        let db = b - bg[2];
        if dr * dr + dg * dg + db * db > tolerance2 {
            diff_mask[i] = true;
        }
        if r.max(g).max(b) - r.min(g).min(b) > 30.0 {
            chroma_mask[i] = true;
        }
    }
    let (diff_labels, diff_comps) = label_components(&diff_mask, width, height);
    let (chroma_labels, chroma_comps) = label_components(&chroma_mask, width, height);
    let largest_area = |comps: &[Component]| comps.iter().map(|c| c.area).max().unwrap_or(0);
    let diff_area = largest_area(&diff_comps);
    let chroma_area = largest_area(&chroma_comps);
    if diff_area < 64 && chroma_area < 64 {
        return Err(PluginError::Unsupported("no object was found against the background; raise the background tolerance or use an image with a plain background".into()));
    }
    let use_chroma = chroma_area * 5 >= diff_area * 3;
    let (fg, fg_labels, fg_comps) = if use_chroma {
        (chroma_mask, chroma_labels, chroma_comps)
    } else {
        (diff_mask, diff_labels, diff_comps)
    };
    let main_idx = fg_comps
        .iter()
        .enumerate()
        .max_by_key(|(_, c)| c.area)
        .map(|(i, _)| i + 1)
        .ok_or_else(|| PluginError::Unsupported("no object was found against the background".into()))?;
    let main = &fg_comps[main_idx - 1];
    if main.area < 64 {
        return Err(PluginError::Unsupported("the largest object is too small to measure reliably".into()));
    }
    let x0 = main.min_x;
    let x1 = main.max_x;
    let y0 = main.min_y;
    let y1 = main.max_y;
    let overall_w_px = x1 - x0 + 1;
    let overall_h_px = y1 - y0 + 1;

    let (top_mode, bottom_mode, left_mode, right_mode) = edge_modes(&fg_labels, main_idx as u32, width, height, x0, x1, y0, y1);
    let main_w_px = right_mode.saturating_sub(left_mode) + 1;
    let main_h_px = bottom_mode.saturating_sub(top_mode) + 1;

    control::progress(0.65, "Measuring openings");
    let complement: Vec<bool> = fg.iter().map(|v| !v).collect();
    let (bg_labels, bg_comps) = label_components(&complement, width, height);
    // area, cx (relative to bbox), cy, width_px, height_px, mean brightness, mean chroma
    let mut holes: Vec<(u64, f64, f64, usize, usize, f64, f64)> = Vec::new();
    let mut hole_area_total: u64 = 0;
    for (ci, comp) in bg_comps.iter().enumerate() {
        if comp.border {
            continue;
        }
        if comp.min_x < x0 || comp.max_x > x1 || comp.min_y < y0 || comp.max_y > y1 {
            continue;
        }
        hole_area_total += comp.area;
        let area = comp.area as f64;
        let cx = comp.sum_x / area;
        let cy = comp.sum_y / area;
        let label_id = (ci + 1) as u32;
        let (mut sr, mut sg, mut sb, mut count) = (0u64, 0u64, 0u64, 0u64);
        for yy in comp.min_y..=comp.max_y {
            for xx in comp.min_x..=comp.max_x {
                let idx = yy * width + xx;
                if bg_labels[idx] == label_id {
                    sr += image.rgb[3 * idx] as u64;
                    sg += image.rgb[3 * idx + 1] as u64;
                    sb += image.rgb[3 * idx + 2] as u64;
                    count += 1;
                }
            }
        }
        let mean = if count > 0 {
            [sr as f64 / count as f64, sg as f64 / count as f64, sb as f64 / count as f64]
        } else {
            [0.0; 3]
        };
        let brightness = 0.299 * mean[0] + 0.587 * mean[1] + 0.114 * mean[2];
        let chroma = mean[0].max(mean[1]).max(mean[2]) - mean[0].min(mean[1]).min(mean[2]);
        holes.push((comp.area, cx - x0 as f64, cy - y0 as f64, comp.max_x - comp.min_x + 1, comp.max_y - comp.min_y + 1, brightness, chroma));
    }

    let span_px = |span: Span| -> f64 {
        match span {
            Span::OverallWidth => overall_w_px as f64,
            Span::OverallHeight => overall_h_px as f64,
            Span::OverallLongest => overall_w_px.max(overall_h_px) as f64,
            Span::OverallShortest => overall_w_px.min(overall_h_px) as f64,
            Span::MainWidth => main_w_px as f64,
            Span::MainHeight => main_h_px as f64,
            Span::MainLongest => main_w_px.max(main_h_px) as f64,
            Span::MainShortest => main_w_px.min(main_h_px) as f64,
        }
    };
    let reference_px = span_px(input.known_span);
    if reference_px <= 0.0 {
        return Err(PluginError::Unsupported("the reference span has no pixels to calibrate from".into()));
    }
    let scale_width = input.known_length / reference_px;
    let mut scale = scale_width;
    let mut height_reference_px = None;
    let mut height_mm_per_px = None;
    let mut scale_difference_percent = None;
    if input.known_height > 0.0 {
        let h_ref = span_px(input.known_height_span);
        if h_ref <= 0.0 {
            return Err(PluginError::Unsupported("the height reference span has no pixels to calibrate from".into()));
        }
        let scale_height = input.known_height / h_ref;
        // Least-squares isotropic scale from both known dimensions.
        scale = (input.known_length * reference_px + input.known_height * h_ref) / (reference_px * reference_px + h_ref * h_ref);
        height_reference_px = Some(h_ref);
        height_mm_per_px = Some(scale_height);
        scale_difference_percent = Some((scale_height - scale_width) / scale_width * 100.0);
    }

    let mut round_candidates: Vec<Feature> = Vec::new();
    let mut raw_round_all: Vec<RawRoundHole> = Vec::new();
    let mut markings_ignored = 0usize;
    for &(area, cx_px, cy_px, bw_px, bh_px, brightness, chroma) in &holes {
        let area_f = area as f64;
        let diameter_mm = 2.0 * (area_f / std::f64::consts::PI).sqrt() * scale;
        if diameter_mm < input.min_feature {
            continue;
        }
        let fill = area_f / (bw_px as f64 * bh_px as f64);
        let aspect = bw_px as f64 / bh_px as f64;
        let shape_round = (0.66..=0.86).contains(&fill) && (0.78..=1.28).contains(&aspect);
        // Real through-holes show the bright, neutral background/light through them; dark or
        // strongly green-tinted spots are metal pads/reflections, and irregular shapes are
        // silkscreen or markings.
        let round = shape_round && brightness >= 185.0 && chroma <= 50.0;
        if !round {
            markings_ignored += 1;
            continue;
        }
        raw_round_all.push(RawRoundHole {
            center_px: [cx_px + x0 as f64, cy_px + y0 as f64],
            diameter_mm,
        });
        round_candidates.push(Feature {
            id: 0,
            round: true,
            center_mm: [cx_px * scale, cy_px * scale],
            width_mm: bw_px as f64 * scale,
            height_mm: bh_px as f64 * scale,
            diameter_mm,
            area_mm2: area_f * scale * scale,
            fill,
            aspect,
        });
    }
    round_candidates.sort_by(|a, b| b.area_mm2.partial_cmp(&a.area_mm2).unwrap_or(std::cmp::Ordering::Equal));
    // Keep holes of comparable size: small header/pad openings (below 92% of the largest hole)
    // are not mounting holes and only clutter the report and sketch.
    let max_diameter = round_candidates.iter().map(|f| f.diameter_mm).fold(0.0, f64::max);
    let hole_threshold = (max_diameter * 0.92).max(input.min_feature);
    let mut features: Vec<Feature> = round_candidates.into_iter().filter(|f| f.diameter_mm + 1e-9 >= hole_threshold).collect();
    let raw_round_holes: Vec<RawRoundHole> = raw_round_all.into_iter().filter(|h| h.diameter_mm + 1e-9 >= hole_threshold).collect();
    let features_total = features.len();
    let round_count = features_total;
    features.truncate(MAX_FEATURES);
    for (i, f) in features.iter_mut().enumerate() {
        f.id = i + 1;
    }

    control::progress(0.90, "Summarising measurements");
    let area_px = main.area + hole_area_total;
    let calibration = Calibration {
        known_length_mm: input.known_length,
        known_span: input.known_span.as_str(),
        reference_px,
        known_height_mm: input.known_height,
        known_height_span: input.known_height_span.as_str(),
        height_reference_px,
        height_mm_per_px,
        scale_difference_percent,
        mm_per_px: scale,
        calibrated_image_width_mm: width as f64 * scale,
    };
    let overall = SpanSize {
        width_mm: overall_w_px as f64 * scale,
        height_mm: overall_h_px as f64 * scale,
        width_px: overall_w_px,
        height_px: overall_h_px,
    };
    let main = SpanSize { width_mm: main_w_px as f64 * scale, height_mm: main_h_px as f64 * scale, width_px: main_w_px, height_px: main_h_px };

    control::progress(0.95, "Fitting lines, arcs and circles");
    let clean_plan = build_clean_plan(
        &fg_labels,
        main_idx as u32,
        &bg_labels,
        &bg_comps,
        &raw_round_holes,
        overall.height_mm,
        scale,
        x0,
        x1,
        y0,
        y1,
        width,
        height,
        top_mode,
        bottom_mode,
        left_mode,
        right_mode,
        input.min_feature,
    );
    control::progress(1.0, "Done");
    Ok(Measurement {
        image,
        image_file,
        background_rgb: bg,
        calibration,
        mm_per_px: scale,
        overall,
        main,
        area_mm2: area_px as f64 * scale * scale,
        area_px,
        features,
        features_total,
        round_count,
        markings_ignored,
        clean_plan,
        bbox_px: [x0, y0, x1, y1],
    })
}

#[derive(Clone, Copy)]
enum SketchSegment {
    Line([f64; 2], [f64; 2]),
    Arc { center: [f64; 2], start: [f64; 2], end: [f64; 2], clockwise: bool },
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Rebuild the measured outline with native SolidCraft sketch entities: straight lines, circular
/// arcs (round tabs and semicircular notches) and full circles for the round holes. The geometry is
/// inferred from the silhouette, then constrained and dimensioned by `sketch.auto_constrain`.
fn build_native_sketch(plan: &CleanPlan, name: &str, origin: [f64; 2]) -> Result<Value, PluginError> {
    let plane = json!({
        "origin": [origin[0], origin[1], 0.0],
        "x_dir": [1.0, 0.0, 0.0],
        "y_dir": [0.0, 1.0, 0.0]
    });
    let created_raw = commands::run("sketch.create", &json!({"plane": plane, "name": name}).to_string())?;
    let created: Value = serde_json::from_str(&created_raw).map_err(|e| invalid("sketch", e))?;
    let sketch_id = created.get("sketch").cloned().unwrap_or(Value::Null);

    let mut lines = 0usize;
    let mut arcs = 0usize;
    if let Some(polygon) = &plan.polygon {
        // Complex silhouette: one closed native polyline following the simplified outer contour.
        commands::run("sketch.line", &json!({"points": polygon, "closed": true}).to_string())?;
        lines = polygon.len();
    } else {
        // Walk the body rectangle counter-clockwise starting at its top-right corner. On every
        // edge, arcs are ordered along the travel direction. A convex tab arc runs
        // counter-clockwise from its entry point to its exit point (bulging outwards); a concave
        // notch arc runs clockwise (cutting inwards).
        let edges = [
            (Edge::Top, [plan.right, plan.top], [-1.0, 0.0], [plan.left, plan.top]),
            (Edge::Left, [plan.left, plan.top], [0.0, -1.0], [plan.left, plan.bottom]),
            (Edge::Bottom, [plan.left, plan.bottom], [1.0, 0.0], [plan.right, plan.bottom]),
            (Edge::Right, [plan.right, plan.bottom], [0.0, 1.0], [plan.right, plan.top]),
        ];
        let mut segments: Vec<SketchSegment> = Vec::new();
        for (edge, start, unit, end) in edges {
            let mut list: Vec<&CleanArc> = plan.arcs.iter().filter(|a| a.edge == edge).collect();
            let along = |a: &CleanArc| (a.center[0] - start[0]) * unit[0] + (a.center[1] - start[1]) * unit[1];
            list.sort_by(|a, b| along(a).partial_cmp(&along(b)).unwrap_or(std::cmp::Ordering::Equal));
            let mut cursor = start;
            for a in list {
                let entry = [a.center[0] - a.radius * unit[0], a.center[1] - a.radius * unit[1]];
                let exit = [a.center[0] + a.radius * unit[0], a.center[1] + a.radius * unit[1]];
                if distance(cursor, entry) > 1e-6 {
                    segments.push(SketchSegment::Line(cursor, entry));
                }
                segments.push(SketchSegment::Arc { center: a.center, start: entry, end: exit, clockwise: !a.convex });
                cursor = exit;
            }
            if distance(cursor, end) > 1e-6 {
                segments.push(SketchSegment::Line(cursor, end));
            }
        }
        for segment in &segments {
            if let SketchSegment::Arc { center, start, end, clockwise } = segment {
                let args = json!({"center": center, "start": start, "end": end, "clockwise": clockwise});
                commands::run("sketch.arc.center_point", &args.to_string())?;
                arcs += 1;
            }
        }
        for segment in &segments {
            if let SketchSegment::Line(p0, p1) = segment {
                commands::run("sketch.line", &json!({"points": [p0, p1]}).to_string())?;
                lines += 1;
            }
        }
    }
    for hole in &plan.holes {
        commands::run("sketch.circle.center", &json!({"center": hole.center, "diameter": hole.diameter}).to_string())?;
    }
    // Infer horizontal/vertical, concentric and radius relations, then add driving dimensions
    // until the sketch has no remaining degrees of freedom.
    commands::run("sketch.auto_constrain", &json!({"tolerance": 0.01, "angle_tolerance": 1.0, "dimensions": true}).to_string())?;
    let solve_raw = commands::run("sketch.solve", "{}")?;
    let solve: Value = serde_json::from_str(&solve_raw).map_err(|e| invalid("sketch", e))?;
    commands::run("sketch.finish", "{}")?;

    Ok(json!({
        "method": "native_primitives",
        "name": name,
        "sketch": sketch_id,
        "lines": lines,
        "arcs": arcs,
        "circles": plan.holes.len(),
        "curves": lines + arcs + plan.holes.len(),
        "profiles": solve.get("profiles").cloned().unwrap_or(Value::Null),
        "dof": solve.get("dof").cloned().unwrap_or(Value::Null),
        "status": solve.get("status").cloned().unwrap_or(Value::Null),
        "plan": {
            "origin_mm": [round3(origin[0]), round3(origin[1])],
            "outline": if plan.polygon.is_some() { "contour_polygon" } else { "lines_and_arcs" },
            "width_mm": round3(plan.width),
            "height_mm": round3(plan.height),
            "body_mm": {
                "left": round3(plan.left),
                "right": round3(plan.right),
                "bottom": round3(plan.bottom),
                "top": round3(plan.top),
            },
            "tabs": plan.arcs.iter().filter(|a| a.convex).map(|a| json!({
                "center": [round3(a.center[0]), round3(a.center[1])],
                "radius": round3(a.radius),
            })).collect::<Vec<_>>(),
            "notches": plan.arcs.iter().filter(|a| !a.convex).map(|a| json!({
                "center": [round3(a.center[0]), round3(a.center[1])],
                "radius": round3(a.radius),
            })).collect::<Vec<_>>(),
            "holes": plan.holes.iter().map(|h| json!({
                "center": [round3(h.center[0]), round3(h.center[1])],
                "diameter": round3(h.diameter),
            })).collect::<Vec<_>>(),
        }
    }))
}

/// Bridges short inward bays along the four main body edges on the ordered pixel-corner loop.
/// White header bases or grey connectors that cover the PCB edge leave such bays in the colour
/// mask; filling them restores the straight board edge. Convex chamfers and long stepped corners
/// are not bracketed by two points on the same body edge, so they stay untouched.
#[allow(clippy::too_many_arguments)]
fn bridge_edge_bays(points: &mut [[f64; 2]], x0: usize, x1: usize, y0: usize, y1: usize, top_mode: usize, bottom_mode: usize, left_mode: usize, right_mode: usize) {
    let n = points.len();
    if n < 8 {
        return;
    }
    let top_edge = top_mode as f64;
    let bottom_edge = bottom_mode as f64 + 1.0;
    let left_edge = left_mode as f64;
    let right_edge = right_mode as f64 + 1.0;
    let tol = 2.0;
    let max_depth = 0.09 * (x1 - x0 + 1).min(y1 - y0 + 1) as f64;
    for edge in 0..4 {
        let (t_min, t_max) = if edge < 2 {
            (x0 as f64, x1 as f64 + 1.0)
        } else {
            (y0 as f64, y1 as f64 + 1.0)
        };
        let inward = |p: [f64; 2]| -> f64 {
            match edge {
                0 => p[1] - top_edge,       // Top: inward = down
                1 => bottom_edge - p[1],    // Bottom: inward = up
                2 => p[0] - left_edge,      // Left: inward = right
                _ => right_edge - p[0],     // Right: inward = left
            }
        };
        let along = |p: [f64; 2]| -> f64 { if edge < 2 { p[0] } else { p[1] } };
        let mut state = vec![0u8; n]; // 0 other, 1 on edge, 2 bay candidate
        for i in 0..n {
            let p = points[i];
            let inw = inward(p);
            let t = along(p);
            if inw >= -tol && inw <= tol && t >= t_min - tol && t <= t_max + tol {
                state[i] = 1;
            } else if inw > tol && inw <= max_depth && t >= t_min && t <= t_max {
                state[i] = 2;
            }
        }
        for i in 0..n {
            if state[i] != 1 {
                continue;
            }
            let mut k = 1usize;
            while k < n && state[(i + k) % n] == 2 {
                k += 1;
            }
            if k >= 2 && state[(i + k) % n] == 1 {
                for q in 1..k {
                    let p = &mut points[(i + q) % n];
                    match edge {
                        0 => p[1] = top_edge,
                        1 => p[1] = bottom_edge,
                        2 => p[0] = left_edge,
                        _ => p[0] = right_edge,
                    }
                }
            }
        }
    }
}

/// Ordered outer boundary of the main silhouette as pixel-corner points (x right, y down).
/// Only boundary edges facing the exterior are collected; enclosed holes are excluded.
#[allow(clippy::too_many_arguments)]
fn extract_outer_loop(
    fg_labels: &[u32],
    main_id: u32,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    width: usize,
    height: usize,
) -> Vec<[f64; 2]> {
    // Any pixel not belonging to the main component is outside for this boundary walk; this
    // closes the loop even where another foreground fragment touches the main silhouette. The
    // longest resulting loop is the outer boundary (hole rims are shorter inner loops).
    let exterior = |x: i32, y: i32| -> bool {
        if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
            return true;
        }
        fg_labels[y as usize * width + x as usize] != main_id
    };
    // Directed boundary edges, clockwise around the foreground (interior on the right in screen
    // coordinates where y points down). Directed edges keep left/right separate at diagonal
    // pinches, so the outer loop can be followed reliably even on rough masks.
    let mut adjacency: std::collections::HashMap<(i32, i32), Vec<(i32, i32)>> = std::collections::HashMap::new();
    let mut add_edge = |a: (i32, i32), b: (i32, i32)| {
        adjacency.entry(a).or_default().push(b);
    };
    for y in y0..=y1 {
        for x in x0..=x1 {
            if fg_labels[y * width + x] != main_id {
                continue;
            }
            let (xi, yi) = (x as i32, y as i32);
            if exterior(xi, yi - 1) {
                // top: left -> right
                add_edge((xi, yi), (xi + 1, yi));
            }
            if exterior(xi + 1, yi) {
                // right: top -> bottom
                add_edge((xi + 1, yi), (xi + 1, yi + 1));
            }
            if exterior(xi, yi + 1) {
                // bottom: right -> left
                add_edge((xi + 1, yi + 1), (xi, yi + 1));
            }
            if exterior(xi - 1, yi) {
                // left: bottom -> top
                add_edge((xi, yi + 1), (xi, yi));
            }
        }
    }
    let mut used: std::collections::HashSet<((i32, i32), (i32, i32))> = std::collections::HashSet::new();
    let starts: Vec<((i32, i32), (i32, i32))> = adjacency
        .iter()
        .flat_map(|(&a, ends)| ends.iter().map(move |&b| (a, b)))
        .collect();
    let mut best: Vec<(i32, i32)> = Vec::new();
    for (a, b) in starts {
        if used.contains(&(a, b)) {
            continue;
        }
        used.insert((a, b));
        let mut loop_pts = vec![a];
        let mut prev = a;
        let mut cur = b;
        let mut ok = true;
        while cur != a {
            loop_pts.push(cur);
            let Some(nexts) = adjacency.get(&cur) else {
                ok = false;
                break;
            };
            let dir_in = (cur.0 - prev.0, cur.1 - prev.1);
            // Prefer the sharpest right turn (keeping the boundary tight), then straight, left,
            // and only then going back.
            let rank = |cand: (i32, i32)| -> i32 {
                let d = (cand.0 - cur.0, cand.1 - cur.1);
                match (dir_in, d) {
                    (_, _) if d == (-dir_in.1, dir_in.0) => 0, // right turn
                    (_, _) if d == dir_in => 1,                // straight
                    (_, _) if d == (dir_in.1, -dir_in.0) => 2, // left turn
                    _ => 3,
                }
            };
            let next = nexts
                .iter()
                .copied()
                .filter(|&nb| !used.contains(&(cur, nb)))
                .min_by_key(|&nb| rank(nb));
            let Some(nb) = next else {
                ok = false;
                break;
            };
            used.insert((cur, nb));
            prev = cur;
            cur = nb;
            if loop_pts.len() > 400_000 {
                ok = false;
                break;
            }
        }
        if ok && loop_pts.len() > best.len() {
            best = loop_pts;
        }
    }
    best.into_iter().map(|(x, y)| [x as f64, y as f64]).collect()
}

fn point_segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-18 {
        return distance(p, a);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    let q = [a[0] + t * dx, a[1] + t * dy];
    distance(p, q)
}

/// Closed Douglas-Peucker simplification of an ordered loop.
fn simplify_closed(points: &[[f64; 2]], eps: f64) -> Vec<[f64; 2]> {
    let mut pts: Vec<[f64; 2]> = Vec::with_capacity(points.len());
    for &p in points {
        if pts.last().is_none_or(|last| distance(*last, p) > 1e-9) {
            pts.push(p);
        }
    }
    if pts.len() > 1 && distance(pts[0], *pts.last().unwrap()) <= 1e-9 {
        pts.pop();
    }
    if pts.len() <= 4 {
        return pts;
    }
    pts.push(pts[0]);
    let n = pts.len() - 1;
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[n] = true;
    let mut stack = vec![(0usize, n)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let mut best_idx = a;
        let mut best_dist = 0.0;
        for (i, &p) in pts.iter().enumerate().take(b).skip(a + 1) {
            let d = point_segment_distance(p, pts[a], pts[b]);
            if d > best_dist {
                best_dist = d;
                best_idx = i;
            }
        }
        if best_dist > eps && best_idx > a {
            keep[best_idx] = true;
            stack.push((a, best_idx));
            stack.push((best_idx, b));
        }
    }
    let mut out: Vec<[f64; 2]> = Vec::new();
    for (p, &k) in pts.iter().zip(keep.iter()).take(n) {
        if k && out.last().is_none_or(|last| distance(*last, *p) > 1e-6) {
            out.push(*p);
        }
    }
    if out.len() > 1 && distance(out[0], *out.last().unwrap()) <= 1e-6 {
        out.pop();
    }
    out
}

fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn polygon_self_intersects(pts: &[[f64; 2]]) -> bool {
    let n = pts.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            let o1 = cross(a, b, c);
            let o2 = cross(a, b, d);
            let o3 = cross(c, d, a);
            let o4 = cross(c, d, b);
            if o1 * o2 < -1e-12 && o3 * o4 < -1e-12 {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn build_clean_plan(
    fg_labels: &[u32],
    main_id: u32,
    bg_labels: &[u32],
    bg_comps: &[Component],
    raw_round_holes: &[RawRoundHole],
    height_mm: f64,
    scale: f64,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    width: usize,
    height: usize,
    top_mode: usize,
    bottom_mode: usize,
    left_mode: usize,
    right_mode: usize,
    min_feature: f64,
) -> Option<CleanPlan> {
    // Edge modes are pixel indices: the start edge lies on the first pixel, the far edge one
    // pixel beyond the last one.
    let left = (left_mode as f64 - x0 as f64) * scale;
    let right = (right_mode as f64 + 1.0 - x0 as f64) * scale;
    let bottom = height_mm - (bottom_mode as f64 + 1.0 - y0 as f64) * scale;
    let top = height_mm - (top_mode as f64 - y0 as f64) * scale;
    if !(right > left + 0.1 && top > bottom + 0.1) {
        return None;
    }
    let detected = detect_outer_arcs(fg_labels, main_id, bg_labels, bg_comps, x0, x1, y0, y1, width, height, top_mode, bottom_mode, left_mode, right_mode);
    let mut arcs: Vec<CleanArc> = Vec::new();
    let mut arc_px: Vec<[f64; 2]> = Vec::new();
    for da in detected {
        let r = da.radius_px * scale;
        if !r.is_finite() || r <= 0.05 {
            continue;
        }
        let cx = (da.center_px[0] - x0 as f64) * scale;
        let cy = height_mm - (da.center_px[1] - y0 as f64) * scale;
        arcs.push(CleanArc { edge: da.edge, convex: da.convex, center: [cx, cy], radius: r });
        arc_px.push(da.center_px);
        if arcs.len() >= 24 {
            break;
        }
    }

    // Round holes belonging to convex tabs become circles concentric with the tab arc, using
    // one shared mounting-hole diameter. Other round openings that are large enough (and not
    // tiny bright pads) become their own circles.
    let mut matched = vec![false; raw_round_holes.len()];
    let mut matched_arcs: Vec<Option<usize>> = vec![None; arcs.len()];
    let mut matched_diameters: Vec<f64> = Vec::new();
    for (i, arc) in arcs.iter().enumerate() {
        if !arc.convex {
            continue;
        }
        let c = arc_px[i];
        let mut best: Option<(f64, usize)> = None;
        for (j, h) in raw_round_holes.iter().enumerate() {
            if matched[j] {
                continue;
            }
            let d = ((h.center_px[0] - c[0]).powi(2) + (h.center_px[1] - c[1]).powi(2)).sqrt();
            if d <= 5.0 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, j));
            }
        }
        if let Some((_, j)) = best {
            matched[j] = true;
            matched_arcs[i] = Some(j);
            matched_diameters.push(raw_round_holes[j].diameter_mm);
        }
    }
    let mut holes: Vec<CleanHole> = Vec::new();
    if !matched_diameters.is_empty() {
        let diameter = matched_diameters.iter().sum::<f64>() / matched_diameters.len() as f64;
        for (i, arc) in arcs.iter().enumerate() {
            if matched_arcs[i].is_some() {
                holes.push(CleanHole { center: arc.center, diameter });
            }
        }
    }
    let independent_min = 1.5 * min_feature;
    for (j, h) in raw_round_holes.iter().enumerate() {
        if matched[j] || h.diameter_mm < independent_min {
            continue;
        }
        let cx = (h.center_px[0] - x0 as f64) * scale;
        let cy = height_mm - (h.center_px[1] - y0 as f64) * scale;
        holes.push(CleanHole { center: [cx, cy], diameter: h.diameter_mm });
    }

    // If no edge arc was found, check whether the silhouette actually follows the body
    // rectangle. If it deviates (chamfered corners, steps, complex outline), build a simplified
    // native line polygon of the real outer contour instead of forcing a rectangle.
    let mut polygon = None;
    let mut plan_left = left;
    let mut plan_right = right;
    let mut plan_bottom = bottom;
    let mut plan_top = top;
    let mut plan_width = right - left;
    let mut plan_height = top - bottom;
    if arcs.is_empty() {
        let mut raw_loop = extract_outer_loop(fg_labels, main_id, x0, x1, y0, y1, width, height);
        bridge_edge_bays(&mut raw_loop, x0, x1, y0, y1, top_mode, bottom_mode, left_mode, right_mode);
        if raw_loop.len() >= 12 {
            let rectangle_edges = [right, left, top, bottom];
            let mut off = 0usize;
            for p in &raw_loop {
                let px = (p[0] - x0 as f64) * scale;
                let py = height_mm - (p[1] - y0 as f64) * scale;
                let dist = (px - rectangle_edges[0]).abs().min((px - rectangle_edges[1]).abs()).min((py - rectangle_edges[2]).abs()).min((py - rectangle_edges[3]).abs());
                if dist > 2.0 * scale {
                    off += 1;
                }
            }
            if off * 100 >= raw_loop.len() * 2 {
                let mut eps = (0.008 * x1.saturating_sub(x0).min(y1.saturating_sub(y0)) as f64).max(1.5);
                let mut simplified = simplify_closed(&raw_loop, eps);
                for _ in 0..8 {
                    if simplified.len() <= 48 {
                        break;
                    }
                    eps *= 1.25;
                    simplified = simplify_closed(&raw_loop, eps);
                }
                if (3..=64).contains(&simplified.len()) {
                    let pts: Vec<[f64; 2]> = simplified
                        .iter()
                        .map(|p| [(p[0] - x0 as f64) * scale, height_mm - (p[1] - y0 as f64) * scale])
                        .collect();
                    polygon = Some(pts);
                    plan_left = 0.0;
                    plan_right = (x1 - x0 + 1) as f64 * scale;
                    plan_bottom = 0.0;
                    plan_top = (y1 - y0 + 1) as f64 * scale;
                    plan_width = plan_right;
                    plan_height = plan_top;
                }
            }
        }
    }
    let arcs = if polygon.is_some() { Vec::new() } else { arcs };

    Some(CleanPlan {
        width: plan_width,
        height: plan_height,
        left: plan_left,
        right: plan_right,
        bottom: plan_bottom,
        top: plan_top,
        arcs,
        holes,
        polygon,
    })
}

/// Finds circular arcs on the outer silhouette (excluding the rims of enclosed holes) with a
/// deterministic RANSAC circle fit, then snaps their centres onto the nearest main body edge.
#[allow(clippy::too_many_arguments)]
fn detect_outer_arcs(
    fg_labels: &[u32],
    main_id: u32,
    bg_labels: &[u32],
    bg_comps: &[Component],
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    width: usize,
    height: usize,
    top_mode: usize,
    bottom_mode: usize,
    left_mode: usize,
    right_mode: usize,
) -> Vec<DetectedArc> {
    let mut boundary: Vec<[f64; 2]> = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            let idx = y * width + x;
            if fg_labels[idx] != main_id {
                continue;
            }
            let mut touches_exterior = false;
            let neighbors = [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)];
            for (nx, ny) in neighbors {
                if nx >= width || ny >= height {
                    touches_exterior = true;
                    continue;
                }
                let nidx = ny * width + nx;
                if fg_labels[nidx] == main_id {
                    continue;
                }
                let label = bg_labels[nidx];
                if label > 0 && bg_comps.get(label as usize - 1).is_some_and(|c| c.border) {
                    touches_exterior = true;
                }
            }
            if touches_exterior {
                boundary.push([x as f64, y as f64]);
            }
        }
    }
    if boundary.len() < 60 {
        return Vec::new();
    }

    let mut alive = vec![true; boundary.len()];
    let mut arcs: Vec<DetectedArc> = Vec::new();
    let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
    let diagonal = ((width * width + height * height) as f64).sqrt();
    let max_radius = 0.08 * diagonal;
    let min_radius = (0.008 * diagonal).max(4.0);
    let top_edge = top_mode as f64;
    let bottom_edge = bottom_mode as f64 + 1.0;
    let left_edge = left_mode as f64;
    let right_edge = right_mode as f64 + 1.0;
    for _ in 0..32 {
        let alive_idx: Vec<usize> = (0..boundary.len()).filter(|&i| alive[i]).collect();
        if alive_idx.len() < 30 {
            break;
        }
        let mut best: Option<(usize, [f64; 3])> = None;
        let window = (0.16 * width.min(height) as f64).max(40.0);
        for _ in 0..1400 {
            // Pick the three points from a local neighbourhood: arcs are only a small part of
            // the whole outline, so a uniform triple almost never lands on one arc.
            let seed = alive_idx[(next_random(&mut rng) * alive_idx.len() as f64) as usize];
            let a = boundary[seed];
            let near: Vec<usize> = alive_idx
                .iter()
                .copied()
                .filter(|&i| i != seed && (boundary[i][0] - a[0]).powi(2) + (boundary[i][1] - a[1]).powi(2) <= window * window)
                .collect();
            if near.len() < 2 {
                continue;
            }
            let b = boundary[near[(next_random(&mut rng) * near.len() as f64) as usize]];
            let c = boundary[near[(next_random(&mut rng) * near.len() as f64) as usize]];
            let Some(circle) = circle_from_three(a, b, c) else { continue };
            if !circle[2].is_finite() || circle[2] < min_radius || circle[2] > max_radius {
                continue;
            }
            let tol = 1.6;
            let inlier_points: Vec<[f64; 2]> = alive_idx
                .iter()
                .filter_map(|&i| {
                    let p = boundary[i];
                    let d = ((p[0] - circle[0]).powi(2) + (p[1] - circle[1]).powi(2)).sqrt();
                    ((d - circle[2]).abs() <= tol).then_some(p)
                })
                .collect();
            let count = inlier_points.len();
            if count >= 30 && best.is_none_or(|(bc, _)| count > bc) {
                // A large circle can hug a straight edge for a short stretch; require the points
                // to actually wrap around the centre, and require material on exactly one side
                // of the arc (a tab or notch on the outline), not a coincidental fit across
                // several edges.
                if let Some((coverage, mid_angle)) = arc_coverage(&inlier_points, circle[0], circle[1]) {
                    if coverage >= 1.75 {
                        let inner_r = (circle[2] - 3.0).max(1.0);
                        let outer_r = circle[2] + 3.0;
                        let inner = point_inside_main(
                            fg_labels,
                            main_id,
                            width,
                            height,
                            circle[0] + inner_r * mid_angle.cos(),
                            circle[1] + inner_r * mid_angle.sin(),
                        );
                        let outer = point_inside_main(
                            fg_labels,
                            main_id,
                            width,
                            height,
                            circle[0] + outer_r * mid_angle.cos(),
                            circle[1] + outer_r * mid_angle.sin(),
                        );
                        // Tabs and notches are centred on the main body edges. Requiring the
                        // candidate centre to sit on an edge rejects coincidental circles that
                        // span several corners or silhouette features.
                        let edge_dist = (circle[1] - top_edge)
                            .abs()
                            .min((circle[1] - bottom_edge).abs())
                            .min((circle[0] - left_edge).abs())
                            .min((circle[0] - right_edge).abs());
                        if inner != outer && edge_dist <= 5.0 {
                            // Check that the whole arc, not just scattered inliers, follows the
                            // actual silhouette boundary. This rejects circles spanning several
                            // unrelated features (e.g. a rectangular connector gap at the edge).
                            let samples = 9usize;
                            let mut hits = 0usize;
                            for k in 0..samples {
                                let t = mid_angle - coverage / 2.0 + coverage * k as f64 / (samples - 1) as f64;
                                let px = circle[0] + circle[2] * t.cos();
                                let py = circle[1] + circle[2] * t.sin();
                                if boundary.iter().any(|p| (p[0] - px).powi(2) + (p[1] - py).powi(2) <= 2.2 * 2.2) {
                                    hits += 1;
                                }
                            }
                            if hits * 5 >= samples * 4 {
                                best = Some((count, circle));
                            }
                        }
                    }
                }
            }
        }
        let Some((_, initial)) = best else { break };
        let tol = 1.6;
        let inliers_of = |circle: [f64; 3]| -> Vec<usize> {
            alive_idx
                .iter()
                .copied()
                .filter(|&i| {
                    let p = boundary[i];
                    let d = ((p[0] - circle[0]).powi(2) + (p[1] - circle[1]).powi(2)).sqrt();
                    (d - circle[2]).abs() <= tol
                })
                .collect()
        };
        let first = inliers_of(initial);
        let mut circle = fit_circle_kasa(&first.iter().map(|&i| boundary[i]).collect::<Vec<_>>()).unwrap_or(initial);
        let second = inliers_of(circle);
        if second.len() >= 30 {
            if let Some(refined) = fit_circle_kasa(&second.iter().map(|&i| boundary[i]).collect::<Vec<_>>()) {
                circle = refined;
            }
        }
        let inliers = inliers_of(circle);
        for &i in &inliers {
            alive[i] = false;
        }
        if inliers.len() < 30 {
            continue;
        }
        let Some((coverage, mid_angle)) = arc_coverage(&inliers.iter().map(|&i| boundary[i]).collect::<Vec<_>>(), circle[0], circle[1]) else {
            continue;
        };
        if coverage < 1.75 {
            continue;
        }
        let inner = point_inside_main(fg_labels, main_id, width, height, circle[0] + (circle[2] - 3.0).max(1.0) * mid_angle.cos(), circle[1] + (circle[2] - 3.0).max(1.0) * mid_angle.sin());
        let outer = point_inside_main(fg_labels, main_id, width, height, circle[0] + (circle[2] + 3.0) * mid_angle.cos(), circle[1] + (circle[2] + 3.0) * mid_angle.sin());
        let convex = match (inner, outer) {
            (true, false) => true,
            (false, true) => false,
            _ => continue,
        };
        // Snap the arc centre to the nearest rectangle edge; an edge feature always has its
        // centre on that edge (a tab bulges out of it, a notch cuts into it).
        let candidates = [
            ((circle[1] - top_edge).abs(), Edge::Top, false),
            ((circle[1] - bottom_edge).abs(), Edge::Bottom, false),
            ((circle[0] - left_edge).abs(), Edge::Left, true),
            ((circle[0] - right_edge).abs(), Edge::Right, true),
        ];
        let (dist, edge, vertical) = candidates.iter().copied().min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)).unwrap();
        if dist > 5.0 {
            continue;
        }
        let mut cx = circle[0];
        let mut cy = circle[1];
        if vertical {
            cx = match edge {
                Edge::Left => left_edge,
                Edge::Right => right_edge,
                _ => cx,
            };
        } else {
            cy = match edge {
                Edge::Top => top_edge,
                Edge::Bottom => bottom_edge,
                _ => cy,
            };
        }
        arcs.push(DetectedArc { center_px: [cx, cy], radius_px: circle[2], edge, convex });
    }
    arcs
}

fn next_random(state: &mut u64) -> f64 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    ((*state >> 33) as f64) / ((1u64 << 31) as f64)
}

fn circle_from_three(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> Option<[f64; 3]> {
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if d.abs() < 1e-9 {
        return None;
    }
    let aa = a[0] * a[0] + a[1] * a[1];
    let bb = b[0] * b[0] + b[1] * b[1];
    let cc = c[0] * c[0] + c[1] * c[1];
    let ux = (aa * (b[1] - c[1]) + bb * (c[1] - a[1]) + cc * (a[1] - b[1])) / d;
    let uy = (aa * (c[0] - b[0]) + bb * (a[0] - c[0]) + cc * (b[0] - a[0])) / d;
    let r = ((a[0] - ux).powi(2) + (a[1] - uy).powi(2)).sqrt();
    Some([ux, uy, r])
}

/// Algebraic (Kasa) least-squares circle fit. Solves the 3x3 normal equations by Cramer's rule.
fn fit_circle_kasa(points: &[[f64; 2]]) -> Option<[f64; 3]> {
    if points.len() < 3 {
        return None;
    }
    let (mut sx, mut sy, mut sxx, mut syy, mut sxy, mut sxz, mut syz, mut sz, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0f64);
    for p in points {
        let (x, y) = (p[0], p[1]);
        let z = x * x + y * y;
        sx += x;
        sy += y;
        sxx += x * x;
        syy += y * y;
        sxy += x * y;
        sxz += x * z;
        syz += y * z;
        sz += z;
        n += 1.0;
    }
    // Unknowns: [2*cx, 2*cy, c], where c = r^2 - cx^2 - cy^2
    let a = [
        [sxx, sxy, sx],
        [sxy, syy, sy],
        [sx, sy, n],
    ];
    let b = [sxz, syz, sz];
    let det = determinant3(&a);
    if det.abs() < 1e-9 {
        return None;
    }
    let det_x = determinant3(&[[b[0], a[0][1], a[0][2]], [b[1], a[1][1], a[1][2]], [b[2], a[2][1], a[2][2]]]);
    let det_y = determinant3(&[[a[0][0], b[0], a[0][2]], [a[1][0], b[1], a[1][2]], [a[2][0], b[2], a[2][2]]]);
    let det_c = determinant3(&[[a[0][0], a[0][1], b[0]], [a[1][0], a[1][1], b[1]], [a[2][0], a[2][1], b[2]]]);
    let cx = det_x / det / 2.0;
    let cy = det_y / det / 2.0;
    let c = det_c / det;
    let r2 = c + cx * cx + cy * cy;
    if !r2.is_finite() || r2 <= 0.0 {
        return None;
    }
    Some([cx, cy, r2.sqrt()])
}

fn determinant3(m: &[[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Angular extent and middle angle of an arc from the points that lie on it.
fn arc_coverage(points: &[[f64; 2]], cx: f64, cy: f64) -> Option<(f64, f64)> {
    if points.len() < 3 {
        return None;
    }
    let mut angles: Vec<f64> = points.iter().map(|p| (p[1] - cy).atan2(p[0] - cx).rem_euclid(std::f64::consts::TAU)).collect();
    angles.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut gaps: Vec<(f64, usize)> = Vec::with_capacity(angles.len());
    for i in 0..angles.len() {
        let next = if i + 1 < angles.len() { angles[i + 1] } else { angles[0] + std::f64::consts::TAU };
        gaps.push((next - angles[i], i));
    }
    let (max_gap, gap_index) = gaps.iter().copied().max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))?;
    let coverage = std::f64::consts::TAU - max_gap;
    let start = angles[(gap_index + 1) % angles.len()];
    Some((coverage, start + coverage / 2.0))
}

fn point_inside_main(labels: &[u32], main_id: u32, width: usize, height: usize, x: f64, y: f64) -> bool {
    if x < 0.0 || y < 0.0 {
        return false;
    }
    let xi = x.round() as usize;
    let yi = y.round() as usize;
    xi < width && yi < height && labels[yi * width + xi] == main_id
}

struct CanvasSource {
    name: String,
    bytes: Vec<u8>,
    center: [f64; 2],
    width: f64,
    pixels: [f64; 2],
    angle: f64,
}

/// Reads the imported canvas of the open design. SolidCraft's command interface has no direct
/// getter for canvas pixels, so the design is written to the plugin's work folder and its `.sc`
/// container (document.json + image blob) is read back; the image is never asked for as a file.
fn read_canvas(params: &Value) -> Result<CanvasSource, PluginError> {
    // Keep the design's own name for the work copy so saving does not rename the open design.
    let inspect_raw = commands::run("document.inspect", &json!({"bodies": false, "sketch_counts": false, "timeline": false}).to_string())?;
    let inspected: Value = serde_json::from_str(&inspect_raw).map_err(|e| invalid("canvas", format!("cannot inspect the open design: {e}")))?;
    let design_name = inspected.get("name").and_then(Value::as_str).unwrap_or("design");
    let stem: String = design_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { '_' })
        .collect();
    let stem = stem.trim().trim_matches('.').trim();
    let work_file = format!("{}.sc", if stem.is_empty() { "design" } else { stem });
    let save_args = json!({"path": format!("grant:work/{work_file}"), "cache": false, "preview": false});
    commands::run("file.save", &save_args.to_string())?;
    let bytes = files::read_file("work", &work_file)?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(PluginError::Unsupported(format!(
            "the saved design is {:.1} MiB; the plugin reads design containers up to {} MiB",
            bytes.len() as f64 / (1024.0 * 1024.0),
            MAX_IMAGE_BYTES / (1024 * 1024)
        )));
    }
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| invalid("canvas", format!("cannot read the saved design container: {e}")))?;
    let mut document_text = String::new();
    {
        let mut document = archive.by_name("document.json").map_err(|e| invalid("canvas", format!("saved design has no document.json: {e}")))?;
        document.read_to_string(&mut document_text).map_err(|e| invalid("canvas", format!("cannot read document.json: {e}")))?;
    }
    let document: Value = serde_json::from_str(&document_text).map_err(|e| invalid("canvas", format!("cannot parse document.json: {e}")))?;
    let canvases = document.get("canvases").and_then(Value::as_array).cloned().unwrap_or_default();
    if canvases.is_empty() {
        return Err(PluginError::Unsupported("the open design has no imported canvas; insert the picture as a Canvas first".into()));
    }
    let has_image = |c: &Value| c.get("image_blob").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let wanted = params.get("canvas").and_then(Value::as_str).unwrap_or("").trim();
    let chosen = if wanted.is_empty() {
        canvases
            .iter()
            .position(|c| has_image(c) && c.get("visible").and_then(Value::as_bool).unwrap_or(true))
            .or_else(|| canvases.iter().position(has_image))
    } else {
        canvases
            .iter()
            .position(|c| c.get("name").and_then(Value::as_str).map(str::trim) == Some(wanted) || c.get("id").is_some_and(|id| id.to_string() == wanted || id.as_str() == Some(wanted)))
    };
    let Some(index) = chosen else {
        let names: Vec<&str> = canvases.iter().filter_map(|c| c.get("name").and_then(Value::as_str)).collect();
        return Err(invalid("canvas", format!("no canvas `{wanted}` in the open design (found: {})", names.join(", "))));
    };
    let canvas = &canvases[index];
    let name = canvas.get("name").and_then(Value::as_str).unwrap_or("Canvas").to_string();
    let plane = &canvas["plane"];
    let plane_xy = plane.as_str().is_some_and(|s| s.eq_ignore_ascii_case("XY"))
        || (plane.get("type").and_then(Value::as_str) == Some("origin") && plane.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case("XY")));
    if !plane_xy {
        return Err(PluginError::Unsupported(format!("canvas `{name}` lies on a plane other than XY; the clean sketch is built on XY")));
    }
    if canvas.get("flip").and_then(Value::as_bool) == Some(true) {
        return Err(PluginError::Unsupported(format!("canvas `{name}` is flipped; unflip it before measuring")));
    }
    let Some(blob_path) = canvas.get("image_blob").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err(PluginError::Unsupported(format!("canvas `{name}` has no embedded image blob")));
    };
    let mut image_bytes = Vec::new();
    {
        let mut blob = archive.by_name(blob_path).map_err(|e| invalid("canvas", format!("image blob `{blob_path}` of canvas `{name}` is missing: {e}")))?;
        blob.read_to_end(&mut image_bytes).map_err(|e| invalid("canvas", format!("cannot read image blob `{blob_path}`: {e}")))?;
    }
    let center = canvas
        .get("center")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
        .and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?]))
        .unwrap_or([0.0, 0.0]);
    let width = canvas.get("width").and_then(Value::as_f64).unwrap_or(0.0);
    let pixels = canvas
        .get("pixels")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
        .and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?]))
        .unwrap_or([0.0, 0.0]);
    let angle = canvas.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
    Ok(CanvasSource { name, bytes: image_bytes, center, width, pixels, angle })
}

fn background_color(image: &Image) -> [f64; 3] {
    // Median of the image border (a 2-pixel band): insensitive to a few bright/dark edge pixels.
    let band = 2usize.min(image.width).min(image.height);
    let mut samples: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut push = |x: usize, y: usize| {
        let i = 3 * (y * image.width + x);
        samples[0].push(image.rgb[i]);
        samples[1].push(image.rgb[i + 1]);
        samples[2].push(image.rgb[i + 2]);
    };
    for y in 0..image.height {
        for dx in 0..band {
            push(dx, y);
            push(image.width - 1 - dx, y);
        }
    }
    for x in 0..image.width {
        for dy in 0..band {
            push(x, dy);
            push(x, image.height - 1 - dy);
        }
    }
    let mut out = [0.0; 3];
    for c in 0..3 {
        let v = &mut samples[c];
        v.sort_unstable();
        out[c] = v[v.len() / 2] as f64;
    }
    out
}

struct Component {
    area: u64,
    sum_x: f64,
    sum_y: f64,
    min_x: usize,
    max_x: usize,
    min_y: usize,
    max_y: usize,
    border: bool,
}

/// Four-connected components of `mask`. Label 0 is background; `comps[i - 1]` belongs to label i.
fn label_components(mask: &[bool], width: usize, height: usize) -> (Vec<u32>, Vec<Component>) {
    let n = width * height;
    let mut labels = vec![0u32; n];
    let mut comps: Vec<Component> = Vec::new();
    let mut stack: Vec<u32> = Vec::new();
    for start in 0..n {
        if !mask[start] || labels[start] != 0 {
            continue;
        }
        let id = comps.len() as u32 + 1;
        labels[start] = id;
        stack.push(start as u32);
        let mut comp = Component {
            area: 0,
            sum_x: 0.0,
            sum_y: 0.0,
            min_x: usize::MAX,
            max_x: 0,
            min_y: usize::MAX,
            max_y: 0,
            border: false,
        };
        while let Some(p) = stack.pop() {
            let p = p as usize;
            let x = p % width;
            let y = p / width;
            comp.area += 1;
            comp.sum_x += x as f64;
            comp.sum_y += y as f64;
            comp.min_x = comp.min_x.min(x);
            comp.max_x = comp.max_x.max(x);
            comp.min_y = comp.min_y.min(y);
            comp.max_y = comp.max_y.max(y);
            if x == 0 || y == 0 || x + 1 == width || y + 1 == height {
                comp.border = true;
            }
            if x > 0 {
                let q = p - 1;
                if mask[q] && labels[q] == 0 {
                    labels[q] = id;
                    stack.push(q as u32);
                }
            }
            if x + 1 < width {
                let q = p + 1;
                if mask[q] && labels[q] == 0 {
                    labels[q] = id;
                    stack.push(q as u32);
                }
            }
            if y > 0 {
                let q = p - width;
                if mask[q] && labels[q] == 0 {
                    labels[q] = id;
                    stack.push(q as u32);
                }
            }
            if y + 1 < height {
                let q = p + width;
                if mask[q] && labels[q] == 0 {
                    labels[q] = id;
                    stack.push(q as u32);
                }
            }
        }
        comps.push(comp);
    }
    (labels, comps)
}

/// The prevailing top, bottom, left and right outline positions. The most frequent extreme pixel
/// along each axis is the main body edge; protruding tabs and open notches only appear in a
/// minority of columns/rows.
fn edge_modes(labels: &[u32], main_id: u32, width: usize, height: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> (usize, usize, usize, usize) {
    let mut tops = vec![0u32; height];
    let mut bottoms = vec![0u32; height];
    for x in x0..=x1 {
        let mut top = None;
        for y in y0..=y1 {
            if labels[y * width + x] == main_id {
                top = Some(y);
                break;
            }
        }
        let Some(top) = top else { continue };
        let mut bottom = top;
        for y in (y0..=y1).rev() {
            if labels[y * width + x] == main_id {
                bottom = y;
                break;
            }
        }
        tops[top] += 1;
        bottoms[bottom] += 1;
    }
    let mut lefts = vec![0u32; width];
    let mut rights = vec![0u32; width];
    for y in y0..=y1 {
        let mut left = None;
        for x in x0..=x1 {
            if labels[y * width + x] == main_id {
                left = Some(x);
                break;
            }
        }
        let Some(left) = left else { continue };
        let mut right = left;
        for x in (x0..=x1).rev() {
            if labels[y * width + x] == main_id {
                right = x;
                break;
            }
        }
        lefts[left] += 1;
        rights[right] += 1;
    }
    (argmax_smallest(&tops), argmax_smallest(&bottoms), argmax_smallest(&lefts), argmax_smallest(&rights))
}

fn argmax_smallest(counts: &[u32]) -> usize {
    let mut best = 0usize;
    let mut best_count = 0u32;
    for (i, &c) in counts.iter().enumerate() {
        if c > best_count {
            best = i;
            best_count = c;
        }
    }
    best
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}
fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

export!(Plugin);
