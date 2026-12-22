//! Tests for the `write_schdoc` tool.

use serde_json::{json, Value};

use crate::mcp::tools::test_support::{
    create_test_schlib, create_test_server, get_result_text, parse_result_json, test_temp_dir,
};

/// The echoed tip of pin `designator` of the first component in `result`.
fn tip(result: &Value, component: usize, designator: &str) -> (f64, f64) {
    let pin = result["components"][component]["pins"]
        .as_array()
        .expect("pins")
        .iter()
        .find(|p| p["designator"] == designator)
        .unwrap_or_else(|| panic!("pin {designator} missing: {result}"));
    (
        pin["tip"][0].as_f64().expect("tip x"),
        pin["tip"][1].as_f64().expect("tip y"),
    )
}

#[test]
fn missing_or_wrong_filepath_is_refused() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());

    let result = server.call_write_schdoc(&json!({}));
    assert!(result.is_error);
    assert_eq!(
        get_result_text(&result),
        "Missing required parameter: filepath"
    );

    let path = dir.path().join("sheet.SchLib");
    let result = server.call_write_schdoc(&json!({ "filepath": path.to_str().unwrap() }));
    assert!(result.is_error);
    assert!(get_result_text(&result).contains(".SchDoc"));
}

#[test]
fn a_path_outside_the_sandbox_is_refused() {
    let dir = test_temp_dir();
    let other = test_temp_dir();
    let server = create_test_server(dir.path());
    let path = other.path().join("sheet.SchDoc");
    let result = server.call_write_schdoc(&json!({ "filepath": path.to_str().unwrap() }));
    assert!(result.is_error);
    assert!(!path.exists());
}

#[test]
fn an_empty_sheet_is_written() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let path = dir.path().join("empty.SchDoc");
    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "sheet": { "size": "A3", "parameters": { "Title": "Empty" } }
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let bytes = std::fs::read(&path).expect("written");
    assert_eq!(
        &bytes[..8],
        &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
    );
}

#[test]
fn a_dry_run_reports_pins_and_writes_nothing() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let path = dir.path().join("dry.SchDoc");
    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "dry_run": true,
        "components": [{
            "library_path": lib.to_str().unwrap(), "name": "RESISTOR",
            "designator": "R1", "x": 300, "y": 400
        }]
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let json = parse_result_json(&result);
    assert_eq!(json["status"], "dry_run");
    assert_eq!(json["components"][0]["designator"], "R1");
    assert_eq!(json["components"][0]["pins"].as_array().unwrap().len(), 2);
    assert!(!path.exists());
    // Both pins are free.
    assert_eq!(json["unconnected_pins"], json!(["R1.1", "R1.2"]));
}

#[test]
fn rotation_turns_the_pin_tips() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let path = dir.path().join("rot.SchDoc");
    let place = |rotation: i64| {
        let result = server.call_write_schdoc(&json!({
            "filepath": path.to_str().unwrap(),
            "dry_run": true,
            "components": [{
                "library_path": lib.to_str().unwrap(), "name": "RESISTOR",
                "designator": "R1", "x": 300, "y": 400, "rotation": rotation
            }]
        }));
        assert!(!result.is_error, "{}", get_result_text(&result));
        parse_result_json(&result)
    };
    let flat = place(0);
    let (x0, y0) = tip(&flat, 0, "1");
    let upright = place(90);
    let (x1, y1) = tip(&upright, 0, "1");
    // Rotating 90° anticlockwise about (300, 400): (dx, dy) -> (-dy, dx).
    assert!((x1 - (300.0 - (y0 - 400.0))).abs() < 1e-9);
    assert!((y1 - (400.0 + (x0 - 300.0))).abs() < 1e-9);
    assert_eq!(upright["components"][0]["pins"][0]["direction"], "down");
}

#[test]
fn wires_power_ports_and_labels_make_nets() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let path = dir.path().join("nets.SchDoc");
    let lib_path = lib.to_str().unwrap();

    // Find the pin tips first, as an agent would.
    let probe = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "dry_run": true,
        "components": [
            { "library_path": lib_path, "name": "RESISTOR", "designator": "R1", "x": 300, "y": 400 },
            { "library_path": lib_path, "name": "CAPACITOR", "designator": "C1", "x": 500, "y": 400 }
        ]
    }));
    let probe = parse_result_json(&probe);
    let (r2x, r2y) = tip(&probe, 0, "2");
    let (c1x, c1y) = tip(&probe, 1, "1");
    let (r1x, r1y) = tip(&probe, 0, "1");
    let (c2x, c2y) = tip(&probe, 1, "2");

    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "components": [
            { "library_path": lib_path, "name": "RESISTOR", "designator": "R1",
              "comment": "10k", "x": 300, "y": 400 },
            { "library_path": lib_path, "name": "CAPACITOR", "designator": "C1",
              "comment": "100n", "x": 500, "y": 400 }
        ],
        "wires": [ { "points": [[r2x, r2y], [c1x, c1y]] } ],
        "net_labels": [ { "text": "MID", "x": r2x, "y": r2y } ],
        "power_ports": [
            { "net": "VCC", "x": r1x, "y": r1y },
            { "net": "GND", "x": c2x, "y": c2y, "style": "power_ground" }
        ]
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let json = parse_result_json(&result);
    assert_eq!(json["status"], "success");
    let nets = json["nets"].as_array().unwrap();
    let net = |name: &str| {
        nets.iter()
            .find(|n| n["name"] == name)
            .unwrap_or_else(|| panic!("net {name} missing: {json}"))["pins"]
            .clone()
    };
    assert_eq!(net("MID"), json!(["C1.1", "R1.2"]));
    assert_eq!(net("VCC"), json!(["R1.1"]));
    assert_eq!(net("GND"), json!(["C1.2"]));
    assert_eq!(json["unconnected_pins"], json!([]));
    assert!(path.exists());
}

#[test]
fn an_existing_file_needs_overwrite_and_is_backed_up() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let path = dir.path().join("again.SchDoc");
    let args = json!({ "filepath": path.to_str().unwrap() });
    assert!(!server.call_write_schdoc(&args).is_error);

    let result = server.call_write_schdoc(&args);
    assert!(result.is_error);
    assert!(get_result_text(&result).contains("overwrite"));

    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(), "overwrite": true
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let json = parse_result_json(&result);
    let backup = json["backup"].as_str().expect("a backup path");
    assert!(std::path::Path::new(backup).exists());
}

#[test]
fn bad_input_is_refused_without_writing() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let path = dir.path().join("bad.SchDoc");
    let lib_path = lib.to_str().unwrap();
    let file = path.to_str().unwrap();

    let cases = [
        // Unknown symbol.
        json!({ "filepath": file, "components": [
            { "library_path": lib_path, "name": "NOPE", "x": 0, "y": 0 } ] }),
        // Unknown key.
        json!({ "filepath": file, "components": [
            { "library_path": lib_path, "name": "RESISTOR", "x": 0, "y": 0, "rotate": 90 } ] }),
        // Rotation off the quarter turns.
        json!({ "filepath": file, "components": [
            { "library_path": lib_path, "name": "RESISTOR", "x": 0, "y": 0, "rotation": 45 } ] }),
        // Part that the symbol lacks.
        json!({ "filepath": file, "components": [
            { "library_path": lib_path, "name": "RESISTOR", "x": 0, "y": 0, "part": 2 } ] }),
        // Duplicate designator.
        json!({ "filepath": file, "components": [
            { "library_path": lib_path, "name": "RESISTOR", "designator": "R1", "x": 0, "y": 0 },
            { "library_path": lib_path, "name": "RESISTOR", "designator": "R1", "x": 100, "y": 0 } ] }),
        // A wire needs two distinct points.
        json!({ "filepath": file, "wires": [ { "points": [[0, 0]] } ] }),
        json!({ "filepath": file, "wires": [ { "points": [[0, 0], [0, 0]] } ] }),
        // Unknown power port style.
        json!({ "filepath": file, "power_ports": [ { "net": "VCC", "x": 0, "y": 0, "style": "zigzag" } ] }),
    ];
    for case in &cases {
        let result = server.call_write_schdoc(case);
        assert!(result.is_error, "accepted {case}");
        assert!(!path.exists(), "wrote the file for {case}");
    }
}

#[test]
fn geometry_problems_are_warned_about() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let path = dir.path().join("warn.SchDoc");
    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "dry_run": true,
        "wires": [ { "points": [[100, 100], [205, 100]] } ],
        "net_labels": [ { "text": "LOST", "x": 400, "y": 400 } ]
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let warnings = parse_result_json(&result)["warnings"].to_string();
    assert!(warnings.contains("grid"), "{warnings}");
    assert!(warnings.contains("LOST"), "{warnings}");
}

#[test]
fn a_multi_part_component_with_parts_left_off_is_warned_about() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("dual.SchLib");
    let mut library = crate::altium::SchLib::new();
    let mut symbol = crate::altium::schlib::Symbol::new("DUAL");
    symbol.designator = "U?".to_string();
    symbol.part_count = 2;
    for part in 1..=2 {
        let mut pin = crate::altium::schlib::Pin::new(
            "A",
            part.to_string(),
            -10,
            0,
            10,
            crate::altium::schlib::PinOrientation::Left,
        );
        pin.owner_part_id = part;
        symbol.add_pin(pin);
    }
    library.add(symbol);
    library.save(&lib).expect("library");
    let result = server.call_write_schdoc(&json!({
        "filepath": dir.path().join("dual.SchDoc").to_str().unwrap(),
        "dry_run": true,
        "components": [
            { "library_path": lib.to_str().unwrap(), "name": "DUAL", "designator": "U1", "x": 100, "y": 100 }
        ]
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let warnings = parse_result_json(&result)["warnings"].to_string();
    assert!(
        warnings.contains("U1 (DUAL) has unused part(s) 2"),
        "{warnings}"
    );
}

#[test]
fn graphics_frames_vertical_ports_and_long_descriptions() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("long.SchLib");
    let mut library = crate::altium::SchLib::new();
    let mut symbol = crate::altium::schlib::Symbol::new("LONG");
    symbol.designator = "U?".to_string();
    symbol.description = "x".repeat(300);
    symbol.add_pin(crate::altium::schlib::Pin::new(
        "A",
        "1",
        0,
        0,
        10,
        crate::altium::schlib::PinOrientation::Down,
    ));
    library.add(symbol);
    library.save(&lib).expect("library");

    let path = dir.path().join("objects.SchDoc");
    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "components": [
            { "library_path": lib.to_str().unwrap(), "name": "LONG", "designator": "U1",
              "x": 100, "y": 200, "text_positions": { "Designator": [120, 210] } }
        ],
        "ports": [
            { "name": "IN", "x": 100, "y": 140, "width": 50, "orientation": "vertical", "arrows": "top" }
        ],
        "lines": [ { "points": [[300, 300], [400, 300], [400, 350]], "line_width": 2 } ],
        "rectangles": [ { "x1": 290, "y1": 290, "x2": 420, "y2": 360, "fill_color": 12_632_256 } ],
        "text_frames": [ { "x1": 500, "y1": 300, "x2": 700, "y2": 360, "text": "Note\nline two" } ]
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let json = parse_result_json(&result);
    // The pin's tip (100, 190) is the vertical port's top end (100, 140 + 50).
    let tip = tip(&json, 0, "1");
    assert_eq!(tip, (100.0, 190.0));
    let net = &json["nets"][0];
    assert_eq!(net["ports"], json!(["IN"]));
    assert_eq!(net["pins"], json!(["U1.1"]));
    let warnings = json["warnings"].to_string();
    assert!(
        warnings.contains("description is 300 characters"),
        "{warnings}"
    );

    // Bad graphics are refused.
    for bad in [
        json!({ "lines": [ { "points": [[0, 0]] } ] }),
        json!({ "rectangles": [ { "x1": 0, "y1": 0, "x2": 0, "y2": 10 } ] }),
        json!({ "text_frames": [ { "x1": 0, "y1": 0, "x2": 10, "y2": 10, "text": "" } ] }),
        json!({ "ports": [ { "name": "P", "x": 0, "y": 0, "orientation": "vertical", "arrows": "left" } ] }),
        json!({ "lines": [ { "points": [[0, 0], [5, 0]], "line_width": 4 } ] }),
    ] {
        let mut args = bad.clone();
        args["filepath"] = json!(dir.path().join("bad.SchDoc").to_str().unwrap());
        assert!(server.call_write_schdoc(&args).is_error, "accepted {bad}");
    }
}

#[test]
fn a_typed_port_takes_its_arrows_from_its_io_type() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let path = dir.path().join("ports.SchDoc");
    let result = server.call_write_schdoc(&json!({
        "filepath": path.to_str().unwrap(),
        "ports": [
            { "name": "EN", "x": 100, "y": 100, "io_type": "input", "arrows": "right" },
            { "name": "FREE", "x": 100, "y": 200, "arrows": "left" }
        ]
    }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    let warnings = parse_result_json(&result)["warnings"].to_string();
    assert!(
        warnings.contains("ports[0]: 'arrows' is ignored"),
        "{warnings}"
    );
    assert!(!warnings.contains("ports[1]"), "{warnings}");

    let read = server.call_read_schdoc(&json!({ "filepath": path.to_str().unwrap() }));
    let ports = parse_result_json(&read)["ports"].clone();
    assert_eq!(ports[0]["arrows"], "none");
    assert_eq!(ports[1]["arrows"], "left");
}
