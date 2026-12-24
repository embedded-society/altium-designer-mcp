//! Reading a schematic document's records back.
//!
//! The `FileHeader` stream is a header record and then every object of the
//! sheet, as framed text records (see the module docs of [`super`]). This
//! reads them into [`Record`]s, numbered as `OwnerIndex` counts them (the
//! sheet record is 0), and gives the few derived values a reader needs: a
//! text field's Unicode form and a pin's geometry. It reads sheets Altium
//! saved as well as ones this server wrote; a record it cannot read as text
//! is counted, not fatal.

use std::path::Path;

use super::record::{self, Raw, Record};
use crate::altium::{AltiumError, AltiumResult};

/// The records of a schematic document.
#[derive(Debug, Clone, Default)]
pub struct SheetRecords {
    /// The header record (`HEADER=…`).
    pub header: Record,
    /// Every record after the header: index 0 is the sheet (`RECORD=31`).
    pub records: Vec<Record>,
    /// Records stored in binary rather than as text, skipped.
    pub binary_records: usize,
    /// The records of the `Additional` stream after its header (harness
    /// objects, `SCHDOC-FORMAT` §2.3), numbered from 0; empty when the
    /// file has none.
    pub additional: Vec<Record>,
}

impl SheetRecords {
    /// Reads the document at `path`.
    ///
    /// # Errors
    ///
    /// When the file is not an OLE compound file or has no `FileHeader`
    /// stream, or the stream is cut short.
    pub fn open(path: impl AsRef<Path>) -> AltiumResult<Self> {
        let path = path.as_ref();
        let file = std::fs::File::open(path).map_err(|e| AltiumError::file_read(path, e))?;
        Self::read(file)
    }

    /// Reads a document from any `Read + Seek`.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub fn read<R: std::io::Read + std::io::Seek>(reader: R) -> AltiumResult<Self> {
        let mut cfb = crate::altium::open_ole(reader)?;
        let data = crate::altium::read_stream_opt(&mut cfb, "/FileHeader").ok_or_else(|| {
            AltiumError::invalid_ole("no FileHeader stream: not a schematic document")
        })?;
        let mut out = Self::parse(&data)?;
        if let Some(data) = crate::altium::read_stream_opt(&mut cfb, "/Additional") {
            out.additional = Self::parse_additional(&data);
        }
        Ok(out)
    }

    /// Parses an `Additional` stream: its text records after the header.
    /// A stream cut short keeps the records read so far.
    #[must_use]
    pub fn parse_additional(data: &[u8]) -> Vec<Record> {
        let mut out = Vec::new();
        let mut at = 0;
        let mut first = true;
        while let Some(frame) = data.get(at..at + 4) {
            let length =
                usize::from(frame[0]) | usize::from(frame[1]) << 8 | usize::from(frame[2]) << 16;
            let Some(body) = data.get(at + 4..at + 4 + length) else {
                break;
            };
            at += 4 + length;
            if std::mem::take(&mut first) || frame[3] != 0 {
                continue;
            }
            out.push(record::parse(&crate::altium::decode_windows1252(body)));
        }
        out
    }

    /// The owner of an `Additional` record in that stream, or `None` for
    /// an object of the sheet (`SCHDOC-FORMAT` §5.2).
    #[must_use]
    pub fn additional_owner(r: &Record) -> Option<usize> {
        if !record::get_bool(r, "OwnerIndexAdditionalList") {
            return None;
        }
        usize::try_from(record::get_int(r, "OwnerIndex")).ok()
    }

    /// The `Additional` records owned by record `index` of that stream.
    pub fn additional_children(&self, index: usize) -> impl Iterator<Item = (usize, &Record)> {
        self.additional
            .iter()
            .enumerate()
            .filter(move |(_, r)| Self::additional_owner(r) == Some(index))
    }

    /// Parses a `FileHeader` stream.
    ///
    /// # Errors
    ///
    /// A stream cut short, or one that does not start with a schematic
    /// header record.
    pub fn parse(data: &[u8]) -> AltiumResult<Self> {
        let mut out = Self::default();
        let mut first = true;
        let mut at = 0;
        while at < data.len() {
            let Some(frame) = data.get(at..at + 4) else {
                return Err(AltiumError::invalid_ole(format!(
                    "FileHeader is cut short at byte {at}"
                )));
            };
            let length =
                usize::from(frame[0]) | usize::from(frame[1]) << 8 | usize::from(frame[2]) << 16;
            let flags = frame[3];
            let Some(body) = data.get(at + 4..at + 4 + length) else {
                return Err(AltiumError::invalid_ole(format!(
                    "FileHeader record at byte {at} runs past the stream's end"
                )));
            };
            at += 4 + length;
            if flags != 0 {
                out.binary_records += 1;
                continue;
            }
            let text = crate::altium::decode_windows1252(body);
            let r = record::parse(&text);
            if first {
                if !record::get(&r, "HEADER")
                    .is_some_and(|h| h.contains("Schematic Capture Binary File"))
                {
                    return Err(AltiumError::invalid_ole(
                        "FileHeader does not start with a schematic header record",
                    ));
                }
                out.header = r;
                first = false;
            } else {
                out.records.push(r);
            }
        }
        if first {
            return Err(AltiumError::invalid_ole("FileHeader is empty"));
        }
        Ok(out)
    }

    /// The index of `r`'s owner, or `None` for an object of the sheet
    /// itself.
    #[must_use]
    pub fn owner(r: &Record) -> Option<usize> {
        usize::try_from(record::get_int(r, "OwnerIndex"))
            .ok()
            .filter(|&o| o > 0)
    }

    /// The records owned by record `index`, with their indices.
    pub fn children(&self, index: usize) -> impl Iterator<Item = (usize, &Record)> {
        self.records
            .iter()
            .enumerate()
            .filter(move |(_, r)| Self::owner(r) == Some(index))
    }
}

/// A text field in Unicode: its `%UTF8%` twin when the record has one,
/// else the code-page value, with Altium's pipe stand-ins read back as `|`
/// ([`record::decode_text`]). Missing fields are empty.
#[must_use]
pub fn text(r: &Record, key: &str) -> String {
    record::decode_text(
        record::get(r, &format!("%UTF8%{key}")),
        record::get(r, key).unwrap_or_default(),
    )
}

/// The text of a text frame (28) or note (209), with its `~1`, `~2` and
/// `~~` escapes read back.
#[must_use]
pub fn multiline_text(r: &Record) -> String {
    record::decode_multiline(&text(r, "Text"))
}

/// Whether the record is a continuation chunk of the record before it
/// (`IgnoreOnLoad=T`), which Altium skips on load.
#[must_use]
pub fn ignored(r: &Record) -> bool {
    record::get_bool(r, "IgnoreOnLoad")
}

/// A point field pair (`Location.X`, `Location.Y` and the like).
#[must_use]
pub fn point(r: &Record, x: &str, y: &str) -> (Raw, Raw) {
    (record::get_coord(r, x), record::get_coord(r, y))
}

/// A pin record's geometry: its body end, its tip (the electrical end),
/// and its direction (0 right, 1 up, 2 left, 3 down).
#[must_use]
pub fn pin_geometry(r: &Record) -> ((Raw, Raw), (Raw, Raw), u8) {
    let body_end = point(r, "Location.X", "Location.Y");
    let length = record::get_coord(r, "PinLength");
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let direction = (record::get_int(r, "PinConglomerate") & 0x03) as u8;
    let (dx, dy) = match direction {
        0 => (length, 0),
        1 => (0, length),
        2 => (-length, 0),
        _ => (0, -length),
    };
    (body_end, (body_end.0 + dx, body_end.1 + dy), direction)
}

/// Whether a pin's `PinConglomerate` marks it hidden.
#[must_use]
pub fn pin_hidden(r: &Record) -> bool {
    record::get_int(r, "PinConglomerate") & 0x04 != 0
}

/// The points of a polyline-style record: `LocationCount` points `X1`,
/// `Y1`, …, then `ExtraLocationCount` more as `EX51`, `EY51`, … (the
/// numbering goes on from 51).
#[must_use]
pub fn vertices(r: &Record) -> Vec<(Raw, Raw)> {
    let count = record::get_int(r, "LocationCount");
    let extra = record::get_int(r, "ExtraLocationCount");
    (1..=count)
        .map(|n| point(r, &format!("X{n}"), &format!("Y{n}")))
        .chain((51..51 + extra).map(|n| point(r, &format!("EX{n}"), &format!("EY{n}"))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::altium::schdoc::SchDoc;

    const U: Raw = record::RAW_PER_UNIT;

    fn image(doc: &SchDoc) -> Vec<u8> {
        let mut image = std::io::Cursor::new(Vec::new());
        doc.write(&mut image).unwrap();
        image.into_inner()
    }

    #[test]
    fn a_written_sheet_reads_back_record_for_record() {
        let mut doc = SchDoc::default();
        doc.add_wire(&[(0, 0), (10 * U, 0), (10 * U, 25 * U)])
            .unwrap();
        doc.add_net_label((0, 0), "Ω_NET", 0);
        let written = doc.records();
        let read = SheetRecords::read(std::io::Cursor::new(image(&doc))).unwrap();
        assert_eq!(read.records.len(), written.len());
        assert_eq!(read.binary_records, 0);
        assert_eq!(record::record_type(&read.records[0]), "31");
        let wire = read
            .records
            .iter()
            .find(|r| record::record_type(r) == "27")
            .unwrap();
        assert_eq!(vertices(wire), vec![(0, 0), (10 * U, 0), (10 * U, 25 * U)]);
        let label = read
            .records
            .iter()
            .find(|r| record::record_type(r) == "25")
            .unwrap();
        assert_eq!(text(label, "Text"), "Ω_NET");
        assert_eq!(SheetRecords::owner(label), None);
    }

    #[test]
    fn a_stream_cut_short_or_not_a_sheet_is_refused() {
        let mut doc = SchDoc::default();
        doc.add_junction((0, 0));
        let data = doc.encode_file_header().unwrap();
        assert!(SheetRecords::parse(&data).is_ok());
        assert!(SheetRecords::parse(&data[..data.len() - 3]).is_err());
        assert!(SheetRecords::parse(&[]).is_err());
        let mut other = Vec::new();
        crate::altium::schlib::writer::write_text_record(&mut other, "|HEADER=Icon storage")
            .unwrap();
        assert!(SheetRecords::parse(&other).is_err());
    }

    #[test]
    fn a_pin_record_gives_its_tip() {
        let r =
            record::parse("|RECORD=2|PinConglomerate=59|PinLength=20|Location.X=100|Location.Y=50");
        // Direction bits 3: down. 59 = 0x3B also shows name and designator.
        assert_eq!(pin_geometry(&r), ((100 * U, 50 * U), (100 * U, 30 * U), 3));
        assert!(!pin_hidden(&r));
    }
}
