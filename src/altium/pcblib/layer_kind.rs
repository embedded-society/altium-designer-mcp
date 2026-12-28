//! `LayerKind` mapping: the numeric layer-kind table stored in
//! `Library/LayerKindMapping/Data` and the friendly "Layer Type" names.
//!
//! # Storage format
//!
//! ```text
//! [u32 textLen][UTF-16LE "1.0\0"][u32 signature][u32 count][count × (u32 layerId, u32 kind)]
//! ```
//!
//! Each entry is 8 bytes (u32 LE layerId + u32 LE kind). `layerId` for a
//! mechanical layer `N`: `56 + N` when `N <= 16`, else `0x0400_0000 + N`.
//! For a new or changed table the writer computes MurmurHash2-32 (seed `0xDEADBEEF`, multiplier
//! `0x5BD1E995`) over a *packed* buffer of 5 bytes per entry (u32 LE layerId +
//! u8 kind), consumed as `ceil(n/4)` little-endian words with the final partial
//! word zero-filled (no `MurmurHash2` tail step); an empty table has signature 0.
//!
//! Unchanged tables retain their original bytes. Altium-authored libraries can
//! store different signatures for the same entries. Updates preserve the order
//! of surviving entries and append new ones.
//!
//! Sources for the layout include `AltiumSharp` (`PcbLibReader.ParseLayerKindMapping`
//! and `PcbLibWriter.WriteLayerKindMapping`) and Altium-authored `.PcbLib` and
//! `.PcbDoc` files, including a library with eight pairs across M9–M26.
//!
//! # Layer Type ↔ numeric kind
//!
//! Altium resolves a mechanical layer's Layer Type (its display group and name
//! in the View Configuration panel) from this table, *not* from the
//! `V9_CACHE_LAYER` `MECHKIND` strings. Writing pairs with an empty table makes
//! Altium fall back to "Mechanical N" names and leave the layers out of the
//! layer-type groups. Top/bottom kind numbers:
//!
//! | Layer Type | top | bottom |
//! |---|---|---|
//! | Assembly | 1 | 2 |
//! | Coating | 5 | 6 |
//! | Component Center | 7 | 8 |
//! | Component Outline | 9 | 10 |
//! | Courtyard | 11 | 12 |
//! | Designator | 13 | 14 |
//! | Dimensions | 16 | 17 |
//! | Glue Points | 19 | 20 |
//! | Gold Plating | 21 | 22 |
//! | Value | 23 | 24 |
//! | 3D Body | 26 | 27 |
//!
//! Single-layer Layer Types carry a number with no opposite side:
//!
//! | Layer Type | kind |
//! |---|---|
//! | Board | 4 |
//! | Assembly Notes | 3 |
//! | Fab Notes | 18 |
//! | Dimensions (legacy) | 15 |
//! | V-Cut | 25 |
//! | Route Tool Path | 28 |
//! | Sheet | 29 |
//!
//! Altium identifies Component Terminal by the layer name alone. It writes no
//! numeric kind for it. Kinds 5–8 and 19–22 are inferred from the Layer Type
//! dropdown order. The other values were observed in Altium-authored libraries.
//!
//! # Authoring strings
//!
//! `write_pcblib` accepts either a friendly Layer Type name (case-insensitive)
//! or the raw `MECHKIND` string. Friendly names without a side map to the
//! `{Type}Top` form (pairs are authored top-first; the writer derives the
//! bottom side). `N/A` (and empty) means no Layer Type.

use super::primitives::Layer;

/// One Altium Layer Type, with its top/bottom numeric kind numbers and the
/// `MECHKIND` strings the writer emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    /// No Layer Type (the mechanical layer keeps the plain `Mechanical N`
    /// name). No `MECHKIND` token and no `LayerKindMapping` entry.
    NoKind,
    Assembly,
    Coating,
    ComponentCenter,
    ComponentOutline,
    Courtyard,
    Designator,
    Dimensions,
    GluePoints,
    GoldPlating,
    Value,
    Body3D,
    /// Single-layer types: one layer, no opposite side. Their `MECHKIND` is
    /// the bare name and their kind number has no `+1` twin.
    Board,
    AssemblyNotes,
    FabNotes,
    DimensionLegacy,
    VCut,
    Sheet,
    RouteToolPath,
    /// A pair type whose kind is carried by the `V9_CACHE_LAYER` `MECHKIND`
    /// only — no `LayerKindMapping` entry in any Altium-authored file seen.
    ComponentTerminal,
}

impl LayerKind {
    /// Parses a friendly Layer Type name or `MECHKIND` string into a
    /// [`LayerKind`]. Case-insensitive; a bare friendly name (no `Top`/`Bottom`
    /// suffix) is accepted. `N/A`, `NA`, `None` and the empty string map to
    /// [`LayerKind::NoKind`]. Returns `None` for anything unknown.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let compact = input
            .trim()
            .replace([' ', '-', '_'], "")
            .to_ascii_lowercase();
        match compact.as_str() {
            "" | "na" | "n/a" | "none" => Some(Self::NoKind),
            "assembly" | "assemblytop" | "assemblybottom" => Some(Self::Assembly),
            "coating" | "coatingtop" | "coatingbottom" => Some(Self::Coating),
            "componentcenter" | "componentcentertop" | "componentcenterbottom" => {
                Some(Self::ComponentCenter)
            }
            "componentoutline" | "componentoutlinetop" | "componentoutlinebottom" => {
                Some(Self::ComponentOutline)
            }
            "courtyard" | "courtyardtop" | "courtyardbottom" => Some(Self::Courtyard),
            "designator" | "designatortop" | "designatorbottom" => Some(Self::Designator),
            "dimensions" | "dimensionstop" | "dimensionsbottom" => Some(Self::Dimensions),
            "gluepoints" | "gluepointstop" | "gluepointsbottom" => Some(Self::GluePoints),
            "goldplating" | "goldplatingtop" | "goldplatingbottom" => Some(Self::GoldPlating),
            "value" | "value3d" | "valuetop" | "valuebottom" => Some(Self::Value),
            "body" | "3dbody" | "3d" | "3dbodytop" | "3dbodybottom" => Some(Self::Body3D),
            "board" => Some(Self::Board),
            "assemblynotes" | "assemblynote" => Some(Self::AssemblyNotes),
            "fabnotes" | "fabnote" => Some(Self::FabNotes),
            "dimensionslegacy" => Some(Self::DimensionLegacy),
            "vcut" => Some(Self::VCut),
            "sheet" => Some(Self::Sheet),
            "routetoolpath" => Some(Self::RouteToolPath),
            "componentterminal" | "componentterminaltop" | "componentterminalbottom" => {
                Some(Self::ComponentTerminal)
            }
            _ => None,
        }
    }

    /// The `MECHKIND` string for the top side (e.g. `CourtyardTop`).
    #[must_use]
    pub const fn mechkind_top(self) -> &'static str {
        match self {
            Self::Assembly => "AssemblyTop",
            Self::Coating => "CoatingTop",
            Self::ComponentCenter => "ComponentCenterTop",
            Self::ComponentOutline => "ComponentOutlineTop",
            Self::Courtyard => "CourtyardTop",
            Self::Designator => "DesignatorTop",
            Self::Dimensions => "DimensionsTop",
            Self::GluePoints => "GluePointsTop",
            Self::GoldPlating => "GoldPlatingTop",
            Self::Value => "ValueTop",
            Self::Body3D => "3DBodyTop",
            // Altium writes no `MECHKIND` for `Component Terminal`: the layer's
            // NAME ("Top Component Terminal") is the whole declaration, and the
            // stream carries no `LayerKindMapping` entry either.
            Self::NoKind | Self::ComponentTerminal => "",
            Self::Board => "Board",
            Self::AssemblyNotes => "AssemblyNotes",
            Self::FabNotes => "FabNotes",
            Self::DimensionLegacy => "Dimensions",
            Self::VCut => "VCut",
            Self::Sheet => "Sheet",
            Self::RouteToolPath => "RouteToolPath",
        }
    }

    /// The `MECHKIND` string for the bottom side (e.g. `CourtyardBottom`).
    #[must_use]
    pub const fn mechkind_bottom(self) -> &'static str {
        match self {
            Self::Assembly => "AssemblyBottom",
            Self::Coating => "CoatingBottom",
            Self::ComponentCenter => "ComponentCenterBottom",
            Self::ComponentOutline => "ComponentOutlineBottom",
            Self::Courtyard => "CourtyardBottom",
            Self::Designator => "DesignatorBottom",
            Self::Dimensions => "DimensionsBottom",
            Self::GluePoints => "GluePointsBottom",
            Self::GoldPlating => "GoldPlatingBottom",
            Self::Value => "ValueBottom",
            Self::Body3D => "3DBodyBottom",
            // `Component Terminal` carries no `MECHKIND` on either side, and the
            // single-layer types have no second side.
            Self::NoKind
            | Self::ComponentTerminal
            | Self::Board
            | Self::AssemblyNotes
            | Self::FabNotes
            | Self::DimensionLegacy
            | Self::VCut
            | Self::Sheet
            | Self::RouteToolPath => "",
        }
    }

    /// Numeric kind of the top side for the `LayerKindMapping` table, or `None`
    /// for [`LayerKind::NoKind`].
    #[must_use]
    pub const fn numeric_kind_top(self) -> Option<u8> {
        match self {
            Self::Assembly => Some(1),
            Self::Coating => Some(5),
            Self::ComponentCenter => Some(7),
            Self::ComponentOutline => Some(9),
            Self::Courtyard => Some(11),
            Self::Designator => Some(13),
            Self::Dimensions => Some(16),
            Self::GluePoints => Some(19),
            Self::GoldPlating => Some(21),
            Self::Value => Some(23),
            Self::Body3D => Some(26),
            Self::Board => Some(4),
            Self::AssemblyNotes => Some(3),
            Self::FabNotes => Some(18),
            Self::DimensionLegacy => Some(15),
            Self::VCut => Some(25),
            Self::Sheet => Some(29),
            Self::RouteToolPath => Some(28),
            Self::NoKind | Self::ComponentTerminal => None,
        }
    }

    /// Numeric kind of the bottom side for the `LayerKindMapping` table, or
    /// `None` for [`LayerKind::NoKind`].
    #[must_use]
    pub const fn numeric_kind_bottom(self) -> Option<u8> {
        match self {
            Self::Assembly => Some(2),
            Self::Coating => Some(6),
            Self::ComponentCenter => Some(8),
            Self::ComponentOutline => Some(10),
            Self::Courtyard => Some(12),
            Self::Designator => Some(14),
            Self::Dimensions => Some(17),
            Self::GluePoints => Some(20),
            Self::GoldPlating => Some(22),
            Self::Value => Some(24),
            Self::Body3D => Some(27),
            // `Component Terminal` and the single-layer types have no second
            // side, and a bare layer has no Layer Type at all.
            Self::NoKind
            | Self::ComponentTerminal
            | Self::Board
            | Self::AssemblyNotes
            | Self::FabNotes
            | Self::DimensionLegacy
            | Self::VCut
            | Self::Sheet
            | Self::RouteToolPath => None,
        }
    }
}

/// The `MECHKIND` string for a `LayerKindMapping` numeric kind (11 →
/// `CourtyardTop`), or `None` for a number no Layer Type carries.
#[must_use]
pub fn mechkind_from_numeric(kind: u8) -> Option<&'static str> {
    const ALL: [LayerKind; 18] = [
        LayerKind::Assembly,
        LayerKind::Coating,
        LayerKind::ComponentCenter,
        LayerKind::ComponentOutline,
        LayerKind::Courtyard,
        LayerKind::Designator,
        LayerKind::Dimensions,
        LayerKind::GluePoints,
        LayerKind::GoldPlating,
        LayerKind::Value,
        LayerKind::Body3D,
        LayerKind::Board,
        LayerKind::AssemblyNotes,
        LayerKind::FabNotes,
        LayerKind::DimensionLegacy,
        LayerKind::VCut,
        LayerKind::Sheet,
        LayerKind::RouteToolPath,
    ];
    ALL.iter().find_map(|&k| {
        if k.numeric_kind_top() == Some(kind) {
            Some(k.mechkind_top())
        } else if k.numeric_kind_bottom() == Some(kind) {
            Some(k.mechkind_bottom())
        } else {
            None
        }
    })
}

/// Parses a `MECHKIND` string (which always carries a side) and returns the
/// `LayerKind` plus whether it is the bottom side. Friendly bare names default
/// to the top side.
#[must_use]
pub fn parse_mechkind_parts(mechkind: &str) -> Option<(LayerKind, bool)> {
    let compact = mechkind
        .trim()
        .replace([' ', '-', '_'], "")
        .to_ascii_lowercase();
    let bottom = compact.ends_with("bottom");
    let kind = LayerKind::parse(mechkind)?;
    if kind == LayerKind::NoKind {
        return None;
    }
    Some((kind, bottom))
}

/// Numeric kind number for a mechanical-layer `MECHKIND` string (e.g.
/// `CourtyardTop` → 11), or `None` when the string carries no layer type.
#[must_use]
pub fn numeric_kind_from_mechkind(mechkind: &str) -> Option<u8> {
    // At this point friendly names have been resolved. The stored token
    // without a side means the legacy single layer. The pair uses
    // DimensionsTop and DimensionsBottom.
    if mechkind.trim().eq_ignore_ascii_case("Dimensions") {
        return LayerKind::DimensionLegacy.numeric_kind_top();
    }
    let (kind, bottom) = parse_mechkind_parts(mechkind)?;
    if bottom {
        kind.numeric_kind_bottom()
    } else {
        kind.numeric_kind_top()
    }
}

/// Altium physical layer id for a mechanical layer number in the
/// `LayerKindMapping` table: `56 + N` for 1-16, `0x0400_0000 + N` for 17+.
///
/// Pinned by an Altium-authored library whose M23 reads kind 24 (Value bottom)
/// at id `0x0400_0016`: the entry is the layer number itself, not `N - 1`.
#[must_use]
pub const fn layer_kind_id(number: u8) -> u32 {
    if number <= 16 {
        56 + number as u32
    } else {
        0x0400_0000 + number as u32
    }
}

/// The alias `Layer` variants a pair name maps onto.
///
/// `None` when the pair type is not one of the Altium-aliased kinds (Assembly,
/// Courtyard, 3D Body) — the only pair types whose primitives use a dedicated
/// `Layer` variant instead of a `Mechanical N`.
#[must_use]
pub fn pair_alias_layers(name: &str) -> Option<(Layer, Layer)> {
    match name
        .trim()
        .replace([' ', '-', '_'], "")
        .to_ascii_lowercase()
        .as_str()
    {
        "assembly" => Some((Layer::TopAssembly, Layer::BottomAssembly)),
        "courtyard" => Some((Layer::TopCourtyard, Layer::BottomCourtyard)),
        "3dbody" | "body" => Some((Layer::Top3DBody, Layer::Bottom3DBody)),
        _ => None,
    }
}

/// MurmurHash2-32 (seed `0xDEADBEEF`) over the packed `LayerKindMapping` entry
/// buffer, matching `AltiumSharp`'s `PcbLayerKindMapping.ComputeSignature`.
/// Returns 0 for an empty table.
#[must_use]
pub fn layer_kind_mapping_signature(entries: &[(u32, u8)]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    if entries.is_empty() {
        return 0;
    }
    let mut buf = Vec::with_capacity(entries.len() * 5);
    for &(id, kind) in entries {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.push(kind);
    }
    let n = buf.len();
    let mut h = 0xdead_beefu32;
    let words = n.div_ceil(4);
    for i in 0..words {
        let mut k = 0u32;
        for b in 0..4 {
            let idx = i * 4 + b;
            if idx < n {
                k |= u32::from(buf[idx]) << (8 * b);
            }
        }
        k = k.wrapping_mul(M);
        k ^= k >> 24;
        k = k.wrapping_mul(M);
        h = h.wrapping_mul(M) ^ k;
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^= h >> 15;
    h
}

/// Encodes a populated `LayerKindMapping/Data` stream:
/// `[u32 textLen][UTF-16LE "1.0\0"][u32 signature][u32 count][entries...]`.
///
/// The encoder writes and hashes entries in the order supplied. A caller
/// updating an existing table preserves the order of its surviving entries.
#[must_use]
pub fn encode_layer_kind_mapping(entries: &[(u32, u8)]) -> Vec<u8> {
    let text16: Vec<u8> = "1.0\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = Vec::with_capacity(text16.len() + 12 + entries.len() * 8);
    #[allow(clippy::cast_possible_truncation)]
    out.extend_from_slice(&(text16.len() as u32).to_le_bytes());
    out.extend_from_slice(&text16);
    out.extend_from_slice(&layer_kind_mapping_signature(entries).to_le_bytes());
    #[allow(clippy::cast_possible_truncation)]
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for &(id, kind) in entries {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&u32::from(kind).to_le_bytes());
    }
    out
}

/// Resolves a primitive's layer onto a declared component layer pair.
///
/// Alias layers (`TopCourtyard`, `BottomAssembly`, `Top3DBody`, …) whose
/// Altium name matches the pair name ("Top Courtyard" → pair "Courtyard") are
/// redirected to the pair's layer numbers, so the primitives of a type live on
/// the declared pair instead of Altium's defaults (M2-M7). Non-alias and
/// unmatched layers pass through unchanged.
#[must_use]
pub fn resolve_pair_layer(layer: Layer, pairs: &[(Layer, Layer, u8, u8)]) -> Layer {
    for &(alias_top, alias_bottom, top_number, bottom_number) in pairs {
        if layer == alias_top {
            return layer_number_to_layer(top_number);
        }
        if layer == alias_bottom {
            return layer_number_to_layer(bottom_number);
        }
    }
    layer
}

/// `Layer::Mechanical{N}` for a 1-32 mechanical layer number. Panics on an
/// out-of-range number (the schema already bounds these to 1-32).
#[must_use]
fn layer_number_to_layer(number: u8) -> Layer {
    match number {
        1 => Layer::Mechanical1,
        2 => Layer::Mechanical2,
        3 => Layer::Mechanical3,
        4 => Layer::Mechanical4,
        5 => Layer::Mechanical5,
        6 => Layer::Mechanical6,
        7 => Layer::Mechanical7,
        8 => Layer::Mechanical8,
        9 => Layer::Mechanical9,
        10 => Layer::Mechanical10,
        11 => Layer::Mechanical11,
        12 => Layer::Mechanical12,
        13 => Layer::Mechanical13,
        14 => Layer::Mechanical14,
        15 => Layer::Mechanical15,
        16 => Layer::Mechanical16,
        17 => Layer::Mechanical17,
        18 => Layer::Mechanical18,
        19 => Layer::Mechanical19,
        20 => Layer::Mechanical20,
        21 => Layer::Mechanical21,
        22 => Layer::Mechanical22,
        23 => Layer::Mechanical23,
        24 => Layer::Mechanical24,
        25 => Layer::Mechanical25,
        26 => Layer::Mechanical26,
        27 => Layer::Mechanical27,
        28 => Layer::Mechanical28,
        29 => Layer::Mechanical29,
        30 => Layer::Mechanical30,
        31 => Layer::Mechanical31,
        32 => Layer::Mechanical32,
        _ => panic!("mechanical layer number out of range: {number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_of_every_pair_map_to_their_own_numbers() {
        for (name, token, top, bottom) in [
            ("Assembly", "Assembly", 1, 2),
            ("Coating", "Coating", 5, 6),
            ("Component Center", "ComponentCenter", 7, 8),
            ("Component Outline", "ComponentOutline", 9, 10),
            ("Courtyard", "Courtyard", 11, 12),
            ("Designator", "Designator", 13, 14),
            ("Dimensions", "Dimensions", 16, 17),
            ("Glue Points", "GluePoints", 19, 20),
            ("Gold-Plating", "GoldPlating", 21, 22),
            ("Value", "Value", 23, 24),
            ("3D Body", "3DBody", 26, 27),
        ] {
            let kind = LayerKind::parse(name).unwrap();
            assert_eq!(kind.mechkind_top(), format!("{token}Top"));
            assert_eq!(kind.mechkind_bottom(), format!("{token}Bottom"));
            for (raw, side, expected) in [
                (kind.mechkind_top(), false, top),
                (kind.mechkind_bottom(), true, bottom),
            ] {
                assert_eq!(
                    parse_mechkind_parts(&raw.to_ascii_lowercase()),
                    Some((kind, side))
                );
                assert_eq!(numeric_kind_from_mechkind(raw), Some(expected), "{raw}");
            }
        }
    }

    #[test]
    fn single_layer_tokens_have_no_mirrored_kind() {
        for (name, raw, id) in [
            ("Board", "Board", 4),
            ("Assembly Notes", "AssemblyNotes", 3),
            ("Fab Notes", "FabNotes", 18),
            ("Dimensions Legacy", "Dimensions", 15),
            ("V-Cut", "VCut", 25),
            ("Sheet", "Sheet", 29),
            ("Route Tool Path", "RouteToolPath", 28),
        ] {
            let kind = LayerKind::parse(name).unwrap();
            assert_eq!(kind.mechkind_top(), raw);
            assert_eq!(numeric_kind_from_mechkind(raw), Some(id));
            assert_eq!(kind.mechkind_bottom(), "");
            assert_eq!(kind.numeric_kind_bottom(), None);
        }
    }

    #[test]
    fn both_aliases_resolve_across_the_whole_mechanical_stack() {
        use super::super::writer::mechanical_number;
        let (top, bottom) = pair_alias_layers("3D Body").unwrap();
        for n in 1..=32 {
            let pairs = [(top, bottom, n, 33 - n)];
            assert_eq!(mechanical_number(resolve_pair_layer(top, &pairs)), Some(n));
            assert_eq!(
                mechanical_number(resolve_pair_layer(bottom, &pairs)),
                Some(33 - n)
            );
        }
    }

    #[test]
    fn parses_friendly_names_and_mechkinds() {
        assert_eq!(LayerKind::parse("Courtyard"), Some(LayerKind::Courtyard));
        assert_eq!(LayerKind::parse("CourtyardTop"), Some(LayerKind::Courtyard));
        assert_eq!(
            LayerKind::parse("courtyardBottom"),
            Some(LayerKind::Courtyard)
        );
        assert_eq!(
            LayerKind::parse("Component Center"),
            Some(LayerKind::ComponentCenter)
        );
        assert_eq!(LayerKind::parse("3D Body"), Some(LayerKind::Body3D));
        assert_eq!(LayerKind::parse("Value3D"), Some(LayerKind::Value));
        assert_eq!(LayerKind::parse("Body"), Some(LayerKind::Body3D));
        assert_eq!(LayerKind::parse(""), Some(LayerKind::NoKind));
        assert_eq!(LayerKind::parse("N/A"), Some(LayerKind::NoKind));
        assert_eq!(LayerKind::parse("Bogus"), None);
    }

    #[test]
    fn mechkind_strings_are_canonical() {
        assert_eq!(LayerKind::Courtyard.mechkind_top(), "CourtyardTop");
        assert_eq!(LayerKind::Courtyard.mechkind_bottom(), "CourtyardBottom");
        assert_eq!(LayerKind::Assembly.numeric_kind_top(), Some(1));
        assert_eq!(LayerKind::Assembly.numeric_kind_bottom(), Some(2));
        assert_eq!(LayerKind::Courtyard.numeric_kind_top(), Some(11));
        assert_eq!(LayerKind::Body3D.numeric_kind_bottom(), Some(27));
        assert_eq!(LayerKind::NoKind.numeric_kind_top(), None);
    }

    #[test]
    fn numeric_kind_from_mechkind_string() {
        assert_eq!(numeric_kind_from_mechkind("CourtyardTop"), Some(11));
        assert_eq!(numeric_kind_from_mechkind("CourtyardBottom"), Some(12));
        assert_eq!(numeric_kind_from_mechkind("3DBodyBottom"), Some(27));
        assert_eq!(numeric_kind_from_mechkind(""), None);
    }

    #[test]
    fn layer_kind_ids_follow_altium_ranges() {
        assert_eq!(layer_kind_id(1), 57);
        assert_eq!(layer_kind_id(13), 69);
        assert_eq!(layer_kind_id(16), 72);
        // 17+ carries the layer number itself: an Altium-authored library puts
        // Value bottom (kind 24) on M23 at id 0x0400_0017.
        assert_eq!(layer_kind_id(17), 0x0400_0011);
        assert_eq!(layer_kind_id(23), 0x0400_0017);
        assert_eq!(layer_kind_id(24), 0x0400_0018);
    }

    /// The single-layer and less common Layer Types, every number read out of
    /// an Altium-authored library's `LayerKindMapping` stream.
    #[test]
    fn kinds_match_the_reference_library_table() {
        for (kind, number) in [
            (LayerKind::Board, 4),
            (LayerKind::AssemblyNotes, 3),
            (LayerKind::FabNotes, 18),
            (LayerKind::DimensionLegacy, 15),
            (LayerKind::VCut, 25),
            (LayerKind::RouteToolPath, 28),
            (LayerKind::Sheet, 29),
        ] {
            assert_eq!(kind.numeric_kind_top(), Some(number), "{kind:?}");
        }
        // `Component Terminal` is a type Altium names but never gives a
        // `MECHKIND` or a table entry.
        assert_eq!(LayerKind::ComponentTerminal.mechkind_top(), "");
        assert_eq!(LayerKind::ComponentTerminal.numeric_kind_top(), None);
        assert_eq!(
            LayerKind::parse("Component Terminal"),
            Some(LayerKind::ComponentTerminal)
        );
    }

    #[test]
    fn signature_matches_altiumsharp_vectors() {
        assert_eq!(layer_kind_mapping_signature(&[]), 0);
        // Vectors from AltiumSharp LayerKindSignatureTests:
        // Map((65, 25), (64, 28)) -> 0x608D2A5D
        assert_eq!(
            layer_kind_mapping_signature(&[(65, 25), (64, 28)]),
            0x608d_2a5d
        );
    }

    #[test]
    fn encoded_mapping_keeps_the_order_it_was_given() {
        let bytes = encode_layer_kind_mapping(&[(72, 12), (71, 11)]);
        let tl = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let count_pos = 4 + tl + 4;
        let count =
            u32::from_le_bytes(bytes[count_pos..count_pos + 4].try_into().unwrap()) as usize;
        assert_eq!(count, 2);
        let mut pos = count_pos + 4;
        let mut entries = Vec::new();
        for _ in 0..count {
            let id = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
            let kind = u8::try_from(u32::from_le_bytes(
                bytes[pos + 4..pos + 8].try_into().unwrap(),
            ))
            .unwrap();
            entries.push((id, kind));
            pos += 8;
        }
        // The encoded entries retain the caller's order.
        assert_eq!(entries, vec![(72, 12), (71, 11)]);
    }

    #[test]
    fn resolve_pair_layer_redirects_aliases() {
        use Layer::*;
        let pairs = vec![
            (TopCourtyard, BottomCourtyard, 15u8, 16u8),
            (TopAssembly, BottomAssembly, 13u8, 14u8),
        ];
        assert_eq!(resolve_pair_layer(TopCourtyard, &pairs), Mechanical15);
        assert_eq!(resolve_pair_layer(BottomCourtyard, &pairs), Mechanical16);
        assert_eq!(resolve_pair_layer(TopAssembly, &pairs), Mechanical13);
        assert_eq!(resolve_pair_layer(BottomAssembly, &pairs), Mechanical14);
        assert_eq!(resolve_pair_layer(TopOverlay, &pairs), TopOverlay);
        assert_eq!(resolve_pair_layer(Mechanical9, &pairs), Mechanical9);
    }
}
