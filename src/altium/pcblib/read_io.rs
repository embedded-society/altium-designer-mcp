//! `PcbLib` read/parse path: the `impl PcbLib` methods (incl. the public
//! `read` entry) that decode an OLE compound document into a library. Split
//! out of `mod.rs` for navigability; same `impl PcbLib`, calls via `self`.

use super::{
    reader, AltiumError, AltiumResult, EmbeddedModel, Footprint, LibraryMetadata, Model3D, PcbLib,
    INTERNAL_OLE_ENTRIES,
};
use crate::altium::inflate::Budget;

/// The streams of a footprint's storage this crate reads or rebuilds; every
/// other one is carried (see `Footprint::carried_streams`).
const READ_FOOTPRINT_STREAMS: &[&str] = &[
    "Header",
    "Parameters",
    "Data",
    "WideStrings",
    "PrimitiveGuids/Header",
    "PrimitiveGuids/Data",
    "UniqueIDPrimitiveInformation/Header",
    "UniqueIDPrimitiveInformation/Data",
];

impl PcbLib {
    /// Reads a `PcbLib` from any reader implementing `Read + Seek`.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be parsed.
    pub fn read(reader: impl std::io::Read + std::io::Seek) -> AltiumResult<Self> {
        Self::read_with_budget(reader, Budget::default())
    }

    /// [`Self::read`], inflating the library's embedded models within
    /// `budget`.
    pub(crate) fn read_with_budget(
        reader: impl std::io::Read + std::io::Seek,
        budget: Budget,
    ) -> AltiumResult<Self> {
        let mut cfb = crate::altium::open_ole(reader)?;
        // The library's ANSI-only text is in the code page of the machine that
        // authored it; everything below reads through it.
        let code_page = Self::detect_code_page(&mut cfb);
        let encoding = code_page
            .and_then(crate::altium::ansi_encoding_for)
            .unwrap_or_else(crate::altium::current_ansi_encoding);
        crate::altium::with_ansi_encoding(encoding, || Self::read_scoped(cfb, code_page, budget))
    }

    /// Detects the code page the library was authored in from every footprint
    /// whose real name — its `UNICODE__PATTERN` twin as Altium held it, else
    /// its storage name — stands beside its `PATTERN` bytes.
    fn detect_code_page<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
    ) -> Option<u32> {
        let storages: Vec<std::path::PathBuf> = cfb
            .walk()
            .filter(cfb::Entry::is_storage)
            .map(|entry| entry.path().to_path_buf())
            .collect();
        let mut pairs = Vec::new();
        for storage in storages {
            let Some(data) = crate::altium::read_stream_opt(cfb, storage.join("Parameters")) else {
                continue;
            };
            let body = if data.first() == Some(&b'|') {
                &data[..]
            } else {
                data.get(4..).unwrap_or_default()
            };
            let decoded = crate::altium::decode_windows1252(body);
            let text = decoded.split('\0').next().unwrap_or_default();
            let value_of = |wanted: &str| {
                text.split('|')
                    .filter_map(|part| part.split_once('='))
                    .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
                    .map(|(_, value)| value.to_string())
            };
            let Some(pattern) = value_of("PATTERN") else {
                continue;
            };
            let real = value_of("UNICODE__PATTERN")
                .as_deref()
                .and_then(crate::altium::text_from_utf16_units)
                .or_else(|| {
                    storage
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                });
            if let Some(real) = real {
                pairs.push((real, pattern));
            }
        }
        crate::altium::detect_ansi_code_page(&pairs)
    }

    /// The body of [`Self::read`], run under the library's ANSI encoding.
    #[allow(clippy::too_many_lines)] // one straight pass over the document's storages
    fn read_scoped<R: std::io::Read + std::io::Seek>(
        mut cfb: cfb::CompoundFile<R>,
        code_page: Option<u32>,
        mut budget: Budget,
    ) -> AltiumResult<Self> {
        let mut library = Self::new();

        // Read FileHeader for library metadata (validates file type)
        library.metadata = Self::read_file_header(&mut cfb)?;

        // Read Library/Data for component ordering (preferred over FileHeader)
        Self::read_library_data(&mut cfb, &mut library.metadata);
        library.metadata.ansi_code_page = code_page;

        // Remember the pairs the file carries, so a later save that declares
        // only some of them keeps the rest instead of dropping the stack.
        library.existing_layer_pairs = library.layer_pairs();

        // Read Storage stream for UniqueIdPrimitiveInformation (if present)
        // Note: This is currently a stub - the format is not fully documented
        Self::read_storage_stream(&mut cfb);

        // Read embedded 3D models if present
        library.models = Self::read_models(&mut cfb, &mut budget)?;

        // List all entries to find footprint storages
        let entries: Vec<_> = cfb.walk().map(|e| e.path().to_path_buf()).collect();

        // Collect footprints with their OLE storage names for later reordering
        let mut footprints_by_ole_name: std::collections::HashMap<String, Footprint> =
            std::collections::HashMap::new();
        // Each footprint's PATTERN text, the bytes Library/Data lists it under.
        let mut pattern_by_ole_name: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();

        for entry_path in entries {
            // Skip non-storage entries and root
            let path_str = entry_path.to_string_lossy();
            if path_str == "/" || path_str.is_empty() {
                continue;
            }

            // A footprint is a storage of the root. A footprint's own
            // sub-storages can hold a `Data` stream too (Altium's
            // `<footprint>/ExtendedPrimitiveInformation`), and reading those
            // as footprints invented a phantom one.
            if entry_path.parent() != Some(std::path::Path::new("/")) {
                continue;
            }

            // Check if this is a component storage (has a Data stream)
            let data_path = entry_path.join("Data");
            if cfb.is_stream(&data_path) {
                let component_name = entry_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();

                // Filter out internal OLE storage entries (not actual footprints)
                let is_internal = INTERNAL_OLE_ENTRIES
                    .iter()
                    .any(|&entry| component_name == entry);

                if !component_name.is_empty() && !is_internal {
                    // Read the component data
                    // A footprint that cannot be read completely fails the
                    // whole read: skipping it, or keeping the records before
                    // the one refused, would let the next write save the
                    // library without them.
                    let (footprint, pattern) = Self::read_footprint(
                        &mut cfb,
                        &entry_path,
                        &component_name,
                        &mut library.read_warnings,
                    )?;
                    pattern_by_ole_name.insert(component_name.clone(), pattern);
                    footprints_by_ole_name.insert(component_name.clone(), footprint);
                }
            }
        }

        // Order the footprints as Library/Data (or a legacy FileHeader) lists
        // them, so list_components follows the authored order and the one
        // reorder_components wrote. The list names a footprint in the same
        // bytes its PATTERN carries — `?` husks for a name outside the
        // authoring code page, whose real text lives in the UNICODE twin —
        // so a footprint is found by that text first. Failing that, the
        // storage is the name as-is, its wire form (a non-1252 name is stored
        // under its UTF-8 bytes), the truncated name the root SectionKeys
        // stream maps it to, or — with no such stream — the name cut at the
        // storage cap and sanitised by Altium's own rule.
        let mut by_name: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for (ole, fp) in &footprints_by_ole_name {
            let pattern = pattern_by_ole_name
                .get(ole)
                .filter(|pattern| !pattern.is_empty())
                .unwrap_or(&fp.name);
            by_name
                .entry(crate::altium::folded_name(pattern))
                .or_default()
                .push(ole.clone());
        }
        for names in by_name.values_mut() {
            // A case-duplicate resolves to the next unclaimed storage, in a
            // fixed order, so the same file always reads the same way.
            names.sort();
        }
        let section_keys: std::collections::HashMap<String, String> =
            crate::altium::read_stream_opt(&mut cfb, "/SectionKeys")
                .map(|data| {
                    crate::altium::parse_pcblib_section_keys(&data)
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default();
        let no_names = std::collections::HashSet::new();
        for name in &library.metadata.component_names {
            let wire = crate::altium::to_wire_text(name);
            let storage = by_name
                .get(&crate::altium::folded_name(&wire))
                .into_iter()
                .flatten()
                .cloned()
                .chain([name.clone(), wire.clone()])
                .chain(section_keys.get(&wire).cloned())
                .chain(std::iter::once(crate::altium::generate_ole_name(
                    &wire, &no_names,
                )))
                .find(|candidate| footprints_by_ole_name.contains_key(candidate));
            if let Some(footprint) = storage.and_then(|s| footprints_by_ole_name.remove(&s)) {
                library.footprints.push(footprint);
            }
        }

        // Append any orphaned footprints (found in OLE but not listed) in a
        // stable order, so a corrupted list or a hand-edited file still reads
        // the same way twice.
        let mut orphans: Vec<_> = footprints_by_ole_name.into_iter().collect();
        orphans.sort_by(|a, b| a.0.cmp(&b.0));
        for (ole_name, footprint) in orphans {
            tracing::warn!(
                ole_name = %ole_name,
                footprint = %footprint.name,
                "Footprint not found in FileHeader, appending at end"
            );
            library.footprints.push(footprint);
        }

        // Populate model_3d from component_bodies for backward compatibility
        library.populate_model_3d_from_component_bodies();

        // The table this crate would build for the footprints as read: while
        // they still build it, Altium's own table is replayed (see
        // `LibraryMetadata::component_params_toc`).
        let built = library.component_params_toc_stream();
        if let Some((_, basis)) = library.metadata.component_params_toc.as_mut() {
            *basis = built;
        }

        tracing::info!(count = library.footprints.len(), "Read PcbLib");

        Ok(library)
    }

    /// Populates `model_3d` field from `component_bodies` for backward compatibility.
    ///
    /// When reading a library, the 3D model data is stored in `component_bodies` as
    /// `ComponentBody` primitives. This method extracts the first `ComponentBody`
    /// and creates a `Model3D` reference for it, enabling backward compatibility
    /// with code that uses the simpler `model_3d` field.
    fn populate_model_3d_from_component_bodies(&mut self) {
        for footprint in &mut self.footprints {
            // Only populate if model_3d is None and there are component_bodies
            if footprint.model_3d.is_none() && !footprint.component_bodies.is_empty() {
                let body = &footprint.component_bodies[0];

                // Try to find the corresponding EmbeddedModel to get the actual filepath
                // If not found, use the model_name as the filepath
                // Note: GUID matching is case-insensitive due to inconsistent casing in Altium files
                let filepath = self
                    .models
                    .iter()
                    .find(|m| m.id.eq_ignore_ascii_case(&body.model_id))
                    .map_or_else(|| body.model_name.clone(), |m| m.name.clone());

                footprint.model_3d = Some(Model3D {
                    filepath,
                    // The body's MODEL.2D.X / MODEL.2D.Y.
                    x_offset: body.model_2d_x,
                    y_offset: body.model_2d_y,
                    z_offset: body.z_offset,
                    rotation: body.rotation_z,
                    outline: Vec::new(),
                });

                tracing::trace!(
                    footprint = %footprint.name,
                    model_id = %body.model_id,
                    "Populated model_3d from ComponentBody"
                );
            }
        }
    }

    /// Reads the `FileHeader` stream and parses library metadata.
    ///
    /// The `FileHeader` can be in two formats:
    ///
    /// 1. **Binary version string** (Altium/AltiumSharp format):
    ///    `[string_len:4 LE][string_len:1]["PCB 6.0 Binary Library File"]`
    ///
    /// 2. **Pipe-delimited key=value** (legacy format):
    ///    `|HEADER=Protel for Windows - PCB Library|COMPCOUNT=...|LIBREF0=...|`
    ///
    /// Component metadata is obtained from `/Library/Data` when available.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is not a valid `PcbLib` (wrong file type).
    #[allow(clippy::too_many_lines)] // the FileHeader forms one after another
    fn read_file_header<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
    ) -> AltiumResult<LibraryMetadata> {
        let mut metadata = LibraryMetadata::default();

        // Altium Designer identifies a library by the `FileHeader` text alone
        // (`PCBLIB-FORMAT.md` §2.3, §11 item 1). A file without one, or with
        // a text this reader does not take for a PCB library, is refused:
        // reading it as a library would show primitives Altium Designer may
        // not load, and the next write would put the library text back,
        // changing how Altium Designer loads the file.
        let Some(data) = crate::altium::read_stream_opt(cfb, "/FileHeader") else {
            return Err(AltiumError::wrong_file_type(
                "PcbLib",
                "a compound file without a FileHeader stream",
            ));
        };

        // Try binary version string format first:
        // [string_len:4 LE u32][string_len:1 u8][string_data]
        if data.len() >= 5 {
            let block_len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
            let str_len = data[4] as usize;

            if block_len == str_len && data.len() >= 5 + str_len {
                if let Ok(version) = std::str::from_utf8(&data[5..5 + str_len]) {
                    if version.contains("PCB") && version.contains("Binary Library File") {
                        metadata.header = version.to_string();
                        // After the version string and the 8-byte format
                        // double: `[len:4][len:1][8-char UniqueId]`.
                        let uid = 5 + str_len + 8;
                        if let Some(block) = data.get(uid..) {
                            if block.len() >= 5 {
                                let n = usize::from(block[4]);
                                if let Some(id) = block.get(5..5 + n) {
                                    if !id.is_empty() {
                                        metadata.unique_id =
                                            Some(crate::altium::decode_windows1252(id));
                                    }
                                }
                            }
                        }
                        metadata.pad_via_library_id =
                            crate::altium::read_stream_opt(cfb, "/Library/PadViaLibrary/Data")
                                .and_then(|pvl| {
                                    let text = crate::altium::decode_windows1252(&pvl);
                                    crate::altium::parse_pipe_params(&text)
                                        .get("padvialibrary.libraryid")
                                        .cloned()
                                });
                        tracing::debug!(
                            header = %metadata.header,
                            "Parsed FileHeader (binary version string)"
                        );
                        return Ok(metadata);
                    }
                    if version.contains("Binary File") {
                        // `PCB 6.0 Binary File` is the `.PcbDoc` text; with it
                        // Altium Designer lists the footprints but loads none
                        // of their primitives (§2.3).
                        return Err(AltiumError::wrong_file_type(
                            "PcbLib",
                            format!(
                                "FileHeader text '{version}' (a .PcbDoc text: Altium Designer \
                                 loads no primitives from a library carrying it)"
                            ),
                        ));
                    }
                }
            }
        }

        // Fall back to pipe-delimited key=value format (legacy).
        // Altium stores these as Windows-1252, not UTF-8 (#68).
        let text = crate::altium::decode_windows1252(&data);
        let field_count = text.split('|').count();

        for pair in text.split('|') {
            if let Some((key, value)) = pair.split_once('=') {
                let key_upper = key.to_uppercase();
                match key_upper.as_str() {
                    "HEADER" => {
                        metadata.header = value.to_string();
                    }
                    "COMPCOUNT" => {
                        metadata.component_count = value.parse().unwrap_or(0);
                    }
                    _ => {
                        if let Some(idx_str) = key_upper.strip_prefix("LIBREF") {
                            if let Ok(idx) = idx_str.parse::<usize>() {
                                check_header_index(idx, field_count, "LIBREF")?;
                                while metadata.component_names.len() <= idx {
                                    metadata.component_names.push(String::new());
                                }
                                metadata.component_names[idx] = value.to_string();
                            }
                        } else if let Some(idx_str) = key_upper.strip_prefix("COMPDESCR") {
                            if let Ok(idx) = idx_str.parse::<usize>() {
                                check_header_index(idx, field_count, "COMPDESCR")?;
                                while metadata.component_descriptions.len() <= idx {
                                    metadata.component_descriptions.push(String::new());
                                }
                                metadata.component_descriptions[idx] = value.to_string();
                            }
                        }
                    }
                }
            }
        }

        // Validate file type - must be a PCB library
        if metadata.header.is_empty() {
            return Err(AltiumError::wrong_file_type(
                "PcbLib",
                "a FileHeader without the library text 'PCB 6.0 Binary Library File'",
            ));
        }
        if !metadata.header.contains("PCB Library") && !metadata.header.contains("PCB") {
            let actual_type = if metadata.header.contains("Schematic Library") {
                "SchLib (Schematic Library)"
            } else {
                &metadata.header
            };
            return Err(AltiumError::wrong_file_type("PcbLib", actual_type));
        }

        tracing::debug!(
            header = %metadata.header,
            count = metadata.component_count,
            names = metadata.component_names.len(),
            "Parsed FileHeader (pipe-delimited)"
        );

        Ok(metadata)
    }

    /// Reads the `/Library/Data` stream for component ordering metadata.
    ///
    /// # Format
    ///
    /// ```text
    /// [block_len:4]["|KEY=VAL|..." + \x00]   // parameter block
    /// [component_count:4 LE u32]
    /// [block_len:4][str_len:1][name]          // per component (WriteStringBlock)
    /// ```
    fn read_library_data<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        metadata: &mut LibraryMetadata,
    ) {
        use crate::altium::{
            bytes::read_u32_le,
            framing::{read_block, read_pascal_string},
        };

        metadata.layer_kind_mapping =
            crate::altium::read_stream_opt(cfb, "/Library/LayerKindMapping/Data");
        metadata.embedded_fonts = crate::altium::read_stream_opt(cfb, "/Library/EmbeddedFonts");
        let toc = crate::altium::read_stream_opt(cfb, "/Library/ComponentParamsTOC/Data");
        metadata.component_params_toc = toc.map(|bytes| (bytes, Vec::new()));
        for storage in super::CARRIED_STORAGES {
            let streams = Self::storage_streams(cfb, storage);
            metadata.carried_storages.extend(streams);
        }

        let Some(data) = crate::altium::read_stream_opt(cfb, "/Library/Data") else {
            return;
        };

        // Keep the leading parameter block verbatim — it is the library's own
        // layer stack and board configuration, which the writer replays rather
        // than rebuilding (see `LibraryMetadata::library_params`) — then read
        // the component count that follows it.
        let Some((params, mut offset)) = read_block(&data, 0) else {
            return;
        };
        metadata.library_params = Some(params.strip_suffix(&[0x00]).unwrap_or(params).to_vec());
        let Some(comp_count) = read_u32_le(&data, offset) else {
            return;
        };
        offset += 4;
        let comp_count = comp_count as usize;

        metadata.component_count = comp_count;
        metadata.component_names.clear();

        // Read component names, each a WriteStringBlock wrapping a Pascal string:
        // [block_len:4][str_len:1][name]. Stop gracefully at the first
        // malformed/truncated entry, keeping whatever was parsed.
        for _ in 0..comp_count {
            let Some((name_block, next)) = read_block(&data, offset) else {
                break;
            };
            let (name, _) = read_pascal_string(name_block, 0);
            if !name.is_empty() {
                metadata.component_names.push(name);
            }
            offset = next;
        }

        tracing::debug!(
            count = metadata.component_count,
            names = metadata.component_names.len(),
            "Parsed Library/Data"
        );
    }

    /// Every stream under the storage at `path`, sub-storages included,
    /// keyed by its full `/`-separated path; empty when there is no such
    /// storage.
    fn storage_streams<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        path: &str,
    ) -> Vec<(String, Vec<u8>)> {
        let paths: Vec<String> = cfb
            .walk_storage(path)
            .map(|entries| {
                entries
                    .filter(cfb::Entry::is_stream)
                    .map(|entry| entry.path().to_string_lossy().replace('\\', "/"))
                    .collect()
            })
            .unwrap_or_default();
        paths
            .into_iter()
            .filter_map(|stream| {
                crate::altium::read_stream_opt(cfb, &stream).map(|bytes| (stream, bytes))
            })
            .collect()
    }

    /// Reads the `/Storage` stream for `UniqueIdPrimitiveInformation` mappings.
    ///
    /// This stream contains mappings that link primitives to unique IDs.
    /// The exact format is not fully documented, so this is currently a stub
    /// that logs what we find for future analysis.
    ///
    /// # Format (partially documented)
    ///
    /// The Storage stream appears to contain pipe-delimited key=value pairs
    /// similar to other Altium streams. Known fields:
    /// - `UNIQUEIDPRIMITIVEINFORMATION{N}`: Primitive unique ID mappings
    fn read_storage_stream<F: std::io::Read + std::io::Seek>(cfb: &mut cfb::CompoundFile<F>) {
        let Some(data) = crate::altium::read_stream_opt(cfb, "/Storage") else {
            return;
        };

        // Storage stream is typically ASCII text with pipe-delimited key=value pairs
        if let Ok(text) = String::from_utf8(data) {
            // Count UniqueIdPrimitiveInformation entries for logging
            let uid_count = text.matches("UNIQUEIDPRIMITIVEINFORMATION").count();
            if uid_count > 0 {
                tracing::debug!(
                    count = uid_count,
                    "Found UniqueIdPrimitiveInformation entries in Storage stream"
                );
            }
        }
    }

    /// Reads a component's `WideStrings` stream if present.
    ///
    /// The stream is **per component** (`/{component}/WideStrings`), matching
    /// Altium and our own writer; no `PcbLib` carries a library-wide one.
    fn read_wide_strings<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        path: &std::path::Path,
    ) -> reader::WideStrings {
        crate::altium::read_stream_opt(cfb, path)
            .map(|data| {
                // `[block_len:4][text + \x00]` — the parser takes the payload,
                // so the binary prefix is stripped here.
                reader::parse_wide_strings(data.get(4..).unwrap_or_default())
            })
            .unwrap_or_default()
    }

    /// Reads embedded 3D models from `/Library/Models/` storage.
    ///
    /// Models are stored as:
    /// - `/Library/Models/Header` - Model count and metadata
    /// - `/Library/Models/Data` - GUID-to-index mapping
    /// - `/Library/Models/{N}` - zlib-compressed STEP files
    ///
    /// An error once the models inflate past the read's `budget`.
    fn read_models<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        budget: &mut Budget,
    ) -> AltiumResult<Vec<EmbeddedModel>> {
        // Check if Models storage exists
        let models_storage = std::path::Path::new("/Library/Models");
        if !cfb.is_storage(models_storage) {
            return Ok(Vec::new());
        }

        // Read Header to get model count
        let header_path = models_storage.join("Header");
        let model_count = crate::altium::read_stream_opt(cfb, &header_path)
            .map_or(0, |data| reader::parse_model_header_stream(&data));

        // Read Data stream to get GUID-to-index mapping
        let data_path = models_storage.join("Data");
        let index_data = crate::altium::read_stream_opt(cfb, &data_path).unwrap_or_default();
        let model_index = reader::parse_model_data_stream(&index_data);

        if model_index.is_empty() {
            tracing::debug!("No model index found in /Library/Models/Data");
            return Ok(Vec::new());
        }

        // Read compressed model streams
        let mut model_data: Vec<(usize, Vec<u8>)> = Vec::new();

        // Bound the scan by the indices actually present in the parsed Data
        // index. The Header count (`model_count`) comes straight from the
        // untrusted /Library/Models/Header stream and is uncapped, so it must
        // never drive the loop — a crafted count would otherwise force an
        // unbounded stream scan (DoS). Treat it as advisory only.
        let max_index = model_index
            .iter()
            .map(|record| record.stream_index.saturating_add(1))
            .max()
            .unwrap_or(0);
        if model_count != max_index {
            tracing::debug!(
                header_count = model_count,
                indexed = max_index,
                "Model Header count disagrees with parsed index; using the index"
            );
        }

        // Model streams are numbered 0, 1, 2, ...
        for idx in 0..max_index {
            let stream_path = models_storage.join(idx.to_string());
            if let Some(data) = crate::altium::read_stream_opt(cfb, &stream_path) {
                tracing::trace!(
                    index = idx,
                    size = data.len(),
                    "Read compressed model stream"
                );
                model_data.push((idx, data));
            }
            // Don't break early - indices might not be sequential
        }

        let models = reader::parse_embedded_models(&model_index, &model_data, budget)?;
        tracing::debug!(count = models.len(), "Parsed embedded 3D models");
        Ok(models)
    }

    /// Reads a single footprint from the OLE document, returning it with its
    /// `PATTERN` text — the bytes `Library/Data` lists it under, decoded as
    /// Windows-1252 — for pairing with that list. Records of its `Data`
    /// stream left unread are reported in `omitted`.
    fn read_footprint<F: std::io::Read + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        storage_path: &std::path::Path,
        name: &str,
        omitted: &mut Vec<String>,
    ) -> AltiumResult<(Footprint, String)> {
        // The storage name carries a non-Latin name as UTF-8 bytes; recover it so
        // the footprint is keyed by its true name. The Data stream's own name block
        // overwrites this when present.
        let mut footprint =
            Footprint::new(crate::altium::from_wire_text(name).unwrap_or_else(|| name.to_string()));
        // Remember the storage so a rewrite keeps the footprint where Altium
        // looks for it, whatever name the parameters turn out to carry.
        footprint.storage_name = Some(name.to_string());

        // This component's out-of-line text, read here rather than library-wide
        // because that is where Altium puts it.
        let wide_strings = Self::read_wide_strings(cfb, &storage_path.join("WideStrings"));

        // Read parameters if present
        let params_path = storage_path.join("Parameters");
        let mut pattern = crate::altium::read_stream_opt(cfb, &params_path)
            .map(|params_data| Self::parse_parameters(&mut footprint, &params_data))
            .unwrap_or_default();

        // The footprint `Header` count: Altium Designer reads at most this
        // many records (`PCBLIB-FORMAT.md` §7.2, §11 item 3).
        let record_limit = crate::altium::read_stream_opt(cfb, storage_path.join("Header"))
            .and_then(|header| crate::altium::bytes::read_u32_le(&header, 0))
            .map(|count| count as usize);

        // Read Data stream (contains primitives)
        let data_path = storage_path.join("Data");
        if cfb.is_stream(&data_path) {
            let mut stream = cfb.open_stream(&data_path).map_err(|e| {
                AltiumError::invalid_ole(format!("Failed to open Data stream: {e}"))
            })?;
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut stream, &mut data).map_err(|e| {
                AltiumError::invalid_ole(format!("Failed to read Data stream: {e}"))
            })?;

            let name_block = reader::parse_records(
                &mut footprint,
                &data,
                Some(&wide_strings),
                record_limit,
                omitted,
            )
            .map_err(|message| AltiumError::parse_error(0, message))?;
            // The footprint's name is its `Data` name block; a `PATTERN` that
            // differs from it is ignored (`PCBLIB-FORMAT.md` §2.6). While the
            // two agree the name stays as `Parameters` gives it, with its
            // `UNICODE__PATTERN` twin (§4.2, §11 item 4).
            let block = crate::altium::decode_windows1252(&name_block);
            if !block.is_empty() && block != pattern {
                tracing::warn!(
                    storage = %name,
                    name_block = %block,
                    pattern = %pattern,
                    "PATTERN differs from the Data name block; the name block names the footprint"
                );
                footprint.name = crate::altium::unicode_field_text(None, &block);
                pattern = block;
            }
        }

        // PrimitiveGuids holds Altium's stable per-primitive identity, keyed
        // by the primitive's ordinal among ALL the footprint's primitives in
        // Data-stream order — which right after parsing is exactly the
        // sequence `write_sequence()` yields. Each identity is attached to the
        // primitive it names (with the record's kind cross-checked, so a
        // foreign file with a shifted ordinal base mis-attaches nothing);
        // kind 85 is the footprint record's own identity.
        let guid_path = storage_path.join("PrimitiveGuids/Data");
        if let Some(guid_data) = crate::altium::read_stream_opt(cfb, &guid_path) {
            reader::apply_primitive_guids(
                &mut footprint,
                &reader::parse_primitive_guids(&guid_data),
            );
            footprint.primitive_guids_as_read = Some(guid_data);
        }

        // Read UniqueIDPrimitiveInformation stream if present (contains unique IDs for primitives)
        let unique_id_path = storage_path.join("UniqueIDPrimitiveInformation/Data");
        if let Some(uid_data) = crate::altium::read_stream_opt(cfb, &unique_id_path) {
            let unique_ids = reader::parse_unique_id_stream(&uid_data);
            reader::apply_unique_ids(&mut footprint, &unique_ids);
        }

        // Every other stream of the storage, carried verbatim.
        let root = storage_path.to_string_lossy().replace('\\', "/");
        let prefix = format!("{}/", root.trim_end_matches('/'));
        footprint.carried_streams = Self::storage_streams(cfb, &root)
            .into_iter()
            .filter_map(|(path, bytes)| {
                let relative = path.strip_prefix(&prefix)?.to_string();
                (!READ_FOOTPRINT_STREAMS.contains(&relative.as_str())).then_some((relative, bytes))
            })
            .collect();
        if !footprint.carried_streams.is_empty() {
            footprint.carried_streams_sequence = footprint.kind_sequence();
        }

        Ok((footprint, pattern))
    }

    /// Parses the Parameters stream — `[len:4]["|KEY=VALUE|…" NUL]`, or the
    /// bare text — into the footprint and returns its `PATTERN` text: the
    /// bytes decoded as Windows-1252, which is how `Library/Data` names the
    /// footprint.
    ///
    /// The name and description come from the `UNICODE__PATTERN` and
    /// `UNICODE__DESCRIPTION` twins when the block carries them and from the
    /// plain keys otherwise ([`crate::altium::unicode_field_text`]); `HEIGHT`
    /// is Altium's mil string. Every other key is carried verbatim in
    /// `additional_parameters`, with the whole order in `param_key_order` —
    /// unless the block is exactly what the writer produces from scratch for
    /// this name, description and height, in which case both stay empty and
    /// the writer regenerates it.
    fn parse_parameters(footprint: &mut Footprint, data: &[u8]) -> String {
        // Detect whether stream has a 4-byte length header or is raw text.
        // With header: first 4 bytes are u32 LE length, followed by pipe-delimited text.
        // Raw text: starts directly with '|' character.
        let text_data = if data.len() >= 4 {
            let potential_len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
            // Valid header if: length is plausible AND text would start with '|'
            if potential_len > 0
                && potential_len <= data.len().saturating_sub(4)
                && data.get(4) == Some(&b'|')
            {
                &data[4..]
            } else {
                data
            }
        } else {
            data
        };

        // Altium stores parameter strings as Windows-1252, not UTF-8 (#68).
        let decoded = crate::altium::decode_windows1252(text_data);
        let text = decoded.split('\0').next().unwrap_or_default();
        // Values verbatim: a trimmed description would not write back the
        // same bytes.
        let params: Vec<(String, String)> = text
            .split('|')
            .filter_map(|part| part.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let value_of = |wanted: &str| {
            params
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
                .map(|(_, value)| value.as_str())
        };

        let pattern = value_of("PATTERN").unwrap_or_default().to_string();
        let name = crate::altium::unicode_field_text(value_of("UNICODE__PATTERN"), &pattern);
        // An empty PATTERN leaves the name the storage gave.
        if !name.is_empty() {
            footprint.name = name;
        }
        footprint.description = crate::altium::unicode_field_text(
            value_of("UNICODE__DESCRIPTION"),
            value_of("DESCRIPTION").unwrap_or_default(),
        );
        footprint.height = reader::parse_mil_value(value_of("HEIGHT"));

        let mut canonical = Footprint::new(footprint.name.clone());
        canonical.description.clone_from(&footprint.description);
        canonical.height = footprint.height;
        if super::writer::build_footprint_params(&canonical) != text {
            footprint.param_key_order = params.iter().map(|(key, _)| key.clone()).collect();
            footprint.additional_parameters = params
                .into_iter()
                .filter(|(key, _)| !key.eq_ignore_ascii_case("HEIGHT"))
                .collect();
        }
        pattern
    }
}

/// Refuses a legacy `FileHeader` `LIBREF{n}`/`COMPDESCR{n}` index at or past
/// the header's field count. Each name or description needs its own field, so
/// such an index is malformed, and bounding it keeps a crafted index from
/// growing the metadata vectors until the process aborts.
fn check_header_index(idx: usize, field_count: usize, key: &str) -> AltiumResult<()> {
    if idx < field_count {
        Ok(())
    } else {
        Err(AltiumError::parse_error(
            0,
            format!("FileHeader {key} index exceeds its {field_count} fields"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::PcbLib;
    use std::io::Write;

    /// Builds a minimal compound document carrying just a `/FileHeader`
    /// stream, so the header paths can be driven without an Altium file.
    fn library_with_header(path: &std::path::Path, header: &[u8]) {
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream.write_all(header).expect("write FileHeader");
        }
        compound.flush().expect("flush compound document");
    }

    fn temp_dir() -> tempfile::TempDir {
        std::fs::create_dir_all(".tmp").expect("create .tmp");
        let root = std::path::Path::new(".tmp")
            .canonicalize()
            .expect("canonicalise .tmp");
        tempfile::tempdir_in(root).expect("create temp dir")
    }

    /// Runs `body` with a TRACE-level subscriber installed on this thread.
    /// The reader reports what it found — and what it gave up on — through
    /// `tracing`, and those fields are only evaluated when a subscriber wants
    /// them, so a damaged file has to be read under one to prove the
    /// diagnostics themselves are well-formed.
    fn with_tracing<T>(body: impl FnOnce() -> T) -> T {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_test_writer()
            .finish();
        tracing::subscriber::with_default(subscriber, body)
    }

    #[test]
    fn the_legacy_pipe_delimited_header_still_parses() {
        // Older libraries carry a key=value header instead of the binary
        // version string, and the component order and descriptions live in it.
        // Losing that ordering is what `reorder_components` writes, so the
        // fallback has to keep working.
        let dir = temp_dir();
        let path = dir.path().join("Legacy.PcbLib");
        library_with_header(
            &path,
            b"|HEADER=Protel for Windows - PCB Library|COMPCOUNT=2\
              |LIBREF0=FIRST|LIBREF1=SECOND|COMPDESCR0=first part|COMPDESCR1=second part|",
        );

        let library = with_tracing(|| PcbLib::open(&path).expect("a legacy header should read"));
        assert_eq!(library.metadata.component_count, 2);
        assert_eq!(library.metadata.component_names, vec!["FIRST", "SECOND"]);
        assert_eq!(
            library.metadata.component_descriptions,
            vec!["first part", "second part"]
        );
    }

    #[test]
    fn out_of_order_indices_land_in_their_own_slots() {
        // The indices are positional, not sequential, so a header listing
        // LIBREF2 before LIBREF0 must still place each name at its own index
        // rather than in arrival order.
        let dir = temp_dir();
        let path = dir.path().join("Sparse.PcbLib");
        library_with_header(
            &path,
            b"|HEADER=Protel for Windows - PCB Library|LIBREF2=THIRD|LIBREF0=FIRST|",
        );

        let library = PcbLib::open(&path).expect("a sparse header should read");
        assert_eq!(library.metadata.component_names.len(), 3);
        assert_eq!(library.metadata.component_names[0], "FIRST");
        // The gap is filled rather than shifting the later entry down.
        assert_eq!(library.metadata.component_names[1], "");
        assert_eq!(library.metadata.component_names[2], "THIRD");
    }

    #[test]
    fn a_header_index_past_its_fields_is_refused() {
        // The index is file-derived and grows the name and description
        // vectors up to it, so an unchecked huge index aborts the process on
        // allocation failure. It has to be refused as a parse error instead.
        let dir = temp_dir();
        for key in ["LIBREF", "COMPDESCR"] {
            let path = dir.path().join(format!("{key}.PcbLib"));
            library_with_header(
                &path,
                format!("|HEADER=Protel for Windows - PCB Library|{key}4000000000=X|").as_bytes(),
            );

            let err = PcbLib::open(&path).expect_err("a huge index must be refused");
            assert!(err.to_string().contains("exceeds"), "{key}: {err}");
        }
    }

    #[test]
    fn a_schematic_library_is_refused_by_name() {
        // Opening a SchLib as a PcbLib has to say which it actually is —
        // silently reading it as an empty footprint library would look like a
        // library that lost all its parts.
        let dir = temp_dir();
        let path = dir.path().join("Actually.PcbLib");
        library_with_header(&path, b"|HEADER=Protel for Windows - Schematic Library|");

        let err = PcbLib::open(&path).expect_err("a schematic library must be refused");
        let message = err.to_string();
        assert!(message.contains("SchLib"), "{message}");
    }

    #[test]
    fn an_unrecognised_header_names_itself_in_the_rejection() {
        let dir = temp_dir();
        let path = dir.path().join("Foreign.PcbLib");
        library_with_header(&path, b"|HEADER=Some Other Tool Library|");

        let err = PcbLib::open(&path).expect_err("a foreign header must be refused");
        assert!(err.to_string().contains("Some Other Tool"), "{err}");
    }

    /// Builds a library carrying one footprint storage: a `Parameters` block
    /// (the canonical name and description live there, not in the storage
    /// name), a `Data` stream, and a library-level `/Storage` stream.
    fn library_with_footprint(path: &std::path::Path, ole_name: &str, parameters: &[u8]) {
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream
                .write_all(
                    format!(
                        "|HEADER=Protel for Windows - PCB Library|COMPCOUNT=1|LIBREF0={ole_name}"
                    )
                    .as_bytes(),
                )
                .expect("write FileHeader");
        }
        compound
            .create_storage(format!("/{ole_name}"))
            .expect("create footprint storage");
        {
            let mut stream = compound
                .create_stream(format!("/{ole_name}/Parameters"))
                .expect("create Parameters");
            stream.write_all(parameters).expect("write Parameters");
        }
        {
            let mut stream = compound
                .create_stream(format!("/{ole_name}/Data"))
                .expect("create Data");
            // The name block holds the footprint name, as PATTERN does
            // (`PCBLIB-FORMAT.md` §2.6); with no PATTERN, the storage name.
            let text = String::from_utf8_lossy(parameters);
            let name = text
                .split(['|', '\0'])
                .find_map(|pair| pair.strip_prefix("PATTERN="))
                .filter(|pattern| !pattern.is_empty())
                .unwrap_or(ole_name);
            let mut data = u32::try_from(name.len() + 1)
                .unwrap()
                .to_le_bytes()
                .to_vec();
            data.push(u8::try_from(name.len()).unwrap());
            data.extend_from_slice(name.as_bytes());
            stream.write_all(&data).expect("write Data");
        }
        {
            let mut stream = compound.create_stream("/Storage").expect("create Storage");
            stream
                .write_all(b"|UNIQUEIDPRIMITIVEINFORMATION=1|")
                .expect("write Storage");
        }
        compound.flush().expect("flush compound document");
    }

    /// An Altium-authored library stores `EC6*5.4` under `EC6_5.4`, and one
    /// authored on a non-1252 locale names a footprint in that locale's bytes
    /// in PATTERN and Library/Data while its storage carries the true text.
    /// The storage beside the bytes identifies the code page — GBK here — so
    /// the name reads as itself; both storages are found by name for ordering,
    /// remembered as the footprint's storage, and kept — bytes and storages
    /// alike — through a rewrite (#507).
    #[test]
    fn storage_names_are_carried_and_kept_through_a_rewrite() {
        let dir = temp_dir();
        let path = dir.path().join("Authored.PcbLib");
        let star = ("EC6_5.4", b"EC6*5.4".as_slice());
        let gbk = ("\u{FF08}0402", b"\xA3\xA80402".as_slice());
        library_with_raw_named_footprints(&path, &[star, gbk]);

        let mut library = PcbLib::open(&path).expect("the library should open");
        assert_eq!(library.metadata().ansi_code_page, Some(936), "GBK detected");
        assert_eq!(library.names(), vec!["EC6*5.4", "\u{FF08}0402"]);
        assert_eq!(
            library.get("EC6*5.4").unwrap().storage_name.as_deref(),
            Some("EC6_5.4")
        );
        assert_eq!(
            library.get("\u{FF08}0402").unwrap().storage_name.as_deref(),
            Some("\u{FF08}0402")
        );

        let out = dir.path().join("Rewritten.PcbLib");
        library.save(&out).expect("save");
        let mut cfb = cfb::open(&out).expect("open compound document");
        assert!(cfb.is_storage("/EC6_5.4"));
        assert!(cfb.is_storage("/\u{FF08}0402"));
        let parameters =
            crate::altium::read_stream_opt(&mut cfb, "/\u{FF08}0402/Parameters").unwrap();
        assert!(
            parameters.windows(8).any(|w| w == b"|PATTERN"),
            "parameters block present"
        );
        assert!(
            parameters.windows(6).any(|w| w == b"\xA3\xA80402"),
            "the locale's own bytes are written back"
        );
        drop(cfb);
        let back = PcbLib::open(&out).expect("reopen");
        assert_eq!(back.names(), library.names(), "order and names survive");
    }

    /// Builds a library whose `Library/Data` lists footprints by the exact
    /// bytes their `PATTERN` carries, each under the given storage name.
    fn library_with_raw_named_footprints(path: &std::path::Path, footprints: &[(&str, &[u8])]) {
        use std::io::Write as _;
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream
                .write_all(b"|HEADER=Protel for Windows - PCB Library|")
                .expect("write FileHeader");
        }
        compound.create_storage("/Library").expect("create Library");
        {
            let mut stream = compound
                .create_stream("/Library/Data")
                .expect("create Library/Data");
            let mut data = Vec::new();
            crate::altium::framing::write_cstring_param_block(
                &mut data,
                b"|KIND=Protel_Advanced_PCB_Library|",
            );
            data.extend_from_slice(&u32::try_from(footprints.len()).unwrap().to_le_bytes());
            for (_, pattern) in footprints {
                crate::altium::framing::write_string_block(&mut data, pattern);
            }
            stream.write_all(&data).expect("write Library/Data");
        }
        for (storage, pattern) in footprints {
            compound
                .create_storage(format!("/{storage}"))
                .expect("create footprint storage");
            {
                let mut stream = compound
                    .create_stream(format!("/{storage}/Parameters"))
                    .expect("create Parameters");
                let mut text = b"|PATTERN=".to_vec();
                text.extend_from_slice(pattern);
                text.extend_from_slice(b"|DESCRIPTION=authored");
                let mut block = Vec::new();
                crate::altium::framing::write_cstring_param_block(&mut block, &text);
                stream.write_all(&block).expect("write Parameters");
            }
            {
                let mut stream = compound
                    .create_stream(format!("/{storage}/Data"))
                    .expect("create Data");
                let mut data = Vec::new();
                crate::altium::framing::write_string_block(&mut data, pattern);
                stream.write_all(&data).expect("write Data");
            }
        }
        compound.flush().expect("flush compound document");
    }

    /// Library/Data lists footprints by their real names while a name past the
    /// 31-unit cap is stored truncated; the root `SectionKeys` stream — Altium's
    /// binary layout, or the text layout this crate wrote before #507 — maps
    /// one to the other, and with no stream at all the cap rule does. In every
    /// case the authored order holds and no footprint is appended as an orphan.
    #[test]
    fn truncated_storages_are_ordered_through_section_keys() {
        let long = "GENERIC_MLCC_CAP_0402_IPC_MEDIUM_DENSITY";
        let storage = "GENERIC_MLCC_CAP_0402_IPC_MEDIU";
        let pairs = vec![(long.to_string(), storage.to_string())];
        let binary = crate::altium::encode_pcblib_section_keys(&pairs)
            .unwrap()
            .unwrap();
        let text = crate::altium::encode_schlib_section_keys(&pairs).unwrap();
        let dir = temp_dir();
        for (label, keys) in [
            ("Binary", Some(binary.as_slice())),
            ("Text", Some(text.as_slice())),
            ("None", None),
        ] {
            let path = dir.path().join(format!("{label}.PcbLib"));
            library_with_ordered_footprints(&path, &[(long, storage), ("SHORT", "SHORT")], keys);
            let library = PcbLib::open(&path).expect("the library should open");
            assert_eq!(
                library.names(),
                vec![long.to_string(), "SHORT".to_string()],
                "{label}"
            );
        }
    }

    /// Builds a library whose `Library/Data` lists `(real name, storage name)`
    /// footprints in order, each storage holding a `Parameters` block naming
    /// the real name in PATTERN, plus an optional root `SectionKeys` stream.
    fn library_with_ordered_footprints(
        path: &std::path::Path,
        footprints: &[(&str, &str)],
        section_keys: Option<&[u8]>,
    ) {
        use std::io::Write as _;
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream
                .write_all(b"|HEADER=Protel for Windows - PCB Library|")
                .expect("write FileHeader");
        }
        compound.create_storage("/Library").expect("create Library");
        {
            let mut stream = compound
                .create_stream("/Library/Data")
                .expect("create Library/Data");
            let mut data = Vec::new();
            crate::altium::framing::write_cstring_param_block(
                &mut data,
                b"|KIND=Protel_Advanced_PCB_Library|",
            );
            data.extend_from_slice(&u32::try_from(footprints.len()).unwrap().to_le_bytes());
            for (real, _) in footprints {
                crate::altium::framing::write_string_block(&mut data, real.as_bytes());
            }
            stream.write_all(&data).expect("write Library/Data");
        }
        if let Some(keys) = section_keys {
            let mut stream = compound
                .create_stream("/SectionKeys")
                .expect("create SectionKeys");
            stream.write_all(keys).expect("write SectionKeys");
        }
        for (real, storage) in footprints {
            compound
                .create_storage(format!("/{storage}"))
                .expect("create footprint storage");
            {
                let mut stream = compound
                    .create_stream(format!("/{storage}/Parameters"))
                    .expect("create Parameters");
                let mut block = Vec::new();
                crate::altium::framing::write_cstring_param_block(
                    &mut block,
                    format!("|PATTERN={real}|DESCRIPTION=ordered").as_bytes(),
                );
                stream.write_all(&block).expect("write Parameters");
            }
            {
                let mut stream = compound
                    .create_stream(format!("/{storage}/Data"))
                    .expect("create Data");
                let mut data = Vec::new();
                // The name block holds the full name (`PCBLIB-FORMAT.md` §2.6).
                crate::altium::framing::write_string_block(&mut data, real.as_bytes());
                stream.write_all(&data).expect("write Data");
            }
        }
        compound.flush().expect("flush compound document");
    }

    #[test]
    fn the_canonical_name_comes_from_parameters_not_the_storage_name() {
        // OLE storage names are capped at 31 characters, so a longer footprint
        // name only survives in PATTERN. Taking the storage name instead would
        // silently truncate every long name in the library.
        let dir = temp_dir();
        let path = dir.path().join("Named.PcbLib");
        library_with_footprint(
            &path,
            "TRUNCATED_OLE_NAME",
            b"|PATTERN=A_MUCH_LONGER_FOOTPRINT_NAME_THAN_OLE_ALLOWS|DESCRIPTION=a described part",
        );

        let library = PcbLib::open(&path).expect("the library should open");
        assert_eq!(library.len(), 1);
        let fp = library.iter().next().expect("one footprint");
        assert_eq!(fp.name, "A_MUCH_LONGER_FOOTPRINT_NAME_THAN_OLE_ALLOWS");
        assert_eq!(fp.description, "a described part");
    }

    /// Writes `lib` to memory and returns the compound file bytes.
    fn written(lib: &mut PcbLib) -> Vec<u8> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).expect("write");
        buffer.into_inner()
    }

    /// `bytes` with the stream at `path` replaced by `content`.
    fn with_stream(bytes: Vec<u8>, path: &str, content: &[u8]) -> Vec<u8> {
        let mut compound = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).expect("open");
        compound.remove_stream(path).expect("drop stream");
        compound
            .create_stream(path)
            .expect("recreate stream")
            .write_all(content)
            .expect("write stream");
        compound.flush().expect("flush");
        compound.into_inner().into_inner()
    }

    /// The bytes of the stream at `path`.
    fn stream_of(bytes: &[u8], path: &str) -> Vec<u8> {
        let mut compound =
            cfb::CompoundFile::open(std::io::Cursor::new(bytes.to_vec())).expect("open");
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut compound.open_stream(path).expect("stream"), &mut data)
            .expect("read");
        data
    }

    /// v1.6.1 put the entry size at 194 even on a pad marked N = 26.
    /// A genuine 202-byte base can have the same four bytes there as part
    /// of its delay. Both overrides must survive an unrelated append.
    #[test]
    fn a_v161_pad_override_is_repaired_without_moving_a_current_one() {
        use crate::altium::framing::read_block;
        use crate::altium::pcblib::{Footprint, Pad, PolygonConnect, PowerPlaneConnectStyle};
        use std::io::Cursor;

        let mut fp = Footprint::new("P");
        let mut pad = Pad::smd("1", 0.0, 0.0, 1.0, 1.0);
        pad.polygon_connect = Some(PolygonConnect {
            style: PowerPlaneConnectStyle::Direct,
            ..PolygonConnect::default()
        });
        fp.add_pad(pad);
        fp.add_pad(Pad::smd("2", 2.0, 0.0, 1.0, 1.0));
        let mut lib = PcbLib::new();
        lib.add(fp);
        let bytes = written(&mut lib);
        let data = stream_of(&bytes, "/P/Data");
        let mut prefix = read_block(&data, 0).unwrap().1 + 1; // name and pad type
        for _ in 0..4 {
            prefix = read_block(&data, prefix).unwrap().1;
        }
        assert_eq!(read_block(&data, prefix).unwrap().0.len(), 236);
        let start = prefix + 4;
        for legacy in [true, false] {
            let mut input = data.clone();
            input[start + 180..start + 184].copy_from_slice(&1.5_f32.to_le_bytes());
            input[start + 194..start + 202].copy_from_slice(&1.5_f64.to_le_bytes());
            input[start + 222] = 0x7d; // unmodelled entry byte
            if !legacy {
                input[start + 194..start + 198].copy_from_slice(&30_u32.to_le_bytes());
            }
            let expected = input[start + 172..start + 236].to_vec();
            if legacy {
                input.drain(start + 194..start + 202);
                input[prefix..start].copy_from_slice(&228_u32.to_le_bytes());
            }
            let file = with_stream(bytes.clone(), "/P/Data", &input);
            let mut back = PcbLib::read(Cursor::new(file)).unwrap();
            let pads = &back.get("P").unwrap().pads;
            assert_eq!(pads.len(), 2);
            assert_eq!(pads[1].polygon_connect, None);
            let connect = pads[0].polygon_connect.expect("override");
            assert_eq!(connect.style, PowerPlaneConnectStyle::Direct);

            back.add(Footprint::new("OTHER"));
            let saved = written(&mut back);
            let stream = stream_of(&saved, "/P/Data");
            let block = read_block(&stream, prefix).unwrap().0;
            assert_eq!(&block[172..], expected, "legacy = {legacy}");
            let reread = PcbLib::read(Cursor::new(saved)).unwrap();
            assert_eq!(
                reread.get("P").unwrap().pads[0].polygon_connect,
                Some(connect)
            );
        }
    }

    /// A region of 8 000 vertices has a block of about 128 000 bytes. Every
    /// block is sized from its own prefix (`PCBLIB-FORMAT.md` §1.4, §8.1), so
    /// the region and the track after it read back whole.
    #[test]
    fn a_region_block_over_100_kb_reads_back_whole() {
        use crate::altium::pcblib::{Footprint, Layer, Region, Track, Vertex};
        let mut fp = Footprint::new("LOGO");
        let mut region = Region::rectangle(0.0, 0.0, 1.0, 1.0, Layer::TopOverlay);
        region.vertices = (0..8000)
            .map(|i| {
                let a = f64::from(i) * std::f64::consts::TAU / 8000.0;
                Vertex {
                    x: 5.0 * a.cos(),
                    y: 5.0 * a.sin(),
                }
            })
            .collect();
        fp.add_region(region);
        fp.add_track(Track::new(0.0, 0.0, 1.0, 0.0, 0.1, Layer::TopOverlay));
        let mut lib = PcbLib::new();
        lib.add(fp);
        let bytes = written(&mut lib);
        assert!(stream_of(&bytes, "/LOGO/Data").len() > 100_000);

        let back = PcbLib::read(std::io::Cursor::new(bytes)).expect("reads");
        let fp = back.get("LOGO").unwrap();
        assert_eq!(fp.regions[0].vertices.len(), 8000);
        assert_eq!(fp.tracks.len(), 1, "the record after the large one is kept");
    }

    /// A record that lies inside the stream but cannot be read fails the
    /// whole read, so no write can save the footprint without it; trailing
    /// bytes too short for a record and a last record cut short by the end
    /// of the stream end the records quietly, as in Altium Designer
    /// (`PCBLIB-FORMAT.md` §7.1).
    #[test]
    fn an_unreadable_record_fails_the_read_but_a_cut_one_does_not() {
        use crate::altium::pcblib::{Footprint, Pad};
        let mut fp = Footprint::new("P");
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        fp.add_pad(Pad::smd("2", 2.0, 0.0, 1.0, 1.0));
        let mut lib = PcbLib::new();
        lib.add(fp);
        let bytes = written(&mut lib);
        let data = stream_of(&bytes, "/P/Data");
        // Lift the `Header` count out of the way of these checks.
        let bytes = with_stream(bytes, "/P/Header", &99u32.to_le_bytes());

        // An unknown record type followed by a whole record's worth of bytes.
        let mut unknown = data.clone();
        unknown.extend_from_slice(&[0x07, 4, 0, 0, 0, 1, 2, 3, 4]);
        let err = PcbLib::read(std::io::Cursor::new(with_stream(
            bytes.clone(),
            "/P/Data",
            &unknown,
        )))
        .expect_err("an unreadable record must fail the read");
        assert!(err.to_string().contains("unknown type"), "{err}");

        // A track record whose block is too short for a track.
        let mut short = data.clone();
        short.extend_from_slice(&[0x04, 3, 0, 0, 0, 1, 2, 3]);
        let err = PcbLib::read(std::io::Cursor::new(with_stream(
            bytes.clone(),
            "/P/Data",
            &short,
        )))
        .expect_err("a refused record must fail the read");
        assert!(err.to_string().contains("record 2"), "{err}");

        // Trailing bytes too short for a record, then a cut last record.
        let mut trailing = data.clone();
        trailing.extend_from_slice(&[0, 1, 2, 3]);
        let mut cut = data.clone();
        cut.extend_from_slice(&data[data.len() - 40..]);
        cut.truncate(data.len() + 20);
        cut[data.len()] = 0x02;
        for (label, stream) in [("trailing", trailing), ("cut", cut)] {
            let lib = PcbLib::read(std::io::Cursor::new(with_stream(
                bytes.clone(),
                "/P/Data",
                &stream,
            )))
            .unwrap_or_else(|e| panic!("{label}: {e}"));
            assert_eq!(lib.get("P").unwrap().pads.len(), 2, "{label}");
        }
    }

    /// Altium Designer reads at most the footprint `Header` count of records
    /// and stops at the end of `Data` if it comes first
    /// (`PCBLIB-FORMAT.md` §7.2, §2.6, §11 item 3).
    #[test]
    fn the_header_count_limits_the_records_read() {
        use crate::altium::pcblib::{Footprint, Pad};
        let mut fp = Footprint::new("H");
        for i in 0..3 {
            fp.add_pad(Pad::smd(
                (i + 1).to_string(),
                f64::from(i) * 2.0,
                0.0,
                1.0,
                1.0,
            ));
        }
        let mut lib = PcbLib::new();
        lib.add(fp);
        let bytes = written(&mut lib);
        assert_eq!(stream_of(&bytes, "/H/Header"), 3u32.to_le_bytes());
        for (count, pads) in [(0u32, 0usize), (2, 2), (3, 3), (99, 3)] {
            let mut lib = PcbLib::read(std::io::Cursor::new(with_stream(
                bytes.clone(),
                "/H/Header",
                &count.to_le_bytes(),
            )))
            .expect("reads");
            assert_eq!(lib.get("H").unwrap().pads.len(), pads, "Header {count}");
            // Records left past the count are reported, and the library
            // cannot be written back without them.
            if pads < 3 {
                let [warning] = lib.read_warnings() else {
                    panic!("Header {count}: {:?}", lib.read_warnings());
                };
                assert!(
                    warning.contains("'H'") && warning.contains("Header"),
                    "{warning}"
                );
                assert!(lib.ensure_complete().is_err());
                let mut sink = std::io::Cursor::new(Vec::new());
                let err = lib.write(&mut sink).expect_err("a lossy write is refused");
                assert!(err.to_string().contains("incomplete PcbLib"), "{err}");
                assert!(sink.into_inner().is_empty(), "nothing is written");
            } else {
                assert!(lib.read_warnings().is_empty(), "Header {count}");
                lib.ensure_complete().expect("complete");
            }
        }

        // The maintainer's case: Header 3 -> 2, then an unrelated footprint
        // appended. The append is refused and the file keeps its bytes.
        let dir = temp_dir();
        let path = dir.path().join("Counted.PcbLib");
        let doctored = with_stream(bytes, "/H/Header", &2u32.to_le_bytes());
        std::fs::write(&path, &doctored).unwrap();
        let mut lib = PcbLib::open(&path).expect("still reads");
        assert_eq!(lib.get("H").unwrap().pads.len(), 2);
        assert!(PcbLib::open_complete(&path).is_err());
        lib.add(Footprint::new("Other"));
        let err = lib.save(&path).expect_err("the append is refused");
        assert!(err.to_string().contains("Header"), "{err}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            doctored,
            "the file is unchanged"
        );
    }

    /// A last record cut short by the end of `Data` is left out as Altium
    /// Designer leaves it out (`PCBLIB-FORMAT.md` §7.1), reported, and the
    /// library is not written back without it.
    #[test]
    fn a_record_cut_short_is_reported_and_blocks_a_rewrite() {
        use crate::altium::pcblib::{Footprint, Pad};
        let mut fp = Footprint::new("C");
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        fp.add_pad(Pad::smd("2", 2.0, 0.0, 1.0, 1.0));
        let mut lib = PcbLib::new();
        lib.add(fp);
        let bytes = written(&mut lib);
        let data = stream_of(&bytes, "/C/Data");
        let cut = with_stream(bytes, "/C/Data", &data[..data.len() - 10]);
        let mut lib = PcbLib::read(std::io::Cursor::new(cut)).expect("reads");
        assert_eq!(lib.get("C").unwrap().pads.len(), 1);
        let [warning] = lib.read_warnings() else {
            panic!("{:?}", lib.read_warnings());
        };
        assert!(warning.contains("cut short"), "{warning}");
        assert!(lib.write(std::io::Cursor::new(Vec::new())).is_err());
    }

    /// The footprint's name is its `Data` name block: a `PATTERN` (and its
    /// twin) that differs from it is ignored (`PCBLIB-FORMAT.md` §2.6, the
    /// storage `PCBComponent_1` with name block `Zed` shows as `Zed`), and a
    /// write puts the name block's name back into `PATTERN`.
    #[test]
    fn the_name_block_names_the_footprint_over_a_stale_pattern() {
        let dir = temp_dir();
        let path = dir.path().join("Renamed.PcbLib");
        let mut compound = cfb::create(&path).expect("create compound document");
        compound
            .create_stream("/FileHeader")
            .unwrap()
            .write_all(&file_header(b"PCB 6.0 Binary Library File"))
            .unwrap();
        compound.create_storage("/PCBComponent_1").unwrap();
        compound
            .create_stream("/PCBComponent_1/Parameters")
            .unwrap()
            .write_all(b"|PATTERN=Old|DESCRIPTION=kept")
            .unwrap();
        let mut data = Vec::new();
        crate::altium::framing::write_string_block(&mut data, b"Zed");
        compound
            .create_stream("/PCBComponent_1/Data")
            .unwrap()
            .write_all(&data)
            .unwrap();
        compound.flush().unwrap();
        drop(compound);

        let mut library = PcbLib::open(&path).expect("the library should open");
        assert_eq!(library.names(), vec!["Zed".to_string()]);
        let fp = library.get("Zed").expect("found by its name block");
        assert_eq!(fp.description, "kept");
        let out = dir.path().join("Rewritten.PcbLib");
        library.save(&out).unwrap();
        let mut compound = cfb::open(&out).unwrap();
        let storage = compound
            .walk()
            .find(|e| {
                e.is_storage()
                    && e.name() != "Library"
                    && e.path().parent() == Some(std::path::Path::new("/"))
                    && e.name() != "FileVersionInfo"
            })
            .map(|e| e.path().to_path_buf())
            .unwrap();
        let mut params = Vec::new();
        std::io::Read::read_to_end(
            &mut compound.open_stream(storage.join("Parameters")).unwrap(),
            &mut params,
        )
        .unwrap();
        let text = String::from_utf8_lossy(&params);
        assert!(text.contains("|PATTERN=Zed|"), "{text}");
        assert!(!text.contains("Old"), "{text}");
    }

    #[test]
    fn a_parameters_block_is_read_with_or_without_its_length_prefix() {
        // Altium writes the block length-prefixed; hand-built and older files
        // start straight at the pipe. Both have to yield the same name, or the
        // footprint loads under its truncated storage name instead.
        let dir = temp_dir();
        let bare = b"|PATTERN=BARE_FORM|DESCRIPTION=no prefix".to_vec();

        let mut prefixed = u32::try_from(bare.len()).unwrap().to_le_bytes().to_vec();
        prefixed.extend_from_slice(&bare);

        for (name, parameters, expected) in [
            ("Bare.PcbLib", bare, "BARE_FORM"),
            ("Prefixed.PcbLib", prefixed, "BARE_FORM"),
        ] {
            let path = dir.path().join(name);
            library_with_footprint(&path, "FP", &parameters);
            let library = PcbLib::open(&path).expect("the library should open");
            assert_eq!(
                library.iter().next().expect("one footprint").name,
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn a_footprint_with_no_pattern_keeps_its_storage_name() {
        // An empty or absent PATTERN is not a name; falling back to the
        // storage name is what keeps such a footprint addressable at all.
        let dir = temp_dir();
        let path = dir.path().join("NoPattern.PcbLib");
        library_with_footprint(&path, "FALLBACK", b"|PATTERN=|DESCRIPTION=empty pattern");

        let library = PcbLib::open(&path).expect("the library should open");
        assert_eq!(
            library.iter().next().expect("one footprint").name,
            "FALLBACK"
        );
    }

    #[test]
    fn a_header_stream_too_short_to_hold_a_version_string_is_refused() {
        // The binary form is length-prefixed; a truncated one must fall
        // through to the key=value reader rather than slicing out of bounds,
        // and, holding no library text, is refused (`PCBLIB-FORMAT.md` §11
        // item 1: check the `FileHeader` text).
        let dir = temp_dir();
        let path = dir.path().join("Short.PcbLib");
        library_with_header(&path, &[1, 0, 0]);

        let err = PcbLib::open(&path).expect_err("a header without the text is refused");
        assert!(err.to_string().contains("library text"), "{err}");
    }

    /// The 53-byte form, the 40- and 32-byte cuts of it all read (§2.3);
    /// the `.PcbDoc` text `PCB 6.0 Binary File` and a missing `FileHeader`
    /// are refused, since Altium Designer would load no primitives from the
    /// first and a write would silently replace either.
    #[test]
    fn the_file_header_text_decides_whether_the_file_is_read() {
        let dir = temp_dir();
        let text = b"PCB 6.0 Binary Library File";
        let mut full = file_header(text);
        full.extend_from_slice(&5.01f64.to_le_bytes());
        full.extend_from_slice(&file_header(b"ABCDEFGH"));
        assert_eq!(full.len(), 53);
        for (label, header) in [
            ("53", full.clone()),
            ("40", full[..40].to_vec()),
            ("32", full[..32].to_vec()),
        ] {
            let path = dir.path().join(format!("Form{label}.PcbLib"));
            library_with_header(&path, &header);
            let library = PcbLib::open(&path).unwrap_or_else(|e| panic!("{label}: {e}"));
            assert_eq!(library.metadata.header, "PCB 6.0 Binary Library File");
        }

        let path = dir.path().join("Board.PcbLib");
        library_with_header(&path, &file_header(b"PCB 6.0 Binary File"));
        let err = PcbLib::open(&path).expect_err("the .PcbDoc text is refused");
        assert!(err.to_string().contains("PcbDoc"), "{err}");

        let path = dir.path().join("NoHeader.PcbLib");
        let mut compound = cfb::create(&path).expect("create");
        compound.create_storage("/Library").expect("storage");
        compound.flush().expect("flush");
        drop(compound);
        let err = PcbLib::open(&path).expect_err("no FileHeader is refused");
        assert!(err.to_string().contains("without a FileHeader"), "{err}");
    }

    /// A `FileHeader` field as `PCBLIB-FORMAT.md` §2.3 lays it out: a `u32`
    /// equal to the text length, then the text as a `ps`.
    fn file_header(text: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(text.len()).unwrap().to_le_bytes().to_vec();
        out.push(u8::try_from(text.len()).unwrap());
        out.extend_from_slice(text);
        out
    }

    /// Wraps `payload` in the length-prefixed binary `FileHeader` framing:
    /// `[block_len:4][str_len:1][payload]`.
    fn binary_header(payload: &[u8]) -> Vec<u8> {
        let len = u8::try_from(payload.len()).unwrap();
        let mut out = u32::try_from(payload.len() + 1)
            .unwrap()
            .to_le_bytes()
            .to_vec();
        out.push(len);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn a_well_framed_header_that_is_not_a_pcb_version_string_is_refused() {
        // The binary branch only claims a header that actually names itself a
        // PCB binary library. Anything else — including bytes that are not
        // UTF-8 at all — has to reach the key=value reader instead of being
        // taken as the header or panicking on the slice.
        let dir = temp_dir();

        // Neither holds the library text, so both are then refused
        // (`PCBLIB-FORMAT.md` §11 item 1).
        let path = dir.path().join("NotPcb.PcbLib");
        library_with_header(&path, &binary_header(b"Some Other Binary Library File"));
        let err = PcbLib::open(&path).expect_err("a non-PCB version string is refused");
        assert!(err.to_string().contains("library text"), "{err}");

        let path = dir.path().join("NotUtf8.PcbLib");
        library_with_header(&path, &binary_header(&[0xFF, 0xFE, 0xFD]));
        let err = PcbLib::open(&path).expect_err("a non-UTF-8 header is refused");
        assert!(err.to_string().contains("library text"), "{err}");
    }

    #[test]
    fn header_keys_with_unparsable_indices_are_skipped_not_fatal() {
        // LIBREF/COMPDESCR are positional; a key whose suffix is not a number
        // has no slot to land in. It must be dropped rather than derailing the
        // rest of the header, and an unrelated key must simply be ignored.
        let dir = temp_dir();
        let path = dir.path().join("BadIndex.PcbLib");
        library_with_header(
            &path,
            b"|HEADER=Protel for Windows - PCB Library|LIBREFX=nope|COMPDESCRY=nope\
              |SOMETHINGELSE=ignored|LIBREF0=REAL|",
        );

        let library = PcbLib::open(&path).expect("unparsable indices should not be fatal");
        assert_eq!(library.metadata.component_names, vec!["REAL"]);
        assert!(library.metadata.component_descriptions.is_empty());
    }

    /// Builds a library with a `/Library/Data` stream carrying `library_data`
    /// verbatim, so its framing can be truncated at each stage.
    fn library_with_library_data(path: &std::path::Path, library_data: &[u8]) {
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream
                .write_all(b"|HEADER=Protel for Windows - PCB Library|")
                .expect("write FileHeader");
        }
        compound
            .create_storage("/Library")
            .expect("create Library storage");
        {
            let mut stream = compound
                .create_stream("/Library/Data")
                .expect("create Library/Data");
            stream.write_all(library_data).expect("write Library/Data");
        }
        compound.flush().expect("flush compound document");
    }

    #[test]
    fn a_truncated_library_data_stream_stops_where_it_runs_out() {
        // Each stage of the framing — the parameter block, the component
        // count, then each name block — can be the point at which a damaged
        // file ends. Every one has to stop cleanly and keep what was parsed,
        // because the alternative is refusing to open the library at all.
        let dir = temp_dir();

        // Too short to hold even the leading parameter block's length word.
        let path = dir.path().join("NoBlock.PcbLib");
        library_with_library_data(&path, &[0, 0]);
        assert_eq!(PcbLib::open(&path).expect("should open").len(), 0);

        // Parameter block present, but the component count is cut off.
        let mut data = 4u32.to_le_bytes().to_vec();
        data.extend_from_slice(b"|X=1");
        let path = dir.path().join("NoCount.PcbLib");
        library_with_library_data(&path, &data);
        let library = PcbLib::open(&path).expect("should open");
        assert!(library.metadata.library_params.is_some());

        // Count claims two names but only one name block follows.
        let mut data = 4u32.to_le_bytes().to_vec();
        data.extend_from_slice(b"|X=1");
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&3u32.to_le_bytes());
        data.push(2);
        data.extend_from_slice(b"FP");
        let path = dir.path().join("ShortNames.PcbLib");
        library_with_library_data(&path, &data);
        let library = with_tracing(|| PcbLib::open(&path).expect("should open"));
        assert_eq!(library.metadata.component_count, 2);
        assert_eq!(library.metadata.component_names, vec!["FP"]);
    }

    /// Builds a one-footprint library carrying `parameters`, a minimal `Data`
    /// stream (the enumerator only treats a storage as a component when one is
    /// present), and a library-level `/Storage` only when `storage` is given.
    fn library_with_optional_storage(
        path: &std::path::Path,
        parameters: &[u8],
        storage: Option<&[u8]>,
    ) {
        let mut compound = cfb::create(path).expect("create compound document");
        {
            let mut stream = compound
                .create_stream("/FileHeader")
                .expect("create FileHeader");
            stream
                .write_all(b"|HEADER=Protel for Windows - PCB Library|COMPCOUNT=1|LIBREF0=FP")
                .expect("write FileHeader");
        }
        compound.create_storage("/FP").expect("create FP storage");
        {
            let mut stream = compound
                .create_stream("/FP/Parameters")
                .expect("create Parameters");
            stream.write_all(parameters).expect("write Parameters");
        }
        {
            let mut stream = compound.create_stream("/FP/Data").expect("create Data");
            stream
                .write_all(&[3, 0, 0, 0, 2, b'F', b'P'])
                .expect("write Data");
        }
        if let Some(storage) = storage {
            let mut stream = compound.create_stream("/Storage").expect("create Storage");
            stream.write_all(storage).expect("write Storage");
        }
        compound.flush().expect("flush compound document");
    }

    #[test]
    fn parameters_missing_their_keys_leave_the_footprint_defaults_alone() {
        // A block with neither PATTERN nor DESCRIPTION, and one too short to
        // even carry a length prefix, both have to leave the storage name
        // standing rather than blanking the footprint out.
        let dir = temp_dir();

        let path = dir.path().join("NoKeys.PcbLib");
        library_with_optional_storage(&path, b"|SOMETHING=else|", None);
        let library = PcbLib::open(&path).expect("the library should open");
        let fp = library.iter().next().expect("one footprint");
        assert_eq!(fp.name, "FP");
        assert!(fp.description.is_empty(), "{:?}", fp.description);

        // Shorter than the 4-byte length prefix the block may carry.
        let path = dir.path().join("Tiny.PcbLib");
        library_with_optional_storage(&path, b"|X=", None);
        let library = PcbLib::open(&path).expect("the library should open");
        assert_eq!(library.iter().next().expect("one footprint").name, "FP");
    }

    #[test]
    fn a_storage_stream_without_unique_id_entries_is_read_without_complaint() {
        // The stream is advisory: entries absent, or bytes that are not UTF-8
        // at all, must both leave the library readable.
        let dir = temp_dir();

        let path = dir.path().join("PlainStorage.PcbLib");
        library_with_optional_storage(&path, b"|PATTERN=FP|", Some(b"|NOTHING=here|"));
        assert_eq!(PcbLib::open(&path).expect("should open").len(), 1);

        let path = dir.path().join("BinaryStorage.PcbLib");
        library_with_optional_storage(&path, b"|PATTERN=FP|", Some(&[0xFF, 0xFE, 0xFD]));
        assert_eq!(PcbLib::open(&path).expect("should open").len(), 1);
    }

    #[test]
    fn a_models_header_that_disagrees_with_the_index_defers_to_the_index() {
        // The Header count comes straight from the file and is uncapped, so a
        // crafted one must not drive the stream scan — the parsed index does.
        // A stream the index names but the file lacks costs that model alone.
        let dir = temp_dir();
        let path = dir.path().join("Models.PcbLib");
        {
            let mut compound = cfb::create(&path).expect("create compound document");
            {
                let mut stream = compound
                    .create_stream("/FileHeader")
                    .expect("create FileHeader");
                stream
                    .write_all(b"|HEADER=Protel for Windows - PCB Library|")
                    .expect("write FileHeader");
            }
            compound.create_storage("/Library").expect("create Library");
            compound
                .create_storage("/Library/Models")
                .expect("create Models");
            {
                // Claims far more models than the index describes.
                let mut stream = compound
                    .create_stream("/Library/Models/Header")
                    .expect("create Models/Header");
                stream
                    .write_all(&9999u32.to_le_bytes())
                    .expect("write Models/Header");
            }
            {
                // One record, so the index bounds the scan at a single stream.
                let record = b"|ID={AAAA}|NAME=part.step|";
                let mut data = u32::try_from(record.len()).unwrap().to_le_bytes().to_vec();
                data.extend_from_slice(record);
                let mut stream = compound
                    .create_stream("/Library/Models/Data")
                    .expect("create Models/Data");
                stream.write_all(&data).expect("write Models/Data");
            }
            // Deliberately no /Library/Models/0 stream.
            compound.flush().expect("flush compound document");
        }

        let library = with_tracing(|| PcbLib::open(&path).expect("the library should open"));
        assert!(
            library.models.is_empty(),
            "a model whose stream is absent must not be invented"
        );
    }
    /// A footprint whose Data stream is garbage still reads, keyed by its
    /// storage name and carrying no primitives: the reader is deliberately
    /// lenient with a damaged component so the rest of the library survives.
    #[test]
    fn a_footprint_with_garbage_data_is_kept_by_its_storage_name() {
        use crate::altium::pcblib::{Footprint, PcbLib as Lib};
        use std::io::{Cursor, Write as _};

        let mut lib = Lib::new();
        lib.add(Footprint::new("GOOD"));
        lib.add(Footprint::new("BROKEN"));
        let mut buffer = Cursor::new(Vec::new());
        lib.write(&mut buffer).expect("write");

        let doctored = {
            let mut compound =
                cfb::CompoundFile::open(Cursor::new(buffer.into_inner())).expect("open");
            compound.remove_stream("/BROKEN/Data").expect("drop Data");
            {
                let mut stream = compound
                    .create_stream("/BROKEN/Data")
                    .expect("recreate Data");
                // A name block whose length runs past the stream's end.
                stream.write_all(&[0xFF, 0xFF, 0xFF, 0x00]).expect("write");
            }
            compound.flush().expect("flush");
            compound.into_inner().into_inner()
        };

        let lib =
            with_tracing(|| PcbLib::read(Cursor::new(doctored)).expect("the library still reads"));
        assert!(lib.get("GOOD").is_some(), "the intact footprint is kept");
        let broken = lib.get("BROKEN").expect("kept under its storage name");
        assert!(
            broken.pads.is_empty(),
            "garbage yields no primitives, never phantom ones"
        );
    }

    /// A component storage without a Data stream is not a footprint at all:
    /// the library walk recognises components by that stream, so the husk is
    /// passed over and the read still succeeds.
    #[test]
    fn a_storage_without_a_data_stream_is_not_read_as_a_footprint() {
        use crate::altium::pcblib::{Footprint, PcbLib as Lib};
        use std::io::Cursor;

        let mut lib = Lib::new();
        let mut footprint = Footprint::new("NODATA");
        footprint.add_pad(crate::altium::pcblib::Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        lib.add(footprint);
        let mut buffer = Cursor::new(Vec::new());
        lib.write(&mut buffer).expect("write");

        let doctored = {
            let mut compound =
                cfb::CompoundFile::open(Cursor::new(buffer.into_inner())).expect("open");
            compound.remove_stream("/NODATA/Data").expect("drop Data");
            compound.flush().expect("flush");
            compound.into_inner().into_inner()
        };

        let lib = PcbLib::read(Cursor::new(doctored)).expect("the library still reads");
        assert!(
            lib.get("NODATA").is_none(),
            "a storage with no Data stream is not a component"
        );
    }

    /// A `FileHeader` whose `UniqueId` length byte says zero yields no library
    /// unique id — an empty id is absence, not an empty string.
    #[test]
    fn a_file_header_with_a_zero_length_unique_id_reads_as_none() {
        use crate::altium::pcblib::{Footprint, PcbLib as Lib};
        use std::io::{Cursor, Read as _, Seek as _, Write as _};

        let mut lib = Lib::new();
        lib.add(Footprint::new("F"));
        let mut buffer = Cursor::new(Vec::new());
        lib.write(&mut buffer).expect("write");

        let doctored = {
            let mut compound =
                cfb::CompoundFile::open(Cursor::new(buffer.into_inner())).expect("open");
            let mut header = Vec::new();
            {
                let mut stream = compound.open_stream("/FileHeader").expect("open header");
                stream.read_to_end(&mut header).expect("read header");
            }
            // Layout: [block_len:4][str_len:1][version][f64:8][uid_len4:4?]
            // — the unique-id block sits at 5 + str_len + 8 and starts with a
            // 4-byte length, then its own 1-byte string length. Zero that.
            let str_len = usize::from(header[4]);
            let uid_len_at = 5 + str_len + 8 + 4;
            assert_ne!(header[uid_len_at], 0, "the writer stamped a unique id");
            header[uid_len_at] = 0;
            {
                let mut stream = compound.open_stream("/FileHeader").expect("reopen header");
                stream.rewind().expect("rewind");
                stream.write_all(&header).expect("write doctored header");
            }
            compound.flush().expect("flush");
            compound.into_inner().into_inner()
        };

        let lib = PcbLib::read(Cursor::new(doctored)).expect("the library still reads");
        assert!(
            lib.metadata.unique_id.is_none(),
            "a zero-length unique id reads as None"
        );
    }

    /// Frames a Parameters block the way the stream stores it.
    fn parameters_stream(text: &[u8]) -> Vec<u8> {
        let mut block = Vec::new();
        crate::altium::framing::write_cstring_param_block(&mut block, text);
        block
    }

    /// A UI-authored block: the name and description come from the UNICODE
    /// twins, HEIGHT from its mil string, and every other key is carried in
    /// order for the writer to replay; the PATTERN text comes back for the
    /// Library/Data pairing.
    #[test]
    fn parameters_take_the_name_from_the_unicode_twin_and_carry_the_rest() {
        let units = "5091,5043,5033,95,67,82,95,48,52,48,50";
        let stream = parameters_stream(
            format!(
                "|UNICODE=EXISTS|PATTERN=???_CR_0402|HEIGHT=39.370079mil|DESCRIPTION=???_CR_0402\
                 |ITEMGUID=|REVISIONGUID=|AREA=1|UNICODE__DESCRIPTION={units}\
                 |UNICODE__PATTERN={units}|UNICODE=EXISTS"
            )
            .as_bytes(),
        );
        let mut fp = super::Footprint::new("storage");
        let pattern = PcbLib::parse_parameters(&mut fp, &stream);
        assert_eq!(pattern, "???_CR_0402");
        assert_eq!(fp.name, "\u{13E3}\u{13B3}\u{13A9}_CR_0402");
        assert_eq!(fp.description, "\u{13E3}\u{13B3}\u{13A9}_CR_0402");
        assert!(
            (fp.height - 1.0).abs() < 1e-6,
            "39.370079 mil is 1 mm: {}",
            fp.height
        );
        assert_eq!(
            fp.param_key_order,
            [
                "UNICODE",
                "PATTERN",
                "HEIGHT",
                "DESCRIPTION",
                "ITEMGUID",
                "REVISIONGUID",
                "AREA",
                "UNICODE__DESCRIPTION",
                "UNICODE__PATTERN",
                "UNICODE",
            ]
        );
        assert_eq!(fp.additional_parameters.len(), 9, "every key but HEIGHT");
        assert!(fp
            .additional_parameters
            .contains(&("AREA".to_string(), "1".to_string())));
    }

    /// The five-key block this crate writes from scratch is recognised and
    /// carried as nothing, so `read_pcblib` stays quiet about it and the writer
    /// regenerates it byte-identically.
    #[test]
    fn a_canonical_block_carries_no_parameters() {
        let stream = parameters_stream(
            b"|PATTERN=R0402|HEIGHT=0mil|DESCRIPTION=Chip|ITEMGUID=|REVISIONGUID=",
        );
        let mut fp = super::Footprint::new("R0402");
        PcbLib::parse_parameters(&mut fp, &stream);
        assert_eq!(fp.description, "Chip");
        assert!(fp.additional_parameters.is_empty());
        assert!(fp.param_key_order.is_empty());
    }

    /// Without a twin the plain key still yields the text: the UTF-8 wire
    /// form earlier releases wrote for a name, plain Windows-1252 for the
    /// rest — and such a block is carried, since the writer would now add a
    /// twin to it.
    #[test]
    fn parameters_without_a_twin_read_the_plain_keys() {
        let real = "\u{420}_0402";
        let text = format!(
            "|PATTERN={}|HEIGHT=0mil|DESCRIPTION=\u{E9}|ITEMGUID=|REVISIONGUID=",
            crate::altium::to_wire_text(real)
        );
        let stream = parameters_stream(&crate::altium::encode_windows1252(&text));
        let mut fp = super::Footprint::new("storage");
        PcbLib::parse_parameters(&mut fp, &stream);
        assert_eq!(fp.name, real);
        assert_eq!(fp.description, "\u{E9}");
        assert!(!fp.additional_parameters.is_empty());
    }

    #[test]
    fn models_past_the_reads_budget_refuse_the_library() {
        // Every model within its own cap, but together inflating far past
        // what their compressed bytes allow, as a crafted library's would: the
        // read is refused rather than allocated on. The default budget reads
        // the same library.
        use crate::altium::inflate::Budget;
        use crate::altium::pcblib::{ComponentBody, EmbeddedModel, Footprint, Pad};
        use std::io::Cursor;

        let mut lib = PcbLib::new();
        for i in 0..3 {
            let id = format!("{{0000000{i}-0000-0000-0000-000000000000}}");
            let mut fp = Footprint::new(format!("FP{i}"));
            fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
            fp.add_component_body(ComponentBody::new(&id, "zeros.step"));
            lib.add(fp);
            lib.add_model(EmbeddedModel::new(id, "zeros.step", vec![0; 64 * 1024]));
        }
        let mut buffer = Cursor::new(Vec::new());
        lib.write(&mut buffer).expect("write");
        let bytes = buffer.into_inner();

        let err = PcbLib::read_with_budget(Cursor::new(&bytes), Budget::with_limits(100_000, 4))
            .expect_err("past the budget");
        assert!(err.to_string().contains("refused"), "{err}");

        let read = PcbLib::read(Cursor::new(&bytes)).expect("within the default budget");
        assert_eq!(read.models().count(), 3);
    }
}
