//! Bevelled plates and members and groove welds in the viewer: their receipt rows, and the triangles
//! the page draws them from.
//!
//! The page does not repeat the bevel and groove geometry. `render::edge_prep` works it out once,
//! and the scene embedded in the page gets it as `_edgePrepMesh` on a bevelled plate (in the plate's
//! frame, from the mid-plane) or member (section width, section depth and length, from `from`), and
//! as `_weldMesh` on a groove weld (from its first path point). A scene that uses none of these is
//! embedded exactly as it was given.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::{SceneReceipt, error_text, failed_row, scene_error, valid_record_id};
use crate::error::AwareError;
use crate::render::edge_prep::{
    self, GrooveWeld, MemberBody, Mesh, NOT_POSSIBLE, PlateBody, RecordError, Resolved, not_carried,
};

const STEEL_MESH: &str = "_edgePrepMesh";
const WELD_MESH: &str = "_weldMesh";

fn invalid(error: RecordError) -> AwareError {
    scene_error(&error.path, &error.message)
}

/// Resolve the scene's bevels and groove welds and report them in `receipt`. Runs once every other
/// record of the scene has passed.
pub(super) fn classify(
    scene: &Value,
    lenient: bool,
    receipt: &mut SceneReceipt,
) -> Result<Resolved, AwareError> {
    let resolved = edge_prep::resolve(scene, lenient).map_err(invalid)?;
    for plate in &resolved.plates {
        let body = &plate.body;
        receipt.emitted.extend(
            body.preparations
                .iter()
                .map(|preparation| drawn_row(&preparation.id, &body.id)),
        );
        receipt.unsupported.extend(
            body.left_out
                .iter()
                .map(|left| left_out_row(&left.id, &body.id, NOT_POSSIBLE, &left.message())),
        );
    }
    for member in &resolved.members {
        let body = &member.body;
        receipt.emitted.extend(
            body.preparations
                .iter()
                .map(|preparation| drawn_row(&preparation.id, &body.id)),
        );
        receipt.unsupported.extend(
            body.left_out
                .iter()
                .map(|left| left_out_row(&left.id, &body.id, left.code, &left.message())),
        );
        receipt
            .warnings
            .extend(body.preparations.iter().flat_map(|preparation| {
                body.notes(preparation).into_iter().map(|note| {
                    json!({
                        "status": "warning",
                        "code": note.code,
                        "id": preparation.id,
                        "message": note.message
                    })
                })
            }));
    }
    for resolved in &resolved.welds {
        let weld = &resolved.weld;
        let row = receipt
            .emitted
            .iter_mut()
            .filter(|row| row.get("kind").and_then(Value::as_str) == Some("weld"))
            .find(|row| row.get("id").and_then(Value::as_str) == Some(weld.id.as_str()))
            .and_then(Value::as_object_mut);
        if let Some(row) = row {
            if !resolved.bodies.is_empty() {
                row.insert("renderedKind".into(), "weld-solid".into());
            }
            row.insert("fit".into(), resolved.fit.name().into());
            let missing = weld_not_carried(weld);
            if !missing.is_empty() {
                row.insert("notCarried".into(), Value::Array(missing));
            }
        }
        receipt.warnings.extend(resolved.notes.iter().map(|note| {
            json!({
                "status": "warning",
                "code": note.code,
                "id": weld.id,
                "message": format!("weld `{}`: {}", weld.id, note.message)
            })
        }));
    }
    Ok(resolved)
}

/// The receipt row of a preparation the page draws on the plate or member `parent`.
fn drawn_row(id: &str, parent: &str) -> Value {
    json!({
        "id": id,
        "status": "emitted",
        "kind": "edge-preparation",
        "parentId": parent,
        "renderedKind": "bevelled-edge"
    })
}

fn left_out_row(id: &str, parent: &str, code: &str, message: &str) -> Value {
    json!({
        "id": id,
        "status": "unsupported",
        "kind": "edge-preparation",
        "parentId": parent,
        "code": code,
        "message": message
    })
}

/// What a groove weld says that the picture does not show.
fn weld_not_carried(weld: &GrooveWeld) -> Vec<Value> {
    let mut missing = weld.surfaces_not_carried("the viewer draws the weld with a plain surface");
    if let Some(backing) = &weld.backing {
        if let Some(id) = &backing.element_id {
            missing.push(not_carried(
                "backing.elementId",
                id.as_str(),
                "the viewer draws the backing as its own part, without the link to the weld",
            ));
        }
        if backing.removed {
            missing.push(not_carried(
                "backing.removed",
                true,
                "the viewer does not show that the backing is removed",
            ));
        }
    }
    if let Some(tail) = &weld.tail {
        missing.push(not_carried(
            "tail",
            tail.as_str(),
            "the viewer does not show weld symbol text",
        ));
    }
    if let Some(intermittent) = &weld.intermittent {
        missing.push(not_carried(
            "intermittent",
            intermittent.clone(),
            "the weld is drawn as continuous",
        ));
    }
    missing
}

/// Three numbers per vertex and three indices per triangle, relative to `origin`.
fn page_mesh(bodies: &[Mesh], origin: [f64; 3]) -> Map<String, Value> {
    let (mut positions, mut indices) = (Vec::<f64>::new(), Vec::<usize>::new());
    for body in bodies {
        let first = positions.len() / 3;
        for point in &body.positions {
            positions.extend((0..3).map(|axis| point[axis] - origin[axis]));
        }
        indices.extend(body.triangles.iter().flatten().map(|index| first + index));
    }
    let mut mesh = Map::new();
    mesh.insert("positions".into(), positions.into());
    mesh.insert("indices".into(), indices.into());
    mesh
}

/// Whether the author wrote one of the two fields only this module may write.
fn has_derived_field(scene: &Value) -> bool {
    [("elements", STEEL_MESH), ("operations", WELD_MESH)]
        .into_iter()
        .any(|(list, field)| {
            scene
                .get(list)
                .and_then(Value::as_array)
                .is_some_and(|records| records.iter().any(|record| record.get(field).is_some()))
        })
}

/// The scene with the triangles the page needs, or `None` when it needs none.
pub(super) fn page_scene(scene: &Value, resolved: &Resolved) -> Option<Value> {
    if resolved.is_empty() && !has_derived_field(scene) {
        return None;
    }
    let mut scene = scene.clone();
    if let Some(Value::Array(elements)) = scene.get_mut("elements") {
        for (index, element) in elements.iter_mut().enumerate() {
            let Some(object) = element.as_object_mut() else {
                continue;
            };
            object.remove(STEEL_MESH);
            // A plate or member whose preparations were all left out is an ordinary one.
            let plate = resolved
                .plate(index)
                .filter(|body| !body.preparations.is_empty())
                .and_then(PlateBody::mesh);
            let member = resolved
                .member(index)
                .filter(|body| !body.preparations.is_empty())
                .and_then(MemberBody::mesh);
            if let Some(mesh) = plate.or(member) {
                let mesh = page_mesh(&[mesh], [0.0; 3]);
                object.insert(STEEL_MESH.into(), Value::Object(mesh));
            }
        }
    }
    if let Some(Value::Array(operations)) = scene.get_mut("operations") {
        for (index, operation) in operations.iter_mut().enumerate() {
            let Some(object) = operation.as_object_mut() else {
                continue;
            };
            object.remove(WELD_MESH);
            if let Some(weld) = resolved.weld(index).filter(|weld| !weld.bodies.is_empty()) {
                let origin = weld.weld.path[0];
                let mut mesh = page_mesh(&weld.bodies, origin);
                mesh.insert("origin".into(), json!(origin));
                object.insert(WELD_MESH.into(), Value::Object(mesh));
            }
        }
    }
    Some(scene)
}

/// A rejected parent never reaches geometry resolution. Account for each authored child
/// without reserving any ids or attempting to parse it against invalid steel.
pub(super) fn failed_parent(steel: &Value, path: &str, failed: &mut Vec<Value>) {
    let parent = steel.get("id").and_then(Value::as_str);
    for field in ["edgePreparations", "endPreparations"] {
        let Some(records) = steel.get(field).and_then(Value::as_array) else {
            continue;
        };
        for (index, record) in records.iter().enumerate() {
            failed.push(failed_row(
                record.get("id").and_then(Value::as_str),
                "edge-preparation",
                "depends-on-failed",
                &format!("the parent at {path} failed"),
                &format!("{path}.{field}[{index}]"),
                parent,
            ));
        }
    }
}

/// Partial mode: every preparation of a plate on its own. One that cannot be read becomes a `failed`
/// row and its edge stays square; the plate and its other bevels are drawn.
///
/// `plate` is a record whose body passed. `owned` holds the ids taken so far.
pub(super) fn filter_preparations(
    plate: &mut Value,
    path: &str,
    owned: &mut HashSet<String>,
    failed: &mut Vec<Value>,
) {
    let edges = plate
        .get("outline")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let thickness = plate
        .get("thicknessMm")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    let read = |value: &Value, at: &str| {
        let one = edge_prep::parse_edge_preparation(value, at, edges, thickness)?;
        Ok(Placed {
            id: one.id,
            field: "edge",
            place: format!("edge {}", one.edge),
        })
    };
    filter_records(plate, (path, "edgePreparations"), owned, failed, read);
}

/// The same for a member's end preparations.
pub(super) fn filter_end_preparations(
    member: &mut Value,
    path: &str,
    owned: &mut HashSet<String>,
    failed: &mut Vec<Value>,
) {
    if member.get("endPreparations").is_none() {
        return;
    }
    let steel = member.clone();
    let read = |value: &Value, at: &str| {
        let one = edge_prep::parse_end_preparation(value, at, &steel)?;
        Ok(Placed {
            id: one.id,
            field: "part",
            place: format!("the {} at the {}", one.part.words(), one.end.name()),
        })
    };
    filter_records(member, (path, "endPreparations"), owned, failed, read);
}

/// The id of a preparation that can be read and the place it takes, which only one may have.
struct Placed {
    id: String,
    /// The field that says where it is.
    field: &'static str,
    place: String,
}

fn filter_records(
    steel: &mut Value,
    (path, list): (&str, &str),
    owned: &mut HashSet<String>,
    failed: &mut Vec<Value>,
    read: impl Fn(&Value, &str) -> Result<Placed, RecordError>,
) {
    let Some(object) = steel.as_object_mut() else {
        return;
    };
    let authored = match object.get(list) {
        None | Some(Value::Null) => return,
        Some(authored) => authored.clone(),
    };
    let parent = object
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut fail = |id: Option<&str>, code: &str, error: AwareError, at: &str| {
        failed.push(failed_row(
            id,
            "edge-preparation",
            code,
            &error_text(&error),
            at,
            Some(&parent),
        ));
    };
    let field = format!("{path}.{list}");
    let Value::Array(records) = authored else {
        let error = scene_error(&field, "must be an array");
        fail(None, "invalid-edge-preparation", error, &field);
        object.remove(list);
        return;
    };
    let mut taken = HashSet::new();
    let mut kept = Vec::with_capacity(records.len());
    for (index, value) in records.into_iter().enumerate() {
        let at = format!("{field}[{index}]");
        let id = value.get("id").and_then(Value::as_str);
        match read(&value, &at) {
            Err(error) => fail(id, "invalid-edge-preparation", invalid(error), &at),
            Ok(preparation) if taken.contains(&preparation.place) => {
                let error = scene_error(
                    &format!("{at}.{}", preparation.field),
                    &format!("already has a preparation on {}", preparation.place),
                );
                fail(id, "invalid-edge-preparation", error, &at);
            }
            Ok(preparation) if !valid_record_id(&preparation.id) => {
                let error = scene_error(
                    &format!("{at}.id"),
                    "must be trimmed, 1-256 UTF-8 bytes, and contain no control characters",
                );
                fail(id, "invalid-edge-preparation", error, &at);
            }
            Ok(preparation) if owned.contains(&preparation.id) => {
                let error = scene_error(&format!("{at}.id"), "must be globally unique");
                fail(id, "duplicate-id", error, &at);
            }
            Ok(preparation) => {
                taken.insert(preparation.place);
                owned.insert(preparation.id);
                kept.push(value);
            }
        }
    }
    object.insert(list.into(), Value::Array(kept));
}
