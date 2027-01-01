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

use super::primitives::{Pin, PinFrac, PinTextSettings};
use super::storage;
use crate::altium::bytes::{read_i32_le, read_u32_le};
use crate::altium::error::AltiumResult;
use crate::altium::inflate::Budget;

/// Upper bound on a single decompressed entry, guarding against a hostile or
/// corrupt stream. The payloads are tiny (12 bytes, or a short parameter
/// block), so 64 KiB is generous.
const MAX_ENTRY_DECOMPRESSED: usize = 64 * 1024;

/// Altium writes at most 254 characters of a pin string into the binary
/// record and the whole text into `PinWideText` (`SCHLIB-FORMAT.md` §7.3).
pub(super) const MAX_PIN_STRING_CHARS: usize = 254;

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

// ======================= the modelled side streams =========================

/// One pin side stream this crate models (`SCHLIB-FORMAT.md` §8): how a
/// pin's fields become its entry, and how an entry sets them.
pub(super) struct SideStream {
    /// The stream's name, also its header's `HEADER` value (§3.4).
    pub(super) name: &'static str,
    /// The keys of a managed-text payload (§3.5) the pin's fields hold,
    /// upper case; empty for a binary payload (`PinFrac`, `PinTextData`).
    keys: &'static [&'static str],
    /// The pin's entry, `None` when its fields are at their defaults.
    encode: fn(&Pin) -> Option<Vec<u8>>,
    /// Sets the pin's fields of this stream from an entry. Every field the
    /// stream models is set, to its default when the entry lacks it.
    apply: fn(&mut Pin, &[u8]),
    /// Whether an entry the fields do not reproduce byte for byte is kept in
    /// [`Pin::side_entries`] so it can go back as stored. Off for `PinFrac`
    /// (Altium itself rewrites a short or long payload as 12 bytes, §8.2) and
    /// `PinFunctionData` (whose pairs [`Pin::function_params`] keep).
    keep_raw: bool,
}

/// The modelled pin side streams, in the order Altium creates them in a
/// component's storage (`SCHLIB-FORMAT.md` §2.2).
pub(super) const SIDE_STREAMS: [SideStream; 8] = [
    SideStream {
        name: "PinFrac",
        keys: &[],
        encode: frac_entry,
        apply: apply_frac_entry,
        keep_raw: false,
    },
    SideStream {
        name: "PinSymbolLineWidth",
        keys: &["SYMBOL_LINEWIDTH"],
        encode: line_width_entry,
        apply: apply_line_width_entry,
        keep_raw: true,
    },
    SideStream {
        name: "PinPackageLength",
        keys: &["PINPACKAGELENGTH"],
        encode: package_length_entry,
        apply: apply_package_length_entry,
        keep_raw: true,
    },
    SideStream {
        name: "PinTextData",
        keys: &[],
        encode: text_data_entry,
        apply: apply_text_data_entry,
        keep_raw: true,
    },
    SideStream {
        name: "PinWideText",
        keys: &["NAME", "DESIG", "DESCRIPTION", "SWAPIDPART"],
        encode: wide_text_entry,
        apply: apply_wide_text_entry,
        keep_raw: true,
    },
    SideStream {
        name: "PinFunctionData",
        keys: &[],
        encode: function_entry,
        apply: apply_function_entry,
        keep_raw: false,
    },
    SideStream {
        name: "PinMiscData",
        keys: &["PAIRSWAPID"],
        encode: misc_entry,
        apply: apply_misc_entry,
        keep_raw: true,
    },
    SideStream {
        name: "PinVerticalMarginData",
        keys: &["PINDESIGNATORVERTICALMARGIN", "PINNAMEVERTICALMARGIN"],
        encode: vertical_margin_entry,
        apply: apply_vertical_margin_entry,
        keep_raw: true,
    },
];

/// The modelled stream named `name`.
pub(super) fn side_stream(name: &str) -> Option<&'static SideStream> {
    SIDE_STREAMS.iter().find(|s| s.name == name)
}

/// The pairs of a managed-text payload (`SCHLIB-FORMAT.md` §3.5), in order;
/// `None` when the payload is not managed text.
fn text_pairs(payload: &[u8]) -> Option<Vec<(String, String)>> {
    let text = decode_unicode_param_block(payload)?;
    Some(
        text.split('|')
            .filter(|part| !part.is_empty())
            .map(|part| {
                part.split_once('=').map_or_else(
                    || (part.to_string(), String::new()),
                    |(k, v)| (k.to_string(), v.to_string()),
                )
            })
            .collect(),
    )
}

/// A managed-text payload holding `pairs`, or `None` for no pair.
fn text_payload(pairs: &[(String, String)]) -> Option<Vec<u8>> {
    use std::fmt::Write as _;
    if pairs.is_empty() {
        return None;
    }
    let text = pairs.iter().fold(String::new(), |mut text, (k, v)| {
        let _ = write!(text, "|{k}={v}");
        text
    });
    Some(encode_unicode_param_block(&text))
}

/// The value of `key` (matched case-insensitively) among `pairs`.
fn pair<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

impl SideStream {
    /// The pairs of a managed-text entry this stream models, normalised for
    /// comparison: keys upper case (`DESC`, a spelling some files use for the
    /// description, as `DESCRIPTION`), sorted.
    fn modelled(&self, pairs: &[(String, String)]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| {
                let key = k.to_ascii_uppercase();
                let key = if self.name == "PinWideText" && key == "DESC" {
                    "DESCRIPTION".to_string()
                } else {
                    key
                };
                (key, v.clone())
            })
            .filter(|(k, _)| self.keys.contains(&k.as_str()))
            .collect();
        out.sort();
        out
    }

    /// The entry `pin` stores in this stream: the one kept as stored while it
    /// still holds what the pin's fields do, else the fields' own entry
    /// (managed text keeping the stored entry's other keys after it).
    fn entry(&self, pin: &Pin) -> Option<Vec<u8>> {
        let canonical = (self.encode)(pin);
        let Some((_, raw)) = pin.side_entries.iter().find(|(n, _)| n == self.name) else {
            return canonical;
        };
        if self.keys.is_empty() {
            // A binary payload: kept while it decodes to the pin's fields.
            let mut probe = pin.clone();
            (self.apply)(&mut probe, raw);
            return if probe == *pin {
                Some(raw.clone())
            } else {
                canonical
            };
        }
        let raw_pairs = text_pairs(raw).unwrap_or_default();
        let canonical_pairs = canonical
            .as_deref()
            .and_then(text_pairs)
            .unwrap_or_default();
        if self.modelled(&raw_pairs) == self.modelled(&canonical_pairs) {
            return Some(raw.clone());
        }
        let mut pairs = canonical_pairs;
        pairs.extend(raw_pairs.into_iter().filter(|(k, _)| {
            let key = k.to_ascii_uppercase();
            !self.keys.contains(&key.as_str()) && (self.name != "PinWideText" || key != "DESC")
        }));
        text_payload(&pairs)
    }

    /// Applies one stored entry to `pin`, keeping it in
    /// [`Pin::side_entries`] when the pin's fields do not reproduce it.
    fn read_entry(&self, pin: &mut Pin, payload: &[u8]) {
        (self.apply)(pin, payload);
        if self.keep_raw && (self.encode)(pin).as_deref() != Some(payload) {
            pin.side_entries.retain(|(n, _)| n != self.name);
            pin.side_entries
                .push((self.name.to_string(), payload.to_vec()));
        }
    }
}

/// Encodes one side stream for `pins`, or `None` when no pin has an entry
/// (Altium then writes no stream, `SCHLIB-FORMAT.md` §8). `weight_key` is the
/// header's `Weight` key in the library's key case (§8.1).
fn encode_stream(
    stream: &SideStream,
    pins: &[Pin],
    weight_key: &str,
) -> AltiumResult<Option<Vec<u8>>> {
    let entries: Vec<(usize, Vec<u8>)> = pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| stream.entry(p).map(|payload| (i, payload)))
        .collect();
    write_stream(stream.name, &entries, weight_key)
}

/// A side stream holding `entries` (pin index, payload) in ascending index
/// order (§3.4), or `None` for none.
fn write_stream(
    name: &str,
    entries: &[(usize, Vec<u8>)],
    weight_key: &str,
) -> AltiumResult<Option<Vec<u8>>> {
    if entries.is_empty() {
        return Ok(None);
    }
    let mut out = storage::start_stream_with(name, entries.len(), weight_key);
    for (index, payload) in entries {
        storage::write_entry(&mut out, &index.to_string(), payload)?;
    }
    Ok(Some(out))
}

/// Every pin side stream of a component, in the order they are written:
/// the modelled ones (`SCHLIB-FORMAT.md` §2.2 order), then the streams only
/// [`Pin::side_entries`] carry, in the order they first appear. Each entry
/// is keyed by the pin's current index, so a pin inserted or deleted takes
/// its side data with it (§14.5).
///
/// # Errors
///
/// When an entry cannot be framed, or a stream only [`Pin::side_entries`]
/// carries has a name the component's storage cannot hold beside its other
/// streams ([`check_stream_name`]).
pub(super) fn encode_side_streams(
    pins: &[Pin],
    weight_key: &str,
) -> AltiumResult<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    for stream in &SIDE_STREAMS {
        if let Some(bytes) = encode_stream(stream, pins, weight_key)? {
            out.push((stream.name.to_string(), bytes));
        }
    }
    let mut unknown: Vec<&str> = Vec::new();
    for (name, _) in pins.iter().flat_map(|p| &p.side_entries) {
        if side_stream(name).is_none() && !unknown.contains(&name.as_str()) {
            let taken = std::iter::once(DATA_STREAM)
                .chain(out.iter().map(|(n, _)| n.as_str()))
                .chain(unknown.iter().copied());
            check_stream_name(name, taken)?;
            unknown.push(name);
        }
    }
    for name in unknown {
        let entries: Vec<(usize, Vec<u8>)> = pins
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                p.side_entries
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, payload)| (i, payload.clone()))
            })
            .collect();
        if let Some(bytes) = write_stream(name, &entries, weight_key)? {
            out.push((name.to_string(), bytes));
        }
    }
    Ok(out)
}

/// The component's records stream (`SCHLIB-FORMAT.md` §2.2).
pub(super) const DATA_STREAM: &str = "Data";

/// Refuses `name` for a stream of a component's storage when the storage
/// cannot hold it beside the streams `taken` names: entry names are at most
/// 31 UTF-16 code units and are compared case-insensitively
/// (`SCHLIB-FORMAT.md` §2.3), so a name equal to one of `taken` but for case
/// would overwrite that stream; and a `/` or `\` would make it a path, not a
/// name beside the component's other streams.
///
/// # Errors
///
/// `InvalidParameter` naming the stream and the reason.
pub(super) fn check_stream_name<'a>(
    name: &str,
    mut taken: impl Iterator<Item = &'a str>,
) -> AltiumResult<()> {
    let refuse = |reason: String| {
        Err(crate::altium::error::AltiumError::InvalidParameter {
            name: "pin.side_entries".to_string(),
            message: format!("Pin side stream '{name}' {reason} (SCHLIB-FORMAT.md §2.3)"),
        })
    };
    if name.is_empty() || name.encode_utf16().count() > 31 {
        return refuse("must have 1 to 31 UTF-16 code units".to_string());
    }
    if let Some(c) = name.chars().find(|c| matches!(c, '/' | '\\')) {
        return refuse(format!("contains '{c}', a path separator"));
    }
    if let Some(other) = taken.find(|other| other.eq_ignore_ascii_case(name)) {
        return refuse(format!(
            "collides with the component's stream '{other}' (names compare case-insensitively)"
        ));
    }
    Ok(())
}

/// Applies a stored modelled side stream to the pins it addresses.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn apply_side_stream(
    stream: &SideStream,
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    for_each_entry(skipped_pins, raw, budget, |idx, payload| {
        if let Some(pin) = pins.get_mut(idx) {
            stream.read_entry(pin, payload);
        }
    })
}

/// Reads a stream of the component's storage this crate does not model as a
/// pin side stream: in the framing of `SCHLIB-FORMAT.md` §3.4, its header's
/// `HEADER` its own name, every entry well formed and naming a pin. Each
/// entry then travels with its pin ([`Pin::side_entries`]) and is
/// renumbered with it (§14.5). Returns `false`, changing nothing, for a
/// stream of any other form, which the caller carries whole.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn adopt_unknown_side_stream(
    name: &str,
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<bool> {
    let Some((header, _)) = crate::altium::framing::read_block(raw, 0) else {
        return Ok(false);
    };
    let header = crate::altium::decode_windows1252(header);
    let header = header.trim_end_matches('\0');
    let named_so = header.split('|').any(|field| {
        field
            .split_once('=')
            .is_some_and(|(k, v)| k.eq_ignore_ascii_case("HEADER") && v == name)
    });
    if !named_so {
        return Ok(false);
    }
    let total = pins.len() + skipped_pins.len();
    let mut entries: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut well_formed = true;
    let skipped =
        storage::for_each_entry(raw, MAX_ENTRY_DECOMPRESSED, budget, |_, key, payload, _| {
            match key.parse::<usize>() {
                Ok(ordinal) if ordinal < total && key == ordinal.to_string() => {
                    if let Err(before) = skipped_pins.binary_search(&ordinal) {
                        entries.push((ordinal - before, payload.to_vec()));
                    }
                }
                _ => well_formed = false,
            }
        })?;
    if skipped.is_some() || !well_formed {
        return Ok(false);
    }
    for (idx, payload) in entries {
        if let Some(pin) = pins.get_mut(idx) {
            pin.side_entries.retain(|(n, _)| n != name);
            pin.side_entries.push((name.to_string(), payload));
        }
    }
    Ok(true)
}

// ---- PinFrac (§8.2) ----

fn frac_entry(pin: &Pin) -> Option<Vec<u8>> {
    let frac = pin.frac.filter(|f| !f.is_zero())?;
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&frac.x.to_le_bytes());
    payload.extend_from_slice(&frac.y.to_le_bytes());
    payload.extend_from_slice(&frac.length.to_le_bytes());
    Some(payload)
}

/// `SCHLIB-FORMAT.md` §8.2: 12 bytes; Altium also reads an 8-byte payload
/// (the length fraction reads as 0) and a longer one by its first 12 bytes.
/// A payload shorter than 8 bytes holds no position and is not applied.
fn apply_frac_entry(pin: &mut Pin, payload: &[u8]) {
    let (Some(x), Some(y)) = (read_i32_le(payload, 0), read_i32_le(payload, 4)) else {
        return;
    };
    let length = read_i32_le(payload, 8).unwrap_or(0);
    let frac = PinFrac { x, y, length };
    pin.frac = if frac.is_zero() { None } else { Some(frac) };
}

// ---- PinSymbolLineWidth (§8.3) ----

fn line_width_entry(pin: &Pin) -> Option<Vec<u8>> {
    (pin.symbol_line_width != 0).then(|| {
        encode_unicode_param_block(&format!("|SYMBOL_LINEWIDTH={}", pin.symbol_line_width))
    })
}

fn apply_line_width_entry(pin: &mut Pin, payload: &[u8]) {
    let Some(pairs) = text_pairs(payload) else {
        return;
    };
    if let Some(width) = pair(&pairs, "SYMBOL_LINEWIDTH").and_then(|s| s.trim().parse::<i32>().ok())
    {
        pin.symbol_line_width = width;
    }
}

// ---- PinPackageLength (§8.4) ----

fn package_length_entry(pin: &Pin) -> Option<Vec<u8>> {
    (pin.package_length != 0)
        .then(|| encode_unicode_param_block(&format!("|PINPACKAGELENGTH={}", pin.package_length)))
}

fn apply_package_length_entry(pin: &mut Pin, payload: &[u8]) {
    let Some(pairs) = text_pairs(payload) else {
        return;
    };
    pin.package_length = pair(&pairs, "PINPACKAGELENGTH")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
}

// ---- PinTextData (§8.5) ----

/// One block of a `PinTextData` entry: `u8` bit field, then the margin
/// (`i32`) with bit `0x01` and the font id (`u16`) and colour (`u32`) with
/// bit `0x10`.
fn push_text_block(out: &mut Vec<u8>, block: &PinTextSettings) {
    out.push(block.conglomerate);
    if block.conglomerate & 0x01 != 0 {
        out.extend_from_slice(&block.margin.to_le_bytes());
    }
    if block.conglomerate & 0x10 != 0 {
        out.extend_from_slice(&block.font_id.to_le_bytes());
        out.extend_from_slice(&block.color.to_le_bytes());
    }
}

fn text_data_entry(pin: &Pin) -> Option<Vec<u8>> {
    if pin.name_text.block_is_default() && pin.designator_text.block_is_default() {
        return None;
    }
    let mut out = Vec::with_capacity(22);
    push_text_block(&mut out, &pin.name_text);
    push_text_block(&mut out, &pin.designator_text);
    Some(out)
}

/// Reads one block at `offset`, a field the payload ends inside reading its
/// missing bytes as 0 (Altium loads a payload short of its layout so, §8.5).
fn read_text_block(payload: &[u8], offset: &mut usize, into: &mut PinTextSettings) {
    let byte = |at: usize| payload.get(at).copied().unwrap_or(0);
    let mut take = |n: usize| {
        let mut value = [0u8; 4];
        for (i, slot) in value.iter_mut().enumerate().take(n) {
            *slot = byte(*offset + i);
        }
        *offset += n;
        value
    };
    into.conglomerate = take(1)[0];
    into.margin = if into.conglomerate & 0x01 != 0 {
        i32::from_le_bytes(take(4))
    } else {
        0
    };
    if into.conglomerate & 0x10 != 0 {
        let font = take(2);
        into.font_id = u16::from_le_bytes([font[0], font[1]]);
        into.color = u32::from_le_bytes(take(4));
    } else {
        into.font_id = 0;
        into.color = 0;
    }
}

fn apply_text_data_entry(pin: &mut Pin, payload: &[u8]) {
    let mut offset = 0;
    read_text_block(payload, &mut offset, &mut pin.name_text);
    read_text_block(payload, &mut offset, &mut pin.designator_text);
}

// ---- PinWideText (§8.6) ----

/// Whether a pin string needs its wide form: it leaves ASCII (the record
/// narrows it through the ANSI code page), or it has `from` characters or
/// more — 254 for the name and designator, for which Altium writes an entry
/// from 254 characters on, else 255, the first the record cannot hold
/// (§7.3, §8.6).
pub(super) fn needs_wide(value: &str, from: usize) -> bool {
    !value.is_ascii() || value.chars().count() >= from
}

/// In `SWAPIDPART` a pipe becomes `Ž` and a literal `Ž` doubles
/// (`SCHLIB-FORMAT.md` §8.6, `SCHDOC-FORMAT.md` §4.7).
pub(super) fn escape_swap_id_part(value: &str) -> String {
    value.replace('Ž', "ŽŽ").replace('|', "Ž")
}

/// The pin's `PinWideText` entry (`SCHLIB-FORMAT.md` §8.6): the full text of
/// each string the binary record cannot hold faithfully — longer than 254
/// characters, or outside ASCII — under `NAME`, `DESIG`, `DESCRIPTION` and
/// `SWAPIDPART`.
///
/// A name a script authored goes back widened through its code page, as
/// Altium stored it (`Pin::name_code_page`).
fn wide_text_entry(p: &Pin) -> Option<Vec<u8>> {
    let mut block = String::new();
    for (key, value) in [("|NAME=", &p.name), ("|DESIG=", &p.designator)] {
        if needs_wide(value, MAX_PIN_STRING_CHARS) {
            block.push_str(key);
            match p.name_code_page {
                Some(page) if !value.is_ascii() => {
                    block.push_str(&crate::altium::widen_through(value, page));
                }
                _ => block.push_str(value),
            }
        }
    }
    for (key, value) in [
        ("|DESCRIPTION=", &p.description),
        ("|SWAPIDPART=", &p.part_and_sequence),
    ] {
        if needs_wide(value, MAX_PIN_STRING_CHARS + 1) {
            block.push_str(key);
            if key == "|SWAPIDPART=" {
                block.push_str(&escape_swap_id_part(value));
            } else {
                block.push_str(value);
            }
        }
    }
    (!block.is_empty()).then(|| encode_unicode_param_block(&block))
}

/// Applies a `PinWideText` entry to `pin`.
///
/// The stream's value is the name: the binary record holds only its narrowing
/// through the authoring machine's code page — `?`s for what the page cannot
/// hold, its first 254 characters for a longer one (§7.3), and bytes this
/// crate would read as Windows-1252 even where they were Windows-1250 (`Čas`
/// as `Èas`). A wide value that is itself the ANSI-widened form of UTF-8
/// bytes (a script's name, as in the golden) is folded back to the real name,
/// and where the record held those UTF-8 bytes the page is kept so a rewrite
/// stores the name the same way. The description is read from `DESCRIPTION`
/// (§8.6) or `DESC`, the swap id from `SWAPIDPART`.
fn apply_wide_text_entry(pin: &mut Pin, payload: &[u8]) {
    let Some(pairs) = text_pairs(payload) else {
        return;
    };
    let get = |key: &str| pair(&pairs, key).filter(|v| !v.is_empty());
    // The description's wide form, where the binary record narrowed it.
    if let Some(desc) = get("DESCRIPTION").or_else(|| get("DESC")) {
        pin.description = desc.to_string();
    }
    if let Some(swap) = get("SWAPIDPART") {
        // `Ž` here is the pipe stand-in (§8.6: `SWAPIDPART=Ž&Ž` for `|&|`),
        // `ŽŽ` a real `Ž` (`SCHDOC-FORMAT.md` §4.7).
        pin.part_and_sequence = crate::altium::unescape_pipe_stand_in(swap);
    }
    // A single identifier can fit more than one page. Require one page
    // to reproduce every non-ASCII wide value before treating this as a
    // script pin. The page only decides `name_code_page`: each wide value
    // is applied on its own below, so a long ASCII designator beside a
    // scripted name still comes back whole (§7.3).
    let fields = [("NAME", &pin.name), ("DESIG", &pin.designator)];
    let page = fields
        .iter()
        .any(|(key, _)| get(key).is_some_and(|v| !v.is_ascii()))
        .then(|| {
            crate::altium::WIDENING_PAGES.into_iter().find(|&page| {
                fields.iter().all(|(key, value)| {
                    get(key).is_none_or(|wide| {
                        wide.is_ascii() || crate::altium::widen_through(value, page) == wide
                    })
                })
            })
        })
        .flatten();
    if page.is_some() {
        pin.name_code_page = page;
    }
    for (key, field) in [("NAME", &mut pin.name), ("DESIG", &mut pin.designator)] {
        let Some(wide) = get(key) else { continue };
        // The record already holds the real value a script stored, which
        // the wide form is the widening of.
        let scripted = page.is_some_and(|page| {
            !wide.is_ascii() && crate::altium::widen_through(field, page) == wide
        });
        if !scripted {
            *field = crate::altium::fold_ansi_widened(wide).unwrap_or_else(|| wide.to_string());
        }
    }
}

// ---- PinFunctionData (§8.7) ----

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
    let value = |key: &str| pair(pairs, key).map(str::to_string);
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

fn function_entry(pin: &Pin) -> Option<Vec<u8>> {
    pin_function_pairs(pin).and_then(|pairs| text_payload(&pairs))
}

/// Applies a `PinFunctionData` entry: each pair as read, and the functions
/// they define. The count is held to the fields the entry carries, so a
/// crafted one cannot drive the walk.
fn apply_function_entry(pin: &mut Pin, payload: &[u8]) {
    let Some(text) = decode_unicode_param_block(payload) else {
        return;
    };
    // Every pair verbatim, in stored order.
    let pairs: Vec<(String, String)> = text
        .split('|')
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    pin.functions = function_list(&pairs, DEFINED);
    pin.selected_functions = function_list(&pairs, SELECTED);
    pin.function_params = pairs;
}

// ---- PinMiscData (§8.8) ----

fn misc_entry(pin: &Pin) -> Option<Vec<u8>> {
    (!pin.pair_swap_id.is_empty())
        .then(|| encode_unicode_param_block(&format!("|PAIRSWAPID={}", pin.pair_swap_id)))
}

fn apply_misc_entry(pin: &mut Pin, payload: &[u8]) {
    let Some(pairs) = text_pairs(payload) else {
        return;
    };
    pin.pair_swap_id = pair(&pairs, "PAIRSWAPID").unwrap_or_default().to_string();
}

// ---- PinVerticalMarginData (§8.9) ----

fn vertical_margin_entry(pin: &Pin) -> Option<Vec<u8>> {
    use std::fmt::Write as _;
    let mut text = String::new();
    if let Some(margin) = pin.designator_text.vertical_margin {
        let _ = write!(text, "|PINDESIGNATORVERTICALMARGIN={margin}");
    }
    if let Some(margin) = pin.name_text.vertical_margin {
        let _ = write!(text, "|PINNAMEVERTICALMARGIN={margin}");
    }
    (!text.is_empty()).then(|| encode_unicode_param_block(&text))
}

fn apply_vertical_margin_entry(pin: &mut Pin, payload: &[u8]) {
    let Some(pairs) = text_pairs(payload) else {
        return;
    };
    let margin = |key: &str| pair(&pairs, key).and_then(|v| v.trim().parse::<i64>().ok());
    pin.designator_text.vertical_margin = margin("PINDESIGNATORVERTICALMARGIN");
    pin.name_text.vertical_margin = margin("PINNAMEVERTICALMARGIN");
}

// ============== slice-level forms of the streams (and their tests) ==========

/// Encodes the `PinFrac` stream for `pins`, or `None` when every pin is
/// on-grid (no fractional parts) — in which case Altium writes no stream.
///
/// # Errors
///
/// Returns an error if an entry's compressed payload exceeds the 24-bit block
/// size (never in practice — each payload is 12 bytes).
#[cfg(test)]
pub(super) fn encode_pin_frac(pins: &[Pin]) -> AltiumResult<Option<Vec<u8>>> {
    encode_stream(&SIDE_STREAMS[0], pins, "Weight")
}

/// Encodes the `PinSymbolLineWidth` stream for `pins`, or `None` when every
/// pin has the default (zero) width — matching Altium's omit-when-default.
///
/// # Errors
///
/// When an entry cannot be framed.
#[cfg(test)]
pub(super) fn encode_pin_symbol_line_widths(pins: &[Pin]) -> AltiumResult<Option<Vec<u8>>> {
    encode_stream(&SIDE_STREAMS[1], pins, "Weight")
}

/// Encodes the `PinWideText` stream for `pins` ([`wide_text_entry`]).
///
/// # Errors
///
/// When an entry cannot be framed.
#[cfg(test)]
pub(super) fn encode_pin_wide_text(pins: &[Pin]) -> AltiumResult<Option<Vec<u8>>> {
    encode_stream(&SIDE_STREAMS[4], pins, "Weight")
}

/// Encodes the `PinFunctionData` stream for `pins`, or `None` when no pin has
/// an entry — in which case Altium writes no stream.
///
/// # Errors
///
/// When an entry cannot be framed.
#[cfg(test)]
pub(super) fn encode_pin_functions(pins: &[Pin]) -> AltiumResult<Option<Vec<u8>>> {
    encode_stream(&SIDE_STREAMS[5], pins, "Weight")
}

/// Applies a parsed `PinWideText` stream onto `pins`, keyed by pin ordinal.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
pub(super) fn apply_pin_wide_text(
    pins: &mut [Pin],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<()> {
    apply_side_stream(&SIDE_STREAMS[4], pins, &[], raw, budget).map(|_| ())
}

/// Applies a parsed `PinFunctionData` stream onto `pins`.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
#[cfg(test)]
pub(super) fn apply_pin_functions(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    apply_side_stream(&SIDE_STREAMS[5], pins, skipped_pins, raw, budget)
}

/// Applies a parsed `PinFrac` stream onto `pins`, keyed by pin ordinal.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
#[cfg(test)]
pub(super) fn apply_pin_frac(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    apply_side_stream(&SIDE_STREAMS[0], pins, skipped_pins, raw, budget)
}

/// Applies a parsed `PinSymbolLineWidth` stream onto `pins`.
///
/// # Errors
///
/// When the entries inflate past what the read's `budget` allows.
#[cfg(test)]
pub(super) fn apply_pin_symbol_line_widths(
    pins: &mut [Pin],
    skipped_pins: &[usize],
    raw: &[u8],
    budget: &mut Budget,
) -> AltiumResult<storage::SkippedEntry> {
    apply_side_stream(&SIDE_STREAMS[1], pins, skipped_pins, raw, budget)
}

/// Encodes a Unicode (UTF-16LE) parameter block: `[u32 LE byte_len][utf16le]`
/// (`SCHLIB-FORMAT.md` §3.5, managed text).
fn encode_unicode_param_block(text: &str) -> Vec<u8> {
    let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = Vec::with_capacity(4 + utf16.len());
    #[allow(clippy::cast_possible_truncation)] // bounded by MAX_ENTRY_DECOMPRESSED in practice
    out.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
    out.extend_from_slice(&utf16);
    out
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
        // `SCHLIB-FORMAT.md` §8.6: the key is `DESCRIPTION`.
        let mut wide = pin();
        wide.description = "I\u{b2}C clock, 1-\u{b5}F".to_string();
        let stream = encode_pin_wide_text(std::slice::from_ref(&wide))
            .expect("encode")
            .expect("a DESCRIPTION entry");
        assert_eq!(
            wide_text_entry(&wide).and_then(|p| decode_unicode_param_block(&p)),
            Some(format!("|DESCRIPTION={}", wide.description))
        );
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
    fn a_frac_entry_reads_as_altium_reads_it() {
        // `SCHLIB-FORMAT.md` §8.2: an 8-byte payload reads with
        // `Length_Frac` = 0, a 16-byte one by its first 12 bytes; a payload
        // too short for X and Y holds no position.
        let words = |w: &[i32]| w.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        for (payload, expected) in [
            (words(&[7]), None),
            (
                words(&[7, 8]),
                Some(PinFrac {
                    x: 7,
                    y: 8,
                    length: 0,
                }),
            ),
            (
                words(&[7, 8, 9, 10]),
                Some(PinFrac {
                    x: 7,
                    y: 8,
                    length: 9,
                }),
            ),
        ] {
            let mut pins = vec![pin()];
            apply_pin_frac(
                &mut pins,
                &[],
                &aux_stream(&[(0, payload.clone())]),
                &mut Budget::default(),
            )
            .expect("within budget");
            assert_eq!(pins[0].frac, expected, "{payload:?}");
        }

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

    // ==================== the §8.4, §8.5, §8.8, §8.9 streams =================

    /// Applies one modelled stream's single entry for pin 0.
    fn read_one(stream: &str, payload: &[u8]) -> Pin {
        let mut pins = vec![pin()];
        let raw = aux_stream(&[(0, payload.to_vec())]);
        apply_side_stream(
            side_stream(stream).expect("modelled"),
            &mut pins,
            &[],
            &raw,
            &mut Budget::default(),
        )
        .expect("within budget");
        pins.remove(0)
    }

    #[test]
    fn pin_text_data_decodes_the_spec_example() {
        // `SCHLIB-FORMAT.md` §8.5: `17 20A10700 0400 FF000000 | 01 E0930400`.
        let payload = [
            0x17, 0x20, 0xA1, 0x07, 0x00, 0x04, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x01, 0xE0, 0x93,
            0x04, 0x00,
        ];
        let read = read_one("PinTextData", &payload);
        assert_eq!(read.name_text.conglomerate, 0x17);
        assert_eq!(read.name_text.margin, 500_000);
        assert_eq!(read.name_text.font_id, 4);
        assert_eq!(read.name_text.color, 0x0000_00FF);
        assert_eq!(read.designator_text.conglomerate, 0x01);
        assert_eq!(read.designator_text.margin, 300_000);
        assert_eq!(
            (read.designator_text.font_id, read.designator_text.color),
            (0, 0)
        );
        // The fields reproduce the entry, so nothing is kept raw.
        assert!(read.side_entries.is_empty());
        assert_eq!(text_data_entry(&read).as_deref(), Some(&payload[..]));
    }

    #[test]
    fn a_short_pin_text_data_entry_reads_its_missing_bytes_as_zero() {
        // §8.5: a payload 2 bytes short loads with the missing bytes 0, and
        // the save writes the full block.
        let payload = [
            0x17, 0x20, 0xA1, 0x07, 0x00, 0x04, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x01, 0xE0, 0x93,
        ];
        let read = read_one("PinTextData", &payload);
        assert_eq!(read.designator_text.margin, 37_856);
        // Kept as stored while the fields are unchanged...
        let stream = side_stream("PinTextData").unwrap();
        assert_eq!(stream.entry(&read).as_deref(), Some(&payload[..]));
        // ...and written whole once they are edited.
        let mut edited = read;
        edited.designator_text.margin = 300_000;
        assert_eq!(stream.entry(&edited).map(|e| e.len()), Some(16));
    }

    #[test]
    fn package_length_pair_swap_id_and_vertical_margins_decode() {
        let text = |t: &str| encode_unicode_param_block(t);
        // §8.4: 100 mil is 1000000.
        let read = read_one("PinPackageLength", &text("|PINPACKAGELENGTH=1000000"));
        assert_eq!(read.package_length, 1_000_000);
        assert!(read.side_entries.is_empty());
        // §8.8.
        let read = read_one("PinMiscData", &text("|PAIRSWAPID=PR1"));
        assert_eq!(read.pair_swap_id, "PR1");
        assert!(read.side_entries.is_empty());
        // §8.9.
        let read = read_one(
            "PinVerticalMarginData",
            &text("|PINDESIGNATORVERTICALMARGIN=0|PINNAMEVERTICALMARGIN=0"),
        );
        assert_eq!(read.designator_text.vertical_margin, Some(0));
        assert_eq!(read.name_text.vertical_margin, Some(0));
        assert!(read.side_entries.is_empty());
    }

    #[test]
    fn a_managed_text_entry_keeps_the_keys_it_does_not_model() {
        let stored = encode_unicode_param_block("|PAIRSWAPID=PR1|FUTURE=7");
        let read = read_one("PinMiscData", &stored);
        assert_eq!(read.pair_swap_id, "PR1");
        let stream = side_stream("PinMiscData").unwrap();
        assert_eq!(stream.entry(&read), Some(stored));
        let mut edited = read;
        edited.pair_swap_id = "PR2".to_string();
        let rebuilt = stream
            .entry(&edited)
            .and_then(|e| decode_unicode_param_block(&e));
        assert_eq!(rebuilt.as_deref(), Some("|PAIRSWAPID=PR2|FUTURE=7"));
    }

    #[test]
    fn wide_text_reads_description_desc_and_swap_id_part() {
        // §8.6: `DESCRIPTION` and `SWAPIDPART`; `DESC` is read too.
        let read = read_one(
            "PinWideText",
            &encode_unicode_param_block("|DESCRIPTION=\u{4e2d}\u{6587}|SWAPIDPART=\u{17d}&\u{17d}"),
        );
        assert_eq!(read.description, "\u{4e2d}\u{6587}");
        assert_eq!(read.part_and_sequence, "|&|");
        let read = read_one("PinWideText", &encode_unicode_param_block("|DESC=\u{4e2d}"));
        assert_eq!(read.description, "\u{4e2d}");
        // A stored `DESC` entry goes back as stored while it holds the text.
        let stream = side_stream("PinWideText").unwrap();
        assert_eq!(
            stream.entry(&read),
            Some(encode_unicode_param_block("|DESC=\u{4e2d}"))
        );
    }

    #[test]
    fn a_long_ascii_name_gets_a_wide_entry() {
        // §8.6: an entry whenever a name or designator has 254 or more
        // characters.
        let mut long = pin();
        long.name = "N".repeat(254);
        let entry = wide_text_entry(&long).and_then(|e| decode_unicode_param_block(&e));
        assert_eq!(entry, Some(format!("|NAME={}", long.name)));
        long.name = "N".repeat(253);
        assert!(wide_text_entry(&long).is_none());
    }

    #[test]
    fn side_data_follows_its_pin_when_pins_are_removed() {
        // §14.5: renumber pin indices of side streams on insert or delete.
        let mut pins: Vec<Pin> = (0..3).map(|_| pin()).collect();
        pins[2].package_length = 1_000_000;
        pins[2].name_text.conglomerate = 0x01;
        pins[2].name_text.margin = 500_000;
        pins[2]
            .side_entries
            .push(("PinFutureData".to_string(), b"future".to_vec()));
        pins.remove(0);
        let streams = encode_side_streams(&pins, "Weight").expect("encode");
        let names: Vec<&str> = streams.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["PinPackageLength", "PinTextData", "PinFutureData"]);
        for (name, raw) in &streams {
            let mut keys = Vec::new();
            storage::for_each_entry(
                raw,
                MAX_ENTRY_DECOMPRESSED,
                &mut Budget::default(),
                |_, k, _, _| {
                    keys.push(k.to_string());
                },
            )
            .expect("within budget");
            assert_eq!(keys, ["1"], "{name}");
        }
    }

    #[test]
    fn an_unknown_pin_stream_in_the_side_framing_is_adopted_per_pin() {
        let mut pins = vec![pin(), pin()];
        let mut raw = storage::start_stream("PinFutureData", 1);
        storage::write_entry(&mut raw, "1", b"x").unwrap();
        assert!(adopt_unknown_side_stream(
            "PinFutureData",
            &mut pins,
            &[],
            &raw,
            &mut Budget::default()
        )
        .unwrap());
        assert_eq!(
            pins[1].side_entries,
            [("PinFutureData".to_string(), b"x".to_vec())]
        );
        // A stream whose header names another stream, or an entry naming no
        // pin, is left for the caller to carry whole.
        let mut pins = vec![pin()];
        assert!(!adopt_unknown_side_stream(
            "PinOther",
            &mut pins,
            &[],
            &raw,
            &mut Budget::default()
        )
        .unwrap());
        assert!(!adopt_unknown_side_stream(
            "PinFutureData",
            &mut pins,
            &[],
            &raw,
            &mut Budget::default()
        )
        .unwrap());
        assert!(pins[0].side_entries.is_empty());
    }

    #[test]
    fn the_weight_key_follows_the_library_key_case() {
        // §8.1: `WEIGHT` in E0 and E1 files.
        let mut wide = pin();
        wide.package_length = 5;
        let streams = encode_side_streams(&[wide], "WEIGHT").unwrap();
        let header = crate::altium::framing::read_block(&streams[0].1, 0)
            .unwrap()
            .0;
        assert!(header.starts_with(b"|HEADER=PinPackageLength|WEIGHT=1"));
    }
}
