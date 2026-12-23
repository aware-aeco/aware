//! Closed triangle bodies for bevelled plates, their cutting tools and groove welds, and the ring
//! triangulation their flat ends need.

use std::collections::HashMap;

use crate::render::geom::{Vec2, Vec3, cross2, polygon_edges, segments_intersect};

/// Cross products at or below this (mm²) are flat: such a corner is no ear and such a triangle no
/// triangle.
const FLAT: f64 = 1.0e-9;

/// A closed, outward-facing triangle body. Vertices are shared, so a gap shows as an edge used once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[usize; 3]>,
}

/// Collects triangles by position, so faces that meet share their vertices and a face that has
/// collapsed to a line is dropped.
#[derive(Default)]
pub(super) struct MeshBuilder {
    mesh: Mesh,
    known: HashMap<[u64; 3], usize>,
}

impl MeshBuilder {
    pub fn vertex(&mut self, point: Vec3) -> usize {
        // `+ 0.0` turns -0.0 into 0.0, which would otherwise be a second vertex at one place.
        let key = point.map(|value| (value + 0.0).to_bits());
        if let Some(index) = self.known.get(&key) {
            return *index;
        }
        let index = self.mesh.positions.len();
        self.mesh.positions.push(point.map(|value| value + 0.0));
        self.known.insert(key, index);
        index
    }

    pub fn triangle(&mut self, a: Vec3, b: Vec3, c: Vec3) {
        let triangle = [self.vertex(a), self.vertex(b), self.vertex(c)];
        if triangle[0] != triangle[1] && triangle[1] != triangle[2] && triangle[2] != triangle[0] {
            self.mesh.triangles.push(triangle);
        }
    }

    /// The quad `corners`, in order, split along its first diagonal or its second.
    pub fn quad(&mut self, corners: [Vec3; 4], first_diagonal: bool) {
        let [a, b, c, d] = corners;
        if first_diagonal {
            self.triangle(a, b, c);
            self.triangle(a, c, d);
        } else {
            self.triangle(b, c, d);
            self.triangle(b, d, a);
        }
    }

    /// The side walls between two rings with the same number of points, counter-clockwise seen from
    /// the `upper` side.
    pub fn walls(&mut self, lower: &[Vec3], upper: &[Vec3]) {
        for index in 0..lower.len() {
            let next = (index + 1) % lower.len();
            self.quad([lower[index], lower[next], upper[next], upper[index]], true);
        }
    }

    pub fn finish(self) -> Mesh {
        self.mesh
    }
}

/// Twice the signed area of a ring, positive when it runs counter-clockwise.
pub(super) fn twice_area(ring: &[Vec2]) -> f64 {
    polygon_edges(ring)
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum()
}

/// `ring` running counter-clockwise, reversed when it did not.
pub(super) fn counter_clockwise(mut ring: Vec<Vec2>) -> Vec<Vec2> {
    if twice_area(&ring) < 0.0 {
        ring.reverse();
    }
    ring
}

/// The area inside `outer` less `holes` as counter-clockwise triangles, using only the points given
/// (points on a straight line included, so neighbouring faces meet vertex to vertex). `None` when
/// the rings cross or touch.
pub(super) fn triangulate(outer: &[Vec2], holes: &[Vec<Vec2>]) -> Option<Vec<[Vec2; 3]>> {
    let mut points = counter_clockwise(outer.to_vec());
    let mut merged: Vec<usize> = (0..points.len()).collect();
    let mut waiting = Vec::with_capacity(holes.len());
    for hole in holes {
        let start = points.len();
        let mut ring = counter_clockwise(hole.clone());
        ring.reverse();
        points.extend(ring);
        waiting.push((start..points.len()).collect::<Vec<usize>>());
    }
    let wanted =
        twice_area(outer).abs() - holes.iter().map(|hole| twice_area(hole).abs()).sum::<f64>();

    // Each hole is joined to the ring by a double edge. One that sees only other holes waits until
    // one of those has been joined.
    let mut joined = vec![false; points.len()];
    while !waiting.is_empty() {
        let (index, at, from) = waiting.iter().enumerate().find_map(|(index, hole)| {
            bridge(&points, &merged, hole, &waiting, &joined).map(|(at, from)| (index, at, from))
        })?;
        let hole = waiting.remove(index);
        let corner = merged[at];
        joined[corner] = true;
        joined[hole[from]] = true;
        let rest = merged.split_off(at + 1);
        merged.extend(&hole[from..]);
        merged.extend(&hole[..=from]);
        merged.push(corner);
        merged.extend(rest);
    }

    let mut triangles = Vec::with_capacity(merged.len());
    while merged.len() > 3 {
        let count = merged.len();
        let ear = (0..count).find(|&tip| {
            let corners = [
                merged[(tip + count - 1) % count],
                merged[tip],
                merged[(tip + 1) % count],
            ];
            let [a, b, c] = corners.map(|corner| points[corner]);
            cross2(a, b, c) > FLAT
                && !merged.iter().any(|vertex| {
                    let p = points[*vertex];
                    !corners.contains(vertex)
                        && cross2(a, b, p) >= -FLAT
                        && cross2(b, c, p) >= -FLAT
                        && cross2(c, a, p) >= -FLAT
                })
        })?;
        triangles.push(
            [
                merged[(ear + count - 1) % count],
                merged[ear],
                merged[(ear + 1) % count],
            ]
            .map(|corner| points[corner]),
        );
        merged.remove(ear);
    }
    let last = [merged[0], merged[1], merged[2]].map(|corner| points[corner]);
    if cross2(last[0], last[1], last[2]) <= FLAT {
        return None;
    }
    triangles.push(last);
    let covered: f64 = triangles.iter().map(|[a, b, c]| cross2(*a, *b, *c)).sum();
    ((covered - wanted).abs() <= wanted * 1.0e-6).then_some(triangles)
}

/// The shortest free sight line from `ring` to `hole`: the place in each. A vertex already used by a
/// join is skipped, because it appears twice in the ring and only one of the two is the right one.
fn bridge(
    points: &[Vec2],
    ring: &[usize],
    hole: &[usize],
    waiting: &[Vec<usize>],
    joined: &[bool],
) -> Option<(usize, usize)> {
    let mut candidates = Vec::with_capacity(ring.len() * hole.len());
    for (at, a) in ring.iter().enumerate().filter(|(_, a)| !joined[**a]) {
        for (from, b) in hole.iter().enumerate().filter(|(_, b)| !joined[**b]) {
            let (p, q) = (points[*a], points[*b]);
            candidates.push(((p[0] - q[0]).hypot(p[1] - q[1]), at, from));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates.into_iter().find_map(|(_, at, from)| {
        let (a, b) = (ring[at], hole[from]);
        let blocked = std::iter::once(ring)
            .chain(waiting.iter().map(Vec::as_slice))
            .any(|other| {
                (0..other.len()).any(|index| {
                    let (c, d) = (other[index], other[(index + 1) % other.len()]);
                    ![c, d].contains(&a)
                        && ![c, d].contains(&b)
                        && segments_intersect(points[a], points[b], points[c], points[d])
                })
            });
        (!blocked).then_some((at, from))
    })
}
