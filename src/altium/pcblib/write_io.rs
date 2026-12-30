//! `PcbLib` write/serialisation path: the `impl PcbLib` methods (incl. the
//! public `write` entry) that serialise a library to an OLE compound document.
//! Split out of `mod.rs` for navigability; same `impl PcbLib`.

use super::{
    writer, AltiumError, AltiumResult, ComponentBody, EmbeddedModel, Footprint, Layer, PcbLib,
};

impl PcbLib {
    /// Writes the library to any writer implementing `Read + Write + Seek`.
    ///
    /// Takes `&mut self` because it materialises referenced 3D models
    /// (`prepare_3d_models_for_writing`) before serialising.
    ///
    /// # Errors
    ///
    /// Returns an error if the read was incomplete (see
    /// [`Self::ensure_complete`]) or the library cannot be serialised.
    pub fn write(
        &mut self,
        writer: impl std::io::Read + std::io::Write + std::io::Seek,
    ) -> AltiumResult<()> {
        self.ensure_complete()?;
        // A library read from disk is written back in the code page it was
        // authored in; one built in memory, in the server's.
        let encoding = self.ansi_encoding();
        crate::altium::with_ansi_encoding(encoding, || self.write_scoped(writer))
    }

    /// The body of [`Self::write`], run under the library's ANSI encoding.
    #[allow(clippy::too_many_lines)] // one storage after another, in file order
    fn write_scoped(
        &mut self,
        writer: impl std::io::Read + std::io::Write + std::io::Seek,
    ) -> AltiumResult<()> {
        // An empty name has no storage name to derive — the root storage
        // would be "created" twice and the save fail half-way — so refuse it
        // before touching the file.
        if let Some(i) = self.footprints.iter().position(|f| f.name.is_empty()) {
            return Err(AltiumError::InvalidParameter {
                name: "name".to_string(),
                message: format!("footprint {i} has an empty name"),
            });
        }
        for footprint in &self.footprints {
            footprint
                .check_record_text()
                .map_err(|message| AltiumError::InvalidParameter {
                    name: "text".to_string(),
                    message,
                })?;
        }
        // A declared layer or pair name lands between the separators of
        // `/Library/Data`, where a `|` would start a key of its own.
        let stack_names = self
            .layer_pairs
            .iter()
            .map(|pair| pair.name.as_str())
            .chain(
                self.mechanical_layers
                    .iter()
                    .map(|layer| layer.name.as_str()),
            );
        for name in stack_names {
            if name.contains('|') {
                return Err(AltiumError::InvalidParameter {
                    name: "name".to_string(),
                    message: format!(
                        "layer name '{name}' contains '|', the separator of Altium's \
                         record format, which cannot hold it"
                    ),
                });
            }
        }

        // Convert model_3d references to ComponentBody + EmbeddedModel before writing
        self.prepare_3d_models_for_writing()?;
        // Identities after the bodies exist, so a freshly embedded STEP body
        // is given its GUID with the rest of a new footprint (§7.5).
        self.assign_new_identities();

        let mut cfb = crate::altium::create_ole(writer)?;

        // Every footprint's PATTERN text — the bytes Library/Data, the Data
        // stream's name block and SectionKeys carry as well: the bytes Altium
        // wrote while they still describe the name, else the name's wire form.
        let wire_names: Vec<String> = self
            .footprints
            .iter()
            .map(writer::footprint_pattern_text)
            .collect();
        // Each footprint keeps the storage it was read from; one built from
        // scratch, renamed or copied gets a name derived by Altium's rule from
        // the name Altium will read: kept as it is when it fits the cap
        // (`ᏣᎳᎩ_CR_0402` is stored under `ᏣᎳᎩ_CR_0402`), else the PATTERN
        // bytes cut at the cap and read back through the code page, as Altium
        // derives it, and mapped back through SectionKeys.
        let altium_names: Vec<String> = self
            .footprints
            .iter()
            .map(writer::footprint_name_as_altium_reads_it)
            .collect();
        let ole_names = crate::altium::resolve_storage_names(
            &wire_names
                .iter()
                .zip(altium_names.iter())
                .zip(self.footprints.iter())
                .map(|((wire, altium), fp)| {
                    let seed =
                        if crate::altium::utf16_len(altium) <= crate::altium::MAX_OLE_NAME_LEN {
                            altium.clone()
                        } else {
                            crate::altium::ansi_cut_storage_name(
                                wire,
                                crate::altium::current_ansi_encoding(),
                            )
                        };
                    (seed, fp.storage_name.clone())
                })
                .collect::<Vec<_>>(),
        );

        // Write FileHeader (pipe-delimited format for reader compatibility)
        self.write_file_header(&mut cfb)?;

        // Write Library storage (Header + Data for Altium compatibility). Its
        // component list carries every footprint's real (wire) name, as
        // Altium writes it: the storage name is derived from it on read, or
        // mapped through SectionKeys when the name reaches the cap.
        self.write_library(&mut cfb, &wire_names)?;

        // Root SectionKeys stream, in the binary layout Altium reads (#507):
        // the LibRef -> storage-name map for every footprint whose name
        // reaches the 31-unit storage cap — truncated, or merely filling it
        // (an AD21-authored library lists a 31-character name as an identity
        // pair). A shorter name is not listed even when its storage differs:
        // Altium re-derives that storage from the name itself. The real name
        // still travels in the footprint's own PATTERN parameter and in
        // Library/Data. Not written when no name reaches the cap — which
        // includes the whole golden.
        let truncated: Vec<(String, String)> = wire_names
            .iter()
            .zip(altium_names.iter())
            .zip(ole_names.iter())
            .filter(|((_, altium), _)| {
                crate::altium::utf16_len(altium) >= crate::altium::MAX_OLE_NAME_LEN
            })
            .map(|((wire, _), ole)| (wire.clone(), crate::altium::section_key_name(wire, ole)))
            .collect();
        // Altium lists the entries in alphabetical order of the name (every
        // Altium-written SectionKeys in the corpus: six libraries, all
        // upper-case names, so the case rule is untested — case-insensitive
        // here, as Delphi's string lists sort, with the bytes as tie-break).
        let mut truncated = truncated;
        truncated.sort_by(|(a, _), (b, _)| {
            a.to_ascii_uppercase()
                .cmp(&b.to_ascii_uppercase())
                .then_with(|| a.cmp(b))
        });
        if let Some(section_keys) = crate::altium::encode_pcblib_section_keys(&truncated)? {
            crate::altium::write_stream(&mut cfb, "/SectionKeys", &section_keys)?;
        }

        // Write embedded 3D models if present (under /Library/Models/)
        self.write_models(&mut cfb)?;

        // Write each footprint using its OLE-safe name, every pad in the one
        // block length the library's pads share (`PCBLIB-FORMAT.md` §10
        // item 5).
        let pad_extension = writer::library_pad_extension(&self.footprints);
        writer::with_pad_extension(pad_extension, || {
            for (footprint, ole_name) in self.footprints.iter().zip(ole_names.iter()) {
                Self::write_footprint(&mut cfb, footprint, ole_name)?;
            }
            AltiumResult::Ok(())
        })?;

        // Write the root FileVersionInfo metadata storage: as read, else
        // Altium's own.
        if !self.write_carried_storage(&mut cfb, "/FileVersionInfo")? {
            Self::write_file_version_info(&mut cfb)?;
        }

        tracing::info!(
            count = self.footprints.len(),
            models = self.models.len(),
            "Wrote PcbLib"
        );

        Ok(())
    }

    /// Converts `model_3d` references to `ComponentBody` + `EmbeddedModel` for writing.
    ///
    /// This method processes all footprints that have a `model_3d` field set:
    /// 1. Reads the STEP file from disk (using the filepath)
    /// 2. Creates an `EmbeddedModel` with a generated GUID
    /// 3. Creates a `ComponentBody` referencing the model
    /// 4. Adds the `ComponentBody` to the footprint's `component_bodies`
    /// 5. Adds the `EmbeddedModel` to the library's `models` collection
    ///
    /// # Errors
    ///
    /// Returns an error if a STEP file cannot be read.
    fn prepare_3d_models_for_writing(&mut self) -> AltiumResult<()> {
        use uuid::Uuid;

        // A body made here is authored like any other primitive on an alias
        // layer, so it belongs on the 3D Body pair the library carries after
        // this save (declared now or read with it), not on the fixed
        // Mechanical 6. `redirect_pair_aliases` ran before the body existed.
        let resolutions = self.alias_resolutions();
        let top_body = super::layer_stack::resolve_layer(Layer::Top3DBody, &resolutions);
        let m6_is_bottom = resolutions
            .iter()
            .any(|&(top, _, _, bottom)| top == Layer::Top3DBody && bottom == 6);

        for footprint in &mut self.footprints {
            let Some(ref model_3d) = footprint.model_3d else {
                continue;
            };
            let path = std::path::Path::new(&model_3d.filepath);

            // Only ever surface the bare file name in logs/errors, never the
            // caller's full path (sanitisation rule).
            let display_name = path.file_name().map_or_else(
                || "<model>".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );

            // The three conditions that decide what to do with this model_3d.
            let has_bodies = !footprint.component_bodies.is_empty();
            // An explicit path has directory components; a bare model name (set
            // when reading a ComponentBody back) does not.
            let is_explicit_path = path.parent().is_some_and(|p| !p.as_os_str().is_empty());
            let file_present = path.exists() && path.is_file();

            // A re-embed puts the new body where the one it replaces was.
            let mut replaced_layer = None;
            match (has_bodies, is_explicit_path, file_present) {
                // New footprint whose STEP file is missing — the path is required.
                (false, _, false) => {
                    return Err(AltiumError::InvalidParameter {
                        name: "step_model.filepath".to_string(),
                        message: format!(
                            "STEP file not found for footprint '{}': '{}'. \
                             Provide a valid path or use embed: false for external reference.",
                            footprint.name, display_name
                        ),
                    });
                }
                // Already embedded, and either the filepath is a bare model name
                // (from a prior read) or it does not point at a file — keep the
                // existing ComponentBody as-is.
                (true, false, _) | (true, _, false) => {
                    tracing::trace!(
                        footprint = %footprint.name,
                        model = %display_name,
                        "Skipping model_3d - already embedded or filepath not actionable"
                    );
                    continue;
                }
                // Already embedded but the user pointed at a new explicit path that
                // exists — re-embed. Drop the old ComponentBodies AND the models
                // they referenced, so the latter don't linger in self.models as
                // orphans, which would bloat the library on every save.
                (true, true, true) => {
                    replaced_layer = footprint
                        .component_bodies
                        .iter()
                        .find(|body| body.embedded)
                        .map(|body| body.layer);
                    Self::drop_stale_bodies(
                        &footprint.name.clone(),
                        &mut footprint.component_bodies,
                        &mut self.models,
                    );
                }
                // Fresh embed: new footprint, file present.
                (false, _, true) => {}
            }

            // Embed: read the STEP file, then create the EmbeddedModel +
            // ComponentBody (shared by the fresh-embed and re-embed cases above).
            let step_data = std::fs::read(path).map_err(|e| AltiumError::file_read(path, e))?;
            // The body's outline and height come from the model (#644), as
            // Altium itself sets them; `None` falls back to the pads' extent.
            let extent = super::step_extent::model_extent(&step_data, model_3d.rotation);
            if extent.is_none() {
                tracing::debug!(
                    footprint = %footprint.name,
                    model = %display_name,
                    "STEP extent not readable; body outline falls back to the pads"
                );
            }
            let guid = format!("{{{}}}", Uuid::new_v4().to_string().to_uppercase());
            let filename = path.file_name().map_or_else(
                || "model.step".to_string(),
                |n| n.to_string_lossy().to_string(),
            );

            let checksum = writer::step_checksum(&step_data);
            self.models
                .push(EmbeddedModel::new(&guid, &filename, step_data));
            // Read-back aliases name physical layers. Resolving M4 as Top
            // Courtyard again could move a correctly placed body. Only repair
            // the old M6 fallback when M6 is not the bottom of the 3D pair.
            let layer = match replaced_layer {
                Some(layer) if layer != Layer::Top3DBody || m6_is_bottom => layer,
                _ => top_body,
            };
            let mut body = Self::embedded_body(model_3d, extent, guid, filename, layer, checksum);
            // A footprint that already has its identities (read from a file,
            // or saved before) gives the body it gains a GUID of its own; a
            // new footprint gets all of its identities together after this
            // pass (`assign_new_identities`, `PCBLIB-FORMAT.md` §7.5).
            if footprint.guid.is_some() {
                body.guid = Some(format!("{{{}}}", Uuid::new_v4().to_string().to_uppercase()));
            }
            footprint.component_bodies.push(body);

            tracing::debug!(
                footprint = %footprint.name,
                filepath = %model_3d.filepath,
                "Converted model_3d to ComponentBody"
            );
        }

        self.fill_model_checksums();
        Ok(())
    }

    /// Gives every embedded body whose `MODEL.CHECKSUM` is 0 the checksum of
    /// the model it names (`PCBLIB-FORMAT.md` §6.4, §10 item 6: write the
    /// checksum). A body that already carries a checksum keeps it, so a
    /// library read from Altium goes back as it was read.
    fn fill_model_checksums(&mut self) {
        let checksums: std::collections::HashMap<String, u32> = self
            .models
            .iter()
            .filter(|model| !model.data.is_empty())
            .map(|model| (model.id.to_lowercase(), writer::step_checksum(&model.data)))
            .collect();
        for body in self
            .footprints
            .iter_mut()
            .flat_map(|footprint| &mut footprint.component_bodies)
            .filter(|body| body.embedded && body.model_checksum == 0)
        {
            if let Some(&checksum) = checksums.get(&body.model_id.to_lowercase()) {
                body.model_checksum = i64::from(checksum);
            }
        }
    }

    /// The `ComponentBody` for a freshly embedded `model_3d` on `layer`.
    ///
    /// `extent` is the model's box after its rotation (#644): the body's
    /// outline is that box moved by the model's offset, unless the caller gave
    /// an outline, and its overall height is the model's top above the board.
    fn embedded_body(
        model_3d: &super::Model3D,
        extent: Option<super::step_extent::Extent>,
        guid: String,
        filename: String,
        layer: Layer,
        checksum: u32,
    ) -> ComponentBody {
        ComponentBody {
            model_id: guid,
            identifier: String::new(),
            texture_center_x: None,
            texture_center_y: None,
            texture_size_x: None,
            texture_size_y: None,
            texture_rotation: None,
            raw_layer_id: None,
            v7_layer: None,
            model_name: filename,
            embedded: true,
            rotation_x: 0.0,
            rotation_y: 0.0,
            rotation_z: model_3d.rotation,
            z_offset: model_3d.z_offset,
            overall_height: extent.map_or(0.0, |e| (e.max[2] + model_3d.z_offset).max(0.0)),
            standoff_height: 0.0,
            cavity_height: 0.0,
            layer,
            outline: if model_3d.outline.len() < 3 {
                extent.map_or_else(Vec::new, |e| {
                    let (dx, dy) = (model_3d.x_offset, model_3d.y_offset);
                    vec![
                        (e.min[0] + dx, e.max[1] + dy),
                        (e.min[0] + dx, e.min[1] + dy),
                        (e.max[0] + dx, e.min[1] + dy),
                        (e.max[0] + dx, e.max[1] + dy),
                    ]
                })
            } else {
                model_3d.outline.clone()
            },
            unique_id: None,
            guid: None,
            // `MODEL.CHECKSUM` is written unsigned (`PCBLIB-FORMAT.md` §6.4).
            model_checksum: i64::from(checksum),
            name: " ".to_string(),
            kind: 0,
            sub_poly_index: -1,
            union_index: 0,
            is_shape_based: false,
            body_projection: 0,
            body_color_3d: 8_421_504,
            body_opacity_3d: 1.0,
            model_2d_rotation: 0.0,
            // The model's offset from the footprint origin.
            model_2d_x: model_3d.x_offset,
            model_2d_y: model_3d.y_offset,
            net_index: 0xFFFF,
            polygon_index: 0xFFFF,
            component_index: -1,
            additional_parameters: Vec::new(),
            flags: crate::altium::pcblib::PcbFlags::empty(),
            model_type: None,
            mil_values_as_read: Vec::new(),
            param_key_order: Vec::new(),
        }
    }

    /// Generates OLE-safe names for all footprints.
    ///
    /// OLE Compound File names are limited to 31 characters. This method:
    /// - Returns names as-is if they fit within the limit
    /// - Truncates longer names and adds unique suffixes to avoid collisions
    ///
    /// The full footprint name is still stored in the PATTERN field.
    /// Drops a footprint's embedded bodies and the models they referenced,
    /// ahead of a re-embed from a new explicit path — otherwise the old models
    /// linger in `self.models` as orphans and bloat the library on every save.
    fn drop_stale_bodies(
        name: &str,
        bodies: &mut Vec<ComponentBody>,
        models: &mut Vec<EmbeddedModel>,
    ) {
        tracing::debug!(
            footprint = %name,
            old_bodies = bodies.len(),
            "Re-embedding model_3d from new explicit path"
        );
        let stale: std::collections::HashSet<String> = bodies
            .iter()
            .filter(|cb| cb.embedded)
            .map(|cb| cb.model_id.to_lowercase())
            .collect();
        bodies.clear();
        models.retain(|m| !stale.contains(&m.id.to_lowercase()));
    }

    /// Writes embedded 3D models to `/Library/Models/` storage.
    ///
    /// Creates:
    /// - `/Library/Models/Header` - Model count and metadata
    /// - `/Library/Models/Data` - GUID-to-index mapping
    /// - `/Library/Models/{N}` - zlib-compressed STEP files
    fn write_models<F: std::io::Read + std::io::Write + std::io::Seek>(
        &self,
        cfb: &mut cfb::CompoundFile<F>,
    ) -> AltiumResult<()> {
        if self.models.is_empty() {
            return Ok(());
        }

        // Create /Library storage if it doesn't exist
        if !cfb.exists("/Library") {
            crate::altium::create_storage(cfb, "/Library")?;
        }

        // Create /Library/Models storage
        crate::altium::create_storage(cfb, "/Library/Models")?;

        // Write Header stream
        let header_data = writer::encode_model_header_stream(self.models.len());
        crate::altium::write_stream(cfb, "/Library/Models/Header", &header_data)?;

        // Write Data stream (GUID-to-index mapping)
        let data_content = writer::encode_model_data_stream(&self.models, &self.footprints);
        crate::altium::write_stream(cfb, "/Library/Models/Data", &data_content)?;

        // Write individual model streams (compressed)
        let compressed_models = writer::prepare_models_for_writing(&self.models)?;
        for (idx, compressed) in compressed_models {
            crate::altium::write_stream(cfb, &format!("/Library/Models/{idx}"), &compressed)?;
        }

        tracing::debug!(count = self.models.len(), "Wrote embedded 3D models");
        Ok(())
    }

    /// Writes the `/FileHeader` stream.
    ///
    /// The canonical `PcbLib` `FileHeader` is **53 bytes** with THREE fields
    /// (matching `AltiumSharp`'s `PcbLibWriter.WriteFileHeader`); Altium rejects
    /// the file if the version double or the `UniqueId` block are missing:
    /// ```text
    /// [len:4 LE u32][len:1 u8]["PCB 6.0 Binary Library File"]  // version string (4+1+27 = 32 bytes)
    /// [5.01 : 8 f64]                                            // format version double
    /// [len:4 LE u32][len:1 u8][8-char UniqueId]                // 4+1+8 = 13 bytes
    /// ```
    /// The version string's 4-byte and 1-byte lengths are the same value (27).
    /// Component metadata is stored in `/Library/Data`, not here.
    #[allow(clippy::unused_self)]
    fn write_file_header<F: std::io::Read + std::io::Write + std::io::Seek>(
        &self,
        cfb: &mut cfb::CompoundFile<F>,
    ) -> AltiumResult<()> {
        // The canonical PcbLib FileHeader is 53 bytes with THREE fields (matching
        // AltiumSharp PcbLibWriter.WriteFileHeader). Altium Designer rejects the
        // file if the 5.01 version double and the UniqueId block are missing.
        let version_string = b"PCB 6.0 Binary Library File";
        #[allow(clippy::cast_possible_truncation)]
        let len = version_string.len() as u32;

        // The library keeps the UniqueId it was read with; one built from
        // scratch is given its first here.
        let unique_id = self
            .metadata
            .unique_id
            .clone()
            .unwrap_or_else(crate::util::generate_unique_id);
        let uid_bytes = unique_id.as_bytes();
        #[allow(clippy::cast_possible_truncation)]
        let uid_len = uid_bytes.len() as u32; // always 8

        let mut data =
            Vec::with_capacity(4 + 1 + version_string.len() + 8 + 4 + 1 + uid_bytes.len());
        // Field 1: version string block ([u32 len][u8 len][bytes]).
        data.extend_from_slice(&len.to_le_bytes());
        #[allow(clippy::cast_possible_truncation)]
        data.push(len as u8);
        data.extend_from_slice(version_string);
        // Field 2: version double 5.01 (8 raw little-endian bytes, NO length prefix).
        data.extend_from_slice(&5.01_f64.to_le_bytes());
        // Field 3: 8-char UniqueId string block ([u32 len][u8 len][bytes]).
        data.extend_from_slice(&uid_len.to_le_bytes());
        #[allow(clippy::cast_possible_truncation)]
        data.push(uid_len as u8);
        data.extend_from_slice(uid_bytes);

        crate::altium::write_stream(cfb, "/FileHeader", &data)?;

        Ok(())
    }

    /// Writes the `/Library` storage with Header and Data streams.
    ///
    /// # Streams Created
    ///
    /// - `/Library/Header` - 4-byte record count (always 1)
    /// - `/Library/Data` - Library parameters + component count + component names
    ///
    /// # Format
    ///
    /// Library/Data:
    /// ```text
    /// [block_len:4]["|KEY=VAL|..." + \x00]   // parameter block (null-terminated)
    /// [component_count:4 LE u32]
    /// [block_len:4][str_len:1][name]          // per component (WriteStringBlock)
    /// ```
    fn write_library<F: std::io::Read + std::io::Write + std::io::Seek>(
        &self,
        cfb: &mut cfb::CompoundFile<F>,
        ole_names: &[String],
    ) -> AltiumResult<()> {
        // Create /Library storage
        crate::altium::create_storage(cfb, "/Library")?;

        // Write Library/Header (record count = 1)
        crate::altium::write_stream(cfb, "/Library/Header", &1u32.to_le_bytes())?;

        // Build Library/Data content: a C-string parameter block, then the
        // component count + names.
        let params = self.library_params();
        let mut data = Vec::new();
        crate::altium::framing::write_cstring_param_block(&mut data, &params);

        // Component count
        #[allow(clippy::cast_possible_truncation)]
        data.extend_from_slice(&(self.footprints.len() as u32).to_le_bytes());

        // Component names as WriteStringBlock: [block_len:4][str_len:1][string].
        // The read-side mirror is `read_library_data`.
        for ole_name in ole_names {
            crate::altium::framing::write_string_block(
                &mut data,
                &crate::altium::encode_windows1252(ole_name),
            );
        }

        // Write Library/Data
        crate::altium::write_stream(cfb, "/Library/Data", &data)?;

        // Write the library metadata storages Altium emits for every library.
        self.write_library_metadata(cfb)?;

        Ok(())
    }

    /// Wraps a parameter string as an Altium C-string block:
    /// `[block_len:4][text + \x00]` where `block_len` includes the terminator.
    ///
    /// Thin owned-`Vec` wrapper around the shared
    /// [`crate::altium::framing::write_cstring_param_block`] frame.
    fn param_block(text: &str) -> Vec<u8> {
        let mut v = Vec::new();
        crate::altium::framing::write_cstring_param_block(
            &mut v,
            &crate::altium::encode_windows1252(text),
        );
        v
    }

    /// Writes the storage at `path` back exactly as it was read (see
    /// [`super::LibraryMetadata::carried_storages`]), sub-storages included;
    /// `false`, writing nothing, when the library carries no stream under it.
    fn write_carried_storage<F: std::io::Read + std::io::Write + std::io::Seek>(
        &self,
        cfb: &mut cfb::CompoundFile<F>,
        path: &str,
    ) -> AltiumResult<bool> {
        let prefix = format!("{path}/");
        let streams: Vec<&(String, Vec<u8>)> = self
            .metadata
            .carried_storages
            .iter()
            .filter(|(stream, _)| stream.starts_with(&prefix))
            .collect();
        if streams.is_empty() {
            return Ok(false);
        }
        crate::altium::create_storage(cfb, path)?;
        for (stream, bytes) in streams {
            // Any sub-storage between the storage and the stream.
            let mut storage = path.to_string();
            let inner: Vec<&str> = stream[prefix.len()..].split('/').collect();
            for name in &inner[..inner.len() - 1] {
                storage = format!("{storage}/{name}");
                if !cfb.exists(&storage) {
                    crate::altium::create_storage(cfb, &storage)?;
                }
            }
            crate::altium::write_stream(cfb, stream, bytes)?;
        }
        Ok(true)
    }

    /// Creates a child storage containing a `Header` (record count) stream and a
    /// `Data` stream — the shape every Altium metadata storage uses.
    fn write_meta_storage<F: std::io::Read + std::io::Write + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        path: &str,
        header_count: u32,
        data: &[u8],
    ) -> AltiumResult<()> {
        crate::altium::create_storage(cfb, path)?;
        crate::altium::write_stream(cfb, &format!("{path}/Header"), &header_count.to_le_bytes())?;
        crate::altium::write_stream(cfb, &format!("{path}/Data"), data)?;
        Ok(())
    }

    /// The `/Library/ComponentParamsTOC/Data` stream this crate builds: one
    /// line per footprint in the library's ANSI code page, each ending in CR LF
    /// as in every Altium-written TOC (the last line too: `PCBLIB-FORMAT.md`
    /// §6.3 counts that CR LF as part of the line's `Description`).
    pub(crate) fn component_params_toc_stream(&self) -> Vec<u8> {
        use std::fmt::Write as _;

        let mut toc = String::new();
        for fp in &self.footprints {
            // Height as the footprint's HEIGHT parameter states it, without
            // the unit: an Altium-written TOC lists `Height=35.4331` for a
            // footprint of `HEIGHT=35.4331mil` (`Height=0` at zero).
            let height = writer::format_height_mil(fp.height);
            let _ = write!(
                toc,
                "Name={}|Pad Count={}|Height={}|Description={}\r\n",
                fp.name,
                fp.pads.len(),
                height.strip_suffix("mil").unwrap_or(&height),
                fp.description
            );
        }
        // A library with Unicode names wraps the lines in `|UNICODE=EXISTS`
        // and adds the twins of the first name and the last description
        // (`PCBLIB-FORMAT.md` §6.3).
        let mut bytes = crate::altium::encode_ansi(&toc, self.ansi_encoding());
        if let Some((name, description)) =
            writer::toc_unicode_twins(&self.footprints, self.ansi_encoding())
        {
            let mut tail = String::new();
            if let Some(name) = name {
                let _ = write!(tail, "|UNICODE__NAME={name}");
            }
            if let Some(description) = description {
                let _ = write!(tail, "|UNICODE__DESCRIPTION={description}");
            }
            tail.push_str("|UNICODE=EXISTS");
            let mut wrapped = b"|UNICODE=EXISTS".to_vec();
            wrapped.append(&mut bytes);
            wrapped.extend_from_slice(tail.as_bytes());
            bytes = wrapped;
        }
        let mut stream = Vec::new();
        crate::altium::framing::write_cstring_param_block(&mut stream, &bytes);
        stream
    }

    /// Writes the `/Library` metadata storages that Altium emits for every
    /// library (`LayerKindMapping`, `PadViaLibrary`, `ComponentParamsTOC`,
    /// `Textures` and `ModelsNoEmbed`, the last two empty unless the library
    /// read carried them). Without these, Altium Designer considers the
    /// library incomplete.
    fn write_library_metadata<F: std::io::Read + std::io::Write + std::io::Seek>(
        &self,
        cfb: &mut cfb::CompoundFile<F>,
    ) -> AltiumResult<()> {
        use uuid::Uuid;

        // LayerKindMapping: the library's own, as read; else the mapping of
        // the `MECHKIND` keys written (see below).
        // Only what the caller declared contributes a Layer Type, merged into
        // what was read so untouched layers keep theirs. A layer the library
        // merely uses (a courtyard primitive on Mechanical 4) is not a
        // declaration: giving it one here would rewrite a stream Altium wrote.
        // A layer that left the pair that gave it a type has that type removed.
        // With nothing declared the stream is written exactly as read: a
        // library Altium wrote must come back byte for byte.
        //
        // `PCBLIB-FORMAT.md` §9.2: writers keep the mapping equal to the
        // `MECHKIND` keys, and Altium builds an empty mapping from the keys. So
        // a library built in memory gets the mapping of the keys it is written
        // with, and a declaration merged into an empty mapping starts from the
        // keys the library was read with, not from nothing.
        let stack = self.stack_overrides();
        let entries = super::layer_stack::layer_kind_entries(&stack);
        let cleared = super::layer_stack::layer_kind_cleared(&stack);
        let read = self.metadata.layer_kind_mapping.as_deref();
        let lkm = match read {
            None => {
                let block = crate::altium::decode_windows1252(&self.library_params());
                super::layer_kind::encode_layer_kind_mapping(
                    &super::layer_stack::layer_kind_entries_from_keys(&block),
                )
            }
            Some(bytes) if entries.is_empty() && cleared.is_empty() => bytes.to_vec(),
            Some(bytes) if super::layer_stack::decode_layer_kind_mapping(bytes).is_empty() => {
                let block = self
                    .metadata
                    .library_params
                    .as_deref()
                    .map(crate::altium::decode_windows1252)
                    .unwrap_or_default();
                let base = super::layer_kind::encode_layer_kind_mapping(
                    &super::layer_stack::layer_kind_entries_from_keys(&block),
                );
                super::layer_stack::merge_layer_kind_mapping(Some(&base), &entries, &cleared)
            }
            Some(bytes) => {
                super::layer_stack::merge_layer_kind_mapping(Some(bytes), &entries, &cleared)
            }
        };
        Self::write_meta_storage(cfb, "/Library/LayerKindMapping", 1, &lkm)?;

        // PadViaLibrary: the library's own templates, as read; else an empty
        // cache under the library id it was read with (a fresh one for a
        // library built from scratch).
        if !self.write_carried_storage(cfb, "/Library/PadViaLibrary")? {
            let library_id =
                self.metadata.pad_via_library_id.clone().unwrap_or_else(|| {
                    format!("{{{}}}", Uuid::new_v4().to_string().to_uppercase())
                });
            let pvl = Self::param_block(&format!(
                "|PADVIALIBRARY.LIBRARYID={library_id}|PADVIALIBRARY.LIBRARYNAME=<Local>|PADVIALIBRARY.DISPLAYUNITS=1"
            ));
            Self::write_meta_storage(cfb, "/Library/PadViaLibrary", 0, &pvl)?;
        }

        // ComponentParamsTOC: Altium's own table while the footprints still
        // build the one it was read with; else this crate's.
        let built = self.component_params_toc_stream();
        let toc = match &self.metadata.component_params_toc {
            Some((read, basis)) if *basis == built => read.clone(),
            _ => built,
        };
        Self::write_meta_storage(cfb, "/Library/ComponentParamsTOC", 1, &toc)?;

        // Textures and ModelsNoEmbed: as read; else empty.
        for path in ["/Library/Textures", "/Library/ModelsNoEmbed"] {
            if !self.write_carried_storage(cfb, path)? {
                Self::write_meta_storage(cfb, path, 0, &[])?;
            }
        }

        // EmbeddedFonts: the library's own fonts, as read; else a plain u32
        // font count of 0.
        let fonts = self
            .metadata
            .embedded_fonts
            .clone()
            .unwrap_or_else(|| 0u32.to_le_bytes().to_vec());
        crate::altium::write_stream(cfb, "/Library/EmbeddedFonts", &fonts)?;

        // Empty Models storage when the library has no embedded models
        // (otherwise write_models creates it). Altium expects it to exist.
        if self.models.is_empty() {
            Self::write_meta_storage(cfb, "/Library/Models", 0, &[])?;
        }

        Ok(())
    }

    /// The `/FileVersionInfo` payload — Altium's version-history metadata, stored
    /// as reviewable `|KEY=VALUE|` text rather than an opaque binary blob, so any
    /// change shows up in a diff (it cannot be silently swapped). The C-string
    /// block framing (`[u32 len][text][0x00]`) is re-added on write, reproducing
    /// byte-for-byte the stream Altium emits.
    pub(crate) const FVI_TEXT: &str = include_str!("assets/file_version_info.txt");

    /// Writes the root `/FileVersionInfo` storage of a library that carries
    /// none of its own: a fixed, library-agnostic version-history blob (see
    /// [`Self::FVI_TEXT`]).
    fn write_file_version_info<F: std::io::Read + std::io::Write + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
    ) -> AltiumResult<()> {
        let mut data = Vec::new();
        crate::altium::framing::write_cstring_param_block(&mut data, Self::FVI_TEXT.as_bytes());
        Self::write_meta_storage(cfb, "/FileVersionInfo", 1, &data)
    }

    /// The encoded parameter block for `/Library/Data`.
    ///
    /// Format: `|KEY=VAL|KEY=VAL|...` (leading pipe, NO trailing pipe).
    ///
    /// A library read from a file replays its own block, so the stack a
    /// designer configured — custom mechanical layer names, which layers are
    /// enabled, the layer sets, the view state — comes back out unchanged.
    /// Only the three keys that describe *this* save are rewritten. A library
    /// built in memory has no stack to preserve and gets the template one.
    ///
    /// Mechanical layers and component layer pairs set through
    /// [`PcbLib::set_mechanical_layers`] / [`PcbLib::set_layer_pairs`] are the
    /// exception: those entries are rewritten into the block (see
    /// [`super::layer_stack::write_stack_into_params`]), and every other entry
    /// is still replayed as it was.
    fn library_params(&self) -> Vec<u8> {
        // A library path is as free to leave Windows-1252 as any other string
        // Altium stores, so it goes on the wire the same way.
        let filename = crate::altium::to_wire_text(self.filepath.as_deref().unwrap_or(""));
        let now = chrono::Local::now();
        let fixed_date = now.format("%d. %m. %Y").to_string();
        let time = now.format("%H:%M:%S").to_string();

        let stored = match self.metadata.library_params.as_deref() {
            // Altium writes the date in the machine's short-date format
            // (`20.10.2026`, `16. 03. 2025`, `2025-03-16`); a library read
            // from a file keeps the format its date was written in.
            Some(stored) => {
                let date = Self::param_value(stored, "DATE")
                    .and_then(|read| date_in_format_of(&read, now.date_naive()))
                    .unwrap_or(fixed_date);
                let block = Self::override_param(stored, "FILENAME", &filename);
                let block = Self::override_param(&block, "DATE", &date);
                Self::override_param(&block, "TIME", &time)
            }
            None => crate::altium::encode_windows1252(&Self::template_library_params(
                &filename,
                &fixed_date,
                &time,
            )),
        };

        if self.mechanical_layers.is_empty() && self.layer_pairs.is_empty() {
            return stored;
        }
        // A library built in memory that declares pairs also hands the
        // template's own Assembly / Courtyard / 3D Body layers (and
        // Mechanical 1) back as plain, disabled layers: see `stack_overrides`.
        let mut stack = self.stack_overrides();
        // The block is edited as wire text (one char per byte), so a declared
        // name goes in as its bytes in the library's code page — the page
        // `mechanical_layers()` reads it back through.
        let encoding = self.ansi_encoding();
        for name in stack.values_mut().filter_map(|spec| spec.name.as_mut()) {
            *name = crate::altium::to_ansi_wire_text(name, encoding);
        }
        let text = crate::altium::decode_windows1252(&stored);
        let rewritten = super::layer_stack::write_stack_into_params(
            &text,
            &stack,
            &self.resulting_layer_pairs(),
            &self.carried_layer_pairs(),
        );
        crate::altium::encode_windows1252(&rewritten)
    }

    /// The value of `key` in a raw `|KEY=VALUE|` block, as wire text.
    fn param_value(block: &[u8], key: &str) -> Option<String> {
        block.split(|&b| b == b'|').find_map(|seg| {
            let eq = seg.iter().position(|&b| b == b'=')?;
            seg[..eq]
                .eq_ignore_ascii_case(key.as_bytes())
                .then(|| crate::altium::decode_windows1252(&seg[eq + 1..]))
        })
    }

    /// Replaces one key's value inside a raw `|KEY=VALUE|` block, leaving every
    /// other byte exactly as it was.
    ///
    /// Works on bytes rather than text because the block is replayed verbatim:
    /// decoding and re-encoding it would round a handful of Windows-1252 byte
    /// values through `?`. A key Altium did not write is appended.
    fn override_param(block: &[u8], key: &str, value: &str) -> Vec<u8> {
        let value = crate::altium::encode_windows1252(value);
        let mut replaced = false;

        let mut segments: Vec<Vec<u8>> = block
            .split(|&b| b == b'|')
            .map(|seg| {
                let matches_key = seg
                    .iter()
                    .position(|&b| b == b'=')
                    .is_some_and(|eq| seg[..eq].eq_ignore_ascii_case(key.as_bytes()));
                if !matches_key {
                    return seg.to_vec();
                }
                replaced = true;
                let mut out = key.as_bytes().to_vec();
                out.push(b'=');
                out.extend_from_slice(&value);
                out
            })
            .collect();

        if !replaced {
            let mut appended = key.as_bytes().to_vec();
            appended.push(b'=');
            appended.extend_from_slice(&value);
            segments.push(appended);
        }

        segments.join(&b'|')
    }

    /// The parameter block a from-scratch library gets.
    ///
    /// Altium Designer requires `VERSION=3.00` plus a V9 layer stack definition
    /// to consider the file valid.
    fn template_library_params(filename: &str, date: &str, time: &str) -> String {
        use std::fmt::Write;

        let mut p = String::with_capacity(4096);

        // Core metadata (must be first, matching AltiumSharp order)
        let _ = write!(p, "|FILENAME={filename}");
        p.push_str("|KIND=Protel_Advanced_PCB_Library");
        p.push_str("|VERSION=3.00");
        let _ = write!(p, "|DATE={date}");
        let _ = write!(p, "|TIME={time}");

        // V9 layer stack + full board configuration. A synthesised stack is
        // rejected by Altium ("Catastrophic failure whilst loading section
        // Library"), so we splice in a complete, known-good stack captured
        // verbatim from a real Altium-authored library.
        p.push('|');
        p.push_str(include_str!("assets/library_data_stack.txt"));

        p
    }

    /// Writes a single footprint to the OLE document.
    ///
    /// # Arguments
    ///
    /// * `cfb` - The OLE compound file
    /// * `footprint` - The footprint to write
    /// * `ole_name` - The OLE-safe storage name (≤31 chars, unique)
    ///
    /// # Streams Created
    ///
    /// - `/{ole_name}/Header` - 4-byte primitive count
    /// - `/{ole_name}/Parameters` - Footprint metadata
    /// - `/{ole_name}/Data` - Binary primitive data
    /// - `/{ole_name}/WideStrings` - Encoded text content
    /// - `/{ole_name}/PrimitiveGuids/Header` - GUID record count
    /// - `/{ole_name}/PrimitiveGuids/Data` - GUIDs for each primitive
    /// - `/{ole_name}/UniqueIDPrimitiveInformation/Header` - UID record count (if applicable)
    /// - `/{ole_name}/UniqueIDPrimitiveInformation/Data` - UID data (if applicable)
    fn write_footprint<F: std::io::Read + std::io::Write + std::io::Seek>(
        cfb: &mut cfb::CompoundFile<F>,
        footprint: &Footprint,
        ole_name: &str,
    ) -> AltiumResult<()> {
        let storage_path = format!("/{ole_name}");

        // Create storage for the footprint
        crate::altium::create_storage(cfb, &storage_path)?;

        // Write Header stream (4-byte primitive count)
        let header_data = writer::encode_component_header(footprint);
        crate::altium::write_stream(cfb, &format!("{storage_path}/Header"), &header_data)?;

        // Write Parameters stream as a C-string parameter block, in the shape
        // Altium writes (see `build_footprint_params`).
        let params = writer::build_footprint_params(footprint);
        let mut params_data = Vec::new();
        crate::altium::framing::write_cstring_param_block(
            &mut params_data,
            &crate::altium::encode_windows1252(&params),
        );
        crate::altium::write_stream(cfb, &format!("{storage_path}/Parameters"), &params_data)?;

        // Write Data stream with primitives
        let data = Self::encode_primitives(footprint)?;
        crate::altium::write_stream(cfb, &format!("{storage_path}/Data"), &data)?;

        // Write WideStrings stream (per-component)
        let wide_strings_data = writer::encode_component_wide_strings(footprint);
        crate::altium::write_stream(
            cfb,
            &format!("{storage_path}/WideStrings"),
            &wide_strings_data,
        )?;

        // PrimitiveGuids: Altium's stable per-primitive identity. Re-emitted only
        // when the footprint was read from a file that had one — a from-scratch
        // footprint has no identities to preserve, and inventing them would make
        // every save produce different bytes.
        if let Some(guid_data) = writer::encode_primitive_guids(footprint).map(|built| {
            // Altium's own order while the stream holds exactly these records.
            let records = |bytes: &[u8]| {
                let mut chunks: Vec<Vec<u8>> = bytes.chunks(24).map(<[u8]>::to_vec).collect();
                chunks.sort();
                chunks
            };
            match &footprint.primitive_guids_as_read {
                Some(read) if records(read) == records(&built) => read.clone(),
                _ => built,
            }
        }) {
            let guid_storage = format!("{storage_path}/PrimitiveGuids");
            crate::altium::create_storage(cfb, &guid_storage)?;
            // Header = record count; the data is fixed 24-byte records, so the
            // count is exactly what was emitted.
            let count = u32::try_from(guid_data.len() / 24).unwrap_or(u32::MAX);
            crate::altium::write_stream(
                cfb,
                &format!("{guid_storage}/Header"),
                &count.to_le_bytes(),
            )?;
            crate::altium::write_stream(cfb, &format!("{guid_storage}/Data"), &guid_data)?;
        }

        // Write UniqueIDPrimitiveInformation streams if any primitives have unique IDs
        if let Some(uid_data) = writer::encode_unique_id_stream(footprint) {
            // Create UniqueIDPrimitiveInformation storage
            let uid_storage_path = format!("{storage_path}/UniqueIDPrimitiveInformation");
            crate::altium::create_storage(cfb, &uid_storage_path)?;

            // Write Header + Data streams.
            let uid_header_data = writer::encode_unique_id_header(footprint);
            crate::altium::write_stream(
                cfb,
                &format!("{uid_storage_path}/Header"),
                &uid_header_data,
            )?;
            crate::altium::write_stream(cfb, &format!("{uid_storage_path}/Data"), &uid_data)?;

            tracing::trace!(
                footprint = %footprint.name,
                size = uid_data.len(),
                "Wrote UniqueIDPrimitiveInformation streams"
            );
        }

        // The streams this crate does not read, back as read while the
        // primitives they name are where they were.
        if !footprint.carried_streams.is_empty() {
            if footprint.can_replay_streams() {
                for (path, bytes) in &footprint.carried_streams {
                    // A path of plain names below the footprint, naming no
                    // stream already written: a carried stream never stands
                    // in for one this crate builds.
                    let segments: Vec<&str> = path.split('/').collect();
                    let full = format!("{storage_path}/{path}");
                    if segments
                        .iter()
                        .any(|s| s.is_empty() || *s == "." || *s == "..")
                        || cfb.exists(&full)
                    {
                        tracing::warn!(footprint = %footprint.name, stream = %path, "carried stream skipped");
                        continue;
                    }
                    // Its storages, each made unless the writer or an earlier
                    // carried stream already made it.
                    let mut parent = storage_path.clone();
                    for segment in &segments[..segments.len() - 1] {
                        parent = format!("{parent}/{segment}");
                        if !cfb.is_storage(&parent) {
                            crate::altium::create_storage(cfb, &parent)?;
                        }
                    }
                    crate::altium::write_stream(cfb, &full, bytes)?;
                }
            } else {
                tracing::warn!(
                    footprint = %footprint.name,
                    streams = footprint.carried_streams.len(),
                    "primitives added, removed or reordered: the streams that name them by position are dropped"
                );
            }
        }

        Ok(())
    }

    /// Encodes footprint primitives to binary format.
    ///
    /// See the [`writer`] module for format details.
    ///
    /// # Errors
    ///
    /// Returns an error if any string (footprint name, pad designator, text) exceeds 255 bytes.
    fn encode_primitives(footprint: &Footprint) -> AltiumResult<Vec<u8>> {
        writer::encode_data_stream(footprint)
    }
}

/// `today` in the format of `read`, a date Altium wrote in the machine's
/// short-date format: its three numbers in the same order, separators and
/// widths. The year is the four-digit number (or, at two digits, the one
/// at either end); of the other two, a number past 12 is the day, and
/// otherwise the day comes first after a leading year's month and before a
/// trailing year, as in `2025-03-16` and `16.03.2025`. `None` when `read`
/// is not three numbers apart.
fn date_in_format_of(read: &str, today: chrono::NaiveDate) -> Option<String> {
    use chrono::Datelike as _;
    use std::fmt::Write as _;
    // The date as runs of digits and of everything else.
    let mut parts: Vec<(bool, String)> = Vec::new();
    for ch in read.chars() {
        let digit = ch.is_ascii_digit();
        match parts.last_mut() {
            Some((was_digit, run)) if *was_digit == digit => run.push(ch),
            _ => parts.push((digit, ch.to_string())),
        }
    }
    let numbers: Vec<usize> = (0..parts.len()).filter(|&i| parts[i].0).collect();
    let [first, second, third] = numbers[..] else {
        return None;
    };
    let value = |i: usize| parts[i].1.parse::<u32>().ok();
    let width = |i: usize| parts[i].1.len();
    let (year, a, b) = if width(first) == 4 {
        (first, second, third)
    } else if width(third) == 4 || width(third) == 2 {
        (third, first, second)
    } else {
        return None;
    };
    // Which of the other two is the day.
    let year_first = year == first;
    let a_is_day = if value(a)? > 12 {
        true
    } else if value(b)? > 12 {
        false
    } else {
        !year_first
    };
    let (day, month) = if a_is_day { (a, b) } else { (b, a) };
    let mut out = String::new();
    for (i, (digit, run)) in parts.iter().enumerate() {
        if !digit {
            out.push_str(run);
            continue;
        }
        let number = if i == year {
            if width(year) == 2 {
                today.year().rem_euclid(100)
            } else {
                today.year()
            }
        } else if i == day {
            i32::try_from(today.day()).ok()?
        } else if i == month {
            i32::try_from(today.month()).ok()?
        } else {
            return None;
        };
        let _ = write!(out, "{number:0w$}", w = width(i));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use crate::altium::pcblib::{writer, Footprint, Pad, PcbLib};

    fn read_stream(path: &std::path::Path, stream: &str) -> Option<Vec<u8>> {
        use std::io::Read as _;
        let mut cfb = cfb::open(path).ok()?;
        let mut data = Vec::new();
        cfb.open_stream(stream).ok()?.read_to_end(&mut data).ok()?;
        Some(data)
    }

    /// What Altium keeps beside a footprint's Data: its own parameters, and
    /// a sub-storage that holds a Data stream of its own.
    fn library_with_unread_streams(path: &std::path::Path) {
        use std::io::Write as _;
        let mut lib = PcbLib::new();
        let mut fp = Footprint::new("FP");
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        lib.add(fp);
        lib.save(path).expect("save");
        let mut cfb = cfb::open_rw(path).expect("open");
        cfb.create_stream("/FP/PrimitiveParameters")
            .expect("stream")
            .write_all(b"\x19\0\0\0|NAME=Pitch|VALUE=0.5mm\0")
            .expect("write");
        cfb.create_storage("/FP/ExtendedPrimitiveInformation")
            .expect("storage");
        cfb.create_stream("/FP/ExtendedPrimitiveInformation/Header")
            .expect("stream")
            .write_all(&1u32.to_le_bytes())
            .expect("write");
        cfb.create_stream("/FP/ExtendedPrimitiveInformation/Data")
            .expect("stream")
            .write_all(b"\x2e\0\0\0|PRIMITIVEINDEX=0|PASTEMASKEXPANSION_MANUAL=-11.811mil\0")
            .expect("write");
        cfb.flush().expect("flush");
    }

    /// `PCBLIB-FORMAT.md` §9.2: a new library's `LayerKindMapping` names the
    /// kinds its `MECHKIND` keys name, not none.
    #[test]
    fn a_new_library_maps_the_layer_kinds_its_keys_name() {
        use crate::altium::pcblib::layer_stack::{
            decode_layer_kind_mapping, layer_kind_entries_from_keys,
        };
        let dir = temp_dir();
        let path = dir.path().join("New.PcbLib");
        let mut lib = PcbLib::new();
        let mut fp = Footprint::new("FP");
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        lib.add(fp);
        lib.save(&path).expect("save");

        let mapping = read_stream(&path, "/Library/LayerKindMapping/Data").expect("mapping");
        let mapped = decode_layer_kind_mapping(&mapping);
        let params = read_stream(&path, "/Library/Data").expect("params");
        let keys = layer_kind_entries_from_keys(&crate::altium::decode_windows1252(&params));
        assert_eq!(mapped.len(), 6, "{mapped:?}");
        assert_eq!(mapped, keys);
    }

    #[test]
    fn a_footprints_sub_storage_is_not_a_footprint_and_its_streams_go_back() {
        let dir = temp_dir();
        let source = dir.path().join("Source.PcbLib");
        library_with_unread_streams(&source);
        let mut lib = PcbLib::open(&source).expect("read");
        assert_eq!(
            lib.names(),
            ["FP"],
            "no phantom ExtendedPrimitiveInformation footprint"
        );
        assert_eq!(lib.get("FP").expect("FP").carried_streams.len(), 3);

        let rewritten = dir.path().join("Rewritten.PcbLib");
        lib.save(&rewritten).expect("save");
        for stream in [
            "/FP/PrimitiveParameters",
            "/FP/ExtendedPrimitiveInformation/Header",
            "/FP/ExtendedPrimitiveInformation/Data",
        ] {
            assert_eq!(
                read_stream(&rewritten, stream),
                read_stream(&source, stream),
                "{stream}"
            );
        }
        assert_eq!(PcbLib::open(&rewritten).expect("reread").names(), ["FP"]);
    }

    #[test]
    fn carried_streams_make_their_storages_and_never_replace_a_built_stream() {
        let dir = temp_dir();
        let mut fp = Footprint::new("FP");
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        fp.carried_streams = vec![
            ("A/B/Deep".to_string(), b"deep".to_vec()),
            ("A/Beside".to_string(), b"beside".to_vec()),
            ("Data".to_string(), b"not a Data stream".to_vec()),
            ("../Escape".to_string(), b"outside".to_vec()),
            ("A//Empty".to_string(), b"empty segment".to_vec()),
        ];
        fp.carried_streams_sequence = fp.kind_sequence();
        let mut lib = PcbLib::new();
        lib.add(fp);
        let carried = dir.path().join("Carried.PcbLib");
        lib.save(&carried)
            .expect("a nested or shared storage is made once");

        assert_eq!(
            read_stream(&carried, "/FP/A/B/Deep").as_deref(),
            Some(&b"deep"[..])
        );
        assert_eq!(
            read_stream(&carried, "/FP/A/Beside").as_deref(),
            Some(&b"beside"[..])
        );
        assert_ne!(
            read_stream(&carried, "/FP/Data").as_deref(),
            Some(&b"not a Data stream"[..]),
            "the built Data stream stands"
        );
        assert!(read_stream(&carried, "/Escape").is_none());
        assert!(read_stream(&carried, "/FP/Escape").is_none());
        let back = PcbLib::open(&carried).expect("reread");
        assert_eq!(back.names(), ["FP"]);
        assert_eq!(back.get("FP").expect("FP").pads.len(), 1);
    }

    #[test]
    fn carried_streams_are_dropped_once_the_primitives_they_name_move() {
        let dir = temp_dir();
        let source = dir.path().join("Source.PcbLib");
        library_with_unread_streams(&source);
        let mut lib = PcbLib::open(&source).expect("read");
        lib.get_mut("FP")
            .expect("FP")
            .add_pad(Pad::smd("2", 2.0, 0.0, 1.0, 1.0));
        let rewritten = dir.path().join("Rewritten.PcbLib");
        lib.save(&rewritten).expect("save");
        assert!(
            read_stream(&rewritten, "/FP/ExtendedPrimitiveInformation/Data").is_none(),
            "a stream naming primitive 0 must not be attached to a changed sequence"
        );
    }

    /// The main-block length of every pad of `lib` after a write and read.
    fn pad_block_lengths(lib: &mut PcbLib) -> Vec<usize> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).unwrap();
        buffer.set_position(0);
        let back = PcbLib::read(buffer).unwrap();
        back.footprints
            .iter()
            .flat_map(|fp| &fp.pads)
            .map(|pad| 61 + pad.raw_tail.as_ref().map_or(0, Vec::len))
            .collect()
    }

    /// One library holds one era's pad blocks (`PCBLIB-FORMAT.md` §8.1,
    /// §10 item 5): a footprint added to a library whose pads are all 194
    /// bytes (AD24, `pipe.PcbLib`) gets 194-byte pads too, and a library that
    /// mixes 194 and 202 is written all 202, the current era. Thermal-relief
    /// pads keep their entries (`thermal_relief.PcbLib`: 194 and 228).
    #[test]
    fn every_pad_of_a_library_is_written_in_one_block_length() {
        use crate::altium::pcblib::{Footprint, Pad};
        let new_footprint = || {
            let mut fp = Footprint::new("NEW_ONE");
            fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
            fp
        };
        let mut lib = PcbLib::open("scripts/samples/manual/pipe.PcbLib").unwrap();
        assert_eq!(pad_block_lengths(&mut lib), [194]);
        lib.add(new_footprint());
        assert_eq!(pad_block_lengths(&mut lib), [194, 194]);

        let mut lib = PcbLib::open("scripts/samples/manual/thermal_relief.PcbLib").unwrap();
        let before = pad_block_lengths(&mut lib);
        lib.add(new_footprint());
        let mut after = pad_block_lengths(&mut lib);
        assert_eq!(after.pop(), Some(194));
        assert_eq!(after, before, "an all-N=18 library is left as read");

        let mut lib = PcbLib::open("scripts/samples/manual/test_pads.PcbLib").unwrap();
        let aged = PcbLib::open("scripts/samples/manual/pipe.PcbLib").unwrap();
        lib.add(aged.footprints[0].clone());
        let lengths = pad_block_lengths(&mut lib);
        assert!(lengths.iter().all(|&n| n == 202), "{lengths:?}");
    }

    /// The conversion keeps every field: an AD24 pad raised to the 202-byte
    /// form reads back with the same geometry and settings.
    #[test]
    fn a_pad_raised_to_the_current_block_keeps_its_fields() {
        let mut lib = PcbLib::open("scripts/samples/manual/test_pads.PcbLib").unwrap();
        let aged = PcbLib::open("scripts/samples/manual/thermal_relief.PcbLib").unwrap();
        let originals: Vec<_> = aged
            .footprints
            .iter()
            .flat_map(|fp| fp.pads.clone())
            .collect();
        for fp in &aged.footprints {
            let mut fp = fp.clone();
            fp.storage_name = None;
            lib.add(fp);
        }
        let mut buffer = std::io::Cursor::new(Vec::new());
        lib.write(&mut buffer).unwrap();
        buffer.set_position(0);
        let back = PcbLib::read(buffer).unwrap();
        let raised: Vec<_> = aged
            .footprints
            .iter()
            .flat_map(|fp| back.get(&fp.name).unwrap().pads.clone())
            .collect();
        assert_eq!(raised.len(), originals.len());
        for (a, b) in originals.iter().zip(&raised) {
            let tail = b.raw_tail.as_ref().unwrap();
            assert_eq!(u32::from_le_bytes(tail[111..115].try_into().unwrap()), 26);
            assert_eq!(a.polygon_connect, b.polygon_connect, "{}", a.designator);
            let mut a = a.clone();
            let mut b = b.clone();
            a.raw_tail = None;
            b.raw_tail = None;
            assert_eq!(a, b);
        }
    }

    /// `PCBLIB-FORMAT.md` §6.3: Altium's TOC of a library with Unicode names
    /// is the one this crate builds, `|UNICODE=EXISTS` wrapper and twins
    /// included; every line, the last too, ends in CR LF in every Altium
    /// sample.
    #[test]
    fn the_toc_carries_the_unicode_twins_altium_writes() {
        let path = "scripts/samples/manual/i18n4.PcbLib";
        let altium = read_stream(
            std::path::Path::new(path),
            "/Library/ComponentParamsTOC/Data",
        )
        .expect("toc");
        let lib = PcbLib::open(path).expect("read");
        assert_eq!(
            String::from_utf8_lossy(&lib.component_params_toc_stream()),
            String::from_utf8_lossy(&altium)
        );
        for sample in ["layer_kinds", "test_pads", "plane_and_via"] {
            let path = format!("scripts/samples/manual/{sample}.PcbLib");
            let lib = PcbLib::open(&path).expect("read");
            let built = lib.component_params_toc_stream();
            assert!(built.ends_with(b"\r\n\0"), "{sample}");
            let altium = read_stream(
                std::path::Path::new(&path),
                "/Library/ComponentParamsTOC/Data",
            )
            .expect("toc");
            assert_eq!(built, altium, "{sample}");
        }
    }

    #[test]
    fn the_toc_lists_each_footprints_height() {
        // Altium's TOC states the HEIGHT parameter without its unit.
        let mut lib = PcbLib::new();
        let mut fp = Footprint::new("TALL");
        fp.height = 35.4331 * 0.0254;
        lib.add(fp);
        let toc = String::from_utf8_lossy(&lib.component_params_toc_stream()).into_owned();
        assert!(
            toc.contains("Name=TALL|Pad Count=0|Height=35.4331|"),
            "{toc}"
        );
    }

    #[test]
    fn the_save_date_keeps_the_format_altium_wrote() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 10, 28).expect("date");
        for (read, written) in [
            ("20.10.2026", "28.10.2026"),
            ("16. 03. 2025", "28. 10. 2026"),
            ("2025-03-16", "2026-10-28"),
            ("3/16/2025", "10/28/2026"),
            ("16/3/2025", "28/10/2026"),
            ("1.3.25", "28.10.26"),
        ] {
            assert_eq!(
                super::date_in_format_of(read, today).as_deref(),
                Some(written),
                "{read}"
            );
        }
        for read in ["", "today", "2026-10", "1.2.3.4"] {
            assert!(super::date_in_format_of(read, today).is_none(), "{read}");
        }
    }

    /// A STEP model whose box is (-1, -2, 0)..(3, 4, 5) mm: one straight edge.
    const BOX_STEP: &str = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n\
        #1=CARTESIAN_POINT('',(-1.,-2.,0.));\n#2=CARTESIAN_POINT('',(3.,4.,5.));\n\
        #3=VERTEX_POINT('',#1);\n#4=VERTEX_POINT('',#2);\n#5=EDGE_CURVE('',#3,#4,#6,.T.);\n\
        #6=LINE('',#1,#7);\n#7=VECTOR('',#8,1.);\n#8=DIRECTION('',(1.,0.,0.));\n\
        #10=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5),#90);\n\
        #90=( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#91)) REPRESENTATION_CONTEXT('','') );\n\
        #91=( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\nENDSEC;\nEND-ISO-10303-21;\n";

    /// Writes one footprint with small pads and the model in `step` attached
    /// as `model`, and reads its body back as (outline box, overall height).
    fn body_after_write(
        step: &str,
        model: crate::altium::pcblib::Model3D,
        pad_rotation: f64,
    ) -> (Vec<(f64, f64)>, f64) {
        let dir = temp_dir();
        let step_path = dir.path().join("part.step");
        std::fs::write(&step_path, step).expect("write step");
        let path = dir.path().join("Body.PcbLib");
        let mut lib = PcbLib::new();
        let mut fp = Footprint::new("BODY");
        let mut pad = Pad::smd("1", 0.0, 0.0, 2.0, 0.5);
        pad.rotation = pad_rotation;
        fp.add_pad(pad);
        fp.model_3d = Some(crate::altium::pcblib::Model3D {
            filepath: step_path.to_string_lossy().into_owned(),
            ..model
        });
        lib.add(fp);
        lib.save(&path).expect("save");
        let back = PcbLib::open(&path).expect("reopen");
        let body = back.get("BODY").unwrap().component_bodies[0].clone();
        (body.outline, body.overall_height)
    }

    fn model(x: f64, y: f64, z: f64, rotation: f64) -> crate::altium::pcblib::Model3D {
        crate::altium::pcblib::Model3D {
            filepath: String::new(),
            x_offset: x,
            y_offset: y,
            z_offset: z,
            rotation,
            outline: Vec::new(),
        }
    }

    fn bounds(outline: &[(f64, f64)]) -> [f64; 4] {
        let xs = outline.iter().map(|p| p.0);
        let ys = outline.iter().map(|p| p.1);
        [
            xs.clone().fold(f64::INFINITY, f64::min),
            ys.clone().fold(f64::INFINITY, f64::min),
            xs.fold(f64::NEG_INFINITY, f64::max),
            ys.fold(f64::NEG_INFINITY, f64::max),
        ]
    }

    fn assert_near(got: [f64; 4], want: [f64; 4]) {
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-4, "got {got:?}, want {want:?}");
        }
    }

    /// #644: an embedded model's body takes the model's own box (turned by
    /// the body rotation, moved by its offset) and its height, not the pads'.
    #[test]
    fn an_embedded_model_sets_the_body_outline_and_height() {
        let (outline, height) = body_after_write(BOX_STEP, model(1.0, 0.5, 0.2, 90.0), 0.0);
        // turned 90 degrees: x -4..2, y -1..3; then moved by (1, 0.5)
        assert_near(bounds(&outline), [-3.0, -0.5, 3.0, 3.5]);
        assert!((height - 5.2).abs() < 1e-4, "height {height}");
    }

    #[test]
    fn a_given_outline_wins_over_the_model_box() {
        let triangle = vec![(-5.0, -5.0), (5.0, -5.0), (0.0, 5.0)];
        let given = crate::altium::pcblib::Model3D {
            outline: triangle.clone(),
            ..model(0.0, 0.0, 0.0, 0.0)
        };
        let (outline, height) = body_after_write(BOX_STEP, given, 0.0);
        assert_eq!(outline.len(), 3);
        for (got, want) in outline.iter().zip(&triangle) {
            assert!((got.0 - want.0).abs() < 1e-4 && (got.1 - want.1).abs() < 1e-4);
        }
        assert!((height - 5.0).abs() < 1e-4, "height {height}");
    }

    /// A model the reader cannot read keeps the old fallback, the pads' box,
    /// now with each pad turned by its rotation.
    #[test]
    fn an_unreadable_model_falls_back_to_the_rotated_pads() {
        let (outline, height) =
            body_after_write("not a STEP file", model(0.0, 0.0, 0.0, 0.0), 90.0);
        assert_near(bounds(&outline), [-0.25, -1.0, 0.25, 1.0]);
        assert!(height.abs() < 1e-9, "height {height}");
    }

    fn temp_dir() -> tempfile::TempDir {
        std::fs::create_dir_all(".tmp").expect("create .tmp");
        let root = std::path::Path::new(".tmp")
            .canonicalize()
            .expect("canonicalise .tmp");
        tempfile::tempdir_in(root).expect("create temp dir")
    }

    /// A footprint keeps the storage it was read from, however its name
    /// would derive today; a carried name that is already taken falls back to
    /// a derived one; a name with `*` derives Altium's `_` form (#507).
    #[test]
    fn a_carried_storage_name_is_kept_and_a_conflicting_one_is_derived() {
        let dir = temp_dir();
        let path = dir.path().join("Carried.PcbLib");
        let mut lib = PcbLib::new();
        for (name, carried) in [
            ("EC6*5.4", Some("LEGACY_STORAGE")),
            ("OTHER", Some("LEGACY_STORAGE")),
            ("EC10*10.5", None),
        ] {
            let mut fp = Footprint::new(name);
            fp.storage_name = carried.map(str::to_string);
            fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
            lib.add(fp);
        }
        lib.save(&path).expect("save");

        let cfb = cfb::open(&path).expect("open compound document");
        for storage in ["/LEGACY_STORAGE", "/OTHER", "/EC10_10.5"] {
            assert!(cfb.is_storage(storage), "{storage}");
        }
        assert!(
            !cfb.is_storage("/EC10*10.5"),
            "the star never reaches a storage name"
        );
        drop(cfb);

        let back = PcbLib::open(&path).expect("reopen");
        assert_eq!(back.names(), vec!["EC6*5.4", "OTHER", "EC10*10.5"]);
        assert_eq!(
            back.get("EC6*5.4").unwrap().storage_name.as_deref(),
            Some("LEGACY_STORAGE")
        );
        assert_eq!(
            back.get("EC10*10.5").unwrap().storage_name.as_deref(),
            Some("EC10_10.5")
        );
    }

    /// `SectionKeys` lists a name that reaches the 31-unit cap — as an
    /// identity pair when it merely fills it — and nothing shorter, even a
    /// sanitised name whose storage differs: Altium re-derives that one.
    #[test]
    fn only_names_at_the_storage_cap_are_listed_in_section_keys() {
        let dir = temp_dir();
        let path = dir.path().join("Listing.PcbLib");
        let exactly_31 = "SOP-8_L7.5-W5.9-P1.27-LS11.5-BL";
        assert_eq!(exactly_31.len(), 31);
        let mut lib = PcbLib::new();
        for name in [exactly_31, "EC6*5.4", "SHORT"] {
            let mut fp = Footprint::new(name);
            fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
            lib.add(fp);
        }
        lib.save(&path).expect("save");

        let mut cfb = cfb::open(&path).expect("open compound document");
        assert!(cfb.is_storage("/EC6_5.4"));
        let keys = crate::altium::read_stream_opt(&mut cfb, "/SectionKeys").expect("SectionKeys");
        assert_eq!(
            crate::altium::parse_pcblib_section_keys(&keys),
            vec![(exactly_31.to_string(), exactly_31.to_string())]
        );
    }

    /// A footprint past the 31-unit storage cap is stored truncated and
    /// listed in a root `SectionKeys` stream in Altium's binary layout, and
    /// the library reads back in its authored order with the real names
    /// (#507: the text layout of a `SchLib` here left Altium unable to
    /// resolve the mapped footprints).
    #[test]
    fn a_truncated_name_is_mapped_in_a_binary_section_keys_stream() {
        let dir = temp_dir();
        let path = dir.path().join("Truncated.PcbLib");
        let long = "GENERIC_MLCC_CAP_0402_IPC_MEDIUM_DENSITY";
        let mut lib = PcbLib::new();
        for name in [long, "SHORT", "GENERIC_MLCC_CAP_0603_IPC_MEDIUM_DENSITY"] {
            let mut fp = Footprint::new(name);
            fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
            lib.add(fp);
        }
        lib.save(&path).expect("save");

        let mut cfb = cfb::open(&path).expect("open compound document");
        assert!(cfb.is_storage("/GENERIC_MLCC_CAP_0402_IPC_MEDIU"));
        let keys = crate::altium::read_stream_opt(&mut cfb, "/SectionKeys").expect("SectionKeys");
        let mut expected = 2u32.to_le_bytes().to_vec();
        for (real, storage) in [
            (long, "GENERIC_MLCC_CAP_0402_IPC_MEDIU"),
            (
                "GENERIC_MLCC_CAP_0603_IPC_MEDIUM_DENSITY",
                "GENERIC_MLCC_CAP_0603_IPC_MEDIU",
            ),
        ] {
            crate::altium::framing::write_string_block(&mut expected, real.as_bytes());
            crate::altium::framing::write_string_block(&mut expected, storage.as_bytes());
        }
        assert_eq!(keys, expected);
        drop(cfb);

        let back = PcbLib::open(&path).expect("reopen");
        assert_eq!(
            back.names(),
            vec![
                long.to_string(),
                "SHORT".to_string(),
                "GENERIC_MLCC_CAP_0603_IPC_MEDIUM_DENSITY".to_string()
            ]
        );
    }

    #[test]
    fn overriding_a_parameter_leaves_every_other_byte_alone() {
        // The block is replayed verbatim, so a rewrite must touch only the one
        // key. Matching is case-insensitive because Altium's own casing varies.
        let block = b"|VERSION=3.00|UNITS=mm|DATE=2020-01-01|";
        let out = PcbLib::override_param(block, "DATE", "2026-08-16");
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "|VERSION=3.00|UNITS=mm|DATE=2026-08-16|"
        );

        let out = PcbLib::override_param(block, "version", "4.00");
        assert!(
            String::from_utf8(out).unwrap().contains("version=4.00"),
            "a differently-cased key must still be replaced, not appended"
        );
    }

    #[test]
    fn a_key_altium_did_not_write_is_appended_rather_than_dropped() {
        // Silently dropping it would write a library missing the parameter the
        // caller asked for, with no error to show for it.
        let out = PcbLib::override_param(b"|VERSION=3.00|", "UNITS", "mm");
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("|VERSION=3.00|"), "{text}");
        assert!(text.ends_with("UNITS=mm"), "{text}");
    }

    /// A footprint named outside Windows-1252 from scratch — #507's canary,
    /// `CANARY*X/（0402）×` — is stored the way Altium stores it: under the real
    /// name, sanitised, with the name's UTF-16 code units in a `UNICODE__PATTERN`
    /// twin Altium reads the name from and derives that storage from; and it
    /// reads back under its real name.
    #[test]
    fn a_new_non_ascii_name_gets_altiums_storage_and_a_unicode_twin() {
        let dir = temp_dir();
        let path = dir.path().join("Canary.PcbLib");
        let name = "CANARY*X/\u{FF08}0402\u{FF09}\u{D7}";
        let mut lib = PcbLib::new();
        let mut fp = Footprint::new(name);
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        lib.add(fp);
        lib.save(&path).expect("save");

        let storage = "/CANARY_X_\u{FF08}0402\u{FF09}\u{D7}";
        let mut cfb = cfb::open(&path).expect("open compound document");
        assert!(
            cfb.is_storage(storage),
            "stored under the real name, sanitised"
        );
        let params = crate::altium::read_stream_opt(&mut cfb, format!("{storage}/Parameters"))
            .expect("Parameters");
        let text = crate::altium::decode_windows1252(&params[4..]);
        assert_eq!(
            text.trim_end_matches('\0'),
            "|UNICODE=EXISTS|PATTERN=CANARY*X/?0402?\u{D7}|HEIGHT=0mil|DESCRIPTION=|ITEMGUID=\
             |REVISIONGUID=|UNICODE__PATTERN=67,65,78,65,82,89,42,88,47,65288,48,52,48,50,65289,215\
             |UNICODE=EXISTS"
        );
        assert!(
            crate::altium::read_stream_opt(&mut cfb, "/SectionKeys").is_none(),
            "a name within the cap is not listed"
        );

        let reread = PcbLib::open(&path).expect("read back");
        let fp = reread.get(name).expect("found by its real name");
        assert_eq!(fp.storage_name.as_deref(), Some(&storage[1..]));
        assert!(
            fp.additional_parameters.is_empty(),
            "a block the writer regenerates is not carried"
        );
    }

    /// The footprint height is written as Altium's mil string and read back.
    #[test]
    fn a_footprint_height_survives_a_write_read_cycle() {
        let dir = temp_dir();
        let path = dir.path().join("Height.PcbLib");
        let mut lib = PcbLib::new();
        let mut fp = Footprint::new("TALL");
        fp.height = 2.5;
        fp.add_pad(Pad::smd("1", 0.0, 0.0, 1.0, 1.0));
        lib.add(fp);
        lib.save(&path).expect("save");

        let mut cfb = cfb::open(&path).expect("open compound document");
        let params =
            crate::altium::read_stream_opt(&mut cfb, "/TALL/Parameters").expect("Parameters");
        assert!(
            crate::altium::decode_windows1252(&params).contains("|HEIGHT=98.4252mil|"),
            "2.5 mm in mils, at most 4 decimals (`PCBLIB-FORMAT.md` §7.3)"
        );
        let reread = PcbLib::open(&path).expect("read back");
        let tall = reread.get("TALL").expect("TALL");
        assert!((tall.height - 2.5).abs() < 1e-6, "{}", tall.height);
        assert!(tall.additional_parameters.is_empty());
    }

    /// A library in a GBK code page reads its ANSI-only text — here a pad
    /// designator — as itself, and a rewrite keeps every byte.
    #[test]
    fn a_gbk_library_reads_its_ansi_text_and_rewrites_it_byte_identically() {
        let dir = temp_dir();
        let path = dir.path().join("Gbk.PcbLib");
        let name = "DFN\u{FF08}0402\u{FF09}";
        let mut lib = PcbLib::new();
        lib.metadata.ansi_code_page = Some(936);
        let mut fp = Footprint::new(name);
        fp.add_pad(Pad::smd("\u{FF08}1\u{FF09}", 0.0, 0.0, 1.0, 1.0));
        lib.add(fp);
        lib.save(&path).expect("save");

        let data_of = |p: &std::path::Path| {
            let mut cfb = cfb::open(p).expect("open compound document");
            crate::altium::read_stream_opt(&mut cfb, format!("/{name}/Data")).expect("Data")
        };
        assert!(
            data_of(&path).windows(5).any(|w| w == b"\xA3\xA81\xA3\xA9"),
            "the designator is written in GBK"
        );

        let mut back = PcbLib::open(&path).expect("read back");
        assert_eq!(back.metadata().ansi_code_page, Some(936), "detected");
        assert_eq!(
            back.get(name).expect("footprint").pads[0].designator,
            "\u{FF08}1\u{FF09}"
        );

        let again = dir.path().join("Again.PcbLib");
        back.save(&again).expect("rewrite");
        assert_eq!(data_of(&again), data_of(&path), "byte-identical rewrite");
    }

    /// A footprint carried from a GBK library keeps its GBK bytes in a library
    /// of that page, but is rebuilt in a Windows-1250 one rather than carrying
    /// bytes Altium would read as something else there.
    #[test]
    fn a_footprint_carried_across_code_pages_is_rewritten_in_the_target_page() {
        let mut fp = Footprint::new("DFN\u{FF08}0402\u{FF09}");
        let gbk = crate::altium::decode_windows1252(b"DFN\xA3\xA80402\xA3\xA9");
        fp.additional_parameters = vec![
            ("PATTERN".to_string(), gbk.clone()),
            ("DESCRIPTION".to_string(), String::new()),
            (
                "UNICODE__PATTERN".to_string(),
                crate::altium::utf16_units_decimal(&fp.name),
            ),
        ];
        fp.param_key_order = ["PATTERN", "HEIGHT", "DESCRIPTION", "UNICODE__PATTERN"]
            .iter()
            .map(|k| (*k).to_string())
            .collect();
        let in_gbk = crate::altium::with_ansi_encoding(encoding_rs::GBK, || {
            writer::footprint_pattern_text(&fp)
        });
        assert_eq!(in_gbk, gbk);
        let in_1250 = crate::altium::with_ansi_encoding(encoding_rs::WINDOWS_1250, || {
            writer::footprint_pattern_text(&fp)
        });
        assert_eq!(in_1250, "DFN?0402?", "rebuilt as Windows-1250 husks");
    }

    /// A library built in memory from footprints read elsewhere takes the code
    /// page their carried bytes were written in, so replaying them through a
    /// new library stays byte-identical.
    #[test]
    fn a_new_library_takes_the_code_page_of_its_carried_footprints() {
        let mut fp = Footprint::new("DFN\u{FF08}0402\u{FF09}");
        fp.additional_parameters = vec![
            (
                "PATTERN".to_string(),
                crate::altium::decode_windows1252(b"DFN\xA3\xA80402\xA3\xA9"),
            ),
            (
                "UNICODE__PATTERN".to_string(),
                crate::altium::utf16_units_decimal(&fp.name),
            ),
        ];
        let mut lib = PcbLib::new();
        lib.add(fp);
        assert_eq!(lib.ansi_encoding(), encoding_rs::GBK);
        assert_eq!(PcbLib::new().ansi_encoding(), encoding_rs::WINDOWS_1252);
    }
}
