//! A library's font table (`SCHLIB-FORMAT.md` §4.1, §4.2) and the moving of
//! a symbol between libraries: every `FontID` of a component refers to its
//! own library's table, so a symbol copied into another library has its
//! font ids remapped into that library's table, which gains the fonts it
//! lacks.

use std::collections::HashMap;

use super::{SchLib, Symbol};

/// One font of a font table, by the values `SCHDOC-FORMAT.md` §6.31.2 gives
/// it; absent flags are off and an absent rotation is 0.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // the four style flags of §6.31.2
struct Font {
    size: String,
    rotation: String,
    underline: bool,
    italic: bool,
    bold: bool,
    strike_out: bool,
    name: String,
}

/// The per-font keys without their number, in the order Altium writes them.
const FONT_KEYS: [&str; 7] = [
    "Size",
    "Rotation",
    "Underline",
    "Italic",
    "Bold",
    "StrikeOut",
    "FontName",
];

/// A header segment's key, without a `%UTF8%` prefix, and its value.
fn split(segment: &str) -> (&str, &str) {
    let (key, value) = segment.split_once('=').unwrap_or((segment, ""));
    let key = key
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("%UTF8%"))
        .map_or(key, |_| &key[6..]);
    (key, value)
}

/// Whether `key` is a font-table key (`FontIdCount` or a per-font key with a
/// number).
fn is_font_key(key: &str) -> bool {
    if key.eq_ignore_ascii_case("FontIdCount") {
        return true;
    }
    FONT_KEYS.iter().any(|stem| {
        key.get(..stem.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(stem))
            && key.len() > stem.len()
            && key[stem.len()..].bytes().all(|b| b.is_ascii_digit())
    })
}

/// The font table of a header given as its segments (wire form), by id
/// (1-based; index 0 is font 1). Read by key name and number, in any order
/// (§4.1).
fn font_table(segments: &[String]) -> Vec<Font> {
    let fields: HashMap<String, &str> = segments
        .iter()
        .filter_map(|s| s.split_once('='))
        .map(|(k, v)| (k.to_ascii_lowercase(), v))
        .collect();
    let count = fields
        .get("fontidcount")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(segments.len());
    (1..=count)
        .map(|k| {
            let get = |stem: &str| fields.get(&format!("{stem}{k}")).copied();
            let flag = |stem: &str| get(stem).is_some_and(|v| v.eq_ignore_ascii_case("T"));
            Font {
                size: get("size").unwrap_or("10").trim().to_string(),
                rotation: get("rotation").unwrap_or("0").trim().to_string(),
                underline: flag("underline"),
                italic: flag("italic"),
                bold: flag("bold"),
                strike_out: flag("strikeout"),
                name: super::reader::field_text(
                    get("fontname"),
                    fields.get(&format!("%utf8%fontname{k}")).copied(),
                )
                .unwrap_or_default(),
            }
        })
        .collect()
}

/// The header segments of font `k`, in the order of §4.1, keys in upper
/// case when `upper`.
fn font_segments(font: &Font, k: usize, upper: bool) -> Vec<String> {
    let key = |stem: &str| {
        let key = format!("{stem}{k}");
        if upper {
            key.to_ascii_uppercase()
        } else {
            key
        }
    };
    let mut out = vec![format!("{}={}", key("Size"), font.size)];
    if font.rotation != "0" {
        out.push(format!("{}={}", key("Rotation"), font.rotation));
    }
    for (stem, on) in [
        ("Underline", font.underline),
        ("Italic", font.italic),
        ("Bold", font.bold),
        ("StrikeOut", font.strike_out),
    ] {
        if on {
            out.push(format!("{}=T", key(stem)));
        }
    }
    let name = key("FontName");
    if crate::altium::needs_utf8_twin(&font.name) {
        out.push(format!(
            "%UTF8%{name}={}",
            crate::altium::utf8_twin_value(&font.name)
        ));
        out.push(String::new());
        out.push(String::new());
        out.push(format!(
            "{name}={}",
            crate::altium::plain_text_value(&font.name)
        ));
    } else {
        out.push(format!("{name}={}", font.name));
    }
    out
}

impl SchLib {
    /// The library's header segments, materialised from the template a
    /// library built in memory is written with when it has none yet.
    fn header_segments(&mut self) -> &mut Vec<String> {
        if self.file_header.is_empty() {
            let unique_id = self
                .unique_id
                .get_or_insert_with(crate::util::generate_unique_id)
                .clone();
            self.file_header = super::writer::file_header_template(&unique_id, 1);
        }
        &mut self.file_header
    }

    /// The id of `font` in this library's table, adding it when the table
    /// lacks it.
    fn font_id_for(&mut self, font: &Font) -> usize {
        let table = font_table(self.header_segments());
        if let Some(i) = table.iter().position(|f| f == font) {
            return i + 1;
        }
        let k = table.len() + 1;
        let segments = self.header_segments();
        let upper = segments.iter().any(|s| split(s).0 == "WEIGHT");
        let end = segments
            .iter()
            .rposition(|s| is_font_key(split(s).0) && !s.is_empty())
            .map_or(segments.len(), |i| i + 1);
        segments.splice(end..end, font_segments(font, k, upper));
        let mut has_count = false;
        for segment in segments.iter_mut() {
            if let Some((key, _)) = segment.split_once('=') {
                if key.eq_ignore_ascii_case("FontIdCount") {
                    *segment = format!("{key}={k}");
                    has_count = true;
                }
            }
        }
        if !has_count {
            let at = end.min(segments.len());
            segments.insert(
                at,
                format!("{}={k}", if upper { "FONTIDCOUNT" } else { "FontIdCount" }),
            );
        }
        k
    }

    /// Remaps every `FontID` of `symbol`, which refers to `source`'s font
    /// table, into this library's table, adding the fonts it lacks
    /// (`SCHLIB-FORMAT.md` §4.2: a `FontID` refers to the library's own
    /// table). Covers parameters, labels, text frames, the designator, the
    /// pins' custom name and designator fonts (`PinTextData`, §8.5) and the
    /// records the pins own. An id `source` has no font for is left as it is,
    /// and so is one whose new id a one-byte field cannot hold.
    pub fn import_symbol_fonts(&mut self, symbol: &mut Symbol, source: &Self) {
        let source_table = font_table(if source.file_header.is_empty() {
            &[]
        } else {
            &source.file_header
        });
        let source_table = if source_table.is_empty() {
            font_table(&super::writer::file_header_template("", 1))
        } else {
            source_table
        };
        let mut map: HashMap<usize, usize> = HashMap::new();
        let mut remap = |lib: &mut Self, id: usize| remap_font_id(lib, &mut map, &source_table, id);
        let narrow = |id: u8, new: usize| u8::try_from(new).unwrap_or(id);
        for p in &mut symbol.parameters {
            p.font_id = narrow(p.font_id, remap(self, usize::from(p.font_id)));
        }
        for l in &mut symbol.labels {
            l.font_id = narrow(l.font_id, remap(self, usize::from(l.font_id)));
        }
        for t in &mut symbol.text_frames {
            t.font_id = narrow(t.font_id, remap(self, usize::from(t.font_id)));
        }
        let records = std::iter::once(&mut symbol.designator_params).chain(
            symbol
                .pins
                .iter_mut()
                .flat_map(|p| p.owned_records.iter_mut()),
        );
        for record in records {
            for (key, value) in record.iter_mut() {
                if key.eq_ignore_ascii_case("FontID") {
                    if let Ok(id) = value.trim().parse::<usize>() {
                        *value = remap(self, id).to_string();
                    }
                }
            }
        }
        for pin in &mut symbol.pins {
            for text in [&mut pin.name_text, &mut pin.designator_text] {
                if text.conglomerate & 0x10 != 0 {
                    let new = remap(self, usize::from(text.font_id));
                    text.font_id = u16::try_from(new).unwrap_or(text.font_id);
                }
            }
        }
    }
}

/// The new id of source font `id` (see [`SchLib::import_symbol_fonts`]),
/// through and into `map`.
fn remap_font_id(
    lib: &mut SchLib,
    map: &mut HashMap<usize, usize>,
    source_table: &[Font],
    id: usize,
) -> usize {
    if let Some(&new) = map.get(&id) {
        return new;
    }
    let new = id
        .checked_sub(1)
        .and_then(|i| source_table.get(i))
        .map_or(id, |font| lib.font_id_for(font));
    map.insert(id, new);
    new
}
