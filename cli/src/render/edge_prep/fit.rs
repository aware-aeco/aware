//! Whether a groove weld fits the bevels it is linked to.
//!
//! What must match is the sloped face itself: its root line, its angle and its radius. Depths are
//! not compared for equality, because a thicker plate standing proud of the path plane has a deeper
//! bevel on the same slope; a bevel shallower than the weld is a difference.

use super::weld::{along, end_point};
use super::{
    EdgePreparation, Face, GrooveWeld, Note, Part, PlateBody, ResolvedPlate, SideCut, WeldFace,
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

/// A linked preparation and what of it the weld has used.
struct Linked<'a> {
    plate: &'a PlateBody,
    preparation: &'a EdgePreparation,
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
    let (edge, inward) = link.plate.edge_directions(link.preparation.edge);
    let run = degrees_between(edge, along(weld, segment));
    let away = scale3(weld.across[segment], link.part.sign());
    run.min(180.0 - run).max(degrees_between(inward, away))
}

/// The plate face on the slope's side of the joint.
fn plate_face(weld: &GrooveWeld, segment: usize, slope: &Slope, plate: &PlateBody) -> Face {
    let into = dot3(plate.normal(), weld.into[segment]);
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
    let id = &link.preparation.id;
    let face = plate_face(weld, segment, slope, link.plate);
    let Some(cut) = link.preparation.side(face) else {
        return vec![format!("`{id}` has no {} preparation", face.name())];
    };
    let mut found = Vec::new();
    let turned = turned_by(weld, segment, link);
    if turned > ANGLE_TOLERANCE {
        found.push(format!("`{id}` runs {turned:.2} degrees off the path"));
    }
    let [[x, d], _] = slope.section_points(weld);
    let start = weld.path[segment];
    let root = link.plate.root_level(face, cut.depth);
    let (one, two) = link.plate.edge_ends(link.preparation.edge, root);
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
    if let (Some(plate), Some(weld)) = (cut.radius, slope.cut.radius)
        && (plate - weld).abs() > LENGTH_TOLERANCE
    {
        found.push(format!(
            "`{id}` has a radius of {plate} mm, the weld {weld} mm"
        ));
    }
    if cut.depth < slope.cut.depth - LENGTH_TOLERANCE {
        found.push(format!(
            "`{id}` is {} mm deep, the weld {} mm",
            cut.depth, slope.cut.depth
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
                    let face = plate_face(weld, segment, slope, link.plate);
                    let cut = link.preparation.side(face)?;
                    let level = link.plate.root_level(face, cut.depth)
                        + match face {
                            Face::Front => h,
                            Face::Back => -h,
                        };
                    let (one, two) = link.plate.edge_ends(link.preparation.edge, level);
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

/// Compare a groove weld with the plates' preparations it names.
pub(super) fn check_fit(weld: &GrooveWeld, plates: &[ResolvedPlate]) -> (Fit, Vec<Note>) {
    let mut found: Vec<String> = Vec::new();
    let mut lost: Vec<String> = Vec::new();
    let mut links: Vec<Linked> = Vec::with_capacity(weld.preparation_ids.len());
    for id in &weld.preparation_ids {
        let Some(plate) = plates.iter().map(|plate| &plate.body).find(|p| p.knows(id)) else {
            lost.push(format!(
                "linked edge preparation `{id}` is not in the scene"
            ));
            continue;
        };
        let Some(preparation) = plate.preparations.iter().find(|kept| kept.id == *id) else {
            lost.push(format!("linked edge preparation `{id}` could not be made"));
            continue;
        };
        let part = if plate.id == weld.main_id {
            Part::Main
        } else if plate.id == weld.secondary_id {
            Part::Secondary
        } else {
            found.push(format!(
                "`{id}` is on plate `{}`, which is neither part of this weld",
                plate.id
            ));
            continue;
        };
        links.push(Linked {
            plate,
            preparation,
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
                        let link = &mut links[index];
                        link.used.push(plate_face(weld, segment, slope, link.plate));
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
                let link = &mut links[index];
                link.used.push(plate_face(weld, segment, slope, link.plate));
            }
        }
    }
    for link in &links {
        let id = &link.preparation.id;
        if link.used.is_empty() && !link.runs_along {
            found.push(format!("`{id}` is not along any sloped face of the weld"));
            continue;
        }
        // Partial penetration may leave a bevel open; complete penetration fills every one.
        for (face, _) in link.preparation.sides() {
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
