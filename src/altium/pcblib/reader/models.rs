//! `PcbLib` reader: embedded 3D-model stream parsing + zlib decompression.

#[allow(clippy::wildcard_imports)] // tightly-coupled reader split
use super::*;
use crate::altium::inflate::Budget;
use crate::altium::pcblib::primitives::EmbeddedModel;

/// Parses the `/Library/Models/Data` index into its records, in stream order.
///
/// # Format
///
/// The Data stream contains a sequence of length-prefixed records:
/// ```text
/// [record_len:4 LE][pipe-delimited params][null:1]
/// [record_len:4 LE][pipe-delimited params][null:1]
/// ...
/// ```
///
/// Each record contains pipe-delimited key=value pairs including:
/// - `ID={GUID}` - The model's unique identifier
/// - `NAME=filename.step` - The model filename (with a `UNICODE__NAME` twin
///   when it leaves the code page)
/// - `EMBED=TRUE|FALSE` - Whether the model is embedded
/// - `CHECKSUM=...` - Model checksum
///
/// The record's position (0, 1, 2, ...) corresponds to the model stream index
/// (`/Library/Models/0`, `/Library/Models/1`, etc.). A record without an `ID`
/// keeps its position but is not returned. Records are framed strictly by
/// their length prefixes, which include the NUL; the walk stops at the first
/// length that runs past the stream.
pub fn parse_model_data_stream(data: &[u8]) -> ModelIndex {
    let mut index = ModelIndex::new();
    let mut offset = 0usize;
    let mut stream_index = 0usize;

    while offset + 4 <= data.len() {
        // Read 4-byte little-endian record length
        let record_len = u32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        offset += 4;

        // `offset` is within `data`: the four bytes before it were just read.
        if record_len > data.len() - offset {
            tracing::debug!(
                offset,
                record_len,
                data_len = data.len(),
                "Invalid record length in Models/Data stream"
            );
            break;
        }

        // The record's text short of its terminator: UTF-8 where it decodes
        // as such (an earlier version of this crate wrote it so), else one
        // char per byte.
        let raw = &data[offset..offset + record_len];
        let text = raw.strip_suffix(&[0]).unwrap_or(raw);
        let record_text = String::from_utf8(text.to_vec())
            .unwrap_or_else(|_| text.iter().map(|&b| char::from(b)).collect());
        let params = crate::altium::parse_pipe_params_ordered(&record_text);
        let id = params
            .iter()
            .find(|(k, _)| k == "ID")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();

        if !id.is_empty() {
            let name = super::parsers::model_index_name(&params);
            tracing::trace!(
                stream_index,
                guid = %id,
                name = %name,
                "Parsed model record from Data stream"
            );
            index.push(ModelRecord {
                stream_index,
                id,
                name,
                params,
                raw: raw.to_vec(),
            });
        }

        // The length includes the record's NUL (`PCBLIB-FORMAT.md` §6.4,
        // `PCBDOC-FORMAT.md` §3.2), so the next record starts right after
        // it. A following record of 256 or 512 bytes has a length whose
        // first byte is 0. An empty record leaves that byte alone too.
        // Builds before v0.1.0 counted only the text and wrote its NUL
        // afterwards, so skip that NUL only if the last text byte is nonzero.
        offset += record_len;
        if raw.last().is_some_and(|&byte| byte != 0) && data.get(offset) == Some(&0) {
            offset += 1;
        }

        stream_index += 1;
    }

    tracing::debug!(count = index.len(), "Parsed model index from Data stream");
    index
}

/// Parses the `/Library/Models/Header` stream to get the model count.
///
/// # Format
///
/// The Header stream is a 4-byte little-endian unsigned integer containing
/// the number of embedded models in the library.
///
/// # Returns
///
/// The number of models in the library, or 0 if parsing fails.
pub fn parse_model_header_stream(data: &[u8]) -> usize {
    if data.len() < 4 {
        tracing::debug!(
            len = data.len(),
            "Models/Header stream too short (expected 4 bytes)"
        );
        return 0;
    }

    let count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    tracing::debug!(count, "Parsed model count from Header stream");
    count
}

/// Maximum size we will decompress a single embedded model to.
///
/// This caps one decompression bomb: a small zlib stream cannot expand without
/// bound. The ceiling is deliberately generous — real STEP/IGES models are at
/// most a few megabytes — so legitimate models always fit while a crafted
/// high-ratio stream is rejected. The models of a library together are held
/// to the read's [`Budget`].
pub const MAX_DECOMPRESSED_MODEL_BYTES: usize = 256 * 1024 * 1024; // 256 MiB

/// Parses embedded models from the `/Library/Models/` storage.
///
/// This function reads the Header and Data streams to understand the model
/// structure, then extracts and decompresses each model, each to at most
/// [`MAX_DECOMPRESSED_MODEL_BYTES`] and all of them within the read's `budget`.
///
/// # Arguments
///
/// * `model_index` - The index records, each naming its stream
/// * `model_data` - Vector of (index, `compressed_data`) pairs
/// * `budget` - What the library read may still inflate
///
/// # Returns
///
/// A vector of `EmbeddedModel` structs with decompressed STEP data.
///
/// # Errors
///
/// When the models inflate past what the read's `budget` allows.
pub fn parse_embedded_models(
    model_index: &ModelIndex,
    model_data: &[(usize, Vec<u8>)],
    budget: &mut Budget,
) -> crate::altium::AltiumResult<Vec<EmbeddedModel>> {
    let mut models = Vec::new();

    // Each stream's record, by stream index.
    let records: HashMap<usize, &ModelRecord> = model_index
        .iter()
        .map(|record| (record.stream_index, record))
        .collect();

    for (idx, compressed) in model_data {
        let Some(record) = records.get(idx) else {
            tracing::debug!(index = idx, "Model stream has no GUID mapping");
            continue;
        };
        let (guid, name) = (&record.id, &record.name);

        let Some(decompressed) = budget
            .inflate(compressed, MAX_DECOMPRESSED_MODEL_BYTES)?
            .filter(|data| !data.is_empty())
        else {
            tracing::warn!(
                guid = %guid,
                name = %name,
                compressed_size = compressed.len(),
                "Failed to decompress embedded 3D model — model will be missing from library"
            );
            continue;
        };

        let model = EmbeddedModel {
            id: guid.clone(),
            name: name.clone(),
            data: decompressed,
            compressed_size: compressed.len(),
            index_params: record.params.clone(),
            index_raw: record.raw.clone(),
            compressed: compressed.clone(),
        };

        tracing::debug!(
            guid = %guid,
            name = %name,
            size = model.data.len(),
            "Parsed embedded model"
        );
        models.push(model);
    }

    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::{parse_model_data_stream, parse_model_header_stream, Budget};

    #[test]
    fn a_models_data_stream_stops_at_the_first_overlong_record_length() {
        // A zero length frames an empty record (no ID, so nothing is
        // returned); an overlong one would slice out of bounds, so it ends the
        // walk with whatever parsed before it.
        with_tracing(|| {
            assert!(parse_model_data_stream(&[0, 0, 0, 0]).is_empty());

            // Claims 64 bytes with two behind it.
            assert!(parse_model_data_stream(&[64, 0, 0, 0, b'x', b'y']).is_empty());

            // Shorter than a single length word.
            assert!(parse_model_data_stream(&[1, 2, 3]).is_empty());
        });
    }

    /// A record whose length (NUL included) is a multiple of 256 starts
    /// with a zero byte. Skipping a "spare" NUL after the preceding record
    /// would eat that byte and lose every later model.
    #[test]
    fn a_record_of_256_bytes_does_not_swallow_the_next_length() {
        fn record(id: &str, len: usize) -> Vec<u8> {
            let mut text = format!("EMBED=TRUE|MODELSOURCE=Undefined|ID={id}|NAME=");
            while text.len() < len - 1 {
                text.push('n');
            }
            let mut out = u32::try_from(len).unwrap().to_le_bytes().to_vec();
            out.extend_from_slice(text.as_bytes());
            out.push(0);
            out
        }
        for len in [256, 512] {
            let mut data = record("{A}", len);
            data.extend(record("{B}", 256));
            data.extend(record("{C}", 100));
            let ids: Vec<(usize, String)> = parse_model_data_stream(&data)
                .iter()
                .map(|r| (r.stream_index, r.id.clone()))
                .collect();
            assert_eq!(
                ids,
                [(0, "{A}".into()), (1, "{B}".into()), (2, "{C}".into())],
                "first record {len} bytes"
            );
            data.splice(..0, 0_u32.to_le_bytes());
            let after_empty = parse_model_data_stream(&data);
            assert_eq!(
                after_empty
                    .iter()
                    .map(|r| (r.stream_index, r.id.as_str()))
                    .collect::<Vec<_>>(),
                [(1, "{A}"), (2, "{B}"), (3, "{C}")],
                "empty record before {len} bytes"
            );
        }
    }

    /// Runs `body` with a TRACE-level subscriber installed on this thread, so
    /// the diagnostics these parsers emit on a damaged file are actually
    /// formatted rather than skipped by the level check.
    fn with_tracing<T>(body: impl FnOnce() -> T) -> T {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_test_writer()
            .finish();
        tracing::subscriber::with_default(subscriber, body)
    }

    #[test]
    fn a_short_models_header_reports_no_models_rather_than_guessing() {
        // The count is a 4-byte word; anything shorter is unreadable, and
        // inventing a count would drive a scan for streams that do not exist.
        with_tracing(|| {
            for data in [&[][..], &[1][..], &[1, 0, 0][..]] {
                assert_eq!(parse_model_header_stream(data), 0, "{data:?}");
            }
        });

        assert_eq!(parse_model_header_stream(&[2, 0, 0, 0]), 2);
    }

    #[test]
    fn a_model_whose_stream_will_not_inflate_is_skipped_not_faked() {
        // The index names the model, so dropping it silently is the only way
        // the rest of the library still loads — but it must not appear with
        // empty data, which would write a corrupt model back out.
        let index = vec![super::ModelRecord::for_test(0, "{AAAA}", "part.step")];
        let data = vec![(0usize, vec![0xFF, 0xFE, 0xFD, 0xFC])];

        let models = with_tracing(|| {
            super::parse_embedded_models(&index, &data, &mut Budget::default())
                .expect("within budget")
        });
        assert!(models.is_empty());
    }
}
