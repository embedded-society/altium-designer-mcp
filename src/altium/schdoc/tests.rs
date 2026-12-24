use super::record::{self, Record};
use super::*;
use crate::altium::schlib::{Arc, Parameter, Pin, PinOrientation, Rectangle, SchLib, Symbol};

const U: Raw = RAW_PER_UNIT;

/// A two-pin symbol: a body from (-10,-5) to (10,5), pin 1 on the left
/// (body end at x -10, pointing left, 20 long), pin 2 on the right, and a
/// quarter arc.
fn two_pin_symbol() -> Symbol {
    let mut s = Symbol::new("TWO_PIN");
    s.designator = "U?".to_string();
    s.add_rectangle(Rectangle::new(-10, -5, 10, 5));
    s.add_pin(Pin::new("A", "1", -10, 0, 20, PinOrientation::Left));
    s.add_pin(Pin::new("B", "2", 10, 0, 20, PinOrientation::Right));
    s.add_arc(Arc::new(0, 0, 3, 0.0, 90.0));
    s
}

fn library(symbol: Symbol) -> SchLib {
    let mut lib = SchLib::new();
    lib.add(symbol);
    lib
}

fn placement(x: i64, y: i64, quarter_turns: u8, mirrored: bool) -> Placement {
    Placement {
        location: (x * U, y * U),
        quarter_turns,
        mirrored,
        part: 1,
        designator: Some("U1".to_string()),
        comment: Some("TEST".to_string()),
        source_library: "AI.SchLib".to_string(),
        ..Placement::default()
    }
}

/// The records of a saved document's `FileHeader` stream, header first.
fn read_back(doc: &SchDoc) -> Vec<Record> {
    let mut image = std::io::Cursor::new(Vec::new());
    doc.write(&mut image).unwrap();
    image.set_position(0);
    let mut cfb = crate::altium::open_ole(image).unwrap();
    assert!(crate::altium::read_stream_opt(&mut cfb, "/Storage").is_some());
    assert!(crate::altium::read_stream_opt(&mut cfb, "/Additional").is_some());
    let data = crate::altium::read_stream_opt(&mut cfb, "/FileHeader").unwrap();
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let len = usize::from(data[at])
            | usize::from(data[at + 1]) << 8
            | usize::from(data[at + 2]) << 16;
        assert_eq!(data[at + 3], 0, "every SchDoc record is a text record");
        let text = crate::altium::decode_windows1252(&data[at + 4..at + 4 + len]);
        assert!(text.ends_with('\0'), "a record ends with its NUL");
        out.push(record::parse(&text));
        at += 4 + len;
    }
    out
}

fn of_type<'a>(records: &'a [Record], kind: &str) -> Vec<(usize, &'a Record)> {
    records
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| record::record_type(r) == kind)
        .map(|(i, r)| (i - 1, r))
        .collect()
}

#[test]
fn a_new_sheet_has_its_header_sheet_record_and_parameters() {
    let doc = SchDoc::default();
    let records = read_back(&doc);
    let header = &records[0];
    assert_eq!(record::get(header, "HEADER"), Some(FILE_HEADER));
    assert_eq!(
        record::get_int(header, "Weight"),
        i64::try_from(records.len() - 1).unwrap()
    );
    assert_eq!(record::record_type(&records[1]), "31");
    assert_eq!(
        record::get(&records[1], "FontName1"),
        Some("Times New Roman")
    );
    assert_eq!(of_type(&records, "41").len(), STANDARD_PARAMETERS.len());
}

#[test]
fn sheet_parameters_take_their_values() {
    let mut doc = SchDoc::default();
    doc.set_parameter("Title", "Power");
    doc.set_parameter("Project_Code", "X1");
    let records = read_back(&doc);
    let params = of_type(&records, "41");
    let value = |name: &str| {
        params
            .iter()
            .find(|(_, r)| record::get(r, "Name") == Some(name))
            .and_then(|(_, r)| record::get(r, "Text"))
    };
    assert_eq!(value("Title"), Some("Power"));
    assert_eq!(value("Revision"), Some("*"));
    assert_eq!(value("Project_Code"), Some("X1"));
}

#[test]
fn a_placed_symbol_owns_its_records_by_position() {
    let lib = library(two_pin_symbol());
    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(100, 50, 0, false),
    )
    .unwrap();
    let records = read_back(&doc);
    let components = of_type(&records, "1");
    assert_eq!(components.len(), 1);
    let (component_index, component) = components[0];
    assert_eq!(record::get_coord(component, "Location.X"), 100 * U);
    assert_eq!(record::get(component, "CurrentPartId"), Some("1"));
    assert_eq!(
        record::get(component, "SourceLibraryName"),
        Some("AI.SchLib")
    );
    assert_eq!(record::get(component, "LibReference"), Some("TWO_PIN"));

    // Every pin, graphic, the designator and the implementation list hang
    // off the component; each PinUniqueId parameter off its pin.
    for kind in ["2", "14", "12", "34", "44"] {
        for (_, r) in of_type(&records, kind) {
            assert_eq!(
                record::get_int(r, "OwnerIndex"),
                i64::try_from(component_index).unwrap(),
                "record {kind} is owned by the component"
            );
        }
    }
    let pins = of_type(&records, "2");
    assert_eq!(pins.len(), 2);
    for (pin_index, pin) in &pins {
        let uid = record::get(pin, "UniqueID").unwrap();
        let owned: Vec<_> = of_type(&records, "41")
            .into_iter()
            .filter(|(_, r)| record::get_int(r, "OwnerIndex") == i64::try_from(*pin_index).unwrap())
            .collect();
        assert_eq!(owned.len(), 1);
        assert_eq!(record::get(owned[0].1, "Name"), Some("PinUniqueId"));
        assert_eq!(record::get(owned[0].1, "Text"), Some(uid));
    }
    let designator = of_type(&records, "34");
    assert_eq!(record::get(designator[0].1, "Text"), Some("U1"));
    // Every UniqueID on the sheet is unique.
    let mut ids: Vec<&str> = records
        .iter()
        .filter_map(|r| record::get(r, "UniqueID"))
        .collect();
    let n = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), n);
}

#[test]
fn pins_are_text_records_moved_onto_the_sheet() {
    let lib = library(two_pin_symbol());
    let mut doc = SchDoc::default();
    let pins = doc
        .place(
            &lib,
            lib.get("TWO_PIN").unwrap(),
            &placement(100, 50, 1, false),
        )
        .unwrap();
    // A quarter turn: pin 1's body end (-10, 0) goes to (0, -10) from the
    // origin and it points down; its tip is 20 further down.
    let first = pins.iter().find(|p| p.designator == "1").unwrap();
    assert_eq!(first.body_end, (100 * U, 40 * U));
    assert_eq!(first.direction, 3);
    assert_eq!(first.tip, (100 * U, 20 * U));

    let records = read_back(&doc);
    let stored = of_type(&records, "2")
        .into_iter()
        .find(|(_, r)| record::get(r, "Designator") == Some("1"))
        .unwrap()
        .1;
    assert_eq!(record::get_coord(stored, "Location.X"), 100 * U);
    assert_eq!(record::get_coord(stored, "Location.Y"), 40 * U);
    assert_eq!(record::get_coord(stored, "PinLength"), 20 * U);
    // Direction 3, name and number shown.
    assert_eq!(record::get_int(stored, "PinConglomerate") & 0x1B, 0x1B);
    assert_eq!(record::get(stored, "Name"), Some("A"));
}

#[test]
fn graphics_turn_and_mirror_with_the_part() {
    let lib = library(two_pin_symbol());
    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(100, 50, 1, true),
    )
    .unwrap();
    let records = read_back(&doc);
    // The body (-10,-5)-(10,5) turned a quarter is (-5,-10)-(5,10); the
    // mirror keeps it, stored lowest corner first.
    let rect = of_type(&records, "14")[0].1;
    assert_eq!(record::get_coord(rect, "Location.X"), 95 * U);
    assert_eq!(record::get_coord(rect, "Location.Y"), 40 * U);
    assert_eq!(record::get_coord(rect, "Corner.X"), 105 * U);
    assert_eq!(record::get_coord(rect, "Corner.Y"), 60 * U);
    // The first-quadrant arc turned a quarter is the second; mirrored, the first.
    let arc = of_type(&records, "12")[0].1;
    assert!(record::get_real(arc, "StartAngle").abs() < 1e-9);
    assert!((record::get_real(arc, "EndAngle") - 90.0).abs() < 1e-9);
    let component = of_type(&records, "1")[0].1;
    assert_eq!(record::get(component, "Orientation"), Some("1"));
    assert_eq!(record::get(component, "IsMirrored"), Some("T"));
}

#[test]
fn every_rotation_and_mirror_keeps_pin_tips_consistent() {
    let lib = library(two_pin_symbol());
    for q in 0..4 {
        for m in [false, true] {
            let mut doc = SchDoc::default();
            let pins = doc
                .place(&lib, lib.get("TWO_PIN").unwrap(), &placement(0, 0, q, m))
                .unwrap();
            let records = read_back(&doc);
            for pin in &pins {
                let r = of_type(&records, "2")
                    .into_iter()
                    .find(|(_, r)| record::get(r, "Designator") == Some(pin.designator.as_str()))
                    .unwrap()
                    .1;
                let dir = record::get_int(r, "PinConglomerate") & 3;
                assert_eq!(dir, i64::from(pin.direction), "q {q} m {m}");
                // Tips sit 30 units from the origin, on the axis the pins run along.
                let d = pin.tip.0.abs() + pin.tip.1.abs();
                assert_eq!(d, 30 * U, "q {q} m {m}");
            }
        }
    }
}

#[test]
fn a_part_the_symbol_lacks_is_refused() {
    let lib = library(two_pin_symbol());
    let mut doc = SchDoc::default();
    let mut p = placement(0, 0, 0, false);
    p.part = 2;
    let err = doc
        .place(&lib, lib.get("TWO_PIN").unwrap(), &p)
        .unwrap_err();
    assert!(err.to_string().contains("part 2"), "{err}");
}

#[test]
fn parameters_are_set_or_added_hidden() {
    let lib = library(two_pin_symbol());
    let mut doc = SchDoc::default();
    let mut p = placement(0, 0, 0, false);
    p.parameters = vec![("Manufacturer".to_string(), "ACME".to_string())];
    doc.place(&lib, lib.get("TWO_PIN").unwrap(), &p).unwrap();
    let records = read_back(&doc);
    let params = of_type(&records, "41");
    let find = |name: &str| {
        params
            .iter()
            .find(|(_, r)| record::get(r, "Name") == Some(name))
            .map(|(_, r)| *r)
    };
    let comment = find("Comment").unwrap();
    assert_eq!(record::get(comment, "Text"), Some("TEST"));
    let mfr = find("Manufacturer").unwrap();
    assert_eq!(record::get(mfr, "Text"), Some("ACME"));
    assert!(record::get_bool(mfr, "IsHidden"));
}

#[test]
fn wires_labels_ports_and_markers_are_written() {
    let mut doc = SchDoc::default();
    doc.add_wire(&[(0, 0), (10 * U, 0), (10 * U, 5 * U)])
        .unwrap();
    doc.add_net_label((5 * U, 0), "EN", 0);
    doc.add_power_port((0, 0), "GND", 4, 3, true);
    doc.add_junction((10 * U, 0));
    doc.add_no_erc((20 * U, 20 * U));
    doc.add_port((30 * U, 0), "SDA", 3, 3, 50 * U, false, "");
    doc.add_text((0, 40 * U), "note", 0);
    assert!(doc.add_wire(&[(0, 0)]).is_err());
    let records = read_back(&doc);
    let wire = of_type(&records, "27")[0].1;
    assert_eq!(record::get_int(wire, "LocationCount"), 3);
    assert_eq!(record::get_coord(wire, "X2"), 10 * U);
    assert_eq!(record::get_coord(wire, "Y3"), 5 * U);
    assert_eq!(
        record::get(of_type(&records, "25")[0].1, "Text"),
        Some("EN")
    );
    let power = of_type(&records, "17")[0].1;
    assert_eq!(record::get(power, "Text"), Some("GND"));
    assert_eq!(record::get(power, "Style"), Some("4"));
    assert_eq!(record::get(power, "Orientation"), Some("3"));
    assert_eq!(of_type(&records, "29").len(), 1);
    assert_eq!(of_type(&records, "22").len(), 1);
    assert_eq!(
        record::get(of_type(&records, "18")[0].1, "Name"),
        Some("SDA")
    );
    assert_eq!(
        record::get(of_type(&records, "4")[0].1, "Text"),
        Some("note")
    );
    // Objects on the sheet are numbered after the sheet parameters.
    let last = records.last().unwrap();
    assert_eq!(
        record::get_int(last, "IndexInSheet"),
        i64::try_from(STANDARD_PARAMETERS.len() + 6).unwrap()
    );
}

#[test]
fn fonts_of_a_library_join_the_sheet_table_once() {
    let mut doc = SchDoc::default();
    let arial = Font {
        name: "Arial".to_string(),
        size: 8,
        ..Font::default()
    };
    assert_eq!(doc.font_id(&Font::default()), 1);
    assert_eq!(doc.font_id(&arial), 2);
    assert_eq!(doc.font_id(&arial), 2);
    let table = Font::read_table(&[
        "FontIdCount=2".to_string(),
        "Size1=10".to_string(),
        "FontName1=Times New Roman".to_string(),
        "Size2=8".to_string(),
        "Bold2=T".to_string(),
        "FontName2=Arial".to_string(),
    ]);
    assert_eq!(table.len(), 2);
    assert!(table[1].bold);
    assert_eq!(Font::read_table(&[]), vec![Font::default()]);
}

#[test]
fn a_saved_document_round_trips_through_the_file_system() {
    let dir = std::env::temp_dir().join(format!("schdoc-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.SchDoc");
    let lib = library(two_pin_symbol());
    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(100, 50, 0, false),
    )
    .unwrap();
    doc.save(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(
        &bytes[..8],
        &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `two_pin_symbol` with its designator above the body and a comment and a
/// value below it, stacked as a library usually has them.
fn labelled_symbol() -> Symbol {
    let mut s = two_pin_symbol();
    s.designator_x = -10.0;
    s.designator_y = 7.0;
    for (name, y) in [("Comment", -15.0), ("Value", -23.0)] {
        let mut p = Parameter::new(name, name.to_uppercase());
        p.x = -10.0;
        p.y = y;
        s.add_parameter(p);
    }
    s
}

/// The sheet location of the component text named `name`.
fn text_at(records: &[Record], name: &str) -> (Raw, Raw) {
    let r = records
        .iter()
        .find(|r| {
            matches!(record::record_type(r), "34" | "41") && record::get(r, "Name") == Some(name)
        })
        .unwrap_or_else(|| panic!("no text {name}"));
    (
        record::get_coord(r, "Location.X"),
        record::get_coord(r, "Location.Y"),
    )
}

#[test]
fn a_quarter_turn_stacks_the_texts_beside_the_body() {
    let lib = library(labelled_symbol());
    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(100, 100, 1, false),
    )
    .unwrap();
    let records = read_back(&doc);
    // The turned body spans x 95..105 and y 90..110, and its pins point up
    // and down. The texts stand at its right edge, 10 apart from 10 below
    // its top: designator, comment, value.
    assert_eq!(text_at(&records, "Designator"), (105 * U, 100 * U));
    assert_eq!(text_at(&records, "Comment"), (105 * U, 90 * U));
    assert_eq!(text_at(&records, "Value"), (105 * U, 80 * U));
}

#[test]
fn a_half_turn_or_mirror_puts_the_texts_above_and_below_the_body() {
    let lib = library(labelled_symbol());
    for (q, mirrored) in [(2, false), (0, true), (2, true)] {
        let mut doc = SchDoc::default();
        doc.place(
            &lib,
            lib.get("TWO_PIN").unwrap(),
            &placement(100, 100, q, mirrored),
        )
        .unwrap();
        let records = read_back(&doc);
        // The body spans x 90..110 and y 95..105, its pins point left and
        // right at y 100. The designator sits at its top left corner; the
        // rest stack under its bottom left corner, 10 apart.
        assert_eq!(
            text_at(&records, "Designator"),
            (90 * U, 105 * U),
            "{q} {mirrored}"
        );
        assert_eq!(
            text_at(&records, "Comment"),
            (90 * U, 85 * U),
            "{q} {mirrored}"
        );
        assert_eq!(
            text_at(&records, "Value"),
            (90 * U, 75 * U),
            "{q} {mirrored}"
        );
    }
}

#[test]
fn an_unturned_part_keeps_its_texts_as_stored() {
    let lib = library(labelled_symbol());
    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(100, 100, 0, false),
    )
    .unwrap();
    let records = read_back(&doc);
    assert_eq!(text_at(&records, "Designator"), (90 * U, 107 * U));
    assert_eq!(text_at(&records, "Value"), (90 * U, 77 * U));
}

#[test]
fn lines_rectangles_and_text_frames_are_sheet_objects() {
    let mut doc = SchDoc::default();
    doc.add_line(&[(0, 0), (10 * U, 0)], 1, colour::GRAPHIC)
        .unwrap();
    doc.add_line(&[(0, 0), (10 * U, 0), (10 * U, 10 * U)], 2, colour::GRAPHIC)
        .unwrap();
    assert!(doc.add_line(&[(0, 0)], 1, colour::GRAPHIC).is_err());
    doc.add_rectangle((50 * U, 40 * U), (20 * U, 10 * U), 0, 0, Some(0x00C0_FFFF));
    doc.add_text_frame(
        (100 * U, 100 * U),
        (200 * U, 150 * U),
        &TextFrame {
            text: "first\nsecond".to_string(),
            border: true,
            fill: None,
            word_wrap: true,
            alignment: 1,
        },
    );
    let records = read_back(&doc);

    let line = of_type(&records, "13")[0].1;
    assert_eq!(record::get_coord(line, "Corner.X"), 10 * U);
    assert!(record::get(line, "OwnerIndex").is_none());
    let polyline = of_type(&records, "6")[0].1;
    assert_eq!(record::get_int(polyline, "LocationCount"), 3);
    assert_eq!(record::get_coord(polyline, "Y3"), 10 * U);

    // Corners are stored lowest first.
    let rectangle = of_type(&records, "14")[0].1;
    assert_eq!(record::get_coord(rectangle, "Location.X"), 20 * U);
    assert_eq!(record::get_coord(rectangle, "Corner.Y"), 40 * U);
    assert!(record::get_bool(rectangle, "IsSolid"));

    let frame = of_type(&records, "28")[0].1;
    assert_eq!(record::get(frame, "Text"), Some("first~1second"));
    assert!(record::get_bool(frame, "ShowBorder"));
    assert!(!record::get_bool(frame, "IsSolid"));
    assert_eq!(record::get_int(frame, "Alignment"), 1);
}

#[test]
fn a_vertical_port_uses_the_vertical_styles() {
    let mut doc = SchDoc::default();
    doc.add_port((0, 0), "UP", 2, 1, 50 * U, true, "");
    doc.add_port((0, 0), "FLAT", 2, 1, 50 * U, false, "");
    let records = read_back(&doc);
    let ports = of_type(&records, "18");
    assert_eq!(record::get_int(ports[0].1, "Style"), 5);
    assert_eq!(record::get_int(ports[1].1, "Style"), 1);
}

#[test]
fn a_given_text_position_is_kept_and_shown() {
    let lib = library(labelled_symbol());
    let mut doc = SchDoc::default();
    let mut at = placement(100, 100, 1, false);
    at.parameters = vec![("Tolerance".to_string(), "1%".to_string())];
    at.text_positions = vec![
        ("designator".to_string(), (300 * U, 310 * U)),
        ("Tolerance".to_string(), (300 * U, 290 * U)),
    ];
    doc.place(&lib, lib.get("TWO_PIN").unwrap(), &at).unwrap();
    let records = read_back(&doc);
    assert_eq!(text_at(&records, "Designator"), (300 * U, 310 * U));
    let tolerance = records
        .iter()
        .find(|r| record::get(r, "Name") == Some("Tolerance"))
        .unwrap();
    assert_eq!(record::get_coord(tolerance, "Location.Y"), 290 * U);
    assert!(!record::get_bool(tolerance, "IsHidden"));
    assert!(record::get_bool(tolerance, "NotAutoPosition"));
    // The texts left to Altium still stack beside the turned body.
    assert_eq!(text_at(&records, "Comment"), (105 * U, 100 * U));
    assert_eq!(text_at(&records, "Value"), (105 * U, 90 * U));

    let mut missing = placement(0, 0, 0, false);
    missing.text_positions = vec![("Nope".to_string(), (0, 0))];
    assert!(doc
        .place(&lib, lib.get("TWO_PIN").unwrap(), &missing)
        .is_err());
}

#[test]
fn a_description_parameter_becomes_the_component_description() {
    let mut symbol = two_pin_symbol();
    symbol.description = "From the library".to_string();
    symbol.add_parameter(Parameter::new("Description", "From the library"));
    let lib = library(symbol);

    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(0, 0, 0, false),
    )
    .unwrap();
    let records = read_back(&doc);
    // Altium drops a placed part's Description parameter when it saves.
    assert!(!records
        .iter()
        .any(|r| record::get(r, "Name") == Some("Description")));
    let component = of_type(&records, "1")[0].1;
    assert_eq!(
        record::get(component, "ComponentDescription"),
        Some("From the library")
    );

    let mut given = placement(0, 0, 0, false);
    given.parameters = vec![("Description".to_string(), "Given".to_string())];
    let mut doc = SchDoc::default();
    doc.place(&lib, lib.get("TWO_PIN").unwrap(), &given)
        .unwrap();
    let records = read_back(&doc);
    let component = of_type(&records, "1")[0].1;
    assert_eq!(
        record::get(component, "ComponentDescription"),
        Some("Given")
    );
    assert!(!records
        .iter()
        .any(|r| record::get(r, "Name") == Some("Description")));
}

/// The keys of a record, in order, without empty segments.
fn keys(r: &Record) -> Vec<&str> {
    r.iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, _)| k.as_str())
        .collect()
}

#[test]
fn a_pipe_in_a_text_is_written_as_altiums_stand_ins() {
    let mut doc = SchDoc::default();
    doc.add_net_label((0, 0), "A|B", 0);
    doc.add_text((0, 0), "ends|", 0);
    let records = read_back(&doc);
    let label = of_type(&records, "25")[0].1;
    // The twin holds '¦', the code-page value byte 0x8E (read as 'Ž').
    assert_eq!(record::get(label, "Text"), Some("A\u{17d}B"));
    assert!(record::get(label, "%UTF8%Text").is_some());
    assert_eq!(read::text(label, "Text"), "A|B");
    // A value ending in a pipe is followed by one empty field.
    let text = of_type(&records, "4")[0].1;
    let at = text.iter().position(|(k, _)| k == "Text").unwrap();
    assert_eq!(text[at + 1], (String::new(), String::new()));
    assert_eq!(read::text(text, "Text"), "ends|");
}

#[test]
fn a_pin_swap_field_ends_with_an_empty_field_only_after_a_pipe() {
    let mut symbol = two_pin_symbol();
    symbol.pins[0].part_and_sequence = "|&|".to_string();
    symbol.pins[1].part_and_sequence = "A|&|1".to_string();
    let lib = library(symbol);
    let mut doc = SchDoc::default();
    doc.place(
        &lib,
        lib.get("TWO_PIN").unwrap(),
        &placement(100, 50, 0, false),
    )
    .unwrap();
    let records = read_back(&doc);
    let pins = of_type(&records, "2");
    let after = |r: &Record| {
        let at = r.iter().position(|(k, _)| k == "SwapIDPart").unwrap();
        r.get(at + 1).cloned()
    };
    assert_eq!(
        record::get(pins[0].1, "SwapIDPart"),
        Some("\u{17d}&\u{17d}")
    );
    assert_eq!(after(pins[0].1), Some((String::new(), String::new())));
    assert_eq!(read::text(pins[1].1, "SwapIDPart"), "A|&|1");
    assert_ne!(after(pins[1].1), Some((String::new(), String::new())));
}

#[test]
fn a_text_frame_escapes_its_text_and_has_the_default_margin() {
    let mut doc = SchDoc::default();
    doc.add_text_frame(
        (0, 0),
        (100 * U, 50 * U),
        &TextFrame {
            text: "a~b\nc|d ~1".to_string(),
            border: false,
            fill: None,
            word_wrap: false,
            alignment: 1,
        },
    );
    let records = read_back(&doc);
    let frame = of_type(&records, "28")[0].1;
    assert_eq!(record::get(frame, "Text"), Some("a~~b~1c~2d ~~1"));
    assert_eq!(record::get(frame, "TextMargin_Frac"), Some("5"));
    assert!(record::get(frame, "TextMargin").is_none());
    assert!(record::get(frame, "LineWidth").is_none());
    assert_eq!(read::multiline_text(frame), "a~b\nc|d ~1");
}

#[test]
fn a_long_wire_is_stored_as_altium_stores_one() {
    let points: Vec<(Raw, Raw)> = (0..60).map(|i| (i * 10 * U, (i % 2) * 10 * U)).collect();
    let mut doc = SchDoc::default();
    doc.add_wire(&points).unwrap();
    doc.add_junction((0, 0));
    let records = read_back(&doc);
    let wires = of_type(&records, "27");
    assert_eq!(wires.len(), 2);
    let (main, chunk) = (wires[0].1, wires[1].1);
    assert_eq!(record::get_int(main, "LocationCount"), 50);
    assert_eq!(record::get(main, "EXTRALOCATIONCOUNT"), Some("10"));
    assert_eq!(record::get_coord(main, "EX60"), 590 * U);
    assert_eq!(read::vertices(main), points);
    // The continuation: points 50 to 60, the same id, skipped on load.
    assert!(read::ignored(chunk));
    assert_eq!(read::vertices(chunk), points[49..].to_vec());
    assert_eq!(
        record::get(chunk, "UniqueID"),
        record::get(main, "UniqueID")
    );
    assert_eq!(record::get(main, "IndexInSheet"), Some("-1"));
    assert_eq!(record::get(chunk, "IndexInSheet"), Some("-1"));
    assert_eq!(keys(chunk)[..3], ["RECORD", "IndexInSheet", "IgnoreOnLoad"]);
    // Neither takes a place in the sheet's list: the junction follows the
    // 27 sheet parameters directly.
    let junction = of_type(&records, "29")[0].1;
    assert_eq!(record::get_int(junction, "IndexInSheet"), 27);

    // 176 points: chunks of 50, 50 and 29, each from the last point of the one before.
    let mut doc = SchDoc::default();
    let points: Vec<(Raw, Raw)> = (0..176).map(|i| (i * U, 0)).collect();
    doc.add_line(&points, 1, colour::GRAPHIC).unwrap();
    let records = read_back(&doc);
    let lines = of_type(&records, "6");
    let counts: Vec<i64> = lines
        .iter()
        .map(|(_, r)| record::get_int(r, "LocationCount"))
        .collect();
    assert_eq!(counts, vec![50, 50, 50, 29]);
    assert_eq!(read::vertices(lines[0].1), points);
    assert_eq!(read::vertices(lines[2].1)[0], points[98]);
}

#[test]
fn a_placed_part_follows_altiums_records() {
    let lib = library(labelled_symbol());
    let mut doc = SchDoc::default();
    let mut at = placement(100, 50, 0, false);
    at.parameters = vec![("Tolerance".to_string(), "1%".to_string())];
    doc.place(&lib, lib.get("TWO_PIN").unwrap(), &at).unwrap();
    let records = read_back(&doc);
    let (component_index, component) = of_type(&records, "1")[0];

    // Keys in Altium's order, without SheetPartFileName.
    let k = keys(component);
    let pos = |key: &str| k.iter().position(|x| *x == key).unwrap();
    assert!(!k.contains(&"SheetPartFileName"));
    assert!(pos("DisplayModeCount") < pos("IndexInSheet"));
    assert_eq!(pos("IndexInSheet") + 1, pos("OwnerPartId"));
    assert!(pos("Location.X") < pos("CurrentPartId"));
    assert!(pos("TargetFileName") < pos("UniqueID"));

    // Every pin is marked part of its component; its id parameter is navy.
    for (i, pin) in of_type(&records, "2") {
        assert_ne!(record::get_int(pin, "PinConglomerate") & 0x20, 0);
        let id = &records[i + 2];
        assert_eq!(record::get(id, "Name"), Some("PinUniqueId"));
        assert_eq!(record::get(id, "Color"), Some("8388608"));
    }

    // Direct children: numbered from 0 with pins counted, the added
    // parameter before the designator, the designator and Comment last.
    let children: Vec<&Record> = records
        .iter()
        .skip(1)
        .filter(|r| record::get_int(r, "OwnerIndex") == i64::try_from(component_index).unwrap())
        .collect();
    let last: Vec<&str> = children[children.len() - 3..]
        .iter()
        .map(|r| record::get(r, "Name").unwrap_or_else(|| record::record_type(r)))
        .collect();
    assert_eq!(last, ["Designator", "Comment", "44"]);
    assert_eq!(
        record::get(children[children.len() - 2], "IndexInSheet"),
        Some("-1")
    );
    for (expected, r) in children[..children.len() - 3].iter().enumerate() {
        if record::record_type(r) != "2" {
            assert_eq!(
                record::get_int(r, "IndexInSheet"),
                i64::try_from(expected).unwrap(),
                "{r:?}"
            );
        }
    }
    let tolerance = children
        .iter()
        .position(|r| record::get(r, "Name") == Some("Tolerance"))
        .unwrap();
    assert_eq!(tolerance, children.len() - 4);
}

#[test]
fn a_mirrored_ieee_symbol_sets_its_own_mirror_flag() {
    let mut r = record::parse("|RECORD=3|Location.X=10|Symbol=3");
    let t = Transform {
        origin: (0, 0),
        quarter_turns: 0,
        mirrored: true,
    };
    super::place::move_record_for_test(&mut r, &t);
    assert!(record::get_bool(&r, "Mirror"));
    assert!(record::get(&r, "IsMirrored").is_none());
}

#[test]
fn the_sheet_record_follows_altiums_order_and_sizes() {
    let mut doc = SchDoc::new(SheetSettings {
        style: None,
        custom_size: (118_110_236, 78_740_157),
        ..SheetSettings::default()
    });
    doc.set_parameter("Title", "T");
    let records = read_back(&doc);
    let sheet = &records[1];
    assert_eq!(record::get(sheet, "CustomX"), Some("1181"));
    assert_eq!(record::get(sheet, "CustomX_Frac"), Some("10236"));
    assert!(record::get_bool(sheet, "UseCustomSheet"));
    let parameter = of_type(&records, "41")[0].1;
    assert_eq!(record::get(parameter, "Color"), Some("8388608"));

    let portrait = SheetSettings {
        style: Some(SHEET_STYLES.iter().position(|s| s.0 == "OrCAD B").unwrap()),
        portrait: true,
        ..SheetSettings::default()
    };
    let records = read_back(&SchDoc::new(portrait));
    let k = keys(&records[1]);
    let pos = |key: &str| k.iter().position(|x| *x == key).unwrap();
    assert_eq!(record::get(&records[1], "SheetStyle"), Some("14"));
    assert!(pos("SystemFont") < pos("WorkspaceOrientation"));
    assert!(pos("WorkspaceOrientation") < pos("BorderOn"));
}
