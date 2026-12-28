//! `SchLib` read/parse path: the `impl SchLib` methods (incl. the public
//! `read` entry) that decode an OLE compound document into a library. Split
//! out of `mod.rs` for navigability; same `impl SchLib`.

use cfb::CompoundFile;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};

use super::{pin_aux, reader, storage, AltiumError, AltiumResult, ReadWarnings, SchLib, Symbol};
use crate::altium::inflate::Budget;

impl ReadWarnings {
    /// An absent optional stream is ordinary. Losing an existing one to a
    /// read error makes the library unsafe to rewrite.
    fn read_stream<R: Read + Seek>(
        &mut self,
        cfb: &mut CompoundFile<R>,
        path: &str,
    ) -> Option<Vec<u8>> {
        let bytes = crate::altium::read_stream_opt(cfb, path);
        if bytes.is_none() && cfb.is_stream(path) {
            self.report(path, format_args!("could not read the stream"));
        }
        bytes
    }
}

impl SchLib {
    /// Reads a `SchLib` from any reader implementing `Read + Seek`.
    /// Inspect [`Self::read_warnings`] for records that could not be retained.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be parsed.
    pub fn read<R: Read + Seek>(reader: R) -> AltiumResult<Self> {
        Self::read_with_budget(reader, Budget::default())
    }

    /// [`Self::read`], inflating the library's compressed streams within
    /// `budget`.
    pub(crate) fn read_with_budget<R: Read + Seek>(
        reader: R,
        budget: Budget,
    ) -> AltiumResult<Self> {
        let mut cfb = crate::altium::open_ole(reader)?;
        // Pascal strings and untwinned text are in the ANSI code page of the
        // machine that wrote the file (`SCHLIB-FORMAT.md` §3.3, §7.3), which
        // the file does not name (§16): it is detected from the header's
        // twinned names, and everything below reads through it.
        let code_page = Self::detect_code_page(&mut cfb);
        let encoding = code_page
            .and_then(crate::altium::ansi_encoding_for)
            .unwrap_or_else(crate::altium::current_ansi_encoding);
        let mut lib =
            crate::altium::with_ansi_encoding(encoding, || Self::read_scoped(cfb, budget))?;
        lib.ansi_code_page = code_page;
        Ok(lib)
    }

    /// The ANSI code page the library was written in, from every header
    /// name or description (`LibRef<n>`, `CompDescr<n>`) that carries a
    /// `%UTF8%` twin beside its plain ANSI value; `None` without such
    /// evidence (see [`crate::altium::detect_ansi_code_page`]).
    fn detect_code_page<R: Read + Seek>(cfb: &mut CompoundFile<R>) -> Option<u32> {
        let header = read_file_header(cfb).ok()?;
        let fields: HashMap<String, &str> = header
            .segments
            .iter()
            .filter_map(|segment| segment.split_once('='))
            .map(|(key, value)| (key.to_ascii_lowercase(), value))
            .collect();
        let pairs: Vec<(String, String)> = fields
            .iter()
            .filter_map(|(key, plain)| {
                let twin = fields.get(&format!("%utf8%{key}"))?;
                Some((
                    crate::altium::decode_utf8_param_value(twin),
                    (*plain).to_string(),
                ))
            })
            .collect();
        crate::altium::detect_ansi_code_page(&pairs)
    }

    /// [`Self::read_with_budget`] inside the library's ANSI scope.
    fn read_scoped<R: Read + Seek>(
        mut cfb: CompoundFile<R>,
        mut budget: Budget,
    ) -> AltiumResult<Self> {
        let mut lib = Self::new();
        let warnings = &mut lib.read_warnings;

        // Read FileHeader to get component list
        let header = read_file_header(&mut cfb)?;
        lib.unique_id.clone_from(&header.unique_id);
        lib.file_header.clone_from(&header.segments);

        // Components are discovered by walking the storages that actually hold a
        // `Data` stream, with the FileHeader's LibRef list used for ordering
        // and to detect missing components.
        //
        // The header cannot be trusted for lookup: it is a Windows-1252 parameter
        // block, while a CFB storage name is UTF-16, so for a name outside that
        // code page the two carry different bytes and no header entry matches any
        // storage. Altium writes the name's raw UTF-8 bytes into the header and
        // widens those same bytes through the machine's ANSI code page for the
        // storage name, so the mapping also depends on the locale that authored
        // the file. Enumerating storages sidesteps all of it.
        let storages: Vec<String> = cfb
            .read_root_storage()
            .filter(cfb::Entry::is_storage)
            .map(|entry| entry.name().to_string())
            .filter(|name| cfb.is_stream(format!("/{name}/Data")))
            .collect();

        // Every storage is read first, so ordering can go by the name each
        // symbol's own Data stream declares (its LibReference) — the same
        // bytes the header lists it under, whatever locale authored the file.
        let mut read: Vec<(String, Symbol)> = Vec::with_capacity(storages.len());
        for comp_name in storages {
            let Some(data) = warnings.read_stream(&mut cfb, &format!("{comp_name}/Data")) else {
                continue;
            };

            let mut symbol = Symbol::new(&comp_name);
            // Remember the storage so a rewrite keeps the symbol where Altium
            // looks for it, whatever name the Data stream turns out to carry.
            symbol.storage_name = Some(comp_name.clone());
            symbol.description = header
                .component_descriptions
                .get(&comp_name)
                .cloned()
                .unwrap_or_default();

            let skipped_pins =
                reader::parse_data_stream_with_warnings(&mut symbol, &data, &comp_name, warnings);
            let adopted = apply_pin_aux_streams(
                &mut cfb,
                &comp_name,
                &mut symbol,
                &skipped_pins,
                &mut budget,
                warnings,
            )?;
            carry_extra_streams(&mut cfb, &comp_name, &mut symbol, &adopted, warnings);
            read.push((comp_name, symbol));
        }

        // Header order first (so `list_components` keeps the library's own
        // ordering), then any storage the header does not mention. A header
        // name is matched to a symbol by the name its Data stream declares;
        // failing that, to a storage as-is (ASCII names), through its wire
        // form (a non-Windows-1252 name is stored under its UTF-8 bytes one
        // char per byte), or through the root SectionKeys stream (a name
        // past the 31-unit storage cap is stored truncated, and SectionKeys
        // is the authoritative map back). An Altium file authored on another
        // locale widens its storage names through a code page we cannot
        // reconstruct, which is why the declared name comes first.
        lib.section_keys_read = warnings.read_stream(&mut cfb, "/SectionKeys");
        // Root streams nothing here reads are kept for the rewrite
        // (`SCHLIB-FORMAT.md` §14.5), except the third-party placeholder
        // `\x01Sh33tJ5`, which readers ignore (§2.2).
        let root_streams: Vec<String> = cfb
            .read_root_storage()
            .filter(cfb::Entry::is_stream)
            .map(|entry| entry.name().to_string())
            .filter(|name| {
                !["FileHeader", "Storage", "SectionKeys", "\u{1}Sh33tJ5"]
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(name))
            })
            .collect();
        for name in root_streams {
            if let Some(bytes) = warnings.read_stream(&mut cfb, &format!("/{name}")) {
                lib.root_streams.push((name, bytes));
            }
        }
        let section_keys = lib
            .section_keys_read
            .as_deref()
            .map(section_keys_map)
            .unwrap_or_default();
        lib.aliases = read_aliases(&mut cfb, &read, warnings);
        let order = order_by_header(&header, &read, &section_keys, &lib.aliases, warnings);

        let mut slots: Vec<Option<Symbol>> = read.into_iter().map(|(_, s)| Some(s)).collect();
        for i in order {
            if let Some(mut symbol) = slots[i].take() {
                if let Some(aliases) = header
                    .component_aliases
                    .get(&crate::altium::folded_name(&symbol.name))
                {
                    symbol.aliases.clone_from(aliases);
                }
                // Keyed by the symbol's actual name (from LibReference), which
                // handles long names truncated in the OLE storage path.
                if let Some(previous) = lib.symbols.insert(symbol.name.clone(), symbol) {
                    warnings.report(
                        &previous.name,
                        format_args!("duplicate symbol name in two Data streams"),
                    );
                }
            }
        }

        if let Some(raw) = warnings.read_stream(&mut cfb, "/Storage") {
            let icons = storage::read_icon_storage(&raw, &mut budget, warnings)?;
            let images = lib
                .symbols
                .values_mut()
                .flat_map(|symbol| &mut symbol.images)
                .filter(|image| image.embed_image)
                .collect();
            attach_images(images, icons, &mut budget, warnings)?;
        }

        // What this crate would build for the symbols as read — the header's
        // component list and the SectionKeys stream: while the symbols still
        // build the same, Altium's own bytes are replayed.
        let symbols: Vec<&Symbol> = lib.symbols.values().collect();
        lib.file_header_list_basis = super::writer::component_list_segments(&symbols);
        let ole_names = Self::storage_plan(&symbols);
        lib.section_keys_basis = Self::section_keys_stream(&symbols, &ole_names);

        Ok(lib)
    }
}

/// AD24 stores a bitmap once, even when several symbols reference it.
/// Keep positional lookup for numeric keys and older writers that put
/// one entry per image under repeated names.
fn attach_images(
    images: Vec<&mut super::Image>,
    mut icons: Vec<storage::Icon>,
    budget: &mut Budget,
    warnings: &mut ReadWarnings,
) -> AltiumResult<()> {
    let by_name: HashMap<_, _> = icons
        .iter()
        .enumerate()
        .filter(|(_, icon)| !icon.name.is_empty())
        .map(|(i, icon)| (icon.name.as_str(), i))
        .collect();
    // A positional writer uses the exact keys "0", "1", ... . A file
    // named "1" must not steal the second image. When there are fewer
    // entries than references, a numeric name can still be a shared key.
    let positional = images.len() == icons.len()
        && icons
            .iter()
            .enumerate()
            .all(|(i, icon)| icon.name == i.to_string());
    let named = !positional
        && by_name.len() == icons.len()
        && images
            .iter()
            .any(|img| by_name.contains_key(storage::icon_key(&img.file_name).as_str()));
    let mut uses = vec![0_usize; icons.len()];
    let mut matches = Vec::with_capacity(images.len());
    for (ordinal, image) in images.into_iter().enumerate() {
        let index = if named {
            by_name
                .get(storage::icon_key(&image.file_name).as_str())
                .copied()
        } else {
            (ordinal < icons.len()).then_some(ordinal)
        };
        if let Some(i) = index {
            uses[i] += 1;
            matches.push((image, i));
        } else {
            warnings.report(
                "/Storage",
                format_args!("missing bitmap for embedded image {ordinal}"),
            );
        }
    }
    if uses.contains(&0) {
        warnings.report("/Storage", format_args!("unreferenced embedded image data"));
    }
    // Keep compressed bytes only if this writer would produce a different
    // stream. Compare once per stored bitmap, even for many references.
    for icon in &mut icons {
        if storage::zlib_compress(&icon.data).ok().as_ref() == Some(&icon.compressed) {
            icon.compressed.clear();
        }
    }
    for (image, i) in matches {
        let icon = &mut icons[i];
        if icon.data.is_empty() {
            continue;
        }
        uses[i] -= 1;
        if uses[i] == 0 {
            image.image_data = Some(std::mem::take(&mut icon.data));
            if !icon.compressed.is_empty() {
                image.image_compressed = Some(std::mem::take(&mut icon.compressed));
            }
        } else {
            budget.account_copy(icon.data.len().saturating_add(icon.compressed.len()))?;
            image.image_data = Some(icon.data.clone());
            if !icon.compressed.is_empty() {
                image.image_compressed = Some(icon.compressed.clone());
            }
        }
    }
    Ok(())
}

/// Every root storage holding no `Data` stream, carried verbatim with the
/// symbol its `Redirection` names (see `SchLib::aliases`).
fn read_aliases<R: Read + Seek>(
    cfb: &mut CompoundFile<R>,
    read: &[(String, Symbol)],
    warnings: &mut ReadWarnings,
) -> Vec<super::Alias> {
    let storages: Vec<String> = cfb
        .read_root_storage()
        .filter(cfb::Entry::is_storage)
        .map(|entry| entry.name().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    let mut aliases = Vec::new();
    for storage in storages {
        if cfb.is_stream(format!("/{storage}/Data")) {
            continue;
        }
        let names: Vec<String> = cfb
            .read_storage(format!("/{storage}"))
            .map(|entries| {
                entries
                    .filter(cfb::Entry::is_stream)
                    .map(|entry| entry.name().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let streams: Vec<(String, Vec<u8>)> = names
            .into_iter()
            .filter_map(|name| {
                warnings
                    .read_stream(cfb, &format!("{storage}/{name}"))
                    .map(|bytes| (name, bytes))
            })
            .collect();
        let section_name = streams
            .iter()
            .find(|(name, _)| name == "Redirection")
            .and_then(|(_, bytes)| redirection_section(bytes));
        let target = section_name.as_ref().and_then(|section| {
            read.iter()
                .find(|(stored, _)| stored == section)
                .map(|(_, symbol)| symbol.name.clone())
        });
        aliases.push(super::Alias {
            storage,
            section_name,
            target,
            streams,
        });
    }
    aliases
}

/// The `SectionName` a `Redirection` stream names.
fn redirection_section(bytes: &[u8]) -> Option<String> {
    let (block, _) = crate::altium::framing::read_block(bytes, 0)?;
    let text = crate::altium::decode_windows1252(block.strip_suffix(&[0x00]).unwrap_or(block));
    crate::altium::parse_pipe_params(&text)
        .get("sectionname")
        .filter(|name| !name.is_empty())
        .cloned()
}

/// The order to place the symbols read from the storages in: header order
/// first, matching each header name to a symbol by the name its Data
/// stream declares (case-insensitively; a case-duplicate takes the next
/// unclaimed one in storage order), failing that to a storage as-is, through
/// the name's wire form, or through `SectionKeys`; then every storage the
/// header does not mention, in storage order.
fn order_by_header(
    header: &FileHeader,
    read: &[(String, Symbol)],
    section_keys: &HashMap<String, String>,
    aliases: &[super::Alias],
    warnings: &mut ReadWarnings,
) -> Vec<usize> {
    let redirects: HashSet<&str> = aliases
        .iter()
        .filter(|alias| alias.target.is_some())
        .map(|alias| alias.storage.as_str())
        .collect();
    for alias in aliases {
        if alias.streams.is_empty() {
            warnings.report(
                &alias.storage,
                format_args!("empty storage without a Data stream or Redirection"),
            );
        }
    }
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, (_, symbol)) in read.iter().enumerate() {
        by_name
            .entry(crate::altium::folded_name(&symbol.name))
            .or_default()
            .push(i);
    }
    let by_storage: HashMap<&str, usize> = read
        .iter()
        .enumerate()
        .map(|(i, (storage, _))| (storage.as_str(), i))
        .collect();
    let mut taken = vec![false; read.len()];
    let mut order: Vec<usize> = Vec::with_capacity(read.len());
    for n in &header.component_names {
        let wire = crate::altium::to_wire_text(n);
        let found = by_name
            .get(&crate::altium::folded_name(n))
            .into_iter()
            .flatten()
            .copied()
            .chain(by_storage.get(n.as_str()).copied())
            .chain(by_storage.get(wire.as_str()).copied())
            .chain(
                section_keys
                    .get(n)
                    .and_then(|sk| by_storage.get(sk.as_str()))
                    .copied(),
            )
            .find(|&i| !taken[i]);
        if let Some(i) = found {
            taken[i] = true;
            order.push(i);
        } else if !n.is_empty()
            && !redirects.contains(n.as_str())
            && !redirects.contains(wire.as_str())
            && !section_keys
                .get(n)
                .is_some_and(|sk| redirects.contains(sk.as_str()))
        {
            warnings.report(
                n,
                format_args!("FileHeader entry has no matching Data stream"),
            );
        }
    }
    // Some writers omit LibRef for anonymous entries. Count them only if
    // fewer storages are available than the header promises.
    if header.component_names.len() < header.component_count
        && header.component_count > read.len() + redirects.len()
    {
        warnings.report(
            "FileHeader",
            format_args!(
                "CompCount declares {} entries but some symbols have no Data stream",
                header.component_count
            ),
        );
    }
    order.extend((0..read.len()).filter(|&i| !taken[i]));
    order
}

/// A `SectionKeys` stream as a map from each symbol's name to its storage.
///
/// A name is read by the record rule ([`super::reader::field_text`]); a
/// storage name is its `%UTF8%` twin as written — the storage exactly, a
/// script's widened name included — else the plain key.
fn section_keys_map(data: &[u8]) -> HashMap<String, String> {
    let Some((block, _)) = crate::altium::framing::read_block(data, 0) else {
        return HashMap::new();
    };
    let text = crate::altium::decode_windows1252(block.strip_suffix(&[0x00]).unwrap_or(block));
    let fields: HashMap<String, &str> = text
        .split('|')
        .filter_map(|segment| segment.split_once('='))
        .map(|(key, value)| (key.to_ascii_lowercase(), value))
        .collect();
    // An entry takes fields of its own, so there are no more entries than
    // fields: a crafted `KeyCount` must not spin the walk past them.
    let count = fields
        .get("keycount")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(fields.len());
    (0..count)
        .filter_map(|i| {
            let get = |key: String| fields.get(&key).copied();
            let name = super::reader::field_text(
                get(format!("libref{i}")),
                get(format!("%utf8%libref{i}")),
            )?;
            let storage = get(format!("%utf8%sectionkey{i}"))
                .map(crate::altium::decode_utf8_param_value)
                .or_else(|| get(format!("sectionkey{i}")).map(str::to_string))?;
            Some((name, storage))
        })
        .collect()
}

/// Applies the optional per-component pin side streams (`SCHLIB-FORMAT.md`
/// §8). They sit alongside `Data` in the same storage and are keyed by pin
/// index, so they must be applied AFTER the pins are parsed. Absent streams
/// (the common case) leave the pins untouched; an error once they inflate
/// past the read's `budget`.
///
/// Every modelled stream sets the pin fields it holds. Any other stream of
/// the storage in the same framing, whose entries all name pins, is adopted
/// per pin ([`super::Pin::side_entries`]) so its entries move with their pin
/// when pins are inserted or deleted (§14.5); a stream of any other form is
/// left for [`carry_extra_streams`].
fn apply_pin_aux_streams<R: Read + Seek>(
    cfb: &mut CompoundFile<R>,
    comp_name: &str,
    symbol: &mut Symbol,
    skipped_pins: &[usize],
    budget: &mut Budget,
    warnings: &mut ReadWarnings,
) -> AltiumResult<Vec<String>> {
    let mut adopted = Vec::new();
    for stream in &pin_aux::SIDE_STREAMS {
        let path = format!("{comp_name}/{}", stream.name);
        if let Some(raw) = warnings.read_stream(cfb, &path) {
            if let Some(offset) =
                pin_aux::apply_side_stream(stream, &mut symbol.pins, skipped_pins, &raw, budget)?
            {
                warnings.report(
                    &path,
                    format_args!("invalid compressed entry at byte {offset}"),
                );
            }
        }
    }
    for name in storage_streams(cfb, comp_name) {
        if READ_STREAMS.contains(&name.as_str()) || !name.starts_with("Pin") {
            continue;
        }
        let path = format!("{comp_name}/{name}");
        if let Some(raw) = warnings.read_stream(cfb, &path) {
            if pin_aux::adopt_unknown_side_stream(
                &name,
                &mut symbol.pins,
                skipped_pins,
                &raw,
                budget,
            )? {
                adopted.push(name);
            }
        }
    }
    Ok(adopted)
}

/// The names of the streams in the component's storage.
fn storage_streams<R: Read + Seek>(cfb: &CompoundFile<R>, comp_name: &str) -> Vec<String> {
    cfb.read_storage(format!("/{comp_name}"))
        .map(|entries| {
            entries
                .filter(cfb::Entry::is_stream)
                .map(|entry| entry.name().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// The streams of the component's storage this crate reads: `Data` and the
/// modelled pin side streams (`SCHLIB-FORMAT.md` §2.2).
const READ_STREAMS: &[&str] = &[
    "Data",
    "PinFrac",
    "PinSymbolLineWidth",
    "PinPackageLength",
    "PinTextData",
    "PinWideText",
    "PinFunctionData",
    "PinMiscData",
    "PinVerticalMarginData",
];

/// Carries every stream of the component's storage that nothing above reads
/// or `adopted` per pin, verbatim, as [`Symbol::extra_streams`].
fn carry_extra_streams<R: Read + Seek>(
    cfb: &mut CompoundFile<R>,
    comp_name: &str,
    symbol: &mut Symbol,
    adopted: &[String],
    warnings: &mut ReadWarnings,
) {
    let extra: Vec<String> = storage_streams(cfb, comp_name)
        .into_iter()
        .filter(|name| !READ_STREAMS.contains(&name.as_str()) && !adopted.contains(name))
        .collect();
    for name in extra {
        if let Some(bytes) = warnings.read_stream(cfb, &format!("{comp_name}/{name}")) {
            symbol.extra_streams.push((name, bytes));
        }
    }
}

/// Parsed file header information.
struct FileHeader {
    component_count: usize,
    component_names: Vec<String>,
    component_descriptions: HashMap<String, String>,
    /// Each listed component's aliases (`AliasCount{i}`, `Comp{i}Alias{j}`),
    /// as stored, by folded name.
    component_aliases: HashMap<String, Vec<String>>,
    unique_id: Option<String>,
    /// Every `|`-separated field as read, in wire form (see
    /// `SchLib::file_header`).
    segments: Vec<String>,
}

/// Reads the `FileHeader` stream.
///
/// # Errors
///
/// Returns an error if the file is not a valid `SchLib` (wrong file type).
/// Recognises a `PcbLib`'s `/FileHeader` so it can be rejected by name rather
/// than parsed as an empty `SchLib`.
///
/// The layout is `[u32 len][u8 len]["PCB <v> Binary Library File"]`, so the
/// version string starts at offset 5. Both markers are required: `PCB ` alone
/// is short enough to appear by chance in a corrupt block, whereas the pair
/// only occurs in a genuine footprint-library header.
fn looks_like_pcblib_header(data: &[u8]) -> bool {
    const SCAN: usize = 64;
    let window = &data[..data.len().min(SCAN)];
    let contains = |needle: &[u8]| window.windows(needle.len()).any(|w| w == needle);
    contains(b"PCB ") && contains(b"Binary Library File")
}

fn read_file_header<R: Read + Seek>(cfb: &mut CompoundFile<R>) -> AltiumResult<FileHeader> {
    // A `SchLib` without a readable FileHeader is invalid, so map the shared
    // optional read onto a hard error.
    let data = crate::altium::read_stream_opt(&mut *cfb, "/FileHeader")
        .ok_or_else(|| AltiumError::missing_stream("FileHeader"))?;

    // Parse header: [length:4 LE][pipe-delimited key=value pairs]
    if data.len() < 4 {
        return Err(AltiumError::parse_error(0, "FileHeader too short"));
    }

    // A PcbLib's FileHeader is a binary version-string block, not a
    // length-prefixed pipe list, so it yields no properties at all. Detect it
    // positively rather than falling through to "zero symbols": reading a
    // footprint library as a symbol library must fail, not look empty, because
    // any append-style caller would then save an empty library over the file.
    if looks_like_pcblib_header(&data) {
        return Err(AltiumError::wrong_file_type(
            "SchLib",
            "PcbLib (PCB Footprint Library)",
        ));
    }

    let length = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if data.len() < 4 + length {
        return Err(AltiumError::parse_error(4, "FileHeader truncated"));
    }

    // The block is a C-string; drop the trailing null terminator (and any
    // padding) before splitting so values don't carry a stray '\0'.
    let text = String::from_utf8_lossy(&data[4..4 + length]);
    let text = text.trim_end_matches('\u{0}');
    let props = crate::altium::parse_pipe_params(text);

    // Validate file type - must be a Schematic Library. The HEADER property is
    // required rather than optional: Altium always writes it and so do we (see
    // `schlib::writer`), so its absence means this is not a SchLib, and treating
    // that as an empty-but-valid library is the same silent-data-loss trap as
    // the PcbLib case above.
    let Some(header) = props.get("header") else {
        return Err(AltiumError::wrong_file_type(
            "SchLib",
            "unrecognised file (FileHeader has no HEADER property)",
        ));
    };
    if !header.contains("Schematic Library") {
        // Detect what type it actually is for a helpful error message
        let actual_type = if header.contains("PCB Library") {
            "PcbLib (PCB Footprint Library)"
        } else {
            header
        };
        return Err(AltiumError::wrong_file_type("SchLib", actual_type));
    }

    // Get component count
    let comp_count: usize = props
        .get("compcount")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);

    let wire = crate::altium::decode_windows1252(&data[4..4 + length]);
    let wire = wire.trim_end_matches('\u{0}');
    let segments: Vec<String> = wire
        .strip_prefix('|')
        .unwrap_or(wire)
        .split('|')
        .map(str::to_string)
        .collect();

    // The list's names and descriptions by the record rule: a `%UTF8%` twin
    // where there is one, the plain key holding only its code-page narrowing.
    let fields: HashMap<String, &str> = segments
        .iter()
        .filter_map(|segment| segment.split_once('='))
        .map(|(key, value)| (key.to_ascii_lowercase(), value))
        .collect();
    let text = |key: String| {
        super::reader::field_text(
            fields.get(&key).copied(),
            fields.get(&format!("%utf8%{key}")).copied(),
        )
    };
    // Every listed component needs its own `LibRef{i}` field, so the walk
    // is held to the fields there are: a count past them lists ghost
    // entries, which Altium drops (`SCHLIB-FORMAT.md` §14.2, §15.2), and a
    // crafted count cannot size the vector below.
    let listed = comp_count.min(segments.len());
    let mut component_names = Vec::with_capacity(listed);
    let mut component_descriptions = HashMap::new();
    let mut component_aliases = HashMap::new();
    for i in 0..listed {
        if let Some(name) = text(format!("libref{i}")) {
            if let Some(desc) = text(format!("compdescr{i}")) {
                component_descriptions.insert(name.clone(), desc);
            }
            // The component's aliases, as stored. Each takes a field of its
            // own, so the count is held to the fields there are.
            // Each by its `%UTF8%` twin where it has one
            // (`SCHDOC-FORMAT.md` §4.6).
            let aliases: Vec<String> = (0..fields
                .get(&format!("aliascount{i}"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0)
                .min(fields.len()))
                .filter_map(|j| text(format!("comp{i}alias{j}")))
                .collect();
            if !aliases.is_empty() {
                component_aliases.insert(crate::altium::folded_name(&name), aliases);
            }
            component_names.push(name);
        }
    }

    Ok(FileHeader {
        component_count: comp_count,
        component_names,
        component_descriptions,
        component_aliases,
        unique_id: props.get("uniqueid").cloned(),
        segments,
    })
}

#[cfg(test)]
mod tests {
    use super::SchLib;
    use std::io::Write as _;

    /// A library holding `REAL` with one alias, plus the storage Altium keeps
    /// for that alias: a `Redirection` stream naming `REAL`'s storage.
    fn library_with_alias() -> Vec<u8> {
        use std::io::Cursor;
        let mut symbol = crate::altium::schlib::Symbol::new("REAL");
        symbol.designator = "U?".to_string();
        symbol.aliases = vec!["\"OLD NAME\"".to_string()];
        let mut lib = SchLib::new();
        lib.add(symbol);
        let mut buf = Cursor::new(Vec::new());
        lib.write(&mut buf).expect("write");
        let mut cfb = cfb::CompoundFile::open(Cursor::new(buf.into_inner())).expect("reopen");
        cfb.create_storage("/OLD_NAME").expect("alias storage");
        let mut redirection = Vec::new();
        crate::altium::framing::write_cstring_param_block(&mut redirection, b"|SectionName=REAL");
        cfb.create_stream("/OLD_NAME/Redirection")
            .expect("redirection")
            .write_all(&redirection)
            .expect("write redirection");
        cfb.flush().expect("flush");
        cfb.into_inner().into_inner()
    }

    /// Replace the symbol's records, retaining a genuine header and alias.
    fn with_data(data: &[u8]) -> Vec<u8> {
        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(library_with_alias())).unwrap();
        cfb.create_stream("/REAL/Data")
            .unwrap()
            .write_all(data)
            .unwrap();
        cfb.flush().unwrap();
        cfb.into_inner().into_inner()
    }

    #[test]
    fn a_short_section_keys_block_still_allows_lookup_by_lib_reference() {
        use std::io::Cursor;
        let mut cfb = cfb::CompoundFile::open(Cursor::new(library_with_alias())).unwrap();
        crate::altium::write_stream(&mut cfb, "SectionKeys", &[10, 0, 0, 0, 1]).unwrap();
        cfb.flush().unwrap();
        let lib = SchLib::read(cfb.into_inner()).unwrap();
        assert!(lib.get("REAL").is_some());
        let mut output = Cursor::new(Vec::new());
        lib.write(&mut output).unwrap();
        let mut copy = cfb::CompoundFile::open(output).unwrap();
        assert_eq!(
            crate::altium::read_stream_opt(&mut copy, "/SectionKeys").unwrap(),
            [10, 0, 0, 0, 1]
        );
    }

    #[test]
    fn anonymous_header_entries_still_need_a_storage() {
        let dir = temp_dir();
        let path = dir.path().join("Missing.SchLib");
        let header = header_block("|HEADER=Schematic Library|CompCount=2|LibRef0=REAL");
        library_with(&path, &header, &["REAL"]);
        let lib = SchLib::open(&path).unwrap();
        assert!(lib.get("REAL").is_some());
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("CompCount"));
        library_with(&path, &header, &["REAL", "EXTRA"]);
        let lib = SchLib::open(&path).unwrap();
        lib.ensure_complete().unwrap();
        assert!(lib.get("EXTRA").is_some());
    }

    #[test]
    fn a_real_symbol_can_reuse_a_former_alias_storage() {
        let mut lib = SchLib::read(std::io::Cursor::new(library_with_alias())).unwrap();
        lib.add(crate::altium::schlib::Symbol::new("OLD_NAME"));
        let dir = temp_dir();
        let path = dir.path().join("Reused.SchLib");
        lib.save(&path).unwrap();
        let cfb = cfb::open(&path).unwrap();
        assert!(cfb.is_stream("/OLD_NAME/Data"));
        assert!(!cfb.is_stream("/OLD_NAME/Redirection"));
        assert!(cfb.is_stream("/REAL/Data"));
    }

    #[test]
    fn an_unclaimed_image_entry_blocks_an_incomplete_rewrite() {
        use std::io::Cursor;
        let mut cfb = cfb::CompoundFile::open(Cursor::new(library_with_alias())).unwrap();
        let raw = super::storage::encode_icon_storage(&[("unused.bmp", b"bitmap", None)]).unwrap();
        crate::altium::write_stream(&mut cfb, "Storage", &raw).unwrap();
        cfb.flush().unwrap();
        let lib = SchLib::read(cfb.into_inner()).unwrap();
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("unreferenced"));
    }

    #[test]
    fn a_mismatched_long_shape_copy_cannot_be_silently_discarded() {
        use std::fmt::Write as _;
        use std::io::Cursor;
        let mut path =
            String::from("|RECORD=6|LocationCount=50|EXTRALOCATIONCOUNT=1|UniqueID=ABCDEFGH");
        for i in 1..=50 {
            write!(path, "|X{i}={i}").unwrap();
        }
        path.push_str("|EX51=51");
        for (primary, kind, value) in [(true, 6, 99), (true, 7, 51), (false, 6, 51)] {
            let mut data = header_block("|RECORD=1|LibReference=REAL");
            if primary {
                data.extend(header_block(&path));
            }
            data.extend(header_block(&format!(
                "|RECORD={kind}|IgnoreOnLoad=T|LocationCount=2|X1=50|X2={value}|UniqueID=ABCDEFGH"
            )));
            let lib = SchLib::read(Cursor::new(with_data(&data))).unwrap();
            assert_eq!(lib.read_warnings().len(), 1);
            assert!(lib.ensure_complete().is_err());
            assert_eq!(
                lib.get("REAL").unwrap().polylines.len(),
                usize::from(primary)
            );
        }
    }

    #[test]
    fn truncated_pin_storage_permits_inspection_but_blocks_a_save() {
        use super::storage;
        use std::io::Cursor;
        let mut cfb = cfb::CompoundFile::open(Cursor::new(library_with_alias())).unwrap();
        let mut stream = storage::start_stream("PinFrac", 1);
        storage::write_entry(&mut stream, "0", &[0; 12]).unwrap();
        stream.pop();
        crate::altium::write_stream(&mut cfb, "REAL/PinFrac", &stream).unwrap();
        cfb.flush().unwrap();
        let lib = SchLib::read(cfb.into_inner()).unwrap();
        assert!(lib.get("REAL").is_some());
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("REAL/PinFrac"));
    }

    #[test]
    fn a_damaged_pin_ends_the_stream_and_earlier_pins_keep_their_side_data() {
        use crate::altium::schlib::{pin_aux, writer, Pin, PinFrac, PinOrientation};
        use std::io::Cursor;

        let mut data = header_block("|RECORD=1|LibReference=REAL");
        let mut pins = Vec::new();
        for i in 1..=4 {
            let mut pin = Pin::new(
                format!("Ω{i}"),
                i.to_string(),
                0,
                0,
                10,
                PinOrientation::Left,
            );
            pin.frac = Some(PinFrac {
                x: i * 1_000,
                y: 0,
                length: i * 2_000,
            });
            pin.symbol_line_width = i;
            pin.functions = vec![format!("FUNC{i}")];
            writer::write_binary_pin(&mut data, &pin).unwrap();
            if i == 3 {
                // The last Pascal string claims a byte beyond the record.
                // The frame still ends exactly at the following pin.
                *data.last_mut().unwrap() = 1;
            }
            pins.push(pin);
        }
        let mut cfb = cfb::CompoundFile::open(Cursor::new(with_data(&data))).unwrap();
        for (stream, bytes) in [
            ("PinFrac", pin_aux::encode_pin_frac(&pins)),
            ("PinWideText", pin_aux::encode_pin_wide_text(&pins)),
            (
                "PinSymbolLineWidth",
                pin_aux::encode_pin_symbol_line_widths(&pins),
            ),
            ("PinFunctionData", pin_aux::encode_pin_functions(&pins)),
        ] {
            cfb.create_stream(format!("/REAL/{stream}"))
                .unwrap()
                .write_all(&bytes.unwrap().unwrap())
                .unwrap();
        }
        cfb.flush().unwrap();
        let lib = SchLib::read(cfb.into_inner()).unwrap();
        // `SCHLIB-FORMAT.md` §7.2: the damaged pin ends the stream.
        assert_eq!(lib.read_warnings().len(), 1);
        assert!(lib.ensure_complete().is_err());
        let actual = &lib.get("REAL").unwrap().pins;
        assert_eq!(actual.len(), 2);
        for (got, original) in actual.iter().zip([&pins[0], &pins[1]]) {
            assert_eq!(got.designator, original.designator);
            assert_eq!(got.frac, original.frac);
            assert_eq!(got.name, original.name);
            assert_eq!(got.symbol_line_width, original.symbol_line_width);
            assert_eq!(got.functions, original.functions);
        }
    }

    #[test]
    fn model_structure_is_unique_per_owner() {
        let mut data = header_block("|RECORD=1|LibReference=REAL");
        data.extend(header_block("|RECORD=44"));
        for (owner, name) in [(2, "SMALL"), (5, "LARGE")] {
            data.extend(header_block(&format!(
                "|RECORD=45|OwnerIndex=1|ModelName={name}"
            )));
            data.extend(header_block(&format!("|RECORD=46|OwnerIndex={owner}")));
            data.extend(header_block(&format!("|RECORD=48|OwnerIndex={owner}")));
        }
        let read = |bytes: &[u8]| SchLib::read(std::io::Cursor::new(with_data(bytes))).unwrap();
        read(&data).ensure_complete().unwrap();
        for id in [44, 46, 48] {
            let mut duplicate = data.clone();
            let owner = if id == 44 { "" } else { "|OwnerIndex=2" };
            duplicate.extend(header_block(&format!("|RECORD={id}{owner}")));
            let lib = read(&duplicate);
            let error = lib.ensure_complete().unwrap_err().to_string();
            assert!(error.contains(&format!("duplicate RECORD={id}")), "{error}");
        }
    }

    #[test]
    fn partial_read_allows_inspection_and_protects_both_write_paths() {
        let mut data = header_block("|RECORD=1|LibReference=REAL");
        let offset = data.len();
        data.extend(header_block("|RECORD=99|Text=unrecognised"));
        data.extend(header_block("|RECORD=34|Text=R?"));
        let bytes = with_data(&data);
        let dir = temp_dir();
        let path = dir.path().join("Partial.SchLib");
        std::fs::write(&path, &bytes).unwrap();
        let mut lib = SchLib::open(&path).unwrap();
        assert_eq!(lib.get("REAL").unwrap().designator, "R?");
        let [warning] = lib.read_warnings() else {
            panic!("expected one warning, got {:?}", lib.read_warnings());
        };
        assert!(warning.contains("REAL") && warning.contains("RECORD=99"));
        assert!(warning.contains(&format!("byte {offset}")));
        assert!(!warning.contains("unrecognised"));
        assert!(SchLib::open_complete(&path).is_err());
        assert!(lib.rename("REAL", "RENAMED"));
        assert!(lib
            .save(&path)
            .unwrap_err()
            .to_string()
            .contains("RECORD=99"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let mut output = std::io::Cursor::new(bytes.clone());
        assert!(lib.write(&mut output).is_err());
        assert_eq!(output.into_inner(), bytes);
    }

    #[test]
    fn skipped_records_and_broken_framing_are_reported() {
        for (data, reason) in [
            (header_block("|RECORD=6|LocationCount=0"), "RECORD=6"),
            (header_block("|RECORD=2|Name=A"), "RECORD=2"),
            (header_block("|RECORD=45"), "RECORD=45"),
            (header_block("|Text=absent ID"), "missing"),
            (vec![1, 0, 0, 1, 2], "binary pin"),
            (vec![1, 0, 0, 7, 2], "flag 0x7"),
            (vec![12, 0, 0, 0, 2], "truncated"),
            (vec![0, 0, 0, 0, 2], "truncated"),
            (vec![1, 0], "truncated"),
            (vec![], "empty"),
        ] {
            let lib = SchLib::read(std::io::Cursor::new(with_data(&data))).unwrap();
            let err = lib.ensure_complete().unwrap_err().to_string();
            assert!(err.contains(reason), "expected {reason} in {err}");
        }
    }

    #[test]
    fn repeated_omissions_have_bounded_diagnostics() {
        let data = header_block("|RECORD=99").repeat(1_000);
        let lib = SchLib::read(std::io::Cursor::new(with_data(&data))).unwrap();
        assert_eq!(lib.read_warnings().len(), 33);
        assert!(lib.read_warnings().last().unwrap().contains("omitted"));
    }

    #[test]
    fn a_listed_redirection_is_not_a_missing_component() {
        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(library_with_alias())).unwrap();
        cfb.create_stream("/FileHeader")
            .unwrap()
            .write_all(&header_block(
                "|HEADER=Schematic Library|CompCount=2|LibRef0=OLD_NAME|LibRef1=REAL",
            ))
            .unwrap();
        cfb.flush().unwrap();
        let lib = SchLib::read(cfb.into_inner()).unwrap();
        assert_eq!(lib.names(), ["REAL"]);
        lib.ensure_complete().unwrap();
    }

    #[test]
    fn two_storages_declaring_the_same_symbol_cannot_be_rewritten() {
        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(library_with_alias())).unwrap();
        cfb.create_storage("/COPY").unwrap();
        cfb.create_stream("/COPY/Data")
            .unwrap()
            .write_all(&header_block("|RECORD=1|LibReference=REAL"))
            .unwrap();
        cfb.flush().unwrap();
        let lib = SchLib::read(cfb.into_inner()).unwrap();
        assert_eq!(lib.names(), ["REAL"]);
        let err = lib.ensure_complete().unwrap_err().to_string();
        assert!(err.contains("duplicate") && err.contains("REAL"), "{err}");
    }

    #[test]
    fn unknown_records_kept_verbatim_under_their_owner_are_safe() {
        let mut data = header_block("|RECORD=1|LibReference=REAL");
        data.extend(header_block("|RECORD=44"));
        data.extend(header_block("|RECORD=45|OwnerIndex=1|ModelName=MODEL"));
        data.extend(header_block("|RECORD=48|OwnerIndex=2"));
        data.extend(header_block("|RECORD=99|OwnerIndex=3|Custom=preserved"));
        let lib = SchLib::read(std::io::Cursor::new(with_data(&data))).unwrap();
        lib.ensure_complete().unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        lib.write(&mut out).unwrap();
        let text = stream(&out.into_inner(), "/REAL/Data").unwrap();
        assert!(text.contains("|Custom=preserved"));
    }

    fn stream(bytes: &[u8], path: &str) -> Option<String> {
        use std::io::Read as _;
        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).ok()?;
        let mut data = Vec::new();
        cfb.open_stream(path).ok()?.read_to_end(&mut data).ok()?;
        Some(String::from_utf8_lossy(&data).into_owned())
    }

    #[test]
    fn an_alias_follows_its_symbol_through_a_rename() {
        let mut lib = SchLib::read(std::io::Cursor::new(library_with_alias())).expect("read");
        assert_eq!(lib.names(), ["REAL"], "an alias storage is not a symbol");
        assert_eq!(lib.get("REAL").expect("REAL").aliases, ["\"OLD NAME\""]);
        assert!(lib.rename("REAL", "RENAMED"));
        let mut out = std::io::Cursor::new(Vec::new());
        lib.write(&mut out).expect("write");
        let bytes = out.into_inner();
        let redirection = stream(&bytes, "/OLD_NAME/Redirection").expect("the alias stays");
        assert!(
            redirection.contains("|SectionName=RENAMED"),
            "{redirection}"
        );
        let header = stream(&bytes, "/FileHeader").expect("header");
        assert!(
            header.contains("|AliasCount0=1|Comp0Alias0=\"OLD NAME\""),
            "{header}"
        );
    }

    #[test]
    fn an_unchanged_alias_goes_back_byte_for_byte() {
        let source = library_with_alias();
        let lib = SchLib::read(std::io::Cursor::new(source.clone())).expect("read");
        let mut out = std::io::Cursor::new(Vec::new());
        lib.write(&mut out).expect("write");
        let bytes = out.into_inner();
        assert_eq!(
            stream(&bytes, "/OLD_NAME/Redirection"),
            stream(&source, "/OLD_NAME/Redirection")
        );
    }

    #[test]
    fn an_alias_of_a_removed_symbol_is_dropped() {
        let mut lib = SchLib::read(std::io::Cursor::new(library_with_alias())).expect("read");
        let mut other = crate::altium::schlib::Symbol::new("OTHER");
        other.designator = "R?".to_string();
        lib.add(other);
        assert!(lib.remove("REAL").is_some());
        let mut out = std::io::Cursor::new(Vec::new());
        lib.write(&mut out).expect("write");
        assert!(
            stream(&out.into_inner(), "/OLD_NAME/Redirection").is_none(),
            "an alias pointing at nothing is not written"
        );
    }

    /// Builds a compound document with the given `/FileHeader` bytes and,
    /// optionally, one component storage. Enough to drive every header path
    /// and the component walk without an Altium-authored file.
    fn library_with(path: &std::path::Path, header: &[u8], components: &[&str]) {
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream.write_all(header).expect("write FileHeader");
        }
        for name in components {
            compound
                .create_storage(format!("/{name}"))
                .expect("create component storage");
            let mut stream = compound
                .create_stream(format!("/{name}/Data"))
                .expect("create component Data");
            let data = header_block(&format!("|RECORD=1|LibReference={name}"));
            stream.write_all(&data).expect("write component Data");
        }
        compound.flush().expect("flush compound document");
    }

    /// The length-prefixed, null-terminated parameter block a `SchLib` header
    /// is.
    fn header_block(params: &str) -> Vec<u8> {
        let mut body = params.as_bytes().to_vec();
        body.push(0);
        let mut out = u32::try_from(body.len()).unwrap().to_le_bytes().to_vec();
        out.extend_from_slice(&body);
        out
    }

    fn temp_dir() -> tempfile::TempDir {
        std::fs::create_dir_all(".tmp").expect("create .tmp");
        let root = std::path::Path::new(".tmp")
            .canonicalize()
            .expect("canonicalise .tmp");
        tempfile::tempdir_in(root).expect("create temp dir")
    }

    #[test]
    fn a_header_that_does_not_identify_a_symbol_library_is_refused() {
        // Reading a footprint library — or anything unrecognised — as a symbol
        // library must fail rather than look empty. An append-style caller
        // that saw "zero symbols" would write an empty library over the file.
        let dir = temp_dir();

        for (name, header, needle) in [
            ("Short.SchLib", vec![1, 2, 3], "too short"),
            (
                "NoHeaderKey.SchLib",
                header_block("|COMPCOUNT=0"),
                "unrecognised file",
            ),
            (
                "Pcb.SchLib",
                header_block("|HEADER=Protel for Windows - PCB Library"),
                "PcbLib",
            ),
            (
                "Foreign.SchLib",
                header_block("|HEADER=Some Other Tool"),
                "Some Other Tool",
            ),
        ] {
            let path = dir.path().join(name);
            library_with(&path, &header, &[]);
            let err = SchLib::open(&path).expect_err("a bad header must be refused");
            assert!(
                err.to_string().contains(needle),
                "{name}: expected {needle:?}, got: {err}"
            );
        }
    }

    #[test]
    fn a_truncated_header_block_is_refused() {
        // The block is length-prefixed; a length past the end of the stream
        // would otherwise slice out of bounds.
        let dir = temp_dir();
        let path = dir.path().join("Truncated.SchLib");
        let mut header = header_block("|HEADER=Schematic Library");
        header[0] = 0xFF; // claim far more than follows
        library_with(&path, &header, &[]);

        let err = SchLib::open(&path).expect_err("a truncated header must be refused");
        assert!(err.to_string().contains("truncated"), "{err}");
    }

    #[test]
    fn a_comp_count_past_the_header_fields_lists_ghost_entries() {
        // CompCount is file-derived; a count past the header's fields lists
        // ghost entries, which Altium drops (`SCHLIB-FORMAT.md` §14.2). The
        // library opens, the walk is held to the fields (a huge count cannot
        // size a vector), and the ghosts are reported.
        let dir = temp_dir();
        let path = dir.path().join("HugeCount.SchLib");
        let header =
            header_block("|HEADER=Schematic Library|CompCount=500000000000000|LibRef0=REAL");
        library_with(&path, &header, &["REAL"]);

        let lib = SchLib::open(&path).expect("a ghost entry does not refuse the library");
        assert!(lib.get("REAL").is_some());
        assert!(lib.read_warnings().iter().any(|w| w.contains("CompCount")));
    }

    #[test]
    fn a_key_count_past_its_fields_walks_only_the_fields() {
        // KeyCount is file-derived and drives the walk, which at u64::MAX
        // would never end; the stream's own fields bound it. `SectionKeys`
        // frames its text as the header does.
        let data = header_block("|KeyCount=18446744073709551615|LibRef0=A|SectionKey0=B");
        assert_eq!(
            super::section_keys_map(&data),
            std::collections::HashMap::from([("A".to_string(), "B".to_string())])
        );
    }

    #[test]
    fn a_component_the_header_names_but_the_file_lacks_is_skipped() {
        // The header's LIBREF list and the actual storages can disagree in a
        // hand-edited or partially-written file. A missing storage costs that
        // one symbol; the rest of the library still opens.
        let dir = temp_dir();
        let path = dir.path().join("Partial.SchLib");
        library_with(
            &path,
            &header_block("|HEADER=Schematic Library|COMPCOUNT=2|LIBREF0=PRESENT|LIBREF1=MISSING"),
            &["PRESENT"],
        );

        let lib = SchLib::open(&path).expect("the library should still open");
        assert_eq!(lib.len(), 1, "only the present symbol should load");
        assert!(lib.get("PRESENT").is_some());
        assert!(lib.get("MISSING").is_none());
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("MISSING"));
    }

    #[test]
    fn a_component_storage_with_no_data_stream_is_skipped() {
        // The storage walk finds the component by its storage, but the Data
        // stream is what carries the symbol. A storage without one — a
        // half-written file — must cost that symbol alone, not the open.
        let dir = temp_dir();
        let path = dir.path().join("Ghost.SchLib");
        {
            let mut compound = cfb::create(&path).expect("create compound document");
            {
                let mut stream = compound
                    .create_stream("/FileHeader")
                    .expect("create FileHeader");
                stream
                    .write_all(&header_block(
                        "|HEADER=Schematic Library|COMPCOUNT=2|LIBREF0=REAL|LIBREF1=GHOST",
                    ))
                    .expect("write FileHeader");
            }
            for name in ["REAL", "GHOST"] {
                compound
                    .create_storage(format!("/{name}"))
                    .expect("create component storage");
            }
            // Only REAL gets a Data stream; GHOST is an empty storage.
            let mut stream = compound
                .create_stream("/REAL/Data")
                .expect("create component Data");
            stream
                .write_all(&header_block("|RECORD=1|LibReference=REAL"))
                .expect("write component Data");
            compound.flush().expect("flush compound document");
        }

        let lib = SchLib::open(&path).expect("the library should still open");
        assert_eq!(lib.len(), 1, "only the symbol with a Data stream loads");
        assert!(lib.get("REAL").is_some());
        assert!(lib.get("GHOST").is_none());
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("GHOST"));
    }

    #[test]
    fn a_library_with_no_file_header_at_all_is_refused() {
        let dir = temp_dir();
        let path = dir.path().join("Headerless.SchLib");
        {
            let mut compound = cfb::create(&path).expect("create compound document");
            compound.flush().expect("flush");
        }
        let err = SchLib::open(&path).expect_err("a headerless library must be refused");
        assert!(err.to_string().contains("FileHeader"), "{err}");
    }
    /// A component whose Data stream is missing is skipped with a warning;
    /// the rest of the library still reads.
    #[test]
    fn a_component_without_a_data_stream_is_skipped_and_the_rest_kept() {
        let dir = temp_dir();
        let path = dir.path().join("Damaged.SchLib");
        library_with(
            &path,
            &header_block(
                "|HEADER=Protel for Windows - Schematic Library Editor Binary File Version 5.0",
            ),
            &["GOOD", "BROKEN"],
        );
        {
            let mut compound = cfb::open_rw(&path).expect("reopen compound");
            compound
                .remove_stream("/BROKEN/Data")
                .expect("remove the component's Data stream");
        }
        let lib = SchLib::open(&path).expect("the library still opens");
        assert!(lib.get("GOOD").is_some(), "the intact symbol is kept");
        assert!(lib.get("BROKEN").is_none(), "the damaged one is skipped");
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("BROKEN"));
    }

    /// When /Storage holds fewer payloads than the symbols have embedded
    /// images, attachment stops at the shortage instead of failing the read:
    /// the images past it simply carry no bytes.
    #[test]
    fn embedded_images_past_the_storage_payloads_carry_no_bytes() {
        use crate::altium::schlib::primitives::Image;
        use crate::altium::schlib::{SchLib as Lib, Symbol};
        use std::io::{Cursor, Read as _};

        let write_lib = |image_count: usize| -> Vec<u8> {
            let mut symbol = Symbol::new("IMGS");
            for i in 0..image_count {
                let mut image = Image::new(
                    0,
                    i32::try_from(i).unwrap() * 20,
                    10,
                    10,
                    format!("i{i}.bmp"),
                );
                image.embed_image = true;
                image.image_data = Some(vec![0x42; 8]);
                symbol.add_image(image);
            }
            let mut lib = Lib::new();
            lib.add(symbol);
            let mut buffer = Cursor::new(Vec::new());
            lib.write(&mut buffer).expect("write");
            buffer.into_inner()
        };

        let two_images = write_lib(2);
        let one_image = write_lib(1);

        // Swap the two-image library's /Storage for the one-image library's,
        // so the payload count falls short of the image count.
        let short_storage = {
            let mut donor = cfb::CompoundFile::open(Cursor::new(one_image)).expect("open donor");
            let mut bytes = Vec::new();
            donor
                .open_stream("/Storage")
                .expect("donor /Storage")
                .read_to_end(&mut bytes)
                .expect("read donor /Storage");
            bytes
        };
        let doctored = {
            let mut compound =
                cfb::CompoundFile::open(Cursor::new(two_images)).expect("open target");
            compound.remove_stream("/Storage").expect("drop /Storage");
            {
                let mut stream = compound
                    .create_stream("/Storage")
                    .expect("recreate /Storage");
                std::io::Write::write_all(&mut stream, &short_storage)
                    .expect("write short /Storage");
            }
            compound.flush().expect("flush");
            compound.into_inner().into_inner()
        };

        let lib = SchLib::read(Cursor::new(doctored)).expect("the library still reads");
        assert!(lib
            .ensure_complete()
            .unwrap_err()
            .to_string()
            .contains("/Storage"));
        let symbol = lib.get("IMGS").expect("symbol");
        assert_eq!(symbol.images.len(), 2, "both image records survive");
        assert!(
            symbol.images[0].image_data.is_some(),
            "the available payload attaches"
        );
        assert!(
            symbol.images[1].image_data.is_none(),
            "the image past the shortage carries no bytes"
        );
    }
}
