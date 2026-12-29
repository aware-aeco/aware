//! Signed distances along the opening axis from the authored hole centre, in mm.
//! The bolt point need not be the shank midpoint or even inside the target.
use super::{Value, Vec3, add3, dot3, pos, scale3};
use crate::render::scene_roll::MemberRollFrame;

#[derive(Clone, Copy)]
pub(super) struct Span(pub f64, pub f64);

struct Ply {
    // A rim that grazes a member end can be the nearest target, but does
    // not establish that the shank has penetrated a second wall.
    axis: Option<Span>,
    bore: Span,
}

impl Ply {
    fn contact(&self) -> Span {
        self.axis.unwrap_or(self.bore)
    }
}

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
    fn intersect(self, other: Self) -> Option<Self> {
        let hit = Self(self.0.max(other.0), self.1.min(other.1));
        (hit.0 < hit.1).then_some(hit)
    }

    fn plies(self, plies: &[Ply]) -> Self {
        let distance = |p: Span| (self.0 - p.1).max(p.0 - self.1);
        let reached = |ply: &Ply| ply.axis.is_some_and(|p| distance(p) < 0.);
        let mut selected = plies
            .iter()
            .filter(|p| reached(p))
            .map(|p| p.bore)
            .reduce(Self::extend);
        let mut nearest = None;
        if selected.is_none() {
            nearest = plies
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| distance(a.bore).total_cmp(&distance(b.bore)))
                .map(|(i, _)| i);
            selected = nearest.map(|i| plies[i].bore);
        }
        let Some(required) = selected else {
            return self.pad(1.);
        };
        let mut limits = Self(f64::NEG_INFINITY, f64::INFINITY);
        for (i, ply) in plies.iter().enumerate() {
            if reached(ply) || Some(i) == nearest {
                continue;
            }
            if ply.bore.1 <= required.0 || ply.contact().1 <= self.0 {
                limits.0 = limits.0.max(ply.bore.1);
            } else if ply.bore.0 >= required.1 || ply.contact().0 >= self.1 {
                limits.1 = limits.1.min(ply.bore.0);
            }
        }
        // An adjoining web can overlap the flange's rim envelope. Limit free
        // travel and overshoot only, never truncate the required ply itself.
        let padded = self.extend(required).pad(1.);
        Self(
            padded.0.max(limits.0).min(required.0),
            padded.1.min(limits.1).max(required.1),
        )
    }
}

// A CHS rim that overhangs the end must reach the annulus and the finite
// member at the SAME point on the bore disk. Work in a member cross-section:
// t is perpendicular to the projected bolt, r is along it. At each t the
// wall covers a radial interval and the closest axial station is clamped
// to the member ends. Bound the full interval before refining near tangency.
fn round_wall_contact(ends: Span, z: f64, miss: f64, radius: f64, inner: f64, outer: f64) -> bool {
    let radial = |r: f64, t: f64| (r * r - t * t).max(0.).sqrt();
    let gap = |r: Span| (ends.0 - r.1).max(r.0 - ends.1).max(0.);
    let mut pending = vec![Span((miss - radius).max(0.), (miss + radius).min(outer))];
    while let Some(Span(a, b)) = pending.pop() {
        if a > b {
            continue;
        }
        let lower = gap(Span::new(z * radial(inner, b), z * radial(outer, a)));
        let dt = miss.clamp(a, b) - miss;
        if dt.hypot(lower) >= radius {
            continue;
        }
        let t = (a + b) / 2.;
        let dr = gap(Span::new(z * radial(inner, t), z * radial(outer, t)));
        if (t - miss).hypot(dr) < radius {
            return true;
        }
        if b - a > 1e-7 && a < t && t < b {
            pending.extend([Span(a, t), Span(t, b)]);
        }
    }
    false
}

// Find the first station where any point on the circular drill rim meets
// the inner cylinder. The transverse and axial offsets must belong to the
// same disk. Its maximum squared radial distance is concave in the axial
// offset q. Search the clearance boundary only for oblique, off-centre holes.
fn cavity(inner: f64, miss: f64, radius: f64, speed: f64, tilt: f64) -> f64 {
    if miss + radius >= inner {
        return 0.;
    }
    let mut high = (inner * inner - (miss + radius).powi(2)).sqrt();
    if tilt == 0. {
        return high / speed;
    }
    let mut low = 0.;
    for _ in 0..48 {
        let d = (low + high) / 2.;
        let (mut a, mut b) = (0., radius);
        for _ in 0..48 {
            let q = (a + b) / 2.;
            let lateral = (radius * radius - q * q).max(0.).sqrt();
            if (tilt * d - speed * speed * q) * lateral > miss * q {
                a = q;
            } else {
                b = q;
            }
        }
        let max_radius = (d + tilt * a).hypot(miss + (radius * radius - a * a).max(0.).sqrt());
        if max_radius < inner {
            low = d;
        } else {
            high = d;
        }
    }
    low / speed
}

// Split a tube into its two walls before clipping to the finite member.
// A wall beyond the end cannot be the nearest ply.
fn tube(
    grip: Span,
    outer: Span,
    full: Span,
    gap: Option<Span>,
    clearance: Option<Span>,
    (ends, rim_ends): (Span, Span),
    rim_contact: impl Fn(f64) -> bool,
) -> Span {
    let mut plies = Vec::with_capacity(2);
    let mut add = |hit: Span, bore: Span, side: f64| {
        if let Some(material) = hit.intersect(ends) {
            plies.push(Ply {
                axis: Some(material),
                bore: bore.intersect(rim_ends).unwrap_or(material),
            });
        } else if let Some(edge) = bore.intersect(rim_ends)
            && (if side == 0. {
                rim_contact(-1.) || rim_contact(1.)
            } else {
                rim_contact(side)
            })
        {
            plies.push(Ply {
                axis: None,
                bore: edge,
            });
        }
    };
    if let Some(gap) = gap {
        let mid = (gap.0 + gap.1) * 0.5;
        let safe = clearance.unwrap_or(Span(mid, mid));
        add(Span(outer.0, gap.0), Span(full.0, safe.0), -1.);
        add(Span(gap.1, outer.1), Span(safe.1, full.1), 1.);
    } else {
        // An uninterrupted chord spans both radial halves.
        add(outer, full, 0.);
    }
    grip.plies(&plies)
}

// Independently expanding three faces also includes the corners of a box
// around the bore. For rim-only contact, check the actual distance to the
// stock. Squared distance to a convex box has a monotone derivative.
fn bore_touches_box(offset: Vec3, axis: Vec3, half: Vec3, radius: f64, mut range: Span) -> bool {
    for _ in 0..56 {
        let t = (range.0 + range.1) / 2.;
        let mut delta = [0.; 3];
        for i in 0..3 {
            let at = t * axis[i] - offset[i];
            delta[i] = at - at.clamp(-half[i], half[i]);
        }
        if dot3(delta, delta) < radius * radius {
            return true;
        }
        if dot3(delta, axis) > 0. {
            range.1 = t;
        } else {
            range.0 = t;
        }
    }
    false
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
            // A transverse bore overhanging a member end has only a chord of
            // the drill disk inside the stock. Use it for cross-section reach,
            // retaining the original radius along the member axis.
            let overhang = if z.abs() < 1e-10 {
                axial.max(-axial - length).max(0.)
            } else {
                0.
            };
            if overhang >= radius {
                return grip.pad(1.);
            }
            let section_radius = (radius * radius - overhang * overhang).sqrt();
            let rim = |s: f64| section_radius * (1. - s * s).max(0.).sqrt();
            let end_rim = radius * (1. - z * z).max(0.).sqrt();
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
                        length / 2. + expand * end_rim,
                    ],
                )
            };
            let ends = |extra: f64| {
                if z.abs() < 1e-10 {
                    if axial - extra <= 0. && axial + length + extra >= 0. {
                        Span(f64::NEG_INFINITY, f64::INFINITY)
                    } else {
                        Span(1., 0.)
                    }
                } else {
                    Span::new((axial - extra) / z, (axial + length + extra) / z)
                }
            };
            let shape = xs["shape"].as_str().unwrap_or("");
            match shape {
                "i" | "channel" | "tee" | "angle" | "rhs" | "double-angle" => {
                    let angle = shape == "angle";
                    let tube = shape == "rhs";
                    let uniform = angle || tube;
                    let w = field(if uniform { "b" } else { "bf" });
                    let h = field("d");
                    let tf = field(if uniform { "t" } else { "tf" });
                    let tw = field(if uniform { "t" } else { "tw" });
                    let top = if angle { 0. } else { tf };
                    let bottom = if shape == "tee" { 0. } else { tf };
                    let mut plies = Vec::with_capacity(4);
                    let material = |cx: f64, cy: f64, b: f64, d: f64| {
                        if d <= 0. {
                            return None;
                        }
                        let full = prism(cx, cy, b, d, 1.)?;
                        if let Some(hit) = prism(cx, cy, b, d, 0.) {
                            return Some(Ply {
                                axis: Some(hit),
                                bore: full,
                            });
                        }
                        bore_touches_box(
                            [u + cx, v + cy, axial + length / 2.],
                            [x, y, z],
                            [b / 2., d / 2., length / 2.],
                            radius,
                            full,
                        )
                        .then_some(Ply {
                            axis: None,
                            bore: full,
                        })
                    };
                    if shape == "double-angle" {
                        // Same back and outstanding legs as double_angle_outlines.
                        let (back, leg) = if xs["orientation"] == "slbb" {
                            (field("b"), h)
                        } else {
                            (h, field("b"))
                        };
                        let t = field("t");
                        let gap = field("gap");
                        for sign in [-1., 1.] {
                            plies.extend(material(sign * (gap + t) / 2., t / 2., t, back - t));
                            plies.extend(material(
                                sign * (gap + leg) / 2.,
                                (t - back) / 2.,
                                leg,
                                t,
                            ));
                        }
                        return grip.plies(&plies);
                    }
                    plies.extend(material(0., (h - top) / 2., w, top));
                    plies.extend(material(0., (bottom - h) / 2., w, bottom));
                    let web_height = h - top - bottom;
                    let cy = (bottom - top) / 2.;
                    if tube {
                        plies.extend(material((tw - w) / 2., cy, tw, web_height));
                        plies.extend(material((w - tw) / 2., cy, tw, web_height));
                    } else {
                        // Do not chase a flange bore down the web at the root.
                        // A web-only intersection still clears the finite stock.
                        let side = if angle || shape == "channel" {
                            (tw - w) / 2.
                        } else {
                            0.
                        };
                        if let Some(web) = material(side, cy, tw, web_height) {
                            let gap = |hit: Span| (grip.0 - hit.1).max(hit.0 - grip.1).max(0.);
                            let web_nearer =
                                plies.iter().all(|p| gap(web.contact()) < gap(p.contact()));
                            if web_nearer || x.abs() * web_height >= tw * y.abs() {
                                plies.push(web);
                            }
                        }
                    }
                    grip.plies(&plies)
                }
                "outline" => {
                    // Intersections with outer and inner rings alternate between
                    // material and air. A half-open edge rule counts a vertex once.
                    let mut crossings = Vec::new();
                    if let Some(section) = xs
                        .as_object()
                        .and_then(|map| super::parse_outline(map, Some((*width, *depth))).ok())
                    {
                        for ring in std::iter::once(&section.outer).chain(&section.holes) {
                            for (a, b) in ring
                                .iter()
                                .zip(ring.iter().cycle().skip(1))
                                .take(ring.len())
                            {
                                let side = |p: &[f64; 2]| (p[0] + u) * y - (p[1] + v) * x;
                                // Crossing a vertex can change the number of plies
                                // between the centre and the rim (e.g. a narrow notch).
                                // Retain the section envelope for that ambiguous case.
                                if side(a).abs() <= section_radius * x.hypot(y) {
                                    return grip
                                        .extend(prism(0., 0., *width, *depth, 1.).unwrap_or(grip))
                                        .pad(1.);
                                }
                                if (side(a) > 0.) == (side(b) > 0.) {
                                    continue;
                                }
                                let dx = b[0] - a[0];
                                let dy = b[1] - a[1];
                                let det = x * dy - y * dx;
                                let station = ((a[0] + u) * dy - (a[1] + v) * dx) / det;
                                let cosine = det.abs() / dx.hypot(dy);
                                crossings.push((station, rim(cosine) / cosine));
                            }
                        }
                    }
                    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let mut plies = Vec::new();
                    for pair in crossings.chunks_exact(2) {
                        let (a, b) = (pair[0], pair[1]);
                        if let Some(hit) = Span(a.0, b.0).intersect(ends(0.)) {
                            let bore = Span(a.0 - a.1, b.0 + b.1)
                                .intersect(ends(end_rim))
                                .unwrap_or(hit);
                            plies.push(Ply {
                                axis: Some(hit),
                                bore,
                            });
                        }
                    }
                    if !plies.is_empty() {
                        return grip.plies(&plies);
                    }
                    // A grazing bore can miss the centreline. Retain the stock
                    // bounds in that case, as for a fallback rectangular shape.
                    grip.extend(prism(0., 0., *width, *depth, 1.).unwrap_or(grip))
                        .pad(1.)
                }
                "chs" | "solid-circle" => {
                    // Rims change both the closest approach to the centre and the
                    // axial station of the chord when the bolt is oblique.
                    let speed = x.hypot(y);
                    let mid = (u * x + v * y) / speed.powi(2);
                    let miss = (u * y - v * x).abs() / speed;
                    if shape == "solid-circle" {
                        let half = field("diameter") / 2.;
                        let along = half / speed + rim(speed) / speed;
                        let stock = Span(mid - along, mid + along).intersect(ends(end_rim));
                        return grip.extend(stock.unwrap_or(grip)).pad(1.);
                    }
                    let outer = field("od") / 2.;
                    let inner = outer - field("t");
                    let reach = |r: f64, d: f64| (r * r - d * d).max(0.).sqrt() / speed;
                    let chord = |h: f64| Span(mid - h, mid + h);
                    let shift = rim(speed) / speed;
                    let clear = cavity(inner, miss, section_radius, speed, z.abs());
                    tube(
                        grip,
                        chord(reach(outer, miss)),
                        chord(reach(outer, (miss - section_radius).max(0.)) + shift),
                        (miss < inner).then(|| chord(reach(inner, miss))),
                        (clear > 0.).then(|| chord(clear)),
                        (ends(0.), ends(end_rim)),
                        |side| {
                            let start = speed * (axial - z * mid);
                            round_wall_contact(
                                Span(start, start + speed * length),
                                side * z,
                                miss,
                                radius,
                                inner,
                                outer,
                            )
                        },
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
