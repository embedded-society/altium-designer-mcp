//! AD 26.12.2 controls supplied by @kipman725 in #637.
use crate::mcp::server::ToolCallResult;
use crate::mcp::tools::test_support::{
    assert_same_stream, component_streams, create_test_server, get_result_text, parse_result_json,
    test_temp_dir,
};
use serde_json::{json, Value};
use std::path::Path;

fn ok(result: &ToolCallResult) -> Value {
    assert!(!result.is_error, "{}", get_result_text(result));
    parse_result_json(result)
}

fn fixture(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("fixture.PcbLib");
    std::fs::copy("scripts/samples/manual/test_pads.PcbLib", &path).unwrap();
    path
}

fn pad(designator: &str, x: f64, y: f64) -> Value {
    json!({"designator":designator,"x":x,"y":y,"width":0.2,"height":0.2,"shape":"rectangle"})
}

fn square() -> Value {
    json!([{"x":-1,"y":-1},{"x":1,"y":-1},{"x":1,"y":1},{"x":-1,"y":1}])
}

#[test]
fn reads_all_four_controls_and_preserves_every_stream() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let src = fixture(dir.path());
    let original = component_streams(&src);
    let read = ok(&server.call_read_pcblib(&json!({"filepath":src})));
    let fps = read["footprints"].as_array().unwrap();
    assert_eq!(fps.len(), 4);
    for fp in fps {
        let p = &fp["pads"][0];
        if fp["name"] == "RECTANGULAR_PAD" {
            assert_eq!(p["shape"], "rectangle");
            assert!(p.get("custom_shape").is_none());
        } else {
            assert_eq!(p["shape"], "custom");
            assert_eq!(p["custom_shape"]["outline"].as_array().unwrap().len(), 6);
            assert_eq!(p["custom_shape"]["region_index"], 0);
        }
    }
    let body =
        ok(&server.call_get_component(&json!({"filepath":src,"component_name":"L-PAD-CUSTOM"})));
    let shape = &body["component"]["pads"][0]["custom_shape"];
    assert_eq!(shape["solder_mask"].as_array().unwrap().len(), 1);
    assert_eq!(shape["paste_mask"].as_array().unwrap().len(), 2);
    let dst = dir.path().join("echo.PcbLib");
    ok(&server.call_write_pcblib(&json!({"filepath":dst,"footprints":fps})));
    let replay = component_streams(&dst);
    ok(&server.call_write_pcblib(&json!({"filepath":src,"append":true,"footprints":[{"name":"New","pads":[pad("2",0.0,0.0)]}]})));
    let append = component_streams(&src);
    for name in ["RECTANGULAR_PAD", "L-PAD", "L-PAD -MAN", "L-PAD-CUSTOM"] {
        assert_eq!(original[name], replay[name], "{name} echo");
        assert_eq!(original[name], append[name], "{name} append");
    }
}

#[test]
fn authors_altium_records_without_replaying_raw_bytes() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let src = fixture(dir.path());
    let read = ok(&server.call_read_pcblib(&json!({"filepath":src})));
    let mut footprints = Vec::new();
    for fp in read["footprints"].as_array().unwrap() {
        let source = &fp["pads"][0];
        if source["shape"] != "custom" {
            continue;
        }
        // Carry only the two identity GUIDs to make a byte comparison possible.
        let mut p = pad("1", 0.0, 0.0);
        for key in ["identity_guid", "identity_guid_b", "shape", "custom_shape"] {
            p[key] = source[key].clone();
        }
        p["custom_shape"]
            .as_object_mut()
            .unwrap()
            .remove("region_index");
        if fp["name"] == "L-PAD -MAN" {
            p["solder_mask_expansion"] = json!(0.508);
            p["paste_mask_expansion"] = json!(-0.254);
        }
        footprints.push(json!({"name":fp["name"],"pads":[p]}));
    }
    assert_eq!(footprints.len(), 3);
    let out = dir.path().join("fresh.PcbLib");
    ok(&server.call_write_pcblib(
        &json!({"filepath":out,"auto_designator":false,"footprints":footprints}),
    ));
    let original = component_streams(&src);
    let fresh = component_streams(&out);
    for name in ["L-PAD", "L-PAD -MAN", "L-PAD-CUSTOM"] {
        for key in [
            "Data",
            "CustomMaskShapes",
            "SharedUnion",
            "ExtendedPrimitiveInformation/Data",
            "ExtendedPrimitiveInformation/Header",
        ] {
            assert_same_stream(
                &format!("{name}/{key}"),
                original[name].get(key),
                fresh[name].get(key),
            );
        }
    }
}

#[test]
fn update_converts_a_region_then_edits_it_in_place() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("edit.PcbLib");
    ok(
        &server.call_write_pcblib(&json!({"filepath":file,"footprints":[{
            "name":"A","pads":[pad("1",-5.0,0.0),pad("2",0.0,0.0)],
            "regions":[{"vertices":square(),"layer":"Top Layer"}]
        }]})),
    );
    let update = |shape: Value, dry: bool| {
        server.call_update_pad(&json!({
            "filepath":file,"component_name":"A","designator":"2","dry_run":dry,
            "updates":{"shape":"custom","custom_shape":shape}
        }))
    };
    let region = json!({"region_index":0});
    let before = std::fs::read(&file).unwrap();
    ok(&update(region.clone(), true));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    ok(&update(region, false));
    let mut outline = square();
    outline[1]["x"] = json!(2.0);
    ok(&update(json!({"outline":outline}), false));
    let get = ok(&server.call_get_component(&json!({"filepath":file,"component_name":"A"})));
    let fp = &get["component"];
    assert_eq!(fp["pads"][0]["shape"], "rectangle");
    assert_eq!(fp["pads"][1]["shape"], "custom");
    assert_eq!(fp["regions"].as_array().unwrap().len(), 1);
    // The PCB coordinate grid has a 2.54 nm step.
    let x = fp["regions"][0]["vertices"][1]["x"].as_f64().unwrap();
    assert!((x - 2.0).abs() <= 0.000_002);
    assert_eq!(
        fp["regions"][0]["additional_parameters"],
        json!([["PADINDEX", "2"]])
    );
    let before = std::fs::read(&file).unwrap();
    for invalid in [
        json!({"region_index":99}),
        json!({"outline":[]}),
        json!({"typo":1}),
        json!({"outline":square(),"holes":[square()]}),
    ] {
        assert!(update(invalid, false).is_error);
    }
    assert_eq!(std::fs::read(file).unwrap(), before);
}

#[test]
fn copper_contacts_respect_the_notch_and_holes() {
    let dir = test_temp_dir();
    let path = fixture(dir.path());
    let mut lib = crate::altium::PcbLib::open(path).unwrap();
    let fp = lib.get_mut("L-PAD").unwrap();
    // At -2,-2 the L has no copper. At -2,0 its arm extends far past the anchor.
    fp.add_pad(crate::altium::pcblib::Pad::smd("2", -2.0, -2.0, 0.2, 0.2));
    assert!(fp.overlapping_pad_pairs().is_empty());
    fp.pads[1].y = 0.0;
    assert_eq!(fp.overlapping_pad_pairs().len(), 1);
    let mut hole =
        crate::altium::pcblib::Region::rectangle(-2.2, -0.2, -1.8, 0.2, fp.pads[0].layer);
    fp.regions[0].holes.push(std::mem::take(&mut hole.vertices));
    assert!(fp.overlapping_pad_pairs().is_empty());
    fp.pads[1].x = -1.85;
    assert_eq!(fp.overlapping_pad_pairs().len(), 1);
}

#[test]
fn copies_a_closed_track_and_arc_path_and_rejects_gaps() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("arc.PcbLib");
    let write = |path: Value| {
        let mut p = pad("1", 0.0, 0.5);
        p["shape"] = json!("custom");
        p["custom_shape"] = json!({"path":path});
        server.call_write_pcblib(&json!({"filepath":file,"footprints":[{
            "name":"D","pads":[p],
            "tracks":[{"x1":1,"y1":0,"x2":-1,"y2":0,"width":0.1,"layer":"Mechanical 1"}],
            "arcs":[{"x":0,"y":0,"radius":1,"start_angle":0,"end_angle":180,"width":0.1,"layer":"Mechanical 1"}]
        }]}))
    };
    for bad in [
        json!([]),
        json!([{"track":42}]),
        json!([{"arc":0}]),
        json!([{"arc":0},{"track":0}]),
        json!([{"arc":0,"track":0}]),
    ] {
        assert!(write(bad).is_error);
        assert!(!file.exists());
    }
    ok(&write(json!([{"arc":0},{"track":0,"reverse":true}])));
    let result = ok(&server.call_get_component(&json!({"filepath":file,"component_name":"D"})));
    let fp = &result["component"];
    assert_eq!(fp["pads"][0]["shape"], "custom");
    assert!(
        fp["pads"][0]["custom_shape"]["outline"]
            .as_array()
            .unwrap()
            .len()
            > 10
    );
    assert_eq!(fp["tracks"].as_array().unwrap().len(), 1);
}

#[test]
fn linked_openings_survive_export_and_in_place_edits() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let src = fixture(dir.path());
    let exported = ok(&server.call_export_library(&json!({"filepath":src,"format":"json"})));
    let out = dir.path().join("restore.PcbLib");
    ok(&server.call_import_library(&json!({"output_path":out,"json_data":exported})));
    let name = "L-PAD-CUSTOM";
    assert_eq!(component_streams(&src)[name], component_streams(&out)[name]);
    let read = || ok(&server.call_get_component(&json!({"filepath":out,"component_name":name})));
    let mut fp = read()["component"].take();
    let shape = &mut fp["pads"][0]["custom_shape"];
    let mut opening = shape["paste_mask"][0]["outline"].clone();
    opening[1]["x"] = opening[1]["x"].as_f64().map(|x| json!(x + 0.01)).unwrap();
    shape["paste_mask"][0]["outline"] = opening.clone();
    ok(&server
        .call_update_component(&json!({"filepath":out,"component_name":name,"footprint":fp})));
    let after = read();
    let updated = &after["component"]["pads"][0]["custom_shape"];
    let x = |points: &Value| points[1]["x"].as_f64().unwrap();
    assert!((x(&updated["paste_mask"][0]["outline"]) - x(&opening)).abs() < 0.000_002);
    assert_eq!(
        updated["paste_mask"][1],
        fp["pads"][0]["custom_shape"]["paste_mask"][1]
    );
    let before = std::fs::read(&out).unwrap();
    for change in [
        json!({"width":2}),
        json!({"shape":"round"}),
        json!({"custom_shape":{"outline":square()},"height":3}),
        json!({"custom_shape":{"outline":square(),"paste_mask":[{"outline":square()}]}}),
    ] {
        assert!(
            server
                .call_update_pad(
                    &json!({"filepath":out,"component_name":name,"designator":"1","updates":change})
                )
                .is_error
        );
    }
    for i in [0, 1, 2, 3] {
        let move_region = server.call_update_primitive(&json!({
            "filepath": out, "component_name": name, "primitive_type": "region",
            "index": i, "updates": {"layer": "Bottom Layer"}
        }));
        assert!(move_region.is_error);
    }
    assert_eq!(std::fs::read(&out).unwrap(), before);
}

#[test]
fn several_custom_lands_keep_indices_and_render_copper() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let out = dir.path().join("multi.PcbLib");
    let mut pads = vec![pad("1", 0.0, 0.0)];
    for (n, x) in [(2, 0.0), (3, 4.0), (4, 8.0), (5, 12.0)] {
        let mut p = pad(&n.to_string(), x, 0.0);
        let mut points = square();
        for v in points.as_array_mut().unwrap() {
            v["x"] = json!(v["x"].as_f64().unwrap() + x);
        }
        p["shape"] = json!("custom");
        p["custom_shape"] = json!({"outline":points});
        if n > 3 {
            p["layer"] = json!("Bottom Layer");
            for key in ["solder_mask", "paste_mask"] {
                p["custom_shape"][key] = json!([{"outline":points}]);
            }
        }
        pads.push(p);
    }
    let written = ok(&server
        .call_write_pcblib(&json!({"filepath":out,"footprints":[{"name":"Multi","pads":pads}]})));
    assert!(written["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["type"] == "pad_copper_overlap"));
    let req = json!({"filepath":out,"component_name":"Multi","scale":5});
    let fp = ok(&server.call_get_component(&req))["component"].take();
    for i in 1..5 {
        let custom = &fp["pads"][i]["custom_shape"];
        assert_eq!(
            custom["outline"],
            fp["regions"][usize::try_from(custom["region_index"].as_u64().unwrap()).unwrap()]
                ["vertices"]
        );
        if i >= 3 {
            assert_eq!(custom["paste_mask"][0]["outline"], custom["outline"]);
        }
    }
    let rendered = ok(&server.call_render_footprint(&req));
    assert!(rendered["render"].as_str().unwrap().matches('#').count() > 30);
    let links = component_streams(&out);
    let multi = &links["Multi"];
    for key in [
        "CustomMaskShapes",
        "SharedUnion",
        "ExtendedPrimitiveInformation/Header",
    ] {
        assert_eq!(&multi[key][..4], &2u32.to_le_bytes());
    }
}

#[test]
fn invalid_custom_shapes_fail_before_writing() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let out = dir.path().join("invalid.PcbLib");
    let bad = |p: Value| {
        let result = server.call_write_pcblib(
            &json!({"filepath":out,"footprints":[{"name":"Invalid","pads":[p]}]}),
        );
        assert!(result.is_error, "{}", get_result_text(&result));
        assert!(!out.exists());
    };
    let mut p = pad("1", 0.0, 0.0);
    p["shape"] = json!("custom");
    bad(p.clone());
    for shape in [
        json!({"outline":square(),"path":[]}),
        json!({"outline":square(),"paste_mask":[]}),
        json!({"outline":square(),"solder_mask":[]}),
        json!({"outline":[{"x":0,"y":0},{"x":1,"y":1},{"x":0,"y":1},{"x":1,"y":0}]}),
        json!({"outline":[{"x":0,"y":0},{"x":1,"y":0},{"x":2,"y":0}]}),
        json!({"outline":[{"x":0,"y":0},{"x":1,"y":0},{"x":1,"y":0}]}),
        json!({"outline":square(),"holes":[square()]}),
        json!({"region_index":5}),
    ] {
        p["custom_shape"] = shape;
        bad(p.clone());
    }
    p["custom_shape"] = json!({"outline":square()});
    let mut corner = p.clone();
    corner["corner_radius_percent"] = json!(25);
    bad(corner);
    p["layer"] = json!("Multi-Layer");
    bad(p.clone());
    p["shape"] = json!("rectangle");
    bad(p);
}

#[test]
fn a_silk_track_in_a_cutout_is_clear_until_its_edge_reaches_copper() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("silk.PcbLib");
    let mut land = pad("1", -0.8, 0.0);
    land["shape"] = json!("custom");
    let hole = json!([{"x":-0.5,"y":-0.5},{"x":0.5,"y":-0.5},{"x":0.5,"y":0.5},{"x":-0.5,"y":0.5}]);
    land["custom_shape"] = json!({"outline":square(),"holes":[hole]});
    let crosses = |x: f64| {
        let written = ok(&server.call_write_pcblib(
            &json!({"filepath":file,"append":false,"footprints":[{
                "name":"H","pads":[land],
                "tracks":[{"x1":0.0,"y1":0.0,"x2":x,"y2":0.0,"width":0.2,"layer":"Top Overlay"}]
            }]}),
        ));
        written["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["type"] == "silk_over_pad")
    };
    assert!(!crosses(0.35));
    assert!(crosses(0.42));
    assert!(crosses(1.5));
    let fp = ok(&server.call_get_component(&json!({"filepath":file,"component_name":"H"})));
    assert_eq!(
        fp["component"]["pads"][0]["custom_shape"]["holes"][0]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

/// AD 26.12.2 sample with two custom pads, supplied by @kipman725 in #637:
/// pad 1 has custom solder and paste openings, pad 2 a custom solder opening
/// with the paste left on its rule.
fn two_pad_fixture(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("two.PcbLib");
    std::fs::copy("scripts/samples/manual/test_pads_two_custom.PcbLib", &path).unwrap();
    path
}

#[test]
fn a_custom_solder_opening_alone_matches_altium() {
    use base64::Engine as _;

    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let src = two_pad_fixture(dir.path());
    let name = "TWO_CUSTOM_PADS";
    let read = ok(&server.call_get_component(&json!({"filepath":src,"component_name":name})));
    let source = &read["component"]["pads"];
    assert!(source[1]["custom_shape"].get("paste_mask").is_none());
    let pads: Vec<Value> = (0..2)
        .map(|i| {
            let s = &source[i];
            let mut p = pad(s["designator"].as_str().unwrap(), 0.0, 0.0);
            for key in [
                "x",
                "y",
                "identity_guid",
                "identity_guid_b",
                "shape",
                "custom_shape",
            ] {
                p[key] = s[key].clone();
            }
            p["custom_shape"]
                .as_object_mut()
                .unwrap()
                .remove("region_index");
            p
        })
        .collect();
    let out = dir.path().join("fresh.PcbLib");
    ok(&server.call_write_pcblib(
        &json!({"filepath":out,"auto_designator":false,"footprints":[{"name":name,"pads":pads}]}),
    ));
    // Altium stores pad 1's paste region before its solder region, so the
    // Data stream differs in order only. The link streams must match.
    let original = component_streams(&src);
    let fresh = component_streams(&out);
    for key in [
        "CustomMaskShapes",
        "SharedUnion",
        "ExtendedPrimitiveInformation/Data",
        "ExtendedPrimitiveInformation/Header",
    ] {
        assert_same_stream(
            &format!("{name}/{key}"),
            original[name].get(key),
            fresh[name].get(key),
        );
    }
    let back = ok(&server.call_get_component(&json!({"filepath":out,"component_name":name})));
    for i in 0..2 {
        let (a, b) = (&source[i], &back["component"]["pads"][i]);
        for key in [
            "solder_mask_expansion_mode",
            "solder_mask_expansion",
            "paste_mask_expansion_mode",
            "paste_mask_expansion",
        ] {
            assert_eq!(a.get(key), b.get(key), "pad {i} {key}");
        }
        // The whole pad tail matches, mask bytes and custom flag included,
        // except @97-100 and @103: unmodelled bytes that this sample sets to 1
        // and the from-scratch template leaves 0 (L-PAD-CUSTOM has 0 there).
        let tail = |p: &Value| {
            let mut t = base64::engine::general_purpose::STANDARD
                .decode(p["raw_tail"].as_str().unwrap())
                .unwrap();
            for offset in [97, 98, 99, 100, 103] {
                t[offset - 61] = 0;
            }
            t
        };
        assert_eq!(tail(a), tail(b), "pad {i} raw_tail");
    }
}

#[test]
fn custom_paste_windows_can_keep_a_rule_solder_opening() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let out = dir.path().join("paste.PcbLib");
    let window = |x0: f64, x1: f64| json!({"outline":[{"x":x0,"y":-0.5},{"x":x1,"y":-0.5},{"x":x1,"y":0.5},{"x":x0,"y":0.5}]});
    let mut rule = pad("1", 0.0, 0.0);
    rule["shape"] = json!("custom");
    rule["custom_shape"] =
        json!({"outline":square(),"paste_mask":[window(-0.8, -0.1), window(0.1, 0.8)]});
    let mut manual = rule.clone();
    manual["designator"] = json!("2");
    manual["x"] = json!(4.0);
    manual["solder_mask_expansion"] = json!(0.0508);
    let mut points = square();
    let mut windows = vec![window(-0.8, -0.1), window(0.1, 0.8)];
    for v in points.as_array_mut().unwrap().iter_mut().chain(
        windows
            .iter_mut()
            .flat_map(|w| w["outline"].as_array_mut().unwrap()),
    ) {
        v["x"] = json!(v["x"].as_f64().unwrap() + 4.0);
    }
    manual["custom_shape"] = json!({"outline":points,"paste_mask":windows});
    ok(&server.call_write_pcblib(&json!({
        "filepath":out,"auto_designator":false,
        "footprints":[{"name":"PASTE_ONLY","pads":[rule, manual]}]
    })));
    let fp = ok(&server.call_get_component(&json!({"filepath":out,"component_name":"PASTE_ONLY"})))
        ["component"]
        .take();
    for (i, mode) in [(0, "from_rule"), (1, "manual")] {
        let p = &fp["pads"][i];
        assert_eq!(p["solder_mask_expansion_mode"], mode, "pad {i}");
        assert_eq!(p["paste_mask_expansion_mode"], "manual", "pad {i}");
        assert!(p["custom_shape"].get("solder_mask").is_none());
        assert_eq!(p["custom_shape"]["paste_mask"].as_array().unwrap().len(), 2);
    }
    assert!((fp["pads"][1]["solder_mask_expansion"].as_f64().unwrap() - 0.0508).abs() < 1e-6);
    let streams = &component_streams(&out)["PASTE_ONLY"];
    let text = |key: &str| String::from_utf8_lossy(&streams[key]).into_owned();
    let masks = text("CustomMaskShapes");
    assert!(masks.contains("SPM0.LAYER=TOPPASTE|SPM0.SHAPE=CUSTOM"));
    assert!(!masks.contains("SOLDER"));
    let ext = text("ExtendedPrimitiveInformation/Data");
    assert!(ext.contains("|SOLDERMASKEXPANSIONMODE=Manual|SOLDERMASKEXPANSION_MANUAL=0mil|PASTEMASKEXPANSIONMODE=None"));
    assert!(ext.contains("|SOLDERMASKEXPANSIONMODE=Manual|SOLDERMASKEXPANSION_MANUAL=2mil|PASTEMASKEXPANSIONMODE=None"));
    assert_eq!(
        &streams["ExtendedPrimitiveInformation/Header"][..],
        &2u32.to_le_bytes()
    );
}

#[test]
fn errors_name_the_pad_by_designator() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let out = dir.path().join("named.PcbLib");
    let mut bad = pad("A1", 0.0, 0.0);
    bad["shape"] = json!("custom");
    bad["custom_shape"] = json!({"outline":square(),"paste_mask":[]});
    let result = server.call_write_pcblib(
        &json!({"filepath":out,"footprints":[{"name":"Named","pads":[pad("1", 5.0, 0.0), bad]}]}),
    );
    assert!(result.is_error);
    let text = get_result_text(&result);
    assert!(
        text.contains(r#"Pad "A1" (pads[1]) custom_shape:"#),
        "{text}"
    );
}

#[test]
fn a_full_circle_keeps_its_radius_in_either_path_direction() {
    use crate::altium::pcblib::{Arc, Footprint, Layer};
    let mut fp = Footprint::new("ROUND");
    fp.add_arc(Arc::circle(2.0, -3.0, 0.8, 0.1, Layer::TopLayer));
    for reverse in [true, false] {
        let edges = [super::Edge {
            track: None,
            arc: Some(0),
            reverse,
        }];
        let points = super::path_outline(&fp, &edges).unwrap();
        assert!(points.len() >= 63);
        assert!(points
            .iter()
            .all(|p| ((p.x - 2.).hypot(p.y + 3.) - 0.8).abs() < 1e-9));
        assert_eq!(points[1].y < -3., reverse);
    }
    let edges = [super::Edge {
        track: None,
        arc: Some(0),
        reverse: false,
    }];
    for (radius, reason) in [(0.0, "positive"), (100_000., "too large")] {
        fp.arcs[0].radius = radius;
        assert!(super::path_outline(&fp, &edges)
            .unwrap_err()
            .contains(reason));
    }
}

#[test]
fn mask_arc_resolution_is_checked_before_a_region_is_created() {
    use crate::altium::pcblib::{Footprint, Layer};
    let mut fp = Footprint::new("MASK");
    for invalid in [-0.01, 5000.01] {
        let polygon =
            serde_json::from_value(json!({"outline":square(), "arc_resolution":invalid})).unwrap();
        let err = super::set_region(&mut fp, Layer::TopLayer, None, polygon).unwrap_err();
        assert!(err.contains("arc resolution"));
        assert!(fp.regions.is_empty());
    }
}

#[test]
fn intersecting_custom_lands_report_copper_contact_between_two_regions() {
    let dir = test_temp_dir();
    let server = create_test_server(dir.path());
    let file = dir.path().join("Intersect.PcbLib");
    let pads = ["1", "2"].map(|number| {
        let mut p = pad(number, 0.0, 0.0);
        p["shape"] = json!("custom");
        p["custom_shape"] = json!({"outline":square()});
        p
    });
    let write = ok(&server
        .call_write_pcblib(&json!({"filepath":file, "footprints":[{"name":"LANDS","pads":pads}]})));
    let warnings = write["warnings"].as_array().unwrap();
    assert_eq!(
        warnings
            .iter()
            .filter(|w| w["type"] == "pad_copper_overlap")
            .count(),
        1
    );
}

#[test]
fn a_mask_link_must_name_a_region_and_a_pad_in_the_written_sequence() {
    use crate::altium::pcblib::{Footprint, Layer, Pad, Region};
    let mut fp = Footprint::new("Linked");
    fp.add_pad(Pad::smd("1", 0., 0., 1., 1.));
    fp.add_region(Region {
        layer: Layer::TopLayer,
        ..Region::default()
    });
    fp.add_region(Region {
        layer: Layer::TopSolder,
        ..Region::default()
    });
    let mut data = vec![0; 4];
    for fields in [
        "|OBJECTID=Track|PRIMITIVEINDEX=0",
        "|OBJECTID=Pad|PRIMITIVEINDEX=1",
        "|OBJECTID=Pad|PRIMITIVEINDEX=0|PRIMITIVESCOUNT=1|REF0INDEX=9",
        "|OBJECTID=Pad|PRIMITIVEINDEX=0|PRIMITIVESCOUNT=2|REF0OBJID=Region|REF0INDEX=1|REF1OBJID=Region|REF1INDEX=2",
    ] {
        crate::altium::framing::write_cstring_param_block(&mut data,fields.as_bytes());
    }
    fp.carried_streams.push(("SharedUnion".into(), data));
    assert_eq!(fp.custom_openings(), [vec![1]]);
}
