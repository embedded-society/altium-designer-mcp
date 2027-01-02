//! `PcbLib` regressions across the MCP and compound file boundaries.
//!
//! A library whose read leaves records out — past a footprint's `Header`
//! count (`PCBLIB-FORMAT.md` §7.2) or cut short by the end of its `Data`
//! stream (§7.1) — is shown as read, with a warning, and no tool rewrites it.
//! New pads, custom pads included, and new STEP bodies get their identities
//! (§7.5, §7.5.1).

use super::test_support::{
    component_streams, create_test_pcblib, create_test_server, get_result_text, parse_result_json,
    test_temp_dir,
};
use crate::mcp::server::McpServer;
use serde_json::json;
use std::fs;

/// Three pads, then only the footprint `Header` count changed from 3 to 2:
/// the third pad stays in `Data`, past the count Altium Designer reads.
fn partial_library(dir: &std::path::Path) -> std::path::PathBuf {
    let file = dir.join("Partial.PcbLib");
    let pad =
        |d: &str, x: f64| json!({ "designator": d, "x": x, "y": 0.0, "width": 1.0, "height": 1.0 });
    let write = create_test_server(dir).call_write_pcblib(&json!({
        "filepath": file, "auto_designator": false,
        "footprints": [{ "name": "H", "pads": [pad("1", 0.0), pad("2", 2.0), pad("3", 4.0)] }],
    }));
    assert!(!write.is_error, "{}", get_result_text(&write));
    assert_eq!(component_streams(&file)["H"]["Header"], 3u32.to_le_bytes());
    let mut cfb = cfb::open_rw(&file).unwrap();
    crate::altium::write_stream(&mut cfb, "H/Header", &2u32.to_le_bytes()).unwrap();
    drop(cfb);
    file
}

#[test]
fn empty_model_index_cannot_rule_out_references_in_an_incomplete_read() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = partial_library(dir.path());
    let result = server.call_extract_step_model(&json!({"filepath": file, "mode": "list"}));
    assert!(result.is_error);
    let details = parse_result_json(&result);
    assert!(details["read_warnings"][0]
        .as_str()
        .unwrap()
        .contains("Header"));
    assert!(details["note"].as_str().unwrap().contains("partly read"));
}

#[test]
fn partial_pcblib_reads_say_so_and_validation_explains_the_omission() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = partial_library(dir.path());
    let path = file.to_str().unwrap();
    let read = parse_result_json(&server.call_read_pcblib(&json!({ "filepath": file })));
    assert_eq!(read["footprints"][0]["pads"].as_array().unwrap().len(), 2);
    let list = parse_result_json(&server.call_list_components(&json!({ "filepath": file })));
    let args = json!({"filepath": file, "component_name":"H"});
    let component = parse_result_json(&server.call_get_component(&args));
    assert_eq!(component["component"]["pads"].as_array().unwrap().len(), 2);
    for result in [
        read,
        list,
        component,
        parse_result_json(&server.call_render_footprint(&args)),
        parse_result_json(&server.call_get_layer_pairs(&args)),
        parse_result_json(&server.call_component_exists(&json!({
            "filepath": file, "component_names": ["H"]
        }))),
        parse_result_json(&McpServer::extract_pcblib_style(path)),
        parse_result_json(&McpServer::export_pcblib(path, "csv", false)),
    ] {
        assert_eq!(result["status"], "partial", "{result}");
        let warning = result["read_warnings"][0].as_str().unwrap();
        assert!(
            warning.contains("'H'") && warning.contains("Header"),
            "{warning}"
        );
    }
    let search = parse_result_json(&server.call_search_components(&json!({
        "filepaths": [file], "pattern": "H"
    })));
    assert_eq!(search["status"], "partial");
    assert_eq!(search["matches_found"], 1);
    assert!(search["errors"][0].as_str().unwrap().contains("Header"));
    for validation in [
        parse_result_json(&McpServer::validate_pcblib(path)),
        McpServer::post_write_validation_pcblib(path).unwrap(),
    ] {
        assert_eq!(validation["status"], "invalid", "{validation}");
        assert_eq!(validation["issues"][0]["kind"], "incomplete_read");
    }
}

#[test]
fn incomplete_footprints_cannot_be_exported_as_backups_or_compared_as_equal() {
    let dir = test_temp_dir();
    let file = partial_library(dir.path());
    let path = file.to_str().unwrap();
    let clean = dir.path().join("Clean.PcbLib");
    create_test_pcblib(&clean);
    let other = clean.to_str().unwrap();
    for result in [
        McpServer::export_pcblib(path, "json", false),
        McpServer::export_pcblib(path, "json", true),
        McpServer::diff_pcblibs(path, other),
        McpServer::diff_pcblibs(other, path),
        McpServer::compare_footprints(path, "H", other, "CHIP_0402", true, 0.001),
        McpServer::compare_footprints(other, "CHIP_0402", path, "H", false, 0.001),
    ] {
        let text = get_result_text(&result);
        assert!(result.is_error && text.contains("Header"), "{text}");
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one call per tool that rewrites or copies
fn partial_pcblib_cannot_be_rewritten_or_copied_even_as_a_source() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = partial_library(dir.path());
    let clean = dir.path().join("Clean.PcbLib");
    create_test_pcblib(&clean);
    let before = fs::read(&file).unwrap();
    let clean_before = fs::read(&clean).unwrap();
    let target = dir.path().join("New.PcbLib");
    let new_fp = json!({ "name": "NEW",
        "pads": [{ "designator": "1", "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0 }] });
    for (tool, result) in [
        (
            "write_pcblib append",
            server.call_write_pcblib(&json!({
                "filepath": file, "append": true, "footprints": [new_fp],
            })),
        ),
        (
            "update_component",
            server.call_update_component(&json!({
                "filepath": file, "component_name": "H", "footprint": { "name": "H" },
            })),
        ),
        (
            "batch_update",
            server.call_batch_update(&json!({
                "filepath": file, "operation": "update_track_width",
                "parameters": { "from_width": 0.2, "to_width": 0.3 },
            })),
        ),
        (
            "delete_component",
            server.call_delete_component(&json!({
                "filepath": file, "component_names": ["H"],
            })),
        ),
        (
            "copy_component",
            server.call_copy_component(&json!({
                "filepath": file, "source_name": "H", "target_name": "H2",
            })),
        ),
        (
            "rename_component",
            server.call_rename_component(&json!({
                "filepath": file, "old_name": "H", "new_name": "H2",
            })),
        ),
        (
            "copy_component_cross_library (source)",
            server.call_copy_component_cross_library(&json!({
                "source_filepath": file, "target_filepath": target, "component_name": "H",
            })),
        ),
        (
            "copy_component_cross_library (target)",
            server.call_copy_component_cross_library(&json!({
                "source_filepath": clean, "target_filepath": file,
                "component_name": "CHIP_0402",
            })),
        ),
        (
            "merge_libraries (source)",
            server.call_merge_libraries(&json!({
                "source_filepaths": [file], "target_filepath": target,
            })),
        ),
        (
            "merge_libraries (target)",
            server.call_merge_libraries(&json!({
                "source_filepaths": [clean], "target_filepath": file,
            })),
        ),
        (
            "reorder_components",
            server.call_reorder_components(&json!({
                "filepath": file, "component_order": ["H"],
            })),
        ),
        (
            "repair_library",
            server.call_repair_library(&json!({ "filepath": file })),
        ),
        (
            "bulk_rename",
            server.call_bulk_rename(&json!({
                "filepath": file, "pattern": "^H$", "replacement": "X",
            })),
        ),
        (
            "update_pad",
            server.call_update_pad(&json!({
                "filepath": file, "component_name": "H", "designator": "1",
                "updates": { "x": 1.0 },
            })),
        ),
        (
            "update_primitive",
            server.call_update_primitive(&json!({
                "filepath": file, "component_name": "H", "primitive_type": "track",
                "index": 0, "updates": { "width": 0.3 },
            })),
        ),
        (
            "import_library append",
            server.call_import_library(&json!({
                "output_path": file, "append": true,
                "json_data": { "footprints": [{ "name": "NEW" }] },
            })),
        ),
    ] {
        let text = get_result_text(&result);
        assert!(
            result.is_error && text.contains("incomplete PcbLib") && text.contains("Header"),
            "{tool}: {text}"
        );
    }
    assert!(!target.exists());
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        2,
        "unexpected backup"
    );
    assert_eq!(
        fs::read(&file).unwrap(),
        before,
        "the partial library changed"
    );
    assert_eq!(fs::read(&clean).unwrap(), clean_before);
}

/// A new custom pad gets the identities an ordinary pad gets: a
/// `PrimitiveGuids` entry and a `UniqueIDPrimitiveInformation` entry
/// (`PCBLIB-FORMAT.md` §7.5, §7.5.1), in a footprint of its own and beside an
/// ordinary pad.
#[test]
fn a_new_custom_pad_gets_identities_like_an_ordinary_pad() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Ids.PcbLib");
    let pad =
        |d: &str, x: f64| json!({ "designator": d, "x": x, "y": 0.0, "width": 1.0, "height": 1.0 });
    let custom = |d: &str, x: f64| {
        let mut p = pad(d, x);
        p["shape"] = json!("custom");
        p["custom_shape"] = json!({ "outline": [
            { "x": x - 1.0, "y": -1.0 }, { "x": x + 1.0, "y": -1.0 },
            { "x": x + 1.0, "y": 1.0 }, { "x": x - 1.0, "y": 1.0 },
        ] });
        p
    };
    let write = server.call_write_pcblib(&json!({
        "filepath": file, "auto_designator": false, "footprints": [
            { "name": "ORD", "pads": [pad("1", 0.0)] },
            { "name": "CUS", "pads": [custom("1", 0.0)] },
            { "name": "BOTH", "pads": [pad("1", 0.0), custom("2", 3.0)] },
        ],
    }));
    assert!(!write.is_error, "{}", get_result_text(&write));
    let streams = component_streams(&file);
    for (name, pads) in [("ORD", 1usize), ("CUS", 1), ("BOTH", 2)] {
        let fp = &streams[name];
        let entries = String::from_utf8_lossy(&fp["UniqueIDPrimitiveInformation/Data"]);
        assert_eq!(
            entries.matches("PRIMITIVEOBJECTID=Pad").count(),
            pads,
            "unexpected number of pad IDs in {name}"
        );
        // One 24-byte entry for the footprint, one per pad, one per region.
        let guids = &fp["PrimitiveGuids/Data"];
        let pad_entries = guids
            .chunks(24)
            .filter(|entry| entry[..4] == 2u32.to_le_bytes())
            .count();
        assert_eq!(pad_entries, pads, "{name}: pad GUIDs");
        assert!(guids
            .chunks(24)
            .any(|entry| entry[..4] == 0x55u32.to_le_bytes()));
    }
    let read = parse_result_json(&server.call_read_pcblib(&json!({ "filepath": file })));
    for fp in read["footprints"].as_array().unwrap() {
        for (index, p) in fp["pads"].as_array().unwrap().iter().enumerate() {
            assert!(
                p["guid"].is_string() && p["unique_id"].is_string(),
                "expected a GUID and a unique ID for pad at index {index} in {}",
                fp["name"]
            );
        }
    }
}

/// A freshly embedded STEP body gets a GUID (`PCBLIB-FORMAT.md` §7.5, code
/// 0x5A), in a new footprint and when an existing footprint embeds a new model.
#[test]
fn a_freshly_embedded_step_body_gets_a_guid() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Body.PcbLib");
    let step = dir.path().join("models").join("part.step");
    fs::create_dir_all(step.parent().unwrap()).unwrap();
    fs::write(&step, b"ISO-10303-21;\nEND-ISO-10303-21;\n").unwrap();
    let footprint = json!({ "name": "B",
        "pads": [{ "designator": "1", "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0 }],
        "step_model": { "filepath": step } });
    let write = server.call_write_pcblib(&json!({ "filepath": file, "footprints": [footprint] }));
    assert!(!write.is_error, "{}", get_result_text(&write));
    let body_guid = |file: &std::path::Path| {
        let read = parse_result_json(&server.call_read_pcblib(&json!({ "filepath": file })));
        let body = read["footprints"][0]["component_bodies"][0].clone();
        assert!(body["guid"].is_string(), "{body}");
        let guids = &component_streams(file)["B"]["PrimitiveGuids/Data"];
        assert!(guids
            .chunks(24)
            .any(|entry| entry[..4] == 0x5Au32.to_le_bytes()));
        body["guid"].as_str().unwrap().to_string()
    };
    let first = body_guid(&file);
    // A replaced footprint is new again and gets new identities.
    let update = server.call_update_component(&json!({
        "filepath": file, "component_name": "B", "footprint": footprint,
    }));
    assert!(!update.is_error, "{}", get_result_text(&update));
    let second = body_guid(&file);
    assert_ne!(second, first);
    // The footprint as read, with its identities, embeds the model again:
    // the body it gains has a GUID of its own.
    let mut lib = crate::altium::PcbLib::open(&file).unwrap();
    let fp = lib.get_mut("B").unwrap();
    assert!(fp.guid.is_some());
    fp.model_3d.as_mut().unwrap().filepath = step.to_string_lossy().into_owned();
    lib.save(&file).unwrap();
    let third = body_guid(&file);
    assert_ne!(third, second);
}
