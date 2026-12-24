use super::*;
use crate::altium::schdoc::netlist::{compute, Input, Point};
use crate::altium::schdoc::record::RAW_PER_UNIT;

const U: i64 = RAW_PER_UNIT;

fn p(x: i64, y: i64) -> Point {
    (x * U, y * U)
}

fn pin(r: &str, at: Point) -> (String, String, Point) {
    (r.to_string(), String::new(), at)
}

fn sheet(document: &str, input: &Input, symbols: &[(&str, &str)]) -> Sheet {
    Sheet {
        document: document.to_string(),
        nets: compute(input),
        symbols: symbols
            .iter()
            .map(|(d, f)| ((*d).to_string(), (*f).to_string()))
            .collect(),
    }
}

fn net<'a>(n: &'a ProjectNetlist, name: &str) -> &'a ProjectNet {
    n.nets
        .iter()
        .find(|x| x.name == name)
        .unwrap_or_else(|| panic!("no net {name}: {:?}", n.nets))
}

#[test]
fn project_files_parse_and_build() {
    let text = build_prjpcb(
        &["Top.SchDoc".to_string(), "Sub\\Child.SchDoc".to_string()],
        &[("AllowPortNetNames", "1")],
    );
    assert!(text.contains("\r\n[Document2]\r\nDocumentPath=Sub\\Child.SchDoc\r\n"));
    let project = ProjectFile::parse(&text);
    assert_eq!(project.documents, ["Top.SchDoc", "Sub\\Child.SchDoc"]);
    assert_eq!(project.option("version"), Some("1.0"));
    let options = project.options();
    assert!(options.port_names);
    assert!(options.sheet_entry_names);
    assert!(!options.power_port_priority);
    let off =
        ProjectFile::parse("[Design]\nAllowSheetEntryNetNames=0\nPowerPortNamesTakePriority=1\n");
    assert!(!off.options().sheet_entry_names);
    assert!(off.options().power_port_priority);
    assert!(is_schdoc("a\\b.SCHDOC"));
    assert!(!is_schdoc("a.PcbDoc"));
}

#[test]
fn bus_ranges_expand() {
    assert_eq!(bus_members("D[0..3]"), Some(("D".into(), vec![0, 1, 2, 3])));
    assert_eq!(bus_members("A[2..0]"), Some(("A".into(), vec![2, 1, 0])));
    assert_eq!(bus_members("D0"), None);
    assert_eq!(bus_members("D[x..3]"), None);
}

#[test]
fn a_flat_project_joins_ports_power_and_off_sheet_but_not_labels() {
    let a = Input {
        pins: vec![
            pin("R1.1", p(0, 0)),
            pin("R1.2", p(0, 50)),
            pin("R3.1", p(0, 90)),
        ],
        ports: vec![("SDA".into(), [p(0, 0), p(-50, 0)])],
        power_ports: vec![("vcc".into(), p(0, 50))],
        net_labels: vec![("LOCAL".into(), p(0, 90))],
        ..Input::default()
    };
    let b = Input {
        pins: vec![
            pin("R2.1", p(0, 0)),
            pin("R2.2", p(0, 50)),
            pin("R4.1", p(0, 90)),
        ],
        ports: vec![("sda".into(), [p(0, 0), p(50, 0)])],
        power_ports: vec![("VCC".into(), p(0, 50))],
        net_labels: vec![("LOCAL".into(), p(0, 90))],
        ..Input::default()
    };
    let n = compile(
        &[sheet("A.SchDoc", &a, &[]), sheet("B.SchDoc", &b, &[])],
        Options::default(),
    );
    assert_eq!(n.mode, "flat");
    // Ports join but do not name the net.
    assert_eq!(net(&n, "NetR1_1").pins, ["R1.1", "R2.1"]);
    assert_eq!(net(&n, "vcc").pins, ["R1.2", "R2.2"]);
    // Labels stay on their sheet: two nets named LOCAL.
    assert_eq!(n.nets.iter().filter(|x| x.name == "LOCAL").count(), 2);

    let named = compile(
        &[sheet("A.SchDoc", &a, &[]), sheet("B.SchDoc", &b, &[])],
        Options {
            port_names: true,
            ..Options::default()
        },
    );
    assert_eq!(net(&named, "SDA").pins, ["R1.1", "R2.1"]);
}

#[test]
fn a_hierarchy_joins_entries_to_ports_per_instance() {
    // Top: two symbols of one child; entry IN of each wired to a pin.
    let top = Input {
        pins: vec![
            pin("J1.1", p(0, 0)),
            pin("J1.2", p(0, 100)),
            pin("J1.3", p(0, 200)),
        ],
        wires: vec![vec![p(0, 0), p(100, 0)], vec![p(0, 100), p(100, 100)]],
        sheet_entries: vec![
            ("CH1".into(), "IN".into(), p(100, 0)),
            ("CH2".into(), "IN".into(), p(100, 100)),
            ("CH2".into(), "MISSING".into(), p(100, 120)),
        ],
        power_ports: vec![("GND".into(), p(0, 200))],
        net_labels: vec![("TOP_IN".into(), p(50, 0))],
        ..Input::default()
    };
    let child = Input {
        pins: vec![pin("R1.1", p(0, 0)), pin("R1.2", p(0, 50))],
        ports: vec![
            ("IN".into(), [p(0, 0), p(-50, 0)]),
            ("UNUSED".into(), [p(200, 0), p(250, 0)]),
        ],
        net_labels: vec![("CHILD_IN".into(), p(0, 0))],
        power_ports: vec![("GND".into(), p(0, 50))],
        ..Input::default()
    };
    let n = compile(
        &[
            sheet(
                "Top.SchDoc",
                &top,
                &[("CH1", "Child.SchDoc"), ("CH2", "child.schdoc")],
            ),
            sheet("Child.SchDoc", &child, &[]),
        ],
        Options::default(),
    );
    assert_eq!(n.mode, "hierarchical");
    assert_eq!(n.instances.len(), 3);
    assert_eq!(n.instances[0].path, "Top.SchDoc");
    // The child's label names the joined net (the deeper label wins).
    let ins: Vec<&ProjectNet> = n.nets.iter().filter(|x| x.name == "CHILD_IN").collect();
    assert_eq!(ins.len(), 2);
    assert!(ins
        .iter()
        .any(|x| x.pins == ["J1.1", "Top.SchDoc/CH1/R1.1"]));
    assert!(ins
        .iter()
        .any(|x| x.pins == ["J1.2", "Top.SchDoc/CH2/R1.1"]));
    // Power ports are global.
    assert_eq!(
        net(&n, "GND").pins,
        ["J1.3", "Top.SchDoc/CH1/R1.2", "Top.SchDoc/CH2/R1.2"]
    );
    assert!(n.warnings.iter().any(|w| w.contains("CH2.MISSING")));
    assert!(n.warnings.iter().any(|w| w.contains("Port UNUSED")));
}

#[test]
fn bus_entries_carry_their_members() {
    let top = Input {
        pins: vec![pin("U1.1", p(0, 0))],
        wires: vec![vec![p(0, 0), p(20, 0)]],
        net_labels: vec![("D1".into(), p(10, 0)), ("D[0..1]".into(), p(300, 0))],
        buses: vec![vec![p(250, 0), p(350, 0)]],
        // U_B's entry sits on no bus: its members stay apart.
        sheet_entries: vec![
            ("U_A".into(), "D[0..1]".into(), p(300, 0)),
            ("U_B".into(), "D[0..1]".into(), p(300, -100)),
        ],
        ..Input::default()
    };
    let child = Input {
        pins: vec![pin("U2.1", p(0, 0))],
        wires: vec![vec![p(0, 0), p(20, 0)]],
        net_labels: vec![("D1".into(), p(10, 0))],
        buses: vec![vec![p(350, 0), p(400, 0)]],
        ports: vec![("D[0..1]".into(), [p(300, 0), p(350, 0)])],
        ..Input::default()
    };
    let n = compile(
        &[
            sheet(
                "Top.SchDoc",
                &top,
                &[("U_A", "A.SchDoc"), ("U_B", "A.SchDoc")],
            ),
            sheet("A.SchDoc", &child, &[]),
        ],
        Options::default(),
    );
    let d1: Vec<&ProjectNet> = n.nets.iter().filter(|x| x.name == "D1").collect();
    assert_eq!(d1.len(), 2, "{:?}", n.nets);
    assert_eq!(d1[0].pins, ["Top.SchDoc/U_A/U2.1", "U1.1"]);
    assert_eq!(d1[1].pins, ["Top.SchDoc/U_B/U2.1"]);
}

#[test]
fn missing_children_and_loops_are_reported() {
    let a = Input::default();
    let n = compile(
        &[
            sheet(
                "A.SchDoc",
                &a,
                &[("X", "Nowhere.SchDoc"), ("B", "B.SchDoc")],
            ),
            sheet("B.SchDoc", &a, &[("A", "A.SchDoc")]),
        ],
        Options::default(),
    );
    assert!(n.warnings.iter().any(|w| w.contains("Nowhere.SchDoc")));
    assert!(n.warnings.iter().any(|w| w.contains("no top sheet")));
}

#[test]
fn power_priority_and_designators_used_twice() {
    let a = Input {
        pins: vec![pin("R1.1", p(0, 0))],
        net_labels: vec![("LBL".into(), p(0, 0))],
        power_ports: vec![("VCC".into(), p(0, 0))],
        ..Input::default()
    };
    let n = compile(
        &[sheet("A.SchDoc", &a, &[]), sheet("B.SchDoc", &a, &[])],
        Options {
            power_port_priority: true,
            ..Options::default()
        },
    );
    assert_eq!(n.nets.len(), 1);
    assert_eq!(n.nets[0].name, "VCC");
    assert_eq!(n.nets[0].names, ["LBL", "VCC"]);
    assert!(n.warnings.iter().any(|w| w.contains("used twice")));
}

#[test]
fn one_pin_nets_are_judged_over_the_project() {
    // Each sheet alone has two one-pin nets; across the project SDA has two pins.
    let x = Input {
        pins: vec![pin("U1.1", p(0, 0)), pin("U1.2", p(0, 100))],
        ports: vec![("SDA".into(), [p(-50, 0), p(0, 0)])],
        net_labels: vec![("LOCAL".into(), p(0, 100))],
        ..Input::default()
    };
    let y = Input {
        pins: vec![pin("U2.1", p(0, 0))],
        ports: vec![("sda".into(), [p(-50, 0), p(0, 0)])],
        ..Input::default()
    };
    let sx = sheet("X.SchDoc", &x, &[]);
    assert_eq!(sx.nets.lone_pins, ["U1.1", "U1.2"]);
    let n = compile(&[sx, sheet("Y.SchDoc", &y, &[])], Options::default());
    let one_pin: Vec<&String> = n
        .warnings
        .iter()
        .filter(|w| w.contains("only one pin"))
        .collect();
    assert_eq!(one_pin.len(), 1, "{:?}", n.warnings);
    assert!(one_pin[0].contains("LOCAL") && one_pin[0].contains("U1.2"));
}
