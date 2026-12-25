//! The extent of an embedded STEP model, for its 3D body's 2D outline and
//! height (#644).
//!
//! Altium stores a STEP body with a 2D outline (the hatched projection in the
//! PCB editor) and an overall height, both taken from the model. Reading the
//! extent needs no CAD kernel: every face of a B-rep is bounded by its edges,
//! so the box of the edges is the box of the solid, except for a surface that
//! bulges past all its edges (a sphere cap), which packages rarely have.
//!
//! The reader walks the Part 21 `DATA` section:
//!
//! - shape representations and the assembly transforms between them
//!   (`REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION`, `MAPPED_ITEM`);
//! - each edge: its vertices, the exact extremes of a circle or ellipse arc,
//!   and a B-spline's control points (the curve lies in their hull);
//! - the file's length unit (`SI_UNIT` prefix, or a conversion-based unit
//!   such as the inch).
//!
//! Anything it cannot read gives `None`, and the writer falls back to the
//! pads' extent.

use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};

/// A model's axis-aligned box in mm, in the footprint's frame (after the
/// body's rotation about Z, before its offsets).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    /// Smallest x, y, z.
    pub min: [f64; 3],
    /// Largest x, y, z.
    pub max: [f64; 3],
}

/// The extent of a STEP model rotated by `rotation_z` degrees about Z, or
/// `None` if the data is not a STEP file this reader understands.
#[must_use]
pub fn model_extent(data: &[u8], rotation_z: f64) -> Option<Extent> {
    // Estimation is optional. Keep the original STEP payload available for
    // embedding if the model exceeds the parser or assembly work limits.
    if data.len() > 64 * 1024 * 1024 || !rotation_z.is_finite() {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    let entities = parse_data(&text)?;
    let scale = length_scale(&entities);
    let mut bounds = Bounds::new();
    let body = Tf::rotation_z(rotation_z.to_radians());
    let reps = shape_representations(&entities);
    let parents = parent_links(&entities);
    let mut instances = 100_000;
    let mut visits = 4_000_000;
    for &rep in &reps {
        let items = entities
            .simple(rep)
            .and_then(|(_, args)| args.get(1))
            .map(refs)
            .unwrap_or_default();
        for world in world_transforms(rep, &parents, &mut instances)? {
            walk(
                &entities,
                &items,
                &body.then(&world),
                &mut bounds,
                0,
                &mut visits,
            )?;
        }
    }
    bounds.extent(scale)
}

// --- Part 21 parsing -------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Param {
    Ref(u32),
    Num(f64),
    Str(String),
    Enum(String),
    List(Vec<Self>),
    Typed(String, Vec<Self>),
    Null,
}

/// One entity: a single record, or several for a complex entity
/// `( A(...) B(...) )`, each with only its own attributes.
type Record = (String, Vec<Param>);

struct Entities(HashMap<u32, Vec<Record>>);

impl Entities {
    fn get(&self, id: u32) -> Option<&[Record]> {
        self.0.get(&id).map(Vec::as_slice)
    }

    /// The record of a simple entity.
    fn simple(&self, id: u32) -> Option<&Record> {
        self.get(id)
            .and_then(|r| if r.len() == 1 { r.first() } else { None })
    }

    /// The named record of a simple or complex entity.
    fn record(&self, id: u32, name: &str) -> Option<&[Param]> {
        self.get(id)?
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, a)| a.as_slice())
    }

    fn has(&self, id: u32, name: &str) -> bool {
        self.record(id, name).is_some()
    }

    fn point(&self, id: u32) -> Option<[f64; 3]> {
        let args = self.record(id, "CARTESIAN_POINT")?;
        match args.get(1)? {
            Param::List(c) if c.len() == 3 => {
                let n = |i: usize| match c.get(i) {
                    Some(Param::Num(v)) => Some(*v),
                    _ => None,
                };
                Some([n(0)?, n(1)?, n(2)?])
            }
            _ => None,
        }
    }

    fn direction(&self, id: u32) -> Option<[f64; 3]> {
        let args = self.record(id, "DIRECTION")?;
        match args.get(1)? {
            Param::List(c) if c.len() == 3 => {
                let n = |i: usize| match c.get(i) {
                    Some(Param::Num(v)) => Some(*v),
                    _ => None,
                };
                normalise([n(0)?, n(1)?, n(2)?])
            }
            _ => None,
        }
    }

    /// An `AXIS2_PLACEMENT_3D` as the transform from its frame to its parent's.
    fn placement(&self, id: u32) -> Option<Tf> {
        let args = self.record(id, "AXIS2_PLACEMENT_3D")?;
        let origin = self.point(as_ref(args.get(1)?)?)?;
        let z = match args.get(2).and_then(as_ref) {
            Some(d) => self.direction(d)?,
            None => [0.0, 0.0, 1.0],
        };
        let reference = match args.get(3).and_then(as_ref) {
            Some(d) => self.direction(d)?,
            None if z[0].abs() < 0.9 => [1.0, 0.0, 0.0],
            None => [0.0, 1.0, 0.0],
        };
        let along = dot(reference, z);
        let x = normalise([
            along.mul_add(-z[0], reference[0]),
            along.mul_add(-z[1], reference[1]),
            along.mul_add(-z[2], reference[2]),
        ])?;
        let y = cross(z, x);
        Some(Tf {
            r: [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]],
            t: origin,
        })
    }
}

const fn as_ref(p: &Param) -> Option<u32> {
    match p {
        Param::Ref(id) => Some(*id),
        _ => None,
    }
}

/// Every entity reference in a parameter, depth first.
fn refs(p: &Param) -> Vec<u32> {
    let mut out = Vec::new();
    collect_refs(p, &mut out);
    out
}

fn collect_refs(p: &Param, out: &mut Vec<u32>) {
    match p {
        Param::Ref(id) => out.push(*id),
        Param::List(items) | Param::Typed(_, items) => {
            for item in items {
                collect_refs(item, out);
            }
        }
        _ => {}
    }
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
    remaining: usize,
}

impl Lexer<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    /// Skips white space and `/* comments */`.
    fn skip(&mut self) {
        loop {
            while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                self.i += 1;
            }
            if self.s.get(self.i..self.i + 2) == Some(b"/*") {
                match find(self.s, self.i + 2, b"*/") {
                    Some(end) => self.i = end + 2,
                    None => self.i = self.s.len(),
                }
            } else {
                return;
            }
        }
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        self.skip();
        if self.peek() == Some(c) {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }

    fn word(&mut self) -> String {
        self.skip();
        let start = self.i;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.i;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.' | b'E' | b'e'))
        {
            self.i += 1;
        }
        let value: f64 = std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()?;
        value.is_finite().then_some(value)
    }

    fn id(&mut self) -> Option<u32> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()
    }

    fn param(&mut self, depth: u8) -> Option<Param> {
        self.remaining = self.remaining.checked_sub(1)?;
        self.skip();
        let c = self.peek()?;
        match c {
            b'#' => {
                self.i += 1;
                self.id().map(Param::Ref)
            }
            b'\'' => {
                self.i += 1;
                let mut out = Vec::new();
                loop {
                    let c = self.peek()?;
                    self.i += 1;
                    if c == b'\'' {
                        if self.peek() == Some(b'\'') {
                            self.i += 1;
                        } else {
                            break;
                        }
                    }
                    out.push(c);
                }
                Some(Param::Str(String::from_utf8_lossy(&out).into_owned()))
            }
            b'.' => {
                self.i += 1;
                let w = self.word();
                self.eat(b'.')?;
                Some(Param::Enum(w))
            }
            b'(' => {
                self.i += 1;
                Some(Param::List(self.params(depth + 1)?))
            }
            b'$' | b'*' => {
                self.i += 1;
                Some(Param::Null)
            }
            c if c.is_ascii_alphabetic() => {
                let w = self.word();
                self.eat(b'(')?;
                Some(Param::Typed(w, self.params(depth + 1)?))
            }
            _ => self.number().map(Param::Num),
        }
    }

    /// Parameters up to and including the closing `)`.
    fn params(&mut self, depth: u8) -> Option<Vec<Param>> {
        if depth > 32 {
            return None;
        }
        let mut out = Vec::new();
        self.skip();
        if self.peek() == Some(b')') {
            self.i += 1;
            return Some(out);
        }
        loop {
            out.push(self.param(depth)?);
            self.skip();
            match self.peek()? {
                b',' => self.i += 1,
                b')' => {
                    self.i += 1;
                    return Some(out);
                }
                _ => return None,
            }
        }
    }

    /// `#id = RECORD(...);` or `#id = ( A(...) B(...) );`.
    fn entity(&mut self) -> Option<(u32, Vec<Record>)> {
        self.eat(b'#')?;
        let id = self.id()?;
        self.eat(b'=')?;
        self.skip();
        let records = if self.peek() == Some(b'(') {
            self.i += 1;
            let mut records = Vec::new();
            loop {
                self.skip();
                if self.peek()? == b')' {
                    self.i += 1;
                    break;
                }
                let name = self.word();
                self.eat(b'(')?;
                self.remaining = self.remaining.checked_sub(1)?;
                records.push((name, self.params(0)?));
            }
            records
        } else {
            let name = self.word();
            self.eat(b'(')?;
            vec![(name, self.params(0)?)]
        };
        self.eat(b';')?;
        Some((id, records))
    }
}

fn find(s: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    s.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn parse_data(text: &str) -> Option<Entities> {
    let s = text.as_bytes();
    if !text.trim_start().starts_with("ISO-10303-21") {
        return None;
    }
    let mut lx = Lexer {
        s,
        i: find(s, 0, b"DATA;")? + 5,
        remaining: 4_000_000,
    };
    let mut map = HashMap::new();
    loop {
        lx.skip();
        if lx.peek() != Some(b'#') {
            break; // ENDSEC
        }
        let (id, records) = lx.entity()?;
        if map.len() >= 500_000 || map.insert(id, records).is_some() {
            return None;
        }
    }
    (!map.is_empty() && s[lx.i..].starts_with(b"ENDSEC;")).then_some(Entities(map))
}

/// mm per length unit of the file: the length unit its geometry context
/// assigns (`GLOBAL_UNIT_ASSIGNED_CONTEXT`); millimetres when it names none.
fn length_scale(e: &Entities) -> f64 {
    let mut ids: Vec<u32> = e.0.keys().copied().collect();
    ids.sort_unstable();
    let assigned = ids.iter().find_map(|&id| {
        e.record(id, "GLOBAL_UNIT_ASSIGNED_CONTEXT")?
            .first()
            .map(refs)?
            .into_iter()
            .find(|&u| e.has(u, "LENGTH_UNIT"))
    });
    // Without a context, a unit no other unit is defined in terms of.
    let unit = assigned.or_else(|| {
        let bases: HashSet<u32> = ids
            .iter()
            .filter_map(|&id| e.record(id, "LENGTH_MEASURE_WITH_UNIT"))
            .filter_map(|a| a.get(1).and_then(as_ref))
            .collect();
        ids.iter()
            .copied()
            .find(|&id| e.has(id, "LENGTH_UNIT") && !bases.contains(&id))
    });
    unit.map_or(1.0, |u| unit_scale(e, u, 0))
}

fn unit_scale(e: &Entities, id: u32, depth: u32) -> f64 {
    if depth > 4 {
        return 1.0;
    }
    if let Some(args) = e.record(id, "SI_UNIT") {
        let prefix = match args.first() {
            Some(Param::Enum(p)) => p.as_str(),
            _ => "",
        };
        return match prefix {
            "MILLI" => 1.0,
            "CENTI" => 10.0,
            "DECI" => 100.0,
            "MICRO" => 0.001,
            "KILO" => 1e6,
            _ => 1000.0,
        };
    }
    // CONVERSION_BASED_UNIT(name, LENGTH_MEASURE_WITH_UNIT(value, base unit))
    let factor = e
        .record(id, "CONVERSION_BASED_UNIT")
        .and_then(|a| a.get(1))
        .and_then(as_ref)
        .and_then(|m| e.simple(m).or_else(|| e.get(m)?.first()));
    if let Some((_, args)) = factor {
        let value = match args.first() {
            Some(Param::Typed(_, v)) => match v.first() {
                Some(Param::Num(n)) => Some(*n),
                _ => None,
            },
            Some(Param::Num(n)) => Some(*n),
            _ => None,
        };
        let base = args
            .get(1)
            .and_then(as_ref)
            .map_or(1.0, |b| unit_scale(e, b, depth + 1));
        if let Some(v) = value {
            return v * base;
        }
    }
    1.0
}

// --- geometry --------------------------------------------------------------

/// A rigid transform: `p' = r p + t`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tf {
    r: [[f64; 3]; 3],
    t: [f64; 3],
}

impl Tf {
    const IDENTITY: Self = Self {
        r: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        t: [0.0; 3],
    };

    fn rotation_z(angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self {
            r: [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
            t: [0.0; 3],
        }
    }

    /// `self` after `inner`: maps a point by `inner`, then by `self`.
    fn then(&self, inner: &Self) -> Self {
        let mut r = [[0.0; 3]; 3];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = (0..3).map(|k| self.r[i][k] * inner.r[k][j]).sum();
            }
        }
        Self {
            r,
            t: self.apply(inner.t),
        }
    }

    fn inverse(&self) -> Self {
        let mut r = [[0.0; 3]; 3];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = self.r[j][i];
            }
        }
        let t = [
            -(0..3).map(|k| r[0][k] * self.t[k]).sum::<f64>(),
            -(0..3).map(|k| r[1][k] * self.t[k]).sum::<f64>(),
            -(0..3).map(|k| r[2][k] * self.t[k]).sum::<f64>(),
        ];
        Self { r, t }
    }

    fn rotate(&self, v: [f64; 3]) -> [f64; 3] {
        [dot(self.r[0], v), dot(self.r[1], v), dot(self.r[2], v)]
    }

    fn apply(&self, p: [f64; 3]) -> [f64; 3] {
        let v = self.rotate(p);
        [v[0] + self.t[0], v[1] + self.t[1], v[2] + self.t[2]]
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0].mul_add(b[0], a[1].mul_add(b[1], a[2] * b[2]))
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1].mul_add(b[2], -(a[2] * b[1])),
        a[2].mul_add(b[0], -(a[0] * b[2])),
        a[0].mul_add(b[1], -(a[1] * b[0])),
    ]
}

fn normalise(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot(v, v).sqrt();
    (n > 1e-12).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}

impl Bounds {
    const fn new() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    fn add(&mut self, p: [f64; 3]) {
        for ((lo, hi), v) in self.min.iter_mut().zip(&mut self.max).zip(p) {
            *lo = lo.min(v);
            *hi = hi.max(v);
        }
    }

    fn extent(&self, scale: f64) -> Option<Extent> {
        let finite = scale > 0.0
            && self
                .min
                .iter()
                .chain(&self.max)
                .all(|v| (v * scale).is_finite());
        finite.then(|| Extent {
            min: self.min.map(|v| v * scale),
            max: self.max.map(|v| v * scale),
        })
    }
}

// --- representations and assemblies ---------------------------------------

fn is_shape_rep(records: &[Record]) -> bool {
    records
        .iter()
        .any(|(n, _)| n.ends_with("SHAPE_REPRESENTATION"))
}

fn shape_representations(e: &Entities) -> Vec<u32> {
    // A mapped component is defined in its own local frame. Its placement
    // comes from MAPPED_ITEM, so counting it again at the origin enlarges
    // the box of a translated assembly.
    let mapped: HashSet<_> =
        e.0.keys()
            .filter_map(|&id| {
                let map = as_ref(e.record(id, "MAPPED_ITEM")?.get(1)?)?;
                as_ref(e.record(map, "REPRESENTATION_MAP")?.get(1)?)
            })
            .collect();
    let mut reps: Vec<u32> =
        e.0.iter()
            .filter(|(_, r)| r.len() == 1 && is_shape_rep(r))
            .map(|(&id, _)| id)
            .filter(|id| !mapped.contains(id))
            .collect();
    reps.sort_unstable();
    reps
}

/// Child representation -> its parents, each with the transform from the
/// child's frame to the parent's.
fn parent_links(e: &Entities) -> HashMap<u32, Vec<(u32, Tf)>> {
    let mut parents: HashMap<u32, Vec<(u32, Tf)>> = HashMap::new();
    let mut ids: Vec<u32> = e.0.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let rel = e
            .record(id, "REPRESENTATION_RELATIONSHIP")
            .or_else(|| e.record(id, "SHAPE_REPRESENTATION_RELATIONSHIP"));
        let Some(args) = rel else { continue };
        let (Some(child), Some(parent)) =
            (args.get(2).and_then(as_ref), args.get(3).and_then(as_ref))
        else {
            continue;
        };
        let tf = e
            .record(id, "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION")
            .and_then(|a| a.first())
            .and_then(as_ref)
            .and_then(|t| item_defined_transform(e, t))
            .unwrap_or(Tf::IDENTITY);
        parents.entry(child).or_default().push((parent, tf));
    }
    parents
}

/// `ITEM_DEFINED_TRANSFORMATION(name, description, item_1, item_2)`: the
/// child is placed so that `item_1` lands on `item_2`.
fn item_defined_transform(e: &Entities, id: u32) -> Option<Tf> {
    let args = e.record(id, "ITEM_DEFINED_TRANSFORMATION")?;
    let from = e.placement(as_ref(args.get(2)?)?)?;
    let to = e.placement(as_ref(args.get(3)?)?)?;
    Some(to.then(&from.inverse()))
}

/// Every transform from `rep`'s frame to a root's, one per instance.
fn world_transforms(
    rep: u32,
    parents: &HashMap<u32, Vec<(u32, Tf)>>,
    remaining: &mut usize,
) -> Option<Vec<Tf>> {
    let mut stack = vec![(rep, Tf::IDENTITY, 0)];
    let mut out = Vec::new();
    while let Some((id, local, depth)) = stack.pop() {
        if let Some(links) = parents.get(&id) {
            if depth >= 32 {
                return None;
            }
            *remaining = remaining.checked_sub(links.len())?;
            for &(parent, tf) in links {
                stack.push((parent, tf.then(&local), depth + 1));
            }
        } else {
            out.push(local);
        }
    }
    Some(out)
}

/// Bounds everything reachable from `items` under `tf`.
fn walk(
    e: &Entities,
    items: &[u32],
    tf: &Tf,
    bounds: &mut Bounds,
    depth: u32,
    visits: &mut usize,
) -> Option<()> {
    if depth > 16 {
        return None;
    }
    let mut seen = HashSet::new();
    let mut stack: Vec<u32> = items.to_vec();
    while let Some(id) = stack.pop() {
        *visits = visits.checked_sub(1)?;
        if !seen.insert(id) {
            continue;
        }
        let Some(records) = e.get(id) else { continue };
        if is_shape_rep(records) {
            continue; // placed by its own transforms
        }
        if let Some(args) = e.record(id, "MAPPED_ITEM") {
            mapped_item(e, args, tf, bounds, depth, visits)?;
            continue;
        }
        if let Some(args) = e.record(id, "VERTEX_POINT") {
            if let Some(p) = args.get(1).and_then(as_ref).and_then(|p| e.point(p)) {
                bounds.add(tf.apply(p));
            }
            continue;
        }
        if let Some(args) = e.record(id, "EDGE_CURVE") {
            edge(e, args, tf, bounds);
            stack.extend(args.get(1).and_then(as_ref));
            stack.extend(args.get(2).and_then(as_ref));
            continue;
        }
        if let Some(points) = spline_points(e, id) {
            for p in points.iter().filter_map(|&p| e.point(p)) {
                bounds.add(tf.apply(p));
            }
            continue;
        }
        if let Some(args) = e
            .record(id, "POLY_LOOP")
            .or_else(|| e.record(id, "POLYLINE"))
        {
            for p in args.get(1).map(refs).unwrap_or_default() {
                if let Some(p) = e.point(p) {
                    bounds.add(tf.apply(p));
                }
            }
            continue;
        }
        let skipped = records.iter().any(|(n, _)| {
            matches!(
                n.as_str(),
                "PCURVE"
                    | "DEFINITIONAL_REPRESENTATION"
                    | "CARTESIAN_POINT"
                    | "DIRECTION"
                    | "VECTOR"
                    | "AXIS2_PLACEMENT_3D"
                    | "AXIS1_PLACEMENT"
                    | "LINE"
                    | "PLANE"
                    | "CYLINDRICAL_SURFACE"
                    | "CONICAL_SURFACE"
                    | "SPHERICAL_SURFACE"
                    | "TOROIDAL_SURFACE"
                    | "SURFACE_OF_REVOLUTION"
                    | "SURFACE_OF_LINEAR_EXTRUSION"
                    | "B_SPLINE_SURFACE"
                    | "B_SPLINE_SURFACE_WITH_KNOTS"
                    | "STYLED_ITEM"
            )
        });
        if skipped {
            continue; // surfaces are bounded by their edges
        }
        for (_, args) in records {
            for p in args {
                collect_refs(p, &mut stack);
            }
        }
    }
    Some(())
}

/// `MAPPED_ITEM(name, REPRESENTATION_MAP(origin, rep), target)`.
fn mapped_item(
    e: &Entities,
    args: &[Param],
    tf: &Tf,
    bounds: &mut Bounds,
    depth: u32,
    visits: &mut usize,
) -> Option<()> {
    let map = args.get(1).and_then(as_ref)?;
    let map_args = e.record(map, "REPRESENTATION_MAP")?;
    let origin = map_args
        .first()
        .and_then(as_ref)
        .and_then(|p| e.placement(p));
    let target = args.get(2).and_then(as_ref).and_then(|p| e.placement(p));
    let (Some(origin), Some(target)) = (origin, target) else {
        return None;
    };
    let rep = map_args.get(1).and_then(as_ref)?;
    let items = e
        .simple(rep)
        .and_then(|(_, a)| a.get(1))
        .map(refs)
        .unwrap_or_default();
    let inner = tf.then(&target.then(&origin.inverse()));
    walk(e, &items, &inner, bounds, depth + 1, visits)
}

/// A B-spline curve's control points: index 2 in a simple entity (after the
/// name), index 1 in a complex one (the name sits in `REPRESENTATION_ITEM`).
fn spline_points(e: &Entities, id: u32) -> Option<Vec<u32>> {
    let records = e.get(id)?;
    if records.len() == 1 {
        let (name, args) = records.first()?;
        return name
            .starts_with("B_SPLINE_CURVE")
            .then(|| args.get(2).map(refs).unwrap_or_default());
    }
    e.record(id, "B_SPLINE_CURVE")
        .map(|args| args.get(1).map(refs).unwrap_or_default())
}

/// The 3D curve of an edge, through `SURFACE_CURVE` / `SEAM_CURVE`.
fn edge_curve(e: &Entities, id: u32, depth: u32) -> Option<(u32, &str)> {
    if depth > 4 {
        return None;
    }
    let Some((name, args)) = e.simple(id) else {
        return Some((id, "")); // a complex entity, such as a rational B-spline
    };
    match name.as_str() {
        "SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE" => {
            edge_curve(e, as_ref(args.get(1)?)?, depth + 1)
        }
        other => Some((id, other)),
    }
}

/// `EDGE_CURVE(name, start, end, curve, same_sense)`: the exact extremes of a
/// circle or ellipse arc. Other curves are bounded by their vertices and, for
/// B-splines, their control points (pushed by the caller's walk).
fn edge(ents: &Entities, args: &[Param], tf: &Tf, bounds: &mut Bounds) {
    let Some((curve, kind)) = args
        .get(3)
        .and_then(as_ref)
        .and_then(|c| edge_curve(ents, c, 0))
    else {
        return;
    };
    if let Some(points) = spline_points(ents, curve) {
        for p in points.iter().filter_map(|&p| ents.point(p)) {
            bounds.add(tf.apply(p));
        }
        return;
    }
    let Some(curve_args) = ents.simple(curve).map(|(_, a)| a) else {
        return;
    };
    let (semi_x, semi_y) = match (kind, curve_args.get(2), curve_args.get(3)) {
        ("CIRCLE", Some(Param::Num(radius)), _) => (*radius, *radius),
        ("ELLIPSE", Some(Param::Num(major)), Some(Param::Num(minor))) => (*major, *minor),
        _ => return, // lines and other curves: bounded by their vertices
    };
    let Some(frame) = curve_args
        .get(1)
        .and_then(as_ref)
        .and_then(|p| ents.placement(p))
    else {
        return;
    };
    let frame = tf.then(&frame);
    let centre = frame.t;
    let axis_x = frame.rotate([1.0, 0.0, 0.0]);
    let axis_y = frame.rotate([0.0, 1.0, 0.0]);
    let vertex_angle = |v: Option<&Param>| -> Option<f64> {
        let p = ents.point(as_ref(ents.record(as_ref(v?)?, "VERTEX_POINT")?.get(1)?)?)?;
        let p = tf.apply(p);
        let d = [p[0] - centre[0], p[1] - centre[1], p[2] - centre[2]];
        Some((dot(d, axis_y) / semi_y).atan2(dot(d, axis_x) / semi_x))
    };
    let (start, end) = (args.get(1).and_then(as_ref), args.get(2).and_then(as_ref));
    let mut span = None;
    if start != end {
        if let (Some(mut t1), Some(mut t2)) = (vertex_angle(args.get(1)), vertex_angle(args.get(2)))
        {
            if matches!(args.get(4), Some(Param::Enum(s)) if s == "F") {
                std::mem::swap(&mut t1, &mut t2);
            }
            let s = (t2 - t1).rem_euclid(TAU);
            if s > 1e-12 {
                span = Some((t1, s));
            }
        }
    }
    // Along each world axis the curve is extreme where its derivative is zero.
    for (along_x, along_y) in axis_x.into_iter().zip(axis_y) {
        let first = (semi_y * along_y).atan2(semi_x * along_x);
        for angle in [first, first + PI] {
            let inside =
                span.is_none_or(|(from, sweep)| (angle - from).rem_euclid(TAU) <= sweep + 1e-12);
            if inside {
                let (sin, cos) = angle.sin_cos();
                let (u, v) = (semi_x * cos, semi_y * sin);
                bounds.add([
                    u.mul_add(axis_x[0], v.mul_add(axis_y[0], centre[0])),
                    u.mul_add(axis_x[1], v.mul_add(axis_y[1], centre[1])),
                    u.mul_add(axis_x[2], v.mul_add(axis_y[2], centre[2])),
                ]);
            }
        }
    }
}

#[cfg(test)]
mod tests;
