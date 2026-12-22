//! MCP view of Altium's linked pad and region records. The region remains in
//! the primitive list so that an echo keeps its position, identity and bytes.

use crate::altium::pcblib::{Footprint, Layer, Pad, PadStackMode, Region, RegionKind, Vertex};
use crate::mcp::server::McpServer;
use serde::Deserialize;
use serde_json::{json, Value};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shape {
    region_index: Option<usize>,
    outline: Option<Vec<Vertex>>,
    #[serde(default)]
    holes: Vec<Vec<Vertex>>,
    path: Option<Vec<Edge>>,
    solder_mask: Option<Vec<Polygon>>,
    paste_mask: Option<Vec<Polygon>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Polygon {
    outline: Vec<Vertex>,
    #[serde(default)]
    holes: Vec<Vec<Vertex>>,
    arc_resolution: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edge {
    track: Option<usize>,
    arc: Option<usize>,
    #[serde(default)]
    reverse: bool,
}

fn polygon(region: &Region) -> Value {
    json!({"outline":region.vertices, "holes":region.holes})
}

/// Keep the native pad dimensions in the JSON as the size of its anchor.
/// The polygon is in footprint coordinates, never relative to that anchor.
pub(super) fn describe(fp: &Footprint, output: &mut Value) {
    let links = fp.custom_pad_regions();
    if links.iter().all(Option::is_none) {
        return;
    }
    let openings = fp.custom_openings();
    for (i, link) in links.into_iter().enumerate() {
        let Some(r) = link else { continue };
        let mut shape = polygon(&fp.regions[r]);
        shape["region_index"] = json!(r);
        for (key, layer) in mask_layers(fp.pads[i].layer) {
            let contours: Vec<_> = openings[i]
                .iter()
                .map(|&j| &fp.regions[j])
                .filter(|region| region.layer == layer)
                .map(|r| {
                    let mut p = polygon(r);
                    p["arc_resolution"] = json!(r.arc_resolution);
                    p
                })
                .collect();
            if !contours.is_empty() {
                shape[key] = Value::Array(contours);
            }
        }
        let pad = &mut output["pads"][i];
        pad["shape"] = json!("custom");
        pad["custom_shape"] = shape;
    }
}

fn mask_layers(layer: Layer) -> [(&'static str, Layer); 2] {
    if layer == Layer::TopLayer {
        [
            ("solder_mask", Layer::TopSolder),
            ("paste_mask", Layer::TopPaste),
        ]
    } else {
        [
            ("solder_mask", Layer::BottomSolder),
            ("paste_mask", Layer::BottomPaste),
        ]
    }
}

pub(super) fn parse_anchor(input: &Value) -> Result<Pad, String> {
    let custom = input
        .get("shape")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("custom"));
    if custom != input.get("custom_shape").is_some() {
        return Err("Supply shape 'custom' and custom_shape together".into());
    }
    if !custom {
        return McpServer::parse_pad(input);
    }
    if input.get("corner_radius_percent").is_some() {
        return Err(
            "Define custom pad corners in the outline, not with corner_radius_percent".into(),
        );
    }
    let mut anchor = input.clone();
    anchor["shape"] = json!("round");
    for key in ["solder_mask", "paste_mask"] {
        let mode = format!("{key}_expansion_mode");
        let expansion = input.get(format!("{key}_expansion"));
        if let Some(value) = expansion {
            McpServer::validate_coordinate(
                value.as_f64().ok_or("Expected a numeric mask expansion")?,
                key,
            )?;
        }
        if anchor.get(&mode).is_none() {
            anchor[&mode] = if expansion.is_some() {
                json!("manual")
            } else {
                json!("from_rule")
            };
        }
    }
    McpServer::parse_pad(&anchor)
}

pub(super) fn apply_all(fp: &mut Footprint, input: &Value) -> Result<(), String> {
    if let Some(pads) = input.get("pads").and_then(Value::as_array) {
        for (i, pad) in pads.iter().enumerate() {
            if let Some(shape) = pad.get("custom_shape") {
                // Name the pad as the caller knows it: by designator, with
                // its zero-based position in the pads array.
                let designator = pad.get("designator").and_then(Value::as_str);
                apply(fp, i, shape).map_err(|e| {
                    designator.map_or_else(
                        || format!("pads[{i}] custom_shape: {e}"),
                        |d| format!("Pad {d:?} (pads[{i}]) custom_shape: {e}"),
                    )
                })?;
            }
        }
    }
    Ok(())
}

pub(super) fn apply(fp: &mut Footprint, i: usize, input: &Value) -> Result<(), String> {
    let shape: Shape = serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    let pad = &fp.pads[i];
    let layer = pad.layer;
    if !matches!(layer, Layer::TopLayer | Layer::BottomLayer)
        || pad.stack_mode != PadStackMode::Simple
        || pad.hole_size.unwrap_or_default() != 0.0
    {
        return Err("Custom copper needs a simple Top or Bottom Layer SMD pad".into());
    }
    if !fp.carried_streams.is_empty() && fp.carried_streams_sequence != fp.kind_sequence() {
        return Err("Cannot relink custom pads after the primitive sequence changed".into());
    }
    let linked = fp.custom_pad_regions()[i];
    if let (Some(a), Some(b)) = (linked, shape.region_index) {
        if a != b {
            return Err("region_index does not match the existing custom pad".into());
        }
    }
    let target = linked.or(shape.region_index);
    if let Some(r) = target {
        let source = fp.regions.get(r).ok_or("region_index out of range")?;
        if source.layer != layer
            || source.kind != RegionKind::Copper
            || source.pad_index().is_some_and(|p| p != i)
        {
            return Err("Expected an unclaimed copper region on the pad layer".into());
        }
        if linked.is_none() {
            source.check_polygon()?;
        }
    }
    let outline = match (shape.outline, shape.path) {
        (Some(v), None) => Some(v),
        (None, Some(edges)) => Some(path_outline(fp, &edges)?),
        (None, None) if target.is_some() && shape.holes.is_empty() => None,
        _ => return Err("Supply an outline, a region_index or an ordered closed path".into()),
    };
    let r = if let Some(outline) = outline {
        set_region(
            fp,
            layer,
            target,
            Polygon {
                outline,
                holes: shape.holes,
                arc_resolution: None,
            },
        )?
    } else {
        target.ok_or("Missing source region")?
    };
    let mut openings = Vec::new();
    if shape.solder_mask.is_some() || shape.paste_mask.is_some() {
        let existing = fp.custom_openings();
        for ((key, side), polys) in mask_layers(layer)
            .into_iter()
            .zip([shape.solder_mask, shape.paste_mask])
        {
            let old: Vec<_> = existing[i]
                .iter()
                .copied()
                .filter(|&j| fp.regions[j].layer == side)
                .collect();
            // A layer left out keeps its rule or manual expansion on a new
            // pad, and its existing openings on a linked one.
            let Some(polys) = polys else { continue };
            if linked.is_some() && polys.len() != old.len() {
                return Err(format!(
                    "Keep the existing number of {key} openings when editing a custom pad"
                ));
            }
            if polys.is_empty() {
                return Err(format!(
                    "Supply at least one {key} polygon, or leave {key} out to keep the pad's \
                     expansion"
                ));
            }
            for (j, p) in polys.into_iter().enumerate() {
                openings.push(set_region(fp, side, old.get(j).copied(), p)?);
            }
        }
    }
    if linked.is_none() {
        fp.link_custom_pad(i, r, &openings)?;
    }
    Ok(())
}

fn set_region(
    fp: &mut Footprint,
    layer: Layer,
    target: Option<usize>,
    polygon: Polygon,
) -> Result<usize, String> {
    let Polygon {
        outline,
        holes,
        arc_resolution,
    } = polygon;
    if arc_resolution.is_some_and(|v| !v.is_finite() || !(0.0..=5000.0).contains(&v)) {
        return Err("Invalid mask arc resolution".into());
    }
    if let Some(i) = target {
        let old = &fp.regions[i];
        if old.vertices == outline
            && old.holes == holes
            && arc_resolution.is_none_or(|a| (a - old.arc_resolution).abs() < f64::EPSILON)
        {
            return Ok(i);
        }
    }
    if let Some(i) = target {
        let region = &mut fp.regions[i];
        region.vertices = outline;
        region.holes = holes;
        region.raw_contours = None;
        if let Some(a) = arc_resolution {
            region.arc_resolution = a;
        }
        region.check_polygon()?;
        Ok(i)
    } else {
        let i = fp.regions.len();
        let region = Region {
            layer,
            vertices: outline,
            holes,
            arc_resolution: arc_resolution.unwrap_or(0.00254),
            name: " ".into(),
            ..Region::default()
        };
        region.check_polygon()?;
        fp.add_region(region);
        Ok(i)
    }
}

/// Copy an ordered, closed chain of centre lines. Source primitives stay put.
/// Inscribed arc chords deviate by at most 0.001 mm from the circular arc.
fn path_outline(fp: &Footprint, edges: &[Edge]) -> Result<Vec<Vertex>, String> {
    let mut points = Vec::new();
    let close = |a: Vertex, b: Vertex| (a.x - b.x).hypot(a.y - b.y) <= 0.000_003;
    for edge in edges {
        let mut segment = match (edge.track, edge.arc) {
            (Some(i), None) => {
                let t = fp.tracks.get(i).ok_or("Track index out of range")?;
                vec![Vertex { x: t.x1, y: t.y1 }, Vertex { x: t.x2, y: t.y2 }]
            }
            (None, Some(i)) => {
                let arc = fp.arcs.get(i).ok_or("Arc index out of range")?;
                if arc.radius <= 0.0 {
                    return Err("Path arc radius must be positive".into());
                }
                let mut sweep = (arc.end_angle - arc.start_angle).rem_euclid(360.0);
                if sweep == 0.0 {
                    sweep = 360.0;
                }
                let step = 2.0 * (1.0 - 0.001 / arc.radius).clamp(0.0, 1.0).acos();
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let count = (sweep.to_radians() / step).ceil().max(3.0) as u32;
                if count > 4096 {
                    return Err("Path arc is too large".into());
                }
                (0..=count)
                    .map(|k| {
                        let angle = (arc.start_angle + sweep * f64::from(k) / f64::from(count))
                            .to_radians();
                        Vertex {
                            x: arc.radius.mul_add(angle.cos(), arc.x),
                            y: arc.radius.mul_add(angle.sin(), arc.y),
                        }
                    })
                    .collect()
            }
            _ => return Err("Each path edge needs one track or arc index".into()),
        };
        if edge.reverse {
            segment.reverse();
        }
        if let Some(&last) = points.last() {
            if !close(last, segment[0]) {
                return Err("Disconnected custom pad path".into());
            }
            points.extend_from_slice(&segment[1..]);
        } else {
            points = segment;
        }
        if points.len() > 4097 {
            return Err("Custom pad path exceeds 4096 vertices".into());
        }
    }
    if points.len() < 4 || !close(points[0], points.pop().unwrap()) {
        return Err("Custom pad path must be closed".into());
    }
    Ok(points)
}
