//! A plate with prepared edges: its section at each height, what its geometry does not allow, its
//! finished body and the tools that cut it.
//!
//! Every setback is linear between two neighbouring levels, so every section corner moves along a
//! straight line there. Lengths and distances are then linear in the height as well, which makes the
//! checks below exact over the whole thickness, not samples of it.

use serde_json::{Map, Value};

use super::mesh::{Mesh, MeshBuilder, counter_clockwise, triangulate, twice_area};
use super::omission::Omission;
use super::parse::parse_edge_preparation;
use super::{EdgePreparation, Face, RecordError};
use crate::render::geom::{
    Vec2, Vec3, add3, dot3, normalized3, point_in_polygon, point_segment_distance, polygon_edges,
    scale3, segments_intersect,
};

/// Levels closer than this in mm are one level.
const SAME_LEVEL: f64 = 1.0e-6;
/// The shortest edge in mm a section may keep.
const SHORTEST_EDGE: f64 = 1.0e-3;
/// Setbacks of collinear neighbours closer than this in mm make no step.
const SAME_SETBACK: f64 = 1.0e-7;
/// Faces nearer than this in mm touch.
const TOUCH: f64 = 1.0e-6;
/// Sine of the turn below which two neighbouring edges are one straight line.
const STRAIGHT: f64 = 1.0e-6;
/// Flat faces that stand for a round hole in the finished body.
const BORE_FACES: usize = 48;
/// How far a cutting tool reaches past the plate, in mm, where there is room.
const OVERSHOOT: f64 = 1.0;

/// How the outline turns at a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Corner {
    Straight,
    Outward,
    Inward,
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    along: Vec2,
    inward: Vec2,
}

/// A hole through the plate for the reach check: a circle swept from `a` to `b` in the plate plane,
/// one point unless its axis is tilted.
#[derive(Debug, Clone)]
pub(super) struct Hole {
    pub id: String,
    pub a: Vec2,
    pub b: Vec2,
    pub radius: f64,
}

impl Hole {
    /// The part of a round hole inside a slab, in the slab's frame with `w` from its mid-plane.
    /// `reach` is how far the hole runs along its axis from `centre`. `None` when it misses the slab
    /// or only touches its face.
    pub fn through(
        id: &str,
        [u, v, w]: Vec3,
        [axis_u, axis_v, axis_w]: Vec3,
        diameter: f64,
        half: f64,
        reach: [f64; 2],
    ) -> Option<Self> {
        // An axis in the slab's plane passes under every edge it points at, when the hole is not
        // wholly above or below the slab.
        let (from, to, radius) = if axis_w.abs() < 1.0e-6 {
            if w.abs() >= half + diameter / 2.0 - TOUCH {
                return None;
            }
            (reach[0].max(-1.0e6), reach[1].min(1.0e6), diameter / 2.0)
        } else {
            let (a, b) = ((-half - w) / axis_w, (half - w) / axis_w);
            (
                a.min(b).max(reach[0]),
                a.max(b).min(reach[1]),
                diameter / 2.0 / axis_w.abs(),
            )
        };
        (to - from > TOUCH).then(|| Self {
            id: id.to_owned(),
            a: [u + axis_u * from, v + axis_v * from],
            b: [u + axis_u * to, v + axis_v * to],
            radius,
        })
    }
}

/// The bolt `holeEffects` through one element: id, centre, unit axis and diameter.
pub(super) fn bolt_holes<'a>(
    operations: &'a [Value],
    target: &'a str,
) -> impl Iterator<Item = (&'a str, Vec3, Vec3, f64)> {
    operations
        .iter()
        .flat_map(|operation| super::records(operation, "instances"))
        .flat_map(|instance| super::records(instance, "holeEffects"))
        .filter(move |effect| effect.get("targetId").and_then(Value::as_str) == Some(target))
        .filter_map(|effect| {
            Some((
                effect.get("id").and_then(Value::as_str).unwrap_or_default(),
                numbers::<3>(effect.get("center"))?,
                numbers::<3>(effect.get("axis")).and_then(normalized3)?,
                effect.get("diameterMm").and_then(Value::as_f64)?,
            ))
        })
}

/// A preparation the plate's geometry does not allow; the edge stays square.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub id: String,
    pub plate: String,
    pub edge: usize,
    pub cause: String,
}

impl LeftOut {
    pub fn message(&self) -> String {
        format!(
            "edge preparation `{}` cannot be made on edge {} of plate `{}`: {}; the edge is left square",
            self.id, self.edge, self.plate, self.cause
        )
    }
}

/// The plate's outline at one height. Outline edge `k` runs from point `edges[k].0` to `edges[k].1`;
/// a step between collinear neighbours adds a point.
struct Section {
    points: Vec<Vec2>,
    edges: Vec<(usize, usize)>,
}

impl Section {
    /// The outline corner each point belongs to.
    fn corners(&self) -> Vec<usize> {
        let mut corners = vec![0; self.points.len()];
        for (corner, (start, _)) in self.edges.iter().enumerate() {
            let before = (corner + self.edges.len() - 1) % self.edges.len();
            corners[*start] = corner;
            corners[self.edges[before].1] = corner;
        }
        corners
    }

    fn edge(&self, edge: usize) -> (Vec2, Vec2) {
        let (start, end) = self.edges[edge];
        (self.points[start], self.points[end])
    }
}

/// Where a section stops being a plate outline: the edges that cause it, those whose length plays a
/// part, and why.
struct Clash {
    edges: Vec<usize>,
    near: Vec<usize>,
    cause: Omission,
}

/// A side of a section as it moves through the thickness: an outline edge, or the step between two
/// collinear ones.
struct Side {
    start: usize,
    end: usize,
    along: Vec2,
    corners: [usize; 2],
    /// The outline edges whose setback moves it.
    edges: Vec<usize>,
}

/// A plate and the edge preparations that are cut in it.
#[derive(Debug, Clone)]
pub struct PlateBody {
    pub id: String,
    pub thickness: f64,
    /// The preparations that are cut, in scene order.
    pub preparations: Vec<EdgePreparation>,
    pub left_out: Vec<LeftOut>,
    origin: Vec3,
    /// `uDir`, `vDir`, `normal`.
    axes: [Vec3; 3],
    outline: Vec<Vec2>,
    edges: Vec<Edge>,
    corners: Vec<Corner>,
    /// +1 when the outline runs counter-clockwise, -1 when it runs clockwise.
    turn: f64,
    /// The plate's own round holes.
    bores: Vec<(Vec2, f64)>,
    /// Every hole a bevel must stay clear of: the bores and the bolt holes.
    holes: Vec<Hole>,
}

fn dot(a: Vec2, b: Vec2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: Vec2, b: Vec2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn sub(a: Vec2, b: Vec2) -> Vec2 {
    [a[0] - b[0], a[1] - b[1]]
}

pub(super) fn numbers<const N: usize>(value: Option<&Value>) -> Option<[f64; N]> {
    let list = value?.as_array().filter(|list| list.len() == N)?;
    let mut numbers = [0.0; N];
    for (slot, number) in numbers.iter_mut().zip(list) {
        *slot = number.as_f64().filter(|number| number.is_finite())?;
    }
    Some(numbers)
}

/// Whether both straight lines `from + (to - from)·x` are at least zero for one `x` in `low..=high`.
fn meet_somewhere(lines: [(f64, f64); 2], mut low: f64, mut high: f64) -> bool {
    for (from, to) in lines {
        let (from, rise) = (from + TOUCH, to - from);
        if rise.abs() <= f64::EPSILON {
            if from < 0.0 {
                return false;
            }
        } else if rise > 0.0 {
            low = low.max(-from / rise);
        } else {
            high = high.min(-from / rise);
        }
    }
    low <= high + 1.0e-12
}

impl PlateBody {
    /// The plate at `path` when it has edge preparations. The sink has already checked the plate
    /// itself; `operations` supplies the bolt holes through it.
    pub(super) fn from_record(
        record: &Value,
        path: &str,
        operations: &[Value],
    ) -> Result<Option<Self>, RecordError> {
        let Some(object) = record.as_object() else {
            return Ok(None);
        };
        let field = format!("{path}.edgePreparations");
        let Some(list) = super::authored(object, "edgePreparations", &field)? else {
            return Ok(None);
        };
        let mut plate = Self::square(object, path)?;
        let mut taken = vec![false; plate.outline.len()];
        for (index, value) in list.iter().enumerate() {
            let path = format!("{field}[{index}]");
            let preparation =
                parse_edge_preparation(value, &path, plate.outline.len(), plate.thickness)?;
            if std::mem::replace(&mut taken[preparation.edge], true) {
                return Err(RecordError::new(
                    format!("{path}.edge"),
                    format!("already has a preparation on edge {}", preparation.edge),
                )
                .about("edge preparation", &preparation.id));
            }
            plate.preparations.push(preparation);
        }
        plate.add_bolt_holes(operations);
        Ok(Some(plate))
    }

    fn square(object: &Map<String, Value>, path: &str) -> Result<Self, RecordError> {
        let missing = |field: &str| RecordError::new(format!("{path}.{field}"), "is not valid");
        let frame = object.get("frame");
        let part = |key: &str| frame.and_then(|frame| frame.get(key));
        let axis = |key: &str| {
            numbers::<3>(part(key))
                .and_then(normalized3)
                .ok_or_else(|| missing(&format!("frame.{key}")))
        };
        let origin = numbers::<3>(part("origin")).ok_or_else(|| missing("frame.origin"))?;
        let axes = [axis("uDir")?, axis("vDir")?, axis("normal")?];
        let thickness = object
            .get("thicknessMm")
            .and_then(Value::as_f64)
            .filter(|thickness| thickness.is_finite() && *thickness > 0.0)
            .ok_or_else(|| missing("thicknessMm"))?;
        let outline = object
            .get("outline")
            .and_then(Value::as_array)
            .and_then(|points| {
                points
                    .iter()
                    .map(|point| numbers::<2>(Some(point)))
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|outline| outline.len() >= 3)
            .ok_or_else(|| missing("outline"))?;
        let turn = twice_area(&outline).signum();
        let edges = polygon_edges(&outline)
            .map(|(a, b)| {
                let delta = sub(b, a);
                let length = delta[0].hypot(delta[1]);
                let along = [delta[0] / length, delta[1] / length];
                Edge {
                    along,
                    inward: [-along[1] * turn, along[0] * turn],
                }
            })
            .collect::<Vec<_>>();
        let corners = (0..edges.len())
            .map(|corner| {
                let before = edges[(corner + edges.len() - 1) % edges.len()];
                let bend = cross(before.along, edges[corner].along) * turn;
                if bend.abs() < STRAIGHT && dot(before.along, edges[corner].along) > 0.0 {
                    Corner::Straight
                } else if bend > 0.0 {
                    Corner::Outward
                } else {
                    Corner::Inward
                }
            })
            .collect();
        let id = object.get("id").and_then(Value::as_str).unwrap_or_default();
        let mut plate = Self {
            id: id.to_owned(),
            thickness,
            preparations: Vec::new(),
            left_out: Vec::new(),
            origin,
            axes,
            outline,
            edges,
            corners,
            turn,
            bores: Vec::new(),
            holes: Vec::new(),
        };
        let holes = object.get("holes").and_then(Value::as_array);
        for (index, hole) in holes.into_iter().flatten().enumerate() {
            let centre = numbers::<2>(hole.get("center").or_else(|| hole.get("uv")))
                .ok_or_else(|| missing(&format!("holes[{index}].center")))?;
            let radius = hole
                .get("diameterMm")
                .and_then(Value::as_f64)
                .ok_or_else(|| missing(&format!("holes[{index}].diameterMm")))?
                / 2.0;
            let id = hole.get("id").and_then(Value::as_str).unwrap_or_default();
            plate.bores.push((centre, radius));
            plate.holes.push(Hole {
                id: id.to_owned(),
                a: centre,
                b: centre,
                radius,
            });
        }
        Ok(plate)
    }

    /// The bolt `holeEffects` through this plate, projected along each bolt's own axis.
    fn add_bolt_holes(&mut self, operations: &[Value]) {
        let holes: Vec<Hole> = bolt_holes(operations, &self.id)
            .filter_map(|(id, centre, axis, diameter)| {
                Hole::through(
                    id,
                    self.local(centre),
                    self.axes.map(|direction| dot3(axis, direction)),
                    diameter,
                    self.thickness / 2.0,
                    [f64::NEG_INFINITY, f64::INFINITY],
                )
            })
            .collect();
        self.holes.extend(holes);
    }

    fn local(&self, point: Vec3) -> Vec3 {
        let from_origin = add3(point, scale3(self.origin, -1.0));
        self.axes.map(|axis| dot3(from_origin, axis))
    }

    /// A point in the plate's frame, `w` from the mid-plane, in world coordinates.
    pub fn world(&self, [u, v, w]: Vec3) -> Vec3 {
        let [along_u, along_v, normal] = self.axes;
        add3(
            self.origin,
            add3(
                add3(scale3(along_u, u), scale3(along_v, v)),
                scale3(normal, w),
            ),
        )
    }

    /// The plate's own frame in the world: its origin on the mid-plane, and `uDir`, `vDir`, `normal`.
    pub fn frame(&self) -> (Vec3, [Vec3; 3]) {
        (self.origin, self.axes)
    }

    /// Whether `id` is one of this plate's preparations, cut or left out.
    pub fn knows(&self, id: &str) -> bool {
        self.preparations.iter().any(|kept| kept.id == id)
            || self.left_out.iter().any(|left| left.id == id)
    }

    pub(super) fn normal(&self) -> Vec3 {
        self.axes[2]
    }

    /// Unit directions of an edge in the world: along it and into the plate.
    pub(super) fn edge_directions(&self, edge: usize) -> (Vec3, Vec3) {
        let world = |direction: Vec2| {
            add3(
                scale3(self.axes[0], direction[0]),
                scale3(self.axes[1], direction[1]),
            )
        };
        (
            world(self.edges[edge].along),
            world(self.edges[edge].inward),
        )
    }

    /// The two ends of an edge at height `w`, in the world.
    pub(super) fn edge_ends(&self, edge: usize, w: f64) -> (Vec3, Vec3) {
        let half = self.thickness / 2.0;
        let w = w.clamp(-half, half);
        let (start, end) = self.section(&self.preparations, w).edge(edge);
        (
            self.world([start[0], start[1], w]),
            self.world([end[0], end[1], w]),
        )
    }

    /// The height of a preparation's root line on one face.
    pub(super) fn root_level(&self, face: Face, depth: f64) -> f64 {
        match face {
            Face::Front => self.thickness / 2.0 - depth,
            Face::Back => depth - self.thickness / 2.0,
        }
    }

    // ───────────────────────────── sections ─────────────────────────────

    fn setback(&self, preparation: &EdgePreparation, w: f64) -> f64 {
        preparation
            .sides()
            .map(|(face, cut)| {
                let root = self.root_level(face, cut.depth);
                cut.setback(match face {
                    Face::Front => w - root,
                    Face::Back => root - w,
                })
            })
            .fold(0.0, f64::max)
    }

    fn setbacks(&self, preparations: &[EdgePreparation], w: f64) -> Vec<f64> {
        let mut setbacks = vec![0.0; self.outline.len()];
        for preparation in preparations {
            setbacks[preparation.edge] = self.setback(preparation, w);
        }
        setbacks
    }

    /// Where the edges before and after a corner meet when moved inward by `before` and `after`.
    fn corner(&self, corner: usize, before: f64, after: f64) -> Vec2 {
        let count = self.outline.len();
        let point = self.outline[corner];
        let n0 = self.edges[(corner + count - 1) % count].inward;
        let n1 = self.edges[corner].inward;
        let det = cross(n0, n1);
        [
            point[0] + (before * n1[1] - after * n0[1]) / det,
            point[1] + (n0[0] * after - n1[0] * before) / det,
        ]
    }

    /// A corner between collinear edges, moved square inward.
    fn inward(&self, corner: usize, setback: f64) -> Vec2 {
        let (point, inward) = (self.outline[corner], self.edges[corner].inward);
        [
            point[0] + inward[0] * setback,
            point[1] + inward[1] * setback,
        ]
    }

    fn section(&self, preparations: &[EdgePreparation], w: f64) -> Section {
        let count = self.outline.len();
        let setbacks = self.setbacks(preparations, w);
        let prepared = |edge: usize| preparations.iter().any(|one| one.edge == edge);
        let mut points = Vec::with_capacity(count);
        let mut spans = Vec::with_capacity(count);
        for corner in 0..count {
            let edge_before = (corner + count - 1) % count;
            let (before, after) = (setbacks[edge_before], setbacks[corner]);
            let first = points.len();
            if self.corners[corner] != Corner::Straight {
                points.push(self.corner(corner, before, after));
            } else if prepared(edge_before) || prepared(corner) {
                let step = self.inward(corner, before);
                points.push(step);
                points.push(if (before - after).abs() < SAME_SETBACK {
                    step
                } else {
                    self.inward(corner, after)
                });
            } else {
                points.push(self.outline[corner]);
            }
            spans.push((first, points.len() - 1));
        }
        let edges = (0..count)
            .map(|edge| (spans[edge].1, spans[(edge + 1) % count].0))
            .collect();
        Section { points, edges }
    }

    /// Every height where a setback changes slope or two collinear neighbours swap over, from the
    /// back face to the front face.
    fn levels(&self, preparations: &[EdgePreparation]) -> Vec<f64> {
        let half = self.thickness / 2.0;
        let mut levels = vec![-half, half];
        for preparation in preparations {
            for (face, cut) in preparation.sides() {
                let root = self.root_level(face, cut.depth);
                levels.extend(cut.heights().map(|h| match face {
                    Face::Front => root + h,
                    Face::Back => root - h,
                }));
            }
        }
        tidy_levels(&mut levels, half);
        let count = self.outline.len();
        let mut crossings = Vec::new();
        for pair in levels.windows(2) {
            let (low, high) = (
                self.setbacks(preparations, pair[0]),
                self.setbacks(preparations, pair[1]),
            );
            for corner in (0..count).filter(|corner| self.corners[*corner] == Corner::Straight) {
                let before = (corner + count - 1) % count;
                let (from, to) = (low[before] - low[corner], high[before] - high[corner]);
                if from * to < 0.0 {
                    crossings.push(pair[0] + (pair[1] - pair[0]) * from / (from - to));
                }
            }
        }
        levels.extend(crossings);
        tidy_levels(&mut levels, half);
        levels
    }

    // ───────────────────────────── what fits ─────────────────────────────

    /// The first place where the section stops being the same polygon.
    fn first_clash(&self, preparations: &[EdgePreparation]) -> Option<Clash> {
        if preparations.is_empty() {
            return None;
        }
        let levels = self.levels(preparations);
        let sections: Vec<Section> = levels
            .iter()
            .map(|w| self.section(preparations, *w))
            .collect();
        sections
            .windows(2)
            .find_map(|pair| self.clash_between(preparations, &pair[0], &pair[1]))
    }

    fn clash_between(
        &self,
        preparations: &[EdgePreparation],
        low: &Section,
        high: &Section,
    ) -> Option<Clash> {
        let count = self.outline.len();
        let moves = |edges: &[usize]| {
            preparations
                .iter()
                .any(|preparation| edges.contains(&preparation.edge))
        };
        let neighbours = |edge: usize| vec![(edge + count - 1) % count, edge, (edge + 1) % count];
        for edge in 0..count {
            let short = [low, high].iter().any(|section| {
                let (start, end) = section.edge(edge);
                dot(sub(end, start), self.edges[edge].along) <= SHORTEST_EDGE
            });
            if short && moves(&neighbours(edge)) {
                return Some(Clash {
                    edges: neighbours(edge),
                    near: Vec::new(),
                    cause: Omission::used_edge(format!("edge {edge} would be used up")),
                });
            }
        }
        // Edges that slid into each other: a point of the section reaching an edge it is not on.
        // Steps between collinear neighbours count as edges too.
        let mut sides: Vec<Side> = (0..count)
            .map(|edge| Side {
                start: low.edges[edge].0,
                end: low.edges[edge].1,
                along: self.edges[edge].along,
                corners: [edge, (edge + 1) % count],
                edges: vec![edge],
            })
            .collect();
        for corner in 0..count {
            let before = (corner + count - 1) % count;
            let (first, last) = (low.edges[before].1, low.edges[corner].0);
            if first != last {
                let along = self.edges[corner].inward;
                let rise = |section: &Section| {
                    dot(sub(section.points[last], section.points[first]), along)
                };
                let along = if rise(low) + rise(high) < 0.0 {
                    [-along[0], -along[1]]
                } else {
                    along
                };
                sides.push(Side {
                    start: first,
                    end: last,
                    along,
                    corners: [corner, corner],
                    edges: vec![before, corner],
                });
            }
        }
        for (index, corner) in low.corners().into_iter().enumerate() {
            let before = (corner + count - 1) % count;
            for side in &sides {
                if side.corners.contains(&corner) {
                    continue;
                }
                let mut edges = vec![before, corner];
                edges.extend(&side.edges);
                let near: Vec<usize> = side
                    .edges
                    .iter()
                    .flat_map(|edge| neighbours(*edge))
                    .collect();
                if !moves(&edges) && !moves(&near) {
                    continue;
                }
                let at = |section: &Section| {
                    let start = section.points[side.start];
                    let from = sub(section.points[index], start);
                    let length = dot(sub(section.points[side.end], start), side.along);
                    let run = dot(from, side.along);
                    (cross(side.along, from), run, length - run)
                };
                let ((d0, run0, rest0), (d1, run1, rest1)) = (at(low), at(high));
                let (from, to) = if d0.abs() <= TOUCH && d1.abs() <= TOUCH {
                    (0.0, 1.0)
                } else if d0 * d1 <= 0.0 || d0.abs() <= TOUCH || d1.abs() <= TOUCH {
                    let place = (d0 / (d0 - d1)).clamp(0.0, 1.0);
                    (place, place)
                } else {
                    continue;
                };
                if meet_somewhere([(run0, run1), (rest0, rest1)], from, to) {
                    return Some(Clash {
                        cause: Omission::across_plate(format!(
                            "it would meet edge {} across the plate",
                            side.edges[0]
                        )),
                        edges,
                        near,
                    });
                }
            }
        }
        None
    }

    /// The preparations to leave out for a clash: those impossible on their own, else those that
    /// are only possible without each other.
    fn culprits(&self, clash: &Clash) -> Vec<LeftOut> {
        let on = |edges: &[usize]| -> Vec<EdgePreparation> {
            self.preparations
                .iter()
                .filter(|kept| edges.contains(&kept.edge))
                .cloned()
                .collect()
        };
        let mut involved = on(&clash.edges);
        if involved.is_empty() {
            involved = on(&clash.near);
        }
        if involved.is_empty() {
            involved.clone_from(&self.preparations);
        }
        let alone: Vec<LeftOut> = involved
            .iter()
            .filter_map(|one| {
                self.first_clash(std::slice::from_ref(one))
                    .map(|own| self.left_out(one, own.cause))
            })
            .collect();
        if !alone.is_empty() {
            return alone;
        }
        let decisive: Vec<EdgePreparation> = involved
            .iter()
            .filter(|one| {
                let others: Vec<EdgePreparation> = involved
                    .iter()
                    .filter(|other| other.edge != one.edge)
                    .cloned()
                    .collect();
                self.first_clash(&others).is_none()
            })
            .cloned()
            .collect();
        let together = if decisive.len() > 1 && self.first_clash(&involved).is_some() {
            decisive
        } else {
            involved
        };
        together
            .iter()
            .map(|one| {
                let others = together
                    .iter()
                    .filter(|other| other.edge != one.edge)
                    .map(|other| format!("`{}`", other.id))
                    .collect::<Vec<_>>();
                let mut cause = clash.cause.clone();
                if !others.is_empty() {
                    cause
                        .message
                        .push_str(&format!(" together with {}", others.join(", ")));
                }
                self.left_out(one, cause)
            })
            .collect()
    }

    fn left_out(&self, preparation: &EdgePreparation, cause: Omission) -> LeftOut {
        LeftOut {
            id: preparation.id.clone(),
            plate: self.id.clone(),
            edge: preparation.edge,
            cause: cause.message,
        }
    }

    /// The first hole that reaches the steel a preparation removes.
    fn hole_in_the_way(&self, preparation: &EdgePreparation) -> Option<&Hole> {
        let edge = preparation.edge;
        let (a, b) = (
            self.outline[edge],
            self.outline[(edge + 1) % self.outline.len()],
        );
        let zones: Vec<[Vec2; 4]> = self
            .levels(&self.preparations)
            .into_iter()
            .filter(|w| self.setback(preparation, *w) > 0.0)
            .map(|w| {
                let (start, end) = self.section(&self.preparations, w).edge(edge);
                [a, b, end, start]
            })
            .collect();
        self.holes.iter().find(|hole| {
            zones
                .iter()
                .any(|zone| reaches(hole.a, hole.b, zone) <= hole.radius + TOUCH)
        })
    }

    /// Leave out what the geometry does not allow, one cause at a time, until the rest is possible.
    /// A preparation left out changes its neighbours' mitres, so everything is checked again.
    pub(super) fn settle(&mut self) {
        loop {
            let gone = match self.first_clash(&self.preparations) {
                Some(clash) => self.culprits(&clash),
                None => self
                    .preparations
                    .iter()
                    .filter_map(|one| {
                        self.hole_in_the_way(one).map(|hole| {
                            self.left_out(
                                one,
                                Omission::hole(format!(
                                    "hole `{}` reaches the steel it removes",
                                    hole.id
                                )),
                            )
                        })
                    })
                    .collect(),
            };
            if gone.is_empty() {
                break;
            }
            self.preparations
                .retain(|kept| !gone.iter().any(|left| left.edge == kept.edge));
            self.left_out.extend(gone);
        }
        if !self.preparations.is_empty() && self.mesh().is_none() {
            let cause = "the plate's faces cannot be split into triangles around its holes";
            for one in std::mem::take(&mut self.preparations) {
                let left = self.left_out(&one, Omission::plate_mesh(cause));
                self.left_out.push(left);
            }
        }
    }

    // ───────────────────────────── bodies ─────────────────────────────

    /// The finished plate with its round holes, in the plate's frame. `None` only when a face cannot
    /// be split into triangles.
    pub fn mesh(&self) -> Option<Mesh> {
        let half = self.thickness / 2.0;
        let mut builder = MeshBuilder::default();
        let rings: Vec<Vec<Vec3>> = self
            .levels(&self.preparations)
            .into_iter()
            .map(|w| {
                let mut points = self.section(&self.preparations, w).points;
                if self.turn < 0.0 {
                    points.reverse();
                }
                points.into_iter().map(|[u, v]| [u, v, w]).collect()
            })
            .collect();
        for pair in rings.windows(2) {
            builder.walls(&pair[0], &pair[1]);
        }
        let bores: Vec<Vec<Vec2>> = self
            .bores
            .iter()
            .map(|(centre, radius)| {
                (0..BORE_FACES)
                    .map(|face| {
                        let at = std::f64::consts::TAU * (face as f64 + 0.5) / BORE_FACES as f64;
                        [centre[0] + radius * at.cos(), centre[1] + radius * at.sin()]
                    })
                    .collect()
            })
            .collect();
        for bore in &bores {
            // Clockwise, because the steel is outside the hole.
            let ring =
                |w: f64| -> Vec<Vec3> { bore.iter().rev().map(|[u, v]| [*u, *v, w]).collect() };
            builder.walls(&ring(-half), &ring(half));
        }
        for (ring, w) in [(rings.first()?, -half), (rings.last()?, half)] {
            let mut outer: Vec<Vec2> = ring.iter().map(|[u, v, _]| [*u, *v]).collect();
            outer.dedup();
            if outer.first() == outer.last() {
                outer.pop();
            }
            for [a, b, c] in triangulate(&outer, &bores)? {
                let [a, b, c] = [a, b, c].map(|[u, v]| [u, v, w]);
                if w > 0.0 {
                    builder.triangle(a, b, c);
                } else {
                    builder.triangle(a, c, b);
                }
            }
        }
        Some(builder.finish())
    }

    /// The closed body that cuts one side of a preparation, in the plate's frame. It reaches past
    /// the plate everywhere except where it must stop: on the mitre with a neighbour prepared on the
    /// same face, and on the neighbour's own face at an inward corner.
    pub fn cutting_tool(&self, preparation: &EdgePreparation, face: Face) -> Option<Mesh> {
        let cut = preparation.side(face)?;
        let root = self.root_level(face, cut.depth);
        let up = match face {
            Face::Front => 1.0,
            Face::Back => -1.0,
        };
        let reach = self.tool_reach();
        let mut levels: Vec<f64> = self
            .levels(&self.preparations)
            .into_iter()
            .filter(|w| (w - root) * up >= -SAME_LEVEL)
            .collect();
        if up < 0.0 {
            levels.reverse();
        }
        let mut bodies: Vec<[Vec3; 4]> = levels
            .iter()
            .map(|w| {
                self.tool_ring(preparation.edge, face, *w, reach)
                    .map(|[u, v]| [u, v, *w])
            })
            .collect();
        let top = bodies.last().copied()?;
        bodies.push(top.map(|[u, v, w]| [u, v, w + up * reach]));

        // Ring points: inner start, inner end, outer end, outer start.
        let mut builder = MeshBuilder::default();
        let outward = self.turn * up < 0.0;
        let mut face_of = |corners: [Vec3; 4], first_diagonal: bool| {
            if outward {
                builder.quad(corners, first_diagonal);
            } else {
                let [a, b, c, d] = corners;
                builder.quad([d, c, b, a], !first_diagonal);
            }
        };
        for pair in bodies.windows(2) {
            let (low, high) = (pair[0], pair[1]);
            for index in 0..4 {
                let next = (index + 1) % 4;
                // Both tools on a mitre split it along the same line, from the lower inner point.
                face_of([low[index], low[next], high[next], high[index]], index != 3);
            }
        }
        let first = bodies[0];
        let last = bodies[bodies.len() - 1];
        face_of([first[3], first[2], first[1], first[0]], true);
        face_of(last, true);
        Some(builder.finish())
    }

    /// How far this plate's tools reach past it: less than [`OVERSHOOT`] only where a tool would
    /// otherwise cut another part of the same plate. One figure for all of them, because two tools
    /// share the end they have on a mitre.
    fn tool_reach(&self) -> f64 {
        let levels = self.levels(&self.preparations);
        let clear = |reach: f64| {
            self.preparations.iter().all(|one| {
                one.sides().all(|(face, _)| {
                    levels.iter().all(|w| {
                        let ring = self.tool_ring(one.edge, face, *w, reach);
                        self.is_clear_of_others(one.edge, &ring)
                    })
                })
            })
        };
        let mut reach = OVERSHOOT;
        for _ in 0..20 {
            if clear(reach) {
                break;
            }
            reach /= 2.0;
        }
        reach
    }

    fn tool_ring(&self, edge: usize, face: Face, w: f64, reach: f64) -> [Vec2; 4] {
        let count = self.outline.len();
        let setbacks = self.setbacks(&self.preparations, w);
        let own = setbacks[edge];
        let shares_mitre = |other: usize| {
            self.preparations
                .iter()
                .any(|one| one.edge == other && one.side(face).is_some())
        };
        // The inner and the outer point at a corner, `other` being the edge across it.
        let end = |corner: usize, other: usize| -> [Vec2; 2] {
            let meet = |own: f64, theirs: f64| {
                if other == corner {
                    self.corner(corner, own, theirs)
                } else {
                    self.corner(corner, theirs, own)
                }
            };
            match self.corners[corner] {
                Corner::Straight => [self.inward(corner, own), self.inward(corner, -reach)],
                Corner::Outward if shares_mitre(other) => {
                    [meet(own, setbacks[other]), meet(-reach, -reach)]
                }
                Corner::Outward => [meet(own, -reach), meet(-reach, -reach)],
                Corner::Inward => [meet(own, setbacks[other]), meet(-reach, setbacks[other])],
            }
        };
        let after = (edge + 1) % count;
        let [inner_start, outer_start] = end(edge, (edge + count - 1) % count);
        let [inner_end, outer_end] = end(after, after);
        [inner_start, inner_end, outer_end, outer_start]
    }

    /// Whether a tool ring touches no outline edge besides its own and the two next to it.
    fn is_clear_of_others(&self, edge: usize, ring: &[Vec2; 4]) -> bool {
        let count = self.outline.len();
        let own = [(edge + count - 1) % count, edge, (edge + 1) % count];
        polygon_edges(&self.outline)
            .enumerate()
            .filter(|(other, _)| !own.contains(other))
            .all(|(_, (a, b))| reaches(a, b, ring) > TOUCH)
    }
}

/// Sorted, without repeats, and running exactly from face to face.
fn tidy_levels(levels: &mut Vec<f64>, half: f64) {
    levels.sort_by(f64::total_cmp);
    levels.dedup_by(|next, kept| *next - *kept <= SAME_LEVEL);
    if let Some(first) = levels.first_mut() {
        *first = -half;
    }
    if let Some(last) = levels.last_mut() {
        *last = half;
    }
}

/// The distance from the segment `a`-`b` to a quad, zero when it is inside or crosses it.
pub(super) fn reaches(a: Vec2, b: Vec2, quad: &[Vec2; 4]) -> f64 {
    let ring = counter_clockwise(quad.to_vec());
    if point_in_polygon(a, &ring)
        || point_in_polygon(b, &ring)
        || polygon_edges(&ring).any(|(c, d)| segments_intersect(a, b, c, d))
    {
        return 0.0;
    }
    polygon_edges(&ring)
        .flat_map(|(c, d)| {
            [
                point_segment_distance(a, c, d),
                point_segment_distance(b, c, d),
                point_segment_distance(c, a, b),
            ]
        })
        .fold(f64::INFINITY, f64::min)
}
