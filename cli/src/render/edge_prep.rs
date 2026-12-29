//! Bevelled plate edges (`edgePreparations` on a plate), bevelled member ends (`endPreparations` on
//! a member) and groove welds (`weldType:"groove"`).
//!
//! One module shared by every Rust sink that reads them (`viewer-3d`, `ifc.write`), so an edge one
//! sink can cut is an edge the other can cut, and both give the same reason when it cannot be done.
//! Errors are data: a malformed record returns a [`RecordError`] naming the field and the record,
//! and nothing is coerced or repaired.
//!
//! **One geometry rule.** With `h` the distance from the root face towards the bevelled face, `D`
//! the depth, `a` the angle from square and `r` the radius, the edge line moves inward by
//! `h·tan a` for a bevel. A J starts tangent to the plate plane at the root face,
//! `sqrt(r² - (r - h)²)`, and turns into the slope at `h = r(1 - sin a)`. At each height every edge
//! line moves inward by its own setback and neighbouring lines meet at their intersection; collinear
//! neighbours with different setbacks get a step. The section must stay a simple polygon with the
//! same edges in the same direction through the whole thickness.
//!
//! **Left out is not an error.** An edge that would be used up, or whose removed zone a hole
//! reaches, keeps its square edge and is reported (`left_out`); see [`plate::PlateBody::settle`].
//! A member end works the same way; see [`member::MemberBody`].
//!
//! Plate geometry is in the plate's own frame, `w` measured from the mid-plane along `+normal`.
//! Member geometry is in the member's frame: section width, section depth, and along from `from`.
//! Weld geometry is in world millimetres. Arcs are split to at most [`ARC_DEVIATION`].

use serde_json::{Map, Value};

mod convex;
mod fit;
mod member;
#[cfg(test)]
pub(crate) mod member_tests;
mod mesh;
mod omission;
mod parse;
mod plate;
#[cfg(test)]
pub(crate) mod tests;
mod weld;

pub use fit::Fit;
pub use member::{EndPreparation, MemberBody, MemberEnd, MemberPart};
pub use mesh::Mesh;
pub use parse::{parse_edge_preparation, parse_end_preparation};
pub use plate::PlateBody;

use super::geom::Vec3;
use super::scene_roll::{SceneUp, scene_up};

/// The largest distance in mm between a J's true arc and the straight pieces that stand for it.
pub const ARC_DEVIATION: f64 = 0.05;

/// The most pieces an arc is split into, whatever its radius. A quarter turn keeps [`ARC_DEVIATION`]
/// up to a radius of about 42.5 m, far more than any steel plate needs; a larger one is drawn coarser.
const MOST_ARC_PIECES: f64 = 512.0;

/// Receipt code of a preparation the plate's geometry does not allow.
pub const NOT_POSSIBLE: &str = "edge-preparation-not-possible";

/// Receipt code of an end preparation whose part does not end at its `plane` or is cut away there.
pub const END_NOT_CUT: &str = "end-not-cut";

/// Why a record is not a valid one: the field, from the scene's root, and the rule it breaks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path} {message}")]
pub struct RecordError {
    pub path: String,
    pub message: String,
}

impl RecordError {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }

    /// The same error naming the record it is about, so a reader need not count array entries.
    fn about(mut self, record: &str, id: &str) -> Self {
        self.message = format!("{} ({record} `{id}`)", self.message);
        self
    }
}

/// The shape of a prepared face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Bevel,
    J,
}

impl Form {
    pub fn name(self) -> &'static str {
        match self {
            Form::Bevel => "bevel",
            Form::J => "j",
        }
    }
}

/// One prepared face: how far it goes into the thickness and how it slopes back.
#[derive(Debug, Clone, PartialEq)]
pub struct SideCut {
    pub form: Form,
    pub depth: f64,
    /// Degrees from the square-cut edge.
    pub angle: f64,
    /// J only.
    pub radius: Option<f64>,
    /// `(h, setback)` from the root face to the bevelled face; straight in between.
    stations: Vec<[f64; 2]>,
}

impl SideCut {
    /// The same prepared face on an end tilted by the angle with cosine `cos`: its depth measured
    /// along the end instead of through the thickness.
    fn along_slope(&self, cos: f64) -> Self {
        // The tilted depth is the larger one, so a J that fitted still does.
        Self::new(self.form, self.depth / cos, self.angle, self.radius)
            .unwrap_or_else(|_| self.clone())
    }

    /// `Err` is the least depth a J of this radius and angle needs.
    fn new(form: Form, depth: f64, angle: f64, radius: Option<f64>) -> Result<Self, f64> {
        let slope = angle.to_radians().tan();
        let mut stations = vec![[0.0, 0.0]];
        match radius {
            None => stations.push([depth, depth * slope]),
            Some(r) => {
                // Half angles: `1 - cos` rounds to nothing on the flat arc of a huge radius.
                let turn = (90.0 - angle).to_radians();
                let rise = |at: f64| r * (2.0 * (at / 2.0).sin().powi(2));
                let arc = rise(turn);
                if depth < arc - 1.0e-6 {
                    return Err(arc);
                }
                let step = 4.0 * (ARC_DEVIATION / r / 2.0).sqrt().min(1.0).asin();
                let pieces = (turn / step).ceil().clamp(1.0, MOST_ARC_PIECES) as usize;
                stations.extend((1..=pieces).map(|piece| {
                    let at = turn * piece as f64 / pieces as f64;
                    [rise(at), r * at.sin()]
                }));
                let [height, setback] = stations[stations.len() - 1];
                if depth - height > 1.0e-6 {
                    stations.push([depth, setback + (depth - height) * slope]);
                }
            }
        }
        Ok(Self {
            form,
            depth,
            angle,
            radius,
            stations,
        })
    }

    /// How far the edge line has moved inward at `h` above the root face.
    pub fn setback(&self, h: f64) -> f64 {
        if h <= 0.0 {
            return 0.0;
        }
        for pair in self.stations.windows(2) {
            let ([h0, s0], [h1, s1]) = (pair[0], pair[1]);
            if h <= h1 {
                return s0 + (s1 - s0) * (h - h0) / (h1 - h0);
            }
        }
        self.stations[self.stations.len() - 1][1]
    }

    /// The heights above the root face where the setback changes slope, both ends included.
    fn heights(&self) -> impl Iterator<Item = f64> + '_ {
        self.stations.iter().map(|station| station[0])
    }
}

/// Which face of the steel a side of a preparation is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    /// A plate's `+normal` face, a flange's outer face or a web's `+w` face.
    Front,
    Back,
}

impl Face {
    pub fn name(self) -> &'static str {
        match self {
            Face::Front => "front",
            Face::Back => "back",
        }
    }
}

/// One record of a plate's `edgePreparations`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgePreparation {
    pub id: String,
    /// Counted from 0; edge `n` runs from outline point `n` to the next.
    pub edge: usize,
    pub front: Option<SideCut>,
    pub back: Option<SideCut>,
    pub root_face: Option<f64>,
}

impl EdgePreparation {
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
}

fn prepared_faces<'a>(
    front: &'a Option<SideCut>,
    back: &'a Option<SideCut>,
) -> impl Iterator<Item = (Face, &'a SideCut)> {
    [(Face::Front, front), (Face::Back, back)]
        .into_iter()
        .filter_map(|(face, cut)| cut.as_ref().map(|cut| (face, cut)))
}

/// The part of a joint a groove face or a bevel belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Main,
    Secondary,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Main => "main",
            Part::Secondary => "secondary",
        }
    }

    /// The direction along `acrossDir` from the root opening into this part.
    fn sign(self) -> f64 {
        match self {
            Part::Main => -1.0,
            Part::Secondary => 1.0,
        }
    }
}

/// The groove shape of one side of a weld.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrooveShape {
    Square,
    Bevel,
    V,
    J,
    U,
}

impl GrooveShape {
    pub fn name(self) -> &'static str {
        match self {
            GrooveShape::Square => "square",
            GrooveShape::Bevel => "bevel",
            GrooveShape::V => "v",
            GrooveShape::J => "j",
            GrooveShape::U => "u",
        }
    }
}

/// What one side of a groove weld is.
#[derive(Debug, Clone, PartialEq)]
pub enum SideKind {
    Groove {
        shape: GrooveShape,
        depth: f64,
        /// The sloped face; `None` for a square groove.
        cut: Option<SideCut>,
        /// The one part a `bevel` or `j` is cut in.
        prepared: Option<Part>,
        /// Leg of a fillet laid over the groove.
        reinforcing_fillet: Option<f64>,
    },
    Fillet {
        leg: f64,
    },
}

/// The arrow or the other side of a groove weld.
#[derive(Debug, Clone, PartialEq)]
pub struct WeldSide {
    pub kind: SideKind,
    pub contour: Option<&'static str>,
    pub finish: Option<&'static str>,
}

impl WeldSide {
    /// How deep this side's groove goes; a fillet has none.
    pub fn depth(&self) -> f64 {
        match self.kind {
            SideKind::Groove { depth, .. } => depth,
            SideKind::Fillet { .. } => 0.0,
        }
    }

    /// The leg of the fillet on this side's surface, whether alone or over a groove.
    pub fn leg(&self) -> Option<f64> {
        match self.kind {
            SideKind::Groove {
                reinforcing_fillet, ..
            } => reinforcing_fillet,
            SideKind::Fillet { leg } => Some(leg),
        }
    }

    /// The sloped face this side has in `part`.
    fn slope(&self, part: Part) -> Option<&SideCut> {
        match &self.kind {
            SideKind::Groove {
                cut: Some(cut),
                prepared,
                ..
            } if prepared.is_none_or(|prepared| prepared == part) => Some(cut),
            _ => None,
        }
    }
}

/// Which side of the joint, seen from the arrow side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeldFace {
    Arrow,
    Other,
}

impl WeldFace {
    pub fn name(self) -> &'static str {
        match self {
            WeldFace::Arrow => "arrow",
            WeldFace::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backing {
    pub element_id: Option<String>,
    pub removed: bool,
}

/// One groove weld operation.
#[derive(Debug, Clone, PartialEq)]
pub struct GrooveWeld {
    pub id: String,
    pub main_id: String,
    pub secondary_id: String,
    /// Without the repeated start point of a closed path.
    pub path: Vec<Vec3>,
    pub closed: bool,
    /// Unit directions, one per segment, square to the segment and to each other.
    pub across: Vec<Vec3>,
    pub into: Vec<Vec3>,
    pub joint_thickness: f64,
    pub complete: bool,
    pub root_opening: f64,
    pub arrow: Option<WeldSide>,
    pub other: Option<WeldSide>,
    pub preparation_ids: Vec<String>,
    pub backing: Option<Backing>,
    pub tail: Option<String>,
    /// As authored; only ever reported as left out.
    pub intermittent: Option<Value>,
}

impl GrooveWeld {
    pub fn side(&self, face: WeldFace) -> Option<&WeldSide> {
        match face {
            WeldFace::Arrow => self.arrow.as_ref(),
            WeldFace::Other => self.other.as_ref(),
        }
    }

    /// The sides that are present, arrow side first.
    pub fn sides(&self) -> impl Iterator<Item = (WeldFace, &WeldSide)> {
        [WeldFace::Arrow, WeldFace::Other]
            .into_iter()
            .filter_map(|face| self.side(face).map(|side| (face, side)))
    }

    /// `notCarried` entries for the contours and finishes, which no sink models.
    pub fn surfaces_not_carried(&self, reason: &str) -> Vec<Value> {
        self.sides()
            .flat_map(|(face, side)| {
                [("contour", side.contour), ("finish", side.finish)]
                    .into_iter()
                    .filter_map(move |(field, value)| {
                        value.map(|value| {
                            not_carried(format!("{}.{field}", face.name()), value, reason)
                        })
                    })
            })
            .collect()
    }

    fn segments(&self) -> usize {
        self.across.len()
    }

    /// The path point a segment ends at.
    fn segment_end(&self, segment: usize) -> usize {
        (segment + 1) % self.path.len()
    }
}

/// Something true about a written record that its reader should know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub code: &'static str,
    pub message: String,
}

/// One entry of a receipt row's `notCarried`: a given value the output does not show, and why.
pub fn not_carried(field: impl Into<String>, value: impl Into<Value>, reason: &str) -> Value {
    let (field, value): (String, Value) = (field.into(), value.into());
    serde_json::json!({ "field": field, "value": value, "reason": reason })
}

/// A plate with edge preparations, as far as its geometry allows them.
#[derive(Debug, Clone)]
pub struct ResolvedPlate {
    /// Index in the scene's `elements`.
    pub element: usize,
    pub body: PlateBody,
}

/// A member with end preparations, as far as its geometry allows them.
#[derive(Debug, Clone)]
pub struct ResolvedMember {
    /// Index in the scene's `elements`.
    pub element: usize,
    pub body: MemberBody,
}

/// A groove weld with its solid bodies and how it fits the bevels it names.
#[derive(Debug, Clone)]
pub struct ResolvedWeld {
    /// Index in the scene's `operations`.
    pub operation: usize,
    pub weld: GrooveWeld,
    /// Empty when no part of the weld has volume.
    pub bodies: Vec<Mesh>,
    pub fit: Fit,
    pub notes: Vec<Note>,
}

/// Every edge and end preparation and groove weld of a scene. Empty for a scene that uses none.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub plates: Vec<ResolvedPlate>,
    pub members: Vec<ResolvedMember>,
    pub welds: Vec<ResolvedWeld>,
}

impl Resolved {
    pub fn is_empty(&self) -> bool {
        self.plates.is_empty() && self.members.is_empty() && self.welds.is_empty()
    }

    pub fn member(&self, element: usize) -> Option<&MemberBody> {
        self.members
            .iter()
            .find(|member| member.element == element)
            .map(|member| &member.body)
    }

    /// Whether `id` is a preparation of this scene, cut or left out.
    fn knows(&self, id: &str) -> bool {
        self.plates.iter().any(|plate| plate.body.knows(id))
            || self.members.iter().any(|member| member.body.knows(id))
    }

    pub fn plate(&self, element: usize) -> Option<&PlateBody> {
        self.plates
            .iter()
            .find(|plate| plate.element == element)
            .map(|plate| &plate.body)
    }

    pub fn weld(&self, operation: usize) -> Option<&ResolvedWeld> {
        self.welds.iter().find(|weld| weld.operation == operation)
    }
}

fn records<'a>(scene: &'a Value, field: &str) -> &'a [Value] {
    scene
        .get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The records of `field` on one element, or `None` when it has none.
fn authored<'a>(
    element: &'a Map<String, Value>,
    field: &str,
    path: &str,
) -> Result<Option<&'a [Value]>, RecordError> {
    match element.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(list)) => Ok(Some(list.as_slice()).filter(|list| !list.is_empty())),
        Some(_) => Err(RecordError::new(path, "must be an array")),
    }
}

/// Whether an element is drawn from its section along `from`-`to`. Without a `kind` it is, unless it
/// has the fields of another kind.
fn is_member(element: &Value) -> bool {
    match element.get("kind").and_then(Value::as_str) {
        Some("member" | "line" | "box") => true,
        None | Some("") => ["positions", "indices", "at"]
            .iter()
            .all(|field| element.get(field).is_none()),
        Some(_) => false,
    }
}

/// Whether an operation is a groove weld, malformed or not.
pub fn is_groove_weld(operation: &Value) -> bool {
    operation.get("kind").and_then(Value::as_str) == Some("weld")
        && operation.get("weldType").and_then(Value::as_str) == Some("groove")
}

/// Work out every bevelled plate, bevelled member end and groove weld of a scene whose plates,
/// members, holes and other records the sink has already checked.
///
/// `lenient` is for a partial view, where a broken preparation has been taken out of the scene: a
/// weld that names it is then `not-checked` rather than an error.
pub fn resolve(scene: &Value, lenient: bool) -> Result<Resolved, RecordError> {
    let elements = records(scene, "elements");
    let operations = records(scene, "operations");
    let mut resolved = Resolved::default();
    for (element, record) in elements.iter().enumerate() {
        let path = format!("elements[{element}]");
        if is_member(record) {
            let up = || -> Result<SceneUp, RecordError> {
                scene_up(scene, true, "scene")
                    .map_err(|error| RecordError::new("meta.up", error.to_string()))
            };
            if let Some(mut body) = MemberBody::from_record(record, &path, operations, up)? {
                body.settle();
                resolved.members.push(ResolvedMember { element, body });
            }
            continue;
        }
        if record.get("kind").and_then(Value::as_str) != Some("plate") {
            continue;
        }
        let body = PlateBody::from_record(record, &path, operations)?;
        if let Some(mut body) = body {
            body.settle();
            resolved.plates.push(ResolvedPlate { element, body });
        }
    }
    for (operation, record) in operations.iter().enumerate() {
        if !is_groove_weld(record) {
            continue;
        }
        let path = format!("operations[{operation}]");
        let weld = parse::parse_groove_weld(record, &path)?;
        check_references(&weld, &path, elements, &resolved, lenient)
            .map_err(|error| error.about("weld", &weld.id))?;
        let (bodies, mut notes) = weld::weld_bodies(&weld);
        let (fit, fit_notes) = fit::check_fit(&weld, &resolved.plates, &resolved.members);
        notes.extend(fit_notes);
        notes.extend(
            resolved
                .members
                .iter()
                .filter_map(|member| member.body.web_in_the_way(&weld)),
        );
        resolved.welds.push(ResolvedWeld {
            operation,
            weld,
            bodies,
            fit,
            notes,
        });
    }
    Ok(resolved)
}

/// The ids a groove weld names besides its two parts, which each sink checks with its other welds.
fn check_references(
    weld: &GrooveWeld,
    path: &str,
    elements: &[Value],
    resolved: &Resolved,
    lenient: bool,
) -> Result<(), RecordError> {
    let backing = weld
        .backing
        .as_ref()
        .and_then(|backing| backing.element_id.as_deref());
    if let Some(id) = backing
        && !elements
            .iter()
            .any(|element| element.get("id").and_then(Value::as_str) == Some(id))
    {
        return Err(RecordError::new(
            format!("{path}.groove.backing.elementId"),
            format!("references unknown element `{id}`"),
        ));
    }
    if lenient {
        return Ok(());
    }
    for (index, id) in weld.preparation_ids.iter().enumerate() {
        if !resolved.knows(id) {
            return Err(RecordError::new(
                format!("{path}.groove.preparationIds[{index}]"),
                format!("references unknown edge preparation `{id}`"),
            ));
        }
    }
    Ok(())
}
