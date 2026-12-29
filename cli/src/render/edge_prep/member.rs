//! A member with prepared ends: where each end really is, what its geometry does not allow, its
//! finished body and the tools that cut it.
//!
//! Everything is in the member's own frame `[w, d, t]`: section width, section depth, and the length
//! from `from`. It is the frame [`member_frame`] gives both sinks, so `rot`, a column and a channel
//! are placed here as they are drawn and exported.
//!
//! The member is two or three flat slabs, flanges and web. A slab's end is worked out in the section
//! square to its root line, as `[y, x]`: `y` through the thickness towards the front face, `x` into
//! the member. There an end tilted by `b` is a line leaning by `b`. The slope runs over
//! `depth / cos b` along that line, its setback is square to it, and both stop at the slab's faces.
//! The section moves unchanged along the root line, so every face of the result is flat.

use serde_json::Value;

use super::convex::Piece;
use super::mesh::{Mesh, MeshBuilder, counter_clockwise, triangulate, twice_area};
use super::omission::Omission;
use super::parse::parse_end_preparation;
use super::plate::{Hole, bolt_holes, numbers, reaches};
use super::weld::{along, sections};
use super::{Face, GrooveWeld, Note, RecordError, SideCut, authored, prepared_faces};
use crate::error::AwareError;
use crate::render::geom::{
    Vec2, Vec3, add3, cross3, distance3, dot3, normalized3, scale3, segments_intersect,
};
use crate::render::scene_roll::{SceneUp, member_frame, member_roll};

/// Largest distance in mm between a stated end plane and the end or cut that makes it. Steel no
/// thicker than this counts as removed.
const PLANE_DISTANCE: f64 = 0.5;
/// Largest angle in degrees between a stated end plane and the end or cut that makes it.
const PLANE_ANGLE: f64 = 0.1;
/// How far in mm inside the steel a bevelled face is judged; less on a very shallow bevel.
const JUST_INSIDE: f64 = 0.01;
/// Points and faces nearer than this in mm are one.
pub(super) const TOUCH: f64 = 1.0e-6;
/// The least steel in mm that must stay between the two ends of a slab.
const SHORTEST_SLAB: f64 = 1.0e-3;
/// The least rise of a slope towards its face per mm along the end; below it the slope runs level.
const LEAST_RISE: f64 = 1.0e-6;
/// How far a cutting tool reaches past the steel, in mm, where there is no other steel.
const OVERSHOOT: f64 = 1.0;
/// The least overlap of a weld section with the web, in mm², that is not a touch.
const LEAST_OVERLAP: f64 = 1.0e-3;
/// The least length in mm over which a weld must cross the web to be in its way.
const LEAST_CROSSING: f64 = 0.1;
/// Why a stated plane is no end of the member.
const NO_SUCH_END: &str =
    "its `plane` is neither the end of the member nor a face of a box cut there";
/// Why there is nothing left to bevel at the member's own end.
const END_REMOVED: &str =
    "a box cut has removed that end, and `plane` must say where the part ends now";
/// Faces are split into triangles at this scale, which keeps the rounding of points far along a
/// member below what `triangulate` takes for an area. A power of two, so no digit is lost.
const FACE_SCALE: f64 = 1.0 / 16.0;

/// Which end of a member a preparation is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberEnd {
    /// At `from`.
    Start,
    /// At `to`.
    End,
}

impl MemberEnd {
    pub const ALL: [Self; 2] = [Self::Start, Self::End];

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
        }
    }

    /// The direction out of the member along `from`-`to`.
    pub(super) fn outward(self) -> f64 {
        match self {
            Self::Start => -1.0,
            Self::End => 1.0,
        }
    }
}

/// Which slab of the section a preparation is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberPart {
    /// On the section's `+d` side.
    TopFlange,
    /// On the `-d` side.
    BottomFlange,
    Web,
}

impl MemberPart {
    pub const ALL: [Self; 3] = [Self::TopFlange, Self::BottomFlange, Self::Web];

    pub fn name(self) -> &'static str {
        match self {
            Self::TopFlange => "topFlange",
            Self::BottomFlange => "bottomFlange",
            Self::Web => "web",
        }
    }

    pub(super) fn steel(self) -> &'static str {
        match self {
            Self::TopFlange | Self::BottomFlange => "flange",
            Self::Web => "web",
        }
    }

    /// Its name in a sentence.
    pub fn words(self) -> &'static str {
        match self {
            Self::TopFlange => "top flange",
            Self::BottomFlange => "bottom flange",
            Self::Web => "web",
        }
    }
}

/// One record of a member's `endPreparations`.
#[derive(Debug, Clone, PartialEq)]
pub struct EndPreparation {
    pub id: String,
    pub end: MemberEnd,
    pub part: MemberPart,
    pub front: Option<SideCut>,
    pub back: Option<SideCut>,
    pub root_face: Option<f64>,
    /// The stated end plane in the world: a point on it and its unit normal out of the member.
    pub(super) plane: Option<(Vec3, Vec3)>,
}

impl EndPreparation {
    pub fn side(&self, face: Face) -> Option<&SideCut> {
        match face {
            Face::Front => self.front.as_ref(),
            Face::Back => self.back.as_ref(),
        }
    }

    /// The prepared faces, front first.
    pub fn sides(&self) -> impl Iterator<Item = (Face, &SideCut)> {
        prepared_faces(&self.front, &self.back)
    }

    fn is_at(&self, end: MemberEnd, part: MemberPart) -> bool {
        self.end == end && self.part == part
    }
}

/// An end preparation that is not made; the end stays square.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndLeftOut {
    pub id: String,
    pub member: String,
    pub end: MemberEnd,
    pub part: MemberPart,
    /// `edge-preparation-not-possible` or `end-not-cut`.
    pub code: &'static str,
    pub cause: String,
}

impl EndLeftOut {
    pub fn message(&self) -> String {
        format!(
            "end preparation `{}` cannot be made on the {} at the {} of member `{}`: {}; the end is left square",
            self.id,
            self.part.words(),
            self.end.name(),
            self.member,
            self.cause
        )
    }
}

/// A flat part of the section, running the length of the member.
#[derive(Debug, Clone)]
struct Slab {
    part: MemberPart,
    thickness: f64,
    /// The frame axis through the thickness: 0 for `w`, 1 for `d`. The other one is `across`.
    through: usize,
    /// Which way along that axis the front face looks.
    front: f64,
    /// The back and the front face, measured along `front`.
    low: f64,
    high: f64,
    /// The extent along the across axis.
    span: Vec2,
    /// Whether another slab continues at each end of the span.
    joined: [bool; 2],
}

impl Slab {
    fn across(&self) -> usize {
        1 - self.through
    }
}

/// An end plane in the member's frame: `normal · p = offset`, the unit normal out of the member.
#[derive(Debug, Clone, Copy)]
struct Plane {
    normal: Vec3,
    offset: f64,
}

/// Where the steel really ends for one preparation.
#[derive(Debug, Clone)]
struct RealEnd {
    end: MemberEnd,
    part: MemberPart,
    plane: Plane,
    /// The slabs the box cuts end here; none at the member's own end.
    covers: Vec<MemberPart>,
    /// Whether a box cut takes a part of the bevel away.
    partly_cut: bool,
}

/// A box cut in the member's frame.
#[derive(Debug, Clone, Copy)]
struct BoxCut {
    centre: Vec3,
    axes: [Vec3; 3],
    half: Vec3,
}

/// A round hole or cylinder cut in the member's frame.
#[derive(Debug, Clone)]
struct Bore {
    id: String,
    centre: Vec3,
    axis: Vec3,
    diameter: f64,
    /// How far it runs along `axis` from `centre`.
    reach: Vec2,
}

/// A member and the end preparations that are cut in it.
#[derive(Debug, Clone)]
pub struct MemberBody {
    pub id: String,
    /// The preparations that are cut, in scene order.
    pub preparations: Vec<EndPreparation>,
    pub left_out: Vec<EndLeftOut>,
    origin: Vec3,
    /// The directions of `w`, `d` and `t`.
    axes: [Vec3; 3],
    length: f64,
    slabs: Vec<Slab>,
    real_ends: Vec<RealEnd>,
    bores: Vec<Bore>,
}

/// The slabs of a member's section, or why it has none that can be bevelled.
fn slabs(member: &Value) -> Result<Vec<Slab>, Omission> {
    let Some(section) = member.get("xsection").and_then(Value::as_object) else {
        return Err(Omission::no_section(
            "the member has no `xsection`, so it has no flange or web",
        ));
    };
    let shape = section.get("shape").and_then(Value::as_str).unwrap_or("");
    if !matches!(shape, "i" | "channel" | "tee") {
        return Err(Omission::shape(format!(
            "a member with section shape `{shape}` has no flange or web that can be bevelled"
        )));
    }
    let size = |key: &str| {
        section
            .get(key)
            .and_then(Value::as_f64)
            .filter(|size| size.is_finite() && *size > 0.0)
    };
    let refused = || {
        Omission::sizes(format!(
            "the `xsection` sizes do not make a section of shape `{shape}`"
        ))
    };
    let (Some(d), Some(bf), Some(tw), Some(tf)) = (size("d"), size("bf"), size("tw"), size("tf"))
    else {
        return Err(refused());
    };
    let flanges = if shape == "tee" { 1.0 } else { 2.0 };
    if tw >= bf || flanges * tf >= d || (shape == "tee" && !fills_envelope(member, [bf, d])) {
        return Err(refused());
    }
    let (half_w, half_d) = (bf / 2.0, d / 2.0);
    let flange = |part: MemberPart, front: f64| Slab {
        part,
        thickness: tf,
        through: 1,
        front,
        low: half_d - tf,
        high: half_d,
        span: [-half_w, half_w],
        joined: [false; 2],
    };
    let (low, high) = if shape == "channel" {
        (-half_w, -half_w + tw)
    } else {
        (-tw / 2.0, tw / 2.0)
    };
    let has_bottom = shape != "tee";
    let bottom = if has_bottom { -(half_d - tf) } else { -half_d };
    let mut slabs = vec![flange(MemberPart::TopFlange, 1.0)];
    if has_bottom {
        slabs.push(flange(MemberPart::BottomFlange, -1.0));
    }
    slabs.push(Slab {
        part: MemberPart::Web,
        thickness: tw,
        through: 0,
        front: 1.0,
        low,
        high,
        span: [bottom, half_d - tf],
        joined: [has_bottom, true],
    });
    Ok(slabs)
}

/// Whether a tee's own sizes are those of `section`; both sinks fall back or refuse when not.
fn fills_envelope(member: &Value, sizes: Vec2) -> bool {
    ["w", "d"].into_iter().zip(sizes).all(|(key, size)| {
        member
            .get("section")
            .and_then(|section| section.get(key))
            .and_then(Value::as_f64)
            .is_some_and(|given| (given - size).abs() <= TOUCH.max(1.0e-9 * size))
    })
}

/// The thickness a preparation on `part` is cut in, when the member has that part.
pub(super) fn part_thickness(member: &Value, part: MemberPart) -> Option<f64> {
    slabs(member)
        .ok()?
        .iter()
        .find(|slab| slab.part == part)
        .map(|slab| slab.thickness)
}

/// A slab's end plane in the section square to its root line.
struct EndSection<'a> {
    slab: &'a Slab,
    /// The unit direction of `x` along the across axis and along the member.
    inward: Vec2,
    /// Cosine and sine of the tilt, positive when the end leans inward towards the front face.
    cos: f64,
    sin: f64,
    offset: f64,
}

impl<'a> EndSection<'a> {
    fn new(slab: &'a Slab, plane: &Plane) -> Self {
        let sin = plane.normal[slab.through] * slab.front;
        let (across, along) = (plane.normal[slab.across()], plane.normal[2]);
        let flat = across.hypot(along);
        // An end square to the slab keeps the stated depths to the last digit.
        let (cos, sin) = if sin.abs() < 1.0e-9 {
            (1.0, 0.0)
        } else {
            (flat, sin)
        };
        Self {
            slab,
            inward: [-across / flat, -along / flat],
            cos,
            sin,
            offset: plane.offset,
        }
    }

    /// Where the end plane is at `y`.
    fn plane_at(&self, y: f64) -> f64 {
        (y * self.sin - self.offset) / self.cos
    }

    /// How far the section point `[y, x]` is inside the end plane, square to it.
    fn setback(&self, [y, x]: Vec2) -> f64 {
        (x - self.plane_at(y)) * self.cos
    }

    /// The section point `[y, x]` at `z` on the across axis, in the member's frame.
    fn point(&self, [y, x]: Vec2, z: f64) -> Vec3 {
        let mut point = [0.0; 3];
        point[self.slab.through] = y * self.slab.front;
        point[self.slab.across()] = z;
        point[2] = (x - self.inward[0] * z) / self.inward[1];
        point
    }

    /// A direction of the section in the member's frame.
    fn direction(&self, [y, x]: Vec2) -> Vec3 {
        let mut direction = [0.0; 3];
        direction[self.slab.through] = y * self.slab.front;
        direction[self.slab.across()] = x * self.inward[0];
        direction[2] = x * self.inward[1];
        direction
    }

    /// The root line's height, the way up from it to the prepared face, that face and the other one.
    fn levels(&self, face: Face, cut: &SideCut) -> (f64, f64, f64, f64) {
        let (low, high) = (self.slab.low, self.slab.high);
        match face {
            Face::Front => ((high - cut.depth).max(low), 1.0, high, low),
            Face::Back => ((low + cut.depth).min(high), -1.0, low, high),
        }
    }

    /// The point at `h` along the end from the root line and `s` square to it, into the member.
    fn on_slope(&self, face: Face, cut: &SideCut, [h, s]: Vec2) -> Vec2 {
        let (root, up, _, _) = self.levels(face, cut);
        [
            root + up * h * self.cos - s * self.sin,
            self.plane_at(root) + up * h * self.sin + s * self.cos,
        ]
    }

    /// The prepared face from its root line to the slab's face, where the slope is cut off or
    /// extended to; or why there is none.
    fn curve(&self, face: Face, cut: &SideCut) -> Result<Vec<Vec2>, Omission> {
        let (_, up, limit, other) = self.levels(face, cut);
        let slope = cut.angle.to_radians().tan();
        let rise = self.cos - up * slope * self.sin;
        if rise <= LEAST_RISE {
            return Err(Omission::no_surface(format!(
                "on this sloped end its {} face would never reach the surface of the {}",
                face.name(),
                self.slab.part.words()
            )));
        }
        let tilted = cut.along_slope(self.cos);
        let past = |point: Vec2| (point[0] - limit) * up;
        let mut curve: Vec<Vec2> = Vec::with_capacity(tilted.stations.len() + 1);
        for station in &tilted.stations {
            let point = self.on_slope(face, cut, *station);
            if let Some(last) = curve.last().copied()
                && past(point) >= -TOUCH
            {
                let part = (past(last) / (past(last) - past(point))).clamp(0.0, 1.0);
                curve.push([limit, last[1] + (point[1] - last[1]) * part]);
                break;
            }
            curve.push(point);
        }
        if let (Some(last), Some([h, s])) = (curve.last().copied(), tilted.stations.last().copied())
            && last[0] != limit
        {
            let more = -past(last) / rise;
            let [_, x] = self.on_slope(face, cut, [h + more, s + more * slope]);
            curve.push([limit, x]);
        }
        // Only a J, which starts square to a sloped end, can dip below its root line.
        for point in &mut curve {
            let beyond = (other - point[0]) * up;
            if beyond > TOUCH {
                return Err(Omission::breakthrough(format!(
                    "on this sloped end it would break through the other face of the {}",
                    self.slab.part.words()
                )));
            }
            if beyond > -TOUCH {
                point[0] = other;
            }
        }
        Ok(curve)
    }

    /// The whole end from the back face to the front face.
    fn chain(&self, preparation: Option<&EndPreparation>) -> Result<Vec<Vec2>, Omission> {
        let side = |face: Face, y: f64| match preparation.and_then(|one| one.side(face)) {
            Some(cut) => self.curve(face, cut),
            None => Ok(vec![[y, self.plane_at(y)]]),
        };
        let mut chain = side(Face::Back, self.slab.low)?;
        chain.reverse();
        chain.extend(side(Face::Front, self.slab.high)?);
        chain.dedup_by(|next, kept| {
            (next[0] - kept[0]).abs() <= TOUCH && (next[1] - kept[1]).abs() <= TOUCH
        });
        Ok(chain)
    }
}

/// One end of a slab with its preparation cut.
struct SlabEnd<'a> {
    section: EndSection<'a>,
    /// From the back face to the front face; at least those two points.
    chain: Vec<Vec2>,
}

impl SlabEnd<'_> {
    fn at(&self, index: usize, z: f64) -> Vec3 {
        self.section.point(self.chain[index], z)
    }

    fn last(&self) -> usize {
        self.chain.len() - 1
    }

    /// The end from the back face to the front face at `z` on the across axis.
    fn edge(&self, z: f64) -> Vec<Vec3> {
        self.chain
            .iter()
            .map(|point| self.section.point(*point, z))
            .collect()
    }
}

/// A slab with both of its ends, `from` first.
struct Block<'a> {
    slab: &'a Slab,
    ends: [SlabEnd<'a>; 2],
}

/// How a flange's end and the web's end lie on the plane where the two meet, from the web's low side
/// to its high side.
struct Seam {
    web: Vec<Vec3>,
    /// The same places on the flange's end line.
    flange: Vec<Vec3>,
    /// Whether the two are one point there.
    meets: Vec<bool>,
    /// For each piece of the web's chain, the crossing that splits it.
    splits: Vec<Option<Vec3>>,
}

impl Seam {
    fn new(flange: &SlabEnd, web: &SlabEnd, level: f64) -> Self {
        let on_flange = |w: f64| flange.at(0, w);
        let gap = |point: Vec3| point[2] - on_flange(point[0])[2];
        let corners = web.edge(level);
        let mut seam = Self {
            web: vec![corners[0]],
            flange: Vec::new(),
            meets: Vec::new(),
            splits: Vec::with_capacity(corners.len()),
        };
        for pair in corners.windows(2) {
            let (from, to) = (gap(pair[0]), gap(pair[1]));
            let split = (from * to < 0.0 && from.abs() > TOUCH && to.abs() > TOUCH).then(|| {
                let place = from / (from - to);
                add3(scale3(pair[0], 1.0 - place), scale3(pair[1], place))
            });
            seam.web.extend(split);
            seam.web.push(pair[1]);
            seam.splits.push(split);
        }
        for point in &seam.web {
            seam.flange.push(on_flange(point[0]));
            seam.meets.push(gap(*point).abs() <= TOUCH);
        }
        seam
    }

    /// The corners the web puts on the flange's end line: at its two sides and where its end crosses.
    fn on_flange_line(&self) -> Vec<Vec3> {
        let last = self.flange.len() - 1;
        (0..=last)
            .filter(|index| *index == 0 || *index == last || self.meets[*index])
            .map(|index| self.flange[index])
            .collect()
    }

    /// The points of the web and of the flange at one side of the web.
    fn at_wall(&self, high: bool) -> (Vec3, Vec3) {
        let index = if high { self.web.len() - 1 } else { 0 };
        (self.web[index], self.flange[index])
    }
}

/// The points of `candidates` strictly between `low` and `high` along the member, in that order.
fn between(candidates: [Vec3; 2], low: Vec3, high: Vec3) -> Vec<Vec3> {
    let mut points: Vec<Vec3> = candidates
        .into_iter()
        .filter(|point| point[2] > low[2] + TOUCH && point[2] < high[2] - TOUCH)
        .collect();
    points.sort_by(|a, b| a[2].total_cmp(&b[2]));
    points
}

/// Collects flat faces whose corners meet: points that are one up to rounding become one vertex.
#[derive(Default)]
struct Faces {
    builder: MeshBuilder,
    points: Vec<Vec3>,
    failed: bool,
}

impl Faces {
    fn snap(&mut self, point: Vec3) -> Vec3 {
        if let Some(known) = self
            .points
            .iter()
            .find(|known| distance3(**known, point) <= TOUCH)
        {
            return *known;
        }
        self.points.push(point);
        point
    }

    /// The flat face inside `ring`, in either direction, seen from the side `normal` points to.
    fn face(&mut self, ring: impl IntoIterator<Item = Vec3>, normal: Vec3) {
        let mut corners: Vec<Vec3> = Vec::new();
        for point in ring {
            let point = self.snap(point);
            if corners.last() != Some(&point) {
                corners.push(point);
            }
        }
        while corners.len() > 1 && corners.first() == corners.last() {
            corners.pop();
        }
        if corners.len() < 3 {
            return;
        }
        // Seen along the frame axis nearest to the normal, which keeps straight edges straight.
        let along = (0..3).fold(0, |best, axis| {
            if normal[axis].abs() > normal[best].abs() {
                axis
            } else {
                best
            }
        });
        let (a, b) = ((along + 1) % 3, (along + 2) % 3);
        let flat = |point: &Vec3| [point[a] * FACE_SCALE, point[b] * FACE_SCALE];
        let ring: Vec<Vec2> = corners.iter().map(flat).collect();
        let Some(triangles) = triangulate(&ring, &[]) else {
            self.failed = true;
            return;
        };
        for triangle in triangles {
            let known = |corner: Vec2| corners.iter().copied().find(|point| flat(point) == corner);
            let [Some(p), Some(q), Some(r)] = triangle.map(known) else {
                self.failed = true;
                return;
            };
            if normal[along] > 0.0 {
                self.builder.triangle(p, q, r);
            } else {
                self.builder.triangle(p, r, q);
            }
        }
    }

    fn finish(self) -> Option<Mesh> {
        (!self.failed).then(|| self.builder.finish())
    }
}

/// A unit vector along one frame axis.
fn unit(axis: usize, sign: f64) -> Vec3 {
    let mut unit = [0.0; 3];
    unit[axis] = sign;
    unit
}

/// The part of `ring` where `inside`, which is linear, is not negative.
fn clip(ring: &[Vec2], inside: impl Fn(Vec2) -> f64) -> Vec<Vec2> {
    let mut kept = Vec::with_capacity(ring.len() + 2);
    for (index, point) in ring.iter().enumerate() {
        let next = ring[(index + 1) % ring.len()];
        let (here, there) = (inside(*point), inside(next));
        if here >= 0.0 {
            kept.push(*point);
        }
        if here * there < 0.0 {
            let place = here / (here - there);
            kept.push([
                point[0] + (next[0] - point[0]) * place,
                point[1] + (next[1] - point[1]) * place,
            ]);
        }
    }
    kept
}

/// The corners of a slab's end where `plane` crosses it, in the member's frame.
fn end_corners(slab: &Slab, plane: &Plane) -> [Vec3; 4] {
    let section = EndSection::new(slab, plane);
    let [near, far] = slab.span;
    [
        (slab.low, near),
        (slab.high, near),
        (slab.high, far),
        (slab.low, far),
    ]
    .map(|(y, z)| section.point([y, section.plane_at(y)], z))
}

impl BoxCut {
    /// Its six faces as ends of the member.
    fn faces(&self) -> [Plane; 6] {
        std::array::from_fn(|face| {
            let index = face / 2;
            // The box's face looks into the steel that stays, the member's end out of it.
            let sign = if face % 2 == 0 { -1.0 } else { 1.0 };
            let normal = scale3(self.axes[index], sign);
            Plane {
                normal,
                offset: dot3(normal, self.centre) - self.half[index],
            }
        })
    }

    /// Whether it goes no more than `limit` mm past the bevelled face with these corners, on the side
    /// `outward` points away from.
    fn stays_at(&self, corners: &[Vec3; 4], outward: Vec3, limit: f64) -> bool {
        self.faces().iter().any(|own| {
            let past = |corner: &Vec3| dot3(own.normal, *corner) - own.offset;
            dot3(own.normal, outward) > TOUCH && corners.iter().all(|c| past(c) <= limit + TOUCH)
        })
    }

    /// What this box leaves of `piece` and what it takes, or `None` when it takes nothing.
    fn cut(&self, piece: &Piece) -> Option<(Vec<Piece>, Piece)> {
        let mut left = Vec::new();
        let mut inside = piece.clone();
        for face in self.faces() {
            let [within, outside] = inside.split(scale3(face.normal, -1.0), -face.offset);
            left.extend(outside);
            inside = within?;
        }
        Some((left, inside))
    }
}

/// What all box cuts together leave of `piece`, without parts no thicker than `tolerance`.
fn left_by(cuts: &[BoxCut], piece: Piece, tolerance: f64) -> Vec<Piece> {
    cuts.iter().fold(vec![piece], |pieces, cut| {
        pieces
            .into_iter()
            .flat_map(|piece| match cut.cut(&piece) {
                Some((mut left, _)) => {
                    left.retain(|part| part.width() > tolerance);
                    left
                }
                None => vec![piece],
            })
            .collect()
    })
}

/// The corners of a bevelled face, moved into the steel by `inside`: root, root, top, top.
fn bevel_face(section: &EndSection, curve: &[Vec2], inside: f64) -> Option<[Vec3; 4]> {
    let (root, top) = (*curve.first()?, *curve.last()?);
    let [near, far] = section.slab.span;
    let at = |[y, x]: Vec2, z: f64| section.point([y, x + inside / section.cos], z);
    Some([at(root, near), at(root, far), at(top, far), at(top, near)])
}

/// The box cuts that take more than this one bevel at `plane` takes anyway. A box that makes the bevel
/// too, or goes no more than the tolerance past it, is not one of them. A box can be one for the front
/// bevel and not for the back one, so each side is asked by itself.
fn cuts_besides(
    section: &EndSection,
    curve: &[Vec2],
    plane: &Plane,
    cuts: &[BoxCut],
) -> Vec<BoxCut> {
    let mut others = cuts.to_vec();
    if let Some(corners) = bevel_face(section, curve, 0.0) {
        let from_root = |corner: Vec3| add3(corner, scale3(corners[0], -1.0));
        let across = cross3(from_root(corners[1]), from_root(corners[3]));
        let outward = scale3(across, dot3(across, plane.normal).signum());
        let depth = curve.last().map_or(0.0, |top| section.setback(*top));
        let limit = PLANE_DISTANCE.min(depth / 2.0);
        others.retain(|cut| !cut.stays_at(&corners, outward, limit));
    }
    others
}

/// Whether box cuts take a part of the bevel at `plane`; an error when they take all of it. A side
/// whose slope has no face there is judged later, with its own cause.
fn bevel_is_partly_cut(
    one: &EndPreparation,
    slab: &Slab,
    plane: &Plane,
    cuts: &[BoxCut],
) -> Result<bool, Omission> {
    let section = EndSection::new(slab, plane);
    let (mut left, mut partly) = (false, false);
    for (face, side) in one.sides() {
        let curve = section.curve(face, side).unwrap_or_default();
        let depth = curve.last().map_or(0.0, |top| section.setback(*top));
        // Just inside the steel, where a box that only touches the bevelled face from outside is not.
        let hair = JUST_INSIDE.min(depth / 100.0);
        let [Some(inner), Some(behind), Some(deeper)] =
            [hair, PLANE_DISTANCE, PLANE_DISTANCE.min(depth / 2.0)]
                .map(|inside| bevel_face(&section, &curve, inside))
        else {
            left = true;
            continue;
        };
        let others = cuts_besides(&section, &curve, plane, cuts);
        let into_steel = add3(behind[0], scale3(inner[0], -1.0));
        let inner = Piece::flat(inner);
        let tolerance = PLANE_DISTANCE.min(inner.width() / 2.0);
        // What is left of the bevelled face counts only with steel behind it that counts.
        let stays = left_by(&others, inner, tolerance)
            .iter()
            .any(|part| !left_by(&others, part.moved(into_steel), tolerance).is_empty());
        if !stays {
            partly = true;
            continue;
        }
        left = true;
        // A box that goes no deeper than the tolerance takes nothing that counts.
        let deeper = Piece::flat(deeper);
        partly |= others
            .iter()
            .filter_map(|cut| cut.cut(&deeper))
            .any(|(_, taken)| taken.width() > tolerance);
    }
    if left {
        Ok(partly)
    } else {
        Err(Omission::removed_bevel(format!(
            "a box cut has removed the {} where the bevel would be",
            one.part.words()
        )))
    }
}

impl MemberBody {
    /// The member at `path` when it has end preparations. The sink has already checked the member
    /// itself; `operations` supplies its holes and cuts, `up` the scene's up direction.
    pub(super) fn from_record(
        record: &Value,
        path: &str,
        operations: &[Value],
        up: impl FnOnce() -> Result<SceneUp, RecordError>,
    ) -> Result<Option<Self>, RecordError> {
        let Some(object) = record.as_object() else {
            return Ok(None);
        };
        let field = format!("{path}.endPreparations");
        let Some(list) = authored(object, "endPreparations", &field)? else {
            return Ok(None);
        };
        let point = |key: &str| {
            numbers::<3>(object.get(key))
                .ok_or_else(|| RecordError::new(format!("{path}.{key}"), "is not valid"))
        };
        let (from, to) = (point("from")?, point("to")?);
        let refused = |error: AwareError| RecordError::new(path, error.to_string());
        let roll =
            member_roll(object.get("rot"), &format!("{path}.rot"), "scene").map_err(refused)?;
        let frame = member_frame(from, to, roll, up()?).map_err(refused)?;
        let (slabs, no_slabs) = match slabs(record) {
            Ok(slabs) => (slabs, None),
            Err(cause) => (Vec::new(), Some(cause)),
        };
        let id = object.get("id").and_then(Value::as_str).unwrap_or_default();
        let mut member = Self {
            id: id.to_owned(),
            preparations: Vec::new(),
            left_out: Vec::new(),
            origin: from,
            axes: [frame.rolled_x, frame.rolled_y, frame.axis],
            length: distance3(from, to),
            slabs,
            real_ends: Vec::new(),
            bores: Vec::new(),
        };
        let mut taken = Vec::with_capacity(list.len());
        for (index, value) in list.iter().enumerate() {
            let path = format!("{field}[{index}]");
            let one = parse_end_preparation(value, &path, record)?;
            if taken.contains(&(one.end, one.part)) {
                return Err(RecordError::new(
                    format!("{path}.part"),
                    format!(
                        "already has a preparation on the {} at the {}",
                        one.part.words(),
                        one.end.name()
                    ),
                )
                .about("end preparation", &one.id));
            }
            taken.push((one.end, one.part));
            let refusal = if let Some(cause) = &no_slabs {
                Some(cause.clone())
            } else if let Some(slab) = member.slab(one.part) {
                match member.real_end(&one, slab, operations) {
                    Ok(real) => {
                        member.real_ends.push(real);
                        None
                    }
                    Err(cause) => Some(cause),
                }
            } else {
                let cause = format!("the section has no {}", one.part.words());
                Some(Omission::missing_part(cause))
            };
            match refusal {
                Some(cause) => member.left_out.push(member.left_out(&one, cause)),
                None => member.preparations.push(one),
            }
        }
        member.add_bores(operations);
        Ok(Some(member))
    }

    /// The member's own frame in the world: `from`, and the directions of `w`, `d` and the length.
    pub fn frame(&self) -> (Vec3, [Vec3; 3]) {
        (self.origin, self.axes)
    }

    /// Whether `id` is one of this member's preparations, cut or left out.
    pub fn knows(&self, id: &str) -> bool {
        self.preparations.iter().any(|kept| kept.id == id)
            || self.left_out.iter().any(|left| left.id == id)
    }

    fn slab(&self, part: MemberPart) -> Option<&Slab> {
        self.slabs.iter().find(|slab| slab.part == part)
    }

    fn local_direction(&self, direction: Vec3) -> Vec3 {
        self.axes.map(|axis| dot3(direction, axis))
    }

    fn local(&self, point: Vec3) -> Vec3 {
        self.local_direction(add3(point, scale3(self.origin, -1.0)))
    }

    fn world_direction(&self, [w, d, t]: Vec3) -> Vec3 {
        let [along_w, along_d, along_t] = self.axes;
        add3(
            add3(scale3(along_w, w), scale3(along_d, d)),
            scale3(along_t, t),
        )
    }

    fn world(&self, point: Vec3) -> Vec3 {
        add3(self.origin, self.world_direction(point))
    }

    // ───────────────────────────── where the ends are ─────────────────────────────

    /// The member's own end, square to its length.
    fn square_end(&self, end: MemberEnd) -> Plane {
        Plane {
            normal: unit(2, end.outward()),
            offset: match end {
                MemberEnd::Start => 0.0,
                MemberEnd::End => self.length,
            },
        }
    }

    /// The steel of `slab` from the member's own end up to `plane`. A cut takes steel away and never
    /// adds any, so a plane partly beyond the member ends nothing.
    fn beyond(&self, slab: &Slab, plane: &Plane) -> Option<Piece> {
        let within = -PLANE_DISTANCE..=self.length + PLANE_DISTANCE;
        if !end_corners(slab, plane)
            .iter()
            .all(|point| within.contains(&point[2]))
        {
            return None;
        }
        let [start, end] = MemberEnd::ALL.map(|end| end_corners(slab, &self.square_end(end)));
        let [_, beyond] = Piece::between(&start, &end).split(plane.normal, plane.offset);
        beyond
    }

    /// The end or the cut a preparation starts from. Its own plane is used, not the stated one, so
    /// the bevel starts where the steel ends. Or why there is no steel to bevel. All box cuts of the
    /// member count together.
    fn real_end(
        &self,
        one: &EndPreparation,
        slab: &Slab,
        operations: &[Value],
    ) -> Result<RealEnd, Omission> {
        let cuts = self.box_cuts(operations);
        let (plane, covers) = self.end_plane(one, slab, &cuts)?;
        Ok(RealEnd {
            end: one.end,
            part: one.part,
            plane,
            covers,
            partly_cut: bevel_is_partly_cut(one, slab, &plane, &cuts)?,
        })
    }

    /// The plane a slab really ends at, and the slabs that the box cuts end there.
    fn end_plane(
        &self,
        one: &EndPreparation,
        slab: &Slab,
        cuts: &[BoxCut],
    ) -> Result<(Plane, Vec<MemberPart>), Omission> {
        let stated = one
            .plane
            .map(|(origin, normal)| (self.local(origin), self.local_direction(normal)));
        // How far the stated plane is from this one, when it means this one.
        let from_stated = |plane: &Plane| {
            let (origin, normal) = stated?;
            let turned = dot3(plane.normal, normal).clamp(-1.0, 1.0).acos();
            let distance = (dot3(plane.normal, origin) - plane.offset).abs();
            (turned.to_degrees() <= PLANE_ANGLE + 1.0e-6
                && distance <= PLANE_DISTANCE + TOUCH
                && plane.normal[2] * one.end.outward() > TOUCH)
                .then_some(distance)
        };
        let gone = |slab: &Slab, piece: Piece, cuts: &[BoxCut]| {
            left_by(cuts, piece, PLANE_DISTANCE.min(slab.thickness / 2.0)).is_empty()
        };
        let square = self.square_end(one.end);
        let at_own_end = stated.is_none() || from_stated(&square).is_some();
        if at_own_end {
            // Just inside the member, where a box that only touches the end from outside is not.
            let inside = Plane {
                offset: square.offset - PLANE_DISTANCE,
                ..square
            };
            // A box that makes either bevel does not end the member.
            let section = EndSection::new(slab, &square);
            let others = one.sides().fold(cuts.to_vec(), |left, (face, side)| {
                let curve = section.curve(face, side).unwrap_or_default();
                cuts_besides(&section, &curve, &square, &left)
            });
            if !gone(slab, Piece::flat(end_corners(slab, &inside)), &others) {
                return Ok((square, Vec::new()));
            }
        }
        let mut faces: Vec<(f64, Plane)> = Vec::new();
        for cut in cuts {
            for face in cut.faces() {
                if let Some(distance) = from_stated(&face)
                    && let Some(steel) = self.beyond(slab, &face)
                    && cut.cut(&steel).is_some()
                {
                    faces.push((distance, face));
                }
            }
        }
        faces.sort_by(|a, b| a.0.total_cmp(&b.0));
        let ends = |slab: &Slab, face: &Plane| {
            self.beyond(slab, face)
                .is_some_and(|steel| gone(slab, steel, cuts))
        };
        if let Some((_, face)) = faces.iter().find(|(_, face)| ends(slab, face)) {
            let covered = self.slabs.iter().filter(|slab| ends(slab, face));
            return Ok((*face, covered.map(|slab| slab.part).collect()));
        }
        Err(if at_own_end {
            Omission::removed_end(END_REMOVED)
        } else if faces.is_empty() {
            Omission::no_end(NO_SUCH_END)
        } else {
            Omission::incomplete(format!(
                "the box cuts do not remove the whole {} from the member's end up to its `plane`",
                one.part.words()
            ))
        })
    }

    fn box_cuts(&self, operations: &[Value]) -> Vec<BoxCut> {
        self.cut_tools(operations, "box")
            .filter_map(|(_, tool)| {
                let frame = tool.get("frame")?;
                let vector = |key: &str| numbers::<3>(frame.get(key));
                let direction = |key: &str| vector(key).and_then(normalized3);
                let (u, normal) = (direction("uDir")?, direction("normal")?);
                Some(BoxCut {
                    centre: self.local(vector("origin")?),
                    axes: [u, cross3(normal, u), normal].map(|axis| self.local_direction(axis)),
                    half: numbers::<3>(tool.get("halfExtents"))?,
                })
            })
            .collect()
    }

    /// The id and the tool of every `boolean-cut` of one kind on this member.
    fn cut_tools<'a>(
        &'a self,
        operations: &'a [Value],
        kind: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a Value)> {
        let text = |value: &'a Value, key: &str| value.get(key).and_then(Value::as_str);
        operations
            .iter()
            .filter(move |operation| {
                text(operation, "kind") == Some("boolean-cut")
                    && text(operation, "targetId") == Some(self.id.as_str())
            })
            .filter_map(move |operation| {
                let tool = operation.get("tool")?;
                let id = text(operation, "id").unwrap_or_default();
                (text(tool, "kind") == Some(kind)).then_some((id, tool))
            })
    }

    fn add_bores(&mut self, operations: &[Value]) {
        let mut bores: Vec<Bore> = bolt_holes(operations, &self.id)
            .map(|(id, centre, axis, diameter)| Bore {
                id: id.to_owned(),
                centre: self.local(centre),
                axis: self.local_direction(axis),
                diameter,
                reach: [f64::NEG_INFINITY, f64::INFINITY],
            })
            .collect();
        bores.extend(
            self.cut_tools(operations, "cylinder")
                .filter_map(|(id, tool)| {
                    let end = |key: &str| numbers::<3>(tool.get("axis")?.get(key));
                    let (from, to) = (end("from")?, end("to")?);
                    let axis = normalized3(add3(to, scale3(from, -1.0)))?;
                    Some(Bore {
                        id: id.to_owned(),
                        centre: self.local(from),
                        axis: self.local_direction(axis),
                        diameter: tool.get("diameterMm").and_then(Value::as_f64)?,
                        reach: [0.0, distance3(from, to)],
                    })
                }),
        );
        self.bores = bores;
    }

    /// Where a slab ends: at its own preparation's plane, at a box cut that ends it too, or square.
    fn plane_of(&self, slab: &Slab, end: MemberEnd, preparations: &[EndPreparation]) -> Plane {
        let mut found = None;
        for one in preparations.iter().filter(|one| one.end == end) {
            let Some(real) = self
                .real_ends
                .iter()
                .find(|real| one.is_at(real.end, real.part))
            else {
                continue;
            };
            if one.part == slab.part {
                return real.plane;
            }
            if found.is_none() && real.covers.contains(&slab.part) {
                found = Some(real.plane);
            }
        }
        found.unwrap_or_else(|| self.square_end(end))
    }

    fn slab_end<'a>(
        &self,
        slab: &'a Slab,
        end: MemberEnd,
        preparations: &[EndPreparation],
    ) -> Result<SlabEnd<'a>, Omission> {
        let section = EndSection::new(slab, &self.plane_of(slab, end, preparations));
        let own = preparations.iter().find(|one| one.is_at(end, slab.part));
        let chain = section.chain(own)?;
        Ok(SlabEnd { section, chain })
    }

    fn block<'a>(
        &self,
        slab: &'a Slab,
        preparations: &[EndPreparation],
    ) -> Result<Block<'a>, Omission> {
        let [start, end] = MemberEnd::ALL.map(|end| self.slab_end(slab, end, preparations));
        Ok(Block {
            slab,
            ends: [start?, end?],
        })
    }

    // ───────────────────────────── what fits ─────────────────────────────

    fn left_out(&self, one: &EndPreparation, cause: Omission) -> EndLeftOut {
        EndLeftOut {
            id: one.id.clone(),
            member: self.id.clone(),
            end: one.end,
            part: one.part,
            code: cause.code(),
            cause: cause.message,
        }
    }

    /// Whether a slab keeps steel between its two ends through its whole thickness. The ends move
    /// straight along the root line, so its two sides decide.
    fn leaves_steel(&self, slab: &Slab, preparations: &[EndPreparation]) -> bool {
        let Ok(block) = self.block(slab, preparations) else {
            return false;
        };
        slab.span.iter().all(|z| {
            let [start, end] = block.ends.each_ref().map(|end| {
                end.edge(*z)
                    .into_iter()
                    .map(|point| [point[slab.through], point[2]])
                    .collect::<Vec<Vec2>>()
            });
            let before = |a: Option<&Vec2>, b: Option<&Vec2>| {
                a.zip(b).is_some_and(|(a, b)| b[1] - a[1] > SHORTEST_SLAB)
            };
            before(start.first(), end.first())
                && before(start.last(), end.last())
                && !start.windows(2).any(|a| {
                    end.windows(2)
                        .any(|b| segments_intersect(a[0], a[1], b[0], b[1]))
                })
        })
    }

    /// The preparations of the first slab that would be used up: those impossible on their own, else
    /// those that are only possible without each other.
    fn used_up(&self) -> Vec<EndLeftOut> {
        let Some(slab) = self
            .slabs
            .iter()
            .find(|slab| !self.leaves_steel(slab, &self.preparations))
        else {
            return Vec::new();
        };
        let mut involved: Vec<&EndPreparation> = self
            .preparations
            .iter()
            .filter(|one| one.part == slab.part)
            .collect();
        if involved.is_empty() {
            involved = self.preparations.iter().collect();
        }
        let cause = format!(
            "it would leave no steel between the two ends of the {}",
            slab.part.words()
        );
        let alone: Vec<EndLeftOut> = involved
            .iter()
            .filter(|one| !self.leaves_steel(slab, std::slice::from_ref(**one)))
            .map(|one| self.left_out(one, Omission::no_steel(cause.clone())))
            .collect();
        if !alone.is_empty() {
            return alone;
        }
        involved
            .iter()
            .map(|one| {
                let others = involved
                    .iter()
                    .filter(|other| !one.is_at(other.end, other.part))
                    .map(|other| format!("`{}`", other.id))
                    .collect::<Vec<_>>();
                let cause = if others.is_empty() {
                    cause.clone()
                } else {
                    format!("{cause} together with {}", others.join(", "))
                };
                self.left_out(one, Omission::no_steel(cause))
            })
            .collect()
    }

    /// The first hole that reaches the steel a preparation removes.
    fn hole_in_the_way(&self, one: &EndPreparation) -> Option<&str> {
        let slab = self.slab(one.part)?;
        let SlabEnd { section, chain } = self.slab_end(slab, one.end, &self.preparations).ok()?;
        let [near, far] = slab.span;
        let zones: Vec<[Vec2; 4]> = chain
            .into_iter()
            .filter(|[y, x]| x - section.plane_at(*y) > TOUCH)
            .map(|[y, x]| {
                let plane = section.plane_at(y);
                [(plane, near), (plane, far), (x, far), (x, near)]
                    .map(|(x, z)| [z, section.point([y, x], z)[2]])
            })
            .collect();
        let middle = (slab.low + slab.high) / 2.0;
        let in_slab = |[w, d, t]: Vec3| {
            let place = [w, d];
            [place[slab.across()], t, place[slab.through] * slab.front]
        };
        self.bores.iter().find_map(|bore| {
            let [u, v, w] = in_slab(bore.centre);
            let hole = Hole::through(
                &bore.id,
                [u, v, w - middle],
                in_slab(bore.axis),
                bore.diameter,
                slab.thickness / 2.0,
                bore.reach,
            )?;
            zones
                .iter()
                .any(|zone| reaches(hole.a, hole.b, zone) <= hole.radius + TOUCH)
                .then_some(bore.id.as_str())
        })
    }

    fn leave_out(&mut self, gone: Vec<EndLeftOut>) {
        self.preparations
            .retain(|kept| !gone.iter().any(|left| kept.is_at(left.end, left.part)));
        self.left_out.extend(gone);
    }

    /// Leave out what the geometry does not allow, one cause at a time, until the rest is possible.
    pub(super) fn settle(&mut self) {
        let shapeless = self
            .preparations
            .iter()
            .filter_map(|one| {
                let slab = self.slab(one.part)?;
                let cause = self.slab_end(slab, one.end, &self.preparations).err()?;
                Some(self.left_out(one, cause))
            })
            .collect();
        self.leave_out(shapeless);
        while !self.preparations.is_empty() {
            let mut gone = self.used_up();
            if gone.is_empty() {
                gone = self
                    .preparations
                    .iter()
                    .filter_map(|one| {
                        let hole = self.hole_in_the_way(one)?;
                        let cause = format!("hole `{hole}` reaches the steel it removes");
                        Some(self.left_out(one, Omission::hole(cause)))
                    })
                    .collect();
            }
            if gone.is_empty() {
                let has_no_tool = |one: &&EndPreparation| {
                    one.sides()
                        .any(|(face, _)| self.cutting_tool(one, face).is_none())
                };
                let cause = "the faces of its cut cannot be split into triangles";
                gone = self
                    .preparations
                    .iter()
                    .filter(has_no_tool)
                    .map(|one| self.left_out(one, Omission::tool_mesh(cause)))
                    .collect();
            }
            if gone.is_empty() {
                break;
            }
            self.leave_out(gone);
        }
        if !self.preparations.is_empty() && self.mesh().is_none() {
            let cause = "the member's faces cannot be split into triangles";
            let gone = self
                .preparations
                .iter()
                .map(|one| self.left_out(one, Omission::member_mesh(cause)))
                .collect();
            self.leave_out(gone);
        }
    }

    // ───────────────────────────── bodies ─────────────────────────────

    /// The finished member as one closed body, in the member's frame: every slab with its own ends,
    /// without the faces where web and flange meet. `None` only when a face cannot be split into
    /// triangles.
    pub fn mesh(&self) -> Option<Mesh> {
        let mut faces = Faces::default();
        let mut flanges = Vec::with_capacity(2);
        let mut web = None;
        for slab in &self.slabs {
            let block = self.block(slab, &self.preparations).ok()?;
            if slab.part == MemberPart::Web {
                web = Some(block);
            } else {
                flanges.push(block);
            }
        }
        let web = web?;
        // By the end of the web's span each flange is on.
        let mut seams: [Option<[Seam; 2]>; 2] = [None, None];
        for flange in &flanges {
            let level = flange.slab.front * flange.slab.low;
            let seam = [0, 1].map(|end| Seam::new(&flange.ends[end], &web.ends[end], level));
            add_flange(&mut faces, flange, &web, &seam);
            seams[usize::from(flange.slab.part == MemberPart::TopFlange)] = Some(seam);
        }
        add_web(&mut faces, &web, &seams);
        faces.finish()
    }

    /// The closed body that cuts one side of a preparation, in the member's frame. It reaches past
    /// the steel everywhere except at a flange's inner face, where it stops exactly, so the web is
    /// never cut from the flange nor the flange from the web.
    pub fn cutting_tool(&self, one: &EndPreparation, face: Face) -> Option<Mesh> {
        let cut = one.side(face)?;
        let slab = self.slab(one.part)?;
        let section = EndSection::new(slab, &self.plane_of(slab, one.end, &self.preparations));
        let (root, up, limit, _) = section.levels(face, cut);
        let mut ring = section.curve(face, cut).ok()?;
        let outside = section.plane_at(root).min(section.plane_at(limit)) - OVERSHOOT;
        let top = ring.last().copied()?;
        if slab.part != MemberPart::Web && face == Face::Back {
            ring.push([limit, outside]);
        } else {
            let above = limit + up * OVERSHOOT;
            ring.extend([[above, top[1]], [above, outside]]);
        }
        ring.push([root, outside]);
        let ring = counter_clockwise(ring);

        let past = |joined: bool| if joined { 0.0 } else { OVERSHOOT };
        let near = slab.span[0] - past(slab.joined[0]);
        let far = slab.span[1] + past(slab.joined[1]);
        let mut faces = Faces::default();
        for (index, a) in ring.iter().enumerate() {
            let b = ring[(index + 1) % ring.len()];
            let corners = [(*a, near), (*a, far), (b, far), (b, near)];
            faces.face(
                corners.map(|(point, z)| section.point(point, z)),
                section.direction([b[1] - a[1], a[0] - b[0]]),
            );
        }
        for (z, sign) in [(near, -1.0), (far, 1.0)] {
            faces.face(
                ring.iter().map(|point| section.point(*point, z)),
                unit(slab.across(), sign),
            );
        }
        faces.finish()
    }

    // ───────────────────────────── the web ─────────────────────────────

    /// What a reader should know about a preparation that is cut.
    pub fn notes(&self, one: &EndPreparation) -> Vec<Note> {
        let part = one.part.words();
        let mut notes = Vec::new();
        if one.part != MemberPart::Web && one.back.is_some() {
            notes.push(Note {
                code: "web-in-the-way",
                message: format!(
                    "end preparation `{}` bevels the inner face of the {part}, and the web crosses that face: the web is left uncut, so the bevel cannot be cut or welded there without an access hole",
                    one.id
                ),
            });
        }
        let partly_cut = |real: &RealEnd| real.partly_cut && one.is_at(real.end, real.part);
        if self.real_ends.iter().any(partly_cut) {
            notes.push(Note {
                code: "bevel-partly-cut",
                message: format!(
                    "a box cut removes a part of the bevel of end preparation `{}` on the {part} at the {} of member `{}`",
                    one.id,
                    one.end.name(),
                    self.id
                ),
            });
        }
        notes
    }

    /// A note when a weld that names one of this member's flange preparations runs through the web.
    pub(super) fn web_in_the_way(&self, weld: &GrooveWeld) -> Option<Note> {
        let named = self
            .preparations
            .iter()
            .any(|one| one.part != MemberPart::Web && weld.preparation_ids.contains(&one.id));
        let web = self.slab(MemberPart::Web).filter(|_| named)?;
        let ends = MemberEnd::ALL.map(|end| self.plane_of(web, end, &self.preparations));
        let (rings, _) = sections(weld);
        let (mut crossing, mut volume) = (0.0, 0.0);
        for segment in 0..weld.segments() {
            let run = self.local_direction(along(weld, segment));
            let start = self.local(weld.path[segment]);
            if run[0].abs() < 0.5 {
                continue;
            }
            let length = distance3(weld.path[segment], weld.path[weld.segment_end(segment)]);
            let sides = [web.low, web.high].map(|w| (w - start[0]) / run[0]);
            let from = sides[0].min(sides[1]).max(0.0);
            let to = sides[0].max(sides[1]).min(length);
            if to - from <= LEAST_CROSSING {
                continue;
            }
            let middle = add3(start, scale3(run, (from + to) / 2.0));
            let across = self.local_direction(weld.across[segment]);
            let into = self.local_direction(weld.into[segment]);
            let place = |[x, d]: Vec2| add3(middle, add3(scale3(across, x), scale3(into, d)));
            let area: f64 = rings
                .iter()
                .map(|ring| {
                    let mut ring = clip(ring, |point| place(point)[1] - web.span[0]);
                    ring = clip(&ring, |point| web.span[1] - place(point)[1]);
                    for end in &ends {
                        ring = clip(&ring, |point| end.offset - dot3(end.normal, place(point)));
                    }
                    twice_area(&ring).abs() / 2.0
                })
                .sum();
            if area > LEAST_OVERLAP {
                crossing += to - from;
                volume += area * (to - from);
            }
        }
        (volume > 0.0).then(|| Note {
            code: "web-in-the-way",
            message: format!(
                "the weld runs through the web of member `{}` over {crossing:.1} mm ({volume:.0} mm3 of overlap): it needs an access hole, a backing bar, or a separate weld on each side of the web",
                self.id
            ),
        })
    }

    // ───────────────────────────── for the weld fit ─────────────────────────────

    /// The section of a preparation's end; `None` only for a preparation of another member.
    fn end_section(&self, one: &EndPreparation) -> Option<EndSection<'_>> {
        let slab = self.slab(one.part)?;
        let plane = self.plane_of(slab, one.end, &self.preparations);
        Some(EndSection::new(slab, &plane))
    }

    /// Unit directions of a prepared end in the world: along its root line, into the member square to
    /// the end, and along the end towards the front face.
    pub(super) fn end_directions(&self, one: &EndPreparation) -> Option<[Vec3; 3]> {
        let section = self.end_section(one)?;
        let mut root = [0.0; 3];
        root[section.slab.across()] = section.inward[1];
        root[2] = -section.inward[0];
        Some(
            [
                root,
                section.direction([-section.sin, section.cos]),
                section.direction([section.cos, section.sin]),
            ]
            .map(|direction| self.world_direction(direction)),
        )
    }

    /// A prepared face as a weld sees it: its depth measured along the end.
    pub(super) fn cut_along_end(&self, one: &EndPreparation, face: Face) -> Option<SideCut> {
        Some(one.side(face)?.along_slope(self.end_section(one)?.cos))
    }

    /// The two ends of the line at `h` above a prepared face's root line, in the world.
    pub(super) fn slope_line(
        &self,
        one: &EndPreparation,
        face: Face,
        h: f64,
    ) -> Option<(Vec3, Vec3)> {
        let section = self.end_section(one)?;
        let cut = one.side(face)?;
        let along_end = cut.along_slope(section.cos);
        let h = h.min(along_end.depth);
        let setback = along_end.setback(h);
        let point = section.on_slope(face, cut, [h, setback]);
        let [near, far] = section
            .slab
            .span
            .map(|z| self.world(section.point(point, z)));
        Some((near, far))
    }
}

/// The end faces of a block, one per piece of its chain. `extra` gives the points that neighbouring
/// faces put on a piece: on its first line, and on its near and far side.
fn add_ends(
    faces: &mut Faces,
    block: &Block,
    extra: impl Fn(usize, usize) -> (Vec<Vec3>, [Option<Vec3>; 2]),
) {
    let [near, far] = block.slab.span;
    for (which, end) in block.ends.iter().enumerate() {
        for piece in 0..end.last() {
            let (first_line, [near_side, far_side]) = extra(which, piece);
            let mut ring = vec![end.at(piece, near)];
            ring.extend(near_side);
            ring.extend([end.at(piece + 1, near), end.at(piece + 1, far)]);
            ring.extend(far_side);
            ring.push(end.at(piece, far));
            ring.extend(first_line.into_iter().rev());
            let (a, b) = (end.chain[piece], end.chain[piece + 1]);
            // The steel is on the `+x` side of the chain.
            let outward = end.section.direction([b[1] - a[1], a[0] - b[0]]);
            faces.face(ring, outward);
        }
    }
}

/// The side of a block at `z`: its two ends, and `extra` points along its back face.
fn side_ring(block: &Block, z: f64, extra: Vec<Vec3>) -> Vec<Vec3> {
    let [start, end] = &block.ends;
    let mut ring = start.edge(z);
    ring.extend(end.edge(z).into_iter().rev());
    ring.extend(extra.into_iter().rev());
    ring
}

/// Every face of a flange, and what the web leaves open of the plane between them.
fn add_flange(faces: &mut Faces, flange: &Block, web: &Block, seams: &[Seam; 2]) {
    let slab = flange.slab;
    let [near, far] = slab.span;
    let [start, end] = &flange.ends;
    let outer = unit(slab.through, slab.front);
    let inner = unit(slab.through, -slab.front);

    add_ends(faces, flange, |which, piece| {
        let line = if piece == 0 {
            seams[which].on_flange_line()
        } else {
            Vec::new()
        };
        (line, [None, None])
    });
    let (first, last) = (start.last(), end.last());
    faces.face(
        [
            start.at(first, near),
            start.at(first, far),
            end.at(last, far),
            end.at(last, near),
        ],
        outer,
    );
    for (tip, wall, high, sign) in [
        (near, web.slab.low, false, -1.0),
        (far, web.slab.high, true, 1.0),
    ] {
        let [(web_start, flange_start), (web_end, flange_end)] =
            seams.each_ref().map(|seam| seam.at_wall(high));
        let on_wall = between([web_start, web_end], flange_start, flange_end);
        let flush = (wall - tip).abs() <= TOUCH;
        let on_tip = if flush { on_wall.clone() } else { Vec::new() };
        faces.face(side_ring(flange, tip, on_tip), unit(slab.across(), sign));
        if !flush {
            let mut ring = vec![end.at(0, tip), start.at(0, tip), flange_start];
            ring.extend(on_wall);
            ring.push(flange_end);
            faces.face(ring, inner);
        }
    }
    // Where one of the two ends reaches past the other, the plane between them is open.
    for (seam, outward) in seams.iter().zip([-1.0, 1.0]) {
        let mut from = 0;
        for to in 1..seam.web.len() {
            if !seam.meets[to] && to + 1 < seam.web.len() {
                continue;
            }
            let past: f64 = (from..=to)
                .map(|index| (seam.web[index][2] - seam.flange[index][2]) * outward)
                .sum();
            let mut ring = seam.web[from..=to].to_vec();
            ring.extend([seam.flange[to], seam.flange[from]]);
            // The web's own top looks towards the flange, the flange's inner face away from it.
            faces.face(ring, if past > 0.0 { outer } else { inner });
            from = to;
        }
    }
}

/// Every face of the web. `seams` are those with the bottom and with the top flange.
fn add_web(faces: &mut Faces, web: &Block, seams: &[Option<[Seam; 2]>; 2]) {
    let slab = web.slab;
    let split = |side: usize, which: usize, piece: usize| {
        seams[side]
            .as_ref()
            .and_then(|seam| seam[which].splits[piece])
    };
    add_ends(faces, web, |which, piece| {
        let on_sides = [0, 1].map(|side| split(side, which, piece));
        (Vec::new(), on_sides)
    });
    let [near, far] = slab.span;
    let [start, end] = &web.ends;
    for high in [false, true] {
        let (first, last) = if high {
            (start.last(), end.last())
        } else {
            (0, 0)
        };
        let on_flange = |side: usize, low: Vec3, high_end: Vec3| {
            seams[side].as_ref().map_or_else(Vec::new, |seam| {
                let points = seam.each_ref().map(|seam| seam.at_wall(high).1);
                between(points, low, high_end)
            })
        };
        let (near_start, near_end) = (start.at(first, near), end.at(last, near));
        let (far_start, far_end) = (start.at(first, far), end.at(last, far));
        let mut ring = vec![near_start];
        ring.extend(on_flange(0, near_start, near_end));
        ring.extend([near_end, far_end]);
        ring.extend(on_flange(1, far_start, far_end).into_iter().rev());
        ring.push(far_start);
        faces.face(ring, unit(slab.through, if high { 1.0 } else { -1.0 }));
    }
    for (index, z) in slab.span.into_iter().enumerate() {
        if !slab.joined[index] {
            let sign = if index == 0 { -1.0 } else { 1.0 };
            faces.face(side_ring(web, z, Vec::new()), unit(slab.across(), sign));
        }
    }
}
