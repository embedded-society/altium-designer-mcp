//! An existing schematic document, kept record for record so that it can be
//! edited and written back without losing what the server does not model.
//!
//! `SCHDOC-FORMAT` §9.5 sets the rules for such a pass-through writer:
//!
//! - Every record the edit does not touch is written back byte for byte,
//!   with its unknown keys, key order and case, `%UTF8%` twins and empty
//!   fields. A record is identified by its stream and position, never by
//!   its `UniqueID` (§5.6).
//! - Deleting or inserting records re-points every `OwnerIndex`, in the
//!   `FileHeader` and in the `Additional` stream (§5.2), and keeps each
//!   subtree contiguous and in pre-order (§5.1).
//! - Each stream's `Weight` is recounted (§3.3); the top-level
//!   `IndexInSheet` ordinals stay in order across both streams, new objects
//!   taking the next ones (§5.3).
//! - Records added to a file of an upper-case era (E0/E1) get upper-case
//!   keys (§4.10).
//! - The `Storage` stream (embedded images) and any other stream are kept
//!   as they are.

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use super::record::{self, Raw, Record};
use super::{Font, FILE_HEADER};
use crate::altium::{AltiumError, AltiumResult};

/// One record of a stream, with the bytes it was read from.
#[derive(Debug, Clone)]
pub struct Entry {
    record: Record,
    flags: u8,
    /// The record's frame as read (length, flags, payload), kept until the
    /// record is changed.
    raw: Option<Vec<u8>>,
}

impl Entry {
    /// A new text record.
    #[must_use]
    pub const fn new(record: Record) -> Self {
        Self {
            record,
            flags: 0,
            raw: None,
        }
    }

    /// The record's fields (empty for a binary record).
    #[must_use]
    pub const fn record(&self) -> &Record {
        &self.record
    }

    /// The record's fields, to change: the record is then written from
    /// them rather than from the bytes it was read from.
    pub fn record_mut(&mut self) -> &mut Record {
        self.raw = None;
        &mut self.record
    }

    /// Whether the record will be written back exactly as it was read.
    #[must_use]
    pub const fn unchanged(&self) -> bool {
        self.raw.is_some()
    }

    /// Whether the record is binary (only `Storage` holds those).
    #[must_use]
    pub const fn is_binary(&self) -> bool {
        self.flags != 0
    }

    fn encode(&self, out: &mut Vec<u8>) -> AltiumResult<()> {
        if let Some(raw) = &self.raw {
            out.extend_from_slice(raw);
            return Ok(());
        }
        crate::altium::schlib::writer::write_text_record(out, &record::to_text(&self.record))
    }
}

/// A stream of records: its header and the records after it.
#[derive(Debug, Clone)]
pub struct Stream {
    /// The header record (`HEADER=…`).
    pub header: Entry,
    /// The records after the header.
    pub entries: Vec<Entry>,
}

impl Stream {
    /// Splits a stream into its framed records.
    ///
    /// # Errors
    ///
    /// A record that runs past the end of the stream, or an empty stream.
    pub fn parse(data: &[u8], name: &str) -> AltiumResult<Self> {
        let mut entries = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let Some(frame) = data.get(at..at + 4) else {
                return Err(AltiumError::invalid_ole(format!(
                    "{name} is cut short at byte {at}"
                )));
            };
            let length =
                usize::from(frame[0]) | usize::from(frame[1]) << 8 | usize::from(frame[2]) << 16;
            let flags = frame[3];
            let Some(body) = data.get(at + 4..at + 4 + length) else {
                return Err(AltiumError::invalid_ole(format!(
                    "{name} record at byte {at} runs past the stream's end"
                )));
            };
            let record = if flags == 0 {
                record::parse(&crate::altium::decode_windows1252(body))
            } else {
                Record::new()
            };
            entries.push(Entry {
                record,
                flags,
                raw: Some(data[at..at + 4 + length].to_vec()),
            });
            at += 4 + length;
        }
        if entries.is_empty() {
            return Err(AltiumError::invalid_ole(format!("{name} is empty")));
        }
        let header = entries.remove(0);
        Ok(Self { header, entries })
    }

    /// A stream with only a header record.
    #[must_use]
    pub fn empty(header: &str) -> Self {
        let mut r = Record::new();
        record::push(&mut r, "HEADER", header);
        Self {
            header: Entry::new(r),
            entries: Vec::new(),
        }
    }

    /// Sets the header's `Weight` to the number of records, leaving it out
    /// when there are none and `optional` (the `Storage` and `Additional`
    /// streams, §2.3).
    fn recount(&mut self, optional: bool) {
        let count = self.entries.len();
        let key = self
            .header
            .record
            .iter()
            .find(|s| s.0.eq_ignore_ascii_case("Weight"))
            .map_or_else(|| "Weight".to_string(), |s| s.0.clone());
        let current = record::get(&self.header.record, "Weight").map(str::to_string);
        let wanted = if count == 0 && optional {
            None
        } else {
            Some(count.to_string())
        };
        if current == wanted {
            return;
        }
        let r = self.header.record_mut();
        record::remove(r, "Weight");
        if let Some(wanted) = wanted {
            // Weight follows HEADER.
            let at = r
                .iter()
                .position(|s| s.0.eq_ignore_ascii_case("HEADER"))
                .map_or(0, |i| i + 1);
            r.insert(at, (key, wanted));
        }
    }

    fn encode(&self) -> AltiumResult<Vec<u8>> {
        let mut out = Vec::new();
        self.header.encode(&mut out)?;
        for entry in &self.entries {
            entry.encode(&mut out)?;
        }
        Ok(out)
    }
}

/// Which stream a record lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    /// `FileHeader`, by object index (the sheet record is 0).
    FileHeader(usize),
    /// `Additional`, by index after its header.
    Additional(usize),
}

/// New records to add: an object on the sheet and its children.
#[derive(Debug, Clone, Default)]
pub struct NewGroup {
    /// Whether the group belongs in the `Additional` stream (harness
    /// objects).
    pub additional: bool,
    /// `(record, owner)`: `owner` is `None` for the object on the sheet and
    /// the position of the owning record in this list otherwise.
    pub records: Vec<(Record, Option<usize>)>,
}

/// A schematic document as read, ready to edit and write back.
#[derive(Debug, Clone)]
pub struct Document {
    /// The `FileHeader` stream: the sheet record (index 0) and every object.
    pub file_header: Stream,
    /// The `Additional` stream (harness objects), when the file has one.
    pub additional: Option<Stream>,
    /// The `Storage` stream, kept as read.
    storage: Option<Vec<u8>>,
    /// Any other stream, by path, kept as read.
    others: Vec<(String, Vec<u8>)>,
}

/// The coordinate keys moved with an object, besides its point list.
const POINT_KEYS: &[(&str, &str)] = &[("Location.X", "Location.Y"), ("Corner.X", "Corner.Y")];

/// Records that carry a `Location` even where the stored value is 0 (and
/// the key therefore left out, §4.4).
const LOCATED: &[&str] = &[
    "1", "2", "3", "4", "8", "9", "10", "11", "12", "13", "14", "15", "17", "18", "22", "25", "28",
    "29", "30", "32", "33", "34", "37", "43", "209", "210", "211", "215", "217", "225", "226",
];
/// Records that carry a `Corner` in the same way.
const CORNERED: &[&str] = &["10", "13", "14", "28", "30", "37", "209", "211", "225"];
/// Records with a point list (`LocationCount`, `X1`, `Y1`, …).
const POINT_LISTS: &[&str] = &["5", "6", "7", "26", "27", "218", "225"];

impl Document {
    /// Reads the document at `path`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, is not an OLE compound file, or has no
    /// readable `FileHeader` stream.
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
        let streams: Vec<String> = cfb
            .walk()
            .filter(cfb::Entry::is_stream)
            .map(|e| e.path().to_string_lossy().replace('\\', "/"))
            .collect();
        let mut file_header = None;
        let mut additional = None;
        let mut storage = None;
        let mut others = Vec::new();
        for path in streams {
            let Some(data) = crate::altium::read_stream_opt(&mut cfb, &path) else {
                continue;
            };
            match path.as_str() {
                "/FileHeader" => file_header = Some(Stream::parse(&data, "FileHeader")?),
                // A 0-byte stream or one with an unusual header is "no records".
                "/Additional" => additional = Stream::parse(&data, "Additional").ok(),
                "/Storage" => storage = Some(data),
                _ => others.push((path, data)),
            }
        }
        let file_header = file_header.ok_or_else(|| {
            AltiumError::invalid_ole("no FileHeader stream: not a schematic document")
        })?;
        if !record::get(&file_header.header.record, "HEADER")
            .is_some_and(|h| h.contains("Schematic Capture Binary File"))
        {
            return Err(AltiumError::invalid_ole(
                "FileHeader does not start with a schematic header record",
            ));
        }
        if file_header
            .entries
            .first()
            .is_none_or(|e| record::record_type(&e.record) != "31")
        {
            return Err(AltiumError::invalid_ole(
                "the first record is not a sheet record (RECORD=31)",
            ));
        }
        Ok(Self {
            file_header,
            additional,
            storage,
            others,
        })
    }

    /// Whether the file writes its keys in upper case (eras E0 and E1,
    /// header key `WEIGHT`): records added to it should too (§4.10).
    #[must_use]
    pub fn upper_case_keys(&self) -> bool {
        self.file_header
            .header
            .record
            .iter()
            .any(|(k, _)| k == "WEIGHT")
    }

    /// The `FileHeader` records, decoded (index 0 is the sheet).
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.file_header.entries.iter().map(|e| &e.record)
    }

    /// The `Additional` records, decoded.
    pub fn additional_records(&self) -> impl Iterator<Item = &Record> {
        self.additional
            .iter()
            .flat_map(|s| s.entries.iter().map(|e| &e.record))
    }

    fn stream(&self, additional: bool) -> &[Entry] {
        if additional {
            self.additional.as_ref().map_or(&[], |s| &s.entries)
        } else {
            &self.file_header.entries
        }
    }

    /// The record at `place`.
    #[must_use]
    pub fn get(&self, place: Place) -> Option<&Record> {
        match place {
            Place::FileHeader(i) => self.file_header.entries.get(i).map(|e| &e.record),
            Place::Additional(i) => self
                .additional
                .as_ref()
                .and_then(|s| s.entries.get(i))
                .map(|e| &e.record),
        }
    }

    /// The record at `place`, to change.
    pub fn get_mut(&mut self, place: Place) -> Option<&mut Record> {
        let upper = self.upper_case_keys();
        let entry = match place {
            Place::FileHeader(i) => self.file_header.entries.get_mut(i),
            Place::Additional(i) => self.additional.as_mut().and_then(|s| s.entries.get_mut(i)),
        }?;
        let r = entry.record_mut();
        if upper {
            upper_case(r);
        }
        Some(r)
    }

    /// Whether the record at `place` will be written back unchanged.
    #[must_use]
    pub fn unchanged(&self, place: Place) -> bool {
        match place {
            Place::FileHeader(i) => self
                .file_header
                .entries
                .get(i)
                .is_some_and(Entry::unchanged),
            Place::Additional(i) => self
                .additional
                .as_ref()
                .and_then(|s| s.entries.get(i))
                .is_some_and(Entry::unchanged),
        }
    }

    /// The owner of a record in its own stream: `None` for an object of the
    /// sheet (§5.2).
    #[must_use]
    pub fn owner(&self, place: Place) -> Option<usize> {
        let r = self.get(place)?;
        owner_of(r, matches!(place, Place::Additional(_)))
    }

    /// Whether `place` holds an object of the sheet itself (not a child).
    #[must_use]
    pub fn is_top_level(&self, place: Place) -> bool {
        place != Place::FileHeader(0) && self.get(place).is_some() && self.owner(place).is_none()
    }

    /// The records an object spans: itself, its children (contiguous after
    /// it, §5.1) and, for an object with over 50 points, its `IgnoreOnLoad`
    /// continuation records (§4.3).
    #[must_use]
    pub fn span(&self, place: Place) -> Range<usize> {
        let (additional, index) = match place {
            Place::FileHeader(i) => (false, i),
            Place::Additional(i) => (true, i),
        };
        let entries = self.stream(additional);
        if index >= entries.len() {
            return index..index;
        }
        let mut end = index + 1;
        while end < entries.len() && descends(entries, additional, end, index) {
            end += 1;
        }
        let kind = record::record_type(&entries[index].record).to_string();
        while end < entries.len()
            && record::get_bool(&entries[end].record, "IgnoreOnLoad")
            && record::record_type(&entries[end].record) == kind
        {
            end += 1;
        }
        index..end
    }

    /// The objects of the sheet in both streams, as places.
    #[must_use]
    pub fn top_level(&self) -> Vec<Place> {
        let mut out = Vec::new();
        for (i, e) in self.file_header.entries.iter().enumerate().skip(1) {
            if owner_of(&e.record, false).is_none() {
                out.push(Place::FileHeader(i));
            }
        }
        for (i, e) in self.stream(true).iter().enumerate() {
            if owner_of(&e.record, true).is_none() {
                out.push(Place::Additional(i));
            }
        }
        out
    }

    /// Whether the sheet numbers its objects (`IndexInSheet`); old sheets
    /// may not (§5.3).
    fn numbered(&self) -> bool {
        self.top_level().into_iter().any(|p| {
            self.get(p)
                .is_some_and(|r| record::get(r, "IndexInSheet").is_some())
        })
    }

    /// The highest top-level ordinal in either stream.
    fn last_ordinal(&self) -> i64 {
        self.top_level()
            .into_iter()
            .filter_map(|p| self.get(p))
            .filter(|r| !record::get_bool(r, "IgnoreOnLoad"))
            .map(|r| record::get_int(r, "IndexInSheet"))
            .max()
            .unwrap_or(-1)
    }

    /// Moves an object and all its records by `(dx, dy)` raw units.
    pub fn translate(&mut self, place: Place, dx: Raw, dy: Raw) {
        let range = self.span(place);
        let additional = matches!(place, Place::Additional(_));
        let upper = self.upper_case_keys();
        // Parameters of a model (owned by a 48) have no place on the sheet.
        let owners: Vec<Option<usize>> = range
            .clone()
            .map(|i| owner_of(&self.stream(additional)[i].record, additional))
            .collect();
        let kinds: Vec<String> = self
            .stream(additional)
            .iter()
            .map(|e| record::record_type(&e.record).to_string())
            .collect();
        for (n, i) in range.enumerate() {
            let under_model = owners[n].is_some_and(|o| kinds.get(o).is_some_and(|k| k == "48"));
            if under_model {
                continue;
            }
            let entries = if additional {
                match self.additional.as_mut() {
                    Some(s) => &mut s.entries,
                    None => return,
                }
            } else {
                &mut self.file_header.entries
            };
            translate_record(&mut entries[i], dx, dy, upper);
        }
    }

    /// Deletes objects (with their children and continuation records),
    /// re-pointing every owner and renumbering the top-level ordinals.
    /// The sheet record (`FileHeader` 0) cannot be deleted.
    pub fn delete(&mut self, places: &BTreeSet<Place>) {
        let mut gone = [
            vec![false; self.file_header.entries.len()],
            vec![false; self.stream(true).len()],
        ];
        let mut removed_ordinals = Vec::new();
        for &place in places {
            if place == Place::FileHeader(0) || self.get(place).is_none() {
                continue;
            }
            let side = usize::from(matches!(place, Place::Additional(_)));
            if self.is_top_level(place) {
                if let Some(r) = self.get(place) {
                    let ordinal = record::get_int(r, "IndexInSheet");
                    if ordinal >= 0 && !gone[side][self.span(place).start] {
                        removed_ordinals.push(ordinal);
                    }
                }
            }
            for i in self.span(place) {
                gone[side][i] = true;
            }
        }
        let numbered = self.numbered();
        let upper = self.upper_case_keys();
        for (side, additional) in [(0, false), (1, true)] {
            let map = new_positions(&gone[side]);
            let entries = if additional {
                match self.additional.as_mut() {
                    Some(s) => &mut s.entries,
                    None => continue,
                }
            } else {
                &mut self.file_header.entries
            };
            let mut index = 0;
            entries.retain(|_| {
                let keep = !gone[side][index];
                index += 1;
                keep
            });
            for entry in entries.iter_mut() {
                if let Some(owner) = owner_of(&entry.record, additional) {
                    let moved = map.get(owner).copied().flatten().unwrap_or(owner);
                    if moved != owner {
                        let r = entry.record_mut();
                        set_int_keep(r, "OwnerIndex", i64::try_from(moved).unwrap_or(0), upper);
                    }
                } else if numbered && !record::get_bool(&entry.record, "IgnoreOnLoad") {
                    let ordinal = record::get_int(&entry.record, "IndexInSheet");
                    if ordinal > 0 {
                        let below = removed_ordinals.iter().filter(|&&o| o < ordinal).count();
                        if below > 0 {
                            let wanted = ordinal - i64::try_from(below).unwrap_or(0);
                            let r = entry.record_mut();
                            set_int_keep(r, "IndexInSheet", wanted, upper);
                        }
                    }
                }
            }
        }
    }

    /// Adds objects to the sheet: `FileHeader` groups before the automatic
    /// junctions at the end of the stream (§5.1), `Additional` groups at
    /// the end of their stream. Each object takes the next top-level
    /// ordinal (§9.5). Returns where each group's first record went.
    pub fn insert(&mut self, groups: Vec<NewGroup>) -> Vec<Place> {
        let upper = self.upper_case_keys();
        let mut next = self.last_ordinal() + 1;
        let mut out = Vec::with_capacity(groups.len());
        // Automatic junctions (no Locked=T, IndexInSheet=-1) stay last.
        let mut at = self.file_header.entries.len();
        while at > 1 {
            let r = &self.file_header.entries[at - 1].record;
            let automatic = record::record_type(r) == "29"
                && record::get_int(r, "IndexInSheet") == -1
                && !record::get_bool(r, "Locked");
            if !automatic {
                break;
            }
            at -= 1;
        }
        for group in groups {
            let entries = if group.additional {
                &mut self
                    .additional
                    .get_or_insert_with(|| Stream::empty(FILE_HEADER))
                    .entries
            } else {
                &mut self.file_header.entries
            };
            let base = if group.additional { entries.len() } else { at };
            out.push(if group.additional {
                Place::Additional(base)
            } else {
                Place::FileHeader(base)
            });
            let mut fresh = Vec::with_capacity(group.records.len());
            for (mut r, owner) in group.records {
                match owner {
                    None => {
                        if record::get(&r, "IndexInSheet").is_none() {
                            if next != 0 {
                                record::insert_index_in_sheet(&mut r, &next.to_string());
                            }
                            next += 1;
                        }
                    }
                    Some(owner) => {
                        record::remove(&mut r, "OwnerIndex");
                        record::remove(&mut r, "OwnerIndexAdditionalList");
                        let owner = base + owner;
                        if group.additional {
                            record::insert_after_type(&mut r, "OwnerIndexAdditionalList", "T");
                        }
                        if owner != 0 {
                            record::insert_after_type(&mut r, "OwnerIndex", &owner.to_string());
                        }
                    }
                }
                if upper {
                    upper_case(&mut r);
                }
                fresh.push(Entry::new(r));
            }
            let count = fresh.len();
            entries.splice(base..base, fresh);
            if !group.additional {
                at += count;
            }
        }
        out
    }

    /// Adds `r` as a child of the object at `owner`: before its first
    /// direct child of type `before` when there is one, else after its
    /// last record. Every owner index at or after the new record's
    /// position moves up by one. Returns where it went.
    pub fn insert_child(&mut self, owner: Place, mut r: Record, before: Option<&str>) -> Place {
        let (additional, owner_index) = match owner {
            Place::FileHeader(i) => (false, i),
            Place::Additional(i) => (true, i),
        };
        let span = self.span(owner);
        let at = before
            .and_then(|kind| {
                span.clone().skip(1).find(|&i| {
                    let e = &self.stream(additional)[i].record;
                    owner_of(e, additional) == Some(owner_index) && record::record_type(e) == kind
                })
            })
            .unwrap_or(span.end);
        let upper = self.upper_case_keys();
        record::remove(&mut r, "OwnerIndex");
        record::remove(&mut r, "OwnerIndexAdditionalList");
        if additional {
            record::insert_after_type(&mut r, "OwnerIndexAdditionalList", "T");
        }
        if !additional || owner_index != 0 {
            record::insert_after_type(&mut r, "OwnerIndex", &owner_index.to_string());
        }
        if upper {
            upper_case(&mut r);
        }
        let entries = if additional {
            match self.additional.as_mut() {
                Some(s) => &mut s.entries,
                None => return owner,
            }
        } else {
            &mut self.file_header.entries
        };
        for entry in entries.iter_mut() {
            if let Some(o) = owner_of(&entry.record, additional) {
                if o >= at {
                    let moved = i64::try_from(o + 1).unwrap_or(0);
                    set_int_keep(entry.record_mut(), "OwnerIndex", moved, upper);
                }
            }
        }
        entries.insert(at, Entry::new(r));
        if additional {
            Place::Additional(at)
        } else {
            Place::FileHeader(at)
        }
    }

    /// The sheet's font table.
    #[must_use]
    pub fn fonts(&self) -> Vec<Font> {
        let segments: Vec<String> = self.file_header.entries[0]
            .record
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        Font::read_table(&segments)
    }

    /// Adds fonts to the end of the sheet's font table (the ones a placed
    /// symbol brought, §6.31.2).
    pub fn append_fonts(&mut self, fonts: &[Font]) {
        if fonts.is_empty() {
            return;
        }
        let upper = self.upper_case_keys();
        let count = usize::try_from(record::get_int(
            &self.file_header.entries[0].record,
            "FontIdCount",
        ))
        .unwrap_or(0);
        let sheet = self.file_header.entries[0].record_mut();
        // After the last key of the existing table.
        let is_font_key = |key: &str| {
            let key = key.trim_start_matches("%UTF8%").to_ascii_lowercase();
            [
                "size",
                "rotation",
                "underline",
                "italic",
                "bold",
                "strikeout",
                "fontname",
            ]
            .iter()
            .any(|p| {
                key.strip_prefix(p)
                    .is_some_and(|n| n.parse::<usize>().is_ok())
            })
        };
        let at = sheet
            .iter()
            .rposition(|(k, _)| is_font_key(k) || k.eq_ignore_ascii_case("FontIdCount"))
            .map_or(sheet.len(), |i| i + 1);
        let mut added = Record::new();
        for (n, font) in fonts.iter().enumerate() {
            font.push_to(&mut added, count + n + 1);
        }
        if upper {
            upper_case(&mut added);
        }
        sheet.splice(at..at, added);
        set_int_keep(
            sheet,
            "FontIdCount",
            i64::try_from(count + fonts.len()).unwrap_or(0),
            upper,
        );
    }

    /// The `FileHeader` stream as it will be written.
    ///
    /// # Errors
    ///
    /// A record over the format's 16 MiB limit.
    pub fn encode_file_header(&mut self) -> AltiumResult<Vec<u8>> {
        self.file_header.recount(false);
        self.file_header.encode()
    }

    /// Writes the document to any `Read + Write + Seek`.
    ///
    /// # Errors
    ///
    /// When a stream cannot be encoded or written.
    pub fn write<W: std::io::Read + std::io::Write + std::io::Seek>(
        &mut self,
        writer: W,
    ) -> AltiumResult<()> {
        let file_header = self.encode_file_header()?;
        let additional = match self.additional.as_mut() {
            Some(stream) => {
                stream.recount(true);
                Some(stream.encode()?)
            }
            None => None,
        };
        let mut cfb = crate::altium::create_ole(writer)?;
        crate::altium::write_stream(&mut cfb, "/FileHeader", &file_header)?;
        let storage = if let Some(data) = &self.storage {
            data.clone()
        } else {
            let mut data = Vec::new();
            crate::altium::schlib::writer::write_text_record(&mut data, "|HEADER=Icon storage")?;
            data
        };
        crate::altium::write_stream(&mut cfb, "/Storage", &storage)?;
        if let Some(additional) = additional {
            crate::altium::write_stream(&mut cfb, "/Additional", &additional)?;
        }
        for (path, data) in &self.others {
            crate::altium::write_stream(&mut cfb, path, data)?;
        }
        cfb.flush()
            .map_err(|e| AltiumError::invalid_ole(format!("Failed to flush OLE file: {e}")))?;
        Ok(())
    }

    /// Saves the document atomically (a temp file renamed over `path`).
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn save(&mut self, path: impl AsRef<Path>) -> AltiumResult<()> {
        crate::altium::save_atomic(path.as_ref(), "schdoc.tmp", |image| self.write(image))
    }
}

/// A record's owner in its own stream, or `None` for an object of the
/// sheet (§5.2).
fn owner_of(r: &Record, additional: bool) -> Option<usize> {
    if additional {
        if !record::get_bool(r, "OwnerIndexAdditionalList") {
            return None;
        }
        return usize::try_from(record::get_int(r, "OwnerIndex")).ok();
    }
    usize::try_from(record::get_int(r, "OwnerIndex"))
        .ok()
        .filter(|&o| o > 0)
}

/// Whether record `j` lies under record `ancestor` (owners always come
/// first, §5.1).
fn descends(entries: &[Entry], additional: bool, j: usize, ancestor: usize) -> bool {
    let mut at = j;
    for _ in 0..64 {
        match owner_of(&entries[at].record, additional) {
            Some(o) if o == ancestor => return true,
            Some(o) if o < at => at = o,
            _ => return false,
        }
    }
    false
}

/// For each old position, its new one once the `gone` records are removed.
fn new_positions(gone: &[bool]) -> Vec<Option<usize>> {
    let mut next = 0;
    gone.iter()
        .map(|&g| {
            if g {
                None
            } else {
                next += 1;
                Some(next - 1)
            }
        })
        .collect()
}

/// Upper-cases every key, keeping a twin's `%UTF8%` prefix.
pub fn upper_case(r: &mut Record) {
    for (key, _) in r.iter_mut() {
        if let Some(rest) = key.strip_prefix("%UTF8%") {
            *key = format!("%UTF8%{}", rest.to_ascii_uppercase());
        } else {
            key.make_ascii_uppercase();
        }
    }
}

/// The spelling a key has in the record, or its standard spelling (upper
/// case in an upper-case file).
fn spelled(r: &Record, key: &str, upper: bool) -> String {
    r.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map_or_else(
            || {
                if upper {
                    key.to_ascii_uppercase()
                } else {
                    key.to_string()
                }
            },
            |(k, _)| k.clone(),
        )
}

/// Sets an integer key, keeping its spelling; 0 leaves it out.
fn set_int_keep(r: &mut Record, key: &str, value: i64, upper: bool) {
    let key = spelled(r, key, upper);
    record::set_int(r, &key, value);
}

/// Sets a coordinate key and its `_Frac`, keeping their spellings.
fn set_coord_keep(r: &mut Record, key: &str, raw: Raw, upper: bool) {
    let key = spelled(r, key, upper);
    let frac = spelled(r, &format!("{key}_Frac"), upper);
    record::set_coord(r, &key, raw);
    for (k, _) in r.iter_mut() {
        if k.eq_ignore_ascii_case(&frac) {
            k.clone_from(&frac);
        }
    }
}

/// Moves one record's coordinates by `(dx, dy)`.
fn translate_record(entry: &mut Entry, dx: Raw, dy: Raw, upper: bool) {
    if (dx, dy) == (0, 0) || entry.is_binary() {
        return;
    }
    let kind = record::record_type(&entry.record).to_string();
    let r = &entry.record;
    let has = |key: &str| record::has_coord(r, key);
    let mut moves: Vec<(String, Raw)> = Vec::new();
    for (x, y) in POINT_KEYS {
        let wanted = if *x == "Location.X" {
            LOCATED.contains(&kind.as_str())
        } else {
            CORNERED.contains(&kind.as_str())
        };
        if wanted || has(x) || has(y) {
            moves.push(((*x).to_string(), record::get_coord(r, x) + dx));
            moves.push(((*y).to_string(), record::get_coord(r, y) + dy));
        }
    }
    if POINT_LISTS.contains(&kind.as_str()) {
        let count = record::get_int(r, "LocationCount");
        let extra = record::get_int(r, "ExtraLocationCount");
        let numbers = (1..=count)
            .map(|n| (n, ""))
            .chain((51..51 + extra).map(|n| (n, "E")));
        for (n, prefix) in numbers {
            let (x, y) = (format!("{prefix}X{n}"), format!("{prefix}Y{n}"));
            let (vx, vy) = (record::get_coord(r, &x), record::get_coord(r, &y));
            moves.push((x, vx + dx));
            moves.push((y, vy + dy));
        }
    }
    if moves.is_empty() {
        return;
    }
    let r = entry.record_mut();
    for (key, value) in moves {
        set_coord_keep(r, &key, value, upper);
    }
}

#[cfg(test)]
mod tests;
