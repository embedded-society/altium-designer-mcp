//! Authoring a library's mechanical layer stack and component layer pairs.
//!
//! Reading is the other half: [`super::PcbLib::mechanical_layers`] and
//! [`super::PcbLib::layer_pairs`] report what a library declares, from the
//! `V9_CACHE_LAYER{n}_*` and `MECHPAIR{n}L1/L2` entries of `/Library/Data`.
//! This module writes the same entries, and the numeric `LayerKindMapping`
//! table Altium resolves a layer's Layer Type from.
//!
//! # Why an override rather than a rebuild
//!
//! A library read from a file replays its `/Library/Data` block byte-for-byte
//! (see `LibraryMetadata::library_params`), because a designer's stack — custom
//! names, enabled flags, layer sets, view state — must survive a save. Writing
//! a stack therefore only ever *overrides* the entries the caller asked for,
//! leaving every other entry as it was. A library built in memory has no block
//! of its own and gets the template stack with the same entries overridden.
//!
//! # What a pair needs to show up in Altium
//!
//! Three things, and a pair missing any of them loads as a plain
//! `Mechanical N` with no Layer Type:
//!
//! 1. the `MECHPAIR{n}L1` / `MECHPAIR{n}L2` entries naming the two layers;
//! 2. a `V9_CACHE_LAYER` entry per layer carrying its `NAME`, `MECHKIND` and
//!    `MECHENABLED`;
//! 3. a `LayerKindMapping` entry per Layer Type, or Altium falls back to the
//!    default names and leaves the layers out of the layer-type groups.

use super::layer_kind::{
    encode_layer_kind_mapping, layer_kind_id, numeric_kind_from_mechkind, parse_mechkind_parts,
    resolve_pair_layer,
};
use super::primitives::Layer;
use super::{LayerPair, MechanicalLayer};
use std::collections::BTreeMap;

/// One mechanical layer as the writer emits it: its name, whether it is
/// enabled, and its Layer Type (`MECHKIND` string, empty for a plain layer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MechLayerSpec {
    /// The name the layer shows in Altium's Layers panel.
    pub name: String,
    /// Whether the layer is enabled (`MECHENABLED`).
    pub enabled: bool,
    /// The Layer Type, e.g. `CourtyardTop`; empty for none.
    pub kind: String,
}

impl MechLayerSpec {
    /// The bottom side of a top-side kind (`CourtyardTop` → `CourtyardBottom`).
    ///
    /// A pair's bottom layer carries the mirrored kind, so the two sides show
    /// as one Layer Type with its two halves rather than as two unrelated ones.
    fn bottom_of(kind: &str) -> String {
        parse_mechkind_parts(kind)
            .map(|(parsed, _)| parsed.mechkind_bottom().to_string())
            .unwrap_or_default()
    }
}

/// The complete stack a library must define, keyed by mechanical layer number.
///
/// Precedence, lowest to highest:
///
/// 1. every layer a footprint primitive references (so the primitives render);
/// 2. both sides of every declared pair;
/// 3. an explicit `mechanical_layers` declaration, which wins on name and kind.
///
/// Pair layers are enabled because a pair exists to be used; a referenced layer
/// is enabled for the same reason; a standalone declaration keeps its own flag.
pub fn layer_stack(
    declared: &[MechanicalLayer],
    pairs: &[LayerPair],
    referenced: impl IntoIterator<Item = u8>,
) -> BTreeMap<u8, MechLayerSpec> {
    let mut layers: BTreeMap<u8, MechLayerSpec> = BTreeMap::new();

    for number in referenced {
        layers.entry(number).or_insert_with(|| MechLayerSpec {
            name: default_mech_layer_name(number),
            enabled: true,
            kind: default_mech_layer_kind(&default_mech_layer_name(number)),
        });
        if let Some(spec) = layers.get_mut(&number) {
            spec.enabled = true;
        }
    }

    for pair in pairs {
        let top_kind = if pair.kind.is_empty() {
            default_mech_layer_kind(&format!("Top {}", pair.name))
        } else {
            pair.kind.clone()
        };
        layers.insert(
            pair.top_layer,
            MechLayerSpec {
                name: format!("Top {}", pair.name),
                enabled: true,
                kind: top_kind.clone(),
            },
        );
        layers.insert(
            pair.bottom_layer,
            MechLayerSpec {
                name: format!("Bottom {}", pair.name),
                enabled: true,
                kind: MechLayerSpec::bottom_of(&top_kind),
            },
        );
    }

    for mech in declared {
        let kind = if mech.kind.as_deref().is_none_or(str::is_empty) {
            default_mech_layer_kind(&mech.name)
        } else {
            mech.kind.clone().unwrap_or_default()
        };
        layers.insert(
            mech.number,
            MechLayerSpec {
                name: mech.name.clone(),
                enabled: mech.enabled,
                kind,
            },
        );
    }

    layers
}

/// Rewrites `/Library/Data` so its mechanical layers and pairs match `stack`
/// and `pairs`; every other entry is left exactly as it was.
///
/// `block` is the raw `|KEY=VAL|KEY=VAL` text, without its length prefix or
/// trailing null.
pub fn write_stack_into_params(
    block: &str,
    stack: &BTreeMap<u8, MechLayerSpec>,
    pairs: &[LayerPair],
) -> String {
    let slots = v9_slots(block);
    let slot_of: BTreeMap<u32, u8> = slots
        .iter()
        .map(|(&number, &slot)| (slot, number))
        .collect();
    let mut out = strip_tokens(block, |key| {
        if key.starts_with("MECHPAIR") {
            return true;
        }
        mechanical_field(key).is_some_and(|(slot, field)| {
            matches!(field, "NAME" | "MECHENABLED" | "MECHKIND" | "USEDBYPRIMS")
                && slot_of
                    .get(&slot)
                    .is_some_and(|number| stack.contains_key(number))
        })
    });
    for (number, spec) in stack {
        let Some(&slot) = slots.get(number) else {
            continue;
        };
        set_token(&mut out, &format!("V9_CACHE_LAYER{slot}_NAME"), &spec.name);
        set_token(
            &mut out,
            &format!("V9_CACHE_LAYER{slot}_MECHENABLED"),
            if spec.enabled { "TRUE" } else { "FALSE" },
        );
        set_token(
            &mut out,
            &format!("V9_CACHE_LAYER{slot}_USEDBYPRIMS"),
            if spec.enabled { "TRUE" } else { "FALSE" },
        );
        if spec.kind.is_empty() {
            remove_token(&mut out, &format!("V9_CACHE_LAYER{slot}_MECHKIND"));
        } else {
            set_token(
                &mut out,
                &format!("V9_CACHE_LAYER{slot}_MECHKIND"),
                &spec.kind,
            );
        }
    }

    let resolved: Vec<LayerPair> = pairs
        .iter()
        .map(|pair| {
            let top_declared = stack.get(&pair.top_layer);
            LayerPair {
                name: pair.name.clone(),
                top_layer: pair.top_layer,
                bottom_layer: pair.bottom_layer,
                kind: if pair.kind.is_empty() {
                    top_declared.map_or_else(String::new, |spec| spec.kind.clone())
                } else {
                    pair.kind.clone()
                },
            }
        })
        .collect();
    let pair_tokens = pair_tokens(&resolved);
    if pair_tokens.is_empty() {
        return out;
    }
    // A pair is only registered when its `MECHPAIR` tokens sit inside the
    // `&Mechanical Layers` set record, immediately after `LAYERSET5FLIPBOARD`
    // and before the `RECORD=Board` that follows it; appended anywhere else,
    // Altium loads the library with the pairs unregistered.
    match out.find("|LAYERSET5FLIPBOARD=") {
        Some(at) => {
            let insert = out[at + 1..]
                .find('|')
                .map_or(out.len(), |next| at + 1 + next);
            out.insert_str(insert, &pair_tokens);
        }
        None => out.push_str(&pair_tokens),
    }
    out
}

/// The `MECHPAIR` tokens for `pairs`, each pair in its own slot from 0.
fn pair_tokens(pairs: &[LayerPair]) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    for (slot, pair) in pairs.iter().enumerate() {
        let _ = write!(out, "|MECHPAIR{slot}L1=MECHANICAL{}", pair.top_layer);
        let _ = write!(out, "|MECHPAIR{slot}L2=MECHANICAL{}", pair.bottom_layer);
    }
    out
}

/// The `V9_CACHE_LAYER` slot each mechanical layer number occupies in `block`.
///
/// A slot is just the table's index; the identity is the entry's `LAYERID`
/// (`0x0102_00NN` for Mechanical NN). Physical slots restart above the copper
/// layers (Mechanical NN is `0x0102_0000 | NN`), so the mapping is read rather
/// than computed.
fn v9_slots(block: &str) -> BTreeMap<u8, u32> {
    let mut slots = BTreeMap::new();
    for token in block.split('|') {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        let Some(rest) = key.strip_prefix("V9_CACHE_LAYER") else {
            continue;
        };
        let field_at = rest.find('_').unwrap_or(rest.len());
        let (digits, field) = rest.split_at(field_at);
        let Ok(slot) = digits.parse::<u32>() else {
            continue;
        };
        if field == "_LAYERID" {
            let id = value.parse::<u32>().ok();
            let number = id
                .filter(|id| id >> 16 == 0x0102)
                .and_then(|id| u8::try_from(id & 0xFFFF).ok())
                .filter(|n| (1..=32).contains(n));
            if let Some(number) = number {
                slots.insert(number, slot);
            }
        }
    }
    slots
}

/// The `V9_CACHE_LAYER` slot and field name a key names (`LAYER84_NAME` →
/// `(84, "NAME")`).
fn mechanical_field(key: &str) -> Option<(u32, &'static str)> {
    const FIELDS: [&str; 4] = ["NAME", "MECHENABLED", "MECHKIND", "USEDBYPRIMS"];
    let rest = key.strip_prefix("V9_CACHE_LAYER")?;
    let (digits, field) = rest.split_once('_')?;
    let slot = digits.parse::<u32>().ok()?;
    let known = FIELDS.iter().find(|f| **f == field)?;
    Some((slot, known))
}

/// Drops every token whose key satisfies `predicate`.
fn strip_tokens(block: &str, predicate: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(block.len());
    for token in block.split('|') {
        let key = token.split_once('=').map_or(token, |(key, _)| key);
        if predicate(key) {
            continue;
        }
        out.push('|');
        out.push_str(token);
    }
    out
}

/// Replaces one key's value, or appends the key when the block lacks it.
fn set_token(block: &mut String, key: &str, value: &str) {
    let needle = format!("|{key}=");
    if let Some(at) = block.find(&needle) {
        let start = at + needle.len();
        let end = block[start..]
            .find('|')
            .map_or(block.len(), |next| start + next);
        block.replace_range(start..end, value);
        return;
    }
    block.push('|');
    block.push_str(key);
    block.push('=');
    block.push_str(value);
}

/// Removes one key and its value, if the block carries it.
fn remove_token(block: &mut String, key: &str) {
    let needle = format!("|{key}=");
    if let Some(at) = block.find(&needle) {
        let end = block[at + 1..]
            .find('|')
            .map_or(block.len(), |next| at + 1 + next);
        block.replace_range(at..end, "");
    }
}

/// The `LayerKindMapping` entries the declared layers need: each Layer Type's
/// physical layer id and numeric kind.
pub fn layer_kind_entries(stack: &BTreeMap<u8, MechLayerSpec>) -> Vec<(u32, u8)> {
    stack
        .iter()
        .filter_map(|(number, spec)| {
            numeric_kind_from_mechkind(&spec.kind).map(|kind| (layer_kind_id(*number), kind))
        })
        .collect()
}

/// Merges `entries` into a `LayerKindMapping` stream as read, keeping every
/// entry already there.
///
/// The stream starts `[u32 len][UTF-16LE "1.0\0"][u32 signature][u32 count]`;
/// the caller's entries replace the same layer's kind and are appended
/// otherwise, and the signature is recomputed over the merged table.
pub fn merge_layer_kind_mapping(existing: Option<&[u8]>, entries: &[(u32, u8)]) -> Vec<u8> {
    let mut table: BTreeMap<u32, u8> = BTreeMap::new();
    if let Some(bytes) = existing {
        for (id, kind) in decode_layer_kind_mapping(bytes) {
            table.insert(id, kind);
        }
    }
    for &(id, kind) in entries {
        table.insert(id, kind);
    }
    encode_layer_kind_mapping(&table.into_iter().collect::<Vec<_>>())
}

/// The `(layer id, numeric kind)` entries of a `LayerKindMapping` stream.
fn decode_layer_kind_mapping(bytes: &[u8]) -> Vec<(u32, u8)> {
    let text_len = bytes
        .get(..4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .map_or(0, |len| len as usize);
    let count_at = 4 + text_len + 4;
    let Some(count) = bytes
        .get(count_at..count_at + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
    else {
        return Vec::new();
    };
    let mut entries = Vec::with_capacity(count as usize);
    let mut at = count_at + 4;
    for _ in 0..count {
        let Some(entry) = bytes.get(at..at + 8) else {
            break;
        };
        let id = u32::from_le_bytes(entry[..4].try_into().expect("4 bytes"));
        let kind = u32::from_le_bytes(entry[4..].try_into().expect("4 bytes"));
        entries.push((id, u8::try_from(kind).unwrap_or(0)));
        at += 8;
    }
    entries
}

/// The alias resolutions for `pairs`: `(top alias, bottom alias, top, bottom)`
/// for each pair whose name is one of Altium's aliased pair types.
pub fn pair_alias_resolutions(pairs: &[LayerPair]) -> Vec<(Layer, Layer, u8, u8)> {
    pairs
        .iter()
        .filter_map(|pair| {
            super::layer_kind::pair_alias_layers(&pair.name)
                .map(|(top, bottom)| (top, bottom, pair.top_layer, pair.bottom_layer))
        })
        .collect()
}

/// Directs an alias layer onto the declared pair's layer, leaving others be.
pub fn resolve_layer(layer: Layer, resolutions: &[(Layer, Layer, u8, u8)]) -> Layer {
    resolve_pair_layer(layer, resolutions)
}

/// Conventional display name for a mechanical layer nothing named.
pub fn default_mech_layer_name(number: u8) -> String {
    match number {
        2 => "Top Assembly".to_string(),
        3 => "Bottom Assembly".to_string(),
        4 => "Top Courtyard".to_string(),
        5 => "Bottom Courtyard".to_string(),
        6 => "Top 3D Body".to_string(),
        7 => "Bottom 3D Body".to_string(),
        n => format!("Mechanical {n}"),
    }
}

/// Conventional `MECHKIND` for a display name: a side prefix becomes the
/// `{Type}Top`/`{Type}Bottom` form Altium uses. A layer the caller named
/// themselves gets none — only a name that spells out a side says which side
/// it is, and inventing a kind for `Board Outline` would put it in a Layer Type
/// group Altium never gave it.
pub fn default_mech_layer_kind(name: &str) -> String {
    name.strip_prefix("Top ")
        .map(|rest| format!("{}Top", rest.replace(' ', "")))
        .or_else(|| {
            name.strip_prefix("Bottom ")
                .map(|rest| format!("{}Bottom", rest.replace(' ', "")))
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, enabled: bool, kind: &str) -> MechLayerSpec {
        MechLayerSpec {
            name: name.to_string(),
            enabled,
            kind: kind.to_string(),
        }
    }

    #[test]
    fn a_pair_defines_both_sides_with_mirrored_kinds() {
        let pairs = vec![LayerPair {
            name: "Courtyard".to_string(),
            top_layer: 15,
            bottom_layer: 16,
            kind: "CourtyardTop".to_string(),
        }];
        let stack = layer_stack(&[], &pairs, []);
        assert_eq!(stack[&15], spec("Top Courtyard", true, "CourtyardTop"));
        assert_eq!(
            stack[&16],
            spec("Bottom Courtyard", true, "CourtyardBottom")
        );
    }

    #[test]
    fn a_declaration_wins_over_the_pair_side() {
        let pairs = vec![LayerPair {
            name: "Assembly".to_string(),
            top_layer: 13,
            bottom_layer: 14,
            kind: "AssemblyTop".to_string(),
        }];
        let declared = vec![MechanicalLayer {
            number: 13,
            name: "My Assembly".to_string(),
            kind: Some("AssemblyTop".to_string()),
            enabled: false,
        }];
        let stack = layer_stack(&declared, &pairs, []);
        assert_eq!(stack[&13], spec("My Assembly", false, "AssemblyTop"));
    }

    #[test]
    fn a_referenced_layer_is_added_enabled() {
        let stack = layer_stack(&[], &[], [9]);
        assert_eq!(stack[&9], spec("Mechanical 9", true, ""));
    }

    #[test]
    fn the_layer_type_entries_name_each_kind() {
        let stack = layer_stack(
            &[],
            &[LayerPair {
                name: "Courtyard".to_string(),
                top_layer: 15,
                bottom_layer: 16,
                kind: "CourtyardTop".to_string(),
            }],
            [],
        );
        let entries: BTreeMap<u32, u8> = layer_kind_entries(&stack).into_iter().collect();
        assert_eq!(entries[&layer_kind_id(15)], 11);
        assert_eq!(entries[&layer_kind_id(16)], 12);
    }

    #[test]
    fn merging_keeps_the_kinds_already_read() {
        let existing = encode_layer_kind_mapping(&[(65, 25), (64, 28)]);
        let merged = merge_layer_kind_mapping(Some(&existing), &[(layer_kind_id(15), 11)]);
        let decoded: BTreeMap<u32, u8> = decode_layer_kind_mapping(&merged).into_iter().collect();
        assert_eq!(decoded[&65], 25);
        assert_eq!(decoded[&64], 28);
        assert_eq!(decoded[&layer_kind_id(15)], 11);
    }

    #[test]
    fn the_stack_rewrites_only_the_mechanical_entries() {
        let block = "|FILENAME=x.PcbLib|KIND=Protel_Advanced_PCB_Library|\
V9_CACHE_LAYER69_ID={GUID}|V9_CACHE_LAYER69_NAME=Mechanical 1|\
V9_CACHE_LAYER69_LAYERID=16908289|V9_CACHE_LAYER69_MECHENABLED=FALSE|\
V9_CACHE_LAYER84_ID={GUID}|V9_CACHE_LAYER84_NAME=Bottom Courtyard|\
V9_CACHE_LAYER84_LAYERID=16908304|V9_CACHE_LAYER84_MECHENABLED=TRUE|\
V9_CACHE_LAYER84_MECHKIND=CourtyardBottom|LAYERSET5LAYERS=Mechanical1|\
LAYERSET5FLIPBOARD=FALSE|RECORD=Board|BIGVISIBLEGRIDSIZE=0.000";
        let stack = BTreeMap::from([(1, spec("Board", true, ""))]);
        let pairs = vec![LayerPair {
            name: "Courtyard".to_string(),
            top_layer: 15,
            bottom_layer: 16,
            kind: "CourtyardTop".to_string(),
        }];
        let out = write_stack_into_params(block, &stack, &pairs);
        assert!(out.contains("V9_CACHE_LAYER69_NAME=Board"));
        assert!(out.contains("V9_CACHE_LAYER69_MECHENABLED=TRUE"));
        // Mechanical 1 has no Layer Type, so the stale one is gone.
        assert!(!out.contains("V9_CACHE_LAYER69_MECHKIND="));
        // An untouched entry keeps its bytes.
        assert!(out.contains("V9_CACHE_LAYER84_MECHKIND=CourtyardBottom"));
        // Pairs go inside the &Mechanical Layers record.
        let pair_at = out.find("|MECHPAIR0L1=MECHANICAL15").expect("pair");
        let flip_at = out.find("LAYERSET5FLIPBOARD=FALSE").expect("flip");
        let board_at = out.find("|RECORD=Board").expect("board");
        assert!(flip_at < pair_at && pair_at < board_at);
    }
}
