//! A schematic record as an ordered list of `(key, value)` segments, and the
//! helpers that read and edit its typed fields the way Altium stores them.
//!
//! Keys compare without regard to case, as Altium reads them. A coordinate is
//! an integer key in DXP units (10 mil) plus an optional `<key>_Frac` holding
//! the rest in 1/100 000 of a unit; both are omitted when zero. Here a
//! coordinate is handled as one raw integer, `int * 100 000 + frac`, so every
//! quarter turn and mirror is exact.

use crate::altium::schlib::coord::FRAC_SCALE;

/// One record: its `key=value` segments in stored order. An empty segment
/// (Altium's `%UTF8%Key=…|||Key=…` form) is `("", "")`.
pub type Record = Vec<(String, String)>;

/// A coordinate in raw units: 1 DXP unit (10 mil) is [`FRAC_SCALE`].
pub type Raw = i64;

/// Raw units per DXP unit, the schematic unit of the tools (10 = 100 mil).
pub const RAW_PER_UNIT: Raw = FRAC_SCALE;

/// Splits a raw coordinate into Altium's integer and fractional parts:
/// truncation toward zero, the fraction carrying the sign.
#[must_use]
pub const fn split(raw: Raw) -> (Raw, Raw) {
    (raw / RAW_PER_UNIT, raw % RAW_PER_UNIT)
}

/// Converts a value in schematic units to raw units, rounding to the
/// nearest raw unit.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn to_raw(units: f64) -> Raw {
    #[allow(clippy::cast_precision_loss)]
    let scale = RAW_PER_UNIT as f64;
    (units * scale).round() as Raw
}

/// Converts raw units to schematic units.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn to_units(raw: Raw) -> f64 {
    raw as f64 / RAW_PER_UNIT as f64
}

fn is_key(segment: &(String, String), key: &str) -> bool {
    segment.0.trim_start_matches('|').eq_ignore_ascii_case(key)
}

/// Starts a record of the given `RECORD` type.
#[must_use]
pub fn new_record(record_type: &str) -> Record {
    vec![("RECORD".to_string(), record_type.to_string())]
}

/// The record's `RECORD` value, or `""` for none.
#[must_use]
pub fn record_type(record: &Record) -> &str {
    record
        .iter()
        .find(|segment| is_key(segment, "RECORD"))
        .map_or("", |segment| segment.1.as_str())
}

/// The value of `key`, if the record has it.
#[must_use]
pub fn get<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record
        .iter()
        .find(|segment| is_key(segment, key))
        .map(|segment| segment.1.as_str())
}

/// An integer field; 0 when absent or unreadable, as Altium reads one.
#[must_use]
pub fn get_int(record: &Record, key: &str) -> i64 {
    get(record, key)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// A real field (an angle); 0 when absent or unreadable.
#[must_use]
pub fn get_real(record: &Record, key: &str) -> f64 {
    get(record, key)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0.0)
}

/// A boolean field: true only for `T`.
#[must_use]
pub fn get_bool(record: &Record, key: &str) -> bool {
    get(record, key).is_some_and(|v| v.trim().eq_ignore_ascii_case("T"))
}

/// A coordinate field in raw units (its integer and `_Frac` keys).
#[must_use]
pub fn get_coord(record: &Record, key: &str) -> Raw {
    get_int(record, key) * RAW_PER_UNIT + get_int(record, &format!("{key}_Frac"))
}

/// Whether the record has `key` or its `_Frac` companion.
#[must_use]
pub fn has_coord(record: &Record, key: &str) -> bool {
    get(record, key).is_some() || get(record, &format!("{key}_Frac")).is_some()
}

const fn is_empty_segment(segment: &(String, String)) -> bool {
    segment.0.is_empty() && segment.1.is_empty()
}

/// Removes every segment whose key is one of `keys` (and the empty segments
/// directly before each, which belong to a `%UTF8%` twin, and the one
/// directly after, which follows a value ending in a pipe stand-in),
/// returning where the first one was.
fn remove_keys(record: &mut Record, keys: &[&str]) -> Option<usize> {
    let mut remove = vec![false; record.len()];
    let mut first = None;
    for i in 0..record.len() {
        if keys.iter().any(|key| is_key(&record[i], key)) {
            remove[i] = true;
            first.get_or_insert(i);
            let mut j = i;
            while j > 0 && is_empty_segment(&record[j - 1]) {
                j -= 1;
                remove[j] = true;
                first = Some(first.map_or(j, |f: usize| f.min(j)));
            }
            if !record[i].0.starts_with("%UTF8%") && record.get(i + 1).is_some_and(is_empty_segment)
            {
                remove[i + 1] = true;
            }
        }
    }
    let mut index = 0;
    record.retain(|_| {
        let keep = !remove[index];
        index += 1;
        keep
    });
    first
}

/// Replaces `keys` with `segments`, at the place of the first key replaced,
/// or at the end when the record had none of them.
fn replace(record: &mut Record, keys: &[&str], mut segments: Record) {
    // A key the record already has keeps the spelling it was stored with.
    for segment in &mut segments {
        if let Some(existing) = record
            .iter()
            .find(|s| !s.0.is_empty() && s.0.eq_ignore_ascii_case(&segment.0))
        {
            segment.0.clone_from(&existing.0);
        }
    }
    let at = remove_keys(record, keys).unwrap_or(record.len());
    let at = at.min(record.len());
    record.splice(at..at, segments);
}

/// Removes a field (and a text field's `%UTF8%` twin).
pub fn remove(record: &mut Record, key: &str) {
    remove_keys(record, &[key, &format!("%UTF8%{key}")]);
}

/// Sets a plain field to `value`, verbatim.
pub fn set(record: &mut Record, key: &str, value: &str) {
    replace(record, &[key], vec![(key.to_string(), value.to_string())]);
}

/// Sets an integer field, leaving it out when 0 as Altium does.
pub fn set_int(record: &mut Record, key: &str, value: i64) {
    let segments = if value == 0 {
        Vec::new()
    } else {
        vec![(key.to_string(), value.to_string())]
    };
    replace(record, &[key], segments);
}

/// Sets a boolean field: `T` when true, left out when false.
pub fn set_bool(record: &mut Record, key: &str, value: bool) {
    let segments = if value {
        vec![(key.to_string(), "T".to_string())]
    } else {
        Vec::new()
    };
    replace(record, &[key], segments);
}

/// Sets a coordinate field, each half left out when zero.
pub fn set_coord(record: &mut Record, key: &str, raw: Raw) {
    let frac_key = format!("{key}_Frac");
    let (int, frac) = split(raw);
    let mut segments = Vec::new();
    if int != 0 {
        segments.push((key.to_string(), int.to_string()));
    }
    if frac != 0 {
        segments.push((frac_key.clone(), frac.to_string()));
    }
    replace(record, &[key, &frac_key], segments);
}

/// Sets an angle field in Altium's three-decimal form, left out when zero
/// unless `always` (an arc's `EndAngle` is always written).
pub fn set_angle(record: &mut Record, key: &str, degrees: f64, always: bool) {
    let segments = if degrees == 0.0 && !always {
        Vec::new()
    } else {
        vec![(key.to_string(), format!("{degrees:.3}"))]
    };
    replace(record, &[key], segments);
}

/// A text field's segments as Altium stores them: plain for ASCII without a
/// pipe, otherwise the `%UTF8%` twin, two empty segments, then the
/// code-page form.
///
/// A record cannot hold `|`, so Altium writes it as `¦` (U+00A6) in the
/// twin and as byte `0x8E` in the code-page form, where a literal `0x8E`
/// (`Ž`) is doubled; after a value ending in a pipe it adds one empty
/// segment (`SCHDOC-FORMAT` §3.2, §4.7).
#[must_use]
pub fn text_segments(key: &str, value: &str) -> Record {
    if value.is_ascii() && !value.contains('|') {
        return vec![(key.to_string(), value.to_string())];
    }
    let stand_in = value.replace('|', "\u{a6}");
    let mut segments = vec![
        (
            format!("%UTF8%{key}"),
            crate::altium::encode_utf8_param_value(&stand_in),
        ),
        (String::new(), String::new()),
        (String::new(), String::new()),
        (key.to_string(), crate::altium::plain_text_value(&stand_in)),
    ];
    if value.ends_with('|') {
        segments.push((String::new(), String::new()));
    }
    segments
}

/// A stored text value in Unicode, with Altium's pipe stand-ins read back.
///
/// The `%UTF8%` twin's text, with `¦` read as the pipe it stands for; or,
/// without a twin (files from before twins), the code-page value with
/// `0x8E 0x8E` read as `Ž` and a single `0x8E` as `|`.
#[must_use]
pub fn decode_text(twin: Option<&str>, plain: &str) -> String {
    if let Some(twin) = twin {
        return crate::altium::decode_utf8_param_value(twin).replace('\u{a6}', "|");
    }
    if !plain.contains('\u{17d}') {
        return plain.to_string();
    }
    let mut out = String::with_capacity(plain.len());
    let mut chars = plain.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{17d}' {
            if chars.peek() == Some(&'\u{17d}') {
                chars.next();
                out.push('\u{17d}');
            } else {
                out.push('|');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A text frame's or note's text in its stored form: a line break as `~1`,
/// `|` as `~2` and `~` as `~~` (`SCHDOC-FORMAT` §4.8).
#[must_use]
pub fn encode_multiline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let text = text.replace("\r\n", "\n");
    for c in text.chars() {
        match c {
            '~' => out.push_str("~~"),
            '|' => out.push_str("~2"),
            '\n' => out.push_str("~1"),
            _ => out.push(c),
        }
    }
    out
}

/// The inverse of [`encode_multiline`], in one pass from the left; any
/// other `~` sequence is kept as it is.
#[must_use]
pub fn decode_multiline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '~' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('1') => {
                chars.next();
                out.push('\n');
            }
            Some('2') => {
                chars.next();
                out.push('|');
            }
            Some('~') => {
                chars.next();
                out.push('~');
            }
            _ => out.push('~'),
        }
    }
    out
}

/// Sets a text field (left out when empty), replacing any `%UTF8%` twin.
pub fn set_text(record: &mut Record, key: &str, value: &str) {
    let segments = if value.is_empty() {
        Vec::new()
    } else {
        text_segments(key, value)
    };
    replace(record, &[key, &format!("%UTF8%{key}")], segments);
}

/// Appends a text field when it is not empty.
pub fn push_text(record: &mut Record, key: &str, value: &str) {
    if !value.is_empty() {
        record.extend(text_segments(key, value));
    }
}

/// Appends an integer field when it is not 0.
pub fn push_int(record: &mut Record, key: &str, value: i64) {
    if value != 0 {
        record.push((key.to_string(), value.to_string()));
    }
}

/// Appends a coordinate field, each half only when not zero.
pub fn push_coord(record: &mut Record, key: &str, raw: Raw) {
    let (int, frac) = split(raw);
    if int != 0 {
        record.push((key.to_string(), int.to_string()));
    }
    if frac != 0 {
        record.push((format!("{key}_Frac"), frac.to_string()));
    }
}

/// Appends a plain field.
pub fn push(record: &mut Record, key: &str, value: &str) {
    record.push((key.to_string(), value.to_string()));
}

/// Inserts a plain field right after `RECORD` (or first, for none).
pub fn insert_after_type(record: &mut Record, key: &str, value: &str) {
    let at = record
        .iter()
        .position(|segment| is_key(segment, "RECORD"))
        .map_or(0, |i| i + 1);
    record.insert(at, (key.to_string(), value.to_string()));
}

/// Inserts `IndexInSheet` where Altium writes it: after the placement keys
/// that precede it (`RECORD`, `OwnerIndex`, `IsNotAccesible`,
/// `OwnerIndexAdditionalList`) and before `OwnerPartId`.
pub fn insert_index_in_sheet(record: &mut Record, value: &str) {
    let at = record
        .iter()
        .position(|segment| is_key(segment, "OwnerPartId"))
        .unwrap_or_else(|| {
            record
                .iter()
                .rposition(|segment| {
                    [
                        "RECORD",
                        "OwnerIndex",
                        "IsNotAccesible",
                        "OwnerIndexAdditionalList",
                    ]
                    .iter()
                    .any(|key| is_key(segment, key))
                })
                .map_or(0, |i| i + 1)
        });
    record.insert(at, ("IndexInSheet".to_string(), value.to_string()));
}

/// Puts the record's keys in `order` (compared without regard to case),
/// keeping each `%UTF8%` twin with its key and the empty segments that
/// belong to it. Keys not in `order` follow, in their own order.
pub fn reorder(record: &mut Record, order: &[&str]) {
    // Split into fields: a twin with its empty segments and its key, or a
    // key; each with the empty segment that follows a trailing pipe.
    let mut fields: Vec<(usize, Record)> = Vec::new();
    let mut i = 0;
    while i < record.len() {
        let start = i;
        let key = record[i].0.trim_start_matches("%UTF8%").to_string();
        if record[i].0.starts_with("%UTF8%") {
            i += 1;
            while i < record.len() && is_empty_segment(&record[i]) {
                i += 1;
            }
            if i < record.len() && record[i].0.eq_ignore_ascii_case(&key) {
                i += 1;
            }
        } else {
            i += 1;
        }
        if i < record.len() && is_empty_segment(&record[i]) {
            i += 1;
        }
        let rank = order
            .iter()
            .position(|k| k.eq_ignore_ascii_case(&key))
            .unwrap_or(order.len());
        fields.push((rank, record[start..i].to_vec()));
    }
    fields.sort_by_key(|(rank, _)| *rank);
    *record = fields.into_iter().flat_map(|(_, f)| f).collect();
}

/// The record's text as stored: `|key=value|…`, an empty segment as `||`.
#[must_use]
pub fn to_text(record: &Record) -> String {
    let mut text = String::new();
    for (key, value) in record {
        text.push('|');
        if !(key.is_empty() && value.is_empty()) {
            text.push_str(key);
            text.push('=');
            text.push_str(value);
        }
    }
    text
}

/// Parses a stored text record (`|key=value|…`, with or without its NUL)
/// into segments, keeping empty segments. Old sheets have records without
/// the leading `|` (`RECORD=28|…`); they parse the same.
#[must_use]
pub fn parse(text: &str) -> Record {
    let text = text.trim_end_matches('\0');
    let text = text.strip_prefix('|').unwrap_or(text);
    if text.is_empty() {
        return Record::new();
    }
    text.split('|')
        .map(|segment| {
            segment.split_once('=').map_or_else(
                || (segment.to_string(), String::new()),
                |(key, value)| (key.to_string(), value.to_string()),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_split_toward_zero_and_round_trip() {
        let mut r = new_record("29");
        set_coord(&mut r, "Location.X", -545_000);
        assert_eq!(
            to_text(&r),
            "|RECORD=29|Location.X=-5|Location.X_Frac=-45000"
        );
        assert_eq!(get_coord(&r, "Location.X"), -545_000);
        set_coord(&mut r, "Location.X", 0);
        assert_eq!(to_text(&r), "|RECORD=29");
        assert_eq!(get_coord(&r, "Location.X"), 0);
    }

    #[test]
    fn a_replaced_field_keeps_its_place() {
        let mut r = parse("|RECORD=1|LOCATION.X=10|Location.Y=20|Color=128");
        set_coord(&mut r, "Location.X", 3_000_000);
        assert_eq!(
            to_text(&r),
            "|RECORD=1|LOCATION.X=30|Location.Y=20|Color=128"
        );
    }

    #[test]
    fn a_text_twin_is_replaced_whole() {
        let mut r = new_record("41");
        set_text(&mut r, "Text", "Résistance");
        push(&mut r, "Name", "Comment");
        let text = to_text(&r);
        assert!(text.starts_with("|RECORD=41|%UTF8%Text="), "{text}");
        assert!(text.contains("|||Text="), "{text}");
        set_text(&mut r, "Text", "10k");
        assert_eq!(to_text(&r), "|RECORD=41|Text=10k|Name=Comment");
    }

    #[test]
    fn parse_keeps_empty_segments_and_drops_the_nul() {
        let r = parse("|A=1|||B=2\0");
        assert_eq!(r.len(), 4);
        assert_eq!(to_text(&r), "|A=1|||B=2");
    }

    #[test]
    fn units_convert_both_ways() {
        assert_eq!(to_raw(10.0), 1_000_000);
        assert_eq!(to_raw(-0.05), -5000);
        assert!((to_units(2_550_000) - 25.5).abs() < 1e-12);
    }

    #[test]
    fn pipes_become_altiums_stand_ins_and_read_back() {
        let r = text_segments("Text", "a|b");
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].0, "%UTF8%Text");
        assert_eq!(r[3], ("Text".to_string(), "a\u{17d}b".to_string()));
        assert_eq!(decode_text(Some(&r[0].1), &r[3].1), "a|b");
        // A trailing pipe adds an empty field, which set_text replaces too.
        let mut rec = new_record("4");
        set_text(&mut rec, "Text", "x|");
        push(&mut rec, "UniqueID", "ABCDEFGH");
        assert_eq!(rec.len(), 7);
        set_text(&mut rec, "Text", "y");
        assert_eq!(to_text(&rec), "|RECORD=4|Text=y|UniqueID=ABCDEFGH");
        // Without a twin (old files): 0x8E 0x8E is 'Ž', a single 0x8E '|'.
        assert_eq!(decode_text(None, "\u{17d}\u{17d}a\u{17d}b"), "\u{17d}a|b");
        assert_eq!(decode_text(None, "plain"), "plain");
        // A literal 'Ž' is doubled in the code-page value.
        let r = text_segments("Text", "\u{17d}|");
        assert_eq!(decode_text(None, &r[3].1), "\u{17d}|");
    }

    #[test]
    fn multiline_text_escapes_round_trip() {
        let text = "a~b\r\nline|2 ~1 ~";
        let stored = encode_multiline(text);
        assert_eq!(stored, "a~~b~1line~22 ~~1 ~~");
        assert_eq!(decode_multiline(&stored), "a~b\nline|2 ~1 ~");
        assert_eq!(decode_multiline("~9~"), "~9~");
    }

    #[test]
    fn a_record_without_a_leading_pipe_parses() {
        let r = parse("RECORD=28|Text=a\0");
        assert_eq!(record_type(&r), "28");
        assert_eq!(get(&r, "Text"), Some("a"));
        assert!(parse("\0").is_empty());
    }

    #[test]
    fn index_in_sheet_goes_before_the_owner_part() {
        let mut r = parse("|RECORD=14|OwnerIndex=3|IsNotAccesible=T|OwnerPartId=1|Color=0");
        insert_index_in_sheet(&mut r, "4");
        assert_eq!(
            to_text(&r),
            "|RECORD=14|OwnerIndex=3|IsNotAccesible=T|IndexInSheet=4|OwnerPartId=1|Color=0"
        );
        let mut r = parse("|RECORD=29|Color=128");
        insert_index_in_sheet(&mut r, "1");
        assert_eq!(to_text(&r), "|RECORD=29|IndexInSheet=1|Color=128");
    }

    #[test]
    fn reorder_keeps_twins_and_trailing_fields_together() {
        let mut r = parse("|RECORD=1|Zed=1|%UTF8%Name=x|||Name=y||B=2|A=1");
        reorder(&mut r, &["RECORD", "A", "Name", "B"]);
        assert_eq!(
            to_text(&r),
            "|RECORD=1|A=1|%UTF8%Name=x|||Name=y||B=2|Zed=1"
        );
    }
}
