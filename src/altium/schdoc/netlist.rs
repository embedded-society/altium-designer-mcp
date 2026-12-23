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
//! - Power ports join by net name across the sheet, net labels and ports by
//!   their text on the sheet.
//! - A net takes its name from a net label, else a power port, else
//!   Altium's generated form, as with Altium's default project options:
//!   "Power Port Names Take Priority" and "Allow Ports to Name Nets" are
//!   both off.
//! - Pins whose tips meet are warned about: they join with no wire, which
//!   usually means overlapping parts.
//! - A net with one pin is warned about, as Altium's compile reports it,
//!   unless a No-ERC marker sits on that pin.
//!
//! This is the agent's check before Altium sees the sheet, not a
//! replacement for Altium's compile and ERC. It does not know net-identifier
//! scope across sheets, hidden-pin net names, buses or harnesses.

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
fn natural_key(name: &str) -> Vec<(u8, u128, String)> {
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
}

/// The points of one connected group, by kind.
#[derive(Default)]
struct Collected {
    power: Vec<String>,
    labels: Vec<String>,
    ports: Vec<String>,
    pins: Vec<String>,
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
                && matches!(kind, Kind::Pin | Kind::Power | Kind::Port)
                && !input.junctions.contains(p);
            if inside {
                let what = match kind {
                    Kind::Pin => format!("Pin {}", input.pins[*i].0),
                    Kind::Power => format!("Power port {}", input.power_ports[*i].0),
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
            let mut connected = points.iter().any(|(_, _, p)| *p == end);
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
    // Labels and power ports that touch nothing.
    for (n, (kind, i, p)) in points.iter().enumerate() {
        if touched[n] {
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
            _ => {}
        }
    }

    // Same names join.
    let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (n, (kind, i, _)) in points.iter().enumerate() {
        let name = match kind {
            Kind::Label => &input.net_labels[*i].0,
            Kind::Power => &input.power_ports[*i].0,
            Kind::Port => &input.ports[*i].0,
            _ => continue,
        };
        if let Some(&first) = by_name.get(name) {
            sets.join(first, wires + n);
        } else {
            by_name.insert(name.clone(), wires + n);
        }
    }

    // Collect.
    let mut groups: BTreeMap<usize, Collected> = BTreeMap::new();
    for (n, (kind, i, _)) in points.iter().enumerate() {
        let root = sets.find(wires + n);
        let g = groups.entry(root).or_default();
        match kind {
            Kind::Pin => g.pins.push(input.pins[*i].0.clone()),
            Kind::Label => g.labels.push(input.net_labels[*i].0.clone()),
            Kind::Power => g.power.push(input.power_ports[*i].0.clone()),
            Kind::Port => g.ports.push(input.ports[*i].0.clone()),
            Kind::Junction => {}
        }
    }

    let mut nets = Vec::new();
    let mut unconnected_pins = Vec::new();
    for (_, mut g) in groups {
        let named = !(g.power.is_empty() && g.labels.is_empty() && g.ports.is_empty());
        if !named && g.pins.is_empty() {
            continue;
        }
        let mut all_names: Vec<String> = g.power.iter().chain(&g.labels).cloned().collect();
        all_names.sort();
        all_names.dedup();
        let name = g.labels.first().or_else(|| g.power.first()).cloned();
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
        let name = name.unwrap_or_else(|| {
            let first = g.pins.first().cloned().unwrap_or_default();
            format!("Net{}", first.replacen('.', "_", 1))
        });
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
            }
        }
        nets.push(Net {
            name,
            names: all_names,
            ports: g.ports,
            pins: g.pins,
        });
    }
    nets.sort_by(|a, b| a.name.cmp(&b.name));
    unconnected_pins.sort();
    Netlist {
        nets,
        unconnected_pins,
        warnings,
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
