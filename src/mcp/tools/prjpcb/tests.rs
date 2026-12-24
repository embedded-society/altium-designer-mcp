//! Tests for `write_prjpcb` and `read_prjpcb`.

use serde_json::{json, Value};

use crate::mcp::tools::test_support::{
    create_test_schlib, create_test_server, get_result_text, parse_result_json, test_temp_dir,
};

fn ok(result: &crate::mcp::server::ToolCallResult) -> Value {
    assert!(!result.is_error, "{}", get_result_text(result));
    parse_result_json(result)
}

#[test]
fn a_hierarchical_project_reads_back_with_its_nets() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let lib = dir.path().join("lib.SchLib");
    create_test_schlib(&lib);
    let lib = lib.to_str().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();

    // Child: R1 between port IN and GND.
    ok(&server.call_write_schdoc(&json!({
        "filepath": path("Child.SchDoc"),
        "components": [ { "library_path": lib, "name": "RESISTOR", "designator": "R1",
                          "x": 300, "y": 400, "rotation": 90 } ],
        "wires": [ { "points": [[300, 430], [300, 460], [200, 460]] } ],
        "ports": [ { "name": "IN", "x": 150, "y": 460, "width": 50 } ],
        "power_ports": [ { "net": "GND", "x": 300, "y": 370, "style": "power_ground" } ]
    })));
    // Top: R2 wired to the entry IN of a symbol of Child.
    ok(&server.call_write_schdoc(&json!({
        "filepath": path("Top.SchDoc"),
        "components": [ { "library_path": lib, "name": "RESISTOR", "designator": "R2",
                          "x": 100, "y": 400, "rotation": 90 } ],
        "wires": [ { "points": [[100, 430], [100, 490], [300, 490]] } ],
        "net_labels": [ { "text": "SENSE", "x": 200, "y": 490 } ],
        "power_ports": [ { "net": "GND", "x": 100, "y": 370, "style": "power_ground" } ],
        "sheet_symbols": [ { "x": 300, "y": 500, "width": 100, "height": 50,
                             "designator": "U_Child", "file_name": "Child.SchDoc",
                             "entries": [ { "name": "IN", "distance": 10, "io_type": "input" } ] } ]
    })));
    let project = path("Board.PrjPcb");
    let written = ok(&server.call_write_prjpcb(&json!({
        "filepath": project,
        "documents": [path("Top.SchDoc"), path("Child.SchDoc"), path("Board.PcbDoc")],
        "options": { "allow_port_net_names": false }
    })));
    assert_eq!(
        written["documents"],
        json!(["Top.SchDoc", "Child.SchDoc", "Board.PcbDoc"])
    );
    assert!(written["warnings"][0]
        .as_str()
        .unwrap()
        .contains("Board.PcbDoc"));
    let text = std::fs::read_to_string(&project).unwrap();
    assert!(text.contains("AllowPortNetNames=0\r\n"));

    let read = ok(&server.call_read_prjpcb(&json!({ "filepath": project })));
    assert_eq!(read["mode"], "hierarchical");
    assert_eq!(read["hierarchy"][0]["path"], "Top.SchDoc");
    assert_eq!(read["hierarchy"][1]["path"], "Top.SchDoc/U_Child");
    assert_eq!(read["documents"][2]["schematic"], false);
    let nets = read["nets"].as_array().unwrap();
    let net = |name: &str| nets.iter().find(|n| n["name"] == name).cloned().unwrap();
    let sense = net("SENSE");
    assert_eq!(sense["pins"].as_array().unwrap().len(), 2, "{sense}");
    assert_eq!(sense["sheets"], json!(["Top.SchDoc", "Top.SchDoc/U_Child"]));
    assert_eq!(net("GND")["pins"].as_array().unwrap().len(), 2);

    // An existing project is kept unless overwrite is given.
    let again =
        server.call_write_prjpcb(&json!({ "filepath": project, "documents": ["Top.SchDoc"] }));
    assert!(again.is_error);
    let replaced = ok(&server.call_write_prjpcb(&json!({
        "filepath": project, "documents": ["Top.SchDoc"], "overwrite": true
    })));
    assert!(replaced["backup"].is_string());
}

#[test]
fn bad_arguments_are_refused() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let project = dir.path().join("x.PrjPcb");
    let project = project.to_str().unwrap();
    for (arguments, expected) in [
        (json!({}), "filepath"),
        (json!({ "filepath": project }), "documents"),
        (
            json!({ "filepath": project, "documents": [] }),
            "at least one",
        ),
        (
            json!({ "filepath": project, "documents": [1] }),
            "list of paths",
        ),
        (
            json!({ "filepath": project, "documents": ["a.SchDoc"], "options": { "x": true } }),
            "Unknown option",
        ),
        (
            json!({ "filepath": project, "documents": ["a.SchDoc"], "options": { "allow_port_net_names": 1 } }),
            "true or false",
        ),
        (
            json!({ "filepath": project, "documents": ["a.SchDoc"], "options": [] }),
            "must be an object",
        ),
        (
            json!({ "filepath": project.replace(".PrjPcb", ".txt"), "documents": ["a"] }),
            "only writes .PrjPcb",
        ),
    ] {
        let result = server.call_write_prjpcb(&arguments);
        assert!(result.is_error);
        assert!(get_result_text(&result).contains(expected), "{arguments}");
    }
    let result = server.call_read_prjpcb(&json!({ "filepath": project }));
    assert!(result.is_error);
    let result =
        server.call_read_prjpcb(&json!({ "filepath": project.replace(".PrjPcb", ".txt") }));
    assert!(get_result_text(&result).contains("only reads .PrjPcb"));
    let result = server.call_read_prjpcb(&json!({}));
    assert!(result.is_error);

    // A project naming missing and unreadable sheets still reads, with warnings.
    std::fs::write(dir.path().join("bad.SchDoc"), b"not a sheet").unwrap();
    std::fs::write(
        project,
        "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath=gone.SchDoc\r\n\r\n[Document2]\r\nDocumentPath=bad.SchDoc\r\n",
    )
    .unwrap();
    let read = ok(&server.call_read_prjpcb(&json!({ "filepath": project })));
    let warnings = read["warnings"].to_string();
    assert!(
        warnings.contains("gone.SchDoc: the file does not exist"),
        "{warnings}"
    );
    assert!(
        warnings.contains("bad.SchDoc: cannot read it"),
        "{warnings}"
    );
    assert_eq!(read["mode"], "flat");
}
