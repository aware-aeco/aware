//! Signed distances along the opening axis from the authored hole centre, in mm.
//! The bolt point need not be the shank midpoint or even inside the target.
use super::{Value, Vec3, add3, dot3, pos, scale3};
use crate::render::scene_roll::MemberRollFrame;

#[derive(Clone, Copy)]
pub(super) struct Span(pub f64, pub f64);

impl Span {
    fn new(a: f64, b: f64) -> Self {
        Self(a.min(b), a.max(b))
    }
    fn extend(self, other: Self) -> Self {
        Self(self.0.min(other.0), self.1.max(other.1))
    }
    fn pad(self, mm: f64) -> Self {
        Self(self.0 - mm, self.1 + mm)
    }
    // Complete a short shank through the nearest ply. Only a shank that actually
    // enters both walls should drill both. Keep end clearance inside the gap.
    fn pair(self, a: Self, b: Self) -> Self {
        let (left, right) = if a.0 < b.0 { (a, b) } else { (b, a) };
        if self.0 < left.1 && self.1 > right.0 {
            self.extend(left).extend(right).pad(1.)
        } else if self.0 - left.1 <= right.0 - self.1 {
            let span = self.extend(left);
            Self(
                span.0 - 1.,
                span.1 + 1.0_f64.min((right.0 - span.1).max(0.) / 2.),
            )
        } else {
            let span = self.extend(right);
            Self(
                span.0 - 1.0_f64.min((span.0 - left.1).max(0.) / 2.),
                span.1 + 1.,
            )
        }
    }
}

pub(super) enum Target<'a> {
    Plate {
        origin: Vec3,
        normal: Vec3,
        thickness: f64,
        extent: f64,
    },
    Member {
        origin: Vec3,
        frame: MemberRollFrame,
        profile: Option<&'a Value>,
        width: f64,
        depth: f64,
    },
    // Standalone fastener and mesh participants have no ply definition.
    Bounds(f64),
}

fn delta(a: Vec3, b: Vec3) -> Vec3 {
    add3(a, scale3(b, -1.))
}

pub(super) fn opening(
    target: Option<&Target<'_>>,
    shank: [Vec3; 2],
    center: Vec3,
    axis: Vec3,
    radius: f64,
) -> Span {
    let [a, b] = shank.map(|point| dot3(delta(point, center), axis));
    let grip = Span::new(a, b);
    match target {
        Some(Target::Bounds(r)) => Span(-r - 1., r + 1.),
        Some(Target::Plate {
            origin,
            normal,
            thickness,
            extent,
        }) => {
            // Include the circular rim at oblique incidence. At grazing incidence
            // cap the slab by the actual plate extent around its own origin.
            let offset = delta(*origin, center);
            let slope = dot3(axis, *normal);
            let along = dot3(offset, axis);
            let bounds = Span(along - extent, along + extent);
            let ply = if slope.abs() > 1e-9 {
                let mid = dot3(offset, *normal) / slope;
                let half =
                    (thickness / 2. + radius * (1. - slope * slope).max(0.).sqrt()) / slope.abs();
                Span((mid - half).max(bounds.0), (mid + half).min(bounds.1))
            } else {
                bounds
            };
            grip.extend(ply).pad(1.)
        }
        Some(Target::Member {
            origin,
            frame,
            profile,
            width,
            depth,
        }) => {
            let xs = (*profile).unwrap_or(&Value::Null);
            let offset = delta(*origin, center);
            let x = dot3(axis, frame.rolled_x);
            let y = dot3(axis, frame.rolled_y);
            let vertical = y.abs() >= x.abs();
            let (normal, slope) = if vertical {
                (frame.rolled_y, y)
            } else {
                (frame.rolled_x, x)
            };
            if slope.abs() < 1e-8 {
                return grip.pad(1.);
            }
            let distance = dot3(offset, normal);
            let slab =
                |lo: f64, hi: f64| Span::new((distance + lo) / slope, (distance + hi) / slope);
            let field = |key: &str| pos(xs.get(key)).unwrap_or_default();
            let walls = |size: f64, t: f64| {
                let h = size / 2.;
                grip.pair(slab(-h, -h + t), slab(h - t, h))
            };
            match xs["shape"].as_str().unwrap_or("") {
                "i" | "channel" if vertical => walls(field("d"), field("tf")),
                "i" => grip
                    .extend(slab(-field("tw") / 2., field("tw") / 2.))
                    .pad(1.),
                "channel" => grip
                    .extend(slab(-field("bf") / 2., -field("bf") / 2. + field("tw")))
                    .pad(1.),
                "rhs" => walls(field(if vertical { "d" } else { "b" }), field("t")),
                "chs" => {
                    // Intersect the shank line with the concentric section circles.
                    let speed = x.hypot(y);
                    let u = dot3(offset, frame.rolled_x);
                    let v = dot3(offset, frame.rolled_y);
                    let mid = (u * x + v * y) / speed.powi(2);
                    let miss = (u * y - v * x).abs() / speed;
                    let outer = field("od") / 2.;
                    let inner = outer - field("t");
                    let reach = |r: f64| (r * r - miss * miss).max(0.).sqrt() / speed;
                    let (lo, hi) = (reach(inner), reach(outer));
                    grip.pair(Span(mid - hi, mid - lo), Span(mid + lo, mid + hi))
                }
                "" | "rect" => {
                    let h = (if vertical { *depth } else { *width }) / 2.;
                    grip.extend(slab(-h, h)).pad(1.)
                }
                _ => grip.pad(1.),
            }
        }
        None => grip.pad(1.),
    }
}
