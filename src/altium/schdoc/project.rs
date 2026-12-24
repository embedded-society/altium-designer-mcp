//! PCB projects (`.PrjPcb`): the project file, and the nets of all its
//! sheets together (`SCHDOC-FORMAT` §8.4, §8.5, §8.6).
//!
//! A `.PrjPcb` is an INI file: a `[Design]` section with the project
//! options and one `[DocumentN]` section per document, `DocumentPath=`
//! relative to the project file. Altium fills in every other setting the
//! first time it opens the project.
//!
//! Joining sheets follows Altium's default net-identifier scope
//! (Automatic):
//!
//! - A project whose sheets have no sheet symbols is flat: ports, off-sheet
//!   connectors and power ports join same-named nets across all sheets;
//!   net labels stay on their sheet (§8.4).
//! - A project with sheet symbols is hierarchical: each sheet symbol is an
//!   instance of its child sheet, and each sheet entry joins the port of the
//!   same name on that instance (§8.5). A sheet used by two symbols is two
//!   instances, with nets of their own. Power ports stay global; ports do
//!   not join across sheets by name; net labels stay on their sheet.
//!   Off-sheet connectors are not joined here (their scope in a
//!   hierarchical design is not settled): a warning says so.
//! - An entry and port named as a bus range (`D[0..3]`) also join the
//!   member nets `D0` … `D3` on both sides (§8.6).
//! - Names are compared without regard to case.
//!
//! Net names follow the project options (§8.4): a net label, else an
//! off-sheet connector, else a power port, else a sheet entry (unless
//! `AllowSheetEntryNetNames=0`), else a port (only with
//! `AllowPortNetNames=1`), else `Net<designator>_<pin>` of the lowest pin.
//! `PowerPortNamesTakePriority=1` puts power ports first. Where labels
//! name both sides of an entry and its port, the deeper sheet's label wins.
//!
//! Not modelled: the Global, Flat, Hierarchical and Strict Hierarchical
//! scope settings, harness contents, channel designators of repeated
//! sheets (their pins are reported with the instance path), and
//! documents other than schematic sheets.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use super::netlist::{name_key, natural_key, Netlist};

/// A `.PrjPcb` as read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectFile {
    /// The `[Design]` keys, in file order.
    pub design: Vec<(String, String)>,
    /// Each document's `DocumentPath`, in project order.
    pub documents: Vec<String>,
}

impl ProjectFile {
    /// Parses the text of a `.PrjPcb`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        let mut section = String::new();
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.to_string();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if section.eq_ignore_ascii_case("Design") {
                out.design.push((key.to_string(), value.to_string()));
            } else if section.len() > 8
                && section[..8].eq_ignore_ascii_case("Document")
                && section[8..].chars().all(|c| c.is_ascii_digit())
                && key.eq_ignore_ascii_case("DocumentPath")
            {
                out.documents.push(value.to_string());
            }
        }
        out
    }

    /// A `[Design]` value, compared without regard to case.
    #[must_use]
    pub fn option(&self, key: &str) -> Option<&str> {
        self.design
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// The net-naming options.
    #[must_use]
    pub fn options(&self) -> Options {
        let on = |key: &str| self.option(key).map(|v| v.trim() == "1");
        Options {
            port_names: on("AllowPortNetNames").unwrap_or(false),
            sheet_entry_names: on("AllowSheetEntryNetNames").unwrap_or(true),
            power_port_priority: on("PowerPortNamesTakePriority").unwrap_or(false),
        }
    }
}

/// The project options that name nets (§8.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// `AllowPortNetNames`: a port alone names its net.
    pub port_names: bool,
    /// `AllowSheetEntryNetNames`: a sheet entry names a net without pins
    /// (default on); a net with pins takes its pin's name either way.
    pub sheet_entry_names: bool,
    /// `PowerPortNamesTakePriority`: power ports name nets before labels.
    pub power_port_priority: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            port_names: false,
            sheet_entry_names: true,
            power_port_priority: false,
        }
    }
}

/// The text of a new `.PrjPcb` listing `documents` (already relative to
/// the project), with `options` added to `[Design]`.
#[must_use]
pub fn build_prjpcb(documents: &[String], options: &[(&str, &str)]) -> String {
    let mut out = String::from(
        "[Design]\r\nVersion=1.0\r\nHierarchyMode=0\r\nChannelRoomNamingStyle=0\r\n\
         OutputPath=Project Outputs\r\nLogFolderPath=Project Logs\r\n",
    );
    for (key, value) in options {
        let _ = write!(out, "{key}={value}\r\n");
    }
    for (i, document) in documents.iter().enumerate() {
        let _ = write!(
            out,
            "\r\n[Document{}]\r\nDocumentPath={document}\r\nAnnotationEnabled=1\r\n\
             AnnotateStartValue=1\r\nAnnotationIndexControlEnabled=0\r\nAnnotateSuffix=\r\n\
             AnnotateScope=All\r\nAnnotateOrder=-1\r\nDoLibraryUpdate=1\r\nDoDatabaseUpdate=1\r\n\
             ClassGenCCAutoEnabled=1\r\nClassGenCCAutoRoomEnabled=1\r\nClassGenNCAutoScope=None\r\n\
             DItemRevisionGUID=\r\nGenerateClassCluster=0\r\n",
            i + 1
        );
    }
    out
}

/// One schematic sheet of a project, as its nets.
#[derive(Debug, Clone)]
pub struct Sheet {
    /// The document as the project lists it.
    pub document: String,
    /// Its nets on its own.
    pub nets: Netlist,
    /// Its sheet symbols: `(designator, child file name)`.
    pub symbols: Vec<(String, String)>,
}

/// One use of a sheet in the design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// Its path: the sheet's file name for a top sheet, then each sheet
    /// symbol's designator, joined by `/`.
    pub path: String,
    /// The sheet, by position in the list given to [`compile`].
    pub sheet: usize,
    /// How deep it lies (top sheets 0).
    pub depth: usize,
    /// Its instances below it, by sheet symbol designator.
    pub children: Vec<(String, usize)>,
}

/// One net of the whole design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectNet {
    /// Its name.
    pub name: String,
    /// Every name given to it (labels, power ports, off-sheet connectors),
    /// sorted; more than one is a conflict.
    pub names: Vec<String>,
    /// Its pins, natural order. A pin of a sheet used more than once is
    /// given as `instance path/designator.pin`.
    pub pins: Vec<String>,
    /// The instances it reaches, sorted.
    pub sheets: Vec<String>,
}

/// The nets of a project.
#[derive(Debug, Clone, Default)]
pub struct ProjectNetlist {
    /// `flat` or `hierarchical`.
    pub mode: &'static str,
    /// The sheet instances, top sheets first.
    pub instances: Vec<Instance>,
    /// The nets with at least one pin, by name.
    pub nets: Vec<ProjectNet>,
    /// Findings: entries with no port, missing child sheets, conflicts.
    pub warnings: Vec<String>,
}

/// A bus range name `PREFIX[a..b]`: the prefix and the member indices.
#[must_use]
pub fn bus_members(name: &str) -> Option<(String, Vec<u32>)> {
    let open = name.find('[')?;
    let inner = name[open + 1..].strip_suffix(']')?;
    let (a, b) = inner.split_once("..")?;
    let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    let range: Vec<u32> = if a <= b {
        (a..=b).collect()
    } else {
        (b..=a).rev().collect()
    };
    if range.len() > 4096 {
        return None;
    }
    Some((name[..open].to_string(), range))
}

/// The file-name part of a path.
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The parts of one joined net while it is collected.
#[derive(Default)]
struct Group {
    pins: Vec<String>,
    sheets: BTreeSet<String>,
    /// Names that could name it: (rank, minus depth, order, name).
    candidates: Vec<(u8, isize, usize, String)>,
    names: Vec<String>,
    /// Pins that were the only pin of their net on their sheet.
    lone: Vec<String>,
}

struct Sets(Vec<usize>);

impl Sets {
    fn find(&mut self, i: usize) -> usize {
        let mut root = i;
        while self.0[root] != root {
            root = self.0[root];
        }
        let mut i = i;
        while self.0[i] != root {
            let next = self.0[i];
            self.0[i] = root;
            i = next;
        }
        root
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[b] = a;
        }
    }
}

/// Lays out the sheet instances.
fn instances(sheets: &[Sheet], warnings: &mut Vec<String>) -> (bool, Vec<Instance>) {
    let by_file: BTreeMap<String, usize> = sheets
        .iter()
        .enumerate()
        .map(|(i, s)| (file_name(&s.document).to_lowercase(), i))
        .collect();
    let hierarchical = sheets.iter().any(|s| !s.symbols.is_empty());
    if !hierarchical {
        let list = sheets
            .iter()
            .enumerate()
            .map(|(i, s)| Instance {
                path: file_name(&s.document).to_string(),
                sheet: i,
                depth: 0,
                children: Vec::new(),
            })
            .collect();
        return (false, list);
    }
    let mut referenced = BTreeSet::new();
    for sheet in sheets {
        for (designator, child) in &sheet.symbols {
            match by_file.get(&file_name(child).to_lowercase()) {
                Some(&i) => {
                    referenced.insert(i);
                }
                None => warnings.push(format!(
                    "Sheet symbol {designator} on {} names {child}, which is not a sheet of the \
                     project",
                    sheet.document
                )),
            }
        }
    }
    let mut list: Vec<Instance> = Vec::new();
    let mut stack: Vec<(usize, Vec<usize>)> = Vec::new();
    for (i, sheet) in sheets.iter().enumerate() {
        if referenced.contains(&i) {
            continue;
        }
        list.push(Instance {
            path: file_name(&sheet.document).to_string(),
            sheet: i,
            depth: 0,
            children: Vec::new(),
        });
        stack.push((list.len() - 1, vec![i]));
    }
    if list.is_empty() {
        warnings.push("Every sheet is the child of another: the hierarchy has no top sheet".into());
    }
    while let Some((at, ancestors)) = stack.pop() {
        let sheet = list[at].sheet;
        for (designator, child) in &sheets[sheet].symbols {
            let Some(&c) = by_file.get(&file_name(child).to_lowercase()) else {
                continue;
            };
            if ancestors.contains(&c) {
                warnings.push(format!(
                    "Sheet symbol {designator} on {} makes a loop in the hierarchy ({child})",
                    sheets[sheet].document
                ));
                continue;
            }
            list.push(Instance {
                path: format!("{}/{designator}", list[at].path),
                sheet: c,
                depth: list[at].depth + 1,
                children: Vec::new(),
            });
            let new = list.len() - 1;
            list[at].children.push((designator.clone(), new));
            let mut chain = ancestors.clone();
            chain.push(c);
            stack.push((new, chain));
        }
    }
    (true, list)
}

/// Joins the sheets of a project into one netlist.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn compile(sheets: &[Sheet], options: Options) -> ProjectNetlist {
    let mut warnings = Vec::new();
    let (hierarchical, instances) = instances(sheets, &mut warnings);

    // Nodes: every net of every instance.
    let mut base = Vec::with_capacity(instances.len());
    let mut total = 0;
    for instance in &instances {
        base.push(total);
        total += sheets[instance.sheet].nets.nets.len();
    }
    let mut sets = Sets((0..total).collect());
    let nets_of = |i: usize| &sheets[instances[i].sheet].nets.nets;

    // Names that join across the whole design.
    let mut global: BTreeMap<(u8, String), usize> = BTreeMap::new();
    for (i, _) in instances.iter().enumerate() {
        for (n, net) in nets_of(i).iter().enumerate() {
            let node = base[i] + n;
            let mut keys: Vec<(u8, String)> =
                net.power_ports.iter().map(|p| (0, name_key(p))).collect();
            if !hierarchical {
                keys.extend(net.ports.iter().map(|p| (1, name_key(p))));
                keys.extend(net.off_sheet.iter().map(|p| (2, name_key(p))));
            }
            for key in keys {
                match global.get(&key) {
                    Some(&first) => sets.join(first, node),
                    None => {
                        global.insert(key, node);
                    }
                }
            }
        }
    }

    if hierarchical {
        let mut off_sheet = false;
        for (i, instance) in instances.iter().enumerate() {
            let children: BTreeMap<String, usize> = instance
                .children
                .iter()
                .map(|(d, c)| (name_key(d), *c))
                .collect();
            let mut joined_ports: BTreeSet<(usize, String)> = BTreeSet::new();
            for (n, net) in nets_of(i).iter().enumerate() {
                off_sheet |= !net.off_sheet.is_empty();
                for (symbol, entry) in &net.entries {
                    let Some(&child) = children.get(&name_key(symbol)) else {
                        continue;
                    };
                    let key = name_key(entry);
                    let ports: Vec<usize> = nets_of(child)
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.ports.iter().any(|p| name_key(p) == key))
                        .map(|(m, _)| m)
                        .collect();
                    if ports.is_empty() {
                        warnings.push(format!(
                            "Sheet entry {symbol}.{entry} on {} has no port {entry} in {}",
                            instance.path, sheets[instances[child].sheet].document
                        ));
                    }
                    for m in ports {
                        sets.join(base[i] + n, base[child] + m);
                    }
                    joined_ports.insert((child, key.clone()));
                    // A bus range carries its members too, where both the
                    // entry and the port sit on a bus.
                    let bused = sheets[instance.sheet]
                        .nets
                        .bused_entries
                        .iter()
                        .any(|(s, e)| s == symbol && e == entry)
                        && sheets[instances[child].sheet]
                            .nets
                            .bused_ports
                            .iter()
                            .any(|p| name_key(p) == key);
                    if let (true, Some((prefix, members))) = (bused, bus_members(entry)) {
                        for member in members {
                            let key = name_key(&format!("{prefix}{member}"));
                            let labelled = |list: &[super::netlist::Net]| -> Vec<usize> {
                                list.iter()
                                    .enumerate()
                                    .filter(|(_, c)| c.labels.iter().any(|l| name_key(l) == key))
                                    .map(|(m, _)| m)
                                    .collect()
                            };
                            let above = labelled(nets_of(i));
                            let below = labelled(nets_of(child));
                            for a in &above {
                                for b in &below {
                                    sets.join(base[i] + a, base[child] + b);
                                }
                            }
                        }
                    }
                }
            }
            // Ports of a child that no entry reaches.
            for (designator, child) in &instance.children {
                for net in nets_of(*child) {
                    for port in &net.ports {
                        if !joined_ports.contains(&(*child, name_key(port))) {
                            warnings.push(format!(
                                "Port {port} of {} has no sheet entry on symbol {designator} in {}",
                                instances[*child].path, instance.path
                            ));
                        }
                    }
                }
            }
        }
        if off_sheet {
            warnings.push(
                "Off-sheet connectors are not joined across the sheets of a hierarchical design \
                 by this check"
                    .to_string(),
            );
        }
    }

    // Pins of a sheet used more than once carry their instance path.
    let mut uses: BTreeMap<usize, usize> = BTreeMap::new();
    for instance in &instances {
        *uses.entry(instance.sheet).or_default() += 1;
    }

    // Collect.
    let mut groups: BTreeMap<usize, Group> = BTreeMap::new();
    let mut order = 0;
    let mut pin_owner: BTreeMap<String, String> = BTreeMap::new();
    for (i, instance) in instances.iter().enumerate() {
        let repeated = uses[&instance.sheet] > 1;
        for (n, net) in nets_of(i).iter().enumerate() {
            let root = sets.find(base[i] + n);
            let g = groups.entry(root).or_default();
            g.sheets.insert(instance.path.clone());
            let lone_pins = &sheets[instance.sheet].nets.lone_pins;
            for pin in &net.pins {
                let lone = lone_pins.contains(pin);
                let pin = if repeated {
                    format!("{}/{pin}", instance.path)
                } else {
                    pin.clone()
                };
                if lone {
                    g.lone.push(pin.clone());
                }
                if let Some(other) = pin_owner.insert(pin.clone(), instance.path.clone()) {
                    if other != instance.path {
                        warnings.push(format!(
                            "Pin {pin} is on {other} and on {}: the designator is used twice",
                            instance.path
                        ));
                    }
                }
                g.pins.push(pin);
            }
            let depth = -isize::try_from(instance.depth).unwrap_or(0);
            let power_rank = if options.power_port_priority { 0 } else { 3 };
            let mut add = |rank: u8, list: &[String], g: &mut Group| {
                for name in list {
                    g.candidates.push((rank, depth, order, name.clone()));
                    order += 1;
                }
            };
            add(1, &net.labels, g);
            add(2, &net.off_sheet, g);
            add(power_rank, &net.power_ports, g);
            if options.port_names {
                add(4, &net.ports, g);
            }
            // A sheet entry names only a net without pins (see below).
            if options.sheet_entry_names {
                let entries: Vec<String> = net.entries.iter().map(|e| e.1.clone()).collect();
                add(9, &entries, g);
            }
            g.names.extend(net.labels.iter().cloned());
            g.names.extend(net.power_ports.iter().cloned());
            g.names.extend(net.off_sheet.iter().cloned());
        }
    }

    let mut nets = Vec::new();
    for (_, mut g) in groups {
        if g.pins.is_empty() {
            continue;
        }
        g.pins.sort_by_cached_key(|p| natural_key(p));
        g.pins.dedup();
        g.names.sort();
        g.names.dedup_by(|a, b| name_key(a) == name_key(b));
        g.candidates.sort();
        // Pins name a net after the lowest designator, whatever the sheet
        // path; they beat a sheet entry.
        let lowest = g
            .pins
            .iter()
            .map(|p| p.rsplit('/').next().unwrap_or(p))
            .min_by_key(|p| natural_key(p))
            .map(|p| format!("Net{}", p.replacen('.', "_", 1)));
        let name = match (g.candidates.first(), lowest) {
            (Some(c), Some(pin)) if c.0 >= 9 => pin,
            (Some(c), _) => c.3.clone(),
            (None, pin) => pin.unwrap_or_default(),
        };
        if g.names.len() > 1 {
            warnings.push(format!(
                "One net has several names: {} (Altium will report it)",
                g.names.join(", ")
            ));
        }
        if let [pin] = g.pins.as_slice() {
            if g.lone.contains(pin) {
                warnings.push(format!(
                    "Net {name} has only one pin ({pin}); Altium's compile reports it"
                ));
            }
        }
        nets.push(ProjectNet {
            name,
            names: g.names,
            pins: g.pins,
            sheets: g.sheets.into_iter().collect(),
        });
    }
    nets.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.pins.cmp(&b.pins)));
    warnings.dedup();
    ProjectNetlist {
        mode: if hierarchical { "hierarchical" } else { "flat" },
        instances,
        nets,
        warnings,
    }
}

/// Whether `path` names a schematic sheet.
#[must_use]
pub fn is_schdoc(path: &str) -> bool {
    Path::new(file_name(path))
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("SchDoc"))
}

#[cfg(test)]
mod tests;
