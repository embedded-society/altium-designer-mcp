//! `SchLib` reader: per-record parsers (the binary pin record and the
//! pipe-delimited text-record shapes).

#[allow(clippy::wildcard_imports)] // tightly-coupled reader split
use super::*;

/// The shortest binary pin record: every field present and every string
/// empty (`SCHLIB-FORMAT.md` §7.1).
pub(super) const MIN_BINARY_PIN_LEN: usize = 31;

/// A Pascal string of a binary pin record (`SCHLIB-FORMAT.md` §3.3): `u8`
/// length then that many bytes in the writing machine's ANSI code page,
/// decoded through the library's code page where the read detected one
/// (§7.3; raw UTF-8 bytes, as a script stores them, are kept as UTF-8).
/// `None` when the declared length overruns the record.
fn pin_string(data: &[u8], offset: usize) -> Option<(String, usize)> {
    let len = usize::from(*data.get(offset)?);
    let start = offset + 1;
    let end = start + len;
    let bytes = data.get(start..end)?;
    Some((
        crate::altium::decode_altium_text_in(bytes, crate::altium::current_ansi_encoding()),
        end,
    ))
}

/// Parses a binary pin record (`SCHLIB-FORMAT.md` §7.1).
///
/// Only the first byte is the record type (§7.2: some third-party writers
/// put other bytes in the remaining three). `None` for a damaged record — one
/// shorter than 31 bytes, whose type byte is not 2, or whose strings overrun
/// it (§7.2) — which the caller reports before it stops reading the stream.
pub(in crate::altium::schlib) fn parse_binary_pin(data: &[u8]) -> Option<Pin> {
    if data.len() < MIN_BINARY_PIN_LEN || data[0] != 2 {
        return None;
    }

    // record type (4 bytes): only the first byte is read (above)
    let mut offset = 4;

    // reserved byte
    offset += 1;

    // owner_part_id (2 bytes)
    let owner_part_id = read_i16(data, offset)?;
    offset += 2;

    // owner_part_display_mode (1 byte): the pin's own display mode (§7.1,
    // §9.3).
    let owner_part_display_mode = i32::from(*data.get(offset)?);
    offset += 1;

    // symbol flags (4 bytes: inner_edge, outer_edge, inside, outside)
    let symbol_inner_edge = PinSymbol::from_id(*data.get(offset)?);
    let symbol_outer_edge = PinSymbol::from_id(*data.get(offset + 1)?);
    let symbol_inside = PinSymbol::from_id(*data.get(offset + 2)?);
    let symbol_outside = PinSymbol::from_id(*data.get(offset + 3)?);
    offset += 4;

    // description: Pascal short string [length:1][string]
    let (description, next) = pin_string(data, offset)?;
    offset = next;

    // formal_type (1 byte): preserved on round-trip (Altium emits 1).
    let formal_type = *data.get(offset)?;
    offset += 1;

    // electrical_type (1 byte)
    let electrical_type = *data.get(offset)?;
    offset += 1;

    // flags (1 byte)
    let flags = *data.get(offset)?;
    offset += 1;

    let rotated = (flags & 0x01) != 0;
    let flipped = (flags & 0x02) != 0;
    let hidden = (flags & 0x04) != 0;
    let show_name = (flags & 0x08) != 0;
    let show_designator = (flags & 0x10) != 0;
    let is_not_accessible = (flags & 0x20) != 0;
    // Bit 0x40: graphically locked (§7.1). Bit 0x80 is never set by
    // Altium; a third-party file's is kept as read.
    let graphically_locked = (flags & 0x40) != 0;
    let unknown_conglomerate_bits = flags & 0x80;

    // length (2 bytes)
    let length = i32::from(read_i16(data, offset)?);
    offset += 2;

    // location X, Y (2 bytes each, signed)
    let x = i32::from(read_i16(data, offset)?);
    offset += 2;
    let y = i32::from(read_i16(data, offset)?);
    offset += 2;

    // colour (4 bytes)
    let colour = read_u32(data, offset)?;
    offset += 4;

    // name, designator, swap ids and default value: Pascal strings, every
    // one present (a record whose strings overrun it is damaged, §7.2).
    let (name, next) = pin_string(data, offset)?;
    offset = next;
    let (designator, next) = pin_string(data, offset)?;
    offset = next;
    let (swap_id_group, next) = pin_string(data, offset)?;
    offset = next;
    let (part_and_sequence, next) = pin_string(data, offset)?;
    offset = next;
    let (default_value, _) = pin_string(data, offset)?;

    let mut pin = Pin::new(
        name,
        designator,
        x,
        y,
        length,
        PinOrientation::from_flags(rotated, flipped),
    );
    pin.electrical_type = PinElectricalType::from_id(electrical_type);
    pin.hidden = hidden;
    pin.show_name = show_name;
    pin.show_designator = show_designator;
    pin.description = description;
    pin.owner_part_id = owner_part_id.into();
    pin.owner_part_display_mode = owner_part_display_mode;
    pin.colour = colour;
    pin.graphically_locked = graphically_locked;
    pin.unknown_conglomerate_bits = unknown_conglomerate_bits;
    pin.is_not_accessible = is_not_accessible;
    pin.symbol_inner_edge = symbol_inner_edge;
    pin.symbol_outer_edge = symbol_outer_edge;
    pin.symbol_inside = symbol_inside;
    pin.symbol_outside = symbol_outside;
    pin.formal_type = formal_type;
    pin.swap_id_group = swap_id_group;
    pin.part_and_sequence = part_and_sequence;
    pin.default_value = default_value;
    // The side-stream fields (`frac`, `symbol_line_width`, `name_text`, …)
    // are filled after the whole Data stream is read: they are keyed by pin
    // index (§8).
    Some(pin)
}

/// Parses a rectangle from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_rectangle(props: &HashMap<String, String>) -> Option<Rectangle> {
    let x1 = crate::altium::schlib::coord::read(props, "location.x");
    let y1 = crate::altium::schlib::coord::read(props, "location.y");
    let x2 = crate::altium::schlib::coord::read(props, "corner.x");
    let y2 = crate::altium::schlib::coord::read(props, "corner.y");

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let line_color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // Rectangles store their line style in LINESTYLEEXT (Altium omits LINESTYLE).
    let line_style = props
        .get("linestyleext")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    let transparent = props.get("transparent").is_some_and(|s| s == "T");

    Some(Rectangle {
        raw_params: Vec::new(),
        x1,
        y1,
        x2,
        y2,
        line_width,
        line_color,
        fill_color,
        line_style,
        filled: props.get("issolid").is_some_and(|s| s == "T"),
        transparent,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a line from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_line(props: &HashMap<String, String>) -> Option<Line> {
    // Each coordinate may carry a `…_Frac` companion (off-grid endpoints).
    let x1 = crate::altium::schlib::coord::read(props, "location.x");
    let y1 = crate::altium::schlib::coord::read(props, "location.y");
    let x2 = crate::altium::schlib::coord::read(props, "corner.x");
    let y2 = crate::altium::schlib::coord::read(props, "corner.y");

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    // A styled line carries BOTH LineStyle and LineStyleExt (the SHAPESTYLE
    // golden dashed line stores `LineStyle=1|LineStyleExt=1`); accept either
    // key so a record carrying only one still reads its style.
    let line_style = props
        .get("linestyle")
        .or_else(|| props.get("linestyleext"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // Altium omits IsNotAccesible when false (accessible), so absent => false — matching
    // parse_arc and AltiumSharp. A fresh line defaults true (struct), so it still emits =T.
    let is_not_accessible = props.get("isnotaccesible").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Line {
        raw_params: Vec::new(),
        x1,
        y1,
        x2,
        y2,
        line_width,
        color,
        line_style,
        is_not_accessible,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a parameter from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (a nameless text is kept); Option kept for uniform parser dispatch
pub(super) fn parse_parameter(props: &HashMap<String, String>) -> Option<Parameter> {
    // Altium keeps a text with no name too (a hidden `*`): its record has no
    // `Name` key, and it is kept under the empty name.
    let name = read_utf8_text_field(props, "name").unwrap_or_default();
    let value = read_utf8_text_field(props, "text").unwrap_or_default();

    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");
    let font_id = props
        .get("fontid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    // Altium omits Color when 0 (the golden's user parameters carry no key), so
    // absent reads as 0 — matching every other shape parser and AltiumSharp's
    // TryGetInt. Fabricating a 0x800000 default would re-emit a spurious
    // `Color=8388608` on read-modify-write.
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let hidden = props.get("ishidden").is_some_and(|s| s == "T");
    let read_only_state = props
        .get("readonlystate")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let param_type = props
        .get("paramtype")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let orientation = props
        .get("orientation")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // The golden's user parameters carry `Justification=8`/`=4`; absent => 0
    // (bottom-left). Dropping it on read is silent data loss.
    let justification = props
        .get("justification")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let show_name = props.get("showname").is_some_and(|s| s == "T");
    let hide_name = props.get("hidename").is_some_and(|s| s == "T");
    let is_mirrored = props.get("ismirrored").is_some_and(|s| s == "T");
    let description = read_utf8_text_field(props, "description").unwrap_or_default();
    let is_configurable = props.get("isconfigurable").is_some_and(|s| s == "T");
    // Inverted on the wire: Altium writes NotAutoPosition=T only when the user turns
    // auto-positioning OFF, and omits the key entirely while it is on.
    let auto_position = props.get("notautoposition").is_none_or(|v| v != "T");
    let is_rule = props.get("isrule").is_some_and(|s| s == "T");
    let is_system_parameter = props.get("issystemparameter").is_some_and(|s| s == "T");
    let text_horz_anchor = props
        .get("texthorzanchor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let text_vert_anchor = props
        .get("textvertanchor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Parameter {
        raw_params: Vec::new(),
        name,
        value,
        x,
        y,
        font_id,
        color,
        hidden,
        read_only_state,
        param_type,
        orientation,
        justification,
        show_name,
        hide_name,
        is_mirrored,
        description,
        is_configurable,
        auto_position,
        is_rule,
        is_system_parameter,
        text_horz_anchor,
        text_vert_anchor,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// The vertices at the origin a polyline or polygon may hold beyond its keys.
/// Altium writes no `X{n}`/`Y{n}` key for a zero coordinate, so only a vertex
/// off the origin is sure to carry one, and a real outline passes through the
/// origin a few times at most.
const ORIGIN_VERTICES: usize = 16;

/// Reads a polyline's or polygon's `LocationCount` vertices, each from its
/// `X{n}`/`Y{n}` keys with an absent one at zero.
///
/// `None` for fewer than `min`, and for more than the record can describe:
/// one per key, plus [`ORIGIN_VERTICES`]. The count is file-derived and sizes
/// the list, so a count past that would claim memory out of all proportion to
/// the file — record after record, enough to abort the process — and the
/// record is skipped instead.
pub(super) fn read_vertices(
    props: &HashMap<String, String>,
    min: usize,
    shape: &str,
) -> Option<Vec<(f64, f64)>> {
    let base: usize = props.get("locationcount")?.parse().ok()?;
    let extra: usize = match props.get("extralocationcount") {
        Some(n) if base == super::super::PATH_LIMIT => n.parse().ok()?,
        Some(_) => return None,
        None => 0,
    };
    let location_count = base.checked_add(extra)?;
    if location_count < min {
        return None;
    }
    let most = props.len() + ORIGIN_VERTICES;
    if location_count > most {
        tracing::warn!(
            "{shape} LocationCount {location_count} exceeds the {most} vertices its record can describe, record skipped"
        );
        return None;
    }
    Some(
        (1..=location_count)
            .map(|i| {
                let prefix = if i > base { "e" } else { "" };
                (
                    crate::altium::schlib::coord::read(props, &format!("{prefix}x{i}")),
                    crate::altium::schlib::coord::read(props, &format!("{prefix}y{i}")),
                )
            })
            .collect(),
    )
}

/// Parses a polyline from properties.
pub(super) fn parse_polyline(props: &HashMap<String, String>) -> Option<Polyline> {
    let points = read_vertices(props, 2, "Polyline")?;

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    // A styled polyline may carry both LineStyle and its trailing LineStyleExt
    // companion (mirroring styled lines); accept either key.
    let line_style = props
        .get("linestyle")
        .or_else(|| props.get("linestyleext"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let start_line_shape = props
        .get("startlineshape")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let end_line_shape = props
        .get("endlineshape")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let line_shape_size = props
        .get("lineshapesize")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    // Altium omits IsNotAccesible when false, so absent => false — matching the
    // other shapes. A fresh polyline defaults true (struct), so it still emits =T.
    let is_not_accessible = props.get("isnotaccesible").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Polyline {
        raw_params: Vec::new(),
        points,
        line_width,
        color,
        line_style,
        start_line_shape,
        end_line_shape,
        line_shape_size,
        transparent,
        is_not_accessible,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a polygon from properties.
pub(super) fn parse_polygon(props: &HashMap<String, String>) -> Option<Polygon> {
    let points = read_vertices(props, 3, "Polygon")?;

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let line_color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let line_style = props
        .get("linestyle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let filled = props.get("issolid").is_some_and(|s| s == "T");
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    let is_not_accessible = props.get("isnotaccesible").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Polygon {
        raw_params: Vec::new(),
        points,
        line_width,
        line_color,
        fill_color,
        line_style,
        filled,
        transparent,
        is_not_accessible,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses an ellipse from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_ellipse(props: &HashMap<String, String>) -> Option<Ellipse> {
    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");
    let radius_x = crate::altium::schlib::coord::read(props, "radius");
    // RECORD=8 omits zero coordinate parts. A missing Y radius is flat (#636),
    // and a sub-unit radius can have just a SecondaryRadius_Frac field.
    let radius_y = crate::altium::schlib::coord::read(props, "secondaryradius");

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let line_color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let filled = props.get("issolid").is_some_and(|s| s == "T");
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    // Altium omits IsNotAccesible when false, so absent => false — matching the
    // other shapes. A fresh ellipse defaults true (struct), so it still emits =T.
    let is_not_accessible = props.get("isnotaccesible").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Ellipse {
        raw_params: Vec::new(),
        x,
        y,
        radius_x,
        radius_y,
        line_width,
        line_color,
        fill_color,
        filled,
        transparent,
        is_not_accessible,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses an arc from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_arc(props: &HashMap<String, String>) -> Option<Arc> {
    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");
    let radius = crate::altium::schlib::coord::read(props, "radius");

    let start_angle = props
        .get("startangle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let end_angle = props
        .get("endangle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(360.0);

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Arc {
        raw_params: Vec::new(),
        x,
        y,
        radius,
        is_not_accessible: props.get("isnotaccesible").is_some_and(|s| s == "T"),
        start_angle,
        end_angle,
        line_width,
        color,
        fill_color,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a pie (filled circular sector, `RECORD=9`) from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_pie(props: &HashMap<String, String>) -> Option<Pie> {
    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");
    let radius = crate::altium::schlib::coord::read(props, "radius");

    let start_angle = props
        .get("startangle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let end_angle = props
        .get("endangle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(360.0);

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let line_color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let filled = props.get("issolid").is_some_and(|s| s == "T");
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Pie {
        raw_params: Vec::new(),
        x,
        y,
        radius,
        is_not_accessible: props.get("isnotaccesible").is_some_and(|s| s == "T"),
        start_angle,
        end_angle,
        line_width,
        line_color,
        fill_color,
        filled,
        transparent,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses an image (embedded/linked picture, `RECORD=30`) from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_image(props: &HashMap<String, String>) -> Option<Image> {
    let x1 = crate::altium::schlib::coord::read(props, "location.x");
    let y1 = crate::altium::schlib::coord::read(props, "location.y");
    let x2 = crate::altium::schlib::coord::read(props, "corner.x");
    let y2 = crate::altium::schlib::coord::read(props, "corner.y");

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let line_color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let line_style = props
        .get("linestyle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let filled = props.get("issolid").is_some_and(|s| s == "T");
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    let show_border = props.get("showborder").is_some_and(|s| s == "T");
    let keep_aspect = props.get("keepaspect").is_some_and(|s| s == "T");
    let embed_image = props.get("embedimage").is_some_and(|s| s == "T");
    let file_name = read_utf8_text_field(props, "filename").unwrap_or_default();
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Image {
        raw_params: Vec::new(),
        x1,
        y1,
        x2,
        y2,
        is_not_accessible: props.get("isnotaccesible").is_some_and(|s| s == "T"),
        line_width,
        line_color,
        line_style,
        fill_color,
        filled,
        transparent,
        show_border,
        keep_aspect,
        embed_image,
        file_name,
        // Filled in after all symbols are parsed, from the library-level
        // `/Storage` stream (entries match embedded images in global order).
        image_data: None,
        image_compressed: None,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a text frame (bordered multi-line text box, `RECORD=28`) from
/// properties. Every omit-when-default key defaults back to the value the
/// writer omits it for (0 / false), so a read-write cycle is byte-identical.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_text_frame(props: &HashMap<String, String>) -> Option<TextFrame> {
    let x1 = crate::altium::schlib::coord::read(props, "location.x");
    let y1 = crate::altium::schlib::coord::read(props, "location.y");
    let x2 = crate::altium::schlib::coord::read(props, "corner.x");
    let y2 = crate::altium::schlib::coord::read(props, "corner.y");
    let text_margin = crate::altium::schlib::coord::read(props, "textmargin");

    // Multi-line content; honours the `%UTF8%Text` convention like Label/Text.
    let text = read_utf8_text_field(props, "text").unwrap_or_default();

    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let area_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let text_color = props
        .get("textcolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let line_style = props
        .get("linestyle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let font_id = props
        .get("fontid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let orientation = props
        .get("orientation")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let alignment = props
        .get("alignment")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    let is_solid = props.get("issolid").is_some_and(|s| s == "T");
    let show_border = props.get("showborder").is_some_and(|s| s == "T");
    let word_wrap = props.get("wordwrap").is_some_and(|s| s == "T");
    let clip_to_rect = props.get("cliptorect").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(TextFrame {
        raw_params: Vec::new(),
        x1,
        y1,
        x2,
        y2,
        text,
        color,
        area_color,
        text_color,
        text_margin,
        line_width,
        line_style,
        transparent,
        font_id,
        orientation,
        alignment,
        is_solid,
        show_border,
        word_wrap,
        clip_to_rect,
        is_not_accessible: props.get("isnotaccesible").is_some_and(|s| s == "T"),
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a Bezier curve from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_bezier(props: &HashMap<String, String>) -> Option<Bezier> {
    // Bezier curves have 4 control points: X1,Y1 through X4,Y4
    let x1 = crate::altium::schlib::coord::read(props, "x1");
    let y1 = crate::altium::schlib::coord::read(props, "y1");
    let x2 = crate::altium::schlib::coord::read(props, "x2");
    let y2 = crate::altium::schlib::coord::read(props, "y2");
    let x3 = crate::altium::schlib::coord::read(props, "x3");
    let y3 = crate::altium::schlib::coord::read(props, "y3");
    let x4 = crate::altium::schlib::coord::read(props, "x4");
    let y4 = crate::altium::schlib::coord::read(props, "y4");
    // Any point past the fourth the record counts. A point at the origin has
    // no keys (Altium omits a zero coordinate), so the count is held to what
    // the record's fields can describe, as `read_vertices` holds a polygon's,
    // rather than to the keys present: a crafted LocationCount cannot size
    // the list, and a curve past the bound keeps its four control points.
    let count = props
        .get("locationcount")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(4);
    let most = props.len() + ORIGIN_VERTICES;
    let count = if count > most {
        tracing::warn!(
            "Bezier LocationCount {count} exceeds the {most} points its record can describe, points past the fourth skipped"
        );
        4
    } else {
        count
    };
    let extra_points: Vec<(f64, f64)> = (5..=count)
        .map(|i| {
            (
                crate::altium::schlib::coord::read(props, &format!("x{i}")),
                crate::altium::schlib::coord::read(props, &format!("y{i}")),
            )
        })
        .collect();

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    // Altium omits IsNotAccesible when false (accessible), so absent => false — matching
    // parse_arc and AltiumSharp. A fresh bezier defaults true (struct), so it still emits =T.
    let is_not_accessible = props.get("isnotaccesible").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Bezier {
        raw_params: Vec::new(),
        x1,
        y1,
        x2,
        y2,
        x3,
        y3,
        x4,
        y4,
        extra_points,
        line_width,
        color,
        is_not_accessible,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a rounded rectangle from properties.
#[allow(clippy::similar_names)]
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_round_rect(props: &HashMap<String, String>) -> Option<RoundRect> {
    let x1 = crate::altium::schlib::coord::read(props, "location.x");
    let y1 = crate::altium::schlib::coord::read(props, "location.y");
    let x2 = crate::altium::schlib::coord::read(props, "corner.x");
    let y2 = crate::altium::schlib::coord::read(props, "corner.y");

    let corner_x_radius = crate::altium::schlib::coord::read(props, "cornerxradius");
    let corner_y_radius = crate::altium::schlib::coord::read(props, "corneryradius");

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let line_color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let line_style = props
        .get("linestyle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let filled = props.get("issolid").is_some_and(|s| s == "T");
    let transparent = props.get("transparent").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(RoundRect {
        raw_params: Vec::new(),
        x1,
        y1,
        x2,
        y2,
        corner_x_radius,
        corner_y_radius,
        line_width,
        line_color,
        fill_color,
        line_style,
        filled,
        transparent,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses an elliptical arc from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_elliptical_arc(props: &HashMap<String, String>) -> Option<EllipticalArc> {
    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");

    // Primary radius with optional fractional part (`Radius` + `Radius_Frac`).
    let radius = crate::altium::schlib::coord::read(props, "radius");

    // AD24 omits both halves of a zero radius and reads it back as zero.
    // Equal radii are explicit (extended/symbols.SchLib).
    let secondary_radius = crate::altium::schlib::coord::read(props, "secondaryradius");

    let start_angle = props
        .get("startangle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let end_angle = props
        .get("endangle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(360.0);

    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let fill_color = props
        .get("areacolor")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(EllipticalArc {
        raw_params: Vec::new(),
        x,
        y,
        radius,
        secondary_radius,
        start_angle,
        end_angle,
        line_width,
        color,
        fill_color,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses a label from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all coords default); Option kept for uniform parser dispatch
pub(super) fn parse_label(props: &HashMap<String, String>) -> Option<Label> {
    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");
    let text = read_utf8_text_field(props, "text").unwrap_or_default();

    let font_id = props
        .get("fontid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let rotation = props
        .get("orientation")
        .and_then(|s| s.parse::<i32>().ok())
        .map_or(0.0, |o| f64::from(o) * 90.0);
    let justification = props
        .get("justification")
        .and_then(|s| s.parse::<u8>().ok())
        .map_or(TextJustification::BottomLeft, justification_from_id);
    let is_mirrored = props.get("ismirrored").is_some_and(|s| s == "T");
    let is_hidden = props.get("ishidden").is_some_and(|s| s == "T");
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(Label {
        raw_params: Vec::new(),
        x,
        y,
        text,
        font_id,
        color,
        justification,
        rotation,
        is_mirrored,
        is_hidden,
        owner_part_id,
        display_flags: read_display_flags(props),
        unique_id: props.get("uniqueid").cloned(),
    })
}

/// Parses an IEEE symbol (RECORD=3) from properties.
#[allow(clippy::unnecessary_wraps)] // infallible (all fields default); Option kept for uniform parser dispatch
pub(super) fn parse_ieee_symbol(props: &HashMap<String, String>) -> Option<IeeeSymbol> {
    let x = crate::altium::schlib::coord::read(props, "location.x");
    let y = crate::altium::schlib::coord::read(props, "location.y");
    let symbol = props
        .get("symbol")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let scale_factor = if props.contains_key("scalefactor") {
        crate::altium::schlib::coord::read(props, "scalefactor")
    } else {
        10.0
    };
    let rotation = props
        .get("orientation")
        .and_then(|s| s.parse::<i32>().ok())
        .map_or(0.0, |o| f64::from(o) * 90.0);
    let is_mirrored = props.get("mirror").is_some_and(|s| s == "T");
    let line_width = props
        .get("linewidth")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let color = props.get("color").and_then(|s| s.parse().ok()).unwrap_or(0);
    let owner_part_id = props
        .get("ownerpartid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    Some(IeeeSymbol {
        raw_params: Vec::new(),
        x,
        y,
        symbol,
        scale_factor,
        rotation,
        is_mirrored,
        line_width,
        color,
        owner_part_id,
        display_flags: read_display_flags(props),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_or_overrunning_pin_record_is_damaged() {
        // `SCHLIB-FORMAT.md` §7.2: a pin record shorter than 31 bytes, or
        // whose strings overrun it, is damaged.
        use crate::altium::schlib::writer::write_binary_pin;

        let mut pin = Pin::new("CLK", "AB12", 0, 0, 10, PinOrientation::Right);
        pin.description = "Clock input".into();
        pin.swap_id_group = "ABC".into();
        let mut data = Vec::new();
        write_binary_pin(&mut data, &pin).unwrap();
        let body = &data[4..];
        assert!(body.len() >= MIN_BINARY_PIN_LEN);
        for end in 0..body.len() {
            assert!(parse_binary_pin(&body[..end]).is_none(), "cut at {end}");
        }
        assert!(parse_binary_pin(body).is_some());
        // A minimal record of exactly 31 bytes (all strings empty) is whole.
        let mut bare = Pin::new("", "", 0, 0, 10, PinOrientation::Right);
        bare.part_and_sequence = String::new();
        let mut data = Vec::new();
        write_binary_pin(&mut data, &bare).unwrap();
        assert_eq!(data.len() - 4, MIN_BINARY_PIN_LEN);
        assert!(parse_binary_pin(&data[4..]).is_some());
    }

    #[test]
    fn only_the_first_byte_is_the_pin_record_type() {
        // `SCHLIB-FORMAT.md` §7.2: some writers put `02 30 14 00` there.
        use crate::altium::schlib::writer::write_binary_pin;

        let pin = Pin::new("CLK", "7", 0, 0, 10, PinOrientation::Right);
        let mut data = Vec::new();
        write_binary_pin(&mut data, &pin).unwrap();
        let mut body = data[4..].to_vec();
        body[1..4].copy_from_slice(&[0x30, 0x14, 0x00]);
        assert_eq!(parse_binary_pin(&body).unwrap().designator, "7");
        body[0] = 3;
        assert!(parse_binary_pin(&body).is_none());
    }

    #[test]
    fn pin_tail_round_trips_non_default_values() {
        use crate::altium::schlib::primitives::{Pin, PinOrientation};
        use crate::altium::schlib::writer::write_binary_pin;

        let mut pin = Pin::new("VCC", "1", 10, -20, 100, PinOrientation::Right);
        pin.formal_type = 7;
        pin.swap_id_group = "GRP".to_string();
        pin.part_and_sequence = "A|&|B".to_string();
        pin.default_value = "5V".to_string();
        pin.owner_part_display_mode = 3;

        let mut data = Vec::new();
        write_binary_pin(&mut data, &pin).unwrap();

        // Strip the [u24 length LE][u8 flags] frame written by write_record_frame.
        let body = &data[4..];
        let parsed = parse_binary_pin(body).unwrap();

        assert_eq!(parsed.formal_type, 7);
        assert_eq!(parsed.swap_id_group, "GRP");
        assert_eq!(parsed.part_and_sequence, "A|&|B");
        assert_eq!(parsed.default_value, "5V");
        assert_eq!(
            parsed.owner_part_display_mode, 3,
            "OwnerPartDisplayMode byte (offset 7) must round-trip"
        );
    }

    #[test]
    fn pin_owner_part_display_mode_default_byte_is_zero() {
        // Byte-identity: a from-scratch pin must leave the OwnerPartDisplayMode
        // byte at 0x00 (the value every golden pin carries). The record layout is
        // [len:3][flag:1] frame, then payload: i32 rectype(2), u8 unknown,
        // i16 owner_part_id, then this byte at payload offset 7 => data offset 11.
        use crate::altium::schlib::primitives::Pin;
        use crate::altium::schlib::writer::write_binary_pin;
        let pin = Pin::new("VCC", "1", 0, 0, 100, PinOrientation::Right);
        let mut data = Vec::new();
        write_binary_pin(&mut data, &pin).unwrap();
        assert_eq!(
            data[4 + 7],
            0x00,
            "default pin OwnerPartDisplayMode byte must be 0x00 (byte-identical to Altium)"
        );
    }

    #[test]
    fn display_flags_round_trip_through_text_record() {
        // A rectangle carrying all four non-default flags survives a
        // parse of an Altium-style record; absent keys default to false/0.
        let rect = parse_rectangle(&parse_properties(
            "|RECORD=14|Location.X=-5|Location.Y=-5|Corner.X=5|Corner.Y=5|LineWidth=1\
             |GraphicallyLocked=T|Disabled=T|Dimmed=T|OwnerPartDisplayMode=1",
        ))
        .unwrap();
        assert!(rect.display_flags.graphically_locked);
        assert!(rect.display_flags.disabled);
        assert!(rect.display_flags.dimmed);
        assert_eq!(rect.display_flags.owner_part_display_mode, 1);

        // A record omitting them reads all defaults.
        let plain = parse_rectangle(&parse_properties(
            "|RECORD=14|Location.X=-5|Location.Y=-5|Corner.X=5|Corner.Y=5|LineWidth=1",
        ))
        .unwrap();
        assert_eq!(plain.display_flags, ShapeDisplayFlags::default());
    }

    #[test]
    fn test_parse_rectangle() {
        let props = parse_properties(
            "|RECORD=14|Location.X=-10|Location.Y=-4|Corner.X=10|Corner.Y=4|LineWidth=1|",
        );
        let rect = parse_rectangle(&props).unwrap();
        assert_eq!(
            (rect.x1, rect.y1, rect.x2, rect.y2),
            (-10.0, -4.0, 10.0, 4.0)
        );
    }

    #[test]
    fn test_parse_shapes_with_omitted_zero_coords_not_dropped() {
        // Altium omits zero-valued coordinates, so a shape sitting on a zero
        // axis arrives with the key missing. The old `?` reader dropped it; we
        // must instead default the missing coordinate to 0.
        let rect = parse_rectangle(&parse_properties(
            "|RECORD=14|Corner.X=10|Corner.Y=4|", // Location.X / Location.Y omitted (== 0)
        ))
        .expect("rectangle with omitted zero Location must not be dropped");
        assert_eq!((rect.x1, rect.y1, rect.x2, rect.y2), (0.0, 0.0, 10.0, 4.0));

        let arc = parse_arc(&parse_properties(
            "|RECORD=12|Radius=20|StartAngle=0|EndAngle=90|", // Location.X / Location.Y omitted
        ))
        .expect("arc with omitted zero Location must not be dropped");
        assert_eq!((arc.x, arc.y, arc.radius), (0.0, 0.0, 20.0));
    }

    #[test]
    fn test_parse_fill_polarity_matches_altium() {
        // Altium emits IsSolid only when filled; absent means unfilled.
        let unfilled = parse_rectangle(&parse_properties(
            "|RECORD=14|Location.X=-1|Location.Y=-1|Corner.X=1|Corner.Y=1|",
        ))
        .unwrap();
        assert!(!unfilled.filled, "absent IsSolid must read as unfilled");

        let filled = parse_rectangle(&parse_properties(
            "|RECORD=14|Location.X=-1|Location.Y=-1|Corner.X=1|Corner.Y=1|IsSolid=T|",
        ))
        .unwrap();
        assert!(filled.filled, "IsSolid=T must read as filled");
    }

    #[test]
    fn line_style_accepts_either_key() {
        // A golden dashed line carries BOTH `LineStyle=1|LineStyleExt=1`; a
        // record carrying only one of the two must still read its style.
        let both = parse_line(&parse_properties(
            "|RECORD=13|Corner.X=10|LineWidth=1|LineStyle=1|LineStyleExt=1|",
        ))
        .unwrap();
        assert_eq!(both.line_style, 1, "both keys read the style");

        let ext_only = parse_line(&parse_properties(
            "|RECORD=13|Corner.X=10|LineWidth=1|LineStyleExt=2|",
        ))
        .unwrap();
        assert_eq!(ext_only.line_style, 2, "LineStyleExt alone reads the style");
    }

    #[test]
    fn parameter_justification_reads_and_defaults() {
        // Golden JUSTIFY: `Justification=8` on Value, `=4` on Tol, both read
        // rather than dropped; absent defaults to 0.
        let p = parse_parameter(&parse_properties(
            "|RECORD=41|Justification=8|FontID=1|Text=1k|Name=Value|",
        ))
        .unwrap();
        assert_eq!(p.justification, 8);
        let p = parse_parameter(&parse_properties("|RECORD=41|FontID=1|Name=Value|")).unwrap();
        assert_eq!(p.justification, 0, "absent Justification reads 0");
    }

    #[test]
    fn test_parameter_uniqueid_preserved() {
        let p = parse_parameter(&parse_properties(
            "|RECORD=41|Name=Value|Text=10k|UniqueID=ABCD1234|",
        ))
        .unwrap();
        assert_eq!(p.unique_id.as_deref(), Some("ABCD1234"));
        assert_eq!(p.name, "Value");
        assert_eq!(p.value, "10k");
    }

    #[test]
    fn test_arc_is_not_accessible_parsed() {
        let tagged = parse_arc(&parse_properties(
            "|RECORD=12|Location.X=5|Location.Y=5|Radius=10|IsNotAccesible=T|",
        ))
        .unwrap();
        assert!(
            tagged.is_not_accessible,
            "IsNotAccesible=T must parse as true"
        );

        let untagged = parse_arc(&parse_properties(
            "|RECORD=12|Location.X=5|Location.Y=5|Radius=10|",
        ))
        .unwrap();
        assert!(
            !untagged.is_not_accessible,
            "absent IsNotAccesible defaults false on read"
        );
    }

    #[test]
    fn test_absent_colour_reads_black() {
        // Altium omits Color/AreaColor when 0; AltiumSharp defaults absent to 0
        // (black), so we must too: fabricating navy / pale-yellow defaults gives
        // the wrong colour for an Altium shape that omits them.
        let arc = parse_arc(&parse_properties(
            "|RECORD=12|Location.X=5|Location.Y=5|Radius=10|",
        ))
        .unwrap();
        assert_eq!(arc.color, 0, "absent arc Color must read as black");

        let poly = parse_polygon(&parse_properties(
            "|RECORD=7|LocationCount=3|X1=0|Y1=0|X2=10|Y2=0|X3=5|Y3=10|",
        ))
        .unwrap();
        assert_eq!(
            poly.line_color, 0,
            "absent polygon Color must read as black"
        );
        assert_eq!(
            poly.fill_color, 0,
            "absent polygon AreaColor must read as 0"
        );

        let label = parse_label(&parse_properties(
            "|RECORD=4|Location.X=5|Location.Y=5|Text=R|",
        ))
        .unwrap();
        assert_eq!(label.color, 0, "absent label Color must read as black");
    }

    /// A binary pin record shorter than its 20-byte fixed head is no pin.
    #[test]
    fn a_binary_pin_record_shorter_than_its_fixed_head_is_refused() {
        assert!(parse_binary_pin(&[0u8; 19]).is_none());
    }

    /// A polygon needs at least three vertices; fewer is no polygon.
    #[test]
    fn a_polygon_with_fewer_than_three_vertices_is_refused() {
        let props = HashMap::from([
            ("locationcount".to_string(), "2".to_string()),
            ("x1".to_string(), "0".to_string()),
            ("y1".to_string(), "0".to_string()),
            ("x2".to_string(), "5".to_string()),
            ("y2".to_string(), "5".to_string()),
        ]);
        assert!(parse_polygon(&props).is_none());
    }

    /// A Bezier point past the fourth at the origin carries no keys, like a
    /// polyline vertex there, and the points after it still count.
    #[test]
    fn a_bezier_keeps_its_points_past_one_at_the_origin() {
        let bezier = parse_bezier(&parse_properties(
            "|RECORD=5|LocationCount=6|X1=10|X2=20|X3=30|X4=40|X6=60|Y6=-10",
        ))
        .expect("bezier");
        assert_eq!(bezier.extra_points, [(0.0, 0.0), (60.0, -10.0)]);

        // A count past what the record can describe keeps the cubic only.
        let bezier = parse_bezier(&parse_properties(&format!(
            "|RECORD=5|LocationCount={}|X1=10",
            usize::MAX
        )))
        .expect("bezier");
        assert!(bezier.extra_points.is_empty());
        assert!((bezier.x1 - 10.0).abs() < f64::EPSILON);
    }

    /// A vertex at the origin carries no keys, so `LocationCount` may run past
    /// the record's keys, by [`ORIGIN_VERTICES`] and no further. A fixed
    /// ceiling would not do: every record of a crafted file could claim it.
    #[test]
    fn a_location_count_is_held_to_what_its_record_can_describe() {
        let polyline = parse_polyline(&parse_properties(
            "|RECORD=6|LocationCount=3|X1=10|Y1=10|X2=20",
        ))
        .expect("a vertex at the origin needs no keys");
        assert_eq!(polyline.points, [(10.0, 10.0), (20.0, 0.0), (0.0, 0.0)]);

        // Two keys, RECORD and LocationCount: two vertices, plus those at the
        // origin.
        let most = 2 + ORIGIN_VERTICES;
        let record =
            |id: u8, count: usize| parse_properties(&format!("|RECORD={id}|LocationCount={count}"));
        let polyline = parse_polyline(&record(6, most)).expect("within the bound");
        assert_eq!(polyline.points.len(), most);
        assert!(parse_polyline(&record(6, most + 1)).is_none());
        let polygon = parse_polygon(&record(7, most)).expect("within the bound");
        assert_eq!(polygon.points.len(), most);
        assert!(parse_polygon(&record(7, most + 1)).is_none());
    }

    #[test]
    fn an_ellipse_without_a_secondary_radius_is_flat() {
        let props = HashMap::from([("radius".to_string(), "5".to_string())]);
        let ellipse = parse_ellipse(&props).expect("a radius-only ellipse parses");
        assert!((ellipse.radius_x - 5.0).abs() < f64::EPSILON);
        assert!(ellipse.radius_y.abs() < f64::EPSILON);
    }

    #[test]
    fn extended_counts_require_a_full_first_record_and_a_representable_total() {
        for (base, extra) in [(49, "1"), (50, "-1"), (50, "18446744073709551615")] {
            let props = HashMap::from([
                ("locationcount".to_string(), base.to_string()),
                ("extralocationcount".to_string(), extra.to_string()),
            ]);
            assert!(parse_polygon(&props).is_none());
            assert!(parse_polyline(&props).is_none());
        }
    }

    #[test]
    fn an_elliptical_arc_without_a_secondary_radius_is_flat() {
        let props = HashMap::from([("radius".to_string(), "4".to_string())]);
        let arc = parse_elliptical_arc(&props).expect("a radius-only arc parses");
        assert!((arc.radius - 4.0).abs() < f64::EPSILON);
        assert!(arc.secondary_radius.abs() < f64::EPSILON);
    }

    /// An IEEE symbol without `ScaleFactor` takes Altium's 10-unit default.
    #[test]
    fn an_ieee_symbol_without_a_scale_factor_takes_the_default() {
        let props = HashMap::from([("symbol".to_string(), "3".to_string())]);
        let symbol = parse_ieee_symbol(&props).expect("a minimal IEEE symbol parses");
        assert_eq!(symbol.symbol, 3);
        assert!((symbol.scale_factor - 10.0).abs() < f64::EPSILON);
    }
}
