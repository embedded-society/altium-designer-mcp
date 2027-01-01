//! Altium Library Package (`.LibPkg`) project-file generation.
//!
//! A `.LibPkg` is an INI-style project file that groups source library
//! documents (`.SchLib`, `.PcbLib`) so Altium can compile them into an
//! Integrated Library (`.IntLib`). Altium backfills every optional project
//! setting the first time the project is opened, so only the `[Design]`
//! version and one `[Document{N}]` section per member document are required
//! (`LIBPKG-FORMAT.md` §9.1):
//!
//! ```text
//! [Design]
//! Version=1.0
//!
//! [Document1]
//! DocumentPath=MyLib.SchLib
//!
//! [Document2]
//! DocumentPath=MyLib.PcbLib
//!
//! ```
//!
//! The writer follows `LIBPKG-FORMAT.md` §9.2: UTF-8 with a BOM and CRLF line
//! ends (§2, `PRJPCB-FORMAT.md` §2.2), `[Design]` first, `[Document<n>]`
//! numbered from 1 without gaps, each document listed once (§6.3), paths
//! relative to the package folder with `\` (§6), one empty line after every
//! section, the last included (§2). Re-writing an existing package keeps every
//! section and key it does not change, in place (§3, §9.2 rule 5): see
//! [`update_libpkg`].
//!
//! This module only generates the project source; compiling it to a binary
//! `.IntLib` is an operation performed inside Altium Designer.

use std::path::{Path, PathBuf};

/// The UTF-8 byte-order mark Altium writes at the start of every project file
/// (`PRJPCB-FORMAT.md` §2.2).
pub const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// The document kinds (extensions, lower case) of a library package.
///
/// `LIBPKG-FORMAT.md` §6.2 lists schematic and PCB libraries, SPICE sub-circuit and
/// model files, a SPICE model library, a compiled integrated library and a
/// schematic template. Other files may be listed too (they show as other
/// documents), but a package compiles none of them.
pub const DOCUMENT_KINDS: &[&str] = &["schlib", "pcblib", "ckt", "mdl", "lib", "intlib", "schdot"];

/// Computes the path of `document` relative to the directory containing
/// `libpkg_path`, using Windows-style `\` separators (Altium's convention,
/// `LIBPKG-FORMAT.md` §6.1, `PRJPCB-FORMAT.md` §7.4).
///
/// Both paths are made absolute first: the package folder through the file
/// system where it exists (so a relative or `.\`-prefixed `libpkg_path` still
/// shares a root with an absolute document), and an existing absolute
/// document likewise. A relative document is already relative to the package
/// folder and only has its `.\` prefixes dropped and `/` turned into `\`.
///
/// A document in the same directory becomes a bare file name, one below it
/// `<folder>\<name>`, one elsewhere on the same root `..\…`. A document on
/// another drive or another UNC share (`\\server\share`) has no relative form
/// and is written absolute, as Altium writes it (§7.4).
#[must_use]
pub fn relative_to_libpkg(libpkg_path: &Path, document: &str) -> String {
    let target = host_path_text(Path::new(document));
    if root_of(&target).is_none() {
        // Already relative to the package folder (`PRJPCB-FORMAT.md` §7.2).
        return join(&segments(&target));
    }
    let target = absolute_existing(&target).unwrap_or(target);
    let base = package_folder(libpkg_path);
    relative_path(&base, &target)
}

/// Builds the full text of a new `.LibPkg` referencing `documents`.
///
/// The BOM is not included ([`encode_libpkg`] adds it). Documents are listed once each, in
/// the given order, by their path relative to the package
/// ([`relative_to_libpkg`], [`package_documents`]).
#[must_use]
pub fn build_libpkg(libpkg_path: &Path, documents: &[String]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("[Design]\r\nVersion=1.0\r\n\r\n");
    for (i, rel) in package_documents(libpkg_path, documents).iter().enumerate() {
        let _ = write!(out, "[Document{}]\r\nDocumentPath={rel}\r\n\r\n", i + 1);
    }
    out
}

/// The package's document list as it is written.
///
/// Keep the first spelling of each document in the given order. Resolve
/// links for comparison and ignore case as Windows does
/// (`LIBPKG-FORMAT.md` §6.3: a writer MUST NOT list a document twice).
#[must_use]
pub fn package_documents(libpkg_path: &Path, documents: &[String]) -> Vec<String> {
    let base = package_folder(libpkg_path);
    let mut seen = std::collections::HashSet::new();
    documents
        .iter()
        .map(|doc| relative_to_libpkg(libpkg_path, doc))
        .filter(|rel| seen.insert(document_key(&base, rel)))
        .collect()
}

/// The bytes of a `.LibPkg` holding `text`: UTF-8 with a BOM
/// (`LIBPKG-FORMAT.md` §9.2 rule 1, `PRJPCB-FORMAT.md` §2.2: writers MUST
/// write UTF-8 with BOM).
#[must_use]
pub fn encode_libpkg(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(UTF8_BOM.len() + text.len());
    out.extend_from_slice(UTF8_BOM);
    out.extend_from_slice(text.as_bytes());
    out
}

/// Decodes an existing `.LibPkg` as UTF-8 (`PRJPCB-FORMAT.md` §2.2).
/// For a file without a BOM whose bytes are invalid UTF-8, fall back
/// to the configured ANSI code page.
///
/// # Errors
///
/// A file with the UTF-8 BOM whose bytes are not valid UTF-8 has no lossless
/// reading under §2.2. Decoding it with replacement characters and writing it
/// back would change text the update never meant to touch, so it is refused.
pub fn decode_libpkg(bytes: &[u8]) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(UTF8_BOM) {
        return std::str::from_utf8(rest).map(str::to_string).map_err(|e| {
            format!(
                "the file starts with a UTF-8 byte order mark but is not valid UTF-8 \
                 (byte {}); it cannot be read without changing its text",
                UTF8_BOM.len() + e.valid_up_to()
            )
        });
    }
    Ok(std::str::from_utf8(bytes).map_or_else(
        |_| crate::altium::decode_ansi(bytes, crate::altium::current_ansi_encoding()),
        str::to_string,
    ))
}

/// Whether `text` (decoded, BOM removed) looks like a project file: its first
/// non-blank character is `[` (`LIBPKG-FORMAT.md` §10 rule 1).
#[must_use]
pub fn looks_like_libpkg(text: &str) -> bool {
    text.trim_start().starts_with('[')
}

/// Re-writes an existing package's text with a new document list, keeping
/// every other section and key in place (`LIBPKG-FORMAT.md` §3: unknown
/// sections and keys MUST be kept; §9.2 rule 5).
///
/// * The `[Document<n>]` sections (exact letter case, `PRJPCB-FORMAT.md`
///   §3.2) are replaced by the new list, numbered from 1 without gaps, at the
///   place of the first one; a new document whose path an old section already
///   held keeps that section's other keys
///   (`DocumentUniqueId`, the annotation keys, any unknown key). Document
///   sections of documents no longer listed are dropped. Old and new paths are
///   compared in the same package-relative form ([`relative_to_libpkg`]:
///   `.\A.SchLib`, `sub\..\A.SchLib` and the absolute path all name
///   `A.SchLib`), without regard to case as Windows does.
/// * With no document section, the list goes after `[Design]`.
/// * A missing `[Design]` section is added first, with `Version=1.0`.
/// * Every section is followed by one empty line (§2); CRLF line ends.
///
/// Returns the text without the BOM ([`encode_libpkg`] adds it).
#[must_use]
pub fn update_libpkg(existing: &str, libpkg_path: &Path, documents: &[String]) -> String {
    let sections = parse_sections(existing);
    let new_docs = package_documents(libpkg_path, documents);
    let base = package_folder(libpkg_path);

    // The first section of each old document, by its path folded for
    // comparison; later duplicates are dropped as Altium does (§6.3).
    let mut by_path: std::collections::HashMap<String, &Section> = std::collections::HashMap::new();
    for section in sections.iter().filter(|s| s.is_document()) {
        if let Some(path) = section.value("DocumentPath") {
            let rel = relative_to_libpkg(libpkg_path, path);
            by_path.entry(document_key(&base, &rel)).or_insert(section);
        }
    }
    let document_sections: Vec<Vec<String>> = new_docs
        .iter()
        .enumerate()
        .map(|(i, rel)| {
            let mut lines = vec![format!("[Document{}]", i + 1)];
            let path_line = format!("DocumentPath={rel}");
            match by_path.get(&document_key(&base, rel)) {
                Some(old) => {
                    let mut placed = false;
                    for line in &old.lines {
                        if key_of(line) == Some("DocumentPath") {
                            if !placed {
                                lines.push(path_line.clone());
                                placed = true;
                            }
                        } else {
                            lines.push(line.clone());
                        }
                    }
                    if !placed {
                        lines.insert(1, path_line);
                    }
                }
                None => lines.push(path_line),
            }
            lines
        })
        .collect();

    let mut blocks: Vec<Vec<String>> = Vec::new();
    let has_design = sections.iter().any(|s| s.name.as_deref() == Some("Design"));
    if !has_design {
        blocks.push(vec!["[Design]".to_string(), "Version=1.0".to_string()]);
    }
    let has_documents = sections.iter().any(Section::is_document);
    let mut documents_placed = false;
    for section in &sections {
        if section.is_document() {
            if !documents_placed {
                blocks.extend(document_sections.iter().cloned());
                documents_placed = true;
            }
            continue;
        }
        let mut block = Vec::with_capacity(section.lines.len() + 1);
        if let Some(header) = &section.header {
            block.push(header.clone());
        }
        block.extend(section.lines.iter().cloned());
        if !block.is_empty() {
            blocks.push(block);
        }
        if !has_documents && !documents_placed && section.name.as_deref() == Some("Design") {
            blocks.extend(document_sections.iter().cloned());
            documents_placed = true;
        }
    }
    if !documents_placed {
        // No `[Design]` in the file: the list follows the one added above.
        let at = usize::from(!has_design);
        for (offset, block) in document_sections.into_iter().enumerate() {
            blocks.insert(at + offset, block);
        }
    }

    let mut out = String::new();
    for block in blocks {
        for line in block {
            out.push_str(&line);
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
    }
    out
}

/// One section of a project file: its header line (none for lines before the
/// first header), its name, and its lines without trailing empty ones.
struct Section {
    header: Option<String>,
    name: Option<String>,
    lines: Vec<String>,
}

impl Section {
    /// Whether this is a `[Document<n>]` section: exact letter case, `n` a
    /// decimal number from 1 without leading zeros (`PRJPCB-FORMAT.md` §3.2,
    /// §3.5).
    fn is_document(&self) -> bool {
        self.name.as_deref().is_some_and(|name| {
            name.strip_prefix("Document").is_some_and(|n| {
                !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
            })
        })
    }

    /// The value of the section's first `key` line (key names trimmed,
    /// `PRJPCB-FORMAT.md` §3.3).
    fn value(&self, key: &str) -> Option<&str> {
        self.lines.iter().find_map(|line| {
            let (k, v) = line.split_once('=')?;
            (k.trim() == key).then(|| v.trim_start())
        })
    }
}

/// The key of a `key=value` line, trimmed.
fn key_of(line: &str) -> Option<&str> {
    line.split_once('=').map(|(k, _)| k.trim())
}

/// Splits a project file's text into sections (CRLF, LF or mixed line ends,
/// `PRJPCB-FORMAT.md` §2.3).
fn parse_sections(text: &str) -> Vec<Section> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut sections = vec![Section {
        header: None,
        name: None,
        lines: Vec::new(),
    }];
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
            sections.push(Section {
                header: Some(trimmed.to_string()),
                name: Some(trimmed[1..trimmed.len() - 1].to_string()),
                lines: Vec::new(),
            });
        } else if let Some(section) = sections.last_mut() {
            section.lines.push(line.to_string());
        }
    }
    for section in &mut sections {
        while section.lines.last().is_some_and(|l| l.trim().is_empty()) {
            section.lines.pop();
        }
    }
    sections
}

/// A path with `/` turned into `\`.
fn normalise(path: &str) -> String {
    path.replace('/', "\\")
}

/// The root of a Windows-style path: `C:` for a drive path (upper-cased
/// letter), `\\server\share` for a UNC path, `\` for a rooted path without a
/// drive; `None` for a relative path (`PRJPCB-FORMAT.md` §7.2 rule 1).
fn root_of(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.split('\\').filter(|s| !s.is_empty());
        let server = parts.next()?;
        let share = parts.next().unwrap_or("");
        return Some(format!("\\\\{server}\\{share}").to_lowercase());
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{}:", char::from(bytes[0]).to_ascii_uppercase()));
    }
    if path.starts_with('\\') {
        return Some("\\".to_string());
    }
    None
}

/// The segments of a path below its root, with `.` dropped and `..`
/// resolved where a segment precedes it.
fn segments(path: &str) -> Vec<String> {
    let rest = match root_of(path) {
        Some(root) if root.starts_with("\\\\") => {
            // Skip `\\server\share`.
            let mut parts = path[2..].splitn(3, '\\');
            parts.next();
            parts.next();
            parts.next().unwrap_or("").to_string()
        }
        Some(root) if root.ends_with(':') => path[2..].to_string(),
        _ => path.to_string(),
    };
    let mut out: Vec<String> = Vec::new();
    for segment in rest.split('\\').filter(|s| !s.is_empty() && *s != ".") {
        if segment == ".." && out.last().is_some_and(|last| last != "..") {
            out.pop();
        } else {
            out.push(segment.to_string());
        }
    }
    out
}

/// Joins segments with `\`.
fn join(parts: &[String]) -> String {
    parts.join("\\")
}

/// A host path as a Windows-style string: the `\\?\` prefix
/// `canonicalize` adds on Windows removed (`\\?\UNC\server\share` becomes
/// `\\server\share`).
fn host_path_text(path: &Path) -> String {
    let text = normalise(&path.to_string_lossy());
    if let Some(unc) = text.strip_prefix("\\\\?\\UNC\\") {
        return format!("\\\\{unc}");
    }
    text.strip_prefix("\\\\?\\")
        .map_or_else(|| text.clone(), str::to_string)
}

/// Convert Altium separators before filesystem lookups. A Windows drive
/// or UNC share has no native equivalent on Unix, so keep it lexical.
fn native_path(path: &str) -> Option<PathBuf> {
    if cfg!(not(windows)) && root_of(path).is_some_and(|root| root != "\\") {
        return None;
    }
    Some(PathBuf::from(
        path.replace('\\', std::path::MAIN_SEPARATOR_STR),
    ))
}

/// Canonicalise the document or, if it is yet to be created, its folder.
fn absolute_existing(path: &str) -> Option<String> {
    let host = native_path(path)?;
    let resolved = host
        .canonicalize()
        .ok()
        .or_else(|| Some(host.parent()?.canonicalize().ok()?.join(host.file_name()?)))?;
    Some(host_path_text(&resolved))
}

/// Match a relative path through a linked folder to the same file supplied
/// as an absolute path, without changing the spelling written to the package.
/// Other roots are already absolute. Foreign paths stay lexical.
fn document_key(base: &str, rel: &str) -> String {
    if root_of(rel).is_none() {
        let path = format!(r"{}\{rel}", base.trim_end_matches('\\'));
        if let Some(target) = absolute_existing(&path) {
            return relative_path(base, &target).to_lowercase();
        }
    }
    rel.to_lowercase()
}

/// The folder holding the package, absolute where it can be made so: through
/// the file system when it exists (canonicalised, so `.\P.LibPkg` and a
/// symbolic link resolve), else the path's own folder when it is already a
/// Windows absolute path, else made absolute against the working folder.
fn package_folder(libpkg_path: &Path) -> String {
    let mut full = host_path_text(libpkg_path);
    let Some(package) = native_path(&full) else {
        // Keep the separator of a drive root even for a foreign path.
        if let Some(i) = full.rfind('\\') {
            full.truncate(i + 1);
        }
        return full;
    };
    // Path::parent keeps the root separator. A bare C: on Windows
    // resolves against the working directory on that drive.
    let folder = crate::util::parent_dir(&package).unwrap_or_else(|| Path::new("."));
    let resolved = folder
        .canonicalize()
        .or_else(|_| std::path::absolute(folder));
    host_path_text(resolved.as_deref().unwrap_or(folder))
}

/// Relativizes the absolute `target` against the absolute folder `base`.
///
/// Both are treated as **Windows-style** paths (Altium's convention)
/// regardless of the host OS. Paths on different roots (another drive, another
/// UNC share) have no relative form, and `target` is returned absolute.
/// Segment comparison is case-insensitive, matching Windows path semantics.
fn relative_path(base: &str, target: &str) -> String {
    let (Some(base_root), Some(target_root)) = (root_of(base), root_of(target)) else {
        return normalise(target);
    };
    if !base_root.eq_ignore_ascii_case(&target_root) {
        return normalise(target);
    }
    let b = segments(base);
    let t = segments(target);
    let mut shared = 0;
    while shared < b.len() && shared < t.len() && b[shared].eq_ignore_ascii_case(&t[shared]) {
        shared += 1;
    }
    let mut parts: Vec<String> = vec!["..".to_string(); b.len() - shared];
    parts.extend(t[shared..].iter().cloned());
    join(&parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_directory_uses_bare_filename() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        assert_eq!(
            relative_to_libpkg(pkg, r"C:\lib\TestLib.SchLib"),
            "TestLib.SchLib"
        );
    }

    #[test]
    fn subdirectory_is_relative() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        assert_eq!(
            relative_to_libpkg(pkg, r"C:\lib\sub\Part.PcbLib"),
            "sub\\Part.PcbLib"
        );
    }

    #[test]
    fn parent_directory_walks_up() {
        let pkg = Path::new(r"C:\lib\pkg\TestLib.LibPkg");
        assert_eq!(
            relative_to_libpkg(pkg, r"C:\lib\Part.SchLib"),
            "..\\Part.SchLib"
        );
    }

    #[test]
    fn bare_filename_passes_through() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        assert_eq!(relative_to_libpkg(pkg, "TestLib.SchLib"), "TestLib.SchLib");
    }

    /// A relative document is relative to the package folder already: its
    /// `.\` prefix goes and `/` becomes `\` (`PRJPCB-FORMAT.md` §7.4).
    #[test]
    fn relative_documents_are_normalised() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        assert_eq!(relative_to_libpkg(pkg, r".\A.SchLib"), "A.SchLib");
        assert_eq!(relative_to_libpkg(pkg, "sub/B.PcbLib"), r"sub\B.PcbLib");
        assert_eq!(relative_to_libpkg(pkg, r"..\x\C.SchLib"), r"..\x\C.SchLib");
    }

    /// Another drive or another UNC share has no relative form: the path
    /// stays absolute rather than becoming a `..` chain into nowhere.
    #[test]
    fn other_roots_stay_absolute() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        assert_eq!(relative_to_libpkg(pkg, r"D:\x\A.SchLib"), r"D:\x\A.SchLib");
        let unc = Path::new(r"\\srv\share1\lib\P.LibPkg");
        assert_eq!(
            relative_to_libpkg(unc, r"\\srv\share2\lib\A.SchLib"),
            r"\\srv\share2\lib\A.SchLib"
        );
        assert_eq!(
            relative_to_libpkg(unc, r"\\SRV\Share1\lib\sub\A.SchLib"),
            r"sub\A.SchLib"
        );
    }

    /// The package folder is resolved through the file system, so a package
    /// path with `.` and `..` segments still shares its root with an absolute
    /// document in that folder, which becomes a bare name.
    #[test]
    fn the_package_folder_is_canonicalised() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("sub")).expect("sub");
        let doc = dir.path().join("Lib.SchLib");
        std::fs::write(&doc, b"x").expect("doc");
        let doc = doc.to_string_lossy();
        let pkg = dir.path().join("sub").join("..").join(".").join("P.LibPkg");
        assert_eq!(relative_to_libpkg(&pkg, &doc), "Lib.SchLib");
        let below = dir.path().join("sub").join("P.LibPkg");
        assert_eq!(relative_to_libpkg(&below, &doc), r"..\Lib.SchLib");
    }

    #[test]
    fn a_package_in_the_drive_root_keeps_its_neighbours() {
        let pkg = Path::new(r"C:\Test.LibPkg");
        assert_eq!(package_folder(pkg), r"C:\");
        assert_eq!(relative_to_libpkg(pkg, r"C:\A.SchLib"), "A.SchLib");
        assert_eq!(relative_to_libpkg(pkg, r"C:\lib\B.PcbLib"), r"lib\B.PcbLib");
        assert_eq!(
            relative_to_libpkg(pkg, r"\\?\C:\lib\B.PcbLib"),
            r"lib\B.PcbLib"
        );
    }

    #[cfg(unix)]
    #[test]
    fn linked_package_folders_keep_document_settings() {
        assert_eq!(
            relative_to_libpkg(Path::new("/P.LibPkg"), "/A.SchLib"),
            "A.SchLib"
        );
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("tree").join("libraries");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let doc = real.join("A.SchLib");
        std::fs::write(&doc, b"sample").unwrap();
        let pkg = link.join("P.LibPkg");
        assert_eq!(relative_to_libpkg(&pkg, &doc.to_string_lossy()), "A.SchLib");
        let new = link.join("Later.PcbLib");
        assert_eq!(
            relative_to_libpkg(&pkg, &new.to_string_lossy()),
            "Later.PcbLib"
        );
        let existing = format!(
            "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath={}\r\nDocumentUniqueId=ABCDEFGH\r\n",
            doc.display()
        );
        let text = update_libpkg(&existing, &pkg, &["A.SchLib".to_string()]);
        assert!(text.contains("DocumentPath=A.SchLib\r\nDocumentUniqueId=ABCDEFGH\r\n"));
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_the_package_folder_match_absolute_documents() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("P.LibPkg");
        let real = dir.path().join("libraries");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("linked")).unwrap();
        std::fs::write(real.join("A.SchLib"), b"sample").unwrap();

        // The second document has yet to be created. Its folder still resolves.
        for name in ["A.SchLib", "Later.PcbLib"] {
            let link = format!(r"linked\{name}");
            let absolute = real.join(name).to_string_lossy().into_owned();
            let existing = format!(
                "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath={link}\r\nDocumentUniqueId=ABCDEFGH\r\n"
            );
            let text = update_libpkg(&existing, &pkg, &[absolute.clone(), link.clone()]);
            assert!(text.contains(&format!(
                "DocumentPath=libraries\\{name}\r\nDocumentUniqueId=ABCDEFGH\r\n"
            )));
            assert!(!text.contains("[Document2]"));
            let linked = update_libpkg(&text, &pkg, &[link.clone(), absolute]);
            assert!(linked.contains(&format!(
                "DocumentPath={link}\r\nDocumentUniqueId=ABCDEFGH\r\n"
            )));
            assert!(!linked.contains("[Document2]"));
        }
    }

    #[test]
    fn build_has_design_and_documents() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        let docs = vec![
            r"C:\lib\TestLib.SchLib".to_string(),
            r"C:\lib\TestLib.PcbLib".to_string(),
        ];
        let text = build_libpkg(pkg, &docs);
        assert_eq!(
            text,
            "[Design]\r\nVersion=1.0\r\n\r\n\
             [Document1]\r\nDocumentPath=TestLib.SchLib\r\n\r\n\
             [Document2]\r\nDocumentPath=TestLib.PcbLib\r\n\r\n",
            "every section, the last included, is followed by one empty line"
        );
        assert!(encode_libpkg(&text).starts_with(b"\xEF\xBB\xBF[Design]\r\n"));
    }

    /// `LIBPKG-FORMAT.md` §6.3: a writer MUST NOT list a document twice, also
    /// when two spellings name the same file.
    #[test]
    fn a_document_is_listed_once() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        let docs = vec![
            r"C:\lib\A.SchLib".to_string(),
            "a.schlib".to_string(),
            "B.PcbLib".to_string(),
            r".\B.PcbLib".to_string(),
        ];
        assert_eq!(package_documents(pkg, &docs), ["A.SchLib", "B.PcbLib"]);
        let text = build_libpkg(pkg, &docs);
        assert!(!text.contains("[Document3]"), "{text}");
    }

    #[test]
    fn updating_a_bomless_package_honours_the_configured_ansi_page() {
        let original = b"[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\n\
                         DocumentPath=\xC8ip.SchLib\r\nDocumentUniqueId=ABCDEFGH\r\nNote=\xC8ip\r\n\r\n";
        let decoded = crate::altium::with_ansi_encoding(encoding_rs::WINDOWS_1250, || {
            decode_libpkg(original).unwrap()
        });
        let updated = update_libpkg(&decoded, Path::new("P.LibPkg"), &["Čip.SchLib".to_string()]);
        assert!(updated
            .contains("DocumentPath=Čip.SchLib\r\nDocumentUniqueId=ABCDEFGH\r\nNote=Čip\r\n"));
        assert_eq!(decode_libpkg(&encode_libpkg(&updated)).unwrap(), updated);
    }

    #[test]
    fn decoding_follows_the_bom_rule() {
        assert_eq!(decode_libpkg(b"\xEF\xBB\xBF[Design]").unwrap(), "[Design]");
        assert_eq!(decode_libpkg("[Ä]".as_bytes()).unwrap(), "[Ä]");
        assert_eq!(decode_libpkg(b"[\xC4]").unwrap(), "[Ä]");
        // With a BOM the bytes must be UTF-8: no lossy reading (§2.2).
        assert!(decode_libpkg(b"\xEF\xBB\xBF[Design]\r\nX=\xC4\r\n").is_err());
        assert!(looks_like_libpkg("\r\n[Design]"));
        assert!(!looks_like_libpkg("PK\x03\x04"));
    }

    /// Re-writing keeps every section and key the new list does not change,
    /// in place; a document listed again keeps its other keys.
    #[test]
    fn update_keeps_what_it_does_not_change() {
        let pkg = Path::new(r"C:\lib\TestLib.LibPkg");
        let existing = "[Design]\nVersion=1.0\nOutputPath=Out\n\n[Preferences]\nX=1\n\n\
                        [Document1]\nDocumentPath=Old.SchLib\nDocumentUniqueId=AAAAAAAA\n\n\
                        [Document2]\nDocumentPath=Keep.PcbLib\nDocumentUniqueId=BBBBBBBB\nOdd=1\n\n\
                        [document3]\nDocumentPath=lower.SchLib\n\n\
                        [Generic_EDE]\nOutputDir=X\n";
        let text = update_libpkg(
            existing,
            pkg,
            &["New.SchLib".to_string(), r"C:\lib\keep.pcblib".to_string()],
        );
        assert_eq!(
            text,
            "[Design]\r\nVersion=1.0\r\nOutputPath=Out\r\n\r\n\
             [Preferences]\r\nX=1\r\n\r\n\
             [Document1]\r\nDocumentPath=New.SchLib\r\n\r\n\
             [Document2]\r\nDocumentPath=keep.pcblib\r\nDocumentUniqueId=BBBBBBBB\r\nOdd=1\r\n\r\n\
             [document3]\r\nDocumentPath=lower.SchLib\r\n\r\n\
             [Generic_EDE]\r\nOutputDir=X\r\n\r\n"
        );
    }

    /// An old document path in another spelling of the same package-relative
    /// path (`.\`, a `..` that cancels, the absolute path, other letter case)
    /// is the same document: its other keys stay (review of PR 662).
    #[test]
    fn update_matches_old_paths_in_package_relative_form() {
        let pkg = Path::new(r"C:\lib\P.LibPkg");
        for old in [
            "A.SchLib",
            r".\A.SchLib",
            r"sub\..\A.SchLib",
            r"C:\lib\A.SchLib",
            "C:/lib/a.schlib",
        ] {
            let existing = format!(
                "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath={old}\r\n\
                 DocumentUniqueId=ABCDEFGH\r\nAnnotationEnabled=1\r\nCustomKey=7\r\n"
            );
            let text = update_libpkg(&existing, pkg, &["A.SchLib".to_string()]);
            assert_eq!(
                text,
                "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath=A.SchLib\r\n\
                 DocumentUniqueId=ABCDEFGH\r\nAnnotationEnabled=1\r\nCustomKey=7\r\n\r\n",
                "old path {old}"
            );
        }
    }

    /// Without document sections the list follows `[Design]`; without
    /// `[Design]` one is added first.
    #[test]
    fn update_places_a_new_list() {
        let pkg = Path::new(r"C:\lib\P.LibPkg");
        let docs = ["A.SchLib".to_string()];
        assert_eq!(
            update_libpkg(
                "[Design]\r\nVersion=1.0\r\n\r\n[Other]\r\nK=V\r\n",
                pkg,
                &docs
            ),
            "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath=A.SchLib\r\n\r\n\
             [Other]\r\nK=V\r\n\r\n"
        );
        assert_eq!(
            update_libpkg("[Other]\r\nK=V\r\n", pkg, &docs),
            "[Design]\r\nVersion=1.0\r\n\r\n[Document1]\r\nDocumentPath=A.SchLib\r\n\r\n\
             [Other]\r\nK=V\r\n\r\n"
        );
    }
}
