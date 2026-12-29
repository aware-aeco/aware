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
    fn hollow(self, outer: Self, gap: Option<Self>, clearance: Option<Self>) -> Self {
        let Some(gap) = gap else {
            // The centre line passes through solid material, e.g. a tube corner.
            return self.extend(outer).pad(1.);
        };
        if self.0 < gap.0 && self.1 > gap.1 {
            return self.extend(outer).pad(1.);
        }
        // Select the ply using the shank itself. The cutter needs more reach than
        // the centreline at oblique faces or on a curved inside surface.
        let mid = (gap.0 + gap.1) * 0.5;
        let safe = clearance.unwrap_or(Self(mid, mid));
        if self.0 - gap.0 <= gap.1 - self.1 {
            let span = self.extend(Self(outer.0, safe.0));
            Self(
                span.0 - 1.,
                span.1 + 1.0_f64.min((safe.1 - span.1).max(0.) / 2.),
            )
        } else {
            let span = self.extend(Self(safe.1, outer.1));
            Self(
                span.0 - 1.0_f64.min((span.0 - safe.0).max(0.) / 2.),
                span.1 + 1.,
            )
        }
    }
}

// Clip an infinite line against a section rectangle. Infinite limits are
// allowed on one coordinate (a face parallel to the bolt).
fn clip<const N: usize>(offset: [f64; N], slope: [f64; N], half: [f64; N]) -> Option<Span> {
    let mut span = Span(f64::NEG_INFINITY, f64::INFINITY);
    for ((d, s), h) in offset.into_iter().zip(slope).zip(half) {
        if h <= 0. {
            return None;
        }
        if s.abs() < 1e-10 {
            if d.abs() > h {
                return None;
            }
        } else {
            let part = Span::new((d - h) / s, (d + h) / s);
            span.0 = span.0.max(part.0);
            span.1 = span.1.min(part.1);
        }
    }
    (span.0 < span.1).then_some(span)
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
        length: f64,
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
            length,
        }) => {
            let xs = (*profile).unwrap_or(&Value::Null);
            let offset = delta(*origin, center);
            let x = dot3(axis, frame.rolled_x);
            let y = dot3(axis, frame.rolled_y);
            let z = dot3(axis, frame.axis);
            let axial = dot3(offset, frame.axis);
            if x.hypot(y) < 1e-8 {
                return grip
                    .extend(Span::new(axial / z, (axial + length) / z))
                    .pad(1.);
            }
            let rim = |s: f64| radius * (1. - s * s).max(0.).sqrt();
            let field = |key: &str| pos(xs.get(key)).unwrap_or_default();
            let u = dot3(offset, frame.rolled_x);
            let v = dot3(offset, frame.rolled_y);
            // Clip each flange and web separately in rolled coordinates. An
            // oblique bolt can enter a flange even when mostly horizontal.
            let prism = |cx: f64, cy: f64, w: f64, h: f64, expand: f64| {
                clip(
                    [u + cx, v + cy, axial + length / 2.],
                    [x, y, z],
                    [
                        w / 2. + expand * rim(x),
                        h / 2. + expand * rim(y),
                        length / 2. + expand * rim(z),
                    ],
                )
            };
            let shape = xs["shape"].as_str().unwrap_or("");
            match shape {
                "i" | "channel" | "tee" | "angle" => {
                    let angle = shape == "angle";
                    let w = field(if angle { "b" } else { "bf" });
                    let h = field("d");
                    let tf = field(if angle { "t" } else { "tf" });
                    let tw = field(if angle { "t" } else { "tw" });
                    let side = if angle || shape == "channel" {
                        (tw - w) / 2.
                    } else {
                        0.
                    };
                    let top = if angle { 0. } else { tf };
                    let bottom = if shape == "tee" { 0. } else { tf };
                    let mut nearest = None;
                    let mut best = f64::INFINITY;
                    let mut span = grip;
                    for (cx, cy, b, d, normal) in [
                        (0., (h - top) / 2., w, top, y),
                        (0., (bottom - h) / 2., w, bottom, y),
                        (side, (bottom - top) / 2., tw, h - top - bottom, x),
                    ] {
                        // A bolt parallel to a web must not drill down the whole
                        // web just because it entered the flange at the root.
                        if normal.abs() < 1e-8 {
                            continue;
                        }
                        let Some(hit) = prism(cx, cy, b, d, 0.) else {
                            continue;
                        };
                        let full = prism(cx, cy, b, d, 1.).unwrap_or(hit);
                        let gap = (grip.0 - hit.1).max(hit.0 - grip.1);
                        if gap < 0. {
                            span = span.extend(full);
                        }
                        if gap < best {
                            best = gap;
                            nearest = Some(full);
                        }
                    }
                    span.extend(nearest.unwrap_or(grip)).pad(1.)
                }
                "rhs" => {
                    let w = field("b") / 2.;
                    let h = field("d") / 2.;
                    let t = field("t");
                    let chord = |inset: f64, margin: f64| {
                        clip(
                            [u, v],
                            [x, y],
                            [w - inset + margin * rim(x), h - inset + margin * rim(y)],
                        )
                    };
                    let Some(outer) = chord(0., 1.) else {
                        return grip.pad(1.);
                    };
                    grip.hollow(outer, chord(t, 0.), chord(t, -1.))
                }
                "chs" => {
                    // Rims change both the closest approach to the centre and the
                    // axial station of the chord when the bolt is oblique.
                    let speed = x.hypot(y);
                    let mid = (u * x + v * y) / speed.powi(2);
                    let miss = (u * y - v * x).abs() / speed;
                    let outer = field("od") / 2.;
                    let inner = outer - field("t");
                    let reach = |r: f64, d: f64| (r * r - d * d).max(0.).sqrt() / speed;
                    let chord = |h: f64| Span(mid - h, mid + h);
                    let shift = rim(speed) / speed;
                    let clear = reach(inner, miss + radius) - shift;
                    grip.hollow(
                        chord(reach(outer, (miss - radius).max(0.)) + shift),
                        (miss < inner).then(|| chord(reach(inner, miss))),
                        (clear > 0.).then(|| chord(clear)),
                    )
                }
                "" | "rect" => grip
                    .extend(
                        prism(
                            0.,
                            0.,
                            pos(xs.get("w")).unwrap_or(*width),
                            pos(xs.get("d")).unwrap_or(*depth),
                            1.,
                        )
                        .unwrap_or(grip),
                    )
                    .pad(1.),
                _ => grip.pad(1.),
            }
        }
        None => grip.pad(1.),
    }
}
