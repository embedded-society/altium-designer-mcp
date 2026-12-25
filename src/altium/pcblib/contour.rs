//! Planar tests for custom pad copper. Boundaries count as electrical contact.
use super::{Region, Vertex};

const EPS: f64 = 1e-6;

impl Vertex {
    /// PCB coordinates are bounded, so squaring their differences is safe.
    /// Avoid libm's `hypot`, which binds to `GLIBC_2.35` on the release runner.
    pub(crate) fn distance_to(self, other: Self) -> f64 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        dx.mul_add(dx, dy * dy).sqrt()
    }
}

fn edges(points: &[Vertex]) -> impl Iterator<Item = (Vertex, Vertex)> + '_ {
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
}

fn side(a: Vertex, b: Vertex, p: Vertex) -> f64 {
    (b.x - a.x).mul_add(p.y - a.y, -((b.y - a.y) * (p.x - a.x)))
}

fn on_edge(a: Vertex, b: Vertex, p: Vertex) -> bool {
    p.x >= a.x.min(b.x) - EPS
        && p.x <= a.x.max(b.x) + EPS
        && p.y >= a.y.min(b.y) - EPS
        && p.y <= a.y.max(b.y) + EPS
        && side(a, b, p).abs() <= EPS * a.distance_to(b)
}

fn crosses((a, b): (Vertex, Vertex), (c, d): (Vertex, Vertex)) -> bool {
    on_edge(a, b, c)
        || on_edge(a, b, d)
        || on_edge(c, d, a)
        || on_edge(c, d, b)
        || ((side(a, b, c) > 0.0) != (side(a, b, d) > 0.0)
            && (side(c, d, a) > 0.0) != (side(c, d, b) > 0.0))
}

fn distance_to_segment(p: Vertex, a: Vertex, b: Vertex) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length_squared = dx.mul_add(dx, dy * dy);
    if length_squared <= EPS * EPS {
        return p.distance_to(a);
    }
    let projection = ((p.x - a.x).mul_add(dx, (p.y - a.y) * dy) / length_squared).clamp(0.0, 1.0);
    p.distance_to(Vertex {
        x: dx.mul_add(projection, a.x),
        y: dy.mul_add(projection, a.y),
    })
}

// Even-odd fill is independent of the winding Altium chose for each contour.
fn inside(points: &[Vertex], p: Vertex) -> bool {
    let mut hit = false;
    for (a, b) in edges(points) {
        if (a.y > p.y) != (b.y > p.y) && (side(a, b, p) > 0.0) == (b.y > a.y) {
            hit = !hit;
        }
    }
    hit
}

impl Region {
    pub(crate) fn contours(&self) -> impl Iterator<Item = &[Vertex]> {
        std::iter::once(self.vertices.as_slice()).chain(self.holes.iter().map(Vec::as_slice))
    }

    pub(crate) fn contains_copper(&self, point: Vertex) -> bool {
        self.contours()
            .flat_map(edges)
            .any(|(a, b)| on_edge(a, b, point))
            || (inside(&self.vertices, point) && !self.holes.iter().any(|hole| inside(hole, point)))
    }

    pub(crate) fn bounds(&self) -> (f64, f64, f64, f64) {
        self.vertices.iter().fold(
            (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ),
            |(l, b, r, t), v| (l.min(v.x), b.min(v.y), r.max(v.x), t.max(v.y)),
        )
    }

    pub(crate) fn contacts(&self, other: &Self) -> bool {
        self.vertices
            .first()
            .is_some_and(|&p| other.contains_copper(p))
            || other
                .vertices
                .first()
                .is_some_and(|&p| self.contains_copper(p))
            || self
                .contours()
                .flat_map(edges)
                .any(|a| other.contours().flat_map(edges).any(|b| crosses(a, b)))
    }

    pub(crate) fn touches_track(&self, track: &super::Track) -> bool {
        let a = Vertex {
            x: track.x1,
            y: track.y1,
        };
        let b = Vertex {
            x: track.x2,
            y: track.y2,
        };
        let radius = track.width / 2.0 + EPS;
        self.contains_copper(a)
            || self.contours().flat_map(edges).any(|(c, d)| {
                crosses((a, b), (c, d))
                    || distance_to_segment(a, c, d) <= radius
                    || distance_to_segment(b, c, d) <= radius
                    || distance_to_segment(c, a, b) <= radius
            })
    }

    pub(crate) fn check_polygon(&self) -> Result<(), String> {
        let n: usize = self.contours().map(<[_]>::len).sum();
        if n > 4096 {
            return Err("A custom pad polygon is limited to 4096 vertices including holes".into());
        }
        for (i, ring) in self.contours().enumerate() {
            if ring.len() < 3 {
                return Err("A polygon needs at least three vertices".into());
            }
            let mut area = 0.0;
            for (j, (a, b)) in edges(ring).enumerate() {
                if a.distance_to(b) <= EPS {
                    return Err("Duplicate adjacent vertices in custom pad polygon".into());
                }
                area += a.x.mul_add(b.y, -(b.x * a.y));
                for (k, edge) in edges(ring).enumerate().skip(j + 2) {
                    if !(j == 0 && k == ring.len() - 1) && crosses((a, b), edge) {
                        return Err("Self-intersecting custom pad polygon".into());
                    }
                }
            }
            if !area.is_finite() || area.abs() < EPS * EPS {
                return Err("Custom pad contour has zero or invalid area".into());
            }
            if i == 0 {
                continue;
            }
            if !inside(&self.vertices, ring[0])
                || self.contours().take(i).enumerate().any(|(j, previous)| {
                    (j > 0 && (inside(previous, ring[0]) || inside(ring, previous[0])))
                        || edges(previous).any(|a| edges(ring).any(|b| crosses(a, b)))
                })
            {
                return Err("Custom pad holes must be inside the outline and disjoint".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_cover_the_pcb_range_and_degenerate_tracks() {
        let a = Vertex {
            x: -5000.0,
            y: -5000.0,
        };
        let b = Vertex {
            x: 1000.0,
            y: 3000.0,
        };
        assert!((a.distance_to(b) - 10_000.0).abs() < EPS);
        assert!((distance_to_segment(a, b, b) - 10_000.0).abs() < EPS);
        assert!(distance_to_segment(a, a, b).abs() < EPS);
        let origin = Vertex { x: 0.0, y: 0.0 };
        let near = Vertex {
            x: 0.000_001,
            y: 0.000_001,
        };
        assert!(origin.distance_to(near) > EPS);
        assert!(origin.distance_to(near) < 0.000_003);
    }
}
