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

/// Removes every segment whose key is one of `keys` (and the empty segments
/// directly before each, which belong to a `%UTF8%` twin), returning where
/// the first one was.
fn remove_keys(record: &mut Record, keys: &[&str]) -> Option<usize> {
    let mut remove = vec![false; record.len()];
    let mut first = None;
    for i in 0..record.len() {
        if keys.iter().any(|key| is_key(&record[i], key)) {
            remove[i] = true;
            first.get_or_insert(i);
            let mut j = i;
            while j > 0 && record[j - 1].0.is_empty() && record[j - 1].1.is_empty() {
                j -= 1;
                remove[j] = true;
                first = Some(first.map_or(j, |f: usize| f.min(j)));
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

/// A text field's segments as Altium stores them: plain for ASCII,
/// otherwise the `%UTF8%` twin, two empty segments, then the code-page form.
#[must_use]
pub fn text_segments(key: &str, value: &str) -> Record {
    if value.is_ascii() {
        return vec![(key.to_string(), value.to_string())];
    }
    vec![
        (
            format!("%UTF8%{key}"),
            crate::altium::encode_utf8_param_value(value),
        ),
        (String::new(), String::new()),
        (String::new(), String::new()),
        (key.to_string(), crate::altium::plain_text_value(value)),
    ]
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
/// into segments, keeping empty segments.
#[must_use]
pub fn parse(text: &str) -> Record {
    text.trim_end_matches('\0')
        .split('|')
        .skip(1)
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
}
