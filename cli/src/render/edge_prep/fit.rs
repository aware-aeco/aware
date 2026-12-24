//! Whether a groove weld fits the bevels it is linked to.
//!
//! What must match is the sloped face itself: its root line, its angle and its radius. Depths are
//! not compared for equality, because a thicker plate standing proud of the path plane has a deeper
//! bevel on the same slope; a bevel shallower than the weld is a difference. On a sloped member end
//! the depth is the one along the end, which is where the weld's depth is measured.

use super::weld::{along, end_point};
use super::{
    EdgePreparation, EndPreparation, Face, GrooveWeld, MemberBody, Note, Part, PlateBody,
    ResolvedMember, ResolvedPlate, SideCut, WeldFace,
};
use crate::render::geom::{Vec3, add3, dot3, scale3};

/// Largest accepted difference in mm.
const LENGTH_TOLERANCE: f64 = 0.1;
/// Largest accepted difference in degrees.
const ANGLE_TOLERANCE: f64 = 0.1;
/// An edge within this many degrees of a path segment is the edge meant for it; the difference is
/// then measured and reported.
const SAME_RUN: f64 = 5.0;

/// The outcome of the check, as the receipt states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Checked,
    Differs,
    NotChecked,
}

impl Fit {
    pub fn name(self) -> &'static str {
        match self {
            Fit::Checked => "checked",
            Fit::Differs => "differs",
            Fit::NotChecked => "not-checked",
        }
    }
}

/// A preparation that is cut, with the steel it is cut in.
#[derive(Clone, Copy)]
enum Prepared<'a> {
    Edge(&'a PlateBody, &'a EdgePreparation),
    End(&'a MemberBody, &'a EndPreparation),
}

impl<'a> Prepared<'a> {
    /// The preparation `id`; `Err` says why there is none.
    fn find(
        id: &str,
        plates: &'a [ResolvedPlate],
        members: &'a [ResolvedMember],
    ) -> Result<Self, String> {
        let not_made = || format!("linked edge preparation `{id}` could not be made");
        if let Some(plate) = plates.iter().map(|plate| &plate.body).find(|p| p.knows(id)) {
            let kept = plate.preparations.iter().find(|kept| kept.id == *id);
            return kept
                .map(|kept| Self::Edge(plate, kept))
                .ok_or_else(not_made);
        }
        let Some(member) = members.iter().map(|one| &one.body).find(|m| m.knows(id)) else {
            return Err(format!(
                "linked edge preparation `{id}` is not in the scene"
            ));
        };
        let kept = member.preparations.iter().find(|kept| kept.id == *id);
        kept.map(|kept| Self::End(member, kept))
            .ok_or_else(not_made)
    }

    fn id(self) -> &'a str {
        match self {
            Self::Edge(_, one) => &one.id,
            Self::End(_, one) => &one.id,
        }
    }

    /// What it is cut in, and that record's id.
    fn steel(self) -> (&'static str, &'a str) {
        match self {
            Self::Edge(plate, _) => ("plate", &plate.id),
            Self::End(member, _) => ("member", &member.id),
        }
    }

    /// Unit directions: along the edge, into the steel, and towards the front face.
    fn directions(self) -> Option<[Vec3; 3]> {
        match self {
            Self::Edge(plate, one) => {
                let (edge, inward) = plate.edge_directions(one.edge);
                Some([edge, inward, plate.normal()])
            }
            Self::End(member, one) => member.end_directions(one),
        }
    }

    fn side(self, face: Face) -> Option<SideCut> {
        match self {
            Self::Edge(_, one) => one.side(face).cloned(),
            Self::End(member, one) => member.cut_along_end(one, face),
        }
    }

    fn faces(self) -> Vec<Face> {
        [Face::Front, Face::Back]
            .into_iter()
            .filter(|face| match self {
                Self::Edge(_, one) => one.side(*face).is_some(),
                Self::End(_, one) => one.side(*face).is_some(),
            })
            .collect()
    }

    /// The two ends of the edge line at `h` above the root line of a prepared face.
    fn line(self, face: Face, h: f64) -> Option<(Vec3, Vec3)> {
        match self {
            Self::Edge(plate, one) => {
                let level = plate.root_level(face, one.side(face)?.depth)
                    + match face {
                        Face::Front => h,
                        Face::Back => -h,
                    };
                Some(plate.edge_ends(one.edge, level))
            }
            Self::End(member, one) => member.slope_line(one, face, h),
        }
    }
}

/// A linked preparation and what of it the weld has used.
struct Linked<'a> {
    prepared: Prepared<'a>,
    /// See [`Prepared::directions`].
    directions: [Vec3; 3],
    part: Part,
    runs_along: bool,
    used: Vec<Face>,
}

/// One sloped face of the weld.
struct Slope<'a> {
    face: WeldFace,
    part: Part,
    cut: &'a SideCut,
}

impl Slope<'_> {
    /// The section points at the root line and at the weld's surface.
    fn section_points(&self, weld: &GrooveWeld) -> [[f64; 2]; 2] {
        let x = self.part.sign() * weld.root_opening / 2.0;
        let surface = x + self.part.sign() * self.cut.setback(self.cut.depth);
        match self.face {
            WeldFace::Arrow => [[x, self.cut.depth], [surface, 0.0]],
            WeldFace::Other => [
                [x, weld.joint_thickness - self.cut.depth],
                [surface, weld.joint_thickness],
            ],
        }
    }

    fn describe(&self) -> String {
        format!("{} side, {} part", self.face.name(), self.part.name())
    }
}

fn from_to(from: Vec3, to: Vec3) -> Vec3 {
    add3(to, scale3(from, -1.0))
}

/// The angle in degrees between two unit directions.
fn degrees_between(a: Vec3, b: Vec3) -> f64 {
    dot3(a, b).clamp(-1.0, 1.0).acos().to_degrees()
}

fn runs_along(weld: &GrooveWeld, segment: usize, link: &Linked) -> bool {
    turned_by(weld, segment, link) <= SAME_RUN
}

/// How far the edge is turned from the segment, in degrees.
fn turned_by(weld: &GrooveWeld, segment: usize, link: &Linked) -> f64 {
    let [edge, inward, _] = link.directions;
    let run = degrees_between(edge, along(weld, segment));
    let away = scale3(weld.across[segment], link.part.sign());
    run.min(180.0 - run).max(degrees_between(inward, away))
}

/// The face of the steel on the slope's side of the joint.
fn steel_face(weld: &GrooveWeld, segment: usize, slope: &Slope, link: &Linked) -> Face {
    let [_, _, front] = link.directions;
    let into = dot3(front, weld.into[segment]);
    let outward = match slope.face {
        WeldFace::Arrow => -into,
        WeldFace::Other => into,
    };
    if outward > 0.0 {
        Face::Front
    } else {
        Face::Back
    }
}

/// Every measured difference between a slope of the weld and one linked bevel.
fn differences(weld: &GrooveWeld, segment: usize, slope: &Slope, link: &Linked) -> Vec<String> {
    let id = link.prepared.id();
    let face = steel_face(weld, segment, slope, link);
    let (Some(cut), Some((one, two))) = (link.prepared.side(face), link.prepared.line(face, 0.0))
    else {
        return vec![format!("`{id}` has no {} preparation", face.name())];
    };
    let mut found = Vec::new();
    let turned = turned_by(weld, segment, link);
    if turned > ANGLE_TOLERANCE {
        found.push(format!("`{id}` runs {turned:.2} degrees off the path"));
    }
    let [[x, d], _] = slope.section_points(weld);
    let start = weld.path[segment];
    let farthest = |direction: Vec3, wanted: f64| {
        [one, two]
            .map(|end| dot3(from_to(start, end), direction))
            .into_iter()
            .max_by(|a, b| (a - wanted).abs().total_cmp(&(b - wanted).abs()))
            .unwrap_or(wanted)
    };
    let sign = link.part.sign();
    let gap = farthest(weld.across[segment], x) * sign;
    if (gap - x * sign).abs() > LENGTH_TOLERANCE {
        found.push(format!(
            "the edge of `{id}` is {gap:.2} mm from the path, half the root opening is {:.2} mm",
            x * sign
        ));
    }
    let deep = farthest(weld.into[segment], d);
    if (deep - d).abs() > LENGTH_TOLERANCE {
        found.push(format!(
            "the root line of `{id}` is {deep:.2} mm below the arrow side, the weld's is {d:.2} mm"
        ));
    }
    if cut.form != slope.cut.form {
        found.push(format!(
            "`{id}` has form {}, the weld needs {}",
            cut.form.name(),
            slope.cut.form.name()
        ));
    }
    if (cut.angle - slope.cut.angle).abs() > ANGLE_TOLERANCE {
        found.push(format!(
            "`{id}` has an angle of {} degrees, the weld {}",
            cut.angle, slope.cut.angle
        ));
    }
    if let (Some(steel), Some(weld)) = (cut.radius, slope.cut.radius)
        && (steel - weld).abs() > LENGTH_TOLERANCE
    {
        found.push(format!(
            "`{id}` has a radius of {steel} mm, the weld {weld} mm"
        ));
    }
    if cut.depth < slope.cut.depth - LENGTH_TOLERANCE {
        found.push(format!(
            "`{id}` is {} mm deep, the weld {} mm",
            // The depth along a sloped end has no short decimal form.
            (cut.depth * 1.0e6).round() / 1.0e6,
            slope.cut.depth
        ));
    }
    found
}

/// How much of the slope's length the matching bevels leave uncovered, at the root and the surface.
fn uncovered(weld: &GrooveWeld, segment: usize, slope: &Slope, links: &[&Linked]) -> f64 {
    let direction = along(weld, segment);
    let start = weld.path[segment];
    let run = |point: Vec3| dot3(from_to(start, point), direction);
    slope
        .section_points(weld)
        .into_iter()
        .zip([0.0, slope.cut.depth])
        .map(|(point, h)| {
            let from = run(end_point(weld, segment, false, point));
            let to = run(end_point(weld, segment, true, point));
            let mut spans: Vec<[f64; 2]> = links
                .iter()
                .filter_map(|link| {
                    let face = steel_face(weld, segment, slope, link);
                    let (one, two) = link.prepared.line(face, h)?;
                    let (one, two) = (run(one), run(two));
                    Some([one.min(two), one.max(two)])
                })
                .collect();
            spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let (mut reached, mut missing) = (from, 0.0);
            for [low, high] in spans {
                missing += (low.min(to) - reached).max(0.0);
                reached = reached.max(high);
            }
            missing + (to - reached).max(0.0)
        })
        .fold(0.0, f64::max)
}

/// Compare a groove weld with the preparations it names, on plates and on member ends.
pub(super) fn check_fit(
    weld: &GrooveWeld,
    plates: &[ResolvedPlate],
    members: &[ResolvedMember],
) -> (Fit, Vec<Note>) {
    let mut found: Vec<String> = Vec::new();
    let mut lost: Vec<String> = Vec::new();
    let mut links: Vec<Linked> = Vec::with_capacity(weld.preparation_ids.len());
    for id in &weld.preparation_ids {
        let prepared = match Prepared::find(id, plates, members) {
            Ok(prepared) => prepared,
            Err(cause) => {
                lost.push(cause);
                continue;
            }
        };
        let (kind, owner) = prepared.steel();
        let part = if owner == weld.main_id {
            Part::Main
        } else if owner == weld.secondary_id {
            Part::Secondary
        } else {
            found.push(format!(
                "`{id}` is on {kind} `{owner}`, which is neither part of this weld"
            ));
            continue;
        };
        let Some(directions) = prepared.directions() else {
            lost.push(format!("linked edge preparation `{id}` could not be made"));
            continue;
        };
        links.push(Linked {
            prepared,
            directions,
            part,
            runs_along: false,
            used: Vec::new(),
        });
    }

    let slopes: Vec<Slope> = weld
        .sides()
        .flat_map(|(face, side)| {
            [Part::Main, Part::Secondary]
                .into_iter()
                .filter_map(move |part| side.slope(part).map(|cut| Slope { face, part, cut }))
        })
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for slope in &slopes {
        for segment in 0..weld.segments() {
            let mut matching = Vec::new();
            let mut nearest: Option<(usize, Vec<String>)> = None;
            for (index, link) in links.iter_mut().enumerate() {
                if link.part != slope.part || !runs_along(weld, segment, link) {
                    continue;
                }
                link.runs_along = true;
                let differs = differences(weld, segment, slope, link);
                if differs.is_empty() {
                    matching.push(index);
                } else if nearest
                    .as_ref()
                    .is_none_or(|(_, best)| differs.len() < best.len())
                {
                    nearest = Some((index, differs));
                }
            }
            if matching.is_empty() {
                match nearest {
                    Some((index, differs)) => {
                        let face = steel_face(weld, segment, slope, &links[index]);
                        links[index].used.push(face);
                        found.extend(differs);
                    }
                    None => missing.push(format!(
                        "the {} has no linked edge preparation along path segment {segment}",
                        slope.describe()
                    )),
                }
                continue;
            }
            let matched: Vec<&Linked> = matching.iter().map(|index| &links[*index]).collect();
            let gap = uncovered(weld, segment, slope, &matched);
            if gap > LENGTH_TOLERANCE {
                found.push(format!(
                    "{gap:.2} mm of the {} has no bevel along path segment {segment}",
                    slope.describe()
                ));
            }
            for index in matching {
                let face = steel_face(weld, segment, slope, &links[index]);
                links[index].used.push(face);
            }
        }
    }
    for link in &links {
        let id = link.prepared.id();
        if link.used.is_empty() && !link.runs_along {
            found.push(format!("`{id}` is not along any sloped face of the weld"));
            continue;
        }
        // Partial penetration may leave a bevel open; complete penetration fills every one.
        for face in link.prepared.faces() {
            if weld.complete && !link.used.contains(&face) {
                found.push(format!(
                    "the {} preparation of `{id}` has no matching groove",
                    face.name()
                ));
            }
        }
    }
    found.dedup();
    outcome(found, lost, missing, slopes.is_empty())
}

fn outcome(
    found: Vec<String>,
    lost: Vec<String>,
    missing: Vec<String>,
    no_slopes: bool,
) -> (Fit, Vec<Note>) {
    let unchecked = !lost.is_empty();
    let unprepared: Vec<String> = lost.into_iter().chain(missing).collect();
    let mut notes = Vec::new();
    let fit = if !unchecked && !found.is_empty() {
        notes.push(Note {
            code: "groove-misfit",
            message: format!("the weld does not fit its bevels: {}", found.join("; ")),
        });
        Fit::Differs
    } else if !unprepared.is_empty() || no_slopes {
        Fit::NotChecked
    } else {
        Fit::Checked
    };
    if !unprepared.is_empty() {
        notes.push(Note {
            code: "groove-preparation-missing",
            message: format!(
                "the weld may overlap uncut steel: {}",
                unprepared.join("; ")
            ),
        });
    }
    (fit, notes)
}
