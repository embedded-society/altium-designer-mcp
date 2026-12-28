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
//! That "leaves every other entry as it was" includes the rest of the stack:
//! declaring a standalone layer does not drop the pairs the library already
//! carries, naming one pair leaves the other pairs alone, and a layer a
//! footprint merely *uses* is not renamed. Only the fields a declaration names
//! are rewritten; a field it does not name keeps the bytes it was read with.
//! The one exception is a Layer Type: a layer that no longer belongs to the
//! pair that gave it one loses the `MECHKIND` and `LayerKindMapping` entry,
//! because leaving it would show a type on a layer that no longer has it.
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
    resolve_pair_layer, LayerKind,
};
use super::primitives::Layer;
use super::{LayerPair, MechanicalLayer};
use std::collections::BTreeMap;

/// What a written entry says about a layer's Layer Type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KindSpec {
    /// Leave the `MECHKIND` and `LayerKindMapping` entry as they were read.
    #[default]
    Keep,
    /// Remove the `MECHKIND` and `LayerKindMapping` entry: the layer has no
    /// Layer Type any more.
    Clear,
    /// Write this `MECHKIND` and its numeric `LayerKindMapping` entry.
    Set(String),
}

/// One mechanical layer as the writer emits it.
///
/// A `None` field is not the caller's to change: the entry keeps whatever the
/// library already carries, so a declaration that only names a layer cannot
/// quietly disable it or drop its Layer Type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MechLayerSpec {
    /// The name the layer shows in Altium's Layers panel, or `None` to keep it.
    pub name: Option<String>,
    /// The `MECHENABLED` flag, or `None` to keep it.
    pub enabled: Option<bool>,
    /// The `USEDBYPRIMS` flag, or `None` to keep it.
    ///
    /// It records whether the layer actually carries primitives, which only the
    /// footprint write knows; a declaration must therefore leave it alone
    /// rather than derive it from a pair side. Kept as a field so a future
    /// writer that does know can set it.
    pub used_by_prims: Option<bool>,
    /// What to do with the layer's Layer Type.
    pub kind: KindSpec,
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

    /// The spec for a pair side: named `<side> <pair>`, enabled, and carrying
    /// the Layer Type the pair declares.
    ///
    /// `USEDBYPRIMS` is deliberately left alone. It reads "this layer actually
    /// carries primitives", not "this is a pair's top side": in the reference
    /// library M11 `Top Dimensions` is a pair's top yet reads `FALSE`, because
    /// no primitive sits on it. Only a footprint write knows the truth, so
    /// guessing here would either enable a flag Altium clears or clear one it
    /// sets.
    fn pair_side(pair: &LayerPair, top: bool) -> Self {
        let top_kind = pair.kind.clone();
        Self {
            name: Some(if top {
                format!("Top {}", pair.name)
            } else {
                format!("Bottom {}", pair.name)
            }),
            enabled: Some(true),
            used_by_prims: None,
            kind: if top_kind.is_empty() {
                KindSpec::Clear
            } else if top {
                KindSpec::Set(top_kind)
            } else {
                KindSpec::Set(Self::bottom_of(&top_kind))
            },
        }
    }
}

/// The fields the writer must override for a library's declared stack, keyed by
/// mechanical layer number.
///
/// Only the layers the caller *declared* appear: a declared pair's two sides and
/// every `mechanical_layers` entry, plus the layers of a carried pair the
/// declarations take over (they lose the Layer Type nothing backs any more).
/// Every other layer is absent and is therefore written exactly as it was read —
/// including the layers a footprint merely uses.
///
/// Precedence, lowest to highest:
///
/// 1. a carried pair the declarations replace — its two sides lose their type;
/// 2. both sides of every declared pair;
/// 3. an explicit `mechanical_layers` declaration, which wins on name and kind.
pub fn layer_stack(
    declared: &[MechanicalLayer],
    pairs: &[LayerPair],
    existing_pairs: &[LayerPair],
) -> BTreeMap<u8, MechLayerSpec> {
    let mut layers: BTreeMap<u8, MechLayerSpec> = BTreeMap::new();

    for pair in existing_pairs
        .iter()
        .filter(|pair| replaces(pairs, declared, pair))
    {
        // The layers stay in the table — a pair is gone, not its layers — but
        // neither may keep claiming the Layer Type it no longer backs.
        for number in [pair.top_layer, pair.bottom_layer] {
            layers.insert(
                number,
                MechLayerSpec {
                    name: None,
                    enabled: None,
                    used_by_prims: None,
                    kind: KindSpec::Clear,
                },
            );
        }
    }

    for pair in pairs {
        layers.insert(pair.top_layer, MechLayerSpec::pair_side(pair, true));
        layers.insert(pair.bottom_layer, MechLayerSpec::pair_side(pair, false));
    }

    for mech in declared {
        let kind = mech.kind.clone().unwrap_or_default();
        layers.insert(
            mech.number,
            MechLayerSpec {
                name: Some(mech.name.clone()),
                enabled: Some(mech.enabled),
                used_by_prims: None,
                kind: if kind.is_empty() {
                    KindSpec::Clear
                } else {
                    KindSpec::Set(kind)
                },
            },
        );
    }

    layers
}

/// Case- and separators-insensitive comparison of pair names, so `3D Body`
/// and `3dbody` name the same pair.
fn fold(name: &str) -> String {
    name.trim()
        .replace([' ', '-', '_'], "")
        .to_ascii_lowercase()
}

/// Whether the caller's `pairs` or `declared` layers take over either side of
/// `existing`, so the pair it names is no longer one.
///
/// A pair is replaced when a declared pair carries its name or either of its
/// layers, or when an explicit mechanical-layer declaration names one of its
/// layers: the layer then belongs to the caller, not to the pair.
fn replaces(pairs: &[LayerPair], declared: &[MechanicalLayer], existing: &LayerPair) -> bool {
    let sides = [existing.top_layer, existing.bottom_layer];
    pairs.iter().any(|new| {
        fold(&new.name) == fold(&existing.name)
            || sides
                .iter()
                .any(|side| *side == new.top_layer || *side == new.bottom_layer)
    }) || declared.iter().any(|layer| sides.contains(&layer.number))
}

/// The pairs that survive a declaration: every carried pair the declared pairs
/// or mechanical layers do not take over.
///
/// A pair is taken over when a declared pair carries its name or either of its
/// layers, or when an explicit mechanical-layer declaration names one of its
/// layers — the layer then belongs to the caller, not to the pair.
#[must_use]
pub fn surviving_pairs(
    pairs: &[LayerPair],
    declared: &[MechanicalLayer],
    existing_pairs: &[LayerPair],
) -> Vec<LayerPair> {
    existing_pairs
        .iter()
        .filter(|pair| !replaces(pairs, declared, pair))
        .cloned()
        .collect()
}

/// The pairs the library carries once the declaration is applied, in the order
/// they are written: the surviving carried pairs, then the declared ones.
#[must_use]
pub fn resulting_pairs(
    pairs: &[LayerPair],
    declared: &[MechanicalLayer],
    existing_pairs: &[LayerPair],
) -> Vec<LayerPair> {
    surviving_pairs(pairs, declared, existing_pairs)
        .into_iter()
        .chain(pairs.iter().cloned())
        .collect()
}

/// Rewrites `/Library/Data` so its mechanical layers match `stack` and its pairs
/// match `pairs`; every other entry is left exactly as it was.
///
/// `pairs` is the complete set the library should end up with, in write order —
/// see [`resulting_pairs`]. Its `MECHPAIR` slot is the index in this list, so
/// the caller decides what survives, not this function.
///
/// `block` is the raw `|KEY=VAL|KEY=VAL` text, without its length prefix or
/// trailing null.
pub fn write_stack_into_params(
    block: &str,
    stack: &BTreeMap<u8, MechLayerSpec>,
    pairs: &[LayerPair],
    existing_pairs: &[LayerPair],
) -> String {
    let slots = v9_slots(block);
    // Rewrite each named field in place, so declaring a value a layer already
    // carries leaves every token exactly where Altium wrote it. Removing and
    // re-appending would move the field to the end of the block and, for a
    // library re-declared with its own stack, rewrite a file that needed no
    // change at all.
    let mut out = block.to_string();
    for (number, spec) in stack {
        let Some(&slot) = slots.get(number) else {
            continue;
        };
        let field = |name: &str| format!("V9_CACHE_LAYER{slot}_{name}");
        // The V8 and V6 tables carry the same layer's name, state and Layer
        // Type, equal to the V9 ones (`PCBDOC-FORMAT.md` §6.1.6.3, §6.1.6.4,
        // §6.1.6.6); `PCBLIB-FORMAT.md` §9.2 has writers keep the kinds of all
        // three families equal. Only a table the block already holds is
        // edited: a library without V8 or V6 entries does not gain them.
        let legacy = LegacyEntries::of(block, slot, *number);
        if let Some(name) = &spec.name {
            set_token(&mut out, &field("NAME"), name);
            for (prefix, _) in legacy.prefixes() {
                replace_token(&mut out, &format!("{prefix}NAME"), name);
            }
        }
        if let Some(enabled) = spec.enabled {
            let enabled = if enabled { "TRUE" } else { "FALSE" };
            set_token(&mut out, &field("MECHENABLED"), enabled);
            for (prefix, _) in legacy.prefixes() {
                replace_token(&mut out, &format!("{prefix}MECHENABLED"), enabled);
            }
        }
        if let Some(used) = spec.used_by_prims {
            set_token(
                &mut out,
                &field("USEDBYPRIMS"),
                if used { "TRUE" } else { "FALSE" },
            );
        }
        match &spec.kind {
            KindSpec::Keep => {}
            KindSpec::Clear => {
                remove_token(&mut out, &field("MECHKIND"));
                for (prefix, _) in legacy.prefixes() {
                    remove_token(&mut out, &format!("{prefix}MECHKIND"));
                }
            }
            KindSpec::Set(kind) => {
                set_token(&mut out, &field("MECHKIND"), kind);
                for (prefix, after) in legacy.prefixes() {
                    set_token_after(
                        &mut out,
                        &format!("{prefix}MECHKIND"),
                        kind,
                        &format!("{prefix}{after}"),
                    );
                }
            }
        }
    }

    // A pair set that already matches what the library carries keeps the
    // `MECHPAIR` bytes Altium wrote, slot order included. Rewriting it would
    // renumber the slots of a stack nothing asked to change.
    let unchanged = pairs.len() == existing_pairs.len()
        && pairs.iter().zip(existing_pairs).all(|(want, have)| {
            want.top_layer == have.top_layer && want.bottom_layer == have.bottom_layer
        });
    if unchanged {
        return out;
    }
    let pair_tokens = pair_tokens(pairs);
    let out = strip_tokens(&out, |key| key.starts_with("MECHPAIR"));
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
            let mut out = out;
            out.insert_str(insert, &pair_tokens);
            out
        }
        None => out + &pair_tokens,
    }
}

/// The layers of `stack` that `block` has no `V9_CACHE_LAYER` entry for, so
/// [`write_stack_into_params`] cannot give them a name, state or Layer Type.
///
/// Every library Altium has written since the V9 stack carries all 32
/// mechanical layers; an older one may carry none.
#[must_use]
pub fn layers_without_slot(block: &str, stack: &BTreeMap<u8, MechLayerSpec>) -> Vec<u8> {
    let slots = v9_slots(block);
    stack
        .keys()
        .copied()
        .filter(|number| !slots.contains_key(number))
        .collect()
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

/// Drops every token whose key satisfies `predicate`, keeping the rest — and
/// the block's leading `|` — exactly as they were.
fn strip_tokens(block: &str, predicate: impl Fn(&str) -> bool) -> String {
    block
        .split('|')
        .filter(|token| {
            let key = token.split_once('=').map_or(*token, |(key, _)| key);
            token.is_empty() || !predicate(key)
        })
        .collect::<Vec<_>>()
        .join("|")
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

/// Replaces one key's value; a block without the key is left as it is.
fn replace_token(block: &mut String, key: &str, value: &str) {
    if block.contains(&format!("|{key}=")) {
        set_token(block, key, value);
    }
}

/// Replaces one key's value, or inserts the key right after `after` when the
/// block lacks it; a block holding neither is left as it is.
fn set_token_after(block: &mut String, key: &str, value: &str, after: &str) {
    if block.contains(&format!("|{key}=")) {
        set_token(block, key, value);
        return;
    }
    let needle = format!("|{after}=");
    if let Some(at) = block.find(&needle) {
        let insert = block[at + 1..]
            .find('|')
            .map_or(block.len(), |next| at + 1 + next);
        block.insert_str(insert, &format!("|{key}={value}"));
    }
}

/// The key prefixes of the V8 and V6 entries of one mechanical layer.
struct LegacyEntries {
    /// `LAYER_V8_<k>`: the V8 entry with the V9 entry's `LAYERID`
    /// (`PCBDOC-FORMAT.md` §6.1.6.4).
    v8: Option<String>,
    /// `LAYER<n>`: V6 layer 56 + n for Mechanical 1-16 (§5.7.1); Mechanical
    /// 17-32 have none (§6.1.6.6).
    v6: Option<String>,
}

impl LegacyEntries {
    /// The entries of Mechanical `number`, whose V9 entry sits in `slot`, that
    /// `block` holds.
    fn of(block: &str, slot: u32, number: u8) -> Self {
        let id_key = format!("|V9_CACHE_LAYER{slot}_LAYERID=");
        let layer_id = block.find(&id_key).map(|at| {
            let start = at + id_key.len();
            let end = block[start..]
                .find('|')
                .map_or(block.len(), |next| start + next);
            &block[start..end]
        });
        let v8 = layer_id.and_then(|layer_id| {
            block.split('|').find_map(|token| {
                let (key, value) = token.split_once('=')?;
                let k = key.strip_prefix("LAYER_V8_")?.strip_suffix("LAYERID")?;
                (value == layer_id && !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| format!("LAYER_V8_{k}"))
            })
        });
        let v6 = (number <= 16)
            .then(|| format!("LAYER{}", 56 + u32::from(number)))
            .filter(|v6| block.contains(&format!("|{v6}NAME=")));
        Self { v8, v6 }
    }

    /// Each prefix held, with the field `MECHKIND` follows in its table: V8
    /// writes it after `MECHENABLED` (as V9 does), V6 after `COPTHICK`
    /// (`PCBDOC-FORMAT.md` §6.1.6.6).
    fn prefixes(&self) -> impl Iterator<Item = (&str, &'static str)> {
        self.v8
            .as_deref()
            .map(|p| (p, "MECHENABLED"))
            .into_iter()
            .chain(self.v6.as_deref().map(|p| (p, "COPTHICK")))
    }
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

/// The `LayerKindMapping` entries the declared stack needs: each Layer Type the
/// caller set, with its physical layer id and numeric kind.
pub fn layer_kind_entries(stack: &BTreeMap<u8, MechLayerSpec>) -> Vec<(u32, u8)> {
    stack
        .iter()
        .filter_map(|(number, spec)| match &spec.kind {
            KindSpec::Set(kind) => {
                numeric_kind_from_mechkind(kind).map(|kind| (layer_kind_id(*number), kind))
            }
            KindSpec::Keep | KindSpec::Clear => None,
        })
        .collect()
}

/// The `LayerKindMapping` entries the V9 `MECHKIND` keys of `block` state, in
/// layer order: the mapping Altium builds for a library whose own is empty
/// (`PCBLIB-FORMAT.md` §9.2). A kind with no numeric value is left out.
pub fn layer_kind_entries_from_keys(block: &str) -> Vec<(u32, u8)> {
    v9_slots(block)
        .into_iter()
        .filter_map(|(number, slot)| {
            let key = format!("|V9_CACHE_LAYER{slot}_MECHKIND=");
            let at = block.find(&key)? + key.len();
            let end = block[at..].find('|').map_or(block.len(), |next| at + next);
            numeric_kind_from_mechkind(&block[at..end]).map(|kind| (layer_kind_id(number), kind))
        })
        .collect()
}

/// The layer ids whose `LayerKindMapping` entry a declaration clears: the ids
/// of every layer whose Layer Type is being removed.
pub fn layer_kind_cleared(stack: &BTreeMap<u8, MechLayerSpec>) -> Vec<u32> {
    stack
        .iter()
        .filter(|(_, spec)| matches!(spec.kind, KindSpec::Clear))
        .map(|(number, _)| layer_kind_id(*number))
        .collect()
}

/// Merges `entries` into a `LayerKindMapping` stream as read, keeping every
/// entry already there and dropping `cleared`.
///
/// The stream starts `[u32 len][UTF-16LE "1.0\0"][u32 signature][u32 count]`.
/// A re-declared id keeps its slot, and a new id is appended. When the entries
/// match the original table, the original stream and its signature survive
/// byte for byte.
pub fn merge_layer_kind_mapping(
    existing: Option<&[u8]>,
    entries: &[(u32, u8)],
    cleared: &[u32],
) -> Vec<u8> {
    let read: Vec<(u32, u8)> = existing.map(decode_layer_kind_mapping).unwrap_or_default();
    let mut table = read.clone();
    table.retain(|(id, _)| !cleared.contains(id));
    for &(id, kind) in entries {
        match table.iter_mut().find(|(seen, _)| *seen == id) {
            Some(slot) => slot.1 = kind,
            None => table.push((id, kind)),
        }
    }
    // Altium's own signature is not a function of the entries alone — libraries
    // with identical tables carry different ones — so a table the declaration
    // leaves as it was keeps the bytes Altium wrote, signature included.
    match existing {
        Some(bytes) if table == read => bytes.to_vec(),
        _ => encode_layer_kind_mapping(&table),
    }
}

/// The `(layer id, numeric kind)` entries of a `LayerKindMapping` stream.
pub fn decode_layer_kind_mapping(bytes: &[u8]) -> Vec<(u32, u8)> {
    let text_len = bytes
        .get(..4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .map_or(0, |len| len as usize);
    let Some(count_at) = text_len.checked_add(8) else {
        return Vec::new();
    };
    let Some(count) = bytes
        .get(count_at..)
        .and_then(|rest| rest.get(..4))
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
    else {
        return Vec::new();
    };
    // The count is the file's word; the entries are what the stream holds.
    // A count past the bytes that follow stops where they do.
    bytes[count_at + 4..]
        .chunks_exact(8)
        .take(count as usize)
        .map(|entry| {
            let id = u32::from_le_bytes(entry[..4].try_into().expect("4 bytes"));
            let kind = u32::from_le_bytes(entry[4..].try_into().expect("4 bytes"));
            (id, u8::try_from(kind).unwrap_or(0))
        })
        .collect()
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

/// [`pair_alias_resolutions`] without the pairs that sit on their alias's own
/// layers (a Courtyard pair on Mechanical 4/5): redirecting through those would
/// only turn `Top Courtyard` into `Mechanical 4`, the same layer under another
/// name.
pub fn moving_alias_resolutions(pairs: &[LayerPair]) -> Vec<(Layer, Layer, u8, u8)> {
    pair_alias_resolutions(pairs)
        .into_iter()
        .filter(|&(top, bottom, top_number, bottom_number)| {
            super::writer::mechanical_number(top) != Some(top_number)
                || super::writer::mechanical_number(bottom) != Some(bottom_number)
        })
        .collect()
}

/// Directs an alias layer onto the declared pair's layer, leaving others be.
pub fn resolve_layer(layer: Layer, resolutions: &[(Layer, Layer, u8, u8)]) -> Layer {
    resolve_pair_layer(layer, resolutions)
}

/// The component layer pairs of the template stack a library built in memory
/// is given (`assets/library_data_stack.txt`): Assembly on Mechanical 2/3,
/// Courtyard on 4/5 and 3D Body on 6/7, each side with its Layer Type.
#[must_use]
pub fn template_pairs() -> Vec<LayerPair> {
    [
        ("Assembly", 2, 3, "AssemblyTop"),
        ("Courtyard", 4, 5, "CourtyardTop"),
        ("3D Body", 6, 7, "3DBodyTop"),
    ]
    .into_iter()
    .map(|(name, top_layer, bottom_layer, kind)| LayerPair {
        name: name.to_string(),
        top_layer,
        bottom_layer,
        kind: kind.to_string(),
    })
    .collect()
}

/// A template layer handed back as a plain `Mechanical N` with no Layer Type,
/// disabled unless a footprint still has primitives on it.
fn released_layer(number: u8, used: bool) -> MechLayerSpec {
    MechLayerSpec {
        name: Some(format!("Mechanical {number}")),
        enabled: Some(used),
        used_by_prims: None,
        kind: KindSpec::Clear,
    }
}

/// What the template stack of a library built in memory becomes once the save
/// declares `pairs`.
///
/// Returns the template pairs the library goes on carrying, and the specs for
/// the template layers it releases. A declared pair drops the template's
/// `MECHPAIR` entries, but the template's layers would otherwise keep their
/// names, Layer Types and enabled state: a library with its Courtyard pair on
/// Mechanical 15/16 would also show Mechanical 4/5 as Top/Bottom Courtyard,
/// two layers claiming one Layer Type.
///
/// A template pair the declaration does not replace stays a pair while a
/// footprint has primitives on one of its layers (a `Top Assembly` outline
/// written with no Assembly pair declared still sits on Mechanical 2). Every
/// other template pair, and Mechanical 1, is released: renamed `Mechanical N`,
/// stripped of its Layer Type and disabled, or left enabled where a footprint
/// still uses it. `used` holds the mechanical layer numbers the footprints
/// carry primitives on. With no pairs declared the template is kept whole.
#[must_use]
pub fn template_stack(
    pairs: &[LayerPair],
    declared: &[MechanicalLayer],
    used: &std::collections::BTreeSet<u8>,
) -> (Vec<LayerPair>, BTreeMap<u8, MechLayerSpec>) {
    let mut carried = Vec::new();
    let mut released = BTreeMap::new();
    if pairs.is_empty() {
        return (carried, released);
    }
    for pair in template_pairs() {
        let sides = [pair.top_layer, pair.bottom_layer];
        if !replaces(pairs, declared, &pair) && sides.iter().any(|side| used.contains(side)) {
            carried.push(pair);
        } else {
            for side in sides {
                released.insert(side, released_layer(side, used.contains(&side)));
            }
        }
    }
    released.insert(1, released_layer(1, used.contains(&1)));
    (carried, released)
}

/// Conventional `MECHKIND` for a display name: a side prefix becomes the
/// `{Type}Top`/`{Type}Bottom` form Altium uses. A layer the caller named
/// themselves gets none — only a name that spells out a side says which side
/// it is, and inventing a kind for `Board Outline` would put it in a Layer Type
/// group Altium never gave it, as would `NotesTop` for `Top Notes`, which is no
/// Layer Type at all. The token is spelled the way Altium spells it
/// (`Top courtyard` → `CourtyardTop`).
///
/// This is the caller-facing default for a declaration that names no kind;
/// [`layer_stack`] itself writes a declared kind exactly as given.
pub fn default_mech_layer_kind(name: &str) -> String {
    let (rest, bottom) = match (name.strip_prefix("Top "), name.strip_prefix("Bottom ")) {
        (Some(rest), _) => (rest, false),
        (None, Some(rest)) => (rest, true),
        (None, None) => return String::new(),
    };
    // A name can look like a Layer Type without the layer actually carrying one:
    // `Top Component Terminal` is a real Layer Type, but Altium writes no
    // `MECHKIND` for it and no `LayerKindMapping` entry, so deriving the token
    // would invent a declaration Altium never made.
    match LayerKind::parse(rest) {
        Some(kind) if kind_has_mechkind(kind.mechkind_top()) => if bottom {
            kind.mechkind_bottom()
        } else {
            kind.mechkind_top()
        }
        .to_string(),
        _ => String::new(),
    }
}

/// Whether a `MECHKIND` string names a type Altium actually writes one for.
///
/// `Component Terminal` is the exception: it is a Layer Type Altium shows by
/// name alone, with no `MECHKIND` token and no `LayerKindMapping` entry.
fn kind_has_mechkind(mechkind: &str) -> bool {
    LayerKind::parse(mechkind)
        .is_some_and(|kind| !matches!(kind, LayerKind::NoKind | LayerKind::ComponentTerminal))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, enabled: bool, kind: KindSpec) -> MechLayerSpec {
        MechLayerSpec {
            name: Some(name.to_string()),
            enabled: Some(enabled),
            used_by_prims: None,
            kind,
        }
    }

    fn pair(name: &str, top: u8, bottom: u8, kind: &str) -> LayerPair {
        LayerPair {
            name: name.to_string(),
            top_layer: top,
            bottom_layer: bottom,
            kind: kind.to_string(),
        }
    }

    #[test]
    fn legacy_pair_tokens_can_be_added_and_removed_without_a_layer_set() {
        let pair = pair("Assembly", 11, 12, "AssemblyTop");
        let original = "|RECORD=Board|USERKEY=preserve";
        let with_pair =
            write_stack_into_params(original, &BTreeMap::new(), std::slice::from_ref(&pair), &[]);
        assert!(with_pair.starts_with(original) && with_pair.contains("MECHPAIR"));
        assert_eq!(
            write_stack_into_params(&with_pair, &BTreeMap::new(), &[], &[pair]),
            original
        );
    }

    #[test]
    fn editing_usage_preserves_kind_and_ignores_invalid_slots() {
        let block = "|V9_CACHE_LAYERx_LAYERID=16908289|V9_CACHE_LAYER3_LAYERID=16908289|V9_CACHE_LAYER3_MECHKIND=AssemblyTop";
        for (used, flag) in [(true, "TRUE"), (false, "FALSE")] {
            let stack = BTreeMap::from([(
                1,
                MechLayerSpec {
                    name: None,
                    enabled: None,
                    used_by_prims: Some(used),
                    kind: KindSpec::Keep,
                },
            )]);
            let out = write_stack_into_params(block, &stack, &[], &[]);
            assert!(out.contains("V9_CACHE_LAYER3_MECHKIND=AssemblyTop"));
            assert!(
                out.contains(&format!("V9_CACHE_LAYER3_USEDBYPRIMS={flag}")),
                "{out}"
            );
            assert!(!out.contains("V9_CACHE_LAYERx_USEDBYPRIMS"));
        }
    }

    #[test]
    fn declared_pairs_release_the_template_layers_they_replace() {
        let pairs = vec![
            pair("Assembly", 9, 10, "AssemblyTop"),
            pair("3D Body", 13, 14, "3DBodyTop"),
            pair("Courtyard", 15, 16, "CourtyardTop"),
        ];
        let (carried, released) = template_stack(&pairs, &[], &std::collections::BTreeSet::new());
        assert!(carried.is_empty());
        assert_eq!(
            released.keys().copied().collect::<Vec<_>>(),
            (1..=7).collect::<Vec<u8>>()
        );
        assert_eq!(released[&4], spec("Mechanical 4", false, KindSpec::Clear));
    }

    #[test]
    fn a_used_template_pair_that_is_not_replaced_is_carried() {
        let pairs = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        // Mechanical 2 (Top Assembly) and 4 (an explicit Mechanical 4) are used.
        let used = [2u8, 4].into_iter().collect();
        let (carried, released) = template_stack(&pairs, &[], &used);
        assert_eq!(carried, vec![pair("Assembly", 2, 3, "AssemblyTop")]);
        // Courtyard is replaced, so M4 loses its type but stays enabled for its
        // primitive; the unused 3D Body pair and M1 are released and disabled.
        assert_eq!(released[&4], spec("Mechanical 4", true, KindSpec::Clear));
        assert_eq!(released[&5], spec("Mechanical 5", false, KindSpec::Clear));
        assert_eq!(released[&6], spec("Mechanical 6", false, KindSpec::Clear));
        assert_eq!(released[&1], spec("Mechanical 1", false, KindSpec::Clear));
        assert!(!released.contains_key(&2));
    }

    #[test]
    fn no_declared_pairs_keep_the_template_whole() {
        let used = std::iter::once(2u8).collect();
        let (carried, released) = template_stack(&[], &[], &used);
        assert!(carried.is_empty());
        assert!(released.is_empty());
    }

    #[test]
    fn a_pair_on_its_alias_layers_moves_nothing() {
        let pairs = vec![
            pair("Courtyard", 4, 5, "CourtyardTop"),
            pair("3D Body", 13, 14, "3DBodyTop"),
        ];
        let resolutions = moving_alias_resolutions(&pairs);
        assert_eq!(resolutions.len(), 1);
        assert_eq!(
            resolve_layer(Layer::TopCourtyard, &resolutions),
            Layer::TopCourtyard
        );
        assert_eq!(
            resolve_layer(Layer::Top3DBody, &resolutions),
            Layer::Mechanical13
        );
    }

    #[test]
    fn a_pair_defines_both_sides_with_mirrored_kinds() {
        let pairs = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let stack = layer_stack(&[], &pairs, &[]);
        assert_eq!(
            stack[&15],
            MechLayerSpec {
                name: Some("Top Courtyard".to_string()),
                enabled: Some(true),
                // Altium reads a pair's top side as the one primitives live on.
                used_by_prims: None,
                kind: KindSpec::Set("CourtyardTop".into()),
            }
        );
        assert_eq!(
            stack[&16],
            MechLayerSpec {
                name: Some("Bottom Courtyard".to_string()),
                enabled: Some(true),
                used_by_prims: None,
                kind: KindSpec::Set("CourtyardBottom".into()),
            }
        );
    }

    #[test]
    fn a_declaration_wins_over_the_pair_side() {
        let pairs = vec![pair("Assembly", 13, 14, "AssemblyTop")];
        let declared = vec![MechanicalLayer {
            number: 13,
            name: "My Assembly".to_string(),
            kind: Some("AssemblyTop".to_string()),
            enabled: false,
        }];
        let stack = layer_stack(&declared, &pairs, &[]);
        assert_eq!(
            stack[&13],
            spec("My Assembly", false, KindSpec::Set("AssemblyTop".into()))
        );
    }

    #[test]
    fn a_layer_nothing_declares_is_not_in_the_stack() {
        // A layer a footprint merely uses must keep the entry the library read,
        // so it is absent from the override table rather than given a default.
        let stack = layer_stack(&[], &[], &[]);
        assert!(stack.is_empty());
    }

    #[test]
    fn a_carried_pair_is_kept_when_only_a_layer_is_declared() {
        let existing = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let declared = vec![MechanicalLayer {
            number: 21,
            name: "Board Outline".to_string(),
            kind: None,
            enabled: true,
        }];
        let stack = layer_stack(&declared, &[], &existing);
        assert!(!stack.contains_key(&15));
        assert!(!stack.contains_key(&16));
        assert_eq!(stack[&21], spec("Board Outline", true, KindSpec::Clear));
    }

    #[test]
    fn a_redeclared_pair_drops_the_layer_type_it_abandoned() {
        let existing = vec![pair("Courtyard", 4, 5, "CourtyardTop")];
        let pairs = vec![pair("Courtyard", 11, 12, "CourtyardTop")];
        let stack = layer_stack(&[], &pairs, &existing);
        // The layers the old pair named keep their names but lose the type.
        assert_eq!(
            stack[&4],
            MechLayerSpec {
                name: None,
                enabled: None,
                used_by_prims: None,
                kind: KindSpec::Clear
            }
        );
        assert_eq!(
            stack[&5],
            MechLayerSpec {
                name: None,
                enabled: None,
                used_by_prims: None,
                kind: KindSpec::Clear
            }
        );
        assert_eq!(
            stack[&11],
            MechLayerSpec {
                name: Some("Top Courtyard".to_string()),
                enabled: Some(true),
                used_by_prims: None,
                kind: KindSpec::Set("CourtyardTop".into()),
            }
        );
    }

    #[test]
    fn a_declared_layer_replaces_the_pair_that_claimed_it() {
        let existing = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let declared = vec![MechanicalLayer {
            number: 15,
            name: "Board Outline".to_string(),
            kind: None,
            enabled: true,
        }];
        let stack = layer_stack(&declared, &[], &existing);
        assert_eq!(stack[&15], spec("Board Outline", true, KindSpec::Clear));
        assert_eq!(
            stack[&16],
            MechLayerSpec {
                name: None,
                enabled: None,
                used_by_prims: None,
                kind: KindSpec::Clear
            }
        );
    }

    #[test]
    fn the_layer_type_entries_name_each_kind() {
        let pairs = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let stack = layer_stack(&[], &pairs, &[]);
        let entries: BTreeMap<u32, u8> = layer_kind_entries(&stack).into_iter().collect();
        assert_eq!(entries[&layer_kind_id(15)], 11);
        assert_eq!(entries[&layer_kind_id(16)], 12);
        assert!(layer_kind_cleared(&stack).is_empty());
    }

    #[test]
    fn a_cleared_type_is_reported_and_dropped() {
        let existing = vec![pair("Courtyard", 4, 5, "CourtyardTop")];
        let declared = vec![MechanicalLayer {
            number: 4,
            name: "Board Outline".to_string(),
            kind: None,
            enabled: true,
        }];
        let stack = layer_stack(&declared, &[], &existing);
        assert_eq!(
            layer_kind_cleared(&stack),
            vec![layer_kind_id(4), layer_kind_id(5)]
        );

        let existing_table = encode_layer_kind_mapping(&[(65, 25), (layer_kind_id(4), 11)]);
        let merged =
            merge_layer_kind_mapping(Some(&existing_table), &[], &layer_kind_cleared(&stack));
        let decoded: BTreeMap<u32, u8> = decode_layer_kind_mapping(&merged).into_iter().collect();
        assert_eq!(decoded[&65], 25);
        assert!(!decoded.contains_key(&layer_kind_id(4)));
    }

    #[test]
    fn merging_keeps_the_kinds_already_read() {
        let existing = encode_layer_kind_mapping(&[(65, 25), (64, 28)]);
        let merged = merge_layer_kind_mapping(Some(&existing), &[(layer_kind_id(15), 11)], &[]);
        let decoded: BTreeMap<u32, u8> = decode_layer_kind_mapping(&merged).into_iter().collect();
        assert_eq!(decoded[&65], 25);
        assert_eq!(decoded[&64], 28);
        assert_eq!(decoded[&layer_kind_id(15)], 11);
    }

    /// Altium signs the table in the order it stores it, so a merge must keep
    /// that order: re-sorting produces the right entry set under the wrong
    /// signature. Only an id the caller adds is appended.
    #[test]
    fn merging_keeps_the_order_altium_stored() {
        let existing = encode_layer_kind_mapping(&[(72, 12), (64, 28), (65, 25)]);
        let merged = merge_layer_kind_mapping(Some(&existing), &[(64, 1)], &[]);
        assert_eq!(
            decode_layer_kind_mapping(&merged),
            vec![(72, 12), (64, 1), (65, 25)]
        );

        let appended = merge_layer_kind_mapping(Some(&existing), &[(71, 11)], &[]);
        assert_eq!(
            decode_layer_kind_mapping(&appended),
            vec![(72, 12), (64, 28), (65, 25), (71, 11)]
        );
    }

    #[test]
    fn the_stack_rewrites_only_the_mechanical_entries_it_names() {
        let block = "|FILENAME=x.PcbLib|KIND=Protel_Advanced_PCB_Library|\
V9_CACHE_LAYER69_ID={GUID}|V9_CACHE_LAYER69_NAME=Mechanical 1|\
V9_CACHE_LAYER69_LAYERID=16908289|V9_CACHE_LAYER69_MECHENABLED=FALSE|\
V9_CACHE_LAYER69_MECHKIND=DesignatorTop|\
V9_CACHE_LAYER83_ID={GUID}|V9_CACHE_LAYER83_NAME=Top Courtyard|\
V9_CACHE_LAYER83_LAYERID=16908303|V9_CACHE_LAYER83_MECHENABLED=TRUE|\
V9_CACHE_LAYER83_MECHKIND=CourtyardTop|LAYERSET5LAYERS=Mechanical1|\
LAYERSET5FLIPBOARD=FALSE|MECHPAIR0L1=MECHANICAL15|MECHPAIR0L2=MECHANICAL16|\
RECORD=Board|BIGVISIBLEGRIDSIZE=0.000";
        let existing = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let stack = BTreeMap::from([(1, spec("Board", true, KindSpec::Clear))]);
        let pairs = resulting_pairs(&[], &[], &existing);
        let out = write_stack_into_params(block, &stack, &pairs, &existing);
        assert!(out.contains("V9_CACHE_LAYER69_NAME=Board"));
        assert!(out.contains("V9_CACHE_LAYER69_MECHENABLED=TRUE"));
        // Nothing backs a Layer Type on Mechanical 1, so the stale one is gone.
        assert!(!out.contains("V9_CACHE_LAYER69_MECHKIND="));
        // An untouched entry keeps its bytes...
        assert!(out.contains("V9_CACHE_LAYER83_MECHKIND=CourtyardTop"));
        // ...and its pair survives, because declaring a layer does not drop it.
        assert!(out.contains("MECHPAIR0L1=MECHANICAL15"));
        assert!(out.contains("MECHPAIR0L2=MECHANICAL16"));
    }

    /// Declaring what a layer already says must change nothing, byte for byte.
    ///
    /// Removing a field and re-appending it puts the same value back at the end
    /// of the block, which is a silent reordering of Altium's own layout. A
    /// library re-declared with its own stack is exactly this case, and must
    /// come out identical rather than merely equal in content.
    #[test]
    fn redeclaring_the_same_stack_is_a_byte_for_byte_no_op() {
        let block = "|FILENAME=x.PcbLib|V9_CACHE_LAYER83_ID={GUID}\
|V9_CACHE_LAYER83_NAME=Top Courtyard|V9_CACHE_LAYER83_LAYERID=16908303\
|V9_CACHE_LAYER83_USEDBYPRIMS=TRUE|V9_CACHE_LAYER83_MECHENABLED=TRUE\
|V9_CACHE_LAYER83_MECHKIND=CourtyardTop|V9_CACHE_LAYER84_ID={GUID}\
|V9_CACHE_LAYER84_NAME=Bottom Courtyard|V9_CACHE_LAYER84_LAYERID=16908304\
|V9_CACHE_LAYER84_USEDBYPRIMS=FALSE|V9_CACHE_LAYER84_MECHENABLED=TRUE\
|V9_CACHE_LAYER84_MECHKIND=CourtyardBottom|LAYERSET5FLIPBOARD=FALSE\
|MECHPAIR0L1=MECHANICAL15|MECHPAIR0L2=MECHANICAL16|RECORD=Board";
        let pairs = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let stack = layer_stack(&[], &pairs, &[]);
        let out = write_stack_into_params(block, &stack, &pairs, &pairs);
        assert_eq!(out, block, "an unchanged declaration must not move a token");
    }

    #[test]
    fn a_declared_pair_is_registered_inside_the_mechanical_set() {
        let block = "|FILENAME=x.PcbLib|LAYERSET5NAME=&Mechanical Layers|\
LAYERSET5FLIPBOARD=FALSE|RECORD=Board|BIGVISIBLEGRIDSIZE=0.000";
        let pairs = vec![pair("Courtyard", 15, 16, "CourtyardTop")];
        let stack = layer_stack(&[], &pairs, &[]);
        let out = write_stack_into_params(block, &stack, &pairs, &[]);
        let pair_at = out.find("|MECHPAIR0L1=MECHANICAL15").expect("pair");
        let flip_at = out.find("LAYERSET5FLIPBOARD=FALSE").expect("flip");
        let board_at = out.find("|RECORD=Board").expect("board");
        assert!(flip_at < pair_at && pair_at < board_at);
    }

    #[test]
    fn declaring_a_layer_keeps_every_other_pair() {
        let existing = vec![
            pair("Assembly", 13, 14, "AssemblyTop"),
            pair("Courtyard", 15, 16, "CourtyardTop"),
        ];
        let declared = vec![MechanicalLayer {
            number: 21,
            name: "Board Outline".to_string(),
            kind: None,
            enabled: true,
        }];
        let kept = resulting_pairs(&[], &declared, &existing);
        assert_eq!(kept, existing);
    }

    #[test]
    fn declaring_one_pair_replaces_only_that_pair() {
        let existing = vec![
            pair("Assembly", 13, 14, "AssemblyTop"),
            pair("Courtyard", 4, 5, "CourtyardTop"),
        ];
        let pairs = vec![pair("courtyard", 11, 12, "CourtyardTop")];
        let kept = resulting_pairs(&pairs, &[], &existing);
        // The name matches case-insensitively, so the old Courtyard pair is the
        // one replaced, and Assembly is untouched.
        assert_eq!(
            kept,
            vec![
                pair("Assembly", 13, 14, "AssemblyTop"),
                pair("courtyard", 11, 12, "CourtyardTop"),
            ]
        );
    }

    /// Altium's block starts with `|`; replacing the pairs must not add an
    /// empty token in front of it.
    #[test]
    fn replacing_the_pairs_keeps_the_leading_separator_single() {
        let block = "|A=1|MECHPAIR0L1=MECHANICAL1|MECHPAIR0L2=MECHANICAL2\
                     |LAYERSET5FLIPBOARD=x|B=2";
        let out = write_stack_into_params(
            block,
            &BTreeMap::new(),
            &[pair("New", 3, 4, "")],
            &[pair("Old", 1, 2, "")],
        );
        assert_eq!(
            out,
            "|A=1|LAYERSET5FLIPBOARD=x|MECHPAIR0L1=MECHANICAL3|MECHPAIR0L2=MECHANICAL4|B=2"
        );
    }

    /// The entry count is the file's word, not a promise: a count far past
    /// the stream yields only the entries the stream holds.
    #[test]
    fn a_layer_kind_count_past_the_stream_reads_only_what_is_there() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&0u32.to_le_bytes()); // signature
        bytes.extend_from_slice(&u32::MAX.to_le_bytes()); // count
        bytes.extend_from_slice(&0x0102_000Fu32.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&[0xAA; 5]); // a torn entry
        assert_eq!(decode_layer_kind_mapping(&bytes), vec![(0x0102_000F, 3)]);

        let mut huge_text = u32::MAX.to_le_bytes().to_vec();
        huge_text.extend_from_slice(&[0; 12]);
        assert!(decode_layer_kind_mapping(&huge_text).is_empty());
    }

    /// A declaration's kind is written as given: `None` is a plain layer even
    /// when its name spells out a Layer Type, so a stack read and declared
    /// back is the stack that was read.
    #[test]
    fn a_declared_kind_is_taken_literally() {
        let declared = [MechanicalLayer {
            number: 2,
            name: "Top Component Center".to_string(),
            kind: None,
            enabled: false,
        }];
        let stack = layer_stack(&declared, &[pair("Courtyard", 15, 16, "")], &[]);
        assert_eq!(stack[&2].kind, KindSpec::Clear);
        assert_eq!(stack[&15].kind, KindSpec::Clear);
        assert_eq!(stack[&16].kind, KindSpec::Clear);

        assert_eq!(default_mech_layer_kind("Top courtyard"), "CourtyardTop");
        assert_eq!(default_mech_layer_kind("Bottom 3D Body"), "3DBodyBottom");
        assert_eq!(default_mech_layer_kind("Top Notes"), "");
        assert_eq!(default_mech_layer_kind("Top Component Terminal"), "");
        assert_eq!(default_mech_layer_kind("Board Outline"), "");
    }

    /// Re-declaring the Layer Types a table already holds keeps Altium's bytes,
    /// signature included: Altium's signature is not ours to recompute.
    #[test]
    fn an_unchanged_layer_kind_table_keeps_its_bytes() {
        let mut altium = encode_layer_kind_mapping(&[(0x3a, 1), (0x3b, 2)]);
        altium[12..16].copy_from_slice(&0xA903_7FFBu32.to_le_bytes());
        let merged = merge_layer_kind_mapping(Some(&altium), &[(0x3b, 2)], &[]);
        assert_eq!(merged, altium);

        let changed = merge_layer_kind_mapping(Some(&altium), &[(0x3b, 3)], &[]);
        assert_eq!(
            decode_layer_kind_mapping(&changed),
            vec![(0x3a, 1), (0x3b, 3)]
        );
    }

    /// A layer the table has no `V9_CACHE_LAYER` entry for is named, not
    /// silently skipped.
    #[test]
    fn a_declared_layer_without_a_table_entry_is_reported() {
        let block = "|V9_CACHE_LAYER0_LAYERID=16908303|V9_CACHE_LAYER0_NAME=Mechanical 15";
        let stack = layer_stack(&[], &[pair("Courtyard", 15, 16, "CourtyardTop")], &[]);
        assert_eq!(layers_without_slot(block, &stack), vec![16]);
    }

    /// A declared name is written in the library's own code page, the one
    /// `mechanical_layers()` reads it back through, not forced to
    /// Windows-1252 (where `ł` would be a `?`).
    #[test]
    fn a_declared_name_is_written_in_the_library_code_page() {
        use crate::altium::pcblib::{Footprint, MechanicalLayer, PcbLib};

        let mut lib = PcbLib::new();
        lib.add(Footprint::new("FP"));
        lib.metadata.ansi_code_page = Some(1250);
        lib.set_mechanical_layers(vec![MechanicalLayer {
            number: 21,
            name: "Z\u{142}\u{105}cze".to_string(),
            kind: None,
            enabled: true,
        }]);
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).expect("write");
        buffer.set_position(0);
        let mut back = PcbLib::read(buffer).expect("read");

        let block = back.metadata.library_params.clone().expect("library data");
        assert!(
            block.windows(7).any(|w| w == b"=Z\xB3\xB9cze"),
            "the name's cp1250 bytes"
        );
        back.metadata.ansi_code_page = Some(1250);
        let layers = back.mechanical_layers();
        let layer = layers.iter().find(|l| l.number == 21).expect("M21");
        assert_eq!(layer.name, "Z\u{142}\u{105}cze");
    }

    /// `PCBLIB-FORMAT.md` §9.2: the V8 and V6 tables carry the same Layer Type
    /// as V9, so a kind set or cleared in V9 is set or cleared in all three.
    #[test]
    fn a_layer_type_is_written_in_all_three_tables() {
        let block = "|V9_CACHE_LAYER70_NAME=Top Assembly|V9_CACHE_LAYER70_LAYERID=16908290\
|V9_CACHE_LAYER70_MECHENABLED=TRUE|V9_CACHE_LAYER70_MECHKIND=AssemblyTop\
|V9_CACHE_LAYER77_NAME=Mechanical 9|V9_CACHE_LAYER77_LAYERID=16908297\
|V9_CACHE_LAYER77_MECHENABLED=FALSE\
|LAYER_V8_12NAME=Top Assembly|LAYER_V8_12LAYERID=16908290|LAYER_V8_12MECHENABLED=TRUE\
|LAYER_V8_12MECHKIND=AssemblyTop|LAYER_V8_19NAME=Mechanical 9|LAYER_V8_19LAYERID=16908297\
|LAYER_V8_19MECHENABLED=FALSE|LAYER58NAME=Top Assembly|LAYER58MECHENABLED=TRUE\
|LAYER58COPTHICK=1.4mil|LAYER58MECHKIND=AssemblyTop|LAYER58DIELTYPE=0\
|LAYER65NAME=Mechanical 9|LAYER65MECHENABLED=FALSE|LAYER65COPTHICK=1.4mil|LAYER65DIELTYPE=0";
        let mut stack = BTreeMap::new();
        stack.insert(2, spec("Mechanical 2", false, KindSpec::Clear));
        stack.insert(
            9,
            spec(
                "Top Assembly",
                true,
                KindSpec::Set("AssemblyTop".to_string()),
            ),
        );
        let out = write_stack_into_params(block, &stack, &[], &[]);

        for key in [
            "V9_CACHE_LAYER70_MECHKIND",
            "LAYER_V8_12MECHKIND",
            "LAYER58MECHKIND",
        ] {
            assert!(!out.contains(key), "{key} is cleared: {out}");
        }
        for (key, value) in [
            ("LAYER_V8_12NAME", "Mechanical 2"),
            ("LAYER58NAME", "Mechanical 2"),
            ("LAYER58MECHENABLED", "FALSE"),
            ("LAYER_V8_19NAME", "Top Assembly"),
            ("LAYER65MECHENABLED", "TRUE"),
        ] {
            assert!(
                out.contains(&format!("|{key}={value}|")),
                "{key}={value}: {out}"
            );
        }
        // A new kind goes where each table writes it.
        assert!(out.contains("|LAYER_V8_19MECHENABLED=TRUE|LAYER_V8_19MECHKIND=AssemblyTop|"));
        assert!(
            out.contains("|LAYER65COPTHICK=1.4mil|LAYER65MECHKIND=AssemblyTop|LAYER65DIELTYPE=0")
        );
        assert!(out.contains("|V9_CACHE_LAYER77_MECHKIND=AssemblyTop"));
    }

    /// A library whose blocks hold no V8 or V6 tables does not gain them.
    #[test]
    fn a_block_without_legacy_tables_gains_none() {
        let block = "|V9_CACHE_LAYER77_NAME=Mechanical 9|V9_CACHE_LAYER77_LAYERID=16908297";
        let mut stack = BTreeMap::new();
        stack.insert(
            9,
            spec(
                "Top Assembly",
                true,
                KindSpec::Set("AssemblyTop".to_string()),
            ),
        );
        let out = write_stack_into_params(block, &stack, &[], &[]);
        assert!(!out.contains("LAYER_V8_"));
        assert!(!out.contains("|LAYER65"));
    }

    #[test]
    fn the_keys_give_the_mapping_altium_would_build() {
        let block = "|V9_CACHE_LAYER70_LAYERID=16908290|V9_CACHE_LAYER70_MECHKIND=AssemblyTop\
|V9_CACHE_LAYER83_LAYERID=16908303|V9_CACHE_LAYER83_MECHKIND=CourtyardTop\
|V9_CACHE_LAYER77_LAYERID=16908297";
        assert_eq!(
            layer_kind_entries_from_keys(block),
            vec![
                (
                    layer_kind_id(2),
                    numeric_kind_from_mechkind("AssemblyTop").unwrap()
                ),
                (
                    layer_kind_id(15),
                    numeric_kind_from_mechkind("CourtyardTop").unwrap()
                ),
            ]
        );
    }
}
