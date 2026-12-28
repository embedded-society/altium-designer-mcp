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

// `PADINDEX` in the file and in memory.
//
// In the file, the copper region of a custom pad names its pad by
// `PADINDEX` = the pad's **record index** + 1, counting every record of the
// footprint `Data` stream, not only the pads (`PCBLIB-FORMAT.md` §7.6, §5).
// In memory (and in the JSON a read reports and a write accepts) the value is
// the pad's position in `Footprint::pads` + 1, an identity that does not
// change when other records are added, removed or reordered. The reader
// converts the file value once the records are read
// (`Footprint::resolve_pad_index_on_read`), and the writer converts it back
// from the order it actually writes (`Footprint::pad_records`), so the value
// on disk is renumbered whenever the records move, as §7.6 requires.

impl Region {
    /// The position in [`Footprint::pads`] of the pad this region is the
    /// custom copper of (in-memory `PADINDEX` − 1).
    pub(crate) fn pad_index(&self) -> Option<usize> {
        self.additional_parameters
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PADINDEX"))?
            .1
            .parse::<usize>()
            .ok()?
            .checked_sub(1)
    }

    /// This region as the writer stores it, with its `PADINDEX` turned from
    /// the in-memory pad ordinal into the pad's record index + 1
    /// (`PCBLIB-FORMAT.md` §7.6); `pad_records[i]` is the record index of
    /// pad `i`. `None` when the stored value would be the in-memory one, so
    /// the common case encodes the region itself. A link to a pad the
    /// footprint does not have is left out: any number would name another
    /// record.
    pub(crate) fn with_record_pad_index(&self, pad_records: &[usize]) -> Option<Self> {
        let ordinal = self.pad_index()?;
        let record = pad_records.get(ordinal).copied();
        if record == Some(ordinal) {
            return None;
        }
        let mut region = self.clone();
        if let Some(record) = record {
            for (key, value) in &mut region.additional_parameters {
                if key.eq_ignore_ascii_case("PADINDEX") {
                    *value = (record + 1).to_string();
                }
            }
        } else {
            tracing::warn!(
                pad = ordinal + 1,
                "custom pad copper names a pad the footprint does not have; PADINDEX dropped"
            );
            region.forget_pad_index();
        }
        Some(region)
    }

    /// Removes `PADINDEX` from the region's parameters and their order.
    fn forget_pad_index(&mut self) {
        self.additional_parameters
            .retain(|(k, _)| !k.eq_ignore_ascii_case("PADINDEX"));
        self.param_key_order
            .retain(|k| !k.eq_ignore_ascii_case("PADINDEX"));
    }
}

impl Footprint {
    /// The record index of each pad, by its position in [`Self::pads`], in
    /// the order [`Self::write_sequence`] writes the records.
    pub(crate) fn pad_records(&self) -> Vec<usize> {
        let mut records = vec![0; self.pads.len()];
        for (record, (kind, index)) in self.write_sequence().into_iter().enumerate() {
            if kind == PrimitiveKind::Pad {
                records[index] = record;
            }
        }
        records
    }

    /// Turns each region's `PADINDEX` as read from the file (the pad's record
    /// index + 1, `PCBLIB-FORMAT.md` §7.6) into the in-memory pad ordinal + 1.
    /// A value that names no pad record is dropped with a warning: Altium
    /// Designer attaches the copper to "whatever pad record the value names",
    /// so such a region is plain copper, and keeping the number would make it
    /// name a pad once the writer converts it back.
    pub(crate) fn resolve_pad_index_on_read(&mut self) {
        if !self.regions.iter().any(|r| {
            r.additional_parameters
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("PADINDEX"))
        }) {
            return;
        }
        let sequence = self.write_sequence();
        for region in &mut self.regions {
            let Some(value) = region
                .additional_parameters
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case("PADINDEX"))
                .map(|(_, v)| v)
            else {
                continue;
            };
            let Ok(number) = value.parse::<usize>() else {
                continue;
            };
            if number == 0 {
                continue;
            }
            match sequence.get(number - 1) {
                Some(&(PrimitiveKind::Pad, ordinal)) => *value = (ordinal + 1).to_string(),
                target => {
                    tracing::warn!(
                        footprint = %self.name,
                        padindex = number,
                        target = ?target.map(|&(kind, _)| kind),
                        "PADINDEX names no pad record; the region is read as plain copper"
                    );
                    region.forget_pad_index();
                }
            }
        }
    }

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

#[cfg(test)]
mod tests {
    use super::super::{Footprint, Layer, Pad, PcbLib, PrimitiveKind, Region, Track};

    /// Every `PADINDEX=` value in the footprint's written `Data` stream.
    fn stored_pad_indices(lib: &mut PcbLib, footprint: &str) -> Vec<usize> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).unwrap();
        let mut compound = cfb::CompoundFile::open(buffer).unwrap();
        let storage = lib
            .get(footprint)
            .and_then(|fp| fp.storage_name.clone())
            .unwrap_or_else(|| footprint.to_string());
        let mut data = Vec::new();
        std::io::Read::read_to_end(
            &mut compound.open_stream(format!("/{storage}/Data")).unwrap(),
            &mut data,
        )
        .unwrap();
        let text = String::from_utf8_lossy(&data);
        text.match_indices("PADINDEX=")
            .map(|(at, key)| {
                text[at + key.len()..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap()
            })
            .collect()
    }

    /// Writes `lib` and reads it back.
    fn round_trip(lib: &mut PcbLib) -> PcbLib {
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).unwrap();
        buffer.set_position(0);
        PcbLib::read(buffer).unwrap()
    }

    /// A footprint stored as track, pad "1", pad "2", with pad "2" custom.
    fn track_first() -> PcbLib {
        let mut fp = Footprint::new("T");
        fp.add_track(Track::new(-3.0, 2.0, 3.0, 2.0, 0.15, Layer::TopOverlay));
        fp.add_pad(Pad::smd("1", -1.0, 0.0, 0.5, 0.5));
        fp.add_pad(Pad::smd("2", 1.0, 0.0, 0.5, 0.5));
        let mut copper = Region::rectangle(0.5, -0.5, 1.5, 0.5, Layer::TopLayer);
        copper
            .additional_parameters
            .push(("PADINDEX".into(), "2".into()));
        fp.add_region(copper);
        let mut lib = PcbLib::new();
        lib.add(fp);
        lib
    }

    /// `PADINDEX` is the pad's record index + 1 over all records of `Data`
    /// (`PCBLIB-FORMAT.md` §7.6): with a track first, pad "2" is record 2, so
    /// the file holds 3, and the reader attaches the copper to pad "2" again.
    #[test]
    fn padindex_counts_every_record_when_a_track_precedes_the_pads() {
        let mut lib = track_first();
        assert_eq!(stored_pad_indices(&mut lib, "T"), [3]);
        let back = round_trip(&mut lib);
        let fp = back.get("T").unwrap();
        assert_eq!(fp.custom_pad_regions(), [None, Some(0)]);
        assert_eq!(fp.regions[0].pad_index(), Some(1));
    }

    /// A writer that moves records renumbers `PADINDEX` (§7.6): dropping the
    /// leading track, or putting two more records before the pads, changes
    /// the stored value and keeps the link on pad "2".
    #[test]
    fn padindex_is_renumbered_when_records_move() {
        let mut lib = round_trip(&mut track_first());
        let fp = lib.get_mut("T").unwrap();
        fp.tracks.clear();
        fp.primitive_order.retain(|&k| k != PrimitiveKind::Track);
        assert_eq!(stored_pad_indices(&mut lib, "T"), [2]);

        let fp = lib.get_mut("T").unwrap();
        fp.add_track(Track::new(0.0, 3.0, 1.0, 3.0, 0.15, Layer::TopOverlay));
        fp.add_track(Track::new(0.0, 4.0, 1.0, 4.0, 0.15, Layer::TopOverlay));
        fp.primitive_order.rotate_right(2);
        assert_eq!(stored_pad_indices(&mut lib, "T"), [4]);
        let back = round_trip(&mut lib);
        assert_eq!(back.get("T").unwrap().custom_pad_regions(), [None, Some(0)]);
    }

    /// Footprints built with the pads first (every footprint written from
    /// JSON) store the same numbers as before: record index = pad ordinal.
    #[test]
    fn pads_first_footprints_keep_their_padindex() {
        let mut lib = track_first();
        lib.get_mut("T").unwrap().primitive_order.rotate_left(1);
        assert_eq!(stored_pad_indices(&mut lib, "T"), [2]);
    }

    /// The Altium-saved custom pads of `test_pads_two_custom.PcbLib` hold
    /// `PADINDEX` 1 and 2 with the pads first. With a record put before them
    /// the values follow the pads, and the copper stays on its own pad.
    #[test]
    fn an_altium_custom_pad_keeps_its_copper_when_a_record_is_put_first() {
        let mut lib = PcbLib::open("scripts/samples/manual/test_pads_two_custom.PcbLib").unwrap();
        assert_eq!(stored_pad_indices(&mut lib, "TWO_CUSTOM_PADS"), [1, 2]);
        let before = lib.get("TWO_CUSTOM_PADS").unwrap().custom_pad_regions();
        let fp = lib.get_mut("TWO_CUSTOM_PADS").unwrap();
        fp.add_track(Track::new(0.0, 3.0, 1.0, 3.0, 0.15, Layer::TopOverlay));
        fp.primitive_order.rotate_right(1);
        assert_eq!(stored_pad_indices(&mut lib, "TWO_CUSTOM_PADS"), [2, 3]);
        let back = round_trip(&mut lib);
        assert_eq!(
            back.get("TWO_CUSTOM_PADS").unwrap().custom_pad_regions(),
            before
        );
    }

    /// A `PADINDEX` that names a record that is not a pad attaches nothing
    /// (§7.6: the copper goes to "whatever pad record the value names"); the
    /// reader drops it so a later write cannot turn it into a link.
    #[test]
    fn a_padindex_naming_a_track_is_read_as_plain_copper() {
        let mut lib = track_first();
        let fp = lib.get_mut("T").unwrap();
        // In memory pad "1"; the writer stores record 1 + 1 = 2. Make the
        // file name record 0 (the track) instead by writing the raw value.
        fp.regions[0].additional_parameters[0].1 = "1".into();
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).unwrap();
        let bytes = buffer.into_inner();
        let key = b"PADINDEX=2";
        let patched = bytes.windows(key.len()).position(|w| w == key).map(|at| {
            let mut b = bytes.clone();
            b[at + key.len() - 1] = b'1';
            b
        });
        let back = PcbLib::read(std::io::Cursor::new(patched.expect("value in a stream"))).unwrap();
        let fp = back.get("T").unwrap();
        assert_eq!(fp.custom_pad_regions(), [None, None]);
        assert_eq!(fp.regions[0].pad_index(), None);
    }
}
