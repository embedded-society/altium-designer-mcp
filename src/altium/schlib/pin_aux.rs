//! Per-component pin auxiliary OLE streams (`PinFrac`, `PinSymbolLineWidth`,
//! `PinWideText`, `PinFunctionData`).
//!
//! Alongside a symbol's `Data` stream, Altium may store optional sibling
//! streams that carry data the binary pin record cannot hold:
//!
//! - **`PinFrac`** — the fractional part of each off-grid pin's `X` / `Y` /
//!   `length`. The binary pin record stores only the integer DXP part (`i16`),
//!   so a pin sitting between grid points keeps its sub-unit remainder here.
//! - **`PinSymbolLineWidth`** — a `SYMBOL_LINEWIDTH=N` parameter per pin whose
//!   symbol line width is non-default.
//! - **`PinWideText`** — a Unicode parameter block per pin whose name,
//!   designator or description leaves ASCII (`NAME`, `DESIG`, `DESC`): the text's
//!   authoritative wide form, since the binary record narrows it through the
//!   writing machine's ANSI code page.
//! - **`PinFunctionData`** — a Unicode parameter block per pin that has
//!   functions (Altium's Functions property): the preselected ones first
//!   (`|PINSELECTEDFUNCTIONSCOUNT=n|PINSELECTEDFUNCTION1=…`), then the
//!   defined ones (`|PINDEFINEDFUNCTIONSCOUNT=n|PINDEFINEDFUNCTION1=…`), each
//!   in order. A pin with neither has no entry, and `Weight` counts the
//!   entries (AD 26.11).
//!
//! Both use Altium's *compressed-storage* framing (shared with the embedded
//! icon-image `/Storage` stream — see [`super::storage`] for the byte layout);
//! each entry is keyed by the pin ordinal as an ASCII-decimal Pascal string.
//!
//! The compressed payload differs per stream:
//! - `PinFrac`: 12 bytes = three little-endian `i32` (`frac_x`, `frac_y`,
//!   `frac_length`).
//! - `PinSymbolLineWidth`: a Unicode parameter block
//!   (`[u32 LE inner_len][UTF-16LE "|SYMBOL_LINEWIDTH=N"]`).
//!
//! # Byte-identity note
//!
//! A symbol whose pins are all on-grid with default line width emits **neither**
//! stream (the entry maps are empty), so its storage is byte-identical to
//! Altium's — this is the load-bearing invariant the golden library exercises.
//! For a NON-default pin there is no golden fixture, so the compressed bytes we
//! emit are only verified by a self round-trip (we control both compress and
//! decompress); zlib's DEFLATE output is implementation-specific, so the exact
//! bytes may differ from Altium's writer even though the framing matches. Any
//! genuinely Altium-authored stream still *reads* correctly (zlib inflate is
//! standardised), so round-tripping a real off-grid pin is lossless.

use super::primitives::{Pin, PinFrac};
use super::storage;
use crate::altium::bytes::{read_i32_le, read_u32_le};
use crate::altium::error::AltiumResult;
use crate::altium::inflate::Budget;

/// Upper bound on a single decompressed entry, guarding against a hostile or
/// corrupt stream. The payloads are tiny (12 bytes, or a short parameter
/// block), so 64 KiB is generous.
const MAX_ENTRY_DECOMPRESSED: usize = 64 * 1024;

/// Walks the compressed-storage entries after the header block, invoking
/// `on_entry(pin_index, decompressed_payload)` for each well-formed entry
/// whose Pascal-string key parses as a pin ordinal; an error once the entries
/// inflate past what the read's `budget` allows.
fn for_each_entry<F: FnMut(usize, &[u8])>(
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
    mut on_entry: F,
) -> AltiumResult<storage::SkippedEntry> {
    storage::for_each_entry(raw, MAX_ENTRY_DECOMPRESSED, budget, |_, key, payload, _| {
        if let Ok(ordinal) = key.parse::<usize>() {
            // A match is a rejected pin. Otherwise the insertion point
            // counts the rejected pins before this surviving one.
            if let Err(before) = skipped_pins.binary_search(&ordinal) {
                on_entry(ordinal - before, payload);
            }
        }
    })
}

/// Encodes the `PinFrac` stream for `pins`, or `None` when every pin is on-grid
/// (no fractional parts) — in which case Altium writes no stream and the
/// storage stays byte-identical to the golden.
///
/// # Errors
///
/// Returns an error if an entry's compressed payload exceeds the 24-bit block
/// size (never in practice — each payload is 12 bytes).
pub(super) fn encode_pin_frac(pins: &[Pin]) -> crate::altium::error::AltiumResult<Option<Vec<u8>>> {
    let entries: Vec<(usize, PinFrac)> = pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p.frac {
            Some(f) if !f.is_zero() => Some((i, f)),
            _ => None,
        })
        .collect();
    if entries.is_empty() {
        return Ok(None);
    }

    let mut out = storage::start_stream("PinFrac", entries.len());
    for (index, frac) in entries {
        let mut payload = Vec::with_capacity(12);
        payload.extend_from_slice(&frac.x.to_le_bytes());
        payload.extend_from_slice(&frac.y.to_le_bytes());
        payload.extend_from_slice(&frac.length.to_le_bytes());
        storage::write_entry(&mut out, &index.to_string(), &payload)?;
    }
    Ok(Some(out))
}

/// Encodes the `PinSymbolLineWidth` stream for `pins`, or `None` when every pin
/// has the default (zero) width — matching Altium's omit-when-default.
///
/// # Errors
///
/// Returns an error if an entry's compressed payload exceeds the 24-bit block
/// size (never in practice — each payload is a short param block).
pub(super) fn encode_pin_symbol_line_widths(
    pins: &[Pin],
) -> crate::altium::error::AltiumResult<Option<Vec<u8>>> {
    let entries: Vec<(usize, i32)> = pins
        .iter()
        .enumerate()
        .filter(|(_, p)| p.symbol_line_width != 0)
        .map(|(i, p)| (i, p.symbol_line_width))
        .collect();
    if entries.is_empty() {
        return Ok(None);
    }

    let mut out = storage::start_stream("PinSymbolLineWidth", entries.len());
    for (index, width) in entries {
        let payload = encode_unicode_param_block(&format!("|SYMBOL_LINEWIDTH={width}"));
        storage::write_entry(&mut out, &index.to_string(), &payload)?;
    }
    Ok(Some(out))
}

/// Encodes the wide text of a pin, keyed by its original position.
///
/// This stream is the pin name's authoritative wide form. The binary pin
/// record narrows the name through the writing machine's ANSI code page, so a
/// name typed as real Unicode in the AD UI survives only here — which is the
/// stream's whole purpose. A name a script authored goes back widened through
/// its code page, as Altium stored it (`Pin::name_code_page`).
///
/// AD24 writes a designator as `DESIG` after `NAME` or on its own
/// (`extended/symbols.SchLib`). Altium 365 also uses `DESC` for descriptions.
pub(super) fn encode_pin_wide_text(
    pins: &[Pin],
) -> crate::altium::error::AltiumResult<Option<Vec<u8>>> {
    let entries: Vec<(usize, String)> = pins
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            !p.name.is_ascii() || !p.designator.is_ascii() || !p.description.is_ascii()
        })
        .map(|(i, p)| {
            let mut block = String::new();
            for (key, value) in [("|NAME=", &p.name), ("|DESIG=", &p.designator)] {
                if !value.is_ascii() {
                    block.push_str(key);
                    if let Some(page) = p.name_code_page {
                        block.push_str(&crate::altium::widen_through(value, page));
                    } else {
                        block.push_str(value);
                    }
                }
            }
            if !p.description.is_ascii() {
                block.push_str("|DESC=");
                block.push_str(&p.description);
            }
            (i, block)
        })
        .collect();
    if entries.is_empty() {
        return Ok(None);
    }

    let mut out = storage::start_stream("PinWideText", entries.len());
    for (index, block) in entries {
        let payload = encode_unicode_param_block(&block);
        storage::write_entry(&mut out, &index.to_string(), &payload)?;
    }
    Ok(Some(out))
}

/// Applies a parsed `PinWideText` stream onto `pins`, keyed by pin ordinal.
///
/// The stream's value is the name: the binary record holds only its narrowing
/// through the authoring machine's code page — `?`s for what the page cannot
/// hold, and bytes this crate would read as Windows-1252 even where they were
/// Windows-1250 (`Čas` as `Èas`). A wide value that is itself the
/// ANSI-widened form of UTF-8 bytes (a script's name, as in the golden) is
/// folded back to the real name, and where the record held those UTF-8 bytes
/// the page is kept so a rewrite stores the name the same way.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn apply_pin_wide_text(
    pins: &mut [Pin],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<()> {
    apply_pin_wide_text_with_skips(pins, &[], raw, budget).map(|_| ())
}

/// Apply wide text to the surviving pins of a possibly incomplete read.
pub(super) fn apply_pin_wide_text_with_skips(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    for_each_entry(skipped_pins, raw, budget, |idx, payload| {
        let Some(text) = decode_unicode_param_block(payload) else {
            return;
        };
        let params = crate::altium::parse_pipe_params(&text);
        let Some(pin) = pins.get_mut(idx) else {
            return;
        };
        // The description's wide form, where the binary record narrowed it.
        if let Some(desc) = params.get("desc").filter(|d| !d.is_empty()) {
            pin.description.clone_from(desc);
        }
        // A single identifier can fit more than one page. Require one page
        // to reproduce both wide values before treating this as a script pin.
        let fields = [("name", &pin.name), ("desig", &pin.designator)];
        if fields
            .iter()
            .any(|(key, _)| params.get(*key).is_some_and(|v| !v.is_ascii()))
        {
            if let Some(page) = crate::altium::WIDENING_PAGES.into_iter().find(|&page| {
                fields.iter().all(|(key, value)| {
                    params
                        .get(*key)
                        .filter(|wide| !wide.is_empty())
                        .is_none_or(|wide| crate::altium::widen_through(value, page) == *wide)
                })
            }) {
                pin.name_code_page = Some(page);
                return;
            }
        }
        for (key, field) in [("name", &mut pin.name), ("desig", &mut pin.designator)] {
            if let Some(wide) = params.get(key).filter(|v| !v.is_empty()) {
                *field = crate::altium::fold_ansi_widened(wide).unwrap_or_else(|| wide.clone());
            }
        }
    })
}

/// The two function lists of a `PinFunctionData` entry, by key stem, in the
/// order Altium writes them: the preselected functions, then the defined.
const SELECTED: &str = "PINSELECTEDFUNCTION";
const DEFINED: &str = "PINDEFINEDFUNCTION";

/// Whether a `PinFunctionData` key belongs to the list `stem` names: its
/// `{stem}SCOUNT` or a `{stem}{n}`.
fn is_function_key(key: &str, stem: &str) -> bool {
    key.eq_ignore_ascii_case(&format!("{stem}SCOUNT"))
        || (key
            .get(..stem.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(stem))
            && key.len() > stem.len()
            && key[stem.len()..].bytes().all(|b| b.is_ascii_digit()))
}

/// The list `stem` names in a `PinFunctionData` entry's pairs, in order; the
/// count is held to the pairs there are.
fn function_list(pairs: &[(String, String)], stem: &str) -> Vec<String> {
    let value = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    };
    let count = value(&format!("{stem}SCOUNT"))
        .and_then(|n| n.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(pairs.len());
    (1..=count)
        .filter_map(|n| value(&format!("{stem}{n}")))
        .collect()
}

/// A pin's `PinFunctionData` entry: the pairs read while they still hold its
/// functions, else both lists rebuilt in Altium's order, preselected first,
/// ahead of any other pair read. `None` when there is nothing to store.
fn pin_function_pairs(pin: &Pin) -> Option<Vec<(String, String)>> {
    if !pin.function_params.is_empty()
        && function_list(&pin.function_params, DEFINED) == pin.functions
        && function_list(&pin.function_params, SELECTED) == pin.selected_functions
    {
        return Some(pin.function_params.clone());
    }
    let mut pairs = Vec::new();
    for (stem, list) in [
        (SELECTED, &pin.selected_functions),
        (DEFINED, &pin.functions),
    ] {
        if list.is_empty() {
            continue;
        }
        pairs.push((format!("{stem}SCOUNT"), list.len().to_string()));
        for (n, function) in list.iter().enumerate() {
            pairs.push((format!("{stem}{}", n + 1), function.clone()));
        }
    }
    pairs.extend(
        pin.function_params
            .iter()
            .filter(|(key, _)| !is_function_key(key, SELECTED) && !is_function_key(key, DEFINED))
            .cloned(),
    );
    (!pairs.is_empty()).then_some(pairs)
}

/// Encodes the `PinFunctionData` stream for `pins`, or `None` when no pin has
/// an entry — in which case Altium writes no stream.
///
/// # Errors
///
/// When an entry cannot be framed.
pub(super) fn encode_pin_functions(
    pins: &[Pin],
) -> crate::altium::error::AltiumResult<Option<Vec<u8>>> {
    use std::fmt::Write as _;
    let entries: Vec<(usize, String)> = pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            pin_function_pairs(p).map(|pairs| {
                let block = pairs.iter().fold(String::new(), |mut block, (key, value)| {
                    let _ = write!(block, "|{key}={value}");
                    block
                });
                (i, block)
            })
        })
        .collect();
    if entries.is_empty() {
        return Ok(None);
    }

    let mut out = storage::start_stream("PinFunctionData", entries.len());
    for (index, block) in entries {
        storage::write_entry(
            &mut out,
            &index.to_string(),
            &encode_unicode_param_block(&block),
        )?;
    }
    Ok(Some(out))
}

/// Applies a parsed `PinFunctionData` stream onto `pins`, keyed by pin
/// ordinal: each entry's pairs as read, and the functions they define. The
/// count is held to the fields the entry carries, so a crafted one cannot
/// drive the walk.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn apply_pin_functions(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    for_each_entry(skipped_pins, raw, budget, |idx, payload| {
        let Some(text) = decode_unicode_param_block(payload) else {
            return;
        };
        // Every pair verbatim, in stored order.
        let pairs: Vec<(String, String)> = text
            .split('|')
            .filter_map(|part| part.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        if let Some(pin) = pins.get_mut(idx) {
            pin.functions = function_list(&pairs, DEFINED);
            pin.selected_functions = function_list(&pairs, SELECTED);
            pin.function_params = pairs;
        }
    })
}

/// Encodes a Unicode (UTF-16LE) parameter block: `[u32 LE byte_len][utf16le]`.
/// The length counts the UTF-16 byte count (not including its own 4 bytes),
/// matching `AltiumSharp`'s `WriteUnicodeParameterBlock` / `ReadUnicodeParameterBlock`.
fn encode_unicode_param_block(text: &str) -> Vec<u8> {
    let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = Vec::with_capacity(4 + utf16.len());
    #[allow(clippy::cast_possible_truncation)] // a SYMBOL_LINEWIDTH param block is tiny
    out.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
    out.extend_from_slice(&utf16);
    out
}

/// Applies a parsed `PinFrac` stream onto `pins`, keyed by pin ordinal.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn apply_pin_frac(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    for_each_entry(skipped_pins, raw, budget, |idx, payload| {
        if payload.len() < 12 {
            return;
        }
        let (Some(x), Some(y), Some(length)) = (
            read_i32_le(payload, 0),
            read_i32_le(payload, 4),
            read_i32_le(payload, 8),
        ) else {
            return;
        };
        if let Some(pin) = pins.get_mut(idx) {
            let frac = PinFrac { x, y, length };
            pin.frac = if frac.is_zero() { None } else { Some(frac) };
        }
    })
}

/// Applies a parsed `PinSymbolLineWidth` stream onto `pins`, keyed by pin ordinal.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn apply_pin_symbol_line_widths(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    for_each_entry(skipped_pins, raw, budget, |idx, payload| {
        let Some(text) = decode_unicode_param_block(payload) else {
            return;
        };
        let params = crate::altium::parse_pipe_params(&text);
        if let Some(width) = params
            .get("symbol_linewidth")
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            if let Some(pin) = pins.get_mut(idx) {
                pin.symbol_line_width = width;
            }
        }
    })
}

/// Decodes a Unicode parameter block written by [`encode_unicode_param_block`].
/// Returns `None` if the length prefix or the UTF-16 payload is malformed.
fn decode_unicode_param_block(payload: &[u8]) -> Option<String> {
    let inner_len = read_u32_le(payload, 0)? as usize;
    let start = 4usize;
    let end = start.checked_add(inner_len)?;
    if end > payload.len() || !inner_len.is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = payload[start..end]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::altium::schlib::primitives::PinOrientation;

    fn pin() -> Pin {
        Pin::new("A", "1", 0, 0, 10, PinOrientation::Right)
    }

    /// Altium's Functions property (AD 26.11, discussion #597): an entry per
    /// pin that has functions, keyed by pin ordinal, `Weight` the entry
    /// count, a pin with none left out.
    #[test]
    fn pin_functions_round_trip_in_order_and_skip_a_pin_with_none() {
        let mut pins = [pin(), pin(), pin()];
        pins[0].functions = vec!["FN3".into(), "FN3_1".into(), "FN3_2".into(), "FN3_3".into()];
        pins[1].functions = vec!["FN2".into()];
        let stream = encode_pin_functions(&pins)
            .expect("encode")
            .expect("two entries");
        assert!(
            stream.starts_with(b"!\0\0\0|HEADER=PinFunctionData|Weight=2\0"),
            "{:?}",
            &stream[..37]
        );

        let mut back = [pin(), pin(), pin()];
        apply_pin_functions(&mut back, &[], &stream, &mut Budget::default()).expect("apply");
        assert_eq!(back[0].functions, pins[0].functions);
        assert_eq!(back[1].functions, ["FN2"]);
        assert!(back[2].functions.is_empty());

        // No pin with a function, no stream.
        assert!(encode_pin_functions(&[pin()]).expect("encode").is_none());
    }

    /// An older library stores a preselected function with no defined ones.
    /// It reads as such, goes back as read, and an edit writes both lists in
    /// Altium's order, preselected first.
    #[test]
    fn a_preselected_function_survives_and_an_edit_keeps_altiums_order() {
        let mut out = storage::start_stream("PinFunctionData", 1);
        let read = "|PINSELECTEDFUNCTIONSCOUNT=1|PINSELECTEDFUNCTION1=PC13";
        storage::write_entry(&mut out, "1", &encode_unicode_param_block(read)).expect("entry");
        let mut pins = [pin(), pin()];
        apply_pin_functions(&mut pins, &[], &out, &mut Budget::default()).expect("apply");
        assert!(pins[1].functions.is_empty());
        assert_eq!(pins[1].selected_functions, ["PC13"]);
        assert_eq!(
            encode_pin_functions(&pins).expect("encode").as_deref(),
            Some(out.as_slice()),
            "as read"
        );

        pins[1].functions = vec!["TAMPER".into()];
        let edited = encode_pin_functions(&pins)
            .expect("encode")
            .expect("stream");
        let mut back = [pin(), pin()];
        apply_pin_functions(&mut back, &[], &edited, &mut Budget::default()).expect("apply");
        assert_eq!(back[1].functions, ["TAMPER"]);
        assert_eq!(back[1].selected_functions, ["PC13"]);
        assert_eq!(
            back[1].function_params,
            [
                ("PINSELECTEDFUNCTIONSCOUNT".to_string(), "1".to_string()),
                ("PINSELECTEDFUNCTION1".to_string(), "PC13".to_string()),
                ("PINDEFINEDFUNCTIONSCOUNT".to_string(), "1".to_string()),
                ("PINDEFINEDFUNCTION1".to_string(), "TAMPER".to_string()),
            ]
        );
    }

    /// The count is held to the fields the entry carries.
    #[test]
    fn a_crafted_function_count_reads_only_what_is_there() {
        let mut out = storage::start_stream("PinFunctionData", 1);
        storage::write_entry(
            &mut out,
            "0",
            &encode_unicode_param_block(
                "|PINDEFINEDFUNCTIONSCOUNT=4000000000|PINDEFINEDFUNCTION1=A|PINDEFINEDFUNCTION3=C",
            ),
        )
        .expect("entry");
        let mut pins = [pin()];
        apply_pin_functions(&mut pins, &[], &out, &mut Budget::default()).expect("apply");
        assert_eq!(pins[0].functions, ["A", "C"]);
    }

    #[test]
    fn a_description_outside_ascii_rides_in_pin_wide_text() {
        // Altium 365 stores `|DESC=` for a pin whose description leaves ASCII.
        let mut wide = pin();
        wide.description = "I\u{b2}C clock, 1-\u{b5}F".to_string();
        let stream = encode_pin_wide_text(std::slice::from_ref(&wide))
            .expect("encode")
            .expect("a DESC entry");
        let mut narrowed = pin();
        narrowed.description = "I?C clock, 1-?F".to_string();
        let mut pins = [narrowed];
        apply_pin_wide_text(&mut pins, &stream, &mut Budget::default()).expect("apply");
        assert_eq!(pins[0].description, wide.description);
        assert_eq!(pins[0].name, "A", "an ASCII name has no entry to take");
        // An all-ASCII pin needs no stream at all.
        assert!(encode_pin_wide_text(&[pin()]).expect("encode").is_none());
    }

    // ==================== aux-stream skip paths ==============================
    //
    // Every aux stream is keyed by pin ordinal, so a malformed entry must be
    // skipped on its own rather than shifting the entries after it onto the
    // wrong pins — or, worse, panicking on a library that Altium opens fine.

    /// Builds a real aux stream — compressed-storage entries keyed by the pin
    /// ordinal — so a test can hand one malformed payload to a real applier
    /// through the same path a library takes.
    fn aux_stream(entries: &[(usize, Vec<u8>)]) -> Vec<u8> {
        let mut out = storage::start_stream("Test", entries.len());
        for (idx, payload) in entries {
            storage::write_entry(&mut out, &idx.to_string(), payload)
                .expect("test entry should write");
        }
        out
    }

    #[test]
    fn a_frac_entry_too_short_to_hold_three_coordinates_is_skipped() {
        // A partial entry would otherwise read whichever bytes followed it as
        // a coordinate, nudging the pin off-grid by an arbitrary amount.
        let mut pins = vec![pin()];
        apply_pin_frac(
            &mut pins,
            &[],
            &aux_stream(&[(0, vec![0_u8; 11])]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert!(pins[0].frac.is_none(), "a short entry must not apply");

        // An entry naming a pin the symbol does not have.
        let mut pins = vec![pin()];
        let mut payload = 5_i32.to_le_bytes().to_vec();
        payload.extend_from_slice(&5_i32.to_le_bytes());
        payload.extend_from_slice(&5_i32.to_le_bytes());
        apply_pin_frac(
            &mut pins,
            &[],
            &aux_stream(&[(9, payload.clone())]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert!(
            pins[0].frac.is_none(),
            "an out-of-range ordinal must not apply"
        );

        // A well-formed entry does apply, and an all-zero one reads as "no
        // fractional part" rather than as a zero offset.
        let mut pins = vec![pin()];
        apply_pin_frac(
            &mut pins,
            &[],
            &aux_stream(&[(0, payload)]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert!(pins[0].frac.is_some());

        let mut pins = vec![pin()];
        apply_pin_frac(
            &mut pins,
            &[],
            &aux_stream(&[(0, vec![0_u8; 12])]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert!(pins[0].frac.is_none(), "an all-zero frac is no frac");
    }

    #[test]
    fn a_malformed_unicode_block_is_skipped_by_both_readers() {
        // Both the wide-text and line-width streams carry a
        // `[u32 len][utf16le]` block; a length that overruns, or an odd byte
        // count that cannot be UTF-16, must drop the entry rather than panic.
        let bad_blocks: [Vec<u8>; 3] = [
            999_u32.to_le_bytes().to_vec(), // length past the payload
            {
                let mut v = 3_u32.to_le_bytes().to_vec(); // odd inner length
                v.extend_from_slice(&[0, 0, 0]);
                v
            },
            vec![1, 2], // too short for the prefix
        ];

        for block in bad_blocks {
            let mut pins = vec![pin()];
            apply_pin_wide_text(
                &mut pins,
                &aux_stream(&[(0, block.clone())]),
                &mut Budget::default(),
            )
            .expect("within budget");
            assert_eq!(pins[0].name, "A", "wide text applied a malformed block");

            let mut pins = vec![pin()];
            let before = pins[0].symbol_line_width;
            apply_pin_symbol_line_widths(
                &mut pins,
                &[],
                &aux_stream(&[(0, block)]),
                &mut Budget::default(),
            )
            .expect("within budget");
            assert_eq!(pins[0].symbol_line_width, before);
        }
    }

    #[test]
    fn a_well_formed_block_missing_its_key_is_skipped() {
        // The block decodes, but carries no `name` / `symbol_linewidth` key —
        // there is nothing to apply, and the pin keeps what the record gave it.
        let named = |text: &str| encode_unicode_param_block(text);

        let mut pins = vec![pin()];
        apply_pin_wide_text(
            &mut pins,
            &aux_stream(&[(0, named("|nothing=useful"))]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert_eq!(pins[0].name, "A");

        let mut pins = vec![pin()];
        let before = pins[0].symbol_line_width;
        apply_pin_symbol_line_widths(
            &mut pins,
            &[],
            &aux_stream(&[(0, named("|nothing=useful"))]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert_eq!(pins[0].symbol_line_width, before);

        // A non-numeric width is not a width.
        let mut pins = vec![pin()];
        apply_pin_symbol_line_widths(
            &mut pins,
            &[],
            &aux_stream(&[(0, named("|SYMBOL_LINEWIDTH=wide"))]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert_eq!(pins[0].symbol_line_width, before);

        // And an ordinal past the end of the pin list.
        let mut pins = vec![pin()];
        apply_pin_symbol_line_widths(
            &mut pins,
            &[],
            &aux_stream(&[(9, named("|SYMBOL_LINEWIDTH=2"))]),
            &mut Budget::default(),
        )
        .expect("within budget");
        assert_eq!(pins[0].symbol_line_width, before);
    }

    #[test]
    fn ascii_pin_names_emit_no_wide_text() {
        let pins = vec![pin(), pin()];
        assert!(encode_pin_wide_text(&pins).unwrap().is_none());
    }

    #[test]
    fn wide_text_round_trips_a_real_unicode_name() {
        // The UI-authored case the stream exists for: the binary record can
        // only hold the ANSI narrowing (a `?` husk), so the wide stream is the
        // sole carrier of the real name.
        let mut authored = pin();
        authored.name = "\u{7535}\u{963B}".to_string(); // 电阻
        let raw = encode_pin_wide_text(&[pin(), authored])
            .unwrap()
            .expect("non-ASCII name emits the stream");

        let mut read_back = vec![pin(), pin()];
        read_back[1].name = "??".to_string(); // the record's ANSI husk
        apply_pin_wide_text(&mut read_back, &raw, &mut Budget::default()).expect("within budget");
        assert_eq!(read_back[1].name, "\u{7535}\u{963B}");
        assert_eq!(read_back[0].name, "A", "pin without an entry is untouched");
    }

    #[test]
    fn wide_text_is_the_name_the_record_narrowed() {
        // A Windows-1250 machine narrows `Čas` to `C8 61 73`, which reads as
        // `Èas` through Windows-1252: the wide value is the name.
        let mut authored = pin();
        authored.name = "\u{10c}as".to_string();
        let raw = encode_pin_wide_text(std::slice::from_ref(&authored))
            .unwrap()
            .unwrap();

        let mut pins = vec![pin()];
        pins[0].name = "\u{c8}as".to_string();
        apply_pin_wide_text(&mut pins, &raw, &mut Budget::default()).expect("within budget");
        assert_eq!(pins[0].name, "\u{10c}as");
        assert_eq!(pins[0].name_code_page, None, "a real name, no widening");
    }

    #[test]
    fn a_shared_code_page_must_reproduce_both_wide_pin_fields() {
        for (name, designator) in [("Résistance", "Ω1"), ("Ω1", "Résistance")] {
            let mut original = pin();
            original.name = name.to_string();
            original.designator = designator.to_string();
            original.name_code_page = Some(1250);
            let bytes = encode_pin_wide_text(std::slice::from_ref(&original))
                .unwrap()
                .unwrap();
            original.name_code_page = None;
            let mut pins = [original];
            apply_pin_wide_text(&mut pins, &bytes, &mut Budget::default()).unwrap();
            assert_eq!(pins[0].name_code_page, Some(1250));
            assert_eq!(encode_pin_wide_text(&pins).unwrap(), Some(bytes));
        }
    }

    #[test]
    fn a_scripted_name_keeps_the_page_it_was_widened_through() {
        // The golden's case: the record holds the name's UTF-8 bytes, which
        // already decoded to the real name, and the wide entry those bytes
        // read through Windows-1250. The page is kept, and the entry is
        // written back exactly as read.
        let widened = crate::altium::widen_through("R\u{e9}sistance", 1250);
        assert_eq!(widened, "R\u{102}\u{a9}sistance", "RĂ©sistance");
        let mut out = storage::start_stream("PinWideText", 1);
        let payload = encode_unicode_param_block(&format!("|NAME={widened}"));
        storage::write_entry(&mut out, "0", &payload).unwrap();

        let mut pins = vec![pin()];
        pins[0].name = "R\u{e9}sistance".to_string();
        apply_pin_wide_text(&mut pins, &out, &mut Budget::default()).expect("within budget");
        assert_eq!(pins[0].name, "R\u{e9}sistance");
        assert_eq!(pins[0].name_code_page, Some(1250));
        assert_eq!(encode_pin_wide_text(&pins).unwrap(), Some(out));
    }

    #[test]
    fn widened_wide_text_is_folded_back_to_the_real_name() {
        // An Altium-authored stream can carry the ANSI-widened form of the
        // name's UTF-8 bytes (the golden's 52 streams all do). Applied onto a
        // husk, it must resolve to the real name, not install the mojibake.
        let widened = crate::altium::encode_utf8_param_value("\u{7535}\u{963B}");
        let mut out = storage::start_stream("PinWideText", 1);
        let payload = encode_unicode_param_block(&format!("|NAME={widened}"));
        storage::write_entry(&mut out, "0", &payload).unwrap();

        let mut pins = vec![pin()];
        pins[0].name = "??".to_string();
        apply_pin_wide_text(&mut pins, &out, &mut Budget::default()).expect("within budget");
        assert_eq!(pins[0].name, "\u{7535}\u{963B}");
    }

    #[test]
    fn all_default_pins_emit_no_streams() {
        // The load-bearing byte-identity invariant: on-grid, default-width pins
        // produce no aux streams at all (matching the golden library).
        let pins = vec![pin(), pin()];
        assert!(encode_pin_frac(&pins).unwrap().is_none());
        assert!(encode_pin_symbol_line_widths(&pins).unwrap().is_none());
    }

    #[test]
    fn pin_frac_self_round_trips() {
        let mut pins = vec![pin(), pin(), pin()];
        pins[1].frac = Some(PinFrac {
            x: 50_000,
            y: -25_000,
            length: 12_345,
        });
        let stream = encode_pin_frac(&pins)
            .unwrap()
            .expect("a fractional pin must emit a PinFrac stream");

        let mut read_back = vec![pin(), pin(), pin()];
        apply_pin_frac(&mut read_back, &[], &stream, &mut Budget::default())
            .expect("within budget");
        assert_eq!(read_back[0].frac, None, "on-grid pin 0 stays None");
        assert_eq!(
            read_back[1].frac,
            Some(PinFrac {
                x: 50_000,
                y: -25_000,
                length: 12_345,
            }),
            "fractional pin 1 survives the round-trip keyed by ordinal"
        );
        assert_eq!(read_back[2].frac, None, "on-grid pin 2 stays None");
    }

    #[test]
    fn pin_symbol_line_width_self_round_trips() {
        let mut pins = vec![pin(), pin()];
        pins[0].symbol_line_width = 3;
        let stream = encode_pin_symbol_line_widths(&pins)
            .unwrap()
            .expect("a non-default width must emit a PinSymbolLineWidth stream");

        let mut read_back = vec![pin(), pin()];
        apply_pin_symbol_line_widths(&mut read_back, &[], &stream, &mut Budget::default())
            .expect("within budget");
        assert_eq!(
            read_back[0].symbol_line_width, 3,
            "width survives round-trip"
        );
        assert_eq!(read_back[1].symbol_line_width, 0, "default pin stays 0");
    }

    #[test]
    fn header_uses_altium_mixed_case_keys() {
        let stream = storage::start_stream("PinFrac", 2);
        let text = String::from_utf8_lossy(&stream);
        assert!(
            text.contains("|HEADER=PinFrac"),
            "HEADER key present: {text}"
        );
        assert!(text.contains("|Weight=2"), "mixed-case Weight key: {text}");
    }

    #[test]
    fn unicode_param_block_round_trips() {
        let block = encode_unicode_param_block("|SYMBOL_LINEWIDTH=5");
        assert_eq!(
            decode_unicode_param_block(&block).as_deref(),
            Some("|SYMBOL_LINEWIDTH=5")
        );
    }

    #[test]
    fn corrupt_stream_is_ignored_not_panicked() {
        // A truncated / garbage stream must not panic; unknown entries are skipped.
        let mut pins = vec![pin()];
        apply_pin_frac(&mut pins, &[], &[0x00, 0x00], &mut Budget::default())
            .expect("within budget"); // too short for even a header
        apply_pin_symbol_line_widths(&mut pins, &[], &[0xFF; 8], &mut Budget::default())
            .expect("within budget");
        assert_eq!(pins[0].frac, None);
        assert_eq!(pins[0].symbol_line_width, 0);
    }
    /// A wide-text entry whose index names no pin is ignored: a damaged
    /// aux stream must not touch the pins it cannot address.
    #[test]
    fn a_wide_text_entry_with_an_out_of_range_index_is_ignored() {
        let mut pins = vec![pin()];
        let raw = aux_stream(&[(7, encode_unicode_param_block("|NAME=GHOST"))]);
        apply_pin_wide_text(&mut pins, &raw, &mut Budget::default()).expect("within budget");
        assert_eq!(pins[0].name, "A", "the one real pin stays untouched");
    }
}
