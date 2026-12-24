//! A convex piece of steel, flat or solid, and the parts flat cuts split it into.

use super::member::TOUCH;
use crate::render::geom::{Vec3, add3, cross3, distance3, dot3, normalized3, scale3};

/// The faces of a convex solid, or the one face of a convex polygon.
#[derive(Debug, Clone)]
pub(super) struct Piece {
    faces: Vec<Vec<Vec3>>,
}

impl Piece {
    pub(super) fn flat(corners: impl IntoIterator<Item = Vec3>) -> Self {
        Self {
            faces: vec![corners.into_iter().collect()],
        }
    }

    /// The solid between two flat rings with the same number of corners.
    pub(super) fn between(near: &[Vec3], far: &[Vec3]) -> Self {
        let sides = near.iter().zip(far).enumerate().map(|(index, (a, b))| {
            let next = (index + 1) % near.len();
            vec![*a, near[next], far[next], *b]
        });
        Self {
            faces: sides.chain([near.to_vec(), far.to_vec()]).collect(),
        }
    }

    pub(super) fn moved(&self, by: Vec3) -> Self {
        let mut moved = self.clone();
        for point in moved.faces.iter_mut().flatten() {
            *point = add3(*point, by);
        }
        moved
    }

    /// The parts below and above the plane `normal · p = offset`. A flat piece in the plane is below.
    pub(super) fn split(self, normal: Vec3, offset: f64) -> [Option<Self>; 2] {
        let [low, high] = self.extent(normal);
        if high - offset <= TOUCH {
            [Some(self), None]
        } else if low - offset >= -TOUCH {
            [None, Some(self)]
        } else {
            [
                Some(self.below(normal, offset)),
                Some(self.below(scale3(normal, -1.0), -offset)),
            ]
        }
    }

    fn below(&self, normal: Vec3, offset: f64) -> Self {
        let height = |point: Vec3| {
            let height = dot3(normal, point) - offset;
            if height.abs() <= TOUCH { 0.0 } else { height }
        };
        let mut faces = Vec::with_capacity(self.faces.len() + 1);
        let mut on_plane: Vec<Vec3> = Vec::new();
        for face in &self.faces {
            let mut kept = Vec::with_capacity(face.len() + 1);
            for (index, point) in face.iter().enumerate() {
                let next = face[(index + 1) % face.len()];
                let (here, there) = (height(*point), height(next));
                if here <= 0.0 {
                    kept.push(*point);
                }
                if here == 0.0 {
                    on_plane.push(*point);
                }
                if here * there < 0.0 {
                    let place = here / (here - there);
                    let crossing = add3(scale3(*point, 1.0 - place), scale3(next, place));
                    kept.push(crossing);
                    on_plane.push(crossing);
                }
            }
            if kept.len() >= 3 {
                faces.push(kept);
            }
        }
        if self.faces.len() > 1 {
            faces.extend(ring_around(&on_plane, normal));
        }
        Self { faces }
    }

    /// Its least extent square to one of its faces, or to one of the edges of a flat piece.
    pub(super) fn width(&self) -> f64 {
        let directions: Vec<Vec3> = match self.faces.as_slice() {
            [flat] => {
                let normal = area(flat);
                (0..flat.len())
                    .filter_map(|index| {
                        let next = flat[(index + 1) % flat.len()];
                        let edge = normalized3(add3(next, scale3(flat[index], -1.0)))?;
                        normalized3(cross3(normalized3(normal)?, edge))
                    })
                    .collect()
            }
            faces => faces
                .iter()
                .filter_map(|face| normalized3(area(face)))
                .collect(),
        };
        directions
            .into_iter()
            .map(|direction| {
                let [low, high] = self.extent(direction);
                high - low
            })
            .min_by(f64::total_cmp)
            .unwrap_or(0.0)
    }

    /// The least and the greatest place it reaches along `direction`.
    fn extent(&self, direction: Vec3) -> [f64; 2] {
        self.faces
            .iter()
            .flatten()
            .map(|point| dot3(direction, *point))
            .fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], place| {
                [low.min(place), high.max(place)]
            })
    }
}

/// Twice the area of a flat ring, along its normal.
fn area(ring: &[Vec3]) -> Vec3 {
    let Some(first) = ring.first() else {
        return [0.0; 3];
    };
    let from_first = |point: Vec3| add3(point, scale3(*first, -1.0));
    ring.windows(2).fold([0.0; 3], |sum, pair| {
        add3(sum, cross3(from_first(pair[0]), from_first(pair[1])))
    })
}

/// The corners of a convex face, given in any order, as a ring around `normal`.
fn ring_around(points: &[Vec3], normal: Vec3) -> Option<Vec<Vec3>> {
    let mut corners: Vec<Vec3> = Vec::new();
    for point in points {
        if corners
            .iter()
            .all(|known| distance3(*known, *point) > TOUCH)
        {
            corners.push(*point);
        }
    }
    if corners.len() < 3 {
        return None;
    }
    let sum = corners
        .iter()
        .fold([0.0; 3], |sum, point| add3(sum, *point));
    let middle = scale3(sum, 1.0 / corners.len() as f64);
    let from_middle = |point: Vec3| add3(point, scale3(middle, -1.0));
    let u = normalized3(from_middle(corners[0]))?;
    let v = cross3(normal, u);
    let turn = |point: &Vec3| {
        let arm = from_middle(*point);
        dot3(arm, v).atan2(dot3(arm, u))
    };
    corners.sort_by(|a, b| turn(a).total_cmp(&turn(b)));
    Some(corners)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube() -> Piece {
        let ring = |z: f64| {
            [
                [0.0, 0.0, z],
                [10.0, 0.0, z],
                [10.0, 10.0, z],
                [0.0, 10.0, z],
            ]
        };
        Piece::between(&ring(0.0), &ring(10.0))
    }

    #[test]
    fn a_solid_splits_into_two_closed_parts() {
        let [below, above] = cube().split([0.0, 0.0, 1.0], 4.0);
        assert!((below.unwrap().width() - 4.0).abs() < 1.0e-9);
        assert!((above.unwrap().width() - 6.0).abs() < 1.0e-9);
        // Across a corner: the cut face is a triangle, 10 mm from the corner along each edge.
        let normal = normalized3([1.0, 1.0, 1.0]).unwrap();
        let [corner, _] = cube().split(normal, 10.0 / 3.0_f64.sqrt());
        let corner = corner.unwrap();
        assert_eq!(corner.faces.len(), 4);
        assert!((corner.width() - 10.0 / 3.0_f64.sqrt()).abs() < 1.0e-9);
    }

    #[test]
    fn a_plane_that_only_touches_does_not_split() {
        let up = [0.0, 0.0, 1.0];
        let parts = |piece: Piece, z: f64| piece.split(up, z).map(|part| part.is_some());
        assert_eq!(parts(cube(), 10.0), [true, false]);
        assert_eq!(parts(cube(), 0.0), [false, true]);
        let flat = Piece::flat([[0.0, 0.0, 5.0], [9.0, 0.0, 5.0], [9.0, 2.0, 5.0]]);
        assert_eq!(parts(flat, 5.0), [true, false]);
    }
}
