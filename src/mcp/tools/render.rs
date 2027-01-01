//! Footprint/symbol ASCII rendering tools, split from `server.rs`.

mod symbol;

use self::symbol::{bezier_segments, Caption, SymbolView};
use serde_json::{json, Value};

use crate::mcp::server::{McpServer, ToolCallResult};

impl McpServer {
    // ==================== Rendering Tools ====================

    /// Renders an ASCII art visualisation of a footprint.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn call_render_footprint(&self, arguments: &Value) -> ToolCallResult {
        use crate::altium::PcbLib;

        let Some(filepath) = arguments.get("filepath").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: filepath");
        };

        let Some(component_name) = arguments.get("component_name").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: component_name");
        };

        // Validate path is within allowed directories
        if let Err(e) = self.validate_path(filepath) {
            return ToolCallResult::error(e);
        }

        // Parse optional parameters
        let scale = arguments
            .get("scale")
            .and_then(Value::as_f64)
            .unwrap_or(2.0);
        let max_width = arguments
            .get("max_width")
            .and_then(Value::as_u64)
            .unwrap_or(80) as usize;
        let max_height = arguments
            .get("max_height")
            .and_then(Value::as_u64)
            .unwrap_or(40) as usize;

        if scale <= 0.0 {
            return ToolCallResult::error("scale must be greater than 0");
        }

        // Read the library
        let library = match PcbLib::open(filepath) {
            Ok(lib) => lib,
            Err(e) => return ToolCallResult::error(format!("Failed to read library: {e}")),
        };

        // Find the footprint
        let Some(footprint) = library.get(component_name) else {
            return ToolCallResult::error(super::component_not_found(
                component_name,
                &library.names(),
            ));
        };

        // Render the footprint
        let ascii_art = Self::render_footprint_ascii(footprint, scale, max_width, max_height);

        let mut result = json!({
            "status": "success",
            "filepath": filepath,
            "component_name": component_name,
            "scale": scale,
            "render": ascii_art,
        });
        super::mark_partial_pcblib(&library, &mut result);
        ToolCallResult::text(serde_json::to_string_pretty(&result).unwrap())
    }

    /// Renders a footprint as ASCII art: every primitive kind, each with its
    /// own marker, the origin as `+` where nothing else is drawn.
    pub(crate) fn render_footprint_ascii(
        footprint: &crate::altium::pcblib::Footprint,
        scale: f64,
        max_width: usize,
        max_height: usize,
    ) -> String {
        use std::fmt::Write;

        let bounds = Self::footprint_bounds(footprint);
        if bounds.is_empty() {
            return "Empty footprint (no primitives)".to_string();
        }
        // scale is cells per mm; 0.5 mm of margin all round.
        let mut canvas = Canvas::new(&bounds, 0.5, scale, max_width, max_height);
        Self::draw_footprint(&mut canvas, footprint);

        let mut output = String::new();
        let _ = writeln!(
            output,
            "Footprint: {} ({:.2} x {:.2} mm)",
            footprint.name,
            bounds.width(),
            bounds.height()
        );
        let _ = writeln!(
            output,
            "Pads: {}, Tracks: {}, Arcs: {}, Vias: {}, Fills: {}, Regions: {}, Text: {}, Bodies: {}",
            footprint.pads.len(),
            footprint.tracks.len(),
            footprint.arcs.len(),
            footprint.vias.len(),
            footprint.fills.len(),
            footprint.regions.len(),
            footprint.text.len(),
            footprint.component_bodies.len()
        );
        output.push_str(&canvas.framed());
        output.push_str(
            "Legend: # = pad, - = track, o = arc, O = via, = = fill, % = region, T = text, \
             . = 3D body, + = origin\n",
        );
        output
    }

    /// Renders an ASCII art visualisation of a schematic symbol.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn call_render_symbol(&self, arguments: &Value) -> ToolCallResult {
        use crate::altium::SchLib;

        let Some(filepath) = arguments.get("filepath").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: filepath");
        };

        let Some(component_name) = arguments.get("component_name").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: component_name");
        };

        // Validate path is within allowed directories
        if let Err(e) = self.validate_path(filepath) {
            return ToolCallResult::error(e);
        }

        // Parse optional parameters
        let scale = arguments
            .get("scale")
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        let max_width = arguments
            .get("max_width")
            .and_then(Value::as_u64)
            .unwrap_or(80) as usize;
        let max_height = arguments
            .get("max_height")
            .and_then(Value::as_u64)
            .unwrap_or(40) as usize;

        if scale <= 0.0 {
            return ToolCallResult::error("scale must be greater than 0");
        }

        // Read the library
        let library = match SchLib::open(filepath) {
            Ok(lib) => lib,
            Err(e) => return ToolCallResult::error(format!("Failed to read library: {e}")),
        };

        // Find the symbol
        let Some(symbol) = library.get(component_name) else {
            return ToolCallResult::error(super::component_not_found(
                component_name,
                &library.names(),
            ));
        };

        // Render the symbol
        let view = match SymbolView::parse(arguments, symbol) {
            Ok(view) => view,
            Err(error) => return ToolCallResult::error(error),
        };
        let ascii_art = Self::render_symbol_ascii(symbol, scale, max_width, max_height, view);

        let result = json!({
            "status": "success",
            "filepath": filepath,
            "component_name": component_name,
            "scale": scale,
            "part_id": view.part_id,
            "display_mode": view.display_mode,
            "show_hidden_pins": view.show_hidden_pins,
            "render": ascii_art,
        });

        super::schlib_result(&library, result)
    }

    /// The extent of every primitive kind a footprint holds, so nothing it
    /// holds renders as "empty" and nothing falls outside the canvas.
    fn footprint_bounds(footprint: &crate::altium::pcblib::Footprint) -> Bounds {
        let mut bounds = Bounds::default();
        for pad in &footprint.pads {
            bounds.add_rect(
                pad.x - pad.width / 2.0,
                pad.y - pad.height / 2.0,
                pad.x + pad.width / 2.0,
                pad.y + pad.height / 2.0,
            );
        }
        for via in &footprint.vias {
            bounds.add_circle(via.x, via.y, via.diameter / 2.0);
        }
        for track in &footprint.tracks {
            let half = track.width / 2.0;
            bounds.add_rect(
                track.x1.min(track.x2) - half,
                track.y1.min(track.y2) - half,
                track.x1.max(track.x2) + half,
                track.y1.max(track.y2) + half,
            );
        }
        for arc in &footprint.arcs {
            bounds.add_circle(arc.x, arc.y, arc.radius);
        }
        for text in &footprint.text {
            bounds.add_rect(text.x, text.y, text.x + text.height, text.y + text.height);
        }
        for fill in &footprint.fills {
            bounds.add_rect(fill.x1, fill.y1, fill.x2, fill.y2);
        }
        for region in &footprint.regions {
            for v in &region.vertices {
                bounds.add(v.x, v.y);
            }
        }
        for body in &footprint.component_bodies {
            bounds.add_points(&body.outline);
        }
        bounds
    }

    /// Draws every primitive kind back to front: bodies and regions as
    /// outlines, fills, tracks, arcs, vias, text marks, then pads with their
    /// designators on top, and the origin where nothing else is.
    fn draw_footprint(canvas: &mut Canvas, footprint: &crate::altium::pcblib::Footprint) {
        for body in &footprint.component_bodies {
            canvas.polyline(&body.outline, true, '.');
        }
        for region in &footprint.regions {
            let points: Vec<(f64, f64)> = region.vertices.iter().map(|v| (v.x, v.y)).collect();
            canvas.polyline(&points, true, '%');
        }
        for fill in &footprint.fills {
            canvas.rect_fill(fill.x1, fill.y1, fill.x2, fill.y2, '=');
        }
        for track in &footprint.tracks {
            canvas.line(track.x1, track.y1, track.x2, track.y2, '-');
        }
        for arc in &footprint.arcs {
            canvas.arc(
                (arc.x, arc.y),
                (arc.radius, arc.radius),
                (arc.start_angle, arc.end_angle),
                'o',
            );
        }
        for via in &footprint.vias {
            canvas.plot(via.x, via.y, 'O');
        }
        for text in &footprint.text {
            canvas.plot(text.x, text.y, 'T');
        }
        let links = footprint.custom_pad_regions();
        for (i, pad) in footprint.pads.iter().enumerate() {
            if let Some(r) = links[i] {
                canvas.custom_pad(&footprint.regions[r]);
            } else {
                canvas.rect_fill(
                    pad.x - pad.width / 2.0,
                    pad.y - pad.height / 2.0,
                    pad.x + pad.width / 2.0,
                    pad.y + pad.height / 2.0,
                    '#',
                );
            }
            canvas.label_centred(pad.x, pad.y, &pad.designator);
        }
        canvas.origin();
    }

    /// Draw, measure and count the same part and display mode throughout.
    #[allow(clippy::too_many_lines)]
    fn render_symbol_ascii(
        symbol: &crate::altium::schlib::Symbol,
        scale: f64,
        max_width: usize,
        max_height: usize,
        view: SymbolView,
    ) -> String {
        use std::fmt::Write;

        macro_rules! visible {
            ($field:ident) => {
                symbol.$field.iter().filter(|item| {
                    !item.display_flags.disabled
                        && view.includes(
                            item.owner_part_id,
                            item.display_flags.owner_part_display_mode,
                        )
                })
            };
        }
        let pins: Vec<_> = symbol
            .pins
            .iter()
            .filter(|pin| {
                (view.show_hidden_pins || !pin.hidden)
                    && view.includes(pin.owner_part_id, pin.owner_part_display_mode)
            })
            .map(|pin| (pin, Caption::pin(pin)))
            .collect();
        let labels = visible!(labels).filter(|label| !label.is_hidden);
        // Parameters have no display mode: they are shared by every mode
        // (`SCHLIB-FORMAT.md` §9.3), so only their part is matched.
        let parameters = symbol.parameters.iter().filter(|param| {
            !param.hidden && !param.display_flags.disabled && view.includes(param.owner_part_id, -1)
        });
        let captions: Vec<_> = labels
            .clone()
            .map(|label| Caption::label(label, symbol, view))
            .chain(
                parameters
                    .clone()
                    .map(|param| Caption::parameter(param, symbol, view)),
            )
            .chain(Caption::designator(symbol, view))
            .collect();

        let mut bounds = Bounds::default();
        for (pin, caption) in &pins {
            let (px, py) = pin.precise_body_end();
            let (ex, ey) = pin.precise_tip();
            bounds.add_rect(px, py, ex, ey);
            caption.measure(&mut bounds);
        }
        for caption in &captions {
            caption.measure(&mut bounds);
        }
        for r in visible!(rectangles) {
            bounds.add_rect(r.x1, r.y1, r.x2, r.y2);
        }
        for r in visible!(round_rects) {
            bounds.add_rect(r.x1, r.y1, r.x2, r.y2);
        }
        for l in visible!(lines) {
            bounds.add_rect(l.x1, l.y1, l.x2, l.y2);
        }
        for pl in visible!(polylines) {
            bounds.add_points(&pl.points);
        }
        for pg in visible!(polygons) {
            bounds.add_points(&pg.points);
        }
        for a in visible!(arcs) {
            bounds.add_circle(a.x, a.y, a.radius);
        }
        for pie in visible!(pies) {
            bounds.add_circle(pie.x, pie.y, pie.radius);
        }
        for e in visible!(ellipses) {
            bounds.add_rect(
                e.x - e.radius_x,
                e.y - e.radius_y,
                e.x + e.radius_x,
                e.y + e.radius_y,
            );
        }
        for ea in visible!(elliptical_arcs) {
            bounds.add_rect(
                ea.x - ea.radius,
                ea.y - ea.secondary_radius,
                ea.x + ea.radius,
                ea.y + ea.secondary_radius,
            );
        }
        for b in visible!(beziers) {
            for segment in bezier_segments(b) {
                bounds.add_points(&segment);
            }
        }
        for img in visible!(images) {
            bounds.add_rect(img.x1, img.y1, img.x2, img.y2);
        }
        for f in visible!(text_frames) {
            bounds.add_rect(f.x1, f.y1, f.x2, f.y2);
        }
        for g in visible!(ieee_symbols) {
            bounds.add_circle(g.x, g.y, g.scale_factor);
        }
        if bounds.is_empty() {
            return "Empty symbol (no primitives)".to_string();
        }

        // scale is cells per grid square (10 schematic units); one grid of margin.
        let mut canvas = Canvas::new(&bounds, 10.0, scale / 10.0, max_width, max_height);

        // Back to front: images and frames, bodies, curves, text, pins on top.
        for img in visible!(images) {
            canvas.rect_outline((img.x1, img.y1), (img.x2, img.y2), (':', ':', ':'));
        }
        for f in visible!(text_frames) {
            canvas.rect_outline((f.x1, f.y1), (f.x2, f.y2), ('=', '"', '+'));
            canvas.label_at(f.x1.min(f.x2) + 10.0, f.y1.max(f.y2) - 10.0, &f.text);
        }
        for r in visible!(rectangles) {
            canvas.rect_outline((r.x1, r.y1), (r.x2, r.y2), ('-', '|', '+'));
        }
        for r in visible!(round_rects) {
            canvas.rect_outline((r.x1, r.y1), (r.x2, r.y2), ('-', '|', '('));
        }
        for pg in visible!(polygons) {
            canvas.polyline(&pg.points, true, '-');
        }
        for l in visible!(lines) {
            canvas.line(l.x1, l.y1, l.x2, l.y2, '-');
        }
        for pl in visible!(polylines) {
            canvas.polyline(&pl.points, false, '-');
        }
        for a in visible!(arcs) {
            canvas.arc(
                (a.x, a.y),
                (a.radius, a.radius),
                (a.start_angle, a.end_angle),
                'o',
            );
        }
        for ea in visible!(elliptical_arcs) {
            canvas.arc(
                (ea.x, ea.y),
                (ea.radius, ea.secondary_radius),
                (ea.start_angle, ea.end_angle),
                'o',
            );
        }
        for pie in visible!(pies) {
            canvas.arc(
                (pie.x, pie.y),
                (pie.radius, pie.radius),
                (pie.start_angle, pie.end_angle),
                'o',
            );
            for angle in [pie.start_angle, pie.end_angle] {
                let (sin, cos) = angle.to_radians().sin_cos();
                canvas.line(
                    pie.x,
                    pie.y,
                    pie.radius.mul_add(cos, pie.x),
                    pie.radius.mul_add(sin, pie.y),
                    '-',
                );
            }
        }
        for e in visible!(ellipses) {
            canvas.arc((e.x, e.y), (e.radius_x, e.radius_y), (0.0, 360.0), 'O');
        }
        for b in visible!(beziers) {
            for segment in bezier_segments(b) {
                canvas.polyline(&segment, false, '~');
            }
        }
        for g in visible!(ieee_symbols) {
            canvas.plot(g.x, g.y, '@');
        }
        for caption in &captions {
            caption.draw(&mut canvas);
        }
        for (pin, caption) in &pins {
            let (px, py) = pin.precise_body_end();
            let (ex, ey) = pin.precise_tip();
            canvas.line(px, py, ex, ey, '~');
            caption.draw(&mut canvas);
        }
        canvas.origin();

        let mut output = String::new();
        if view.part_id == 0 {
            let _ = writeln!(output, "Symbol: {} (all parts)", symbol.name);
        } else {
            let _ = writeln!(
                output,
                "Symbol: {} (part {}/{})",
                symbol.name,
                view.part_id,
                symbol.part_count.max(1)
            );
        }
        let _ = write!(
            output,
            "Pins: {}, Rectangles: {}, Lines: {}",
            pins.len(),
            visible!(rectangles).count(),
            visible!(lines).count()
        );
        for (name, count) in [
            ("Polylines", visible!(polylines).count()),
            ("Polygons", visible!(polygons).count()),
            ("Arcs", visible!(arcs).count()),
            ("Pies", visible!(pies).count()),
            ("Ellipses", visible!(ellipses).count()),
            ("Round rects", visible!(round_rects).count()),
            ("Elliptical arcs", visible!(elliptical_arcs).count()),
            ("Beziers", visible!(beziers).count()),
            ("Images", visible!(images).count()),
            ("Text frames", visible!(text_frames).count()),
            ("Labels", labels.count()),
            ("IEEE symbols", visible!(ieee_symbols).count()),
            ("Parameters", parameters.count()),
        ] {
            if count > 0 {
                let _ = write!(output, ", {name}: {count}");
            }
        }
        output.push('\n');
        output.push_str(&canvas.framed());
        output.push_str(
            "Legend: |-+ = rectangle, ( = rounded rectangle, ~ = pin line or bezier, o = arc or \
             pie, O = ellipse, : = image, =\" = text frame, @ = IEEE symbol, + = origin\n",
        );
        output
    }
}

/// The extent of everything drawn, in world units.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Bounds {
    pub(super) min_x: f64,
    pub(super) max_x: f64,
    pub(super) min_y: f64,
    pub(super) max_y: f64,
    any: bool,
}

impl Bounds {
    pub(super) const fn add(&mut self, x: f64, y: f64) {
        if self.any {
            self.min_x = self.min_x.min(x);
            self.max_x = self.max_x.max(x);
            self.min_y = self.min_y.min(y);
            self.max_y = self.max_y.max(y);
        } else {
            (self.min_x, self.max_x, self.min_y, self.max_y) = (x, x, y, y);
            self.any = true;
        }
    }

    pub(super) const fn add_rect(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) {
        self.add(x1, y1);
        self.add(x2, y2);
    }

    pub(super) fn add_circle(&mut self, x: f64, y: f64, r: f64) {
        self.add_rect(x - r, y - r, x + r, y + r);
    }

    pub(super) fn add_points(&mut self, points: &[(f64, f64)]) {
        for &(x, y) in points {
            self.add(x, y);
        }
    }

    pub(super) const fn is_empty(self) -> bool {
        !self.any
    }

    fn width(self) -> f64 {
        self.max_x - self.min_x
    }

    fn height(self) -> f64 {
        self.max_y - self.min_y
    }
}

/// A character canvas over a world-coordinate window: `y` grows upwards in
/// the world and downwards on the canvas.
struct Canvas {
    cells: Vec<Vec<char>>,
    width: usize,
    height: usize,
    min_x: f64,
    min_y: f64,
    scale_x: f64,
    scale_y: f64,
}

impl Canvas {
    /// A canvas over `bounds` plus `margin` all round, at `scale` cells per
    /// world unit, clamped to `max_width` x `max_height` (at least 10 x 5).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn new(bounds: &Bounds, margin: f64, scale: f64, max_width: usize, max_height: usize) -> Self {
        let (min_x, min_y) = (bounds.min_x - margin, bounds.min_y - margin);
        let (width_units, height_units) = (
            2.0_f64.mul_add(margin, bounds.width()),
            2.0_f64.mul_add(margin, bounds.height()),
        );
        let width = ((width_units * scale).ceil() as usize).clamp(10, max_width.max(10));
        let height = ((height_units * scale).ceil() as usize).clamp(5, max_height.max(5));
        Self {
            cells: vec![vec![' '; width]; height],
            width,
            height,
            min_x,
            min_y,
            scale_x: width as f64 / width_units,
            scale_y: height as f64 / height_units,
        }
    }

    /// The cell for a world point, clamped to the canvas.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn cell(&self, x: f64, y: f64) -> (usize, usize) {
        let cx = ((x - self.min_x) * self.scale_x).round().max(0.0) as usize;
        let dy = (((y - self.min_y) * self.scale_y).round().max(0.0) as usize).min(self.height - 1);
        (cx.min(self.width - 1), self.height - 1 - dy)
    }

    #[allow(clippy::cast_precision_loss)]
    fn custom_pad(&mut self, region: &crate::altium::pcblib::Region) {
        let (left, bottom, right, top) = region.bounds();
        let (x0, y0) = self.cell(left, top);
        let (x1, y1) = self.cell(right, bottom);
        for row in y0..=y1 {
            let y = self.min_y + (self.height - 1 - row) as f64 / self.scale_y;
            for col in x0..=x1 {
                let x = self.min_x + col as f64 / self.scale_x;
                if region.contains_copper(crate::altium::pcblib::Vertex { x, y }) {
                    self.cells[row][col] = '#';
                }
            }
        }
        for contour in region.contours() {
            let points: Vec<_> = contour.iter().map(|p| (p.x, p.y)).collect();
            self.polyline(&points, true, '#');
        }
    }

    fn plot(&mut self, x: f64, y: f64, ch: char) {
        let (cx, cy) = self.cell(x, y);
        self.cells[cy][cx] = ch;
    }

    /// Bresenham between two world points.
    #[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, ch: char) {
        let (x0, y0) = self.cell(x1, y1);
        let (xn, yn) = self.cell(x2, y2);
        let (dx, dy) = (
            (xn as isize - x0 as isize).abs(),
            (yn as isize - y0 as isize).abs(),
        );
        let sx: isize = if x0 < xn { 1 } else { -1 };
        let sy: isize = if y0 < yn { 1 } else { -1 };
        let (mut err, mut x, mut y) = (dx - dy, x0 as isize, y0 as isize);
        loop {
            self.cells[y as usize][x as usize] = ch;
            if x == xn as isize && y == yn as isize {
                break;
            }
            let e2 = 2 * err;
            if e2 > -dy {
                err -= dy;
                x += sx;
            }
            if e2 < dx {
                err += dx;
                y += sy;
            }
        }
    }

    fn polyline(&mut self, points: &[(f64, f64)], closed: bool, ch: char) {
        for pair in points.windows(2) {
            self.line(pair[0].0, pair[0].1, pair[1].0, pair[1].1, ch);
        }
        if closed && points.len() > 2 {
            let (first, last) = (points[0], points[points.len() - 1]);
            self.line(last.0, last.1, first.0, first.1, ch);
        }
        if points.len() == 1 {
            self.plot(points[0].0, points[0].1, ch);
        }
    }

    /// A box between two world corners, drawn with the `(horizontal,
    /// vertical, corner)` characters of `style`.
    fn rect_outline(&mut self, a: (f64, f64), b: (f64, f64), style: (char, char, char)) {
        let (horizontal, vertical, corner) = style;
        let (ax, ay) = self.cell(a.0, a.1);
        let (bx, by) = self.cell(b.0, b.1);
        let (left, right, top, bottom) = (ax.min(bx), ax.max(bx), ay.min(by), ay.max(by));
        for cx in left..=right {
            self.cells[top][cx] = horizontal;
            self.cells[bottom][cx] = horizontal;
        }
        for cy in top..=bottom {
            self.cells[cy][left] = vertical;
            self.cells[cy][right] = vertical;
        }
        for (cy, cx) in [(top, left), (top, right), (bottom, left), (bottom, right)] {
            self.cells[cy][cx] = corner;
        }
    }

    fn rect_fill(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, ch: char) {
        let (ax, ay) = self.cell(x1, y1);
        let (bx, by) = self.cell(x2, y2);
        for cy in ay.min(by)..=ay.max(by) {
            for cx in ax.min(bx)..=ax.max(bx) {
                self.cells[cy][cx] = ch;
            }
        }
    }

    /// An elliptical arc sampled point by point: `centre`, `radii` (x, y)
    /// and `angles` (start, end) in degrees counter-clockwise from the +X
    /// axis; a full circle when the angles coincide.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn arc(&mut self, centre: (f64, f64), radii: (f64, f64), angles: (f64, f64), ch: char) {
        let (cx, cy) = centre;
        let (rx, ry) = radii;
        let (start_deg, end_deg) = angles;
        let mut sweep = (end_deg - start_deg).rem_euclid(360.0);
        if sweep == 0.0 {
            sweep = 360.0;
        }
        let perimeter_cells = (rx.max(ry) * self.scale_x.max(self.scale_y) * 6.3).ceil();
        let steps = (perimeter_cells * sweep / 360.0).ceil().max(8.0) as u32;
        for i in 0..=steps {
            let fraction = f64::from(i) / f64::from(steps);
            let angle = sweep.mul_add(fraction, start_deg).to_radians();
            let (sin, cos) = angle.sin_cos();
            self.plot(rx.mul_add(cos, cx), ry.mul_add(sin, cy), ch);
        }
    }

    /// Text starting at a world point and running right.
    fn label_at(&mut self, x: f64, y: f64, text: &str) {
        let (cx, cy) = self.cell(x, y);
        self.put(cx, cy, text);
    }

    /// Text centred on a world point.
    fn label_centred(&mut self, x: f64, y: f64, text: &str) {
        let (cx, cy) = self.cell(x, y);
        self.put(cx.saturating_sub(text.chars().count() / 2), cy, text);
    }

    fn put(&mut self, start: usize, cy: usize, text: &str) {
        for (i, ch) in text.chars().enumerate() {
            if let Some(cell) = self.cells[cy].get_mut(start + i) {
                *cell = if ch.is_control() { ' ' } else { ch };
            }
        }
    }

    /// The origin as `+`, only onto a blank cell so it never hides a primitive.
    fn origin(&mut self) {
        let (cx, cy) = self.cell(0.0, 0.0);
        if self.cells[cy][cx] == ' ' {
            self.cells[cy][cx] = '+';
        }
    }

    /// The canvas as rows between `|` bars, ruled above and below.
    fn framed(&self) -> String {
        let rule = format!("{}\n", "-".repeat(self.width + 2));
        let mut out = rule.clone();
        for row in &self.cells {
            out.push('|');
            out.extend(row.iter());
            out.push_str("|\n");
        }
        out.push_str(&rule);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::altium::pcblib::{Footprint, PcbLib};
    use crate::mcp::tools::test_support::{
        create_test_pcblib, create_test_schlib, create_test_server, get_result_text,
        parse_result_json, test_temp_dir,
    };

    #[test]
    fn render_footprint_success() {
        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let path = dir.path().join("Render.PcbLib");
        create_test_pcblib(&path);

        let result = server.call_render_footprint(&json!({
            "filepath": path.to_string_lossy(),
            "component_name": "CHIP_0402",
        }));
        assert!(!result.is_error, "{}", get_result_text(&result));
        let parsed = parse_result_json(&result);
        assert_eq!(parsed["status"], "success");
        assert_eq!(parsed["component_name"], "CHIP_0402");
        let render = parsed["render"].as_str().unwrap();
        assert!(render.starts_with("Footprint: CHIP_0402"));
        assert!(render.contains("Pads: 2, Tracks: 0, Arcs: 0"));
        assert!(render.contains('#'), "pads should be drawn: {render}");
        assert!(render.contains("Legend: # = pad"));
    }

    #[test]
    fn render_footprint_empty_footprint() {
        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let mut lib = PcbLib::new();
        lib.add(Footprint::new("EMPTY"));
        let path = dir.path().join("Empty.PcbLib");
        lib.save(&path).unwrap();

        let result = server.call_render_footprint(&json!({
            "filepath": path.to_string_lossy(),
            "component_name": "EMPTY",
        }));
        assert!(!result.is_error);
        let parsed = parse_result_json(&result);
        assert_eq!(parsed["render"], "Empty footprint (no primitives)");
    }

    #[test]
    fn render_footprint_error_paths() {
        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let path = dir.path().join("RenderErr.PcbLib");
        create_test_pcblib(&path);
        let filepath = path.to_string_lossy().to_string();

        let result = server.call_render_footprint(&json!({}));
        assert!(result.is_error);
        assert_eq!(
            get_result_text(&result),
            "Missing required parameter: filepath"
        );

        // Unknown footprint lists available ones as a hint.
        let result = server.call_render_footprint(&json!({
            "filepath": filepath,
            "component_name": "GHOST",
        }));
        assert!(result.is_error);
        let text = get_result_text(&result);
        assert!(text.contains("'GHOST' not found"));
        assert!(text.contains("CHIP_0402"));

        // Non-positive scale is rejected.
        let result = server.call_render_footprint(&json!({
            "filepath": filepath,
            "component_name": "CHIP_0402",
            "scale": 0.0,
        }));
        assert!(result.is_error);
        assert!(get_result_text(&result).contains("scale must be greater than 0"));
    }

    #[test]
    fn render_symbol_honours_altium_display_modes_and_pin_visibility() {
        let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/samples");
        let server = create_test_server(&samples);
        let preview = |name: &str, mut options: Value| {
            options["filepath"] = json!(samples.join("symbols.SchLib"));
            options["component_name"] = json!(name);
            options["scale"] = json!(4.0);
            let result = server.call_render_symbol(&options);
            assert!(!result.is_error, "{}", get_result_text(&result));
            parse_result_json(&result)
        };
        let normal = preview("DISPMODE", json!({}));
        let alternate = preview("DISPMODE", json!({"display_mode": 1}));
        for (result, mode, shown, absent) in [(&normal, 0, "M0", "M1"), (&alternate, 1, "M1", "M0")]
        {
            let render = result["render"].as_str().unwrap();
            assert_eq!(result["display_mode"], mode);
            assert!(render.contains("Pins: 1, Rectangles: 1"), "{render}");
            assert!(
                render.contains(shown) && !render.contains(absent),
                "{render}"
            );
        }

        for show in [false, true] {
            let options = if show {
                json!({"show_hidden_pins": true})
            } else {
                json!({})
            };
            let result = preview("PINS_VIS", options);
            let render = result["render"].as_str().unwrap();
            let picture: String = render
                .lines()
                .filter(|line| line.starts_with('|'))
                .collect();
            assert_eq!(result["show_hidden_pins"], show);
            assert!(
                render.contains(if show { "Pins: 4" } else { "Pins: 3" }),
                "{render}"
            );
            assert!(
                picture.contains("BOTH") && picture.contains('1'),
                "{render}"
            );
            assert!(
                picture.contains("NONLY") && !picture.contains('2'),
                "{render}"
            );
            assert!(
                !picture.contains("DONLY") && picture.contains('3'),
                "{render}"
            );
            assert_eq!(picture.contains("HIDE"), show, "{render}");
            assert_eq!(picture.contains('4'), show, "{render}");
        }
    }

    /// Parameters and the designator have no display mode
    /// (`SCHLIB-FORMAT.md` §9.3): an alternate mode shows them too.
    #[test]
    fn render_symbol_shows_parameters_in_every_display_mode() {
        use crate::altium::schlib::{Parameter, Pin, PinOrientation, Symbol};
        use crate::altium::SchLib;

        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let mut symbol = Symbol::new("MODES");
        symbol.display_mode_count = 2;
        symbol.designator = "U?".to_string();
        symbol.add_pin(Pin::new("A", "1", 0, 0, 10, PinOrientation::Left));
        let mut alt = Pin::new("B", "1", 0, 0, 10, PinOrientation::Left);
        alt.owner_part_display_mode = 1;
        symbol.add_pin(alt);
        let mut value = Parameter::new("Value", "QWERTY");
        value.x = 20.0;
        value.y = 20.0;
        symbol.add_parameter(value);
        let mut lib = SchLib::new();
        lib.add(symbol);
        let path = dir.path().join("Modes.SchLib");
        lib.save(&path).unwrap();
        for mode in [0, 1] {
            let result = server.call_render_symbol(&json!({
                "filepath": path.to_string_lossy(),
                "component_name": "MODES",
                "display_mode": mode,
                "scale": 4.0,
            }));
            assert!(!result.is_error, "{}", get_result_text(&result));
            let render = parse_result_json(&result)["render"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(render.contains("QWERTY"), "mode {mode}: {render}");
            assert!(render.contains("U?"), "mode {mode}: {render}");
        }
    }

    /// A label's `=Name` reference resolves in every display mode: the
    /// parameters it names are shared by all modes (`SCHLIB-FORMAT.md` §9.3).
    #[test]
    fn render_symbol_resolves_label_references_in_every_display_mode() {
        use crate::altium::schlib::{Label, Parameter, Symbol};
        use crate::altium::SchLib;

        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let mut symbol = Symbol::new("REFS");
        symbol.display_mode_count = 2;
        let mut value = Parameter::new("Value", "4k7");
        value.hidden = true;
        symbol.add_parameter(value);
        for mode in [0, 1] {
            let mut label = Label::new(0.0, 0.0, "=Value");
            label.display_flags.owner_part_display_mode = mode;
            symbol.labels.push(label);
        }
        let mut lib = SchLib::new();
        lib.add(symbol);
        let path = dir.path().join("Refs.SchLib");
        lib.save(&path).unwrap();
        for mode in [0, 1] {
            let result = server.call_render_symbol(&json!({
                "filepath": path.to_string_lossy(),
                "component_name": "REFS",
                "display_mode": mode,
                "scale": 4.0,
            }));
            assert!(!result.is_error, "{}", get_result_text(&result));
            let render = parse_result_json(&result)["render"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(render.contains("4k7"), "mode {mode}: {render}");
            assert!(!render.contains("=Value"), "mode {mode}: {render}");
        }
    }

    #[test]
    fn render_symbol_rejects_invalid_view_controls() {
        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let path = dir.path().join("Control.SchLib");
        create_test_schlib(&path);
        for (key, value) in [
            ("part_id", json!(-1)),
            ("part_id", json!(2)),
            ("display_mode", json!(1)),
            ("display_mode", json!(-1)),
            ("display_mode", json!(0.5)),
            ("display_mode", json!("0")),
            ("show_hidden_pins", json!(1)),
        ] {
            let mut args = json!({"filepath": path, "component_name": "RESISTOR"});
            args[key] = value;
            let result = server.call_render_symbol(&args);
            assert!(
                result.is_error && get_result_text(&result).contains(key),
                "{args}"
            );
        }
    }

    #[test]
    fn render_symbol_common_parts_and_visible_text() {
        use crate::altium::schlib::{Label, Parameter, Pin, PinOrientation, Symbol};

        let mut sym = Symbol::new("PARTS");
        sym.part_count = 2;
        sym.designator = "U?".into();
        sym.designator_y = 40.0;
        let mut pin = Pin::new("1", "POWER", -10, 0, 10, PinOrientation::Left);
        pin.owner_part_id = -1;
        sym.add_pin(pin);
        let mut value = Parameter::new("Value", "4k7");
        value.owner_part_id = -1;
        value.hidden = true;
        sym.add_parameter(value);
        let mut comment = Parameter::new("Comment", "=VALUE");
        comment.show_name = true;
        comment.owner_part_id = -1;
        comment.y = 20.0;
        sym.add_parameter(comment);
        let mut shared = Label::new(0, -20, "SHARED");
        shared.owner_part_id = 0;
        sym.add_label(shared);
        let mut hidden = Label::new(10_000, 10_000, "HIDDEN");
        hidden.is_hidden = true;
        sym.add_label(hidden);
        let mut disabled = Label::new(-10_000, -10_000, "DISABLED");
        disabled.display_flags.disabled = true;
        sym.add_label(disabled);
        sym.add_label(Label::new(0, -40, "FIRST"));
        let draw = |symbol: &Symbol, part_id| {
            McpServer::render_symbol_ascii(
                symbol,
                2.0,
                80,
                40,
                SymbolView {
                    part_id,
                    ..SymbolView::default()
                },
            )
        };
        for part_id in [0, 1, 2] {
            let render = draw(&sym, part_id);
            for text in ["POWER", "SHARED", "Comment=4k7", "U?", "Parameters: 1"] {
                assert!(render.contains(text), "{text} missing in {render}");
            }
            assert_eq!(render.contains("FIRST"), part_id != 2);
            assert_eq!(render.contains("(all parts)"), part_id == 0);
            assert!(!render.contains("HIDDEN") && !render.contains("DISABLED"));
            assert!(render.lines().nth(2).unwrap().len() < 80, "{render}");
        }
        assert_eq!(sym.parameters[1].value, "=VALUE");
        sym.designator_params.push(("ISHIDDEN".into(), "T".into()));
        assert!(!draw(&sym, 1).contains("U?"));
    }

    #[test]
    fn render_symbol_success() {
        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let path = dir.path().join("Render.SchLib");
        create_test_schlib(&path);

        let result = server.call_render_symbol(&json!({
            "filepath": path.to_string_lossy(),
            "component_name": "RESISTOR",
        }));
        assert!(!result.is_error, "{}", get_result_text(&result));
        let parsed = parse_result_json(&result);
        assert_eq!(parsed["status"], "success");
        assert_eq!(parsed["part_id"], 1);
        let render = parsed["render"].as_str().unwrap();
        assert!(render.starts_with("Symbol: RESISTOR (part 1/1)"));
        assert!(render.contains("Pins: 2, Rectangles: 1, Lines: 0"));
        assert!(render.contains('~'), "pin lines should be drawn: {render}");
        assert!(render.contains("Legend: |-+ = rectangle"));
    }

    #[test]
    fn render_symbol_error_paths() {
        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let path = dir.path().join("RenderErr.SchLib");
        create_test_schlib(&path);
        let filepath = path.to_string_lossy().to_string();

        let result = server.call_render_symbol(&json!({
            "filepath": filepath,
        }));
        assert!(result.is_error);
        assert_eq!(
            get_result_text(&result),
            "Missing required parameter: component_name"
        );

        let result = server.call_render_symbol(&json!({
            "filepath": filepath,
            "component_name": "GHOST",
        }));
        assert!(result.is_error);
        let text = get_result_text(&result);
        assert!(text.contains("'GHOST' not found"));
        assert!(text.contains("RESISTOR"));

        let result = server.call_render_symbol(&json!({
            "filepath": filepath,
            "component_name": "RESISTOR",
            "scale": -1.0,
        }));
        assert!(result.is_error);
        assert!(get_result_text(&result).contains("scale must be greater than 0"));
    }

    // ==================== deep rendering paths ====================

    mod deep_coverage {
        use super::*;
        use crate::altium::pcblib::{Arc as PcbArc, Layer, Pad, Track};
        use crate::altium::schlib::{
            Arc as SchArc, Ellipse, Line, Pin, PinOrientation, Polyline, Rectangle, SchLib,
            ShapeDisplayFlags, Symbol,
        };

        fn poly(owner_part_id: i32) -> Polyline {
            Polyline {
                raw_params: Vec::new(),
                points: vec![(-5.0, 0.0), (0.0, 8.0), (5.0, 0.0)],
                line_width: 1,
                color: 0,
                line_style: 0,
                start_line_shape: 0,
                end_line_shape: 0,
                line_shape_size: 0,
                transparent: false,
                is_not_accessible: true,
                owner_part_id,
                display_flags: ShapeDisplayFlags::default(),
                unique_id: None,
            }
        }

        fn sch_arc(owner_part_id: i32) -> SchArc {
            SchArc {
                raw_params: Vec::new(),
                x: 0.0,
                y: 0.0,
                radius: 6.0,
                is_not_accessible: true,
                start_angle: 0.0,
                end_angle: 180.0,
                line_width: 1,
                color: 0,
                fill_color: 0,
                owner_part_id,
                display_flags: ShapeDisplayFlags::default(),
                unique_id: None,
            }
        }

        #[test]
        fn render_footprint_with_tracks_arcs_and_clamp() {
            let dir = test_temp_dir();
            let server = create_test_server(dir.path());
            let path = dir.path().join("RichFp.PcbLib");
            let mut lib = PcbLib::new();
            let mut fp = Footprint::new("RICH_FP");
            fp.add_pad(Pad::smd("10", -8.0, 0.0, 1.0, 1.0)); // 2-char designator
            fp.add_pad(Pad::smd("2", 8.0, 0.0, 1.0, 1.0));
            fp.add_track(Track::new(-8.0, 0.0, 8.0, 0.0, 0.2, Layer::TopOverlay));
            fp.add_arc(PcbArc::circle(0.0, 3.0, 1.0, 0.15, Layer::TopOverlay));
            lib.add(fp);
            lib.save(&path).unwrap();

            let r = server.call_render_footprint(&json!({
                "filepath": path.to_string_lossy(),
                "component_name": "RICH_FP",
                "max_width": 10, // force canvas clamping
                "max_height": 5,
            }));
            assert!(!r.is_error, "{}", get_result_text(&r));
            let render = parse_result_json(&r)["render"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(render.contains("Tracks: 1, Arcs: 1"), "{render}");
        }

        #[test]
        fn render_footprint_error_branches() {
            let dir = test_temp_dir();
            let server = create_test_server(dir.path());

            // Missing component_name.
            let path = dir.path().join("A.PcbLib");
            create_test_pcblib(&path);
            let r = server.call_render_footprint(&json!({ "filepath": path.to_string_lossy() }));
            assert!(r.is_error);
            assert_eq!(
                get_result_text(&r),
                "Missing required parameter: component_name"
            );

            // Corrupt file -> failed to read.
            let garbage = dir.path().join("Garbage.PcbLib");
            std::fs::write(&garbage, b"not a library").unwrap();
            let r = server.call_render_footprint(&json!({
                "filepath": garbage.to_string_lossy(), "component_name": "X",
            }));
            assert!(r.is_error);

            // Empty library -> "Library is empty" hint.
            let empty = dir.path().join("Empty.PcbLib");
            PcbLib::new().save(&empty).unwrap();
            let r = server.call_render_footprint(&json!({
                "filepath": empty.to_string_lossy(), "component_name": "GHOST",
            }));
            assert!(r.is_error);
            assert!(get_result_text(&r).contains("empty"));

            // Not-found with >5 candidates -> "and N more" hint.
            let many = dir.path().join("Many.PcbLib");
            let mut lib = PcbLib::new();
            for i in 0..12 {
                lib.add(Footprint::new(format!("FP{i}")));
            }
            lib.save(&many).unwrap();
            let r = server.call_render_footprint(&json!({
                "filepath": many.to_string_lossy(), "component_name": "GHOST",
            }));
            assert!(r.is_error);
            let text = get_result_text(&r);
            assert!(
                text.contains("Available: FP0, FP1") && text.contains("... and 2 more"),
                "{text}"
            );
        }

        #[test]
        fn render_symbol_rich_primitives() {
            let dir = test_temp_dir();
            let server = create_test_server(dir.path());
            let path = dir.path().join("RichSym.SchLib");

            let mut sym = Symbol::new("RICH_SYM");
            sym.part_count = 2;
            sym.add_pin(Pin::new("A", "A", 0, 20, 10, PinOrientation::Up));
            sym.add_pin(Pin::new("B", "B", 0, -20, 10, PinOrientation::Down));
            let mut skip_pin = Pin::new("Z", "Z", 40, 0, 10, PinOrientation::Right);
            skip_pin.owner_part_id = 2; // filtered out at part_id 1
            sym.add_pin(skip_pin);
            sym.add_rectangle(Rectangle::new(-15, -10, 15, 10));
            let mut r2 = Rectangle::new(-1, -1, 1, 1);
            r2.owner_part_id = 2;
            sym.add_rectangle(r2);
            sym.add_line(Line::new(-10, -10, 10, 10));
            let mut l2 = Line::new(0, 0, 1, 1);
            l2.owner_part_id = 2;
            sym.add_line(l2);
            sym.add_polyline(poly(1));
            sym.add_polyline(poly(2));
            sym.add_arc(sch_arc(1));
            sym.add_arc(sch_arc(2));
            sym.add_ellipse(Ellipse::circle(0, 0, 5));
            let mut e2 = Ellipse::circle(0, 0, 1);
            e2.owner_part_id = 2;
            sym.add_ellipse(e2);

            let mut lib = SchLib::new();
            lib.add(sym);
            lib.save(&path).unwrap();

            let r = server.call_render_symbol(&json!({
                "filepath": path.to_string_lossy(),
                "component_name": "RICH_SYM",
                "part_id": 1,
            }));
            assert!(!r.is_error, "{}", get_result_text(&r));
            let p = parse_result_json(&r);
            assert_eq!(p["part_id"], 1);
            let render = p["render"].as_str().unwrap().to_string();
            assert!(
                render.starts_with("Symbol: RICH_SYM (part 1/2)"),
                "{render}"
            );
        }

        #[test]
        fn render_symbol_empty_and_error_branches() {
            let dir = test_temp_dir();
            let server = create_test_server(dir.path());

            // Empty symbol.
            let path = dir.path().join("EmptySym.SchLib");
            let mut lib = SchLib::new();
            lib.add(Symbol::new("EMPTY_SYM"));
            lib.save(&path).unwrap();
            let r = server.call_render_symbol(&json!({
                "filepath": path.to_string_lossy(), "component_name": "EMPTY_SYM",
            }));
            assert!(!r.is_error, "{}", get_result_text(&r));
            assert_eq!(
                parse_result_json(&r)["render"],
                "Empty symbol (no primitives)"
            );

            // Missing filepath.
            let r = server.call_render_symbol(&json!({}));
            assert!(r.is_error);
            assert_eq!(get_result_text(&r), "Missing required parameter: filepath");

            // Corrupt file.
            let garbage = dir.path().join("Garbage.SchLib");
            std::fs::write(&garbage, b"not a library").unwrap();
            let r = server.call_render_symbol(&json!({
                "filepath": garbage.to_string_lossy(), "component_name": "X",
            }));
            assert!(r.is_error);

            // Not-found with >5 candidates.
            let many = dir.path().join("ManySym.SchLib");
            let mut lib = SchLib::new();
            for i in 0..12 {
                lib.add(Symbol::new(format!("S{i}")));
            }
            lib.save(&many).unwrap();
            let r = server.call_render_symbol(&json!({
                "filepath": many.to_string_lossy(), "component_name": "GHOST",
            }));
            assert!(r.is_error);
            let text = get_result_text(&r);
            assert!(
                text.contains("Available: S0, S1") && text.contains("... and 2 more"),
                "{text}"
            );
        }
    }

    #[test]
    fn rendering_refuses_a_library_outside_the_allowed_directories() {
        // Both renderers read the file before drawing, so the sandbox check
        // has to come first — otherwise a render is an arbitrary file read.
        let dir = test_temp_dir();
        let other = test_temp_dir();
        let server = create_test_server(dir.path());

        let outside_pcb = other.path().join("Outside.PcbLib");
        create_test_pcblib(&outside_pcb);
        let r = server.call_render_footprint(&json!({
            "filepath": outside_pcb.to_string_lossy(),
            "component_name": "CHIP_0402",
        }));
        assert!(r.is_error);
        assert!(
            get_result_text(&r).contains("Access denied"),
            "{}",
            get_result_text(&r)
        );

        let outside_sch = other.path().join("Outside.SchLib");
        create_test_schlib(&outside_sch);
        let r = server.call_render_symbol(&json!({
            "filepath": outside_sch.to_string_lossy(),
            "component_name": "RESISTOR",
        }));
        assert!(r.is_error);
        assert!(
            get_result_text(&r).contains("Access denied"),
            "{}",
            get_result_text(&r)
        );
    }

    #[test]
    fn rendering_from_an_empty_library_says_so_rather_than_listing_nothing() {
        // An empty "Available:" list would read as a bug in the tool; naming
        // the real cause points at the file instead.
        use crate::altium::schlib::SchLib;

        let dir = test_temp_dir();
        let server = create_test_server(dir.path());
        let path = dir.path().join("Empty.SchLib");
        SchLib::new().save(&path).unwrap();

        let r = server.call_render_symbol(&json!({
            "filepath": path.to_string_lossy(),
            "component_name": "ANY",
        }));
        assert!(r.is_error);
        assert!(
            get_result_text(&r).contains("Available: none (the library is empty)"),
            "{}",
            get_result_text(&r)
        );
    }

    /// Every primitive kind is drawn and counted: a footprint holding only
    /// the kinds the old renderer ignored is not "empty", each kind leaves
    /// its marker, and the header counts every kind.
    #[test]
    fn render_footprint_draws_every_kind() {
        use crate::altium::pcblib::{
            Arc, ComponentBody, Fill, Layer, Pad, Region, Text, Track, Via,
        };

        let layer = Layer::TopOverlay;
        let mut fp = Footprint::new("KINDS");
        fp.add_via(Via::new(-3.0, 0.0, 0.6, 0.3));
        fp.add_fill(Fill::new(-2.0, -2.0, -1.0, -1.0, layer));
        fp.add_region(Region::rectangle(1.0, 1.0, 2.5, 2.5, layer));
        fp.add_text(Text::new(0.0, 2.0, "T", 0.5, layer));
        let mut body = ComponentBody::new("", "b.step");
        body.embedded = false;
        body.outline = vec![(-3.0, -3.0), (3.0, -3.0), (3.0, 3.0), (-3.0, 3.0)];
        fp.add_component_body(body);
        let without_pads = McpServer::render_footprint_ascii(&fp, 4.0, 120, 60);
        assert!(!without_pads.starts_with("Empty"), "{without_pads}");
        for marker in ['O', '=', '%', 'T', '.'] {
            assert!(
                without_pads.contains(marker),
                "marker {marker:?} missing:
{without_pads}"
            );
        }
        assert!(without_pads.contains(
            "Pads: 0, Tracks: 0, Arcs: 0, Vias: 1, Fills: 1, Regions: 1, Text: 1, Bodies: 1"
        ));

        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        fp.add_track(Track::new(-2.0, 2.5, 2.0, 2.5, 0.2, layer));
        fp.add_arc(Arc::circle(0.0, -2.0, 0.5, 0.1, layer));
        let everything = McpServer::render_footprint_ascii(&fp, 4.0, 120, 60);
        for marker in ['#', '-', 'o'] {
            assert!(
                everything.contains(marker),
                "marker {marker:?} missing:
{everything}"
            );
        }
        assert!(everything.contains("Pads: 1, Tracks: 1, Arcs: 1, Vias: 1"));
    }

    /// The same for a symbol: every record kind of the part is drawn and
    /// counted, and a symbol made only of the kinds the old renderer
    /// ignored is not "empty".
    #[test]
    fn render_symbol_draws_every_kind() {
        use crate::altium::schlib::{
            Bezier, EllipticalArc, IeeeSymbol, Image, Label, Pie, Polygon, RoundRect, Symbol,
            TextFrame,
        };

        let mut sym = Symbol::new("KINDS");
        sym.add_polygon(Polygon::new(vec![
            (-40.0, -40.0),
            (-20.0, -40.0),
            (-30.0, -20.0),
        ]));
        sym.add_pie(Pie::new(30, 30, 8, 0.0, 180.0));
        sym.add_round_rect(RoundRect::new(-40, 10, -10, 30, 2, 2));
        sym.add_bezier(Bezier::new(0, -40, 5, -30, 15, -30, 20, -40));
        sym.add_elliptical_arc(EllipticalArc::new(0, 0, 10, 5, 0.0, 270.0));
        sym.add_image(Image::new(10, -20, 40, 0, "logo.bmp"));
        sym.add_text_frame(TextFrame::new(-40, -10, -10, 0, "NOTE"));
        sym.add_label(Label::new(20, 20, "LBL"));
        sym.add_ieee_symbol(IeeeSymbol::new(1, 40.0, 40.0));

        let render = McpServer::render_symbol_ascii(&sym, 2.0, 160, 80, SymbolView::default());
        assert!(!render.starts_with("Empty"), "{render}");
        for marker in ['-', 'o', '(', '~', ':', '=', 'L', '@'] {
            assert!(
                render.contains(marker),
                "marker {marker:?} missing:
{render}"
            );
        }
        assert!(
            render.contains("NOTE") && render.contains("LBL"),
            "{render}"
        );
        let header = render.lines().nth(1).expect("the count line");
        assert_eq!(
            header,
            concat!(
                "Pins: 0, Rectangles: 0, Lines: 0, Polygons: 1, Pies: 1, Round rects: 1, ",
                "Elliptical arcs: 1, Beziers: 1, Images: 1, Text frames: 1, Labels: 1, ",
                "IEEE symbols: 1"
            )
        );
    }
}
