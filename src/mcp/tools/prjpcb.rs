//! `write_prjpcb` and `read_prjpcb`: PCB projects (issue #648, phase 3).
//!
//! `write_prjpcb` lists schematic sheets (and any other documents) in a new
//! `.PrjPcb`; `read_prjpcb` reads one, lays out its sheet hierarchy and
//! joins the nets of all its sheets ([`crate::altium::schdoc::project`]).

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::schdoc_read::describe;
use crate::altium::libpkg::relative_to_libpkg;
use crate::altium::schdoc::netlist;
use crate::altium::schdoc::project::{self, ProjectFile, Sheet};
use crate::altium::schdoc::read::SheetRecords;
use crate::mcp::server::{McpServer, ToolCallResult};

/// The options `write_prjpcb` takes, with their `.PrjPcb` keys.
pub const PROJECT_OPTIONS: &[(&str, &str)] = &[
    ("allow_port_net_names", "AllowPortNetNames"),
    ("allow_sheet_entry_net_names", "AllowSheetEntryNetNames"),
    (
        "power_port_names_take_priority",
        "PowerPortNamesTakePriority",
    ),
];

fn is_prjpcb(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("PrjPcb"))
}

/// A document of a project, as a path on disk.
fn resolve(project: &Path, document: &str) -> PathBuf {
    let document = document.replace('\\', "/");
    let path = Path::new(&document);
    if path.is_absolute() || document.chars().nth(1) == Some(':') {
        return path.to_path_buf();
    }
    project.parent().unwrap_or_else(|| Path::new("")).join(path)
}

impl McpServer {
    /// Writes a new `.PrjPcb`.
    pub(crate) fn call_write_prjpcb(&self, arguments: &Value) -> ToolCallResult {
        let Some(filepath) = arguments.get("filepath").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: filepath");
        };
        if let Err(e) = self.validate_path(filepath) {
            return ToolCallResult::error(e);
        }
        if !is_prjpcb(filepath) {
            return ToolCallResult::error("write_prjpcb only writes .PrjPcb files");
        }
        let Some(documents) = arguments.get("documents").and_then(Value::as_array) else {
            return ToolCallResult::error("Missing required parameter: documents");
        };
        let Some(documents) = documents
            .iter()
            .map(|d| d.as_str().filter(|s| !s.is_empty()).map(str::to_string))
            .collect::<Option<Vec<String>>>()
        else {
            return ToolCallResult::error("documents must be a list of paths");
        };
        if documents.is_empty() {
            return ToolCallResult::error("documents must list at least one document");
        }
        let overwrite = arguments
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !overwrite && Path::new(filepath).exists() {
            return ToolCallResult::error(format!(
                "{filepath} already exists. Pass \"overwrite\": true to replace it \
                 (a timestamped .bak of the old file is kept)."
            ));
        }
        let mut options = Vec::new();
        if let Some(given) = arguments.get("options") {
            let Some(object) = given.as_object() else {
                return ToolCallResult::error("options must be an object");
            };
            for (key, value) in object {
                let Some((_, ini)) = PROJECT_OPTIONS.iter().find(|(k, _)| k == key) else {
                    let names: Vec<&str> = PROJECT_OPTIONS.iter().map(|o| o.0).collect();
                    return ToolCallResult::error(format!(
                        "Unknown option '{key}'. Accepted options are: {names:?}"
                    ));
                };
                let Some(on) = value.as_bool() else {
                    return ToolCallResult::error(format!("option '{key}' must be true or false"));
                };
                options.push((*ini, if on { "1" } else { "0" }));
            }
        }

        let path = Path::new(filepath);
        let relative: Vec<String> = documents
            .iter()
            .map(|d| relative_to_libpkg(path, d))
            .collect();
        let mut warnings = Vec::new();
        for (given, rel) in documents.iter().zip(&relative) {
            if !resolve(path, rel).exists() {
                warnings.push(format!("{given} does not exist (yet)"));
            }
        }
        let text = project::build_prjpcb(&relative, &options);
        let backup = match Self::create_backup(filepath) {
            Ok(backup) => backup,
            Err(e) => return ToolCallResult::error(e),
        };
        if let Err(e) = std::fs::write(path, text) {
            return ToolCallResult::error(format!("Failed to write {filepath}: {e}"));
        }
        let mut result = json!({
            "status": "success",
            "filepath": filepath,
            "documents": relative,
            "warnings": warnings,
        });
        if let Some(backup) = backup {
            result["backup"] = json!(backup);
        }
        ToolCallResult::text(serde_json::to_string_pretty(&result).unwrap_or_default())
    }

    /// Reads a `.PrjPcb` with the nets of all its sheets.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn call_read_prjpcb(&self, arguments: &Value) -> ToolCallResult {
        let Some(filepath) = arguments.get("filepath").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: filepath");
        };
        if let Err(e) = self.validate_path(filepath) {
            return ToolCallResult::error(e);
        }
        if !is_prjpcb(filepath) {
            return ToolCallResult::error("read_prjpcb only reads .PrjPcb files");
        }
        let text = match std::fs::read(filepath) {
            Ok(bytes) => crate::altium::decode_windows1252(&bytes),
            Err(e) => return ToolCallResult::error(format!("Failed to read {filepath}: {e}")),
        };
        let project_file = ProjectFile::parse(&text);
        let options = project_file.options();
        let path = Path::new(filepath);

        let mut documents = Vec::new();
        let mut sheets = Vec::new();
        let mut warnings = Vec::new();
        let mut unconnected = Vec::new();
        for document in &project_file.documents {
            let on_disk = resolve(path, document);
            let schdoc = project::is_schdoc(document);
            let mut entry = Map::new();
            entry.insert("path".into(), json!(document));
            let exists = on_disk.exists();
            entry.insert("exists".into(), json!(exists));
            entry.insert("schematic".into(), json!(schdoc));
            documents.push(Value::Object(entry));
            if !schdoc {
                continue;
            }
            if !exists {
                warnings.push(format!("{document}: the file does not exist"));
                continue;
            }
            let on_disk = on_disk.to_string_lossy().into_owned();
            if let Err(e) = self.validate_path(&on_disk) {
                warnings.push(format!("{document}: {e}"));
                continue;
            }
            let records = match SheetRecords::open(&on_disk) {
                Ok(records) => records,
                Err(e) => {
                    warnings.push(format!("{document}: cannot read it: {e}"));
                    continue;
                }
            };
            let (described, input) = describe(&records, false);
            let nets = netlist::compute(&input);
            // One-pin nets are judged again over the whole project.
            for w in nets
                .warnings
                .iter()
                .filter(|w| !w.contains(" has only one pin ("))
            {
                warnings.push(format!("{document}: {w}"));
            }
            for pin in &nets.unconnected_pins {
                unconnected.push(format!("{document}: {pin}"));
            }
            let symbols = described
                .get("sheet_symbols")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|s| {
                    (
                        s["designator"].as_str().unwrap_or_default().to_string(),
                        s["file_name"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect();
            sheets.push(Sheet {
                document: document.clone(),
                nets,
                symbols,
            });
        }

        let compiled = project::compile(&sheets, options);
        warnings.extend(compiled.warnings.iter().cloned());
        let hierarchy: Vec<Value> = compiled
            .instances
            .iter()
            .map(|i| {
                json!({
                    "path": i.path,
                    "document": sheets[i.sheet].document,
                    "children": i.children.iter().map(|(d, _)| d).collect::<Vec<_>>(),
                })
            })
            .collect();
        let result = json!({
            "status": "success",
            "filepath": filepath,
            "documents": documents,
            "options": {
                "allow_port_net_names": options.port_names,
                "allow_sheet_entry_net_names": options.sheet_entry_names,
                "power_port_names_take_priority": options.power_port_priority,
            },
            "mode": compiled.mode,
            "hierarchy": hierarchy,
            "nets": compiled.nets.iter().map(|n| json!({
                "name": n.name, "names": n.names, "pins": n.pins, "sheets": n.sheets
            })).collect::<Vec<_>>(),
            "unconnected_pins": unconnected,
            "warnings": warnings,
        });
        ToolCallResult::text(serde_json::to_string_pretty(&result).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests;
