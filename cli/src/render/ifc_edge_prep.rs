//! Bevelled plate edges and groove welds in the IFC file.
//!
//! A plate keeps its extrusion and its round holes. Each bevelled face is an `IfcVoidingFeature`
//! (`EDGE`) with a closed faceted tool in the plate's frame. A groove weld is an `IfcFastener`
//! (`WELD`) with its line as `Axis` and its solids as `Body`, placed with local Z out of the arrow
//! side, so `Type1` of `Pset_FastenerWeld` is the arrow side and `Type2` the other. The geometry
//! comes from `render::edge_prep`, which the viewer uses as well.
//!
//! Every GlobalId here is made from record ids, so none of them moves when a scene changes elsewhere.

use super::{Spf, emit_axis_placement, emit_polyline3, r, receipt_row, record_guid, s_lit};
use crate::render::edge_prep::{
    GrooveShape, GrooveWeld, Mesh, NOT_POSSIBLE, PlateBody, ResolvedWeld, SideCut, SideKind,
    WeldSide, not_carried,
};
use crate::render::geom::{Vec3, add3, cross3, dot3, normalized3, scale3};
use serde_json::{Value, json};

/// The file's own entities that new geometry hangs on.
#[derive(Clone, Copy)]
pub(super) struct Site {
    /// The geometric representation context.
    pub ctx: i64,
    /// The building's placement.
    pub building: i64,
}

/// A property's name and its typed IFC value.
type Property = (&'static str, String);

/// `IfcLabel` and `IfcIdentifier` are both `STRING(255)`; a record id may be one byte longer.
const SHORT_TEXT_BYTES: usize = 255;

fn text(value: &str) -> String {
    format!("IFCLABEL({})", s_lit(value))
}

/// Record ids as property values of one type, since the values of a list must share it:
/// `IfcIdentifier`, or `IfcText`, which has no limit, when an id does not fit.
fn identifiers<'a>(ids: impl Iterator<Item = &'a str> + Clone) -> Vec<String> {
    let kind = if ids.clone().all(|id| id.len() <= SHORT_TEXT_BYTES) {
        "IFCIDENTIFIER"
    } else {
        "IFCTEXT"
    };
    ids.map(|id| format!("{kind}({})", s_lit(id))).collect()
}

fn identifier(id: &str) -> String {
    identifiers(std::iter::once(id)).concat()
}

/// A name made of a record id and the words around it. Where that is too long for an `IfcLabel` the
/// id is cut and marked with a code made from the whole of it, so two long ids that start alike keep
/// different names. The property set holds the id in full.
fn name_with_id(before: &str, id: &str, after: &str) -> String {
    let name = format!("{before}{id}{after}");
    if name.len() <= SHORT_TEXT_BYTES {
        return name;
    }
    let mark = record_guid("shortened-name", id);
    let room = SHORT_TEXT_BYTES.saturating_sub(before.len() + after.len() + mark.len() + 1);
    let end = (0..=room.min(id.len()))
        .rev()
        .find(|end| id.is_char_boundary(*end))
        .unwrap_or(0);
    format!("{before}{}~{mark}{after}", &id[..end])
}

fn length(value: f64) -> String {
    format!("IFCLENGTHMEASURE({})", r(value))
}

/// Degrees. The file declares no plane-angle unit, so this is a plain number, as its name says.
fn degrees(value: f64) -> String {
    format!("IFCREAL({})", r(value))
}

fn boolean(value: bool) -> String {
    format!("IFCBOOLEAN(.{}.)", if value { "T" } else { "F" })
}

fn references(ids: &[i64]) -> String {
    ids.iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn single_values(spf: &mut Spf, properties: &[Property]) -> Vec<i64> {
    properties
        .iter()
        .map(|(name, value)| {
            spf.emit(&format!(
                "IFCPROPERTYSINGLEVALUE({},$,{value},$)",
                s_lit(name)
            ))
        })
        .collect()
}

/// One property set on `object`; `id` is the record it is about.
fn property_set(spf: &mut Spf, object: i64, id: &str, name: &str, properties: &[i64]) {
    if properties.is_empty() {
        return;
    }
    let key = format!("{name}\0{id}");
    let set = spf.emit(&format!(
        "IFCPROPERTYSET({},$,{},$,({}))",
        s_lit(&record_guid("edge-prep-property-set", &key)),
        s_lit(name),
        references(properties)
    ));
    spf.emit(&format!(
        "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{object}),#{set})",
        s_lit(&record_guid("edge-prep-property-set-relation", &key))
    ));
}

/// A closed triangulated solid.
fn solid(spf: &mut Spf, mesh: &Mesh) -> i64 {
    let points = mesh
        .positions
        .iter()
        .map(|[x, y, z]| format!("({},{},{})", r(*x), r(*y), r(*z)))
        .collect::<Vec<_>>()
        .join(",");
    // IFC CoordIndex is 1-based.
    let triangles = mesh
        .triangles
        .iter()
        .map(|[a, b, c]| format!("({},{},{})", a + 1, b + 1, c + 1))
        .collect::<Vec<_>>()
        .join(",");
    let list = spf.emit(&format!("IFCCARTESIANPOINTLIST3D(({points}))"));
    spf.emit(&format!(
        "IFCTRIANGULATEDFACESET(#{list},$,.T.,({triangles}),$)"
    ))
}

fn body(spf: &mut Spf, ctx: i64, solids: &[i64]) -> i64 {
    spf.emit(&format!(
        "IFCSHAPEREPRESENTATION(#{ctx},'Body','Tessellation',({}))",
        references(solids)
    ))
}

/// The form, depth, angle and radius of a sloped face.
fn cut_values(cut: &SideCut) -> Vec<Property> {
    let mut values = vec![
        ("form", text(cut.form.name())),
        ("depthMm", length(cut.depth)),
        ("angleDeg", degrees(cut.angle)),
    ];
    if let Some(radius) = cut.radius {
        values.push(("radiusMm", length(radius)));
    }
    values
}

/// Cut a plate's edge preparations in the `IfcPlate` `target`, one feature per prepared face, and
/// report each preparation, those left out included.
pub(super) fn emit_preparations(
    spf: &mut Spf,
    site: Site,
    plate: &PlateBody,
    target: i64,
    emitted: &mut Vec<Value>,
    unsupported: &mut Vec<Value>,
) {
    let (origin, [u, _, normal]) = plate.frame();
    for preparation in &plate.preparations {
        let mut features = Vec::new();
        for (face, cut) in preparation.sides() {
            let Some(tool) = plate.cutting_tool(preparation, face) else {
                continue;
            };
            let key = format!("{}\0{}", preparation.id, face.name());
            let place = emit_axis_placement(spf, origin, normal, u, site.building);
            let tool = solid(spf, &tool);
            let shape = body(spf, site.ctx, &[tool]);
            let shape = spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"));
            let gid = record_guid("edge-preparation", &key);
            let name = name_with_id("", &preparation.id, &format!(" {}", face.name()));
            let feature = spf.emit(&format!(
                "IFCVOIDINGFEATURE({},$,{},$,$,#{place},#{shape},$,.EDGE.)",
                s_lit(&gid),
                s_lit(&name)
            ));
            let relation = record_guid("void-relation", &format!("{}\0{key}", plate.id));
            spf.emit(&format!(
                "IFCRELVOIDSELEMENT({},$,$,$,#{target},#{feature})",
                s_lit(&relation)
            ));
            let mut values = vec![
                ("preparationId", identifier(&preparation.id)),
                ("edge", format!("IFCINTEGER({})", preparation.edge)),
                ("side", text(face.name())),
            ];
            values.extend(cut_values(cut));
            if let Some(root_face) = preparation.root_face {
                values.push(("rootFaceMm", length(root_face)));
            }
            let values = single_values(spf, &values);
            property_set(spf, feature, &key, "Pset_AWARE_EdgePreparation", &values);
            features.push(json!({
                "side": face.name(),
                "ifcGuid": gid,
                "relationshipGuid": relation
            }));
        }
        let mut row = receipt_row(&preparation.id, "edge-preparation", "emitted");
        row.insert("parentId".into(), plate.id.as_str().into());
        row.insert("entityType".into(), "IfcVoidingFeature".into());
        row.insert("voids".into(), plate.id.as_str().into());
        row.insert("relationshipType".into(), "IfcRelVoidsElement".into());
        row.insert("features".into(), Value::Array(features));
        emitted.push(Value::Object(row));
    }
    for left_out in &plate.left_out {
        let mut row = receipt_row(&left_out.id, "edge-preparation", "unsupported");
        row.insert("parentId".into(), plate.id.as_str().into());
        row.insert("code".into(), NOT_POSSIBLE.into());
        row.insert("message".into(), left_out.message().into());
        unsupported.push(Value::Object(row));
    }
}

/// The ISO 2553 name of one side of a weld, in words.
fn type_name(side: &WeldSide) -> &'static str {
    match side.kind {
        SideKind::Fillet { .. } => "fillet weld",
        SideKind::Groove { shape, .. } => match shape {
            GrooveShape::Square => "square butt weld",
            GrooveShape::V => "single-V butt weld",
            GrooveShape::Bevel => "single-bevel butt weld",
            GrooveShape::U => "single-U butt weld",
            GrooveShape::J => "single-J butt weld",
        },
    }
}

/// IFC's word for a weld surface.
fn surface_name(contour: &str) -> &'static str {
    match contour {
        "convex" => "curved",
        "concave" => "hollow",
        _ => "plane",
    }
}

/// The standard weld properties. `s` is one value, so a weld with two different depths has none.
fn standard_values(weld: &GrooveWeld) -> Vec<Property> {
    let mut values = Vec::new();
    for (side, kind, surface) in [
        (&weld.arrow, "Type1", "Surface1"),
        (&weld.other, "Type2", "Surface2"),
    ] {
        if let Some(side) = side {
            values.push((kind, text(type_name(side))));
            if let Some(contour) = side.contour {
                values.push((surface, text(surface_name(contour))));
            }
        }
    }
    let depths: Vec<f64> = weld
        .sides()
        .map(|(_, side)| side.depth())
        .filter(|depth| *depth > 0.0)
        .collect();
    if let Some(first) = depths.first()
        && depths.iter().all(|depth| (depth - first).abs() < 1.0e-6)
    {
        values.push(("s", format!("IFCPOSITIVELENGTHMEASURE({})", r(*first))));
    }
    values
}

/// Names of one side's own properties: shape, prepared part, depth, angle, radius, leg, reinforcing
/// fillet, contour, finish.
type SideNames = [&'static str; 9];

const ARROW: SideNames = [
    "arrowShape",
    "arrowPreparedPart",
    "arrowDepthMm",
    "arrowAngleDeg",
    "arrowRadiusMm",
    "arrowLegMm",
    "arrowReinforcingFilletMm",
    "arrowContour",
    "arrowFinish",
];
const OTHER: SideNames = [
    "otherShape",
    "otherPreparedPart",
    "otherDepthMm",
    "otherAngleDeg",
    "otherRadiusMm",
    "otherLegMm",
    "otherReinforcingFilletMm",
    "otherContour",
    "otherFinish",
];

fn side_values(side: &WeldSide, names: SideNames) -> Vec<Property> {
    let [
        shape_name,
        part,
        depth_name,
        angle,
        radius,
        leg_name,
        reinforcing,
        contour,
        finish,
    ] = names;
    let mut values = Vec::new();
    match &side.kind {
        SideKind::Fillet { leg } => {
            values.push((shape_name, text("fillet")));
            values.push((leg_name, length(*leg)));
        }
        SideKind::Groove {
            shape,
            depth,
            cut,
            prepared,
            reinforcing_fillet,
        } => {
            values.push((shape_name, text(shape.name())));
            if let Some(prepared) = prepared {
                values.push((part, text(prepared.name())));
            }
            values.push((depth_name, length(*depth)));
            if let Some(cut) = cut {
                values.push((angle, degrees(cut.angle)));
                if let Some(value) = cut.radius {
                    values.push((radius, length(value)));
                }
            }
            if let Some(leg) = reinforcing_fillet {
                values.push((reinforcing, length(*leg)));
            }
        }
    }
    if let Some(value) = side.contour {
        values.push((contour, text(value)));
    }
    if let Some(value) = side.finish {
        values.push((finish, text(value)));
    }
    values
}

/// Every value of the weld as authored.
fn weld_values(weld: &GrooveWeld, around: bool, shop: bool) -> Vec<Property> {
    let penetration = if weld.complete { "complete" } else { "partial" };
    let mut values = vec![
        ("weldId", identifier(&weld.id)),
        ("around", boolean(around)),
        ("shop", boolean(shop)),
        ("penetration", text(penetration)),
        ("rootOpeningMm", length(weld.root_opening)),
        ("jointThicknessMm", length(weld.joint_thickness)),
    ];
    for (side, names) in [(&weld.arrow, ARROW), (&weld.other, OTHER)] {
        if let Some(side) = side {
            values.extend(side_values(side, names));
        }
    }
    if let Some(backing) = &weld.backing {
        if let Some(id) = &backing.element_id {
            values.push(("backingElementId", identifier(id)));
        }
        values.push(("backingRemoved", boolean(backing.removed)));
    }
    if let Some(tail) = &weld.tail {
        values.push(("tail", text(tail)));
    }
    values
}

/// The weld's own axes: X along the first segment, Z out of the arrow side.
fn weld_axes(weld: &GrooveWeld) -> [Vec3; 3] {
    let z = scale3(weld.into[0], -1.0);
    let along = add3(weld.path[1], scale3(weld.path[0], -1.0));
    let x = normalized3(add3(along, scale3(z, -dot3(along, z)))).unwrap_or(weld.across[0]);
    [x, cross3(z, x), z]
}

/// Write one groove weld between the products `parts` (main, secondary) and report it. Returns its
/// `IfcFastener`.
pub(super) fn emit_groove_weld(
    spf: &mut Spf,
    site: Site,
    operation: &Value,
    resolved: &ResolvedWeld,
    parts: [i64; 2],
    emitted: &mut Vec<Value>,
) -> i64 {
    let weld = &resolved.weld;
    let id = weld.id.as_str();
    let origin = weld.path[0];
    let axes = weld_axes(weld);
    let local = |point: Vec3| {
        let from_origin = add3(point, scale3(origin, -1.0));
        axes.map(|axis| dot3(from_origin, axis))
    };
    let place = emit_axis_placement(spf, origin, axes[2], axes[0], site.building);
    let mut line: Vec<Vec3> = weld.path.iter().map(|point| local(*point)).collect();
    if weld.closed {
        line.push(line[0]);
    }
    let line = emit_polyline3(spf, &line);
    let axis = spf.emit(&format!(
        "IFCSHAPEREPRESENTATION(#{},'Axis','Curve3D',(#{line}))",
        site.ctx
    ));
    let mut shapes = vec![axis];
    if !resolved.bodies.is_empty() {
        let solids: Vec<i64> = resolved
            .bodies
            .iter()
            .map(|mesh| {
                let mesh = Mesh {
                    positions: mesh.positions.iter().map(|point| local(*point)).collect(),
                    triangles: mesh.triangles.clone(),
                };
                solid(spf, &mesh)
            })
            .collect();
        shapes.push(body(spf, site.ctx, &solids));
    }
    let shape = spf.emit(&format!(
        "IFCPRODUCTDEFINITIONSHAPE($,$,({}))",
        references(&shapes)
    ));
    let gid = record_guid("fastener-weld", id);
    let fastener = spf.emit(&format!(
        "IFCFASTENER({},$,{},$,$,#{place},#{shape},$,.WELD.)",
        s_lit(&gid),
        s_lit(&name_with_id("Groove weld ", id, ""))
    ));

    let values = single_values(spf, &standard_values(weld));
    property_set(spf, fastener, id, "Pset_FastenerWeld", &values);
    let flag = |field: &str| operation.get(field).and_then(Value::as_bool) == Some(true);
    let mut values = single_values(spf, &weld_values(weld, flag("around"), flag("shop")));
    if !weld.preparation_ids.is_empty() {
        let ids = identifiers(weld.preparation_ids.iter().map(String::as_str)).join(",");
        values.push(spf.emit(&format!(
            "IFCPROPERTYLISTVALUE('preparationIds',$,({ids}),$)"
        )));
    }
    property_set(spf, fastener, id, "Pset_AWARE_Weld", &values);

    let [main, secondary] = parts;
    let relation = record_guid("weld-realizes", id);
    spf.emit(&format!(
        "IFCRELCONNECTSWITHREALIZINGELEMENTS({},$,$,$,$,#{main},#{secondary},(#{fastener}),$)",
        s_lit(&relation)
    ));

    let mut row = receipt_row(id, "weld", "emitted");
    row.insert("ifcGuid".into(), gid.into());
    row.insert("entityType".into(), "IfcFastener".into());
    row.insert("realizes".into(), json!([weld.main_id, weld.secondary_id]));
    row.insert("relationshipGuid".into(), relation.into());
    row.insert(
        "relationshipType".into(),
        "IfcRelConnectsWithRealizingElements".into(),
    );
    row.insert("fit".into(), resolved.fit.name().into());
    let mut missing =
        weld.surfaces_not_carried("the value is written, but the solid does not show it");
    if let Some(intermittent) = &weld.intermittent {
        missing.push(not_carried(
            "intermittent",
            intermittent.clone(),
            "the weld is written as continuous",
        ));
    }
    if !missing.is_empty() {
        row.insert("notCarried".into(), Value::Array(missing));
    }
    emitted.push(Value::Object(row));
    fastener
}

/// The warning rows of a groove weld.
pub(super) fn weld_warnings(resolved: &ResolvedWeld) -> impl Iterator<Item = Value> + '_ {
    resolved.notes.iter().map(|note| {
        json!({
            "id": resolved.weld.id,
            "reason": note.message,
            "status": "warning",
            "kind": "weld",
            "code": note.code
        })
    })
}
