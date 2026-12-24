//! Reading and checking `edgePreparations` and `endPreparations` records and groove weld operations.

use serde_json::{Map, Value};

use super::member::part_thickness;
use super::{
    Backing, EdgePreparation, EndPreparation, Form, GrooveShape, GrooveWeld, MemberEnd, MemberPart,
    Part, RecordError, SideCut, SideKind, WeldSide,
};
use crate::render::geom::{Vec3, add3, cross3, distance3, dot3, normalized3, scale3};

/// Largest error in mm between a stated root face and what the depths leave.
const ROOT_FACE_TOLERANCE: f64 = 0.01;
/// Depths that together equal the thickness must pass whatever their last digit is.
const DEPTH_TOLERANCE: f64 = 1.0e-6;
/// Path points closer than this in mm are one point.
const SAME_POINT: f64 = 1.0e-6;
/// Largest cosine between directions that must be perpendicular, which allows for directions
/// written with four decimals.
const SQUARE_TOLERANCE: f64 = 1.0e-3;
/// `IfcLabel` is `STRING(255)`.
const TAIL_MAX_BYTES: usize = 255;

const PARTS: [(&str, Part); 2] = [("main", Part::Main), ("secondary", Part::Secondary)];
const CONTOURS: [(&str, &str); 3] = [
    ("flush", "flush"),
    ("convex", "convex"),
    ("concave", "concave"),
];
const FINISHES: [(&str, &str); 5] = [
    ("grind", "grind"),
    ("machine", "machine"),
    ("chip", "chip"),
    ("finished", "finished"),
    ("smooth", "smooth"),
];

/// One JSON object with its path. `null` counts as absent, as it does for a plate's `holes`.
struct Fields<'a> {
    object: &'a Map<String, Value>,
    path: String,
}

impl<'a> Fields<'a> {
    fn open(value: &'a Value, path: String) -> Result<Self, RecordError> {
        let Some(object) = value.as_object() else {
            return Err(RecordError::new(path, "must be an object"));
        };
        Ok(Self { object, path })
    }

    /// An object that may hold only `allowed` fields.
    fn closed(value: &'a Value, path: String, allowed: &[&str]) -> Result<Self, RecordError> {
        let fields = Self::open(value, path)?;
        if let Some(extra) = fields
            .object
            .keys()
            .find(|key| !allowed.contains(&key.as_str()))
        {
            let allowed = allowed
                .iter()
                .map(|field| format!("`{field}`"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(RecordError::new(
                fields.path,
                format!("has an unknown field `{extra}`; only {allowed} are defined"),
            ));
        }
        Ok(fields)
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.object.get(key).filter(|value| !value.is_null())
    }

    fn at(&self, key: &str) -> String {
        format!("{}.{key}", self.path)
    }

    fn error(&self, key: &str, message: impl Into<String>) -> RecordError {
        RecordError::new(self.at(key), message)
    }

    fn optional_number(&self, key: &str, zero: bool) -> Result<Option<f64>, RecordError> {
        let Some(value) = self.get(key) else {
            return Ok(None);
        };
        value
            .as_f64()
            .filter(|number| number.is_finite() && (*number > 0.0 || (zero && *number == 0.0)))
            .map(Some)
            .ok_or_else(|| {
                self.error(
                    key,
                    if zero {
                        "must be zero or a positive number"
                    } else {
                        "must be a positive number"
                    },
                )
            })
    }

    fn positive(&self, key: &str) -> Result<f64, RecordError> {
        self.optional_number(key, false)?
            .ok_or_else(|| self.error(key, "is required and must be a positive number"))
    }

    fn text(&self, key: &str) -> Result<Option<&'a str>, RecordError> {
        match self.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(Some)
                .ok_or_else(|| self.error(key, "must be a non-empty string")),
        }
    }

    fn required_text(&self, key: &str) -> Result<&'a str, RecordError> {
        self.text(key)?
            .ok_or_else(|| self.error(key, "is required and must be a non-empty string"))
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, RecordError> {
        match self.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_bool()
                .map(Some)
                .ok_or_else(|| self.error(key, "must be true or false")),
        }
    }

    fn choice<T: Copy>(&self, key: &str, choices: &[(&str, T)]) -> Result<Option<T>, RecordError> {
        let Some(value) = self.get(key) else {
            return Ok(None);
        };
        choices
            .iter()
            .find(|(name, _)| value.as_str() == Some(*name))
            .map(|(_, choice)| Some(*choice))
            .ok_or_else(|| self.error(key, format!("must be one of {}", names(choices))))
    }

    fn required_choice<T: Copy>(&self, key: &str, choices: &[(&str, T)]) -> Result<T, RecordError> {
        self.choice(key, choices)?.ok_or_else(|| {
            self.error(
                key,
                format!("is required and must be one of {}", names(choices)),
            )
        })
    }

    /// `key` has no meaning for `subject`, so giving it is a mistake to point out.
    fn forbid(&self, key: &str, subject: &str) -> Result<(), RecordError> {
        match self.get(key) {
            None => Ok(()),
            Some(_) => Err(self.error(key, format!("must not be given for {subject}"))),
        }
    }

    /// `angleDeg` and, for a J, `radiusMm` as the prepared face of `depth`.
    fn cut(&self, form: Form, depth: f64) -> Result<SideCut, RecordError> {
        let angle = self
            .get("angleDeg")
            .and_then(Value::as_f64)
            .filter(|angle| *angle > 0.0 && *angle < 90.0)
            .ok_or_else(|| {
                self.error(
                    "angleDeg",
                    "is required and must be above 0 and below 90 degrees",
                )
            })?;
        let radius = match form {
            Form::J => Some(self.positive("radiusMm")?),
            Form::Bevel => {
                self.forbid("radiusMm", "a straight bevel")?;
                None
            }
        };
        SideCut::new(form, depth, angle, radius).map_err(|least| {
            self.error(
                "depthMm",
                format!("must be at least {least:.3} mm for this radius and angle"),
            )
        })
    }
}

fn names<T>(choices: &[(&str, T)]) -> String {
    choices
        .iter()
        .map(|(name, _)| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One record of `edgePreparations` on a plate with `edges` outline edges.
pub fn parse_edge_preparation(
    value: &Value,
    path: &str,
    edges: usize,
    thickness: f64,
) -> Result<EdgePreparation, RecordError> {
    let fields = Fields::open(value, path.to_owned())?;
    let id = fields.required_text("id")?;
    read_edge_preparation(value, path, id, (edges, thickness))
        .map_err(|error| error.about("edge preparation", id))
}

fn read_edge_preparation(
    value: &Value,
    path: &str,
    id: &str,
    (edges, thickness): (usize, f64),
) -> Result<EdgePreparation, RecordError> {
    let fields = Fields::closed(
        value,
        path.to_owned(),
        &["id", "edge", "front", "back", "rootFaceMm"],
    )?;
    // Read as a float, because JSON does not tell `1` from `1.0`.
    let edge = fields
        .get("edge")
        .and_then(Value::as_f64)
        .filter(|edge| edge.fract() == 0.0 && (0.0..edges as f64).contains(edge))
        .map(|edge| edge as usize)
        .ok_or_else(|| {
            fields.error(
                "edge",
                format!(
                    "is required and must be an outline edge, a whole number from 0 to {}",
                    edges.saturating_sub(1)
                ),
            )
        })?;
    let (front, back, root_face) = read_sides(&fields, "plate", Some(thickness))?;
    Ok(EdgePreparation {
        id: id.to_owned(),
        edge,
        front,
        back,
        root_face,
    })
}

/// The `front`, the `back` and the root face of a preparation.
type Sides = (Option<SideCut>, Option<SideCut>, Option<f64>);

/// The sides of a preparation in steel of `thickness`; a member whose section cannot be bevelled
/// has none to compare with.
fn read_sides(fields: &Fields, steel: &str, thickness: Option<f64>) -> Result<Sides, RecordError> {
    let path = fields.path.as_str();
    let side = |key: &str| -> Result<Option<SideCut>, RecordError> {
        let Some(side) = fields.get(key) else {
            return Ok(None);
        };
        let side = Fields::closed(
            side,
            fields.at(key),
            &["form", "depthMm", "angleDeg", "radiusMm"],
        )?;
        let form = side.required_choice("form", &[("bevel", Form::Bevel), ("j", Form::J)])?;
        let depth = side.positive("depthMm")?;
        side.cut(form, depth).map(Some)
    };
    let (front, back) = (side("front")?, side("back")?);
    if front.is_none() && back.is_none() {
        return Err(RecordError::new(path, "must have a `front` or a `back`"));
    }
    let depth: f64 = [&front, &back]
        .into_iter()
        .flatten()
        .map(|cut| cut.depth)
        .sum();
    if let Some(thickness) = thickness
        && depth > thickness + DEPTH_TOLERANCE
    {
        return Err(RecordError::new(
            path,
            format!("goes {depth} mm deep in a {steel} {thickness} mm thick"),
        ));
    }
    let root_face = fields.optional_number("rootFaceMm", true)?;
    if let (Some(root_face), Some(thickness)) = (root_face, thickness)
        && (depth + root_face - thickness).abs() > ROOT_FACE_TOLERANCE + 1.0e-9
    {
        return Err(fields.error(
            "rootFaceMm",
            format!(
                "must be {:.3} mm, the thickness less the depths",
                (thickness - depth).max(0.0)
            ),
        ));
    }
    Ok((front, back, root_face))
}

/// One record of `endPreparations` on `member`, whose axis the sink has already checked.
pub fn parse_end_preparation(
    value: &Value,
    path: &str,
    member: &Value,
) -> Result<EndPreparation, RecordError> {
    let fields = Fields::open(value, path.to_owned())?;
    let id = fields.required_text("id")?;
    read_end_preparation(value, path, id, member)
        .map_err(|error| error.about("end preparation", id))
}

fn read_end_preparation(
    value: &Value,
    path: &str,
    id: &str,
    member: &Value,
) -> Result<EndPreparation, RecordError> {
    let fields = Fields::closed(
        value,
        path.to_owned(),
        &["id", "end", "part", "front", "back", "rootFaceMm", "plane"],
    )?;
    let end = fields.required_choice("end", &MemberEnd::ALL.map(|end| (end.name(), end)))?;
    let part = fields.required_choice("part", &MemberPart::ALL.map(|part| (part.name(), part)))?;
    let (front, back, root_face) = read_sides(&fields, part.steel(), part_thickness(member, part))?;
    Ok(EndPreparation {
        id: id.to_owned(),
        end,
        part,
        front,
        back,
        root_face,
        plane: read_end_plane(&fields, end, member)?,
    })
}

/// The stated end plane as its origin and its unit normal, which must point out of the member.
fn read_end_plane(
    fields: &Fields,
    end: MemberEnd,
    member: &Value,
) -> Result<Option<(Vec3, Vec3)>, RecordError> {
    let Some(plane) = fields.get("plane") else {
        return Ok(None);
    };
    let plane = Fields::closed(plane, fields.at("plane"), &["origin", "normal"])?;
    let vector = |key: &str| {
        plane.get(key).and_then(read_vector).ok_or_else(|| {
            plane.error(key, "is required and must contain exactly 3 finite numbers")
        })
    };
    let origin = vector("origin")?;
    let normal = normalized3(vector("normal")?)
        .ok_or_else(|| plane.error("normal", "must not have zero length"))?;
    let point = |key: &str| member.get(key).and_then(read_vector);
    if let (Some(from), Some(to)) = (point("from"), point("to"))
        && let Some(axis) = normalized3(add3(to, scale3(from, -1.0)))
        && dot3(axis, normal) * end.outward() <= SQUARE_TOLERANCE
    {
        return Err(plane.error(
            "normal",
            format!("must point out of the member at its {}", end.name()),
        ));
    }
    Ok(Some((origin, normal)))
}

/// A `weldType:"groove"` operation. References to other records are checked by the caller.
pub(super) fn parse_groove_weld(value: &Value, path: &str) -> Result<GrooveWeld, RecordError> {
    let fields = Fields::open(value, path.to_owned())?;
    let id = fields.required_text("id")?;
    read_groove_weld(&fields, id).map_err(|error| error.about("weld", id))
}

fn read_groove_weld(fields: &Fields, id: &str) -> Result<GrooveWeld, RecordError> {
    let main_id = fields.required_text("mainId")?;
    let secondary_id = fields.required_text("secondaryId")?;
    if main_id == secondary_id {
        return Err(fields.error("secondaryId", "must not be the main part itself"));
    }
    fields.forbid("sizeMm", "a groove weld")?;
    fields.flag("shop")?;
    let around = fields.flag("around")?.unwrap_or(false);
    let (path, closed) = read_path(fields, around)?;

    let Some(groove) = fields.get("groove") else {
        return Err(fields.error("groove", "is required for a groove weld"));
    };
    let groove = Fields::closed(
        groove,
        fields.at("groove"),
        &[
            "acrossDir",
            "intoDir",
            "jointThicknessMm",
            "penetration",
            "rootOpeningMm",
            "arrow",
            "other",
            "preparationIds",
            "backing",
            "tail",
            "intermittent",
        ],
    )?;
    let (across, into) = read_directions(&groove, &path, closed)?;
    let joint_thickness = groove.positive("jointThicknessMm")?;
    let complete =
        groove.required_choice("penetration", &[("complete", true), ("partial", false)])?;
    let root_opening = groove
        .optional_number("rootOpeningMm", true)?
        .ok_or_else(|| groove.error("rootOpeningMm", "is required; use 0 for a tight joint"))?;
    let arrow = read_side(&groove, "arrow")?;
    let other = read_side(&groove, "other")?;
    let sides = || [&arrow, &other].into_iter().flatten();
    if !sides().any(|side| matches!(side.kind, SideKind::Groove { .. })) {
        return Err(RecordError::new(
            groove.path,
            "must have a groove on the `arrow` or the `other` side",
        ));
    }
    let depth: f64 = sides().map(WeldSide::depth).sum();
    if depth > joint_thickness + DEPTH_TOLERANCE {
        return Err(RecordError::new(
            groove.path,
            format!("goes {depth} mm deep in a joint {joint_thickness} mm thick"),
        ));
    }
    let intermittent = groove
        .get("intermittent")
        .or_else(|| fields.get("intermittent"));
    if intermittent.is_some_and(|value| !value.is_boolean() && !value.is_object()) {
        return Err(groove.error("intermittent", "must be true, false or an object"));
    }
    Ok(GrooveWeld {
        id: id.to_owned(),
        main_id: main_id.to_owned(),
        secondary_id: secondary_id.to_owned(),
        path,
        closed,
        across,
        into,
        joint_thickness,
        complete,
        root_opening,
        arrow,
        other,
        preparation_ids: read_preparation_ids(&groove)?,
        backing: read_backing(&groove)?,
        tail: read_tail(&groove)?,
        intermittent: intermittent
            .filter(|value| **value != Value::Bool(false))
            .cloned(),
    })
}

fn read_vector(value: &Value) -> Option<Vec3> {
    let numbers = value.as_array().filter(|numbers| numbers.len() == 3)?;
    let mut vector = [0.0; 3];
    for (slot, number) in vector.iter_mut().zip(numbers) {
        *slot = number.as_f64().filter(|number| number.is_finite())?;
    }
    Some(vector)
}

/// The path without a repeated start point, and whether it is closed.
fn read_path(fields: &Fields, around: bool) -> Result<(Vec<Vec3>, bool), RecordError> {
    let points = fields
        .get("path")
        .and_then(Value::as_array)
        .filter(|points| points.len() >= 2)
        .ok_or_else(|| fields.error("path", "must contain at least two points"))?;
    let mut path = Vec::with_capacity(points.len());
    for (index, point) in points.iter().enumerate() {
        path.push(read_vector(point).ok_or_else(|| {
            fields.error(
                &format!("path[{index}]"),
                "must contain exactly 3 finite numbers",
            )
        })?);
    }
    let returns = distance3(path[0], path[path.len() - 1]) <= SAME_POINT;
    if returns && path.len() > 2 {
        path.pop();
    }
    let closed = around || (returns && points.len() > 2);
    if closed && path.len() < 3 {
        return Err(fields.error("path", "must have at least three points to go all round"));
    }
    let count = path.len();
    let segments = if closed { count } else { count - 1 };
    for start in 0..segments {
        if distance3(path[start], path[(start + 1) % count]) <= SAME_POINT {
            return Err(fields.error(
                "path",
                format!(
                    "has no length between points {start} and {}",
                    (start + 1) % count
                ),
            ));
        }
    }
    Ok((path, closed))
}

/// `acrossDir` and `intoDir` per path segment, made exactly square to the segment.
fn read_directions(
    groove: &Fields,
    path: &[Vec3],
    closed: bool,
) -> Result<(Vec<Vec3>, Vec<Vec3>), RecordError> {
    let count = path.len();
    let segments = if closed { count } else { count - 1 };
    let read = |key: &str| -> Result<Vec<Vec3>, RecordError> {
        let rule = || {
            groove.error(
                key,
                format!(
                    "must be one nonzero direction or one for each of the {segments} path segments"
                ),
            )
        };
        let value = groove.get(key).ok_or_else(rule)?;
        let list = value.as_array().ok_or_else(rule)?;
        let directions = if list.iter().any(Value::is_array) {
            list.iter()
                .map(|direction| read_vector(direction).and_then(normalized3))
                .collect::<Option<Vec<_>>>()
                .filter(|directions| directions.len() == segments)
        } else {
            read_vector(value)
                .and_then(normalized3)
                .map(|direction| vec![direction; segments])
        };
        directions.ok_or_else(rule)
    };
    let (mut across, mut into) = (read("acrossDir")?, read("intoDir")?);
    let less = |a: Vec3, b: Vec3| add3(a, scale3(b, -dot3(a, b)));
    let mut along = Vec::with_capacity(segments);
    for segment in 0..segments {
        let (start, end) = (path[segment], path[(segment + 1) % count]);
        let direction = normalized3(add3(end, scale3(start, -1.0)))
            .ok_or_else(|| RecordError::new(groove.at("path"), "has a segment without length"))?;
        for (key, value) in [("acrossDir", across[segment]), ("intoDir", into[segment])] {
            if dot3(value, direction).abs() > SQUARE_TOLERANCE {
                return Err(groove.error(
                    key,
                    format!("must be perpendicular to path segment {segment}"),
                ));
            }
        }
        if dot3(across[segment], into[segment]).abs() > SQUARE_TOLERANCE {
            return Err(groove.error(
                "intoDir",
                format!("must be perpendicular to `acrossDir` at path segment {segment}"),
            ));
        }
        let square = normalized3(less(into[segment], direction))
            .and_then(|b| normalized3(less(less(across[segment], direction), b)).map(|a| (a, b)));
        if let Some((a, b)) = square {
            across[segment] = a;
            into[segment] = b;
        }
        along.push(direction);
    }
    check_turns(groove, &along, (&across, &into), closed)?;
    Ok((across, into))
}

/// Neighbouring segments must share one cross-section on their mitre plane; directions that do not
/// follow the path's turn describe a groove that tears open at the corner.
fn check_turns(
    groove: &Fields,
    along: &[Vec3],
    (across, into): (&[Vec3], &[Vec3]),
    closed: bool,
) -> Result<(), RecordError> {
    let segments = along.len();
    let joints = if closed { segments } else { segments - 1 };
    for before in 0..joints {
        let after = (before + 1) % segments;
        let mitre = add3(along[before], along[after]);
        // A path that doubles back on itself has no mitre.
        if dot3(mitre, along[before]) <= SQUARE_TOLERANCE {
            return Err(RecordError::new(
                groove.at("acrossDir"),
                format!(
                    "cannot follow the path, which doubles back at the end of segment {before}"
                ),
            ));
        }
        let on_mitre = |direction: Vec3, along: Vec3| {
            add3(
                direction,
                scale3(along, -dot3(direction, mitre) / dot3(along, mitre)),
            )
        };
        let follows = |directions: &[Vec3]| {
            distance3(
                on_mitre(directions[before], along[before]),
                on_mitre(directions[after], along[after]),
            ) <= 4.0 * SQUARE_TOLERANCE
        };
        let hand = |segment: usize| dot3(cross3(across[segment], into[segment]), along[segment]);
        if !follows(across) || !follows(into) || hand(before) * hand(after) <= 0.0 {
            return Err(groove.error(
                "acrossDir",
                format!(
                    "and `intoDir` must turn with the path between segments {before} and {after}"
                ),
            ));
        }
    }
    Ok(())
}

fn read_side(groove: &Fields, key: &str) -> Result<Option<WeldSide>, RecordError> {
    let Some(value) = groove.get(key) else {
        return Ok(None);
    };
    let side = Fields::closed(
        value,
        groove.at(key),
        &[
            "shape",
            "preparedPart",
            "depthMm",
            "angleDeg",
            "radiusMm",
            "legMm",
            "reinforcingFilletMm",
            "contour",
            "finish",
        ],
    )?;
    let shape = side.required_choice(
        "shape",
        &[
            ("square", Some(GrooveShape::Square)),
            ("bevel", Some(GrooveShape::Bevel)),
            ("v", Some(GrooveShape::V)),
            ("j", Some(GrooveShape::J)),
            ("u", Some(GrooveShape::U)),
            ("fillet", None),
        ],
    )?;
    let kind = match shape {
        None => {
            for key in [
                "preparedPart",
                "depthMm",
                "angleDeg",
                "radiusMm",
                "reinforcingFilletMm",
            ] {
                side.forbid(key, "a fillet side")?;
            }
            SideKind::Fillet {
                leg: side.positive("legMm")?,
            }
        }
        Some(shape) => {
            side.forbid("legMm", "a groove; use `reinforcingFilletMm`")?;
            let depth = side.positive("depthMm")?;
            let prepared = if matches!(shape, GrooveShape::Bevel | GrooveShape::J) {
                Some(side.required_choice("preparedPart", &PARTS)?)
            } else {
                side.forbid("preparedPart", &format!("shape `{}`", shape.name()))?;
                None
            };
            let cut = match shape {
                GrooveShape::Square => {
                    side.forbid("angleDeg", "a square groove")?;
                    side.forbid("radiusMm", "a square groove")?;
                    None
                }
                GrooveShape::Bevel | GrooveShape::V => Some(side.cut(Form::Bevel, depth)?),
                GrooveShape::J | GrooveShape::U => Some(side.cut(Form::J, depth)?),
            };
            SideKind::Groove {
                shape,
                depth,
                cut,
                prepared,
                reinforcing_fillet: side.optional_number("reinforcingFilletMm", false)?,
            }
        }
    };
    Ok(Some(WeldSide {
        kind,
        contour: side.choice("contour", &CONTOURS)?,
        finish: side.choice("finish", &FINISHES)?,
    }))
}

fn read_preparation_ids(groove: &Fields) -> Result<Vec<String>, RecordError> {
    let Some(value) = groove.get("preparationIds") else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or_else(|| groove.error("preparationIds", "must be an array"))?;
    let mut ids: Vec<String> = Vec::with_capacity(list.len());
    for (index, id) in list.iter().enumerate() {
        let key = format!("preparationIds[{index}]");
        let id = id
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| groove.error(&key, "must be an edge preparation id"))?;
        if ids.iter().any(|known| known == id) {
            return Err(groove.error(&key, format!("names `{id}` twice")));
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
}

fn read_backing(groove: &Fields) -> Result<Option<Backing>, RecordError> {
    let Some(value) = groove.get("backing") else {
        return Ok(None);
    };
    let backing = Fields::closed(value, groove.at("backing"), &["elementId", "removed"])?;
    let element_id = backing.text("elementId")?.map(str::to_owned);
    let removed = backing.flag("removed")?.unwrap_or(false);
    if element_id.is_none() && !removed {
        return Err(backing.error("elementId", "is required for backing that is not removed"));
    }
    Ok(Some(Backing {
        element_id,
        removed,
    }))
}

fn read_tail(groove: &Fields) -> Result<Option<String>, RecordError> {
    let Some(tail) = groove.text("tail")? else {
        return Ok(None);
    };
    if tail.len() > TAIL_MAX_BYTES || tail.chars().any(char::is_control) {
        return Err(groove.error(
            "tail",
            format!("must be at most {TAIL_MAX_BYTES} bytes without control characters"),
        ));
    }
    Ok(Some(tail.to_owned()))
}
