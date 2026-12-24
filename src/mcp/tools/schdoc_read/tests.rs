//! Tests for the `read_schdoc` tool, chiefly the round trip
//! `write_schdoc` → `read_schdoc` → `write_schdoc`.

use serde_json::{json, Value};

use crate::mcp::tools::test_support::{
    create_test_schlib, create_test_server, get_result_text, parse_result_json, test_temp_dir,
};

/// A sheet with one of everything `write_schdoc` writes.
fn full_sheet(file: &str, lib: &str) -> Value {
    json!({
        "filepath": file,
        "sheet": { "size": "A3", "orientation": "portrait", "snap_grid": 5, "visible_grid": 10,
                   "border": true, "title_block": false,
                   "parameters": { "Title": "Round trip", "Revision": "B", "Customer": "Ω Ltd" } },
        "components": [
            { "library_path": lib, "name": "RESISTOR", "designator": "R1", "comment": "10k",
              "x": 300, "y": 400, "rotation": 90, "parameters": { "Tolerance": "1%" } },
            { "library_path": lib, "name": "CAPACITOR", "designator": "C1", "comment": "100n",
              "x": 500, "y": 400, "mirrored": true }
        ],
        "wires": [ { "points": [[300, 430], [300, 460], [470, 460]] } ],
        "net_labels": [ { "text": "S\\EL\\", "x": 300, "y": 460, "rotation": 0 } ],
        "power_ports": [
            { "net": "GND", "x": 300, "y": 370, "style": "power_ground", "direction": "down", "show_net_name": false }
        ],
        "ports": [
            { "name": "OUT", "x": 530, "y": 400, "width": 40, "io_type": "output", "arrows": "none", "orientation": "horizontal",
              "harness_type": "Pair" },
            { "name": "UP", "x": 700, "y": 400, "width": 30, "orientation": "vertical", "arrows": "top_bottom", "io_type": "unspecified" }
        ],
        "junctions": [ { "x": 300, "y": 460 } ],
        "no_erc": [ { "x": 700, "y": 400 } ],
        "texts": [ { "text": "Note", "x": 100, "y": 100, "rotation": 90 } ],
        "lines": [ { "points": [[100, 200], [200, 200]], "line_width": 2, "color": 255 },
                   { "points": [[100, 210], [200, 210], [200, 260]], "line_width": 0, "color": 0 } ],
        "rectangles": [ { "x1": 90, "y1": 190, "x2": 210, "y2": 270, "line_width": 1,
                          "color": 16_711_680, "fill_color": 12_632_256 } ],
        "text_frames": [ { "x1": 600, "y1": 100, "x2": 800, "y2": 160, "text": "Two\nlines",
                           "border": true, "word_wrap": false, "alignment": "center" } ],
        "sheet_symbols": [ { "x": 100, "y": 800, "width": 100, "height": 60,
                             "designator": "U_Child", "file_name": "Child.SchDoc",
                             "entries": [
                                 { "name": "IN", "side": "left", "distance": 10, "io_type": "input" },
                                 { "name": "OUT", "side": "right", "distance": 15, "io_type": "output" },
                                 { "name": "BUS", "side": "bottom", "distance": 50, "io_type": "bidirectional",
                                   "harness_type": "Pair" }
                             ] } ],
        "off_sheet_connectors": [ { "net": "CLK", "x": 400, "y": 700, "style": "right", "direction": "left" } ],
        "buses": [ { "points": [[600, 600], [600, 700]] } ],
        "bus_entries": [ { "points": [[600, 650], [610, 660]] } ],
        "harness_connectors": [ { "x": 800, "y": 800, "width": 60, "height": 40, "primary_position": 10,
                                  "harness_type": "Pair",
                                  "entries": [ { "name": "P", "distance": 10 }, { "name": "N", "distance": 20 } ] } ],
        "signal_harnesses": [ { "points": [[860, 790], [900, 790]] } ]
    })
}

/// `value` without the `index` / `additional_index` keys `read_schdoc`
/// adds to each object.
fn strip(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(strip).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| *k != "index" && *k != "additional_index")
                .map(|(k, v)| (k.clone(), strip(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn read(server: &crate::mcp::server::McpServer, file: &str) -> Value {
    let result = server.call_read_schdoc(&json!({ "filepath": file }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    parse_result_json(&result)
}

#[test]
fn a_written_sheet_reads_back_as_written() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let file = dir.path().join("trip.SchDoc");
    let file = file.to_str().unwrap();
    let args = full_sheet(file, lib.to_str().unwrap());
    let written = server.call_write_schdoc(&args);
    assert!(!written.is_error, "{}", get_result_text(&written));
    let written = parse_result_json(&written);

    let back = read(&server, file);
    // Every object kind comes back as given, apart from what the writer
    // adds (pins, footprints) and the library path, which the sheet does
    // not record.
    for key in [
        "wires",
        "net_labels",
        "power_ports",
        "ports",
        "junctions",
        "no_erc",
        "texts",
        "lines",
        "rectangles",
        "text_frames",
        "sheet_symbols",
        "off_sheet_connectors",
        "buses",
        "bus_entries",
        "harness_connectors",
        "signal_harnesses",
    ] {
        assert_eq!(strip(&back[key]), args[key], "{key}");
        assert!(back[key][0]["index"].is_u64() || back[key][0]["additional_index"].is_u64());
    }
    assert_eq!(back["sheet"], args["sheet"]);
    for (i, given) in args["components"].as_array().unwrap().iter().enumerate() {
        let got = &back["components"][i];
        for key in ["name", "designator", "comment", "x", "y"] {
            assert_eq!(got[key], given[key], "component {i} {key}");
        }
        assert_eq!(
            got["rotation"],
            given.get("rotation").cloned().unwrap_or_else(|| json!(0))
        );
        assert_eq!(
            got["mirrored"],
            given.get("mirrored").cloned().unwrap_or(Value::Bool(false))
        );
        assert_eq!(got["source_library"], "lib.SchLib");
        assert_eq!(
            got["pins"], written["components"][i]["pins"],
            "component {i} pins"
        );
    }
    assert_eq!(back["components"][0]["parameters"]["Tolerance"], "1%");
    // The same geometry gives the same nets.
    assert_eq!(back["nets"], written["nets"]);
    assert_eq!(back["unconnected_pins"], written["unconnected_pins"]);
    assert!(back.get("other_objects").is_none());
}

#[test]
fn what_it_reads_writes_the_same_sheet_again() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let lib = lib.to_str().unwrap();
    let first = dir.path().join("first.SchDoc");
    let first = first.to_str().unwrap();
    assert!(!server.call_write_schdoc(&full_sheet(first, lib)).is_error);
    let mut back = read(&server, first);

    // Make the read sheet a write_schdoc call again.
    let second = dir.path().join("second.SchDoc");
    let second = second.to_str().unwrap();
    let object = back.as_object_mut().unwrap();
    for key in ["status", "nets", "unconnected_pins", "warnings"] {
        object.remove(key);
    }
    object.insert("filepath".into(), json!(second));
    for component in object["components"].as_array_mut().unwrap() {
        let c = component.as_object_mut().unwrap();
        for key in ["pins", "source_library", "footprint"] {
            c.remove(key);
        }
        c.insert("library_path".into(), json!(lib));
    }
    let rewritten = server.call_write_schdoc(&back);
    assert!(!rewritten.is_error, "{}", get_result_text(&rewritten));

    let a = read(&server, first);
    let b = read(&server, second);
    let mut a = a.as_object().unwrap().clone();
    let mut b = b.as_object().unwrap().clone();
    a.remove("filepath");
    b.remove("filepath");
    assert_eq!(a, b);
}

#[test]
fn bad_paths_and_other_files_are_refused() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let result = server.call_read_schdoc(&json!({}));
    assert_eq!(
        get_result_text(&result),
        "Missing required parameter: filepath"
    );

    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let result = server.call_read_schdoc(&json!({ "filepath": lib.to_str().unwrap() }));
    assert!(result.is_error);

    // A library renamed .SchDoc is not a sheet.
    let fake = dir.path().join("fake.SchDoc");
    std::fs::copy(&lib, &fake).unwrap();
    let result = server.call_read_schdoc(&json!({ "filepath": fake.to_str().unwrap() }));
    assert!(result.is_error, "{}", get_result_text(&result));

    let other = test_temp_dir();
    let outside = other.path().join("x.SchDoc");
    let result = server.call_read_schdoc(&json!({ "filepath": outside.to_str().unwrap() }));
    assert!(result.is_error);
}

#[test]
fn pins_can_be_left_out() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let file = dir.path().join("short.SchDoc");
    let file = file.to_str().unwrap();
    assert!(
        !server
            .call_write_schdoc(&full_sheet(file, lib.to_str().unwrap()))
            .is_error
    );
    let result = server.call_read_schdoc(&json!({ "filepath": file, "include_pins": false }));
    let json = parse_result_json(&result);
    assert!(json["components"][0].get("pins").is_none());
    assert!(!json["nets"].as_array().unwrap().is_empty());
}

#[test]
fn long_wires_and_escaped_texts_read_back_whole() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("long.SchDoc");
    let file = file.to_str().unwrap();
    let points: Vec<Value> = (0..60)
        .map(|i| json!([100 + i * 10, 100 + (i % 2) * 10]))
        .collect();
    let args = json!({
        "filepath": file,
        "sheet": { "size": "custom", "width": 1181.10236, "height": 787.40157 },
        "wires": [ { "points": points } ],
        "net_labels": [ { "text": "A|B", "x": 100, "y": 100 } ],
        "text_frames": [ { "x1": 600, "y1": 100, "x2": 800, "y2": 160, "text": "a~b\nc|d ~1" } ]
    });
    let written = server.call_write_schdoc(&args);
    assert!(!written.is_error, "{}", get_result_text(&written));
    let sheet = read(&server, file);
    // One wire with all 60 points: the continuation record is skipped.
    let wires = sheet["wires"].as_array().unwrap();
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0]["points"].as_array().unwrap().len(), 60);
    assert_eq!(wires[0]["points"][59], json!([690, 110]));
    assert_eq!(sheet["net_labels"][0]["text"], "A|B");
    assert_eq!(sheet["text_frames"][0]["text"], "a~b\nc|d ~1");
    assert_eq!(sheet["sheet"]["width"], json!(1181.10236));
}
