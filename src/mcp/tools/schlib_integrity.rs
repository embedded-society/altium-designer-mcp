//! Regression tests across the MCP and compound file boundaries (#654).

use super::test_support::{
    assert_same_stream, component_streams, create_test_server, get_result_text, parse_result_json,
    test_temp_dir,
};
use crate::mcp::server::McpServer;
use serde_json::json;
use std::fs;

#[test]
fn write_and_import_refuse_lossy_pins_before_backup() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Pins.SchLib");
    let original = server.call_write_schlib(&json!({
        "filepath": file, "symbols": [{"name": "ORIGINAL"}]
    }));
    assert!(!original.is_error, "{}", get_result_text(&original));
    let before = fs::read(&file).unwrap();

    crate::altium::with_ansi_encoding(encoding_rs::WINDOWS_1252, || {
        for (field, invalid) in [
            ("pair_swap_id", json!("PR|1")),
            ("part_and_sequence", json!("Ω||A")),
            ("part_and_sequence", json!("A|Ž")),
            ("part_and_sequence", json!(format!("{}||", "D".repeat(253)))),
            ("functions", json!(["TX|RX"])),
            ("selected_functions", json!([""])),
            ("frac", json!({"x": -1})),
            ("frac", json!({"y": 100_000})),
            ("owner_part_id", json!(32_768)),
            ("owner_part_display_mode", json!(256)),
            ("name", json!("Ω|A")),
            ("description", json!(format!("{}|", "D".repeat(254)))),
            ("swap_id_group", json!("Ж1")),
            ("default_value", json!("ноль")),
            ("default_value", json!("X".repeat(255))),
        ] {
            let mut pin = json!({
                "name": "A", "designator": "1", "x": 1, "y": 0, "length": 10
            });
            pin[field] = invalid;
            let symbols = json!([{"name": "NEW", "pins": [pin]}]);
            for result in [
                server.call_write_schlib(&json!({"filepath": file, "symbols": symbols})),
                server.call_import_library(&json!({
                    "output_path": file, "json_data": {"file_type": "SchLib", "symbols": symbols}
                })),
            ] {
                let message = get_result_text(&result);
                assert!(
                    result.is_error && message.contains(field),
                    "{field}: {message}"
                );
            }
        }
    });
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "backup made");
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn write_and_import_keep_unambiguous_swap_parts_and_package_lengths() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let written = dir.path().join("Written.SchLib");
    let imported = dir.path().join("Imported.SchLib");
    let cases = [("Б|&|2", i64::MAX), ("Ž|", i64::MIN), ("A||B", 1)];
    let pins: Vec<_> = cases
        .iter()
        .enumerate()
        .map(|(i, (part, length))| {
            json!({
                "name": "A", "designator": i.to_string(), "x": 0, "y": i, "length": 10,
                "part_and_sequence": part, "package_length": length
            })
        })
        .collect();
    let symbols = json!([{"name": "PART", "pins": pins}]);
    let write = server.call_write_schlib(&json!({"filepath": written, "symbols": symbols}));
    let import = server.call_import_library(&json!({
        "output_path": imported, "json_data": {"file_type": "SchLib", "symbols": symbols}
    }));
    for (result, file) in [(write, written), (import, imported)] {
        assert!(!result.is_error, "{}", get_result_text(&result));
        let library = crate::altium::SchLib::open_complete(file).unwrap();
        let pins = &library.get("PART").unwrap().pins;
        assert_eq!(pins.len(), cases.len());
        for (pin, (part, length)) in pins.iter().zip(cases) {
            assert_eq!(pin.part_and_sequence, part);
            assert_eq!(pin.package_length, length);
        }
    }
}

#[test]
fn surviving_unencodable_pin_prevents_backup_on_other_edits() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Existing.SchLib");
    crate::altium::with_ansi_encoding(encoding_rs::WINDOWS_1252, || {
        let original = server.call_write_schlib(&json!({
            "filepath": file, "symbols": [
                {"name": "KEEP", "pins": [{
                    "name":"A", "designator":"1", "x":1, "y":0, "default_value":"XYZ"
                }]},
                {"name": "OTHER"}
            ]
        }));
        assert!(!original.is_error, "{}", get_result_text(&original));
        // A third-party writer stored UTF-8 in the pin's ANSI-only field.
        let mut data = component_streams(&file)["KEEP"]["Data"].clone();
        let start = data.windows(4).position(|w| w == b"\x03XYZ").unwrap() + 1;
        data[start..start + 3].copy_from_slice("零".as_bytes());
        let mut cfb = cfb::open_rw(&file).unwrap();
        crate::altium::write_stream(&mut cfb, "KEEP/Data", &data).unwrap();
        drop(cfb);
        let before = fs::read(&file).unwrap();
        for result in [
            server.call_reorder_components(
                &json!({"filepath": file, "component_order": ["OTHER", "KEEP"]}),
            ),
            server.call_delete_component(&json!({"filepath": file, "component_names": ["OTHER"]})),
            server.call_bulk_rename(
                &json!({"filepath": file, "pattern": "OTHER", "replacement": "NEW"}),
            ),
        ] {
            let message = get_result_text(&result);
            assert!(
                result.is_error && message.contains("default_value"),
                "{message}"
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "backup made");
            assert_eq!(fs::read(&file).unwrap(), before);
        }
    });
}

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

#[test]
fn echo_of_native_extended_symbols_keeps_every_component_stream() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let source = dir.path().join("Source.SchLib");
    let dest = dir.path().join("Echo.SchLib");
    fs::copy("scripts/samples/extended/symbols.SchLib", &source).unwrap();
    let read = parse_result_json(&server.call_read_schlib(&json!({"filepath":source})));
    assert_eq!(read["status"], "success");
    let write = server.call_write_schlib(&json!({"filepath":dest, "symbols":read["symbols"]}));
    assert!(!write.is_error, "{}", get_result_text(&write));
    let before = component_streams(&source);
    let after = component_streams(&dest);
    assert_eq!(before.len(), after.len());
    for (name, streams) in &before {
        assert_eq!(after[name].len(), streams.len());
        for (stream, bytes) in streams {
            assert_same_stream(
                &format!("{name}/{stream}"),
                Some(bytes),
                after[name].get(stream),
            );
        }
    }
}

#[test]
fn a_preview_reports_the_removal_of_the_last_footprint_link() {
    let lib = crate::altium::SchLib::open("scripts/samples/manual/footprint_link.SchLib").unwrap();
    let old = lib.iter().next().unwrap();
    let mut new = old.clone();
    new.footprints.clear();
    assert_eq!(
        McpServer::preview_symbol_changes(Some(old), &new),
        ["footprint_count: 1 -> 0"]
    );
}

#[test]
fn wide_designators_and_aliases_survive_a_fresh_write_and_reopen() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Wide.SchLib");
    let write = server.call_write_schlib(&json!({"filepath": file, "symbols":[{
        "name":"Sense", "aliases":["Sensor"], "pins":[
            {"x":0,"y":0,"name":"SENSE","designator":"中2"},
            {"x":0,"y":10,"name":"CLK","designator":"Ω1"}
        ]
    }]}));
    assert!(!write.is_error, "{}", get_result_text(&write));
    let read = parse_result_json(&server.call_read_schlib(&json!({"filepath":file})));
    let symbol = &read["symbols"][0];
    assert_eq!(symbol["aliases"], json!(["Sensor"]));
    assert_eq!(symbol["pins"][0]["designator"], "中2");
    assert_eq!(symbol["pins"][1]["designator"], "Ω1");
}

#[test]
fn only_the_selected_part_and_mode_contribute_pins() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/samples/extended");
    let server = create_test_server(&root);
    for part in 1..=2 {
        for mode in 0..3 {
            let result = server.call_render_symbol(&json!({"filepath":root.join("symbols.SchLib"),
                "component_name":"PARTMODES","part_id":part,"display_mode":mode,"scale":3}));
            let preview = parse_result_json(&result);
            let render = preview["render"].as_str().unwrap();
            assert!(
                render.contains("Pins: 1,") && render.contains(&format!("P{part}M{mode}")),
                "{render}"
            );
        }
    }
}
