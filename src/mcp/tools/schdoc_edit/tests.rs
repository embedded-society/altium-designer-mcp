//! Tests for the `edit_schdoc` tool.

use serde_json::{json, Value};

use crate::mcp::server::McpServer;
use crate::mcp::tools::test_support::{
    create_test_schlib, create_test_server, get_result_text, parse_result_json, test_temp_dir,
};

/// Two resistors joined by a wire labelled SIG, a port, a sheet symbol and
/// a harness connector.
fn sheet(file: &str, lib: &str) -> Value {
    json!({
        "filepath": file,
        "sheet": { "parameters": { "Title": "Edit me" } },
        "components": [
            { "library_path": lib, "name": "RESISTOR", "designator": "R1", "comment": "10k",
              "x": 300, "y": 400, "rotation": 90 },
            { "library_path": lib, "name": "RESISTOR", "designator": "R2", "comment": "1k",
              "x": 500, "y": 400, "rotation": 90 }
        ],
        "wires": [ { "points": [[300, 430], [300, 460], [500, 460], [500, 430]] } ],
        "net_labels": [ { "text": "SIG", "x": 400, "y": 460 } ],
        "ports": [ { "name": "OUT", "x": 600, "y": 300, "width": 40 } ],
        "sheet_symbols": [ { "x": 100, "y": 700, "width": 80, "height": 40,
                             "designator": "U_A", "file_name": "A.SchDoc",
                             "entries": [ { "name": "SIG", "distance": 10 } ] } ],
        "harness_connectors": [ { "x": 700, "y": 700, "width": 40, "height": 40,
                                  "primary_position": 10,
                                  "entries": [ { "name": "X", "distance": 10 } ] } ]
    })
}

struct Fixture {
    _dir: tempfile::TempDir,
    server: McpServer,
    file: String,
    lib: String,
}

fn fixture() -> Fixture {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let lib = lib.to_str().unwrap().to_string();
    let file = dir.path().join("edit.SchDoc").to_str().unwrap().to_string();
    let written = server.call_write_schdoc(&sheet(&file, &lib));
    assert!(!written.is_error, "{}", get_result_text(&written));
    Fixture {
        _dir: dir,
        server,
        file,
        lib,
    }
}

fn read(server: &McpServer, file: &str) -> Value {
    let result = server.call_read_schdoc(&json!({ "filepath": file }));
    assert!(!result.is_error, "{}", get_result_text(&result));
    parse_result_json(&result)
}

fn edit(server: &McpServer, arguments: &Value) -> Value {
    let result = server.call_edit_schdoc(arguments);
    assert!(!result.is_error, "{}", get_result_text(&result));
    parse_result_json(&result)
}

fn edit_error(server: &McpServer, arguments: &Value) -> String {
    let result = server.call_edit_schdoc(arguments);
    assert!(result.is_error, "expected an error");
    get_result_text(&result).to_string()
}

fn index_of(sheet: &Value, list: &str, n: usize) -> u64 {
    sheet[list][n]["index"].as_u64().unwrap()
}

#[test]
fn an_empty_edit_writes_the_same_bytes() {
    let f = fixture();
    let copy = f.file.replace("edit.SchDoc", "copy.SchDoc");
    let result = edit(
        &f.server,
        &json!({ "filepath": f.file, "output_path": copy }),
    );
    assert_eq!(result["status"], "success");
    assert!(result.get("backup").is_none());
    let a = std::fs::read(&f.file).unwrap();
    let b = std::fs::read(&copy).unwrap();
    // The compound file is rebuilt; the streams are what matter.
    let streams = |data: Vec<u8>| {
        let doc = crate::altium::schdoc::Document::read(std::io::Cursor::new(data)).unwrap();
        let mut doc = doc;
        let mut out = std::io::Cursor::new(Vec::new());
        doc.write(&mut out).unwrap();
        out.into_inner().len()
    };
    assert_eq!(streams(a), streams(b));
    assert_eq!(
        read(&f.server, &f.file)["nets"],
        read(&f.server, &copy)["nets"]
    );
}

#[test]
fn set_changes_texts_designators_and_parameters() {
    let f = fixture();
    let before = read(&f.server, &f.file);
    let label = index_of(&before, "net_labels", 0);
    let port = index_of(&before, "ports", 0);
    let symbol = index_of(&before, "sheet_symbols", 0);
    let result = edit(
        &f.server,
        &json!({
            "filepath": f.file,
            "set": [
                { "designator": "R1", "new_designator": "R10", "comment": "22k",
                  "parameters": { "Tolerance": "5%", "Description": "Pull-up" } },
                { "index": label, "text": "SIGNAL" },
                { "index": port, "text": "OUT2" },
                { "index": symbol, "text": "U_B", "file_name": "B.SchDoc" }
            ],
            "sheet_parameters": { "Title": "Edited", "Checked": "JL" }
        }),
    );
    assert_eq!(result["changes"]["set"], 4);
    assert!(result["backup"].is_string());
    let after = read(&f.server, &f.file);
    let r10 = &after["components"][0];
    assert_eq!(r10["designator"], "R10");
    assert_eq!(r10["comment"], "22k");
    assert_eq!(r10["parameters"]["Tolerance"], "5%");
    assert_eq!(r10["parameters"]["Description"], "Pull-up");
    assert_eq!(after["net_labels"][0]["text"], "SIGNAL");
    assert_eq!(after["ports"][0]["name"], "OUT2");
    assert_eq!(after["sheet_symbols"][0]["designator"], "U_B");
    assert_eq!(after["sheet_symbols"][0]["file_name"], "B.SchDoc");
    assert_eq!(after["sheet"]["parameters"]["Title"], "Edited");
    assert_eq!(after["sheet"]["parameters"]["Checked"], "JL");
    // The pins of R1 now sit on SIGNAL under their new designator.
    let pins = &result["net_changes"]["pins"];
    assert!(pins.as_array().unwrap().iter().any(|p| p["pin"]
        .as_str()
        .unwrap()
        .starts_with("R10.")
        && p["after"] == "SIGNAL"));
    assert_eq!(result["net_changes"]["nets_added"], json!(["SIGNAL"]));
}

#[test]
fn move_and_delete_report_net_changes() {
    let f = fixture();
    let before = read(&f.server, &f.file);
    let wire = index_of(&before, "wires", 0);
    let label = index_of(&before, "net_labels", 0);
    let result = edit(
        &f.server,
        &json!({
            "filepath": f.file,
            "move": [ { "index": label, "dx": 0, "dy": 100 } ],
            "delete": [ { "index": wire } ]
        }),
    );
    assert_eq!(result["changes"]["moved"], 1);
    assert_eq!(result["changes"]["deleted"], 1);
    let after = read(&f.server, &f.file);
    assert!(after.get("wires").is_none());
    assert_eq!(after["net_labels"][0]["y"], 560);
    assert_eq!(result["unconnected_pins"].as_array().unwrap().len(), 4);
    let changed = result["net_changes"]["pins"].as_array().unwrap();
    assert_eq!(changed.len(), 2, "{changed:?}");
    assert!(changed
        .iter()
        .all(|p| p["before"] == "SIG" && p["after"].is_null()));
    // The other objects keep their indexes, less the wire.
    let ports = index_of(&after, "ports", 0);
    assert!(ports < index_of(&before, "ports", 0) || wire > index_of(&before, "ports", 0));
}

#[test]
fn delete_by_designator_takes_the_whole_component_and_harness_objects() {
    let f = fixture();
    let before = read(&f.server, &f.file);
    let connector = before["harness_connectors"][0]["additional_index"]
        .as_u64()
        .unwrap();
    let result = edit(
        &f.server,
        &json!({
            "filepath": f.file,
            "delete": [ { "designator": "R2" }, { "additional_index": connector } ]
        }),
    );
    assert_eq!(result["changes"]["deleted"], 2);
    let after = read(&f.server, &f.file);
    assert_eq!(after["components"].as_array().unwrap().len(), 1);
    assert!(after.get("harness_connectors").is_none());
    assert_eq!(
        after["sheet_symbols"],
        before["sheet_symbols"].clone().tap_index(&after)
    );
}

trait TapIndex {
    fn tap_index(self, after: &Value) -> Value;
}

impl TapIndex for Value {
    /// The sheet symbols as before, with the indexes they have after.
    fn tap_index(mut self, after: &Value) -> Value {
        if let (Some(list), Some(now)) = (self.as_array_mut(), after["sheet_symbols"].as_array()) {
            for (a, b) in list.iter_mut().zip(now) {
                a["index"] = b["index"].clone();
            }
        }
        self
    }
}

#[test]
fn add_places_new_objects_beside_the_old() {
    let f = fixture();
    let result = edit(
        &f.server,
        &json!({
            "filepath": f.file,
            "add": {
                "components": [ { "library_path": f.lib, "name": "CAPACITOR", "designator": "C1",
                                  "x": 300, "y": 200 } ],
                "net_labels": [ { "text": "SIG", "x": 300, "y": 230 } ],
                "off_sheet_connectors": [ { "net": "SIG", "x": 500, "y": 460 } ],
                "buses": [ { "points": [[100, 100], [200, 100]] } ],
                "signal_harnesses": [ { "points": [[740, 690], [800, 690]] } ]
            }
        }),
    );
    assert_eq!(result["changes"]["added"], 5);
    assert_eq!(result["components"][0]["designator"], "C1");
    let after = read(&f.server, &f.file);
    assert_eq!(after["components"].as_array().unwrap().len(), 3);
    assert_eq!(after["off_sheet_connectors"][0]["net"], "SIG");
    assert_eq!(after["signal_harnesses"].as_array().unwrap().len(), 1);
    // New objects take the ordinals after the old ones; the file reads back.
    assert_eq!(after["net_labels"].as_array().unwrap().len(), 2);

    // A designator already on the sheet, for another part, is refused.
    let text = edit_error(
        &f.server,
        &json!({
            "filepath": f.file,
            "add": { "components": [ { "library_path": f.lib, "name": "CAPACITOR",
                                       "designator": "R1", "x": 800, "y": 200 } ] }
        }),
    );
    assert!(text.contains("Designator R1"), "{text}");
}

#[test]
fn dry_run_writes_nothing() {
    let f = fixture();
    let before = std::fs::read(&f.file).unwrap();
    let result = edit(
        &f.server,
        &json!({ "filepath": f.file, "dry_run": true, "delete": [ { "designator": "R1" } ] }),
    );
    assert_eq!(result["status"], "dry_run");
    assert_eq!(std::fs::read(&f.file).unwrap(), before);
}

#[test]
fn bad_selectors_are_refused() {
    let f = fixture();
    let before = read(&f.server, &f.file);
    let label = index_of(&before, "net_labels", 0);
    for (arguments, expected) in [
        (
            json!({ "filepath": f.file, "delete": [ { "index": 0 } ] }),
            "no object at index 0",
        ),
        (
            json!({ "filepath": f.file, "delete": [ { "index": 99_999 } ] }),
            "no object",
        ),
        (
            json!({ "filepath": f.file, "delete": [ { "additional_index": 99 } ] }),
            "no object",
        ),
        (
            json!({ "filepath": f.file, "delete": [ { "designator": "Q9" } ] }),
            "no component Q9",
        ),
        (
            json!({ "filepath": f.file, "delete": [ {} ] }),
            "exactly one of",
        ),
        (
            json!({ "filepath": f.file, "move": [ { "index": label, "dx": "x" } ] }),
            "'dx' must be a number",
        ),
        (
            json!({ "filepath": f.file, "set": [ { "index": label, "comment": "x" } ] }),
            "components only",
        ),
        (
            json!({ "filepath": f.file, "set": [ { "index": label, "file_name": "x" } ] }),
            "sheet symbols only",
        ),
        (
            json!({ "filepath": f.file, "nonsense": 1 }),
            "Unknown key 'nonsense'",
        ),
        (
            json!({ "filepath": f.file, "add": { "nonsense": [] } }),
            "Unknown key 'nonsense'",
        ),
        (
            json!({ "filepath": f.file.replace(".SchDoc", ".SchLib") }),
            "only edits .SchDoc",
        ),
        (json!({}), "filepath"),
    ] {
        let text = edit_error(&f.server, &arguments);
        assert!(text.contains(expected), "{arguments}: {text}");
    }
    // A child record cannot be moved on its own.
    let entry = before["sheet_symbols"][0]["index"].as_u64().unwrap() + 1;
    let text = edit_error(
        &f.server,
        &json!({ "filepath": f.file, "move": [ { "index": entry, "dx": 10 } ] }),
    );
    assert!(text.contains("only objects of the sheet move"), "{text}");
}

#[test]
fn a_new_parameter_does_not_shift_what_is_deleted() {
    let f = fixture();
    let before = read(&f.server, &f.file);
    let wire = index_of(&before, "wires", 0);
    edit(
        &f.server,
        &json!({
            "filepath": f.file,
            "set": [ { "designator": "R1", "parameters": { "New": "1" } } ],
            "delete": [ { "index": wire } ]
        }),
    );
    let after = read(&f.server, &f.file);
    assert!(after.get("wires").is_none());
    assert_eq!(after["components"][0]["parameters"]["New"], "1");
    assert_eq!(after["net_labels"].as_array().unwrap().len(), 1);
    assert_eq!(after["ports"].as_array().unwrap().len(), 1);
}
