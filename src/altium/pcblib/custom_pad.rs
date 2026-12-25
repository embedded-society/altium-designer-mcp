//! A custom land is an ordinary round anchor plus a linked copper region.
//! Keep the actual records in the primitive lists, including their order and
//! identity. Derive the link on demand so no second copy of the geometry drifts.

use super::{
    Footprint, Layer, MaskExpansionMode, Pad, PadShape, PrimitiveKind, Region, RegionKind,
};
use crate::altium::framing::{read_block, write_cstring_param_block};
use std::fmt::Write as _;

const EXT: &str = "ExtendedPrimitiveInformation/Data";
const HEADER: &str = "ExtendedPrimitiveInformation/Header";
const MASK: &str = "CustomMaskShapes";
const UNION: &str = "SharedUnion";

impl Region {
    pub(crate) fn pad_index(&self) -> Option<usize> {
        self.additional_parameters
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PADINDEX"))?
            .1
            .parse::<usize>()
            .ok()?
            .checked_sub(1)
    }
}

impl Footprint {
    /// Auto-generated designator text and STEP bodies follow the indexed
    /// primitives. Appending them does not shift any custom pad links.
    pub(super) fn can_replay_streams(&self) -> bool {
        let sequence = self.kind_sequence();
        let original = &self.carried_streams_sequence;
        sequence == *original
            || (!original.is_empty()
                && self.regions.iter().any(|r| r.pad_index().is_some())
                && sequence
                    .strip_prefix(original.as_slice())
                    .is_some_and(|tail| {
                        tail.iter().all(|kind| {
                            matches!(kind, PrimitiveKind::Text | PrimitiveKind::ComponentBody)
                        })
                    }))
    }

    /// Region indices by pad ordinal. An unlinked copper pour, a solder
    /// opening or a region on the opposite side cannot define a pad.
    #[must_use]
    pub fn custom_pad_regions(&self) -> Vec<Option<usize>> {
        let mut regions = vec![None; self.pads.len()];
        for (index, region) in self.regions.iter().enumerate() {
            let Some(i) = region.pad_index() else {
                continue;
            };
            if let Some(pad) = self.pads.get(i) {
                if region.kind == RegionKind::Copper
                    && region.layer == pad.layer
                    && matches!(pad.layer, Layer::TopLayer | Layer::BottomLayer)
                    && region.vertices.len() >= 3
                {
                    regions[i] = Some(index);
                }
            }
        }
        regions
    }

    /// The mask streams use zero-based positions in the complete primitive
    /// sequence, unlike the one-based PADINDEX on the copper region.
    pub(crate) fn custom_openings(&self) -> Vec<Vec<usize>> {
        let mut result = vec![Vec::new(); self.pads.len()];
        let Some((_, data)) = self.carried_streams.iter().find(|(k, _)| k == UNION) else {
            return result;
        };
        let sequence = self.write_sequence();
        // A mask region can belong to only one pad. Ignore repeated references
        // so a corrupt union cannot amplify a large outline in the response.
        let mut seen = vec![false; self.regions.len()];
        let mut offset = 4;
        while let Some((record, next)) = read_block(data, offset) {
            offset = next;
            let fields = crate::altium::parse_pipe_params_raw(&String::from_utf8_lossy(record));
            if fields.get("OBJECTID").map(String::as_str) != Some("Pad") {
                continue;
            }
            let number = |key: &str| fields.get(key)?.parse::<usize>().ok();
            let Some(&(PrimitiveKind::Pad, pad)) =
                number("PRIMITIVEINDEX").and_then(|i| sequence.get(i))
            else {
                continue;
            };
            for n in 0..number("PRIMITIVESCOUNT").unwrap_or(0).min(fields.len()) {
                let Some(&(PrimitiveKind::Region, r)) =
                    number(&format!("REF{n}INDEX")).and_then(|i| sequence.get(i))
                else {
                    continue;
                };
                if !seen[r]
                    && fields
                        .get(&format!("REF{n}OBJID"))
                        .is_some_and(|v| v == "Region")
                    && matches!(
                        self.regions[r].layer,
                        Layer::TopSolder
                            | Layer::TopPaste
                            | Layer::BottomSolder
                            | Layer::BottomPaste
                    )
                {
                    seen[r] = true;
                    result[pad].push(r);
                }
            }
        }
        result
    }

    /// Attach copper and optional independent openings to a simple SMD pad.
    /// All primitive positions are final apart from trailing text and bodies.
    pub(crate) fn link_custom_pad(
        &mut self,
        index: usize,
        region: usize,
        openings: &[usize],
    ) -> Result<(), String> {
        let copper = &mut self.regions[region];
        copper
            .additional_parameters
            .push(("PADINDEX".into(), (index + 1).to_string()));
        if !copper.param_key_order.is_empty() {
            copper.param_key_order.push("PADINDEX".into());
        }
        let sequence = self.write_sequence();
        let position = |kind, i| {
            sequence
                .iter()
                .position(|&slot| slot == (kind, i))
                .expect("write_sequence includes every primitive")
        };
        // Each mask layer is custom only when it has openings. AD 26.12.2
        // stores a pad with a custom solder opening and rule paste (pad 2 of
        // TWO_CUSTOM_PADS in test_pads.PcbLib) with one SPM entry and the
        // paste expansion left on its rule.
        let on = |layers: [Layer; 2]| {
            openings
                .iter()
                .any(|&i| layers.contains(&self.regions[i].layer))
        };
        let solder = on([Layer::TopSolder, Layer::BottomSolder]);
        let paste = on([Layer::TopPaste, Layer::BottomPaste]);
        let pad = &mut self.pads[index];
        pad.width = super::units::MM_PER_MIL;
        pad.height = pad.width;
        pad.shape = PadShape::Round;
        pad.corner_radius_percent = None;
        pad.raw_size_shape_block = None;
        pad.raw_size_shape_basis = None;
        let streams = &mut self.carried_streams;
        // With both layers custom, AD 26.12.2 writes no region mask entry.
        if !(solder && paste) {
            let r = position(PrimitiveKind::Region, region);
            let record = expansion_record(pad, r, solder, paste);
            let mut data = take_stream(streams, EXT);
            let mut count = 0u32;
            let mut offset = 0;
            while offset < data.len() {
                let (block, next) =
                    read_block(&data, offset).ok_or("Malformed ExtendedPrimitiveInformation")?;
                let fields = crate::altium::parse_pipe_params_raw(&String::from_utf8_lossy(block));
                if fields.get("PRIMITIVEINDEX") == Some(&r.to_string())
                    && fields.get("TYPE").is_some_and(|s| s == "Mask")
                {
                    return Err("Source region already has mask settings".into());
                }
                offset = next;
                count += 1;
            }
            write_cstring_param_block(&mut data, record.as_bytes());
            take_stream(streams, HEADER);
            streams.push((HEADER.into(), (count + 1).to_le_bytes().to_vec()));
            streams.push((EXT.into(), data));
        }
        if solder || paste {
            // AD 26.12.2 test_pads.PcbLib suppresses the ordinary openings
            // with this sentinel (-999989999 internal units).
            let sentinel = Some(super::units::to_mm(-999_989_999));
            if solder {
                pad.solder_mask_expansion = sentinel;
                pad.solder_mask_expansion_mode = MaskExpansionMode::Manual;
            }
            if paste {
                pad.paste_mask_expansion = sentinel;
                pad.paste_mask_expansion_mode = MaskExpansionMode::Manual;
            }
            let side = if pad.layer == Layer::TopLayer {
                "TOP"
            } else {
                "BOTTOM"
            };
            let p = position(PrimitiveKind::Pad, index);
            // Paste first, as Altium lists them.
            let mut mask = format!("|PRIMITIVEINDEX={p}");
            for (n, layer) in [(paste, "PASTE"), (solder, "SOLDER")]
                .into_iter()
                .filter_map(|(custom, layer)| custom.then_some(layer))
                .enumerate()
            {
                let _ = write!(
                    mask,
                    "|SPM{n}.LAYER={side}{layer}|SPM{n}.SHAPE=CUSTOM|SPM{n}.XSIZE=0|SPM{n}.YSIZE=0"
                );
            }
            let mut union = format!(
                "|PRIMITIVEINDEX={p}|OBJECTID=Pad|PRIMITIVESCOUNT={}",
                openings.len()
            );
            for (n, &i) in openings.iter().enumerate() {
                let pos = position(PrimitiveKind::Region, i);
                let _ = write!(union, "|REF{n}INDEX={pos}|REF{n}OBJID=Region");
            }
            append_counted(streams, MASK, &mask)?;
            append_counted(streams, UNION, &union)?;
        }
        super::writer::set_custom_pad_mask(pad, solder || paste, solder);
        self.carried_streams_sequence = self.kind_sequence();
        Ok(())
    }
}

fn take_stream(streams: &mut Vec<(String, Vec<u8>)>, name: &str) -> Vec<u8> {
    streams
        .iter()
        .position(|(k, _)| k == name)
        .map(|i| streams.remove(i).1)
        .unwrap_or_default()
}

fn append_counted(
    streams: &mut Vec<(String, Vec<u8>)>,
    name: &str,
    record: &str,
) -> Result<(), String> {
    let mut data = take_stream(streams, name);
    if data.is_empty() {
        data.extend_from_slice(&0u32.to_le_bytes());
    }
    let bytes = data
        .get_mut(..4)
        .ok_or_else(|| format!("Malformed {name}"))?;
    let count = u32::from_le_bytes(bytes[..].try_into().unwrap())
        .checked_add(1)
        .ok_or("Too many mask records")?;
    bytes.copy_from_slice(&count.to_le_bytes());
    write_cstring_param_block(&mut data, record.as_bytes());
    streams.push((name.into(), data));
    Ok(())
}

/// The copper region's mask entry. A layer with a custom opening is `None`
/// (AD 26.12.2, pad 2 of `TWO_CUSTOM_PADS`); the others carry the pad's
/// expansion, a rule expansion as Manual 0mil.
fn expansion_record(pad: &Pad, region: usize, solder_custom: bool, paste_custom: bool) -> String {
    let expansion = |key, custom, mode, value: Option<f64>| {
        if custom {
            return format!("|{key}MASKEXPANSIONMODE=None");
        }
        let mil = super::writer::format_mil_coord(if mode == MaskExpansionMode::Manual {
            value.unwrap_or_default()
        } else {
            0.0
        });
        format!("|{key}MASKEXPANSIONMODE=Manual|{key}MASKEXPANSION_MANUAL={mil}")
    };
    let solder = expansion(
        "SOLDER",
        solder_custom,
        pad.solder_mask_expansion_mode,
        pad.solder_mask_expansion,
    );
    let paste = expansion(
        "PASTE",
        paste_custom,
        pad.paste_mask_expansion_mode,
        pad.paste_mask_expansion,
    );
    format!("|PRIMITIVEINDEX={region}|PRIMITIVEOBJECTID=Region|TYPE=Mask{solder}{paste}")
}
