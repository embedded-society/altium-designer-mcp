use super::*;
use crate::altium::schdoc::{
    read_distance, HarnessConnector, SchDoc, SheetEntry, SheetSettings, SheetSymbol, RAW_PER_UNIT,
};

const U: Raw = RAW_PER_UNIT;

/// A sheet with a wire, a sheet symbol with two entries, a net label, a
/// harness connector and a signal harness.
fn sample() -> SchDoc {
    let mut doc = SchDoc::new(SheetSettings::default());
    doc.add_wire(&[(0, 0), (100 * U, 0)]).unwrap();
    doc.add_sheet_symbol(&SheetSymbol {
        location: (200 * U, 500 * U),
        size: (100 * U, 80 * U),
        designator: "U_Child".to_string(),
        file_name: "Child.SchDoc".to_string(),
        entries: vec![
            SheetEntry {
                name: "A".to_string(),
                side: 0,
                distance: 10 * U,
                io_type: 2,
                harness_type: String::new(),
            },
            SheetEntry {
                name: "B".to_string(),
                side: 1,
                distance: 25 * U,
                io_type: 1,
                harness_type: String::new(),
            },
        ],
    });
    doc.add_harness_connector(&HarnessConnector {
        location: (400 * U, 300 * U),
        size: (60 * U, 80 * U),
        primary_position: 10 * U,
        harness_type: "Bus4".to_string(),
        entries: vec![("D0".to_string(), 10 * U), ("D1".to_string(), 20 * U)],
    });
    doc.add_net_label((10 * U, 0), "NET1", 0);
    doc.add_signal_harness(&[(460 * U, 290 * U), (600 * U, 290 * U)])
        .unwrap();
    doc
}

fn bytes(doc: &SchDoc) -> Vec<u8> {
    let mut image = std::io::Cursor::new(Vec::new());
    doc.write(&mut image).unwrap();
    image.into_inner()
}

fn document(doc: &SchDoc) -> Document {
    Document::read(std::io::Cursor::new(bytes(doc))).unwrap()
}

fn rewrite(doc: &mut Document) -> Vec<u8> {
    let mut image = std::io::Cursor::new(Vec::new());
    doc.write(&mut image).unwrap();
    image.into_inner()
}

fn streams(image: Vec<u8>) -> Vec<(String, Vec<u8>)> {
    let mut cfb = crate::altium::open_ole(std::io::Cursor::new(image)).unwrap();
    let mut names: Vec<String> = cfb
        .walk()
        .filter(cfb::Entry::is_stream)
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let data = crate::altium::read_stream_opt(&mut cfb, &n).unwrap();
            (n, data)
        })
        .collect()
}

fn kind(r: &Record) -> &str {
    record::record_type(r)
}

#[test]
fn writer_numbers_both_streams_in_one_sequence() {
    let doc = sample();
    let header = doc.records();
    let additional = doc.additional_records();
    // Wire, sheet symbol, net label in FileHeader; connector and harness in
    // Additional; ordinals follow the order they were added.
    let ordinal = |r: &Record| record::get_int(r, "IndexInSheet");
    let wire = header.iter().find(|r| kind(r) == "27").unwrap();
    let symbol = header.iter().find(|r| kind(r) == "15").unwrap();
    let label = header.iter().find(|r| kind(r) == "25").unwrap();
    let connector = additional.iter().find(|r| kind(r) == "215").unwrap();
    let harness = additional.iter().find(|r| kind(r) == "218").unwrap();
    let first = ordinal(wire);
    assert_eq!(ordinal(symbol), first + 1);
    assert_eq!(ordinal(connector), first + 2);
    assert_eq!(ordinal(label), first + 3);
    assert_eq!(ordinal(harness), first + 4);

    // Connector children: OwnerIndex left out for owner 0, flagged.
    assert_eq!(kind(&additional[0]), "215");
    for child in &additional[1..4] {
        assert!(record::get_bool(child, "OwnerIndexAdditionalList"));
        assert_eq!(record::get(child, "OwnerIndex"), None);
    }
    assert_eq!(record::get(&additional[1], "IndexInSheet"), None);
    assert_eq!(record::get(&additional[2], "IndexInSheet"), Some("1"));
    assert_eq!(record::get(&additional[3], "IndexInSheet"), Some("-1"));
    assert_eq!(record::get(&additional[3], "Text"), Some("Bus4"));

    // Sheet symbol children point at the symbol.
    let at = header.iter().position(|r| kind(r) == "15").unwrap();
    let kids: Vec<&Record> = header
        .iter()
        .filter(|r| record::get_int(r, "OwnerIndex") == i64::try_from(at).unwrap())
        .collect();
    let child_kinds: Vec<&str> = kids.iter().map(|r| kind(r)).collect();
    assert_eq!(child_kinds, ["16", "16", "32", "33"]);
    assert_eq!(record::get(kids[2], "Text"), Some("U_Child"));
    assert_eq!(record::get_coord(kids[2], "Location.Y"), 510 * U);
    assert_eq!(record::get_int(kids[1], "Side"), 1);
    assert_eq!(read_distance(kids[1]), 25 * U);
    assert_eq!(record::get(kids[1], "DistanceFromTop"), Some("2"));
    assert_eq!(
        record::get(kids[1], "DistanceFromTop_Frac1"),
        Some("500000")
    );
}

#[test]
fn unchanged_document_writes_back_byte_for_byte() {
    let original = bytes(&sample());
    let mut doc = Document::read(std::io::Cursor::new(original.clone())).unwrap();
    assert!(doc.additional.is_some());
    assert_eq!(streams(rewrite(&mut doc)), streams(original));
}

#[test]
fn delete_repoints_owners_and_renumbers() {
    let mut doc = document(&sample());
    let wire = doc
        .top_level()
        .into_iter()
        .find(|&p| doc.get(p).is_some_and(|r| kind(r) == "27"))
        .unwrap();
    let before: Vec<i64> = doc
        .top_level()
        .into_iter()
        .filter_map(|p| doc.get(p).map(|r| record::get_int(r, "IndexInSheet")))
        .collect();
    let wire_ordinal = record::get_int(doc.get(wire).unwrap(), "IndexInSheet");
    doc.delete(&BTreeSet::from([wire]));

    let symbol = doc.records().position(|r| kind(r) == "15").unwrap();
    let children = doc
        .records()
        .filter(|r| owner_of(r, false) == Some(symbol))
        .count();
    assert_eq!(children, 4, "all symbol children follow it");
    // Every ordinal above the wire's dropped by one, across both streams.
    let after: Vec<i64> = doc
        .top_level()
        .into_iter()
        .filter_map(|p| doc.get(p).map(|r| record::get_int(r, "IndexInSheet")))
        .collect();
    let expected: Vec<i64> = before
        .iter()
        .filter(|&&o| o != wire_ordinal)
        .map(|&o| if o > wire_ordinal { o - 1 } else { o })
        .collect();
    let mut a = after;
    let mut e = expected;
    a.sort_unstable();
    e.sort_unstable();
    assert_eq!(a, e);
    // Untouched Additional children keep their bytes.
    assert!(doc.unchanged(Place::Additional(1)));

    // Deleting the connector takes its children with it.
    doc.delete(&BTreeSet::from([Place::Additional(0)]));
    let kinds: Vec<&str> = doc.additional_records().map(kind).collect();
    assert_eq!(kinds, ["218"]);
    let image = rewrite(&mut doc);
    let again = Document::read(std::io::Cursor::new(image)).unwrap();
    let header = &again.additional.as_ref().unwrap().header;
    assert_eq!(record::get(&header.record, "Weight"), Some("1"));
}

#[test]
fn translate_moves_object_and_children() {
    let mut doc = document(&sample());
    let symbol = doc.records().position(|r| kind(r) == "15").unwrap();
    doc.translate(Place::FileHeader(symbol), 10 * U, -5 * U);
    let r = doc.get(Place::FileHeader(symbol)).unwrap();
    assert_eq!(record::get_coord(r, "Location.X"), 210 * U);
    assert_eq!(record::get_coord(r, "Location.Y"), 495 * U);
    let designator = doc.records().find(|r| kind(r) == "32").unwrap();
    assert_eq!(record::get_coord(designator, "Location.X"), 210 * U);
    assert_eq!(record::get_coord(designator, "Location.Y"), 505 * U);
    // Entries have no location: unchanged.
    let entry = doc.records().position(|r| kind(r) == "16").unwrap();
    assert!(doc.unchanged(Place::FileHeader(entry)));

    doc.translate(Place::Additional(4), U, 2 * U);
    let harness = doc.get(Place::Additional(4)).unwrap();
    assert_eq!(kind(harness), "218");
    assert_eq!(record::get_coord(harness, "X2"), 601 * U);
    assert_eq!(record::get_coord(harness, "Y1"), 292 * U);
    assert!(doc.unchanged(Place::Additional(0)));
}

#[test]
fn insert_goes_before_automatic_junctions_and_takes_next_ordinals() {
    let mut doc = document(&sample());
    // An automatic junction at the end of the stream.
    let mut junction = record::new_record("29");
    record::push(&mut junction, "IndexInSheet", "-1");
    record::push(&mut junction, "OwnerPartId", "-1");
    doc.file_header.entries.push(Entry::new(junction));
    let last = doc.last_ordinal();

    let mut add = SchDoc::with_fonts(SheetSettings::default(), doc.fonts());
    add.add_net_label((0, 50 * U), "NEW", 0);
    add.add_harness_connector(&HarnessConnector {
        location: (0, 0),
        size: (60 * U, 40 * U),
        primary_position: 10 * U,
        harness_type: String::new(),
        entries: vec![("X".to_string(), 10 * U)],
    });
    let places = doc.insert(add.new_groups());
    let label = doc.get(places[0]).unwrap();
    assert_eq!(kind(label), "25");
    assert_eq!(record::get_int(label, "IndexInSheet"), last + 1);
    let n = doc.file_header.entries.len();
    assert_eq!(kind(&doc.file_header.entries[n - 1].record), "29");
    assert_eq!(places[1], Place::Additional(5));
    let connector = doc.get(places[1]).unwrap();
    assert_eq!(record::get_int(connector, "IndexInSheet"), last + 2);
    let entry = doc.get(Place::Additional(6)).unwrap();
    assert_eq!(record::get(entry, "OwnerIndex"), Some("5"));
    assert!(record::get_bool(entry, "OwnerIndexAdditionalList"));
    assert_eq!(doc.owner(Place::Additional(6)), Some(5));
    assert_eq!(doc.span(Place::Additional(5)), 5..8);
}

#[test]
fn upper_case_files_get_upper_case_keys() {
    let mut doc = document(&sample());
    let header = doc.file_header.header.record_mut();
    for (k, _) in header.iter_mut() {
        if k == "Weight" {
            *k = "WEIGHT".to_string();
        }
    }
    assert!(doc.upper_case_keys());
    let mut add = SchDoc::new(SheetSettings::default());
    add.add_net_label((0, 0), "UP", 0);
    let places = doc.insert(add.new_groups());
    let label = doc.get(places[0]).unwrap();
    assert!(label.iter().all(|(k, _)| k == &k.to_ascii_uppercase()));
    let image = rewrite(&mut doc);
    let again = Document::read(std::io::Cursor::new(image)).unwrap();
    assert!(again.upper_case_keys());
    assert_eq!(
        record::get(&again.file_header.header.record, "WEIGHT").map(str::to_string),
        Some(again.file_header.entries.len().to_string())
    );
}

#[test]
fn append_fonts_extends_the_table() {
    let mut doc = document(&sample());
    let before = doc.fonts();
    let mut font = before[0].clone();
    font.size += 2;
    doc.append_fonts(&[font.clone()]);
    let after = doc.fonts();
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after.last(), Some(&font));
    let sheet = doc.get(Place::FileHeader(0)).unwrap();
    assert_eq!(
        record::get_int(sheet, "FontIdCount"),
        i64::try_from(after.len()).unwrap()
    );
}

#[test]
fn long_point_lists_move_and_delete_with_their_continuations() {
    let mut sheet = SchDoc::new(SheetSettings::default());
    let points: Vec<(Raw, Raw)> = (0..60).map(|i| (i * 10 * U, (i % 2) * 10 * U)).collect();
    sheet.add_wire(&points).unwrap();
    sheet.add_net_label((0, 0), "N", 0);
    let mut doc = document(&sheet);
    let wire = doc.records().position(|r| kind(r) == "27").unwrap();
    let span = doc.span(Place::FileHeader(wire));
    assert_eq!(span.len(), 2, "main record and one continuation");
    doc.translate(Place::FileHeader(wire), U, 0);
    let main = doc.get(Place::FileHeader(wire)).unwrap();
    assert_eq!(record::get_coord(main, "EX60"), 591 * U);
    let continuation = doc.get(Place::FileHeader(wire + 1)).unwrap();
    assert_eq!(record::get_coord(continuation, "X1"), 491 * U);
    doc.delete(&BTreeSet::from([Place::FileHeader(wire)]));
    assert!(doc.records().all(|r| kind(r) != "27"));
    assert!(doc.records().any(|r| kind(r) == "25"));
}

#[test]
fn rejects_non_schematics() {
    let mut image = std::io::Cursor::new(Vec::new());
    {
        let mut cfb = crate::altium::create_ole(&mut image).unwrap();
        let mut data = Vec::new();
        crate::altium::schlib::writer::write_text_record(&mut data, "|HEADER=Other").unwrap();
        crate::altium::write_stream(&mut cfb, "/FileHeader", &data).unwrap();
        cfb.flush().unwrap();
    }
    image.set_position(0);
    assert!(Document::read(image).is_err());
    assert!(Stream::parse(&[5, 0, 0, 0, b'a'], "X").is_err());
    assert!(Stream::parse(&[], "X").is_err());
}

#[test]
fn insert_child_shifts_later_owners() {
    let mut doc = document(&sample());
    let symbol = doc.records().position(|r| kind(r) == "15").unwrap();
    let mut entry = record::new_record("16");
    record::push(&mut entry, "OwnerPartId", "-1");
    record::push(&mut entry, "Name", "C");
    let at = doc.insert_child(Place::FileHeader(symbol), entry, Some("32"));
    // Before the designator, after the two entries.
    assert_eq!(at, Place::FileHeader(symbol + 3));
    assert_eq!(doc.owner(at), Some(symbol));
    assert_eq!(doc.span(Place::FileHeader(symbol)).len(), 6);
    // A child of the connector in Additional.
    let mut e = record::new_record("216");
    record::push(&mut e, "Name", "D2");
    let at = doc.insert_child(Place::Additional(0), e, Some("217"));
    assert_eq!(at, Place::Additional(3));
    assert_eq!(doc.owner(at), Some(0));
    assert_eq!(doc.span(Place::Additional(0)), 0..5);
    let kinds: Vec<&str> = doc.additional_records().map(kind).collect();
    assert_eq!(kinds, ["215", "216", "216", "216", "217", "218"]);
}
