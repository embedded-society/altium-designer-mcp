//! A pad's or via's own polygon-connect style ([`PolygonConnect`]): how a
//! polygon pour on its net joins it.
//!
//! Both records keep it the same way — an entry count, an entry size of 30
//! and that many 30-byte entries — at different offsets:
//!
//! | Record | Count (`i32`) | Entry size (`i32`) | Entries |
//! |--------|---------------|--------------------|---------|
//! | Pad main block | @176 | @176 + *N* | @180 + *N* |
//! | Via block | @300 | @304 | @308 |
//!
//! *N* is the pad's main-block extension length, the `u32` at 172
//! (`PCBDOC-FORMAT.md` §6.16.5): 18 in an AD24 pad (194 bytes without an
//! entry), 26 in the pad Altium Designer 26 writes (202 bytes). A pad without
//! an entry ends at 176 + *N*, with no entry size; a via always carries the
//! entry size, and every via field that follows its entries moves along by
//! 30 bytes per entry. Only the first entry is modelled; every
//! sample holds at most one (`manual/thermal_relief.PcbLib` for pads,
//! `manual/plane_and_via.PcbLib` for vias).

use super::primitives::{PolygonConnect, PowerPlaneConnectStyle};
use super::units::{from_mm, to_mm};
use crate::altium::bytes::read_i32_le as read_i32;

/// Length of one entry.
pub const ENTRY_LEN: usize = 30;

/// v1.6.1 stamped N = 26 on a new pad but cut its block to 194 bytes
/// before appending the override. Match only that complete, present entry.
/// A genuine 202-byte base can have 30 at offset 194 in its delay field.
pub(super) fn has_v161_pad_override(record: &[u8]) -> bool {
    record.len() == 198 + ENTRY_LEN
        && read_i32(record, 172) == Some(26)
        && read_i32(record, 176) == Some(1)
        && read_i32(record, 194) == Some(30)
        && record.get(202) == Some(&1)
}

/// Where a record keeps its entries.
pub struct Layout {
    /// Offset of the `i32` entry count.
    count_at: usize,
    /// Offset of the `i32` entry size (30), when the record has no
    /// extension length; see `extension_at`.
    size_at: usize,
    /// Offset of the `u32` extension length *N* whose end the entry size
    /// follows (the pad's @172, `PCBDOC-FORMAT.md` §6.16.5), if any.
    extension_at: Option<usize>,
    /// Whether the entry size is written only while there are entries.
    size_only_with_entries: bool,
}

impl Layout {
    /// Offset of the entry size in `record`: 176 + *N* for a pad, a fixed
    /// offset for a via.
    fn size_at(&self, record: &[u8]) -> usize {
        self.extension_at.map_or(self.size_at, |at| {
            if has_v161_pad_override(record) {
                return self.size_at;
            }
            read_i32(record, at)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (4..=64).contains(n))
                .map_or(self.size_at, |n| at + 4 + n)
        })
    }

    /// Offset of the first entry in `record`.
    fn entries_at(&self, record: &[u8]) -> usize {
        self.size_at(record) + 4
    }
}

/// A pad's main block; 194 = 176 + 18 where the block holds no *N*.
pub const PAD: Layout = Layout {
    count_at: 176,
    size_at: 194,
    extension_at: Some(172),
    size_only_with_entries: true,
};

/// A via's block.
pub const VIA: Layout = Layout {
    count_at: 300,
    size_at: 304,
    extension_at: None,
    size_only_with_entries: false,
};

/// The entry AD24 writes for a pad whose Thermal Relief box is ticked and
/// nothing else is changed (`manual/thermal_relief.PcbLib`).
#[rustfmt::skip]
pub const PAD_ENTRY_TEMPLATE: [u8; ENTRY_LEN] = [
    0x00,0x00,0x00,0x00,                      // reserved
    0x01, 0x00,                               // present; style Relief
    0xA0,0x86,0x01,0x00, 0xA0,0x86,0x01,0x00, // air gap, conductor width: 10 mil
    0x01, 0x04,                               // 90 degrees; 4 conductors
    0x00,0x00,0x00, 0x01,0x00,0x00,0x00,      // not modelled
    0x00,                                     // Auto conductors off
    0xF0,0x49,0x02,0x00, 0x00, 0x00,          // min distance 15 mil, unticked; reserved
];

/// The entry an older Altium wrote on every via it saved
/// (`manual/plane_and_via.PcbLib`); it differs from the pad's only in the
/// four bytes this crate does not model.
#[rustfmt::skip]
pub const VIA_ENTRY_TEMPLATE: [u8; ENTRY_LEN] = [
    0x00,0x00,0x00,0x00,
    0x01, 0x00,
    0xA0,0x86,0x01,0x00, 0xA0,0x86,0x01,0x00,
    0x01, 0x04,
    0x00,0x00,0x00, 0x40,0x0D,0x03,0x00,
    0x00,
    0xF0,0x49,0x02,0x00, 0x00, 0x00,
];

/// The number of entries `record` holds: 0 unless the count is positive, the
/// entry size is 30 and the record is long enough to hold them all.
#[must_use]
pub fn entry_count(record: &[u8], layout: &Layout) -> usize {
    let count = read_i32(record, layout.count_at).and_then(|n| usize::try_from(n).ok());
    let entries_at = layout.entries_at(record);
    let fits = |n: usize| {
        n.checked_mul(ENTRY_LEN)
            .and_then(|bytes| bytes.checked_add(entries_at))
            .is_some_and(|end| record.len() >= end)
    };
    match (count, read_i32(record, layout.size_at(record))) {
        (Some(n), Some(30)) if n > 0 && fits(n) => n,
        _ => 0,
    }
}

/// Reads the record's first entry, or `None` when it holds none or its
/// present byte is clear (the bytes still ride in the record as read).
#[must_use]
pub fn read(record: &[u8], layout: &Layout) -> Option<PolygonConnect> {
    if entry_count(record, layout) == 0 {
        return None;
    }
    let entries_at = layout.entries_at(record);
    let entry = record.get(entries_at..entries_at + ENTRY_LEN)?;
    if *entry.get(4)? != 1 {
        return None;
    }
    Some(PolygonConnect {
        style: PowerPlaneConnectStyle::from_id(*entry.get(5)?),
        air_gap: to_mm(read_i32(entry, 6)?),
        conductor_width: to_mm(read_i32(entry, 10)?),
        rotation: if *entry.get(14)? == 0 { 45 } else { 90 },
        conductors: *entry.get(15)?,
        auto_conductors: *entry.get(23)? != 0,
        min_distance: to_mm(read_i32(entry, 24)?),
        min_distance_enabled: *entry.get(28)? != 0,
    })
}

/// Writes `connect` into the record's first entry, adding one from
/// `template` when the record holds none. With `None`, takes the entries out
/// when the first is a present one, so the primitive follows the design rules
/// as it does in Altium with the box unticked. A pad record is first cut to
/// 176 + *N* bytes, where a pad without an entry ends (194 in AD24, 202 in
/// Altium Designer 26), and the entry size follows there.
pub fn write(
    record: &mut Vec<u8>,
    layout: &Layout,
    connect: Option<&PolygonConnect>,
    template: &[u8; ENTRY_LEN],
) {
    let count = entry_count(record, layout);
    let size_at = layout.size_at(record);
    let entries_at = layout.entries_at(record);
    let Some(connect) = connect else {
        if count > 0 && record[entries_at + 4] == 1 {
            let from = if layout.size_only_with_entries {
                size_at
            } else {
                entries_at
            };
            record.drain(from..entries_at + count * ENTRY_LEN);
            set_count(record, layout, 0);
        }
        return;
    };
    if count == 0 {
        if layout.size_only_with_entries {
            record.resize(size_at, 0);
            record.extend_from_slice(&30_i32.to_le_bytes());
        }
        record.splice(entries_at..entries_at, template.iter().copied());
        set_count(record, layout, 1);
    }
    let entry = &mut record[entries_at..entries_at + ENTRY_LEN];
    entry[4] = 1;
    entry[5] = connect.style.to_id();
    entry[6..10].copy_from_slice(&from_mm(connect.air_gap).to_le_bytes());
    entry[10..14].copy_from_slice(&from_mm(connect.conductor_width).to_le_bytes());
    entry[14] = u8::from(connect.rotation != 45);
    entry[15] = connect.conductors;
    entry[23] = u8::from(connect.auto_conductors);
    entry[24..28].copy_from_slice(&from_mm(connect.min_distance).to_le_bytes());
    entry[28] = u8::from(connect.min_distance_enabled);
}

/// Writes the entry count.
fn set_count(record: &mut [u8], layout: &Layout, count: i32) {
    record[layout.count_at..layout.count_at + 4].copy_from_slice(&count.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::{entry_count, read, ENTRY_LEN, PAD, PAD_ENTRY_TEMPLATE};

    /// A count holds only the entries the record has room for. The largest
    /// count the field can state is no exception: the room is computed
    /// without overflow.
    #[test]
    fn a_count_the_record_has_no_room_for_holds_no_entries() {
        let mut record = vec![0u8; 198 + ENTRY_LEN];
        record[194..198].copy_from_slice(&30_i32.to_le_bytes());
        for (count, held) in [(1, 1), (2, 0), (i32::MAX, 0), (-1, 0)] {
            record[PAD.count_at..PAD.count_at + 4].copy_from_slice(&count.to_le_bytes());
            assert_eq!(entry_count(&record, &PAD), held, "count {count}");
        }
    }

    /// A counted entry whose present byte is clear is no override — the
    /// bytes still ride in the record as read, and a rewrite replays them.
    #[test]
    fn an_entry_that_is_not_present_reads_as_none() {
        let mut record = vec![0u8; 198 + ENTRY_LEN];
        record[PAD.count_at..PAD.count_at + 4].copy_from_slice(&1_i32.to_le_bytes());
        record[194..198].copy_from_slice(&30_i32.to_le_bytes());
        record[198..].copy_from_slice(&PAD_ENTRY_TEMPLATE);
        assert!(
            read(&record, &PAD).is_some(),
            "the template entry is present"
        );

        record[198 + 4] = 0;
        assert_eq!(read(&record, &PAD), None);
    }
}
