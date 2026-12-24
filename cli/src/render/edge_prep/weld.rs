//! The solid of a groove weld: its cross-section, and the sweep of that section along the path with
//! mitred corners.
//!
//! Section coordinates are `[x, d]`: `x` across the joint from the middle of the root opening
//! towards the secondary part, `d` into the joint from the arrow side's surface.

use super::mesh::{Mesh, MeshBuilder, counter_clockwise, triangulate};
use super::{GrooveWeld, Note, Part, SideKind, WeldFace, WeldSide};
use crate::render::geom::{Vec2, Vec3, add3, cross3, dot3, normalized3, scale3};

/// Lengths in mm at or below this enclose nothing.
const NO_WIDTH: f64 = 1.0e-9;
/// Depths closer than this in mm are one depth.
const SAME_DEPTH: f64 = 1.0e-6;

/// One stretch of the section between two depths: its main and secondary faces from top to bottom.
struct Piece {
    from: f64,
    to: f64,
    main: Vec<Vec2>,
    secondary: Vec<Vec2>,
}

impl Piece {
    fn has_width(&self) -> bool {
        self.main
            .iter()
            .chain(&self.secondary)
            .any(|point| point[0].abs() > NO_WIDTH)
    }
}

/// Unit direction of a path segment.
pub(super) fn along(weld: &GrooveWeld, segment: usize) -> Vec3 {
    let (start, end) = (weld.path[segment], weld.path[weld.segment_end(segment)]);
    // Segments without length were refused when the weld was read.
    normalized3(add3(end, scale3(start, -1.0))).unwrap_or_default()
}

/// Where the section point `[x, d]` of a segment lies at the segment's start or end: on the mitre
/// with the next segment, or square to the path at an open end.
pub(super) fn end_point(weld: &GrooveWeld, segment: usize, end: bool, [x, d]: Vec2) -> Vec3 {
    let segments = weld.segments();
    let point = weld.path[if end {
        weld.segment_end(segment)
    } else {
        segment
    }];
    let offset = add3(
        scale3(weld.across[segment], x),
        scale3(weld.into[segment], d),
    );
    let open = !weld.closed && segment == if end { segments - 1 } else { 0 };
    if open {
        return add3(point, offset);
    }
    let neighbour = if end {
        (segment + 1) % segments
    } else {
        (segment + segments - 1) % segments
    };
    let own = along(weld, segment);
    let mitre = add3(own, along(weld, neighbour));
    let slide = -dot3(offset, mitre) / dot3(own, mitre);
    add3(point, add3(offset, scale3(own, slide)))
}

/// One face of a groove from the shallow end to the deep end, seen from the arrow side.
fn groove_face(side: &WeldSide, face: WeldFace, part: Part, weld: &GrooveWeld) -> Vec<Vec2> {
    let x = part.sign() * weld.root_opening / 2.0;
    let (depth, thickness) = (side.depth(), weld.joint_thickness);
    let place = |h: f64, setback: f64| {
        let d = match face {
            WeldFace::Arrow => depth - h,
            WeldFace::Other => thickness - depth + h,
        };
        [x + part.sign() * setback, d]
    };
    let mut points: Vec<Vec2> = match side.slope(part) {
        Some(cut) => cut.stations.iter().map(|[h, s]| place(*h, *s)).collect(),
        None => vec![place(0.0, 0.0), place(depth, 0.0)],
    };
    if face == WeldFace::Arrow {
        points.reverse();
    }
    points
}

/// The bodies of the section, and a note for every part of it that encloses nothing.
pub(super) fn sections(weld: &GrooveWeld) -> (Vec<Vec<Vec2>>, Vec<Note>) {
    let half = weld.root_opening / 2.0;
    let thickness = weld.joint_thickness;
    let depth = |face| weld.side(face).map_or(0.0, WeldSide::depth);
    let (top, bottom) = (depth(WeldFace::Arrow), thickness - depth(WeldFace::Other));

    let mut pieces: Vec<(Piece, String)> = Vec::with_capacity(3);
    for (face, side) in weld.sides() {
        if let SideKind::Groove { depth, .. } = side.kind {
            let (from, to) = match face {
                WeldFace::Arrow => (0.0, depth),
                WeldFace::Other => (thickness - depth, thickness),
            };
            let piece = Piece {
                from,
                to,
                main: groove_face(side, face, Part::Main, weld),
                secondary: groove_face(side, face, Part::Secondary, weld),
            };
            pieces.push((piece, format!("the {} side groove", face.name())));
        }
    }
    if weld.complete && bottom - top > SAME_DEPTH {
        let piece = Piece {
            from: top,
            to: bottom,
            main: vec![[-half, top], [-half, bottom]],
            secondary: vec![[half, top], [half, bottom]],
        };
        pieces.push((piece, "the root zone".to_owned()));
    }
    pieces.sort_by(|(a, _), (b, _)| a.from.total_cmp(&b.from));

    let mut notes = Vec::new();
    let mut bodies: Vec<Piece> = Vec::new();
    for (piece, name) in pieces {
        if !piece.has_width() {
            notes.push(Note {
                code: "groove-zero-volume",
                message: format!("{name} has no volume, because the root opening is 0"),
            });
            continue;
        }
        match bodies.last_mut() {
            Some(body)
                if (body.to - piece.from).abs() <= SAME_DEPTH && weld.root_opening > NO_WIDTH =>
            {
                body.to = piece.to;
                body.main.extend(piece.main);
                body.secondary.extend(piece.secondary);
            }
            _ => bodies.push(piece),
        }
    }

    // A fillet stands on the weld where the weld reaches that surface, and is a body of its own
    // where it does not.
    let setback =
        |side: &WeldSide, part| side.slope(part).map_or(0.0, |cut| cut.setback(cut.depth));
    let fillet = |face: WeldFace| {
        let side = weld.side(face)?;
        Some((-half - setback(side, Part::Main), side.leg()?))
    };
    let mut rings = Vec::with_capacity(bodies.len() + 2);
    let last = bodies.len().saturating_sub(1);
    let (mut arrow, mut other) = (fillet(WeldFace::Arrow), fillet(WeldFace::Other));
    for (index, body) in bodies.into_iter().enumerate() {
        let at_arrow = index == 0 && body.from.abs() <= SAME_DEPTH;
        let at_other = index == last && (body.to - thickness).abs() <= SAME_DEPTH;
        let mut ring = body.secondary;
        if at_other && let Some((x, leg)) = other.take() {
            ring.extend([[x + leg, thickness], [x, thickness + leg]]);
        }
        ring.extend(body.main.into_iter().rev());
        if at_arrow && let Some((x, leg)) = arrow.take() {
            ring.extend([[x, -leg], [x + leg, 0.0]]);
        }
        rings.push(ring);
    }
    if let Some((x, leg)) = arrow {
        rings.push(vec![[x, 0.0], [x + leg, 0.0], [x, -leg]]);
    }
    if let Some((x, leg)) = other {
        rings.push(vec![
            [x, thickness],
            [x + leg, thickness],
            [x, thickness + leg],
        ]);
    }
    for (face, side) in weld.sides() {
        // On its face the fillet starts where the main part's surface ends, at the top of any slope, and
        // the secondary part's surface starts at the top of that part's slope. The leg has both to cross.
        let (main, secondary) = (setback(side, Part::Main), setback(side, Part::Secondary));
        let gap = weld.root_opening + main + secondary;
        if let Some(leg) = side.leg()
            && leg <= gap + SAME_DEPTH
        {
            let rounded = |value: f64| (value * 100.0).round() / 100.0;
            let slopes: String = [("main", main), ("secondary", secondary)]
                .into_iter()
                .filter(|(_, setback)| *setback > 0.0)
                .map(|(part, setback)| {
                    format!(" and the {part} part's {} mm setback", rounded(setback))
                })
                .collect();
            notes.push(Note {
                code: "fillet-leg-short",
                message: format!(
                    "the {} side fillet leg of {leg} mm does not reach past the {} mm to the secondary part's surface: the root opening of {} mm{slopes}",
                    face.name(),
                    rounded(gap),
                    weld.root_opening
                ),
            });
        }
    }
    (rings.into_iter().map(tidy_ring).collect(), notes)
}

/// The ring counter-clockwise in `[x, d]`, without repeated points.
fn tidy_ring(ring: Vec<Vec2>) -> Vec<Vec2> {
    let same = |a: Vec2, b: Vec2| (a[0] - b[0]).hypot(a[1] - b[1]) <= SAME_DEPTH;
    let mut tidy: Vec<Vec2> = Vec::with_capacity(ring.len());
    for point in ring {
        if !tidy.last().is_some_and(|last| same(*last, point)) {
            tidy.push(point);
        }
    }
    if tidy.len() > 1 && same(tidy[0], tidy[tidy.len() - 1]) {
        tidy.pop();
    }
    counter_clockwise(tidy)
}

/// The weld's closed bodies in the world and what a reader should know about them. No bodies when
/// no part of the weld has volume, or when its section cannot be made into a solid along its path.
pub(super) fn weld_bodies(weld: &GrooveWeld) -> (Vec<Mesh>, Vec<Note>) {
    let (rings, mut notes) = sections(weld);
    let bodies: Result<Vec<Mesh>, Note> = rings.iter().map(|ring| sweep(weld, ring)).collect();
    match bodies {
        Ok(bodies) => (bodies, notes),
        Err(note) => {
            notes.push(note);
            (Vec::new(), notes)
        }
    }
}

/// The section swept along the path, or a note that says why there is no solid: a segment is too short
/// for the mitres at its ends, or the ends of an open path cannot be closed with triangles.
pub(super) fn sweep(weld: &GrooveWeld, ring: &[Vec2]) -> Result<Mesh, Note> {
    let segments = weld.segments();
    for segment in 0..segments {
        let direction = along(weld, segment);
        for point in ring {
            let start = end_point(weld, segment, false, *point);
            let end = end_point(weld, segment, true, *point);
            if dot3(add3(end, scale3(start, -1.0)), direction) <= SAME_DEPTH {
                return Err(Note {
                    code: "groove-path-too-tight",
                    message: "the weld section does not fit between two corners of its path, so the weld is written as a line and values".to_owned(),
                });
            }
        }
    }
    let forward = dot3(cross3(weld.across[0], weld.into[0]), along(weld, 0)) > 0.0;
    let place = |segment: usize, end: bool| -> Vec<Vec3> {
        let points = ring
            .iter()
            .map(|point| end_point(weld, segment, end, *point));
        if forward {
            points.collect()
        } else {
            points.rev().collect()
        }
    };
    let mut rings: Vec<Vec<Vec3>> = (0..segments).map(|segment| place(segment, false)).collect();
    if weld.closed {
        rings.push(rings[0].clone());
    } else {
        rings.push(place(segments - 1, true));
    }
    let mut builder = MeshBuilder::default();
    for pair in rings.windows(2) {
        builder.walls(&pair[0], &pair[1]);
    }
    if !weld.closed {
        let end_face = triangulate(ring, &[]).ok_or_else(|| Note {
            code: "groove-section-not-solid",
            message: "the outline of the weld section does not enclose one clean face, so the weld is written as a line and values".to_owned(),
        })?;
        for triangle in end_face {
            for (segment, end) in [(0, false), (segments - 1, true)] {
                let [a, b, c] = triangle.map(|point| end_point(weld, segment, end, point));
                if end == forward {
                    builder.triangle(a, b, c);
                } else {
                    builder.triangle(a, c, b);
                }
            }
        }
    }
    Ok(builder.finish())
}
