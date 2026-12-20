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
        let pad = &mut self.pads[index];
        pad.width = super::units::MM_PER_MIL;
        pad.height = pad.width;
        pad.shape = PadShape::Round;
        pad.corner_radius_percent = None;
        pad.raw_size_shape_block = None;
        pad.raw_size_shape_basis = None;
        let streams = &mut self.carried_streams;
        if openings.is_empty() {
            let r = position(PrimitiveKind::Region, region);
            let record = expansion_record(pad, r);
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
        } else {
            // AD 26.12.2 test_pads.PcbLib suppresses the ordinary openings
            // with this sentinel (-999989999 internal units).
            let sentinel = super::units::to_mm(-999_989_999);
            pad.solder_mask_expansion = Some(sentinel);
            pad.paste_mask_expansion = Some(sentinel);
            pad.solder_mask_expansion_mode = MaskExpansionMode::Manual;
            pad.paste_mask_expansion_mode = MaskExpansionMode::Manual;
            let side = if pad.layer == Layer::TopLayer {
                "TOP"
            } else {
                "BOTTOM"
            };
            let p = position(PrimitiveKind::Pad, index);
            let mask = format!(
                "|PRIMITIVEINDEX={p}\
                 |SPM0.LAYER={side}PASTE|SPM0.SHAPE=CUSTOM|SPM0.XSIZE=0|SPM0.YSIZE=0\
                 |SPM1.LAYER={side}SOLDER|SPM1.SHAPE=CUSTOM|SPM1.XSIZE=0|SPM1.YSIZE=0"
            );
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
        super::writer::set_custom_pad_mask(pad, !openings.is_empty());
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

fn expansion_record(pad: &Pad, region: usize) -> String {
    let expansion = |mode, value: Option<f64>| {
        super::writer::format_mil_coord(if mode == MaskExpansionMode::Manual {
            value.unwrap_or_default()
        } else {
            0.0
        })
    };
    let solder = expansion(pad.solder_mask_expansion_mode, pad.solder_mask_expansion);
    let paste = expansion(pad.paste_mask_expansion_mode, pad.paste_mask_expansion);
    format!(
        "|PRIMITIVEINDEX={region}|PRIMITIVEOBJECTID=Region|TYPE=Mask\
         |SOLDERMASKEXPANSIONMODE=Manual|SOLDERMASKEXPANSION_MANUAL={solder}\
         |PASTEMASKEXPANSIONMODE=Manual|PASTEMASKEXPANSION_MANUAL={paste}"
    )
}
