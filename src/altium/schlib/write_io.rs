//! `SchLib` write/serialisation path: the `impl SchLib` methods (incl. the
//! public `write` entry) that serialise a library to an OLE compound document.
//! Split out of `mod.rs` for navigability; same `impl SchLib`.

use std::io::{Read, Seek, Write};

use super::{pin_aux, storage, writer, AltiumError, AltiumResult, SchLib, Symbol};

impl SchLib {
    /// Writes the library to any writer implementing `Read + Write + Seek`.
    ///
    /// # Errors
    ///
    /// Returns an error if the read was incomplete or the library cannot be written.
    pub fn write<W: Read + Write + Seek>(&self, writer: W) -> AltiumResult<()> {
        self.with_library_encoding(|| self.write_scoped(writer))
    }

    /// Check every pin in the destination code page before making a backup.
    pub(crate) fn check_pin_fields(&self) -> Result<(), String> {
        self.with_library_encoding(|| {
            for symbol in self.iter() {
                for pin in &symbol.pins {
                    writer::check_pin_fields(pin)
                        .map_err(|e| format!("Symbol '{}': {e}", symbol.name))?;
                }
            }
            Ok(())
        })
    }

    fn with_library_encoding<T>(&self, action: impl FnOnce() -> T) -> T {
        // ANSI text goes back in the code page the library was read in
        // (`SCHLIB-FORMAT.md` §3.3).
        match self
            .ansi_code_page
            .and_then(crate::altium::ansi_encoding_for)
        {
            Some(encoding) => crate::altium::with_ansi_encoding(encoding, action),
            None => action(),
        }
    }

    /// [`Self::write`] inside the library's ANSI scope.
    fn write_scoped<W: Read + Write + Seek>(&self, writer: W) -> AltiumResult<()> {
        self.ensure_complete()?;
        let mut cfb = crate::altium::create_ole(writer)?;

        let symbols: Vec<&Symbol> = self.symbols.values().collect();

        // A non-ASCII name becomes the storage name in Altium's own form: its
        // UTF-8 bytes carried one char per byte. That keeps the storage name
        // and the FileHeader's `LibRef{i}` consistent, because the header is
        // a Windows-1252 block and encoding this form back yields exactly those
        // UTF-8 bytes — which is what Altium's library browser reads. The gate
        // is ASCII to match `text_field`: the golden stores `Résistance` this
        // way despite `é` having a single-byte form, so the storage name and
        // the record's `LibReference` stay the same bytes.
        for symbol in &symbols {
            symbol
                .check_record_text()
                .map_err(|message| AltiumError::InvalidParameter {
                    name: "text".to_string(),
                    message,
                })?;
        }
        if let Some(i) = symbols.iter().position(|s| s.name.is_empty()) {
            return Err(AltiumError::InvalidParameter {
                name: "name".to_string(),
                message: format!("symbol {i} has an empty name"),
            });
        }
        let ole_names = Self::storage_plan(&symbols);

        // FileHeader stream. The library keeps the UniqueID it was read
        // with; one built from scratch is given its first here.
        let unique_id = self
            .unique_id
            .clone()
            .unwrap_or_else(crate::util::generate_unique_id);
        // Every symbol's Data stream, encoded first: the header's Weight is
        // their record count plus one.
        let datas = symbols
            .iter()
            .map(|symbol| writer::encode_data_stream(symbol))
            .collect::<AltiumResult<Vec<_>>>()?;
        let weight = datas
            .iter()
            .map(|d| writer::count_records(d))
            .sum::<usize>()
            + 1;
        crate::altium::write_stream(
            &mut cfb,
            "/FileHeader",
            &writer::encode_file_header(
                &symbols,
                &unique_id,
                weight,
                &self.file_header,
                &self.file_header_list_basis,
            ),
        )?;

        // Root SectionKeys stream: the LibRef -> storage-name map for every
        // symbol whose name reaches the storage cap — truncated or, as a
        // UI-authored `Generic Non-polarised Capacitor` (31 units exactly)
        // shows, merely filling it — or whose storage is not its name (a
        // forbidden character, a `~NNN` suffix for a case-duplicate, a
        // storage carried from a script's library), so the real name stays
        // recoverable by Altium and by our own reader's ordering pass. With
        // no such name the stream is not written, as in Altium.
        //
        // Altium's own stream goes back as read while the symbols still build
        // the stream they were read with (see `SchLib::section_keys_read`).
        let built = Self::section_keys_stream(&symbols, &ole_names);
        let section_keys = if built == self.section_keys_basis {
            self.section_keys_read.clone()
        } else {
            built
        };

        // One Data stream per symbol, under its own storage.
        let weight_key = self.side_stream_weight_key();
        for ((symbol, ole_name), data) in symbols.iter().zip(ole_names.iter()).zip(&datas) {
            crate::altium::create_storage(&mut cfb, &format!("/{ole_name}"))?;
            crate::altium::write_stream(&mut cfb, &format!("/{ole_name}/Data"), data)?;

            // The pin side streams (`SCHLIB-FORMAT.md` §8), in the order
            // Altium creates them (§2.2). Each is emitted ONLY when at least
            // one pin has an entry; an all-default symbol (the common case,
            // incl. the golden) writes none, keeping its storage
            // byte-identical.
            let side_streams = pin_aux::encode_side_streams(&symbol.pins, weight_key)?;
            check_carried_streams(symbol, &side_streams)?;
            for (name, bytes) in side_streams {
                crate::altium::write_stream(&mut cfb, &format!("/{ole_name}/{name}"), &bytes)?;
            }
            // Streams read but not understood go back as they were: each a
            // plain name beside the symbol's own, never one already written.
            for (name, bytes) in &symbol.extra_streams {
                let path = format!("/{ole_name}/{name}");
                if name.is_empty()
                    || name.contains('/')
                    || name == "."
                    || name == ".."
                    || cfb.exists(&path)
                {
                    tracing::warn!(symbol = %symbol.name, stream = %name, "carried stream skipped");
                    continue;
                }
                crate::altium::write_stream(&mut cfb, &path, bytes)?;
            }
        }

        self.write_aliases(&mut cfb, &symbols, &ole_names)?;

        // Root SectionKeys stream, after the component storages and before
        // `Storage`, as Altium orders the root (`SCHLIB-FORMAT.md` §2.1).
        if let Some(section_keys) = section_keys {
            crate::altium::write_stream(&mut cfb, "/SectionKeys", &section_keys)?;
        }

        // Root Storage stream (Altium's icon storage).
        crate::altium::write_stream(&mut cfb, "/Storage", &Self::storage_stream(&symbols)?)?;

        // Root streams read but not understood go back as they were
        // (`SCHLIB-FORMAT.md` §14.5), never over one written above.
        for (name, bytes) in &self.root_streams {
            let path = format!("/{name}");
            if name.is_empty() || name.contains(['/', '\\']) || cfb.exists(&path) {
                tracing::warn!(stream = %name, "carried root stream skipped");
                continue;
            }
            crate::altium::write_stream(&mut cfb, &path, bytes)?;
        }

        cfb.flush()
            .map_err(|e| AltiumError::invalid_ole(format!("Failed to flush OLE file: {e}")))?;

        Ok(())
    }

    /// The key a pin side stream's header gives its entry count under:
    /// `WEIGHT` in a library whose `FileHeader` keys are upper case, as
    /// Altium writes both together, else `Weight` (`SCHLIB-FORMAT.md` §8.1).
    fn side_stream_weight_key(&self) -> &'static str {
        if self.file_header.iter().any(|segment| {
            segment
                .split_once('=')
                .is_some_and(|(key, _)| key == "WEIGHT")
        }) {
            "WEIGHT"
        } else {
            "Weight"
        }
    }

    /// Writes the storages that hold no symbol (`SchLib::aliases`) back as
    /// read. An alias whose symbol is gone is dropped rather than left
    /// pointing at nothing, one whose storage a symbol now takes yields to
    /// it, and one whose symbol moved storage (renamed) names the new one.
    fn write_aliases<F: Read + Write + Seek>(
        &self,
        cfb: &mut cfb::CompoundFile<F>,
        symbols: &[&Symbol],
        ole_names: &[String],
    ) -> AltiumResult<()> {
        for alias in &self.aliases {
            if ole_names
                .iter()
                .any(|ole| crate::altium::same_name(ole, &alias.storage))
            {
                tracing::warn!(alias = %alias.storage, "a symbol now takes the alias's storage; alias dropped");
                continue;
            }
            let section = match (&alias.target, &alias.section_name) {
                (Some(target), _) => {
                    let Some(i) = symbols
                        .iter()
                        .position(|s| crate::altium::same_name(&s.name, target))
                    else {
                        tracing::warn!(alias = %alias.storage, "the alias's symbol is gone; alias dropped");
                        continue;
                    };
                    Some(ole_names[i].as_str())
                }
                (None, _) => None,
            };
            crate::altium::create_storage(cfb, &format!("/{}", alias.storage))?;
            for (name, bytes) in &alias.streams {
                let path = format!("/{}/{name}", alias.storage);
                match section {
                    Some(section)
                        if name == "Redirection"
                            && alias.section_name.as_deref() != Some(section) =>
                    {
                        let mut stream = Vec::new();
                        crate::altium::framing::write_cstring_param_block(
                            &mut stream,
                            &crate::altium::encode_windows1252(&format!("|SectionName={section}")),
                        );
                        crate::altium::write_stream(cfb, &path, &stream)?;
                    }
                    _ => crate::altium::write_stream(cfb, &path, bytes)?,
                }
            }
        }
        Ok(())
    }

    /// The storage each symbol is written under.
    ///
    /// Each symbol keeps the storage it was read from while that is still a
    /// valid, free name. One built from scratch, renamed or copied gets the
    /// storage Altium derives from its name ([`Self::derived_storage_name`]):
    /// the name itself, real Unicode included (`manual/i18n5.SchLib`), with
    /// the characters of `SCHLIB-FORMAT.md` §2.3.1 replaced by `_` and a
    /// trailing space removed, within the 31-unit cap — and past the cap its
    /// ANSI form cut at 31 with every `?` as `_`, mapped by `SectionKeys`:
    /// AD24 looks for a long Cyrillic name's storage as 31 underscores, where
    /// a `PcbLib` keeps the `?`s. Names that then collide (ignoring case) are
    /// told apart as Altium does: the later ones take the first 30 units and
    /// the counter 1, 2 … (§2.3.1; a counter of more digits takes fewer
    /// units, to stay within the cap).
    pub(super) fn storage_plan(symbols: &[&Symbol]) -> Vec<String> {
        let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut out: Vec<Option<String>> = vec![None; symbols.len()];
        for (i, symbol) in symbols.iter().enumerate() {
            let Some(carried) = &symbol.storage_name else {
                continue;
            };
            let fits = crate::altium::utf16_len(carried) <= crate::altium::MAX_OLE_NAME_LEN
                && !carried.is_empty()
                && !carried
                    .chars()
                    .any(|c| crate::altium::OLE_NAME_FORBIDDEN.contains(&c));
            if fits && !crate::altium::ole_name_taken(&used, carried) {
                used.insert(carried.clone());
                out[i] = Some(carried.clone());
            } else {
                tracing::warn!(
                    component = %symbol.name,
                    storage = %carried,
                    "carried storage name cannot be kept; deriving a fresh one"
                );
            }
        }
        for (i, symbol) in symbols.iter().enumerate() {
            if out[i].is_some() {
                continue;
            }
            let seed = Self::derived_storage_name(&symbol.name);
            let mut candidate = seed.clone();
            let mut counter = 0usize;
            while candidate.is_empty() || crate::altium::ole_name_taken(&used, &candidate) {
                counter += 1;
                let suffix = counter.to_string();
                candidate = format!(
                    "{}{suffix}",
                    crate::altium::truncate_utf16(
                        &seed,
                        crate::altium::MAX_OLE_NAME_LEN.saturating_sub(suffix.len())
                    )
                );
            }
            used.insert(candidate.clone());
            out[i] = Some(candidate);
        }
        out.into_iter().map(Option::unwrap_or_default).collect()
    }

    /// The storage name `SCHLIB-FORMAT.md` §2.3 derives from a component
    /// name, before any collision: `/ \ : ? * " < > !` and `|` replaced by
    /// `_` (§2.3.1), a trailing space removed, and the result cut to 31
    /// UTF-16 units (a longer name through its ANSI form, see
    /// [`Self::storage_plan`]).
    pub(super) fn derived_storage_name(name: &str) -> String {
        const REPLACED: &[char] = &['/', '\\', ':', '?', '*', '"', '<', '>', '!', '|'];
        let trimmed = name.trim_end_matches(' ');
        let seed = if crate::altium::utf16_len(trimmed) <= crate::altium::MAX_OLE_NAME_LEN {
            trimmed.to_string()
        } else {
            let encoding = crate::altium::current_ansi_encoding();
            crate::altium::ansi_cut_storage_name(
                &crate::altium::to_ansi_wire_text(trimmed, encoding),
                encoding,
            )
        };
        seed.chars()
            .map(|c| if REPLACED.contains(&c) { '_' } else { c })
            .collect()
    }

    /// The root `/SectionKeys` stream this crate builds, or `None` when no
    /// symbol needs an entry: a symbol whose name reaches the storage cap
    /// (31 units included, `SCHLIB-FORMAT.md` §2.3), or whose storage is not
    /// the one §2.3 derives from its name (a collision counter, a storage
    /// carried from another writer). A short name stored under its derived
    /// name gets no entry, as in Altium's files.
    pub(super) fn section_keys_stream(
        symbols: &[&Symbol],
        ole_names: &[String],
    ) -> Option<Vec<u8>> {
        let entries: Vec<(String, String)> = symbols
            .iter()
            .zip(ole_names)
            .filter(|(s, ole)| {
                crate::altium::utf16_len(&s.name) >= crate::altium::MAX_OLE_NAME_LEN
                    || **ole != Self::derived_storage_name(&s.name)
            })
            .map(|(s, ole)| (s.name.clone(), ole.clone()))
            .collect();
        crate::altium::encode_schlib_section_keys(&entries)
    }

    /// The root `/Storage` stream this crate builds (Altium's icon storage).
    ///
    /// AD24 shares an entry by file name. Collapse identical references
    /// only. Where a name refers to different pixels, retain the original
    /// positional representation and its empty placeholders.
    /// With no embedded images the stream is just the header param block.
    fn storage_stream(symbols: &[&Symbol]) -> AltiumResult<Vec<u8>> {
        let mut entries: Vec<storage::IconEntry<'_>> = symbols
            .iter()
            .flat_map(|s| s.images.iter())
            .filter(|i| i.embed_image)
            .map(|i| {
                (
                    i.file_name.as_str(),
                    i.image_data.as_deref().unwrap_or_default(),
                    i.image_compressed.as_deref(),
                )
            })
            .collect();
        let mut first = std::collections::HashMap::new();
        let conflicting = entries.iter().any(|&(name, data, _)| {
            name.is_empty()
                || first
                    .insert(storage::icon_key(name), (name, data))
                    .is_some_and(|other| other != (name, data))
        });
        if !conflicting {
            entries.retain(|(name, _, _)| first.remove(&storage::icon_key(name)).is_some());
        }
        storage::encode_icon_storage(&entries)
    }
}

/// A carried stream may not take a pin side stream's name: one of the two
/// would be lost (`SCHLIB-FORMAT.md` §14.5), and stream names compare
/// case-insensitively (§2.3).
fn check_carried_streams(symbol: &Symbol, side_streams: &[(String, Vec<u8>)]) -> AltiumResult<()> {
    for (name, _) in &symbol.extra_streams {
        if let Some((side, _)) = side_streams
            .iter()
            .find(|(side, _)| side.eq_ignore_ascii_case(name))
        {
            return Err(AltiumError::InvalidParameter {
                name: "extra_streams".to_string(),
                message: format!(
                    "Symbol '{}' carries a stream '{name}' that collides with its pin side \
                     stream '{side}' (stream names compare case-insensitively, \
                     SCHLIB-FORMAT.md §2.3)",
                    symbol.name
                ),
            });
        }
    }
    Ok(())
}
