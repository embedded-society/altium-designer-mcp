//! Selection, curve sampling and text placement for schematic previews.

use std::borrow::Cow;

use serde_json::Value;

use super::{Bounds, Canvas};
use crate::altium::schlib::{Bezier, Label, Parameter, Pin, PinOrientation, Symbol};

#[derive(Clone, Copy, Debug)]
pub(super) struct SymbolView {
    pub(super) part_id: i32,
    pub(super) display_mode: i32,
    pub(super) show_hidden_pins: bool,
}

impl Default for SymbolView {
    fn default() -> Self {
        Self {
            part_id: 1,
            display_mode: 0,
            show_hidden_pins: false,
        }
    }
}

impl SymbolView {
    pub(super) fn parse(args: &Value, symbol: &Symbol) -> Result<Self, String> {
        let index = |name: &str, default, max: u32| {
            let Some(value) = args.get(name) else {
                return Ok(default);
            };
            value
                .as_u64()
                .filter(|&n| n <= u64::from(max))
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| format!("{name} must be an integer from 0 to {max}"))
        };
        Ok(Self {
            part_id: index("part_id", 1, symbol.part_count.max(1))?,
            display_mode: index(
                "display_mode",
                0,
                symbol.display_mode_count.saturating_sub(1),
            )?,
            show_hidden_pins: match args.get("show_hidden_pins") {
                None => false,
                Some(Value::Bool(show)) => *show,
                _ => return Err("show_hidden_pins must be a boolean".into()),
            },
        })
    }

    pub(super) const fn includes(self, part: i32, mode: i32) -> bool {
        (self.part_id == 0 || part <= 0 || part == self.part_id)
            && (mode < 0 || mode == self.display_mode)
    }
}

/// A continuation cubic shares the previous end point and supplies two new
/// controls and an end. Ignore incomplete tails such as a repeated last point.
pub(super) fn bezier_segments(curve: &Bezier) -> impl Iterator<Item = [(f64, f64); 17]> + '_ {
    let end = (curve.x4, curve.y4);
    let first = [
        (curve.x1, curve.y1),
        (curve.x2, curve.y2),
        (curve.x3, curve.y3),
        end,
    ];
    let rest = curve.extra_points.chunks_exact(3).scan(end, |start, next| {
        let points = [*start, next[0], next[1], next[2]];
        *start = next[2];
        Some(points)
    });
    std::iter::once(first).chain(rest).map(|[a, b, c, d]| {
        std::array::from_fn(|i| {
            #[allow(clippy::cast_precision_loss)] // i is in 0..=16
            let t = i as f64 / 16.0;
            let u = 1.0 - t;
            let blend = |a: f64, b: f64, c: f64, d: f64| {
                (u * u * u).mul_add(
                    a,
                    (3.0 * u * u * t).mul_add(b, (3.0 * u * t * t).mul_add(c, t * t * t * d)),
                )
            };
            (blend(a.0, b.0, c.0, d.0), blend(a.1, b.1, c.1, d.1))
        })
    })
}

/// Resolve one local reference for display. Unknown strings, expressions
/// and indirect references stay literal, so cycles never require evaluation.
fn resolve<'a>(text: &'a str, symbol: &'a Symbol, view: SymbolView) -> &'a str {
    let Some(name) = text.strip_prefix('=').filter(|name| !name.is_empty()) else {
        return text;
    };
    // A hidden parameter still has a value. A parameter of a different part
    // must never supply it; parameters have no display mode, they are shared
    // by every mode (`SCHLIB-FORMAT.md` §9.3), so a reference resolves the
    // same in each, as the parameters themselves are shown. Leave ambiguous
    // names literal.
    let mut candidates = symbol.parameters.iter().filter(|p| {
        !p.display_flags.disabled
            && view.includes(p.owner_part_id, -1)
            && p.name.eq_ignore_ascii_case(name)
    });
    match (candidates.next(), candidates.next()) {
        (Some(p), None) if !p.value.starts_with('=') => &p.value,
        _ => text,
    }
}

/// One cell per character, anchored to the stored position and rotated in
/// quarter turns. The world footprint is an estimate, as ASCII has no fonts.
pub(super) struct Caption<'a> {
    text: Cow<'a, str>,
    anchor: (f64, f64),
    justification: u8,
    orientation: i32,
    mirrored: bool,
}

impl<'a> Caption<'a> {
    #[allow(clippy::cast_possible_truncation)] // Altium stores four orientations
    pub(super) fn label(label: &'a Label, symbol: &'a Symbol, view: SymbolView) -> Self {
        Self {
            text: resolve(&label.text, symbol, view).into(),
            anchor: (label.x, label.y),
            justification: label.justification as u8,
            orientation: (label.rotation / 90.0).round() as i32,
            mirrored: label.is_mirrored,
        }
    }

    pub(super) fn parameter(param: &'a Parameter, symbol: &'a Symbol, view: SymbolView) -> Self {
        let value = resolve(&param.value, symbol, view);
        Self {
            text: if param.show_name && !param.hide_name {
                Cow::Owned(format!("{}={value}", param.name))
            } else {
                value.into()
            },
            anchor: (param.x, param.y),
            justification: param.justification,
            orientation: param.orientation,
            mirrored: param.is_mirrored,
        }
    }

    pub(super) fn designator(symbol: &'a Symbol, view: SymbolView) -> Option<Self> {
        // Record 34 retains its placement flags in the original key/value pairs.
        let field = |key: &str| {
            symbol
                .designator_params
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.as_str())
        };
        let number = |key| field(key).and_then(|v| v.parse::<i32>().ok());
        if symbol.designator.is_empty()
            || field("IsHidden") == Some("T")
            || field("Disabled") == Some("T")
            // The designator has no display mode (`SCHLIB-FORMAT.md` §9.3).
            || !view.includes(number("OwnerPartId").unwrap_or(-1), -1)
        {
            return None;
        }
        Some(Self {
            text: resolve(&symbol.designator, symbol, view).into(),
            anchor: (symbol.designator_x, symbol.designator_y),
            justification: field("Justification")
                .and_then(|v| v.parse().ok())
                .unwrap_or_default(),
            orientation: number("Orientation").unwrap_or_default(),
            mirrored: field("IsMirrored") == Some("T"),
        })
    }

    /// Keep adjacent pins legible by extending their captions outwards,
    /// beyond the electrical tip, with the designator nearest the pin.
    pub(super) fn pin(pin: &'a Pin) -> Self {
        let (x, y) = pin.precise_tip();
        let (anchor, orientation, justification) = match pin.orientation {
            PinOrientation::Right => ((x + 10.0, y), 0, 3),
            PinOrientation::Left => ((x - 10.0, y), 0, 5),
            PinOrientation::Up => ((x, y + 10.0), 1, 3),
            PinOrientation::Down => ((x, y - 10.0), 1, 5),
        };
        let name = pin.name.as_str();
        let id = pin.designator.as_str();
        let text = match (
            pin.show_name && !name.is_empty(),
            pin.show_designator && !id.is_empty(),
        ) {
            (true, true) if name != id => Cow::Owned(if justification == 5 {
                format!("{name} {id}")
            } else {
                format!("{id} {name}")
            }),
            (true, _) => name.into(),
            (false, true) => id.into(),
            (false, false) => "".into(),
        };
        Self {
            text,
            anchor,
            orientation,
            justification,
            mirrored: false,
        }
    }

    /// Translate the anchor to the centre line of the text. The justification
    /// grid runs left to right, then bottom to top in the unrotated frame.
    fn baseline(&self) -> ((f64, f64), (f64, f64)) {
        let (x, y) = self.anchor;
        let (dx, dy): (f64, f64) = match self.orientation.rem_euclid(4) {
            1 => (0.0, 1.0),
            2 => (-1.0, 0.0),
            3 => (0.0, -1.0),
            _ => (1.0, 0.0),
        };
        let offset = 5.0 * (1.0 - f64::from(self.justification / 3));
        let centre = (dy.mul_add(-offset, x), dx.mul_add(offset, y));
        (centre, if self.mirrored { (-dx, -dy) } else { (dx, dy) })
    }

    #[allow(clippy::cast_precision_loss)]
    pub(super) fn measure(&self, bounds: &mut Bounds) {
        if self.text.is_empty() {
            return;
        }
        let ((x, y), (dx, dy)) = self.baseline();
        let width = self.text.chars().count() as f64 * 10.0;
        let left = -(f64::from(self.justification % 3) * width / 2.0);
        let right = left + width;
        bounds.add_rect(
            dy.mul_add(-5.0, dx.mul_add(left, x)),
            dx.mul_add(5.0, dy.mul_add(left, y)),
            dy.mul_add(5.0, dx.mul_add(right, x)),
            dx.mul_add(-5.0, dy.mul_add(right, y)),
        );
    }

    pub(super) fn draw(&self, canvas: &mut Canvas) {
        let ((x, y), (dx, dy)) = self.baseline();
        let (col, row) = canvas.cell(x, y);
        let vertical = dx == 0.0;
        let backwards = dx < 0.0 || dy > 0.0;
        let (anchor, limit) = if vertical {
            (row, canvas.height)
        } else {
            (col, canvas.width)
        };
        let chars = self.text.chars().count();
        let len = chars.min(limit);
        // Clip at the far end from the anchor. In particular a left or
        // downward pin has its designator at the end of the caption.
        let skip = (chars - len) * usize::from(self.justification % 3) / 2;
        let span = len.saturating_sub(1);
        let offset = match self.justification % 3 {
            0 => 0,
            1 => span / 2,
            _ => span,
        };
        let start = anchor
            .saturating_sub(if backwards { span - offset } else { offset })
            .min(limit - len);
        for (i, ch) in self.text.chars().skip(skip).take(len).enumerate() {
            let index = start + if backwards { span - i } else { i };
            let (col, row) = if vertical { (col, index) } else { (index, row) };
            canvas.cells[row][col] = if ch.is_control() { ' ' } else { ch };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::altium::schlib::TextJustification;
    use crate::mcp::server::McpServer;

    #[test]
    fn render_symbol_covers_every_sample_part_and_display_mode() {
        use crate::altium::SchLib;

        let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/samples");
        let manual = std::fs::read_dir(samples.join("manual"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("SchLib"))
            });
        let mut views = 0;
        for path in [
            samples.join("symbols.SchLib"),
            samples.join("extended/symbols.SchLib"),
        ]
        .into_iter()
        .chain(manual)
        {
            let library = SchLib::open_complete(&path).unwrap();
            for symbol in library.iter() {
                for part in 1..=symbol.part_count.max(1) {
                    for mode in 0..symbol.display_mode_count.max(1) {
                        let args = serde_json::json!({"part_id": part, "display_mode": mode});
                        let view = SymbolView::parse(&args, symbol).unwrap();
                        let preview = McpServer::render_symbol_ascii(symbol, 1.0, 80, 40, view);
                        let rows: Vec<_> =
                            preview.lines().filter(|row| row.starts_with('|')).collect();
                        assert!(
                            (5..=40).contains(&rows.len())
                                && rows.iter().all(|row| row.chars().count() <= 82)
                                && rows
                                    .iter()
                                    .any(|row| !row.trim_matches(['|', ' ']).is_empty()),
                            "{} / {} / {args} produced an empty or oversized preview\n{preview}",
                            path.display(),
                            symbol.name
                        );
                        views += 1;
                    }
                }
            }
        }
        assert!(views > 0);
    }

    #[test]
    fn render_symbol_cubic_chain_includes_every_complete_segment() {
        let mut curve = Bezier::new(0, 0, 10, 0, 20, 0, 30, 0);
        curve.extra_points = vec![(30.0, 10.0), (30.0, 20.0), (30.0, 30.0), (30.0, 30.0)];
        let segments: Vec<_> = bezier_segments(&curve).collect();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0][16], segments[1][0]);
        assert_eq!(segments[1][8], (30.0, 15.0));

        let mut symbol = Symbol::new("CUBICS");
        symbol.add_bezier(curve);
        let render = McpServer::render_symbol_ascii(&symbol, 2.0, 80, 40, SymbolView::default());
        let rows = render
            .lines()
            .filter(|row| row.starts_with('|') && row.contains('~'))
            .count();
        assert_eq!(rows, 7, "{render}");
    }

    #[test]
    fn render_symbol_label_anchors_and_quarter_turns() {
        let symbol = Symbol::new("TEXT");
        let mut label = Label::new(0, 0, "ABC");
        let mut bounds = Bounds::default();
        bounds.add_rect(-50.0, -50.0, 50.0, 50.0);

        for (rotation, justification, first, last) in [
            (0.0, TextJustification::TopRight, (8, 10), (10, 10)),
            (90.0, TextJustification::MiddleCenter, (10, 10), (10, 8)),
            (180.0, TextJustification::BottomLeft, (10, 10), (8, 10)),
            (270.0, TextJustification::BottomLeft, (11, 9), (11, 11)),
        ] {
            let mut canvas = Canvas::new(&bounds, 0.0, 0.2, 20, 20);
            label.rotation = rotation;
            label.justification = justification;
            Caption::label(&label, &symbol, SymbolView::default()).draw(&mut canvas);
            assert_eq!(canvas.cells[first.1][first.0], 'A', "rotation {rotation}");
            assert_eq!(canvas.cells[last.1][last.0], 'C', "rotation {rotation}");
        }
        label.rotation = 0.0;
        label.is_mirrored = true;
        label.text = "A\nC".into();
        let mut canvas = Canvas::new(&bounds, 0.0, 0.2, 20, 20);
        Caption::label(&label, &symbol, SymbolView::default()).draw(&mut canvas);
        assert!(canvas.framed().contains("C A"));
    }

    #[test]
    fn render_symbol_references_are_local_and_non_recursive() {
        let mut symbol = Symbol::new("VALUES");
        symbol.add_parameter(Parameter::new("Value", "100nF"));
        symbol.add_parameter(Parameter::new("Loop", "=LOOP"));
        symbol.add_parameter(Parameter::new("Nested", "=Value"));
        let view = SymbolView::default();
        assert_eq!(resolve("=VALUE", &symbol, view), "100nF");
        for text in ["=", "=UNKNOWN", "=LOOP", "=Nested", "=Value+1", "Value"] {
            assert_eq!(resolve(text, &symbol, view), text);
        }
    }

    #[test]
    fn render_symbol_references_stay_within_the_selected_part_in_every_mode() {
        // Parameters have no display mode (`SCHLIB-FORMAT.md` §9.3): a
        // reference resolves the same in mode 0 and mode 1, but only from
        // the selected part; with every part shown it is ambiguous.
        let mut symbol = Symbol::new("PARTS");
        symbol.display_mode_count = 2;
        for (part, value) in [(1, "A"), (2, "B")] {
            let mut parameter = Parameter::new("Value", value);
            parameter.hidden = true;
            parameter.owner_part_id = part;
            symbol.add_parameter(parameter);
        }
        for (part_id, display_mode, expected) in [
            (1, 0, "A"),
            (1, 1, "A"),
            (2, 0, "B"),
            (2, 1, "B"),
            (0, 0, "=Value"),
            (0, 1, "=Value"),
        ] {
            let view = SymbolView {
                part_id,
                display_mode,
                ..SymbolView::default()
            };
            assert_eq!(resolve("=Value", &symbol, view), expected);
        }
    }

    #[test]
    fn render_symbol_retains_the_pin_number_when_a_caption_is_clipped() {
        for direction in [
            PinOrientation::Left,
            PinOrientation::Down,
            PinOrientation::Right,
            PinOrientation::Up,
        ] {
            let pin = Pin::new("LONG_SIGNAL_NAME", "7", 0, 0, 10, direction);
            let caption = Caption::pin(&pin);
            let mut bounds = Bounds::default();
            caption.measure(&mut bounds);
            let mut canvas = Canvas::new(&bounds, 10.0, 1.0, 10, 5);
            caption.draw(&mut canvas);
            assert!(canvas.framed().contains('7'), "{direction:?}");
        }
    }
}
