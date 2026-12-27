//! Regression tests across the MCP and compound file boundaries (#654).

use super::test_support::{
    assert_same_stream, component_streams, create_test_server, get_result_text, parse_result_json,
    test_temp_dir,
};
use crate::mcp::server::McpServer;
use serde_json::json;
use std::fs;

#[test]
fn append_keeps_fractional_arc_radii_and_the_original_symbol_stream() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Radii.SchLib");
    let arcs = [0.5, 1.5, 5.0].map(|r| {
        json!({
            "x": 0, "y": 0, "radius": 5, "secondary_radius": r,
            "start_angle": 15, "end_angle": 270
        })
    });
    let write = server.call_write_schlib(&json!({
        "filepath": file, "symbols": [{"name": "RADII", "elliptical_arcs": arcs}]
    }));
    assert!(!write.is_error, "{}", get_result_text(&write));
    let before = component_streams(&file);
    let data = String::from_utf8_lossy(&before["RADII"]["Data"]);
    let first = data
        .split("|RECORD=11|")
        .nth(1)
        .unwrap()
        .split('\0')
        .next()
        .unwrap();
    assert!(first.contains("SecondaryRadius_Frac=50000"));
    assert!(!first.contains("SecondaryRadius="));

    let read = server.call_read_schlib(&json!({"filepath": file}));
    let result = parse_result_json(&read);
    assert_eq!(result["status"], "success");
    assert!(result.get("read_warnings").is_none());
    for (i, radius) in [0.5, 1.5, 5.0].iter().enumerate() {
        assert_eq!(
            result["symbols"][0]["elliptical_arcs"][i]["secondary_radius"],
            *radius
        );
    }

    let append = server.call_write_schlib(&json!({
        "filepath": file, "append": true, "symbols": [{"name": "OTHER"}]
    }));
    assert!(!append.is_error, "{}", get_result_text(&append));
    let after = component_streams(&file);
    assert!(after.contains_key("OTHER"));
    assert_same_stream(
        "RADII/Data",
        before["RADII"].get("Data"),
        after["RADII"].get("Data"),
    );
}

/// Change only the record number of a line. The rest of the symbol remains
/// readable, so an unguarded append would appear to succeed.
fn partial_library(dir: &std::path::Path) -> std::path::PathBuf {
    let file = dir.join("Partial.SchLib");
    let write = create_test_server(dir).call_write_schlib(&json!({
        "filepath": file, "symbols": [{"name": "Control",
            "pins": [{"name":"SIG", "designator":"1", "x":0, "y":0, "length":10, "orientation":"left"}],
            "lines": [{"x1":0, "y1":0, "x2":20, "y2":10}]
        }]
    }));
    assert!(!write.is_error, "{}", get_result_text(&write));
    let mut data = component_streams(&file)["Control"]["Data"].clone();
    let line = b"|RECORD=13|";
    let start = data.windows(line.len()).position(|w| w == line).unwrap();
    data[start..start + line.len()].copy_from_slice(b"|RECORD=99|");
    let mut cfb = cfb::open_rw(&file).unwrap();
    crate::altium::write_stream(&mut cfb, "Control/Data", &data).unwrap();
    file
}

#[test]
fn partial_reads_warn_and_validation_explains_the_omission() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = partial_library(dir.path());
    let path = file.to_str().unwrap();
    let args = json!({"filepath": file, "component_name":"Control", "operation":"list"});
    let read = parse_result_json(&server.call_read_schlib(&args));
    assert_eq!(read["symbols"][0]["pins"][0]["name"], "SIG");
    for result in [
        read,
        parse_result_json(&server.call_list_components(&args)),
        parse_result_json(&server.call_get_component(&args)),
        parse_result_json(&server.call_render_symbol(&args)),
        parse_result_json(&server.call_manage_schlib_parameters(&args)),
        parse_result_json(&server.call_manage_schlib_footprints(&args)),
        parse_result_json(&server.call_component_exists(&json!({
            "filepath": file, "component_names": ["Control"]
        }))),
        parse_result_json(&McpServer::extract_schlib_style(path)),
        parse_result_json(&McpServer::export_schlib(path, "csv")),
    ] {
        assert_eq!(result["status"], "partial", "{result}");
        let warning = result["read_warnings"][0].as_str().unwrap();
        assert!(warning.contains("Control") && warning.contains("RECORD=99"));
    }
    let search = parse_result_json(&server.call_search_components(&json!({
        "filepaths": [file], "pattern": "Con*"
    })));
    assert_eq!(search["status"], "partial");
    assert_eq!(search["matches_found"], 1);
    assert!(search["errors"][0].as_str().unwrap().contains("RECORD=99"));
    for validation in [
        parse_result_json(&McpServer::validate_schlib(path)),
        McpServer::post_write_validation_schlib(path).unwrap(),
    ] {
        assert_eq!(validation["status"], "invalid");
        assert_eq!(validation["issues"][0]["kind"], "incomplete_read");
        assert!(validation["issues"][0]["issue"]
            .as_str()
            .unwrap()
            .contains("RECORD=99"));
    }
}

#[test]
fn partial_schlib_cannot_be_rewritten_or_copied_even_as_a_source() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = partial_library(dir.path());
    let before = fs::read(&file).unwrap();
    let path = file.to_str().unwrap();
    let target = dir.path().join("New.SchLib");
    let out = target.to_str().unwrap();
    let append = json!({"filepath": file, "append": true, "symbols": [{"name":"NEW"}]});
    for result in [
        server.call_write_schlib(&append),
        server.update_schlib_component(path, "Control", &json!({"description": "changed"}), false),
        McpServer::batch_update_schlib(path, "update_parameters", &json!({}), true),
        McpServer::bulk_rename_schlib(path, &regex::Regex::new("^Con.*").unwrap(), "New", true),
        McpServer::delete_from_schlib(path, &["Control"], false),
        McpServer::copy_schlib_component(path, "Control", "Copy", None, false),
        McpServer::import_schlib(path, &append, true),
        McpServer::copy_schlib_component_cross_library(path, out, "Control", None, None),
        McpServer::merge_schlib_libraries(&[path], out, "skip", false),
        McpServer::diff_schlibs(path, path),
        McpServer::compare_symbols(path, "Control", path, "Control", false),
        McpServer::export_schlib(path, "json"),
    ] {
        let text = get_result_text(&result);
        assert!(result.is_error && text.contains("RECORD=99"), "{text}");
    }
    assert!(!target.exists());
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1,
        "unexpected backup"
    );
    assert_eq!(fs::read(file).unwrap(), before);
}
