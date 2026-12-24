//! Connectivity of a sheet, worked out from its geometry.
//!
//! Altium connects objects only where their electrical points meet exactly,
//! so the nets of a sheet follow from the coordinates alone:
//!
//! - A wire is one conductor through all its vertices.
//! - A pin connects at its electrical end (tip); a power port, net label or
//!   junction at its location; a port at either end.
//! - Any of these connects to a wire at one of the wire's vertices or
//!   anywhere along one of its segments, and a junction joins every wire
//!   passing through it. Where a pin, power port, port or wire end meets
//!   the inside of a segment, Altium places a junction itself and its
//!   compile warns of it; so does this. Wires that merely cross do not
//!   connect, without a junction.
//! - Points that coincide connect: two pin tips, a pin tip and a power port.
//! - Power ports join by net name across the sheet, net labels, off-sheet
//!   connectors and ports by their text on the sheet. Names are compared
//!   without regard to case, as Altium compares net names.
//! - A sheet entry connects at its hot spot on the sheet symbol's edge
//!   (`SCHDOC-FORMAT` §8.1); entries do not join each other by name on the
//!   sheet, only through the child sheet.
//! - A net takes its name from a net label, else an off-sheet connector,
//!   else a power port, else Altium's generated form from its lowest pin;
//!   a sheet entry names only a net without pins. This follows Altium's
//!   default project options: "Power Port Names Take
//!   Priority" and "Allow Ports to Name Nets" are off, "Allow Sheet Entries
//!   to Name Nets" is on.
//! - Buses and bus entries carry no net of their own: a bus's members join
//!   by their net labels. A wire that ends on a bus entry is not dangling,
//!   and a net label on a bus names the bus, not a net.
//! - Pins whose tips meet are warned about: they join with no wire, which
//!   usually means overlapping parts.
//! - A net with one pin is warned about, as Altium's compile reports it,
//!   unless a No-ERC marker sits on that pin.
//!
//! This is the agent's check before Altium sees the sheet, not a
//! replacement for Altium's compile and ERC. Within one sheet it does not
//! know hidden-pin net names or harness contents; [`super::project`] joins
//! the sheets of a project.

use std::collections::BTreeMap;

use super::record::{to_units, Raw};

/// A point in raw units.
pub type Point = (Raw, Raw);

/// What the sheet holds, electrically.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// Pins: `(reference "U1.3", pin name, tip)`.
    pub pins: Vec<(String, String, Point)>,
    /// Wires, each its vertices.
    pub wires: Vec<Vec<Point>>,
    /// Net labels: `(text, location)`.
    pub net_labels: Vec<(String, Point)>,
    /// Power ports: `(net, location)`.
    pub power_ports: Vec<(String, Point)>,
    /// Ports: `(name, both ends)`.
    pub ports: Vec<(String, [Point; 2])>,
    /// Junctions.
    pub junctions: Vec<Point>,
    /// No-ERC markers.
    pub no_erc: Vec<Point>,
    /// Off-sheet connectors: `(net, location)`.
    pub off_sheet: Vec<(String, Point)>,
    /// Sheet entries: `(sheet symbol designator, entry name, hot spot)`.
    pub sheet_entries: Vec<(String, String, Point)>,
    /// Buses, each its vertices.
    pub buses: Vec<Vec<Point>>,
    /// Bus entries, both ends.
    pub bus_entries: Vec<[Point; 2]>,
    /// Harness connector entries' hot spots: a wire that ends on one is
    /// not dangling.
    pub harness_entries: Vec<Point>,
}

/// One net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net {
    /// The net's name: a net label's, else a power port's, else Altium's
    /// generated form (`NetU1_3`, from the lowest pin).
    pub name: String,
    /// Every name given to the net by power ports and net labels, sorted;
    /// more than one is a conflict.
    pub names: Vec<String>,
    /// The ports on the net, sorted. They join it to same-named ports but
    /// do not name it.
    pub ports: Vec<String>,
    /// The sheet entries on the net, as `symbol.entry`, sorted.
    pub sheet_entries: Vec<String>,
    /// The net labels on the net, in sheet order.
    pub labels: Vec<String>,
    /// The power ports' net names, in sheet order.
    pub power_ports: Vec<String>,
    /// The off-sheet connectors' net names, in sheet order.
    pub off_sheet: Vec<String>,
    /// The sheet entries as `(sheet symbol designator, entry name)`, in
    /// sheet order.
    pub entries: Vec<(String, String)>,
    /// Its pins, as `designator.pin`, sorted.
    pub pins: Vec<String>,
}

/// The nets of a sheet and what looks wrong.
#[derive(Debug, Clone, Default)]
pub struct Netlist {
    /// Nets with at least one pin or a name, by name.
    pub nets: Vec<Net>,
    /// Pins connected to nothing (no wire, name or other pin, no No-ERC).
    pub unconnected_pins: Vec<String>,
    /// Findings: dangling wire ends, floating labels, conflicts.
    pub warnings: Vec<String>,
    /// Net labels on buses (e.g. `D[0..7]`), sorted and without repeats.
    pub bus_labels: Vec<String>,
    /// Sheet entries that sit on a bus, as `(symbol, entry)`, sorted.
    pub bused_entries: Vec<(String, String)>,
    /// Ports that sit on a bus, sorted.
    pub bused_ports: Vec<String>,
    /// Pins warned about as the only pin of their net (no No-ERC marker).
    pub lone_pins: Vec<String>,
}

/// The upper-case form a net name is compared in.
#[must_use]
pub fn name_key(name: &str) -> String {
    name.to_uppercase()
}

fn fmt(p: Point) -> String {
    format!("({}, {})", to_units(p.0), to_units(p.1))
}

const fn cross(a: Point, b: Point, p: Point) -> i128 {
    (b.0 - a.0) as i128 * (p.1 - a.1) as i128 - (b.1 - a.1) as i128 * (p.0 - a.0) as i128
}

/// Whether `p` lies on the segment `a`–`b` (ends included).
fn on_segment(p: Point, a: Point, b: Point) -> bool {
    cross(a, b, p) == 0
        && p.0 >= a.0.min(b.0)
        && p.0 <= a.0.max(b.0)
        && p.1 >= a.1.min(b.1)
        && p.1 <= a.1.max(b.1)
}

/// Whether `p` lies on wire `w`: at a vertex, or inside a segment.
fn on_wire(p: Point, w: &[Point]) -> (bool, bool) {
    let vertex = w.contains(&p);
    let along = vertex || w.windows(2).any(|s| on_segment(p, s[0], s[1]));
    (vertex, along)
}

/// A sort key that orders the numbers inside a name by value, so that
/// `R1.2` comes before `R1.10` and `R2` before `R10`.
pub(crate) fn natural_key(name: &str) -> Vec<(u8, u128, String)> {
    let mut key = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(&c) = chars.peek() {
        let digit = c.is_ascii_digit();
        let mut run = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() != digit {
                break;
            }
            run.push(c);
            chars.next();
        }
        if digit {
            key.push((0, run.parse().unwrap_or(u128::MAX), run));
        } else {
            key.push((1, 0, run));
        }
    }
    key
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pin,
    Label,
    Power,
    Port,
    Junction,
    OffSheet,
    Entry,
}

/// The points of one connected group, by kind.
#[derive(Default)]
struct Collected {
    power: Vec<String>,
    labels: Vec<String>,
    ports: Vec<String>,
    pins: Vec<String>,
    off_sheet: Vec<String>,
    entries: Vec<String>,
    entry_names: Vec<String>,
    entry_refs: Vec<(String, String)>,
}

/// Works out the nets of `input`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn compute(input: &Input) -> Netlist {
    // Nodes: wires first, then the point objects.
    let wires = input.wires.len();
    let mut points: Vec<(Kind, usize, Point)> = Vec::new();
    for (i, (_, _, tip)) in input.pins.iter().enumerate() {
        points.push((Kind::Pin, i, *tip));
    }
    for (i, (_, at)) in input.net_labels.iter().enumerate() {
        points.push((Kind::Label, i, *at));
    }
    for (i, (_, at)) in input.power_ports.iter().enumerate() {
        points.push((Kind::Power, i, *at));
    }
    for (i, (_, ends)) in input.ports.iter().enumerate() {
        for end in ends {
            points.push((Kind::Port, i, *end));
        }
    }
    for (i, at) in input.junctions.iter().enumerate() {
        points.push((Kind::Junction, i, *at));
    }
    for (i, (_, at)) in input.off_sheet.iter().enumerate() {
        points.push((Kind::OffSheet, i, *at));
    }
    for (i, (_, _, at)) in input.sheet_entries.iter().enumerate() {
        points.push((Kind::Entry, i, *at));
    }
    let mut sets = Sets((0..wires + points.len()).collect());
    let mut warnings = Vec::new();
    // A port's two ends are one object.
    let mut port_node: BTreeMap<usize, usize> = BTreeMap::new();
    for (n, (kind, i, _)) in points.iter().enumerate() {
        if *kind == Kind::Port {
            if let Some(&first) = port_node.get(i) {
                sets.join(first, wires + n);
            } else {
                port_node.insert(*i, wires + n);
            }
        }
    }

    // Pins whose tips meet with no wire: Altium joins them, which is
    // easy to do by accident when parts overlap.
    let mut by_tip: BTreeMap<Point, Vec<&str>> = BTreeMap::new();
    for (reference, _, tip) in &input.pins {
        by_tip.entry(*tip).or_default().push(reference);
    }
    for (tip, pins) in &by_tip {
        if pins.len() > 1 {
            warnings.push(format!(
                "Pins {} meet at {}: Altium joins them directly, with no wire. If \
                 they belong to different nets, move one",
                pins.join(" and "),
                fmt(*tip)
            ));
        }
    }

    // Point objects on wires.
    let mut touched = vec![false; points.len()];
    for (n, (kind, i, p)) in points.iter().enumerate() {
        for (w, wire) in input.wires.iter().enumerate() {
            let (vertex, along) = on_wire(*p, wire);
            if !along {
                continue;
            }
            sets.join(w, wires + n);
            touched[n] = true;
            let inside = !vertex
                && matches!(
                    kind,
                    Kind::Pin | Kind::Power | Kind::Port | Kind::OffSheet | Kind::Entry
                )
                && !input.junctions.contains(p);
            if inside {
                let what = match kind {
                    Kind::Pin => format!("Pin {}", input.pins[*i].0),
                    Kind::Power => format!("Power port {}", input.power_ports[*i].0),
                    Kind::OffSheet => format!("Off-sheet connector {}", input.off_sheet[*i].0),
                    Kind::Entry => format!(
                        "Sheet entry {}.{}",
                        input.sheet_entries[*i].0, input.sheet_entries[*i].1
                    ),
                    _ => format!("Port {}", input.ports[*i].0),
                };
                warnings.push(format!(
                    "{what} at {} lies inside a segment of wire {}: Altium joins them with a \
                     junction of its own and its compile warns of it; end the wire there or \
                     add the junction",
                    fmt(*p),
                    w + 1
                ));
            }
        }
    }
    // Coinciding points.
    for a in 0..points.len() {
        for b in a + 1..points.len() {
            if points[a].2 == points[b].2 {
                sets.join(wires + a, wires + b);
                touched[a] = true;
                touched[b] = true;
            }
        }
    }
    // Wire ends on other wires.
    let mut dangling = Vec::new();
    for (a, wire) in input.wires.iter().enumerate() {
        let ends = [wire[0], wire[wire.len() - 1]];
        for (e, &end) in ends.iter().enumerate() {
            if e == 1 && ends[0] == ends[1] {
                continue;
            }
            let mut connected = points.iter().any(|(_, _, p)| *p == end)
                || input.bus_entries.iter().any(|e| e.contains(&end))
                || input.harness_entries.contains(&end);
            for (b, other) in input.wires.iter().enumerate() {
                if a == b {
                    continue;
                }
                let (vertex, along) = on_wire(end, other);
                if vertex || along {
                    sets.join(a, b);
                    connected = true;
                    if along && !vertex && !input.junctions.contains(&end) {
                        warnings.push(format!(
                            "Wire {} ends inside a segment of wire {} at {}: Altium joins them \
                             with a junction of its own; add the junction to make it explicit",
                            a + 1,
                            b + 1,
                            fmt(end)
                        ));
                    }
                }
            }
            if !connected {
                dangling.push((a, end));
            }
        }
    }
    for (a, end) in dangling {
        warnings.push(format!(
            "Wire {} ends at {} on nothing (no pin, wire, label or port)",
            a + 1,
            fmt(end)
        ));
    }
    // Net labels on buses name the bus.
    let mut bus_labels = Vec::new();
    let mut on_bus = vec![false; points.len()];
    let mut bused_entries = Vec::new();
    let mut bused_ports = Vec::new();
    for (n, (kind, i, p)) in points.iter().enumerate() {
        let bus = input.buses.iter().any(|b| on_wire(*p, b).1)
            || input.bus_entries.iter().any(|e| e.contains(p));
        if !bus {
            continue;
        }
        match kind {
            Kind::Label if !touched[n] => {
                on_bus[n] = true;
                bus_labels.push(input.net_labels[*i].0.clone());
            }
            Kind::Entry => {
                let (symbol, name, _) = &input.sheet_entries[*i];
                bused_entries.push((symbol.clone(), name.clone()));
            }
            Kind::Port => bused_ports.push(input.ports[*i].0.clone()),
            _ => {}
        }
    }
    bus_labels.sort();
    bus_labels.dedup();
    bused_entries.sort();
    bused_entries.dedup();
    bused_ports.sort();
    bused_ports.dedup();
    // Labels and power ports that touch nothing.
    for (n, (kind, i, p)) in points.iter().enumerate() {
        if touched[n] || on_bus[n] {
            continue;
        }
        match kind {
            Kind::Label => warnings.push(format!(
                "Net label {} at {} touches no wire or pin",
                input.net_labels[*i].0,
                fmt(*p)
            )),
            Kind::Power => warnings.push(format!(
                "Power port {} at {} touches no wire or pin",
                input.power_ports[*i].0,
                fmt(*p)
            )),
            Kind::Junction => warnings.push(format!("Junction at {} is on no wire", fmt(*p))),
            Kind::OffSheet => warnings.push(format!(
                "Off-sheet connector {} at {} touches no wire or pin",
                input.off_sheet[*i].0,
                fmt(*p)
            )),
            _ => {}
        }
    }

    // Same names join, whatever their case; a label on a bus joins
    // nothing.
    let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (n, (kind, i, _)) in points.iter().enumerate() {
        let name = match kind {
            Kind::Label if !on_bus[n] => &input.net_labels[*i].0,
            Kind::Power => &input.power_ports[*i].0,
            Kind::Port => &input.ports[*i].0,
            Kind::OffSheet => &input.off_sheet[*i].0,
            _ => continue,
        };
        let key = name_key(name);
        if let Some(&first) = by_name.get(&key) {
            sets.join(first, wires + n);
        } else {
            by_name.insert(key, wires + n);
        }
    }

    // Collect.
    let mut groups: BTreeMap<usize, Collected> = BTreeMap::new();
    for (n, (kind, i, _)) in points.iter().enumerate() {
        if on_bus[n] {
            continue;
        }
        let root = sets.find(wires + n);
        let g = groups.entry(root).or_default();
        match kind {
            Kind::Pin => g.pins.push(input.pins[*i].0.clone()),
            Kind::OffSheet => g.off_sheet.push(input.off_sheet[*i].0.clone()),
            Kind::Entry => {
                let (symbol, name, _) = &input.sheet_entries[*i];
                g.entries.push(format!("{symbol}.{name}"));
                g.entry_names.push(name.clone());
                g.entry_refs.push((symbol.clone(), name.clone()));
            }
            Kind::Label => g.labels.push(input.net_labels[*i].0.clone()),
            Kind::Power => g.power.push(input.power_ports[*i].0.clone()),
            Kind::Port => g.ports.push(input.ports[*i].0.clone()),
            Kind::Junction => {}
        }
    }

    let mut nets = Vec::new();
    let mut unconnected_pins = Vec::new();
    let mut lone_pins = Vec::new();
    for (_, mut g) in groups {
        let named = !(g.power.is_empty()
            && g.labels.is_empty()
            && g.ports.is_empty()
            && g.off_sheet.is_empty()
            && g.entries.is_empty());
        if !named && g.pins.is_empty() {
            continue;
        }
        let mut all_names: Vec<String> = g
            .power
            .iter()
            .chain(&g.labels)
            .chain(&g.off_sheet)
            .cloned()
            .collect();
        all_names.sort();
        all_names.dedup_by(|a, b| name_key(a) == name_key(b));
        let (labels, power_ports, off_sheet) =
            (g.labels.clone(), g.power.clone(), g.off_sheet.clone());
        let name = g
            .labels
            .first()
            .or_else(|| g.off_sheet.first())
            .or_else(|| g.power.first())
            // A sheet entry names only a net without pins: a pin's generated
            // name beats it, whatever the project option says.
            .or_else(|| g.entry_names.first().filter(|_| g.pins.is_empty()))
            .cloned();
        if all_names.len() > 1 {
            warnings.push(format!(
                "One net has several names: {} (Altium will report it)",
                all_names.join(", ")
            ));
        }
        // A pin alone, unnamed, is not connected unless it sits on a
        // No-ERC marker or touches a wire.
        if !named && g.pins.len() == 1 {
            let pin = &g.pins[0];
            let index = input.pins.iter().position(|p| &p.0 == pin);
            let on_wire =
                index.is_some_and(|i| input.wires.iter().any(|w| on_wire(input.pins[i].2, w).1));
            let marked = index.is_some_and(|i| input.no_erc.contains(&input.pins[i].2));
            if !on_wire {
                if !marked {
                    unconnected_pins.push(pin.clone());
                }
                continue;
            }
        }
        g.pins.sort_by_cached_key(|pin| natural_key(pin));
        g.ports.sort();
        g.ports.dedup();
        g.entries.sort();
        let name = name.unwrap_or_else(|| {
            let first = g.pins.first().cloned().unwrap_or_default();
            format!("Net{}", first.replacen('.', "_", 1))
        });
        // Altium's compile of the sheet alone reports a one-pin net even when
        // a port or connector leads off the sheet; `lone_pins` lets a project
        // compile decide again over all its sheets.
        if let [pin] = g.pins.as_slice() {
            let marked = input
                .pins
                .iter()
                .find(|p| &p.0 == pin)
                .is_some_and(|p| input.no_erc.contains(&p.2));
            if !marked {
                warnings.push(format!(
                    "Net {name} has only one pin ({pin}); Altium's compile reports it"
                ));
                lone_pins.push(pin.clone());
            }
        }
        nets.push(Net {
            name,
            names: all_names,
            ports: g.ports,
            sheet_entries: g.entries,
            pins: g.pins,
            labels,
            power_ports,
            off_sheet,
            entries: g.entry_refs,
        });
    }
    nets.sort_by(|a, b| a.name.cmp(&b.name));
    unconnected_pins.sort();
    Netlist {
        nets,
        unconnected_pins,
        warnings,
        bus_labels,
        bused_entries,
        bused_ports,
        lone_pins,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const U: Raw = super::super::record::RAW_PER_UNIT;

    fn p(x: i64, y: i64) -> Point {
        (x * U, y * U)
    }

    fn pin(r: &str, at: Point) -> (String, String, Point) {
        (r.to_string(), String::new(), at)
    }

    fn net<'a>(n: &'a Netlist, name: &str) -> &'a Net {
        n.nets.iter().find(|net| net.name == name).unwrap()
    }

    #[test]
    fn a_wire_joins_the_pins_at_its_vertices() {
        let input = Input {
            pins: vec![
                pin("R1.1", p(0, 0)),
                pin("R2.1", p(10, 10)),
                pin("R3.1", p(50, 0)),
            ],
            wires: vec![vec![p(0, 0), p(10, 0), p(10, 10)]],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(n.nets.len(), 1);
        assert_eq!(n.nets[0].name, "NetR1_1");
        assert_eq!(n.nets[0].pins, vec!["R1.1", "R2.1"]);
        assert_eq!(n.unconnected_pins, vec!["R3.1"]);
        assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    }

    #[test]
    fn names_join_across_the_sheet() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0)), pin("C1.2", p(100, 0))],
            power_ports: vec![("GND".into(), p(0, 0)), ("GND".into(), p(100, 0))],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(net(&n, "GND").pins, vec!["C1.2", "U1.1"]);
    }

    #[test]
    fn anything_inside_a_segment_connects_a_pin_with_a_warning() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0)), pin("U2.1", p(5, 0))],
            wires: vec![vec![p(0, 0), p(10, 0)]],
            net_labels: vec![("EN".into(), p(3, 0))],
            ..Input::default()
        };
        let n = compute(&input);
        // Altium joins U2.1 too, with a junction of its own (SCHDOC-FORMAT §8.2).
        assert_eq!(net(&n, "EN").pins, vec!["U1.1", "U2.1"]);
        assert!(
            n.warnings.iter().any(|w| w.contains("U2.1")),
            "{:?}",
            n.warnings
        );
        assert!(n
            .warnings
            .iter()
            .any(|w| w.contains("ends at (10, 0) on nothing")));
    }

    #[test]
    fn crossing_wires_join_only_at_a_junction() {
        let wires = vec![vec![p(0, 5), p(10, 5)], vec![p(5, 0), p(5, 10)]];
        let pins = vec![
            pin("A.1", p(0, 5)),
            pin("A.2", p(10, 5)),
            pin("B.1", p(5, 0)),
            pin("B.2", p(5, 10)),
        ];
        let crossing = compute(&Input {
            pins: pins.clone(),
            wires: wires.clone(),
            ..Input::default()
        });
        assert_eq!(crossing.nets.len(), 2);
        let joined = compute(&Input {
            pins,
            wires,
            junctions: vec![p(5, 5)],
            ..Input::default()
        });
        assert_eq!(joined.nets.len(), 1);
    }

    #[test]
    fn a_wire_ending_on_a_segment_connects_and_is_reported() {
        let input = Input {
            pins: vec![pin("A.1", p(0, 0)), pin("B.1", p(5, 10))],
            wires: vec![vec![p(0, 0), p(10, 0)], vec![p(5, 10), p(5, 0)]],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(n.nets.len(), 1);
        assert!(n.warnings.iter().any(|w| w.contains("junction of its own")));
    }

    #[test]
    fn conflicting_names_and_floating_labels_are_reported() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0))],
            net_labels: vec![
                ("A".into(), p(0, 0)),
                ("B".into(), p(0, 0)),
                ("C".into(), p(9, 9)),
            ],
            no_erc: vec![p(20, 20)],
            ..Input::default()
        };
        let n = compute(&input);
        assert!(n.warnings.iter().any(|w| w.contains("several names: A, B")));
        assert!(n.warnings.iter().any(|w| w.contains("Net label C")));
    }

    #[test]
    fn pins_that_meet_are_warned_about() {
        let input = Input {
            pins: vec![pin("R1.2", p(10, 0)), pin("C1.1", p(10, 0))],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(net(&n, "NetC1_1").pins, vec!["C1.1", "R1.2"]);
        assert!(n
            .warnings
            .iter()
            .any(|w| w.starts_with("Pins R1.2 and C1.1 meet at (10, 0)")));
    }

    #[test]
    fn a_net_label_names_a_net_before_a_power_port() {
        // Altium's default: "Power Port Names Take Priority" is off.
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0)), pin("U2.1", p(10, 0))],
            wires: vec![vec![p(0, 0), p(10, 0)]],
            net_labels: vec![("VDD_IO".into(), p(0, 0))],
            power_ports: vec![("VCC".into(), p(10, 0))],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(net(&n, "VDD_IO").names, vec!["VCC", "VDD_IO"]);
    }

    #[test]
    fn a_no_erc_marker_silences_an_unconnected_pin() {
        let input = Input {
            pins: vec![pin("U1.4", p(0, 0))],
            no_erc: vec![p(0, 0)],
            ..Input::default()
        };
        assert!(compute(&input).unconnected_pins.is_empty());
    }

    #[test]
    fn a_port_connects_at_both_ends() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0)), pin("U2.1", p(50, 0))],
            ports: vec![("SDA".into(), [p(0, 0), p(50, 0)])],
            ..Input::default()
        };
        // The port joins the pins but, as in Altium by default, does not
        // name the net.
        let nets = compute(&input);
        let n = net(&nets, "NetU1_1");
        assert_eq!(n.pins, vec!["U1.1", "U2.1"]);
        assert_eq!(n.ports, vec!["SDA"]);
    }

    #[test]
    fn a_one_pin_net_is_warned_about_unless_marked() {
        let mut input = Input {
            pins: vec![pin("U1.1", p(0, 0))],
            net_labels: vec![("EN".into(), p(0, 0))],
            ..Input::default()
        };
        let warned = |input: &Input| {
            compute(input)
                .warnings
                .iter()
                .any(|w| w.contains("Net EN has only one pin (U1.1)"))
        };
        assert!(warned(&input));
        input.no_erc.push(p(0, 0));
        assert!(!warned(&input));
    }

    #[test]
    fn an_unnamed_net_takes_its_lowest_pin_by_number() {
        let input = Input {
            pins: vec![pin("R1.10", p(0, 0)), pin("R1.2", p(10, 0))],
            wires: vec![vec![p(0, 0), p(10, 0)]],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(n.nets[0].name, "NetR1_2");
        assert_eq!(n.nets[0].pins, vec!["R1.2", "R1.10"]);
    }

    #[test]
    fn names_join_whatever_their_case() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0)), pin("U2.1", p(50, 0))],
            net_labels: vec![("sda".into(), p(0, 0)), ("SDA".into(), p(50, 0))],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(n.nets.len(), 1);
        assert_eq!(n.nets[0].names, vec!["SDA"]);
        assert!(!n.warnings.iter().any(|w| w.contains("several names")));
    }

    #[test]
    fn off_sheet_connectors_and_sheet_entries_name_nets() {
        let input = Input {
            pins: vec![
                pin("U1.1", p(0, 0)),
                pin("U2.1", p(50, 0)),
                pin("U3.1", p(100, 0)),
            ],
            off_sheet: vec![("CLK".into(), p(0, 0))],
            power_ports: vec![("VCC".into(), p(0, 0))],
            sheet_entries: vec![
                ("U_A".into(), "RESET".into(), p(50, 0)),
                ("U_A".into(), "OTHER".into(), p(200, 0)),
            ],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(net(&n, "CLK").names, vec!["CLK", "VCC"]);
        // A pin's generated name beats the entry; a net without pins takes it.
        let reset = net(&n, "NetU2_1");
        assert_eq!(reset.pins, vec!["U2.1"]);
        assert_eq!(reset.sheet_entries, vec!["U_A.RESET"]);
        // On the sheet alone it is still a one-pin net, as Altium reports.
        assert!(n.warnings.iter().any(|w| w.contains("only one pin (U2.1)")));
        assert_eq!(n.lone_pins, vec!["U1.1", "U2.1"]);
        assert_eq!(n.unconnected_pins, vec!["U3.1"]);
        assert!(n
            .nets
            .iter()
            .any(|x| x.name == "OTHER" && x.pins.is_empty()));
    }

    #[test]
    fn wires_on_harness_entries_and_bused_entries() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0))],
            wires: vec![vec![p(0, 0), p(30, 0)]],
            harness_entries: vec![p(30, 0)],
            buses: vec![vec![p(100, 0), p(200, 0)]],
            sheet_entries: vec![
                ("U_A".into(), "D[0..1]".into(), p(150, 0)),
                ("U_B".into(), "D[0..1]".into(), p(150, -50)),
            ],
            ports: vec![("Q[0..1]".into(), [p(50, 0), p(100, 0)])],
            ..Input::default()
        };
        let n = compute(&input);
        assert!(
            n.warnings.iter().all(|w| !w.contains("ends at")),
            "{:?}",
            n.warnings
        );
        assert_eq!(
            n.bused_entries,
            vec![("U_A".to_string(), "D[0..1]".to_string())]
        );
        assert_eq!(n.bused_ports, vec!["Q[0..1]"]);
    }

    #[test]
    fn buses_carry_labels_but_no_net() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0)), pin("U2.1", p(100, 0))],
            wires: vec![vec![p(0, 0), p(30, 0)], vec![p(100, 0), p(70, 0)]],
            buses: vec![vec![p(40, -20), p(40, 20), p(60, 20), p(60, -20)]],
            bus_entries: vec![[p(30, 0), p(40, 10)], [p(70, 0), p(60, 10)]],
            net_labels: vec![
                ("D[0..1]".into(), p(50, 20)),
                ("D0".into(), p(10, 0)),
                ("D0".into(), p(90, 0)),
            ],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(n.bus_labels, vec!["D[0..1]"]);
        assert!(n.bused_entries.is_empty() && n.bused_ports.is_empty());
        assert_eq!(net(&n, "D0").pins, vec!["U1.1", "U2.1"]);
        assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    }

    #[test]
    fn a_power_port_inside_a_segment_connects() {
        let input = Input {
            pins: vec![pin("U1.1", p(0, 0))],
            wires: vec![vec![p(0, 0), p(10, 0)]],
            power_ports: vec![("GND".into(), p(5, 0))],
            junctions: vec![],
            ..Input::default()
        };
        let n = compute(&input);
        assert_eq!(net(&n, "GND").pins, vec!["U1.1"]);
        assert!(n.warnings.iter().any(|w| w.contains("Power port GND")));
    }
}
