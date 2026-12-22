//! Placing a library symbol on a sheet.
//!
//! A placed component carries a copy of every record of its symbol, moved
//! from the symbol's coordinates to the sheet's: turned about the symbol's
//! origin by quarter turns anticlockwise, then mirrored left to right, then
//! moved to the component's location (as Altium Designer places one; the
//! same rules as `OriginalCircuit.Altium`'s `SchComponentPlacement`). Arc
//! angles turn with it and are reflected when mirrored, pin and text
//! orientations turn, ellipse radii swap on an odd quarter turn, and every
//! record gets a fresh `UniqueID`.
//!
//! The records come from the `SchLib` writer itself
//! ([`crate::altium::schlib::writer::encode_data_stream`]), so a placed
//! symbol has exactly the records its library would store. Only pins differ:
//! a `SchLib` stores a pin as a binary record, a `SchDoc` as a text record
//! (`RECORD=2`), built here from the symbol's [`Pin`].

use super::record::{self, Raw, Record};
use crate::altium::schlib::{Pin, PinOrientation, SchPrimitiveKind, Symbol};
use crate::altium::{AltiumError, AltiumResult};

/// Turns, mirrors and moves points from a symbol's coordinates to a sheet's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Transform {
    /// Where the symbol's origin goes, in raw units.
    pub origin: (Raw, Raw),
    /// Quarter turns anticlockwise, 0 to 3 (Altium's `Orientation`).
    pub quarter_turns: u8,
    /// Mirrored left to right after turning (Altium's `IsMirrored`).
    pub mirrored: bool,
}

impl Transform {
    /// A point of the symbol on the sheet.
    #[must_use]
    pub const fn point(&self, (x, y): (Raw, Raw)) -> (Raw, Raw) {
        let (mut x, y) = match self.quarter_turns % 4 {
            1 => (-y, x),
            2 => (-x, -y),
            3 => (y, -x),
            _ => (x, y),
        };
        if self.mirrored {
            x = -x;
        }
        (self.origin.0 + x, self.origin.1 + y)
    }

    /// Whether horizontal becomes vertical (an odd number of quarter turns).
    #[must_use]
    pub const fn swaps_axes(&self) -> bool {
        self.quarter_turns % 2 == 1
    }

    /// A direction (0 right, 1 up, 2 left, 3 down) on the sheet.
    #[must_use]
    pub const fn direction(&self, direction: u8) -> u8 {
        let turned = (direction + self.quarter_turns) % 4;
        if self.mirrored {
            (6 - turned) % 4
        } else {
            turned
        }
    }

    /// An arc's start and end angles on the sheet: turned, and when
    /// mirrored reflected (180° − a) with start and end swapped so the arc
    /// still runs anticlockwise. A full circle stays one.
    #[must_use]
    pub fn sweep(&self, start: f64, end: f64) -> (f64, f64) {
        if (end - start).abs() >= 360.0 {
            return (start, end);
        }
        let turn = 90.0 * f64::from(self.quarter_turns % 4);
        let (mut s, mut e) = (start + turn, end + turn);
        if self.mirrored {
            (s, e) = (180.0 - e, 180.0 - s);
        }
        (normalize(s), normalize(e))
    }
}

/// An angle in `[0, 360)`, to Altium's three decimals.
fn normalize(degrees: f64) -> f64 {
    let d = degrees.rem_euclid(360.0);
    let d = (d * 1000.0).round() / 1000.0;
    if d >= 360.0 {
        d - 360.0
    } else {
        d
    }
}

/// How to place a symbol.
#[derive(Debug, Clone, Default)]
pub struct Placement {
    /// The symbol origin's sheet location, in raw units.
    pub location: (Raw, Raw),
    /// Quarter turns anticlockwise, 0 to 3.
    pub quarter_turns: u8,
    /// Mirrored left to right, after turning.
    pub mirrored: bool,
    /// The part shown (1-based).
    pub part: u32,
    /// The display mode shown (0 is the normal one).
    pub display_mode: u32,
    /// The designator; `None` keeps the library's (`U?`).
    pub designator: Option<String>,
    /// The `Comment` parameter's text; `None` keeps the library's.
    pub comment: Option<String>,
    /// Parameters to set (an existing one) or add (hidden).
    pub parameters: Vec<(String, String)>,
    /// The library file the symbol is recorded as placed from.
    pub source_library: String,
    /// Sheet locations given for the designator (`Designator`) or a
    /// parameter, by name, in raw units. Each one is shown there and no
    /// longer positioned by Altium (`NotAutoPosition`).
    pub text_positions: Vec<(String, (Raw, Raw))>,
}

/// A pin of a placed component, on the sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedPin {
    /// Pin number.
    pub designator: String,
    /// Pin name.
    pub name: String,
    /// The part the pin belongs to (0: every part).
    pub owner_part_id: i32,
    /// Where the pin meets the body, raw units.
    pub body_end: (Raw, Raw),
    /// The electrical end, where wires connect, raw units.
    pub tip: (Raw, Raw),
    /// Direction the pin points out of the body: 0 right, 1 up, 2 left, 3 down.
    pub direction: u8,
    /// Whether the pin is hidden.
    pub hidden: bool,
    /// Electrical type id (Altium's `Electrical`).
    pub electrical: u8,
}

/// A placed component's records, ready to number: the component record
/// first, then its children, each with the position of its owner in this
/// list.
#[derive(Debug, Clone, Default)]
pub struct Group {
    /// `(record, owner)`: `owner` is `None` for the component record, which
    /// sits on the sheet, and the position of the owning record otherwise.
    pub records: Vec<(Record, Option<usize>)>,
}

const fn pin_direction(orientation: PinOrientation) -> u8 {
    match orientation {
        PinOrientation::Right => 0,
        PinOrientation::Up => 1,
        PinOrientation::Left => 2,
        PinOrientation::Down => 3,
    }
}

const fn step(direction: u8, length: Raw) -> (Raw, Raw) {
    match direction % 4 {
        0 => (length, 0),
        1 => (0, length),
        2 => (-length, 0),
        _ => (0, -length),
    }
}

fn pin_raw(pin: &Pin) -> ((Raw, Raw), Raw) {
    let frac = pin.frac.unwrap_or_default();
    (
        (
            Raw::from(pin.x) * record::RAW_PER_UNIT + Raw::from(frac.x),
            Raw::from(pin.y) * record::RAW_PER_UNIT + Raw::from(frac.y),
        ),
        Raw::from(pin.length) * record::RAW_PER_UNIT + Raw::from(frac.length),
    )
}

/// A pin's place on the sheet.
#[must_use]
pub fn place_pin(pin: &Pin, t: &Transform) -> PlacedPin {
    let (location, length) = pin_raw(pin);
    let body_end = t.point(location);
    let direction = t.direction(pin_direction(pin.orientation));
    let (dx, dy) = step(direction, length);
    PlacedPin {
        designator: pin.designator.clone(),
        name: pin.name.clone(),
        owner_part_id: pin.owner_part_id,
        body_end,
        tip: (body_end.0 + dx, body_end.1 + dy),
        direction,
        hidden: pin.hidden,
        electrical: pin.electrical_type.to_id(),
    }
}

/// A placed pin's text record (`RECORD=2`), in the key order Altium writes
/// one.
fn pin_record(pin: &Pin, t: &Transform, unique_id: &str) -> Record {
    let (location, length) = pin_raw(pin);
    let (x, y) = t.point(location);
    let direction = t.direction(pin_direction(pin.orientation));

    let mut conglomerate = i64::from(direction);
    for (set, bit) in [
        (pin.hidden, 0x04),
        (pin.show_name, 0x08),
        (pin.show_designator, 0x10),
        (pin.is_not_accessible, 0x20),
        (pin.graphically_locked, 0x40),
    ] {
        if set {
            conglomerate |= bit;
        }
    }

    let mut r = record::new_record("2");
    record::push_int(&mut r, "OwnerPartId", i64::from(pin.owner_part_id));
    record::push_int(
        &mut r,
        "OwnerPartDisplayMode",
        i64::from(pin.owner_part_display_mode),
    );
    record::push_int(
        &mut r,
        "SymBol_InnerEdge",
        i64::from(pin.symbol_inner_edge.to_id()),
    );
    record::push_int(
        &mut r,
        "SymBol_OuterEdge",
        i64::from(pin.symbol_outer_edge.to_id()),
    );
    record::push_int(&mut r, "SymBol_Inner", i64::from(pin.symbol_inside.to_id()));
    record::push_int(
        &mut r,
        "SymBol_Outer",
        i64::from(pin.symbol_outside.to_id()),
    );
    record::push_text(&mut r, "Description", &pin.description);
    record::push_int(&mut r, "FormalType", i64::from(pin.formal_type));
    record::push_int(&mut r, "Electrical", i64::from(pin.electrical_type.to_id()));
    record::push_int(&mut r, "PinConglomerate", conglomerate);
    record::push_coord(&mut r, "PinLength", length);
    record::push_coord(&mut r, "Location.X", x);
    record::push_coord(&mut r, "Location.Y", y);
    record::push_int(&mut r, "Color", i64::from(pin.colour));
    record::push_text(&mut r, "Name", &pin.name);
    record::push_text(&mut r, "Designator", &pin.designator);
    record::push_text(&mut r, "SwapIdPin", &pin.swap_id_group);
    // The swap part field, "part|&|partpin". Its '|' cannot stand in a
    // record, so Altium writes it as '¦' in the UTF-8 form and as the byte
    // 0x8E in the code-page form, and puts an extra '|' before the next key.
    let pipe_next = pin.part_and_sequence.contains('|');
    if pipe_next {
        record::push(
            &mut r,
            "%UTF8%SwapIDPart",
            &crate::altium::encode_utf8_param_value(&pin.part_and_sequence.replace('|', "\u{a6}")),
        );
        r.push((String::new(), String::new()));
        r.push((String::new(), String::new()));
        record::push(
            &mut r,
            "SwapIDPart",
            &pin.part_and_sequence.replace('|', "\u{17d}"),
        );
    } else {
        record::push_text(&mut r, "SwapIDPart", &pin.part_and_sequence);
    }
    if pipe_next {
        r.push((String::new(), String::new()));
    }
    record::push_text(&mut r, "DefaultValue", &pin.default_value);
    record::push_int(&mut r, "SymBol_LineWidth", i64::from(pin.symbol_line_width));
    record::push(&mut r, "PinPropagationDelay", "0.000000E+000");
    record::push(&mut r, "UniqueID", unique_id);
    for (count_key, key, functions) in [
        (
            "PinSelectedFunctionsCount",
            "PinSelectedFunction",
            &pin.selected_functions,
        ),
        (
            "PinDefinedFunctionsCount",
            "PinDefinedFunction",
            &pin.functions,
        ),
    ] {
        if !functions.is_empty() {
            record::push(&mut r, count_key, &functions.len().to_string());
            for (i, function) in functions.iter().enumerate() {
                record::push_text(&mut r, &format!("{key}{}", i + 1), function);
            }
        }
    }
    r
}

/// The hidden parameter Altium gives each placed pin, holding the pin's
/// `UniqueID`, at the pin's location.
fn pin_unique_id_parameter(location: (Raw, Raw), pin_unique_id: &str) -> Record {
    let mut r = record::new_record("41");
    record::push(&mut r, "OwnerPartId", "-1");
    record::push_coord(&mut r, "Location.X", location.0);
    record::push_coord(&mut r, "Location.Y", location.1);
    record::push(&mut r, "FontID", "1");
    record::push(&mut r, "IsHidden", "T");
    record::push(&mut r, "Text", pin_unique_id);
    record::push(&mut r, "Name", "PinUniqueId");
    record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
    r
}

/// The records of a `SchLib` data stream, each as `Ok(text record)` or
/// `Err(())` for a binary pin record.
fn stream_records(data: &[u8]) -> AltiumResult<Vec<Result<Record, ()>>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 4 <= data.len() {
        let len = usize::from(data[at])
            | usize::from(data[at + 1]) << 8
            | usize::from(data[at + 2]) << 16;
        let flags = data[at + 3];
        let start = at + 4;
        let end = start + len;
        if end > data.len() {
            return Err(AltiumError::InvalidParameter {
                name: "symbol".to_string(),
                message: "the symbol's records are cut short".to_string(),
            });
        }
        if flags == 1 {
            out.push(Err(()));
        } else {
            let text = crate::altium::decode_windows1252(&data[start..end]);
            out.push(Ok(record::parse(&text)));
        }
        at = end;
    }
    Ok(out)
}

/// The sheet's font id for each of the symbol's (index = library font id).
pub type FontMap = Vec<usize>;

fn map_font(record: &mut Record, key: &str, fonts: &FontMap) {
    if record::get(record, key).is_none() {
        return;
    }
    let id = record::get_int(record, key);
    if let Some(&mapped) = usize::try_from(id).ok().and_then(|i| fonts.get(i)) {
        record::set(record, key, &mapped.to_string());
    }
}

fn move_point(record: &mut Record, x_key: &str, y_key: &str, t: &Transform) {
    let p = (
        record::get_coord(record, x_key),
        record::get_coord(record, y_key),
    );
    let (x, y) = t.point(p);
    record::set_coord(record, x_key, x);
    record::set_coord(record, y_key, y);
}

fn move_box(record: &mut Record, t: &Transform) {
    let a = t.point((
        record::get_coord(record, "Location.X"),
        record::get_coord(record, "Location.Y"),
    ));
    let b = t.point((
        record::get_coord(record, "Corner.X"),
        record::get_coord(record, "Corner.Y"),
    ));
    record::set_coord(record, "Location.X", a.0.min(b.0));
    record::set_coord(record, "Location.Y", a.1.min(b.1));
    record::set_coord(record, "Corner.X", a.0.max(b.0));
    record::set_coord(record, "Corner.Y", a.1.max(b.1));
}

fn swap_coords(record: &mut Record, a: &str, b: &str, t: &Transform) {
    if t.swaps_axes() {
        let (va, vb) = (record::get_coord(record, a), record::get_coord(record, b));
        record::set_coord(record, a, vb);
        record::set_coord(record, b, va);
    }
}

fn turn_sweep(record: &mut Record, t: &Transform) {
    let (s, e) = t.sweep(
        record::get_real(record, "StartAngle"),
        record::get_real(record, "EndAngle"),
    );
    record::set_angle(record, "StartAngle", s, false);
    record::set_angle(record, "EndAngle", e, true);
}

fn turn_orientation(record: &mut Record, t: &Transform) {
    let o = record::get_int(record, "Orientation").rem_euclid(4);
    record::set_int(record, "Orientation", (o + i64::from(t.quarter_turns)) % 4);
}

fn flip_mirror(record: &mut Record, t: &Transform) {
    if t.mirrored {
        let m = record::get_bool(record, "IsMirrored");
        record::set_bool(record, "IsMirrored", !m);
    }
}

/// A box, as (min x, min y, max x, max y) in raw units.
type Bounds = (Raw, Raw, Raw, Raw);

fn grow(bounds: &mut Option<Bounds>, (x, y): (Raw, Raw)) {
    *bounds = Some(match *bounds {
        None => (x, y, x, y),
        Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
    });
}

/// Grows `bounds` by the extent of a graphic record, in library units.
fn grow_by_record(bounds: &mut Option<Bounds>, r: &Record) {
    let at = |x: &str, y: &str| (record::get_coord(r, x), record::get_coord(r, y));
    match record::record_type(r) {
        // Line, rectangle, rounded rectangle, text frame, image.
        "13" | "14" | "10" | "28" | "30" => {
            grow(bounds, at("Location.X", "Location.Y"));
            grow(bounds, at("Corner.X", "Corner.Y"));
        }
        // Bezier, polyline, polygon.
        "5" | "6" | "7" => {
            for n in 1..=record::get_int(r, "LocationCount") {
                grow(bounds, at(&format!("X{n}"), &format!("Y{n}")));
            }
        }
        // Ellipse, pie, elliptical arc, arc: the whole circle, which is
        // never smaller than the drawn part.
        "8" | "9" | "11" | "12" => {
            let (cx, cy) = at("Location.X", "Location.Y");
            let rx = record::get_coord(r, "Radius");
            let ry = if record::has_coord(r, "SecondaryRadius") {
                record::get_coord(r, "SecondaryRadius")
            } else {
                rx
            };
            grow(bounds, (cx - rx, cy - ry));
            grow(bounds, (cx + rx, cy + ry));
        }
        _ => {}
    }
}

/// Lays the texts Altium positions itself out again around a turned or
/// mirrored part, as Altium does when it turns one: turned a quarter, they
/// stack beside the body on its right, in their library order from the
/// top; turned a half or mirrored, each keeps its place against the body.
/// Moving each text with the part instead runs a stack of texts into one
/// line (a quarter turn) or turns their order upside down.
///
/// `texts` holds each text's group index and library location; `body` is
/// the library extent of the placed part's graphics and pins.
fn lay_out_texts(group: &mut Group, texts: &[(usize, (Raw, Raw))], body: Bounds, t: &Transform) {
    if texts.is_empty() || (t.quarter_turns == 0 && !t.mirrored) {
        return;
    }
    let (a, b) = (t.point((body.0, body.1)), t.point((body.2, body.3)));
    let placed = (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1));
    let mut order: Vec<_> = texts.to_vec();
    // From the top, then from the left.
    order.sort_by_key(|&(_, (x, y))| (std::cmp::Reverse(y), x));
    let pitch = 10 * record::RAW_PER_UNIT;
    let gap = 5 * record::RAW_PER_UNIT;
    let count = Raw::try_from(order.len()).unwrap_or(1);
    let middle = Raw::midpoint(placed.1, placed.3);
    // The first baseline, so that the stack is centred on the body.
    let top = middle + count * pitch / 2 - pitch;
    for (n, &(index, (x, y))) in order.iter().enumerate() {
        let at = if t.swaps_axes() {
            let n = Raw::try_from(n).unwrap_or(0);
            (placed.2 + gap, top - n * pitch)
        } else {
            (placed.0 + (x - body.0), placed.1 + (y - body.1))
        };
        let r = &mut group.records[index].0;
        record::set_coord(r, "Location.X", at.0);
        record::set_coord(r, "Location.Y", at.1);
    }
}

/// Moves one of a symbol's text records onto the sheet.
///
/// # Errors
///
/// A record of a kind this writer cannot move, on a turned or mirrored
/// placement: it would be left where the library has it.
fn move_record(record: &mut Record, t: &Transform, fonts: &FontMap) -> Result<(), String> {
    let kind = record::record_type(record).to_string();
    match kind.as_str() {
        // Label, IEEE symbol.
        "4" | "3" => {
            move_point(record, "Location.X", "Location.Y", t);
            turn_orientation(record, t);
            flip_mirror(record, t);
            map_font(record, "FontID", fonts);
        }
        // Bezier, polyline, polygon.
        "5" | "6" | "7" => {
            let count = record::get_int(record, "LocationCount");
            for n in 1..=count {
                move_point(record, &format!("X{n}"), &format!("Y{n}"), t);
            }
        }
        // Ellipse.
        "8" => {
            move_point(record, "Location.X", "Location.Y", t);
            swap_coords(record, "Radius", "SecondaryRadius", t);
        }
        // Pie, arc.
        "9" | "12" => {
            move_point(record, "Location.X", "Location.Y", t);
            turn_sweep(record, t);
        }
        // Rounded rectangle.
        "10" => {
            move_box(record, t);
            swap_coords(record, "CornerXRadius", "CornerYRadius", t);
        }
        // Elliptical arc.
        "11" => {
            move_point(record, "Location.X", "Location.Y", t);
            turn_sweep(record, t);
            swap_coords(record, "Radius", "SecondaryRadius", t);
        }
        // Line.
        "13" => {
            move_point(record, "Location.X", "Location.Y", t);
            move_point(record, "Corner.X", "Corner.Y", t);
        }
        // Rectangle, text frame, image.
        "14" | "28" | "30" => {
            move_box(record, t);
            map_font(record, "FontID", fonts);
        }
        // Designator, parameter. Altium keeps the text it positions itself
        // (visible, not NotAutoPosition) level; any other turns with the part.
        "34" | "41" => {
            move_point(record, "Location.X", "Location.Y", t);
            let auto = !record::get_bool(record, "NotAutoPosition")
                && !record::get_bool(record, "IsHidden");
            if !auto {
                turn_orientation(record, t);
            }
            flip_mirror(record, t);
            map_font(record, "FontID", fonts);
        }
        // Implementation list and its children: no geometry.
        "44" | "45" | "46" | "47" | "48" => {}
        other => {
            let identity = t.quarter_turns.is_multiple_of(4) && !t.mirrored;
            let positioned = record::has_coord(record, "Location.X")
                || record::has_coord(record, "Location.Y")
                || record::get(record, "LocationCount").is_some();
            if positioned && !identity {
                return Err(format!(
                    "the symbol has a record of type {other}, which cannot be turned or mirrored yet"
                ));
            }
            if positioned {
                move_point(record, "Location.X", "Location.Y", t);
            }
        }
    }
    Ok(())
}

fn renew_unique_id(record: &mut Record) {
    if record::get(record, "UniqueID").is_some() {
        record::set(record, "UniqueID", &crate::util::generate_unique_id());
    }
}

fn is_named(record: &Record, name: &str) -> bool {
    record::get(record, "Name").is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// The component record (`RECORD=1`) of a placed symbol, from its library
/// header: every field the library has, with the placement's own.
fn component_record(mut header: Record, symbol: &Symbol, placement: &Placement) -> Record {
    record::remove(&mut header, "IndexInSheet");
    record::set_coord(&mut header, "Location.X", placement.location.0);
    record::set_coord(&mut header, "Location.Y", placement.location.1);
    record::set_int(
        &mut header,
        "DisplayMode",
        i64::from(placement.display_mode),
    );
    record::set_bool(&mut header, "IsMirrored", placement.mirrored);
    record::set_int(
        &mut header,
        "Orientation",
        i64::from(placement.quarter_turns % 4),
    );
    record::set(&mut header, "CurrentPartId", &placement.part.to_string());
    record::set(&mut header, "LibraryPath", "*");
    let source = if placement.source_library.is_empty() {
        "*"
    } else {
        placement.source_library.as_str()
    };
    record::set_text(&mut header, "SourceLibraryName", source);
    record::set(&mut header, "TargetFileName", "*");
    record::set(&mut header, "UniqueID", &crate::util::generate_unique_id());
    if record::get(&header, "DesignItemId").is_none() {
        record::set_text(&mut header, "DesignItemId", &symbol.name);
    }
    if record::get(&header, "AllPinCount").is_none() {
        record::set_int(
            &mut header,
            "AllPinCount",
            i64::try_from(symbol.pins.len()).unwrap_or(0),
        );
    }
    header
}

/// Places `symbol` as `placement` says.
///
/// Returns the component's records and the pins of the part and display
/// mode it shows, on the sheet.
///
/// # Errors
///
/// A part or display mode the symbol does not have, a quarter-turn count
/// over 3, or a record this writer cannot move.
#[allow(clippy::too_many_lines)]
pub fn place(
    symbol: &Symbol,
    fonts: &FontMap,
    placement: &Placement,
) -> AltiumResult<(Group, Vec<PlacedPin>)> {
    let invalid = |message: String| AltiumError::InvalidParameter {
        name: symbol.name.clone(),
        message,
    };
    if placement.quarter_turns > 3 {
        return Err(invalid("rotation must be 0, 90, 180 or 270".to_string()));
    }
    let parts = symbol.part_count.max(1);
    if placement.part < 1 || placement.part > parts {
        return Err(invalid(format!(
            "part {} does not exist: the symbol has {parts} part(s)",
            placement.part
        )));
    }
    let modes = symbol.display_mode_count.max(1);
    if placement.display_mode >= modes {
        return Err(invalid(format!(
            "display mode {} does not exist: the symbol has {modes}",
            placement.display_mode
        )));
    }

    let t = Transform {
        origin: placement.location,
        quarter_turns: placement.quarter_turns,
        mirrored: placement.mirrored,
    };
    let data = crate::altium::schlib::writer::encode_data_stream(symbol)?;
    let records = stream_records(&data)?;
    let mut pins = symbol
        .write_sequence()
        .into_iter()
        .filter(|(kind, _)| *kind == SchPrimitiveKind::Pin)
        .map(|(_, index)| index);

    let mut group = Group::default();
    // Where each record of the library stream went in the group (None:
    // left out).
    let mut moved_to: Vec<Option<usize>> = Vec::with_capacity(records.len());
    let mut applied = vec![false; placement.parameters.len()];
    let mut has_designator = false;
    let part = i32::try_from(placement.part).unwrap_or(1);
    let mode = i32::try_from(placement.display_mode).unwrap_or(0);
    // The placed part's extent in library units, and the texts Altium
    // positions itself, for lay_out_texts.
    let mut body: Option<Bounds> = None;
    for pin in symbol
        .pins
        .iter()
        .filter(|pin| pin.owner_part_id <= 0 || pin.owner_part_id == part)
        .filter(|pin| pin.owner_part_display_mode == mode)
    {
        let library = place_pin(pin, &Transform::default());
        grow(&mut body, library.body_end);
        grow(&mut body, library.tip);
    }
    let mut auto_texts: Vec<(usize, (Raw, Raw))> = Vec::new();

    for (index, stored) in records.into_iter().enumerate() {
        if index == 0 {
            let Ok(header) = stored else {
                return Err(invalid(
                    "the symbol's first record is not its header".to_string(),
                ));
            };
            group
                .records
                .push((component_record(header, symbol, placement), None));
            moved_to.push(Some(0));
            continue;
        }
        let Ok(mut r) = stored else {
            let Some(pin_index) = pins.next() else {
                return Err(invalid(
                    "the symbol has more pin records than pins".to_string(),
                ));
            };
            let pin = &symbol.pins[pin_index];
            let pin_id = crate::util::generate_unique_id();
            let at = group.records.len();
            group.records.push((pin_record(pin, &t, &pin_id), Some(0)));
            group.records.push((
                pin_unique_id_parameter(t.point(pin_raw(pin).0), &pin_id),
                Some(at),
            ));
            moved_to.push(Some(at));
            continue;
        };

        // The owner, as a position in the library stream (0: the header).
        let owner = usize::try_from(record::get_int(&r, "OwnerIndex")).unwrap_or(0);
        record::remove(&mut r, "OwnerIndex");
        let Some(Some(owner)) = moved_to.get(owner).copied() else {
            moved_to.push(None);
            continue;
        };
        // A library pin's own PinUniqueId gives way to the placed pin's.
        if record::record_type(&r) == "41" && is_named(&r, "PinUniqueId") && owner != 0 {
            moved_to.push(None);
            continue;
        }
        // Altium keeps a placed part's description in the component
        // record (ComponentDescription) and drops a Description parameter
        // when it saves the sheet; leave it out, as Altium would.
        if record::record_type(&r) == "41" && is_named(&r, "Description") && owner == 0 {
            moved_to.push(None);
            continue;
        }
        let owner_part = record::get_int(&r, "OwnerPartId");
        let shown = (owner_part <= 0 || owner_part == i64::from(part))
            && record::get_int(&r, "OwnerPartDisplayMode") == i64::from(mode);
        if owner == 0 && shown {
            grow_by_record(&mut body, &r);
        }
        // A text whose place is given is left out of the layout.
        let text_name = match record::record_type(&r) {
            "34" => Some("Designator"),
            "41" => record::get(&r, "Name"),
            _ => None,
        };
        let positioned = text_name.is_some_and(|name| {
            placement
                .text_positions
                .iter()
                .any(|(given, _)| given.eq_ignore_ascii_case(name))
        });
        let auto_text = owner == 0
            && text_name.is_some()
            && !positioned
            && !record::get_bool(&r, "IsHidden")
            && !record::get_bool(&r, "NotAutoPosition");
        if auto_text {
            auto_texts.push((
                group.records.len(),
                (
                    record::get_coord(&r, "Location.X"),
                    record::get_coord(&r, "Location.Y"),
                ),
            ));
        }
        move_record(&mut r, &t, fonts).map_err(invalid)?;
        renew_unique_id(&mut r);

        match record::record_type(&r) {
            "34" => {
                has_designator = true;
                if let Some(designator) = &placement.designator {
                    record::set_text(&mut r, "Text", designator);
                }
            }
            "41" if owner == 0 => {
                if is_named(&r, "Comment") {
                    if let Some(comment) = &placement.comment {
                        record::set_text(&mut r, "Text", comment);
                    }
                }
                for (i, (name, value)) in placement.parameters.iter().enumerate() {
                    if is_named(&r, name) {
                        record::set_text(&mut r, "Text", value);
                        applied[i] = true;
                    }
                }
            }
            _ => {}
        }
        moved_to.push(Some(group.records.len()));
        group.records.push((r, Some(owner)));
    }

    if let Some(body) = body {
        lay_out_texts(&mut group, &auto_texts, body, &t);
    }

    // A description given sets the component's own.
    for (i, (name, value)) in placement.parameters.iter().enumerate() {
        if name.eq_ignore_ascii_case("Description") {
            record::set_text(&mut group.records[0].0, "ComponentDescription", value);
            applied[i] = true;
        }
    }

    // A designator for a symbol whose library has none.
    if !has_designator {
        if let Some(designator) = &placement.designator {
            let mut r = record::new_record("34");
            record::push(&mut r, "IndexInSheet", "-1");
            record::push(&mut r, "OwnerPartId", "-1");
            record::push_coord(&mut r, "Location.X", placement.location.0);
            record::push_coord(&mut r, "Location.Y", placement.location.1);
            record::push(&mut r, "Color", "8388608");
            record::push(&mut r, "FontID", "1");
            record::push_text(&mut r, "Text", designator);
            record::push(&mut r, "Name", "Designator");
            record::push(&mut r, "ReadOnlyState", "1");
            record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
            group.records.push((r, Some(0)));
        }
    }
    // Parameters the symbol lacks: added hidden, at the component's origin.
    let comment_missing = placement.comment.as_ref().filter(|_| {
        !group.records.iter().any(|(r, owner)| {
            *owner == Some(0) && record::record_type(r) == "41" && is_named(r, "Comment")
        })
    });
    let extra = placement
        .parameters
        .iter()
        .zip(&applied)
        .filter(|(_, done)| !**done)
        .map(|((name, value), _)| (name.as_str(), value.as_str(), true));
    let comment = comment_missing.map(|c| ("Comment", c.as_str(), false));
    for (name, value, hidden) in comment.into_iter().chain(extra) {
        let mut r = record::new_record("41");
        record::push(&mut r, "IndexInSheet", "-1");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", placement.location.0);
        record::push_coord(&mut r, "Location.Y", placement.location.1);
        record::push(&mut r, "FontID", "1");
        if hidden {
            record::push(&mut r, "IsHidden", "T");
        }
        record::push_text(&mut r, "Text", value);
        record::push_text(&mut r, "Name", name);
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        group.records.push((r, Some(0)));
    }

    // Texts at the places given.
    for (name, at) in &placement.text_positions {
        let found = group.records.iter_mut().find(|(r, owner)| {
            *owner == Some(0)
                && match record::record_type(r) {
                    "34" => name.eq_ignore_ascii_case("Designator"),
                    "41" => is_named(r, name),
                    _ => false,
                }
        });
        let Some((r, _)) = found else {
            return Err(invalid(format!(
                "no designator or parameter named '{name}' to position"
            )));
        };
        record::set_coord(r, "Location.X", at.0);
        record::set_coord(r, "Location.Y", at.1);
        record::remove(r, "IsHidden");
        record::set_bool(r, "NotAutoPosition", true);
    }

    let placed = symbol
        .pins
        .iter()
        .filter(|pin| pin.owner_part_id <= 0 || pin.owner_part_id == part)
        .filter(|pin| pin.owner_part_display_mode == mode)
        .map(|pin| place_pin(pin, &t))
        .collect();
    Ok((group, placed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const U: Raw = record::RAW_PER_UNIT;

    #[test]
    fn points_turn_then_mirror_then_move() {
        let p = (2 * U, U);
        let at = |q, m| {
            Transform {
                origin: (100 * U, 50 * U),
                quarter_turns: q,
                mirrored: m,
            }
            .point(p)
        };
        assert_eq!(at(0, false), (102 * U, 51 * U));
        assert_eq!(at(1, false), (99 * U, 52 * U));
        assert_eq!(at(2, false), (98 * U, 49 * U));
        assert_eq!(at(3, false), (101 * U, 48 * U));
        assert_eq!(at(0, true), (98 * U, 51 * U));
        assert_eq!(at(1, true), (101 * U, 52 * U));
    }

    #[test]
    fn directions_turn_and_mirror_like_altium() {
        let t = |q, m| Transform {
            origin: (0, 0),
            quarter_turns: q,
            mirrored: m,
        };
        // A pin pointing left (2) turned a quarter points down (3).
        assert_eq!(t(1, false).direction(2), 3);
        // Mirroring swaps left and right and keeps up and down.
        assert_eq!(t(0, true).direction(0), 2);
        assert_eq!(t(0, true).direction(1), 1);
        assert_eq!(t(1, true).direction(0), 1);
    }

    #[test]
    fn arcs_turn_and_reflect() {
        let t = |q, m| Transform {
            origin: (0, 0),
            quarter_turns: q,
            mirrored: m,
        };
        assert_eq!(t(1, false).sweep(0.0, 90.0), (90.0, 180.0));
        assert_eq!(t(3, false).sweep(90.0, 180.0), (0.0, 90.0));
        // Mirrored: the first quadrant becomes the second, still anticlockwise.
        assert_eq!(t(0, true).sweep(0.0, 90.0), (90.0, 180.0));
        // The second quadrant turned a quarter is the third; mirrored, the fourth.
        assert_eq!(t(1, true).sweep(90.0, 180.0), (270.0, 0.0));
        // A full circle stays one.
        assert_eq!(t(1, true).sweep(0.0, 360.0), (0.0, 360.0));
    }
}
