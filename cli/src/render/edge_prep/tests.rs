//! Every expected number here is worked out by hand from the shapes, never by the code under test.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::*;
use crate::render::geom::{Vec3, cross3, dot3, length3};

fn from_to(a: Vec3, b: Vec3) -> Vec3 {
    [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
}

pub(crate) fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {expected} within {tolerance}, got {actual}"
    );
}

/// The enclosed volume, positive only when the faces point outward. Refuses a body with a gap, a
/// face used twice or a triangle without area.
pub(crate) fn volume(mesh: &Mesh) -> f64 {
    let mut edges: HashMap<(usize, usize), usize> = HashMap::new();
    let mut six = 0.0;
    for [a, b, c] in &mesh.triangles {
        for edge in [(*a, *b), (*b, *c), (*c, *a)] {
            *edges.entry(edge).or_default() += 1;
        }
        let [p, q, r] = [a, b, c].map(|index| mesh.positions[*index]);
        let across = cross3(from_to(p, q), from_to(p, r));
        assert!(
            length3(across) > 1.0e-9,
            "zero-area triangle {p:?} {q:?} {r:?}"
        );
        six += dot3(p, cross3(q, r));
    }
    for ((a, b), uses) in &edges {
        assert_eq!(*uses, 1, "edge {a}-{b} is used twice in one direction");
        assert!(edges.contains_key(&(*b, *a)), "edge {a}-{b} is open");
    }
    six / 6.0
}

pub(crate) fn has_point(mesh: &Mesh, point: Vec3) -> bool {
    mesh.positions
        .iter()
        .any(|have| length3(from_to(*have, point)) < 1.0e-6)
}

pub(super) fn bevel(depth: f64, angle: f64) -> Value {
    json!({ "form": "bevel", "depthMm": depth, "angleDeg": angle })
}

fn front(id: &str, edge: usize, depth: f64, angle: f64) -> Value {
    json!({ "id": id, "edge": edge, "front": bevel(depth, angle) })
}

/// A plate 20 mm thick in the world's own axes, its mid-plane at z = 0.
fn plate(outline: Value, preparations: Value) -> Value {
    json!({ "id": "PL1", "kind": "plate",
        "frame": { "origin": [0,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
        "outline": outline, "thicknessMm": 20, "edgePreparations": preparations })
}

fn oblong() -> Value {
    json!([[0, 0], [300, 0], [300, 200], [0, 200]])
}

/// The scene of the `ifc_groove_baseline_wide.*` files, which the released 0.193.0 wrote.
pub(crate) fn wide_baseline_scene() -> Value {
    serde_json::from_str(include_str!("../ifc_groove_baseline_wide.scene.json")).unwrap()
}

pub(crate) fn wide_baseline(extension: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/render")
        .join(format!("ifc_groove_baseline_wide.{extension}"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The joint of plan section 3.2: PL1 with a double bevel, PL2 3 mm away, W1 between them.
pub(crate) fn joint() -> Value {
    json!({
        "meta": { "name": "Groove joint", "units": "mm", "up": "z" },
        "elements": [
            plate(oblong(), json!([{
                "id": "PL1-prep-1", "edge": 1, "front": bevel(12.0, 45.0),
                "back": bevel(6.0, 45.0), "rootFaceMm": 2
            }])),
            { "id": "PL2", "kind": "plate",
              "frame": { "origin": [303,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "outline": [[0,0],[200,0],[200,200],[0,200]], "thicknessMm": 20 },
            { "id": "BB1", "kind": "plate",
              "frame": { "origin": [290,0,-13], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "outline": [[0,0],[25,0],[25,200],[0,200]], "thicknessMm": 6 }
        ],
        "operations": [{
            "id": "W1", "kind": "weld", "mainId": "PL2", "secondaryId": "PL1", "weldType": "groove",
            "path": [[301.5,0,10],[301.5,200,10]], "around": false, "shop": true,
            "groove": {
                "acrossDir": [-1,0,0], "intoDir": [0,0,-1], "jointThicknessMm": 20,
                "penetration": "complete", "rootOpeningMm": 3,
                "arrow": { "shape": "bevel", "preparedPart": "secondary", "depthMm": 12,
                           "angleDeg": 45, "contour": "flush", "finish": "grind" },
                "other": { "shape": "bevel", "preparedPart": "secondary", "depthMm": 6, "angleDeg": 45 },
                "preparationIds": ["PL1-prep-1"],
                "backing": { "elementId": "BB1", "removed": false },
                "tail": "WPS-12"
            }
        }]
    })
}

/// `scene` turned and moved: x, y and z become these three directions, from (1000, 2000, 3000).
///
/// Used only on scenes made of plates.
pub(crate) fn placed(mut scene: Value) -> Value {
    const X: Vec3 = [2.0 / 3.0, 2.0 / 3.0, -1.0 / 3.0];
    const Y: Vec3 = [-1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0];
    const Z: Vec3 = [2.0 / 3.0, -1.0 / 3.0, 2.0 / 3.0];
    let place = |value: &mut Value, from: Vec3| {
        let [x, y, z] = [0, 1, 2].map(|axis| value[axis].as_f64().unwrap());
        let moved = [0, 1, 2].map(|axis| from[axis] + x * X[axis] + y * Y[axis] + z * Z[axis]);
        *value = json!(moved);
    };
    let origin = [1000.0, 2000.0, 3000.0];
    for element in scene["elements"].as_array_mut().unwrap() {
        place(&mut element["frame"]["origin"], origin);
        for field in ["uDir", "vDir", "normal"] {
            place(&mut element["frame"][field], [0.0; 3]);
        }
    }
    for operation in scene["operations"].as_array_mut().unwrap() {
        for point in operation["path"].as_array_mut().unwrap() {
            place(point, origin);
        }
        for field in ["acrossDir", "intoDir"] {
            place(&mut operation["groove"][field], [0.0; 3]);
        }
    }
    scene
}

/// Corners the bevelled PL1 and the weld W1 of `joint()` share, where `placed` puts them:
/// (288, 0, 10) and (300, 200, -4).
pub(crate) const PLACED_CORNERS: [Vec3; 2] = [
    [1_198.666_666_667, 2_188.666_666_667, 2_910.666_666_667],
    [1_130.666_666_667, 2_334.666_666_667, 3_030.666_666_667],
];

/// One bevel that can be made, one that reaches a plate hole, one that reaches a bolt hole, and one,
/// on a plate 15 mm wide, that uses up its neighbours.
pub(crate) fn crowded() -> Value {
    let mut first = plate(
        oblong(),
        json!([
            front("hole", 0, 12.0, 45.0),
            front("good", 1, 12.0, 45.0),
            front("bolt", 2, 12.0, 45.0)
        ]),
    );
    first["holes"] = json!([{ "id": "H1", "center": [150, 14], "diameterMm": 10 }]);
    let mut strip = plate(
        json!([[0, 0], [200, 0], [200, 15], [0, 15]]),
        json!([front("edge", 0, 10.0, 60.0)]),
    );
    strip["id"] = json!("PL9");
    strip["frame"]["origin"] = json!([0, 1000, 0]);
    let mut under = plate(oblong(), json!([]));
    under["id"] = json!("PL3");
    under["frame"]["origin"] = json!([0, 0, -20]);
    json!({
        "meta": { "name": "Crowded plates", "units": "mm", "up": "z" },
        "elements": [
            first,
            strip,
            under,
            { "id": "SHANK", "kind": "bolt-shank",
              "axis": { "from": [150,186,-40], "to": [150,186,20] }, "diameterMm": 8 },
            { "id": "HEAD", "kind": "bolt-head", "center": [150,186,14], "axis": [0,0,1],
              "acrossFlatsMm": 13, "thicknessMm": 5 }
        ],
        "operations": [{
            "id": "BA", "kind": "bolt-array", "partToBoltTo": "PL3", "partToBeBolted": "PL1",
            "frame": { "origin": [150,186,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
            "uOffsetsMm": [0], "vOffsetsMm": [0], "diameterMm": 8, "standard": "A325N",
            "toleranceMm": 2, "boltType": "shop",
            "components": { "bolt": true, "nut": false, "washer": false },
            "instances": [{ "id": "BI", "point": [150,186,0], "shankId": "SHANK", "headId": "HEAD",
                "nutIds": [], "washerIds": [], "holeEffects": [
                    { "id": "HE1", "targetId": "PL1", "center": [150,186,0], "axis": [0,0,1], "diameterMm": 10 },
                    { "id": "HE2", "targetId": "PL3", "center": [150,186,0], "axis": [0,0,1], "diameterMm": 10 }
                ] }]
        }]
    })
}

pub(super) fn resolved(scene: &Value) -> Resolved {
    resolve(scene, false).unwrap_or_else(|error| panic!("{} {}", error.path, error.message))
}

fn only_plate(record: Value) -> PlateBody {
    let scene = json!({ "elements": [record] });
    resolved(&scene).plates.remove(0).body
}

pub(super) fn only_weld(scene: &Value) -> ResolvedWeld {
    resolved(scene).welds.remove(0)
}

pub(super) fn weld_volume(weld: &ResolvedWeld) -> f64 {
    weld.bodies.iter().map(volume).sum()
}

fn plate_volume(record: Value) -> f64 {
    let body = only_plate(record);
    assert!(body.left_out.is_empty(), "{:?}", body.left_out);
    volume(&body.mesh().unwrap())
}

/// `joint()` without links, whose weld is partial with one arrow side.
pub(crate) fn one_sided(side: Value, root_opening: f64) -> Value {
    let mut scene = joint();
    scene["elements"][0]["edgePreparations"] = json!([]);
    let groove = &mut scene["operations"][0]["groove"];
    groove["penetration"] = json!("partial");
    groove["rootOpeningMm"] = json!(root_opening);
    groove["arrow"] = side;
    for field in ["other", "preparationIds", "backing", "tail"] {
        groove.as_object_mut().unwrap().remove(field);
    }
    scene
}

// ───────────────────────────── plates ─────────────────────────────

#[test]
fn a_bevel_removes_the_triangle_along_its_edge() {
    // 0.5 x 12 x 12 x 200 = 14 400 of 1 200 000.
    let body = only_plate(plate(oblong(), json!([front("A", 1, 12.0, 45.0)])));
    let mesh = body.mesh().unwrap();
    near(volume(&mesh), 1_185_600.0, 1.0e-3);
    for point in [
        [300.0, 0.0, -2.0],
        [300.0, 200.0, -2.0],
        [288.0, 0.0, 10.0],
        [288.0, 200.0, 10.0],
    ] {
        assert!(has_point(&mesh, point), "{point:?}");
    }
}

#[test]
fn a_double_bevel_removes_both_triangles() {
    // 14 400 + 0.5 x 6 x 6 x 200 = 18 000.
    let scene = joint();
    near(
        plate_volume(scene["elements"][0].clone()),
        1_182_000.0,
        1.0e-3,
    );
}

#[test]
fn a_bevel_on_the_back_removes_steel_at_the_back_only() {
    let body = only_plate(plate(
        oblong(),
        json!([{ "id": "A", "edge": 1, "back": bevel(12.0, 45.0) }]),
    ));
    let mesh = body.mesh().unwrap();
    near(volume(&mesh), 1_185_600.0, 1.0e-3);
    assert!(has_point(&mesh, [288.0, 0.0, -10.0]));
    assert!(has_point(&mesh, [300.0, 0.0, 2.0]));
    assert!(has_point(&mesh, [300.0, 0.0, 10.0]));
}

#[test]
fn a_j_removes_the_arc_and_the_slope_above_it() {
    // r 8, 30 degrees, 12 deep. The arc is 4 high and ends 8 cos 30 = 6.9282 back; it encloses
    // 0.5 x (64 x pi/3 - 4 x 6.9282) = 19.6539. The slope is 8 high, 6.9282 to 11.5470 back:
    // 73.9008. Together 93.5547 mm2 x 200 mm = 18 710.95. Straight pieces lie inside the arc.
    let removed = 1_200_000.0
        - plate_volume(plate(
            oblong(),
            json!([{ "id": "A", "edge": 1,
                     "front": { "form": "j", "depthMm": 12, "angleDeg": 30, "radiusMm": 8 } }]),
        ));
    assert!((18_640.0..=18_710.96).contains(&removed), "{removed}");
}

#[test]
fn two_bevels_meet_on_the_mitre_of_an_outward_corner() {
    // At depth h the plate is (300 - h)(200 - h): 500 x 50 - 1000 / 3 removed.
    let volume = plate_volume(plate(
        oblong(),
        json!([front("A", 1, 10.0, 45.0), front("B", 2, 10.0, 45.0)]),
    ));
    near(volume, 1_200_000.0 - 24_666.666_667, 1.0e-3);
}

#[test]
fn bevels_at_an_inward_corner_stop_on_the_neighbour() {
    let corner = json!([
        [0, 0],
        [300, 0],
        [300, 100],
        [100, 100],
        [100, 200],
        [0, 200]
    ]);
    // Alone, edge 3 keeps its 100 mm: 0.5 x 10 x 10 x 100.
    near(
        plate_volume(plate(corner.clone(), json!([front("A", 3, 10.0, 45.0)]))),
        800_000.0 - 5_000.0,
        1.0e-3,
    );
    // With edge 2, h x (200 + h) + h x 100 at depth h: 15 000 + 1000 / 3.
    near(
        plate_volume(plate(
            corner,
            json!([front("A", 2, 10.0, 45.0), front("B", 3, 10.0, 45.0)]),
        )),
        800_000.0 - 15_333.333_333,
        1.0e-3,
    );
}

#[test]
fn a_bevel_runs_into_acute_corners() {
    // The section is a right triangle with legs 100 - h x sqrt 2: 7 071.0678 - 333.3333 removed.
    near(
        plate_volume(plate(
            json!([[0, 0], [100, 0], [0, 100]]),
            json!([front("A", 1, 10.0, 45.0)]),
        )),
        100_000.0 - 6_737.734_5,
        1.0e-3,
    );
}

#[test]
fn a_clockwise_outline_gives_the_same_plate() {
    near(
        plate_volume(plate(
            json!([[0, 200], [300, 200], [300, 0], [0, 0]]),
            json!([front("A", 1, 12.0, 45.0)]),
        )),
        1_185_600.0,
        1.0e-3,
    );
}

#[test]
fn a_bevel_on_part_of_an_edge_ends_in_a_step() {
    // 72 mm2 over the 100 mm of edge 1.
    let body = only_plate(plate(
        json!([[0, 0], [300, 0], [300, 100], [300, 200], [0, 200]]),
        json!([front("A", 1, 12.0, 45.0)]),
    ));
    let mesh = body.mesh().unwrap();
    near(volume(&mesh), 1_192_800.0, 1.0e-3);
    assert!(has_point(&mesh, [288.0, 100.0, 10.0]));
    assert!(has_point(&mesh, [300.0, 100.0, 10.0]));
    // Its tool ends square on the step instead of running on into edge 2.
    let tool = body
        .cutting_tool(&body.preparations[0], Face::Front)
        .unwrap();
    assert!(volume(&tool) > 7_200.0);
    assert!(
        tool.positions
            .iter()
            .all(|point| point[1] <= 100.0 + 1.0e-9)
    );
}

#[test]
fn a_round_hole_clear_of_the_bevel_stays() {
    let mut record = plate(oblong(), json!([front("A", 1, 12.0, 45.0)]));
    record["holes"] = json!([{ "id": "H", "center": [100, 100], "diameterMm": 20 }]);
    // A true hole takes pi x 100 x 20 = 6 283.19; 48 flat faces take a little less.
    let removed = 1_185_600.0 - plate_volume(record);
    assert!(removed > 6_250.0 && removed < 6_283.2, "{removed}");
}

#[test]
fn a_cutting_tool_overshoots_the_plate_and_keeps_the_slope() {
    let body = only_plate(plate(oblong(), json!([front("A", 1, 12.0, 45.0)])));
    let tool = body
        .cutting_tool(&body.preparations[0], Face::Front)
        .unwrap();
    assert!(volume(&tool) > 14_400.0);
    let reach = |axis: usize| {
        tool.positions
            .iter()
            .map(|point| point[axis])
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| {
                (low.min(value), high.max(value))
            })
    };
    near(reach(0).0, 288.0, 1.0e-9);
    assert!(reach(0).1 > 300.0);
    assert!(reach(1).0 < 0.0 && reach(1).1 > 200.0);
    near(reach(2).0, -2.0, 1.0e-9);
    assert!(reach(2).1 > 10.0);
    assert!(
        body.cutting_tool(&body.preparations[0], Face::Back)
            .is_none()
    );
}

// ───────────────────────────── left out ─────────────────────────────

#[test]
fn a_bevel_that_uses_up_an_edge_is_left_out_with_its_cause() {
    // 10 tan 60 = 17.3 mm back on a plate 15 mm wide.
    let strip = json!([[0, 0], [200, 0], [200, 15], [0, 15]]);
    let body = only_plate(plate(strip.clone(), json!([front("A", 0, 10.0, 60.0)])));
    assert!(body.preparations.is_empty());
    assert_eq!(
        body.left_out[0].message(),
        "edge preparation `A` cannot be made on edge 0 of plate `PL1`: edge 1 would be used up; the edge is left square"
    );
    near(volume(&body.mesh().unwrap()), 60_000.0, 1.0e-3);

    // 10 mm from each side is only too much together, so neither is preferred.
    let body = only_plate(plate(
        strip,
        json!([front("A", 0, 10.0, 45.0), front("B", 2, 10.0, 45.0)]),
    ));
    let gone: Vec<_> = body
        .left_out
        .iter()
        .map(|left| (left.id.as_str(), left.cause.as_str()))
        .collect();
    assert_eq!(
        gone,
        [
            ("A", "edge 1 would be used up together with `B`"),
            ("B", "edge 1 would be used up together with `A`"),
        ]
    );
}

#[test]
fn only_the_impossible_bevels_are_left_out() {
    let resolved = resolved(&crowded());
    let first = resolved.plate(0).unwrap();
    assert_eq!(first.preparations.len(), 1);
    assert_eq!(first.preparations[0].id, "good");
    // The mitres with the two that are gone are square again.
    let mesh = first.mesh().unwrap();
    volume(&mesh);
    assert!(has_point(&mesh, [288.0, 0.0, 10.0]));
    let cause = |plate: &PlateBody, id: &str| {
        plate
            .left_out
            .iter()
            .find(|left| left.id == id)
            .unwrap()
            .cause
            .clone()
    };
    assert_eq!(
        cause(first, "hole"),
        "hole `H1` reaches the steel it removes"
    );
    assert_eq!(
        cause(first, "bolt"),
        "hole `HE1` reaches the steel it removes"
    );
    assert_eq!(
        cause(resolved.plate(1).unwrap(), "edge"),
        "edge 1 would be used up"
    );
}

#[test]
fn a_bolt_along_the_plate_matters_only_at_the_plates_height() {
    // The axis runs along the edge at u = 285, so an 11 mm radius reaches u = 296, past the bevel's
    // 288. The plate is 10 mm to each side of its middle: the hole reaches it below 10 + 11 = 21.
    for (height, left_out) in [
        (500.0, 0),
        (21.0, 0),
        (20.999_999_5, 0),
        (20.999, 1),
        (20.0, 1),
        (0.0, 1),
        (-20.0, 1),
        (-500.0, 0),
    ] {
        let scene = json!({
            "elements": [plate(oblong(), json!([front("A", 1, 12.0, 45.0)]))],
            "operations": [{ "id": "BA", "kind": "bolt-array", "instances": [{ "id": "BI",
                "holeEffects": [{ "id": "HE", "targetId": "PL1", "center": [285, 100, height],
                                  "axis": [0, 1, 0], "diameterMm": 22 }] }] }]
        });
        let resolved = resolved(&scene);
        let body = resolved.plate(0).unwrap();
        assert_eq!(body.left_out.len(), left_out, "{height}");
        assert_eq!(body.preparations.len(), 1 - left_out, "{height}");
        for left in &body.left_out {
            assert_eq!(left.cause, "hole `HE` reaches the steel it removes");
        }
    }
}

#[test]
fn a_hole_that_touches_a_square_edge_leaves_the_bevel_alone() {
    let mut record = plate(oblong(), json!([front("A", 1, 12.0, 45.0)]));
    record["holes"] = json!([{ "id": "H", "center": [100, 10], "diameterMm": 20 }]);
    let removed = 1_185_600.0 - plate_volume(record);
    assert!(removed > 6_250.0 && removed < 6_283.2, "{removed}");
}

#[test]
fn a_hole_that_touches_the_top_of_a_bevel_leaves_it_out() {
    let mut record = plate(oblong(), json!([front("A", 1, 12.0, 45.0)]));
    record["holes"] = json!([{ "id": "H", "center": [278, 100], "diameterMm": 20 }]);
    let body = only_plate(record);
    assert!(body.preparations.is_empty());
    assert_eq!(
        body.left_out[0].cause,
        "hole `H` reaches the steel it removes"
    );
}

#[test]
fn a_plate_whose_faces_cannot_be_split_keeps_its_edges_square() {
    // The hole breaks through edge 0, far from the bevel on edge 1.
    let mut record = plate(oblong(), json!([front("A", 1, 12.0, 45.0)]));
    record["holes"] = json!([{ "id": "H", "center": [100, 5], "diameterMm": 20 }]);
    let body = only_plate(record);
    assert!(body.preparations.is_empty());
    assert_eq!(body.left_out.len(), 1);
    assert_eq!(body.left_out[0].id, "A");
    assert_eq!(
        body.left_out[0].cause,
        "the plate's faces cannot be split into triangles around its holes"
    );
}

// ───────────────────────────── arcs ─────────────────────────────

#[test]
fn an_arc_of_any_radius_has_a_bounded_number_of_pieces() {
    // The arc rises 1e15 x 2 sin(0.000005 deg)^2 = 15.23 mm and turns 1.745e-7 rad. A piece may turn
    // 4 asin(sqrt(0.05 / 2e15)) = 2e-8 rad: nine pieces, then the slope.
    let flat = SideCut::new(Form::J, 16.0, 89.99999, Some(1.0e15)).unwrap();
    assert_eq!(flat.stations.len(), 1 + 9 + 1);
    near(flat.stations[9][0], 15.23, 0.01);
    // A quarter turn of 50 m needs 1.5708 / 0.002828 = 556 pieces, more than the limit.
    let large = SideCut::new(Form::J, 1.0e5, 0.001, Some(5.0e4)).unwrap();
    assert_eq!(large.stations.len(), 1 + 512 + 1);
    for cut in [flat, large] {
        for pair in cut.stations.windows(2) {
            assert!(pair[1][0] > pair[0][0], "{pair:?}");
        }
    }
}

#[test]
fn an_enormous_radius_makes_no_enormous_weld() {
    for (shape, part) in [("j", json!("secondary")), ("u", Value::Null)] {
        let weld = only_weld(&one_sided(
            json!({ "shape": shape, "preparedPart": part, "depthMm": 16, "angleDeg": 89.99999,
                    "radiusMm": 1.0e15 }),
            3.0,
        ));
        assert_eq!(weld.bodies.len(), 1, "{shape}: {:?}", weld.notes);
        for body in &weld.bodies {
            assert!(body.positions.len() < 100, "{}", body.positions.len());
            assert!(body.positions.iter().flatten().all(|at| at.is_finite()));
        }
    }
}

// ───────────────────────────── welds ─────────────────────────────

#[test]
fn the_double_bevel_weld_fills_exactly_the_joint() {
    let scene = joint();
    let resolved = resolved(&scene);
    let weld = &resolved.welds[0];
    assert_eq!(weld.bodies.len(), 1);
    // 60 root + 72 + 18 mm2 over 200 mm.
    near(weld_volume(weld), 30_000.0, 1.0e-3);
    let body = &weld.bodies[0];
    let bevelled = resolved.plate(0).unwrap().mesh().unwrap();
    for y in [0.0, 200.0] {
        for point in [[303.0, y, 10.0], [303.0, y, -10.0]] {
            assert!(has_point(body, point), "{point:?}");
        }
        // Each corner on PL1's side is a corner of the bevelled plate: full contact.
        for point in [
            [288.0, y, 10.0],
            [300.0, y, -2.0],
            [300.0, y, -4.0],
            [294.0, y, -10.0],
        ] {
            assert!(has_point(body, point), "{point:?}");
            assert!(has_point(&bevelled, point), "{point:?}");
        }
    }
    // Everything lies in the 503 x 200 x 20 box, and the three volumes add up to it, so nothing
    // overlaps and nothing is left open.
    assert!(body.positions.iter().all(|[x, y, z]| {
        (288.0..=303.0).contains(x) && (0.0..=200.0).contains(y) && z.abs() <= 10.0
    }));
    near(
        volume(&bevelled) + 800_000.0 + weld_volume(weld),
        2_012_000.0,
        1.0e-3,
    );
    assert_eq!(weld.fit, Fit::Checked);
    assert!(weld.notes.is_empty(), "{:?}", weld.notes);
}

#[test]
fn every_groove_shape_has_its_own_section() {
    // 12 deep over 200 mm, 3 mm opening: 36 mm2 for the opening, 72 for a 45 degree slope. A J of
    // radius 6: arc 0.5 x (36 x pi/4 - 18) = 5.1372, slope above it 95.9117, so 101.0489.
    // The last figure is what straight pieces may lose of the arc.
    let cases = [
        (json!({ "shape": "square", "depthMm": 12 }), 36.0, 0.0),
        (
            json!({ "shape": "bevel", "preparedPart": "main", "depthMm": 12, "angleDeg": 45 }),
            108.0,
            0.0,
        ),
        (
            json!({ "shape": "v", "depthMm": 12, "angleDeg": 45 }),
            180.0,
            0.0,
        ),
        (
            json!({ "shape": "j", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 45, "radiusMm": 6 }),
            137.048_855,
            0.17,
        ),
        (
            json!({ "shape": "u", "depthMm": 12, "angleDeg": 45, "radiusMm": 6 }),
            238.097_71,
            0.34,
        ),
    ];
    for (side, area, lost) in cases {
        let weld = only_weld(&one_sided(side.clone(), 3.0));
        let volume = weld_volume(&weld);
        assert!(
            ((area - lost) * 200.0 - 1.0e-3..=area * 200.0 + 1.0e-3).contains(&volume),
            "{side}: {volume}"
        );
        // World corners at the root, and at the surface of each part.
        let body = &weld.bodies[0];
        assert!(has_point(body, [303.0, 0.0, -2.0]), "{side}");
        assert!(has_point(body, [300.0, 200.0, -2.0]), "{side}");
        let (main, secondary) = match side["shape"].as_str().unwrap() {
            "square" => (303.0, 300.0),
            "bevel" => (315.0, 300.0),
            "v" => (315.0, 288.0),
            // 6 cos 45 + (12 - 1.757 359) = 14.485 281 back.
            "j" => (303.0, 285.514_719),
            _ => (317.485_281, 285.514_719),
        };
        assert!(has_point(body, [main, 0.0, 10.0]), "{side}");
        assert!(has_point(body, [secondary, 0.0, 10.0]), "{side}");
    }
}

/// Plan example W2: a beam flange to a column face, with a fillet on the inner side.
fn flange_weld() -> Value {
    json!({ "elements": [], "operations": [{
        "id": "W2", "kind": "weld", "mainId": "C1", "secondaryId": "B1", "weldType": "groove",
        "path": [[7,-90,200],[7,90,200]], "around": false, "shop": false,
        "groove": { "acrossDir": [1,0,0], "intoDir": [0,0,-1], "jointThicknessMm": 14,
            "penetration": "complete", "rootOpeningMm": 6,
            "arrow": { "shape": "bevel", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 30 },
            "other": { "shape": "fillet", "legMm": 14 } } }] })
}

#[test]
fn a_groove_with_a_fillet_on_the_other_side() {
    // Groove 6 x 14 + 0.5 x 12 x 12 tan 30 = 125.5692 mm2, fillet 0.5 x 14 x 14 = 98, over 180 mm.
    let weld = only_weld(&flange_weld());
    near(weld_volume(&weld), 22_602.459 + 17_640.0, 0.01);
    assert!(weld.bodies.iter().any(|body| {
        has_point(body, [4.0, -90.0, 172.0]) && has_point(body, [18.0, 90.0, 186.0])
    }));
    // Without links the bevelled face cannot be checked.
    assert_eq!(weld.fit, Fit::NotChecked);
    assert_eq!(weld.notes.len(), 1);
    assert_eq!(weld.notes[0].code, "groove-preparation-missing");
}

#[test]
fn sides_are_independent() {
    // The fillet on the arrow side and the groove on the other: the same volumes, mirrored.
    let mut scene = flange_weld();
    let groove = &mut scene["operations"][0]["groove"];
    let (arrow, other) = (groove["arrow"].clone(), groove["other"].clone());
    (groove["arrow"], groove["other"]) = (other, arrow);
    let weld = only_weld(&scene);
    near(weld_volume(&weld), 40_242.459, 0.01);
    assert!(weld.bodies.iter().any(|body| {
        has_point(body, [4.0, -90.0, 214.0]) && has_point(body, [18.0, 90.0, 200.0])
    }));

    // Only the other side, partial: 6 x 12 + 41.5692 = 113.5692 mm2.
    let groove = scene["operations"][0]["groove"].as_object_mut().unwrap();
    groove.remove("arrow");
    groove.insert("penetration".into(), json!("partial"));
    let weld = only_weld(&scene);
    near(weld_volume(&weld), 20_442.459, 0.01);
    assert!(
        weld.bodies[0]
            .positions
            .iter()
            .all(|point| point[2] <= 198.0 + 1.0e-9)
    );
}

#[test]
fn a_fillet_over_a_groove_adds_its_triangle() {
    // Bevel in the secondary part: the main face stays at x = 303, so the fillet stands there.
    // 108 mm2 + 0.5 x 10 x 10.
    let weld = only_weld(&one_sided(
        json!({ "shape": "bevel", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 45,
                "reinforcingFilletMm": 10 }),
        3.0,
    ));
    near(weld_volume(&weld), 158.0 * 200.0, 1.0e-3);
    assert!(
        weld.bodies
            .iter()
            .any(|body| has_point(body, [303.0, 0.0, 20.0]))
    );

    let short = only_weld(&one_sided(
        json!({ "shape": "square", "depthMm": 12, "reinforcingFilletMm": 3 }),
        3.0,
    ));
    assert!(
        short
            .notes
            .iter()
            .any(|note| note.code == "fillet-leg-short" && note.message.contains("arrow side"))
    );
}

#[test]
fn a_fillet_on_the_main_parts_slope_also_crosses_its_setback() {
    // 10 mm at 45 degrees puts the fillet 10 mm back, so it has 3 + 10 = 13 mm to cross.
    for (leg, short) in [(8, true), (13, true), (14, false)] {
        let weld = only_weld(&one_sided(
            json!({ "shape": "bevel", "preparedPart": "main", "depthMm": 10, "angleDeg": 45,
                    "reinforcingFilletMm": leg }),
            3.0,
        ));
        let message = weld
            .notes
            .iter()
            .find(|note| note.code == "fillet-leg-short")
            .map(|note| note.message.as_str());
        assert_eq!(message.is_some(), short, "{leg}: {message:?}");
        assert!(message.is_none_or(|text| text.contains("the main part's 10 mm setback")));
    }
}

#[test]
fn a_fillet_is_short_until_it_reaches_the_secondary_parts_surface() {
    // The leg starts on the main part's surface at -1.5 less its setback; the secondary part's
    // surface starts at 1.5 plus its own. At 45 degrees the setback is the depth.
    let bevel = |part: &str, depth: f64, leg: f64| {
        json!({ "shape": "bevel", "preparedPart": part, "depthMm": depth, "angleDeg": 45,
                "reinforcingFilletMm": leg })
    };
    let v = |leg: f64| json!({ "shape": "v", "depthMm": 10, "angleDeg": 45, "reinforcingFilletMm": leg });
    let cases = [
        (
            bevel("main", 10.0, 13.0),
            bevel("main", 10.0, 13.01),
            "the 13 mm to the secondary part's surface: the root opening of 3 mm and the main part's 10 mm setback",
        ),
        (
            bevel("secondary", 12.0, 15.0),
            bevel("secondary", 12.0, 15.01),
            "the 15 mm to the secondary part's surface: the root opening of 3 mm and the secondary part's 12 mm setback",
        ),
        // The fillet ends at x = 6.5 and the secondary steel starts at 13.5.
        (
            bevel("secondary", 12.0, 8.0),
            bevel("secondary", 12.0, 16.0),
            "the arrow side fillet leg of 8 mm does not reach past the 15 mm",
        ),
        (
            v(23.0),
            v(23.01),
            "the 23 mm to the secondary part's surface: the root opening of 3 mm and the main part's 10 mm setback and the secondary part's 10 mm setback",
        ),
    ];
    let short = |scene: &Value| {
        only_weld(scene)
            .notes
            .into_iter()
            .find(|note| note.code == "fillet-leg-short")
            .map(|note| note.message)
    };
    for (stops, reaches, words) in cases {
        for face in ["arrow", "other"] {
            let on_face = |side: &Value| {
                let mut scene = one_sided(side.clone(), 3.0);
                let groove = scene["operations"][0]["groove"].as_object_mut().unwrap();
                let side = groove.remove("arrow").unwrap();
                groove.insert(face.to_owned(), side);
                scene
            };
            let message = short(&on_face(&stops)).unwrap_or_else(|| panic!("{face} {stops}"));
            assert!(
                message.contains(&words.replace("arrow", face)),
                "{message} | {words}"
            );
            assert_eq!(short(&on_face(&reaches)), None, "{face} {reaches}");
        }
    }

    // The slope on the arrow side is not in the way of a fillet on the other side.
    let mut scene = one_sided(bevel("secondary", 12.0, 0.0), 3.0);
    let groove = &mut scene["operations"][0]["groove"];
    groove["arrow"]
        .as_object_mut()
        .unwrap()
        .remove("reinforcingFilletMm");
    groove["other"] = json!({ "shape": "fillet", "legMm": 4 });
    assert_eq!(short(&scene), None);
}

#[test]
fn a_section_that_encloses_no_clean_face_is_not_blamed_on_the_path() {
    let weld = only_weld(&along_path(
        json!([[0, 0, 0], [100, 0, 0]]),
        json!([0, -1, 0]),
        false,
    ))
    .weld;
    let crossed = [[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]];
    let note = weld::sweep(&weld, &crossed).unwrap_err();
    assert_eq!(note.code, "groove-section-not-solid");
    assert!(note.message.contains("the outline of the weld section"));
}

#[test]
fn a_part_without_volume_is_named_and_the_rest_is_a_solid() {
    let mut scene = one_sided(
        json!({ "shape": "bevel", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 45 }),
        0.0,
    );
    scene["operations"][0]["groove"]["penetration"] = json!("complete");
    let weld = only_weld(&scene);
    near(weld_volume(&weld), 14_400.0, 1.0e-3);
    let named: Vec<_> = weld
        .notes
        .iter()
        .filter(|note| note.code == "groove-zero-volume")
        .map(|note| note.message.as_str())
        .collect();
    assert_eq!(
        named,
        ["the root zone has no volume, because the root opening is 0"]
    );

    let nothing = only_weld(&one_sided(json!({ "shape": "square", "depthMm": 12 }), 0.0));
    assert!(nothing.bodies.is_empty());
    assert_eq!(nothing.notes[0].code, "groove-zero-volume");
}

// ───────────────────────────── paths ─────────────────────────────

/// A square groove 10 deep and 4 wide along `path`.
fn along_path(path: Value, across: Value, around: bool) -> Value {
    json!({ "elements": [], "operations": [{
        "id": "W3", "kind": "weld", "mainId": "A", "secondaryId": "B", "weldType": "groove",
        "path": path, "around": around, "shop": true,
        "groove": { "acrossDir": across, "intoDir": [0,0,-1], "jointThicknessMm": 20,
            "penetration": "partial", "rootOpeningMm": 4,
            "arrow": { "shape": "square", "depthMm": 10 } } }] })
}

#[test]
fn an_all_round_path_is_the_same_open_or_closed() {
    let outward = json!([[0, -1, 0], [1, 0, 0], [0, 1, 0], [-1, 0, 0]]);
    let open = json!([[0, 0, 0], [100, 0, 0], [100, 100, 0], [0, 100, 0]]);
    let mut repeated = open.clone();
    repeated.as_array_mut().unwrap().push(json!([0, 0, 0]));
    let around = only_weld(&along_path(open, outward.clone(), true));
    // A frame between 96 and 104 mm squares: (10 816 - 9 216) x 10.
    near(weld_volume(&around), 16_000.0, 1.0e-3);
    assert!(has_point(&around.bodies[0], [102.0, -2.0, 0.0]));
    assert!(has_point(&around.bodies[0], [2.0, 98.0, -10.0]));
    for flag in [true, false] {
        let closed = only_weld(&along_path(repeated.clone(), outward.clone(), flag));
        assert_eq!(closed.bodies, around.bodies);
        assert_eq!(closed.weld.path, around.weld.path);
        assert!(closed.weld.closed);
    }
}

#[test]
fn an_open_path_is_mitred_at_its_corner() {
    // 4 x 10 mm2 along a 200 mm centre line.
    let weld = only_weld(&along_path(
        json!([[0, 0, 0], [100, 0, 0], [100, 100, 0]]),
        json!([[0, -1, 0], [1, 0, 0]]),
        false,
    ));
    near(weld_volume(&weld), 8_000.0, 1.0e-3);
    assert!(has_point(&weld.bodies[0], [102.0, -2.0, 0.0]));
}

#[test]
fn a_path_too_tight_for_its_section_has_no_solid() {
    // The groove reaches 2 mm to each side of the path, which leaves 3 - 2 x 2 < 0 inside the turn.
    let weld = only_weld(&along_path(
        json!([[0, 0, 0], [100, 0, 0], [100, 3, 0], [0, 3, 0]]),
        json!([[0, -1, 0], [1, 0, 0], [0, 1, 0]]),
        false,
    ));
    assert!(weld.bodies.is_empty());
    assert!(
        weld.notes
            .iter()
            .any(|note| note.code == "groove-path-too-tight")
    );
}

#[test]
fn directions_of_four_decimals_are_made_square() {
    // 1000 mm along (-0.5, 0.866, 0), written to four decimals: 4 x 10 x 1000 mm3.
    let weld = only_weld(&along_path(
        json!([[0, 0, 0], [-500, 866.0254, 0]]),
        json!([0.866, 0.5, 0]),
        false,
    ));
    near(weld_volume(&weld), 40_000.0, 0.01);
}

#[test]
fn bad_paths_and_directions_are_refused() {
    let corner = json!([[0, 0, 0], [100, 0, 0], [100, 100, 0]]);
    let refused = |path: Value, across: Value, around: bool| {
        resolve(&along_path(path, across, around), false).unwrap_err()
    };
    let error = refused(corner.clone(), json!([0, -1, 0]), false);
    assert_eq!(error.path, "operations[0].groove.acrossDir");
    assert_eq!(
        error.message,
        "must be perpendicular to path segment 1 (weld `W3`)"
    );
    let error = refused(corner.clone(), json!([[0, -1, 0]]), false);
    assert!(error.message.contains("each of the 2 path segments"));
    // Turned over at the corner.
    let error = refused(corner, json!([[0, -1, 0], [-1, 0, 0]]), false);
    assert!(
        error.message.contains("must turn with the path"),
        "{}",
        error.message
    );
    let error = refused(
        json!([[0, 0, 0], [0, 0, 0], [100, 0, 0]]),
        json!([0, -1, 0]),
        false,
    );
    assert_eq!(
        error.message,
        "has no length between points 0 and 1 (weld `W3`)"
    );
    let error = refused(json!([[0, 0, 0], [100, 0, 0]]), json!([0, -1, 0]), true);
    assert!(error.message.contains("at least three points"));
}

// ───────────────────────────── fit ─────────────────────────────

#[test]
fn a_path_off_the_middle_of_the_opening_differs() {
    let mut scene = joint();
    scene["operations"][0]["path"] = json!([[300, 0, 10], [300, 200, 10]]);
    let weld = only_weld(&scene);
    assert_eq!(weld.fit, Fit::Differs);
    // Still written.
    near(weld_volume(&weld), 30_000.0, 1.0e-3);
    assert_eq!(weld.notes[0].code, "groove-misfit");
    assert!(
        weld.notes[0]
            .message
            .contains("half the root opening is 1.50 mm"),
        "{}",
        weld.notes[0].message
    );
}

#[test]
fn a_weld_past_the_end_of_its_bevel_differs() {
    let mut scene = joint();
    scene["operations"][0]["path"] = json!([[301.5, 0, 10], [301.5, 230, 10]]);
    let weld = only_weld(&scene);
    assert_eq!(weld.fit, Fit::Differs);
    assert!(weld.notes[0].message.contains("30.00 mm"));
}

/// A V of 30 degrees, 18 deep, between 20 mm plate A (secondary, z -10 to 10) and 25 mm plate B
/// whose mid-plane is at `z`, with a bevel of `depth` and `angle` in B.
pub(crate) fn unequal(z: f64, depth: f64, angle: f64) -> Value {
    json!({
        "elements": [
            { "id": "A", "kind": "plate",
              "frame": { "origin": [1,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "outline": [[0,0],[200,0],[200,200],[0,200]], "thicknessMm": 20,
              "edgePreparations": [front("A-1", 3, 18.0, 30.0)] },
            { "id": "B", "kind": "plate",
              "frame": { "origin": [-201,0,z], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "outline": [[0,0],[200,0],[200,200],[0,200]], "thicknessMm": 25,
              "edgePreparations": [front("B-1", 1, depth, angle)] }
        ],
        "operations": [{
            "id": "W4", "kind": "weld", "mainId": "B", "secondaryId": "A", "weldType": "groove",
            "path": [[0,0,10],[0,200,10]], "around": false, "shop": true,
            "groove": { "acrossDir": [1,0,0], "intoDir": [0,0,-1], "jointThicknessMm": 20,
                "penetration": "complete", "rootOpeningMm": 2,
                "arrow": { "shape": "v", "depthMm": 18, "angleDeg": 30 },
                "preparationIds": ["A-1", "B-1"] }
        }]
    })
}

#[test]
fn different_thicknesses_are_not_a_misfit() {
    // The root line is at z = -8. B's front face is at 10, 15 or 12.5.
    for (z, depth) in [(-2.5, 18.0), (2.5, 23.0), (0.0, 20.5)] {
        let weld = only_weld(&unequal(z, depth, 30.0));
        assert_eq!(weld.fit, Fit::Checked, "z {z}: {:?}", weld.notes);
        assert!(weld.notes.is_empty());
        let weld = only_weld(&unequal(z, depth, 35.0));
        assert_eq!(weld.fit, Fit::Differs, "z {z}");
        assert!(
            weld.notes[0]
                .message
                .contains("`B-1` has an angle of 35 degrees, the weld 30"),
            "{}",
            weld.notes[0].message
        );
    }
}

#[test]
fn a_weld_linked_to_a_left_out_bevel_is_not_checked() {
    let mut scene = joint();
    scene["elements"][0]["holes"] = json!([{ "id": "H", "center": [285, 100], "diameterMm": 10 }]);
    let resolved = resolved(&scene);
    assert_eq!(resolved.plate(0).unwrap().left_out.len(), 1);
    let weld = &resolved.welds[0];
    assert_eq!(weld.fit, Fit::NotChecked);
    assert_eq!(weld.notes[0].code, "groove-preparation-missing");
    assert!(weld.notes[0].message.contains("`PL1-prep-1`"));
}

#[test]
fn a_broken_link_is_an_error_unless_the_view_is_partial() {
    let mut scene = joint();
    scene["elements"][0]["edgePreparations"] = json!([]);
    let error = resolve(&scene, false).unwrap_err();
    assert_eq!(error.path, "operations[0].groove.preparationIds[0]");
    assert_eq!(
        error.message,
        "references unknown edge preparation `PL1-prep-1` (weld `W1`)"
    );
    let resolved = resolve(&scene, true).unwrap();
    assert_eq!(resolved.welds[0].fit, Fit::NotChecked);
}

// ───────────────────────────── refusals ─────────────────────────────

/// Set the value at `pointer`, or take it away when `value` is `None`.
pub(crate) fn change(scene: &mut Value, pointer: &str, value: Option<Value>) {
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    let parent = scene.pointer_mut(parent).unwrap().as_object_mut().unwrap();
    match value {
        Some(value) => parent.insert(key.to_owned(), value),
        None => parent.remove(key),
    };
}

fn refusal(pointer: &str, value: Option<Value>) -> RecordError {
    let mut scene = joint();
    change(&mut scene, pointer, value.clone());
    match resolve(&scene, false) {
        Err(error) => error,
        Ok(_) => panic!("{pointer} = {value:?} was accepted"),
    }
}

#[test]
fn a_malformed_groove_weld_is_refused_by_name() {
    let fillet = json!({ "shape": "fillet", "legMm": 8 });
    let cases = [
        (
            "sizeMm",
            Some(json!(8)),
            "must not be given for a groove weld",
        ),
        ("groove", None, "is required for a groove weld"),
        ("groove/foo", Some(json!(1)), "has an unknown field `foo`"),
        (
            "groove/arrow",
            Some(json!({ "shape": "k", "depthMm": 5 })),
            "must be one of `square`",
        ),
        (
            "groove/arrow/angleDeg",
            Some(json!(90)),
            "above 0 and below 90",
        ),
        (
            "groove/arrow/angleDeg",
            Some(json!(0)),
            "above 0 and below 90",
        ),
        ("groove/arrow/angleDeg", None, "is required"),
        ("groove/arrow/depthMm", None, "is required"),
        (
            "groove/arrow/depthMm",
            Some(json!(15)),
            "goes 21 mm deep in a joint 20 mm thick",
        ),
        (
            "groove/arrow/preparedPart",
            None,
            "must be one of `main`, `secondary`",
        ),
        (
            "groove/arrow/radiusMm",
            Some(json!(5)),
            "must not be given for a straight bevel",
        ),
        (
            "groove/arrow/legMm",
            Some(json!(5)),
            "must not be given for a groove",
        ),
        (
            "groove/arrow/contour",
            Some(json!("round")),
            "must be one of `flush`",
        ),
        (
            "groove/arrow/finish",
            Some(json!("paint")),
            "must be one of `grind`",
        ),
        (
            "groove/arrow/bevelMm",
            Some(json!(1)),
            "has an unknown field `bevelMm`",
        ),
        (
            "groove/arrow",
            Some(json!({ "shape": "square", "depthMm": 5, "angleDeg": 30 })),
            "must not be given for a square groove",
        ),
        (
            "groove/arrow",
            Some(json!({ "shape": "v", "depthMm": 5, "angleDeg": 30, "preparedPart": "main" })),
            "must not be given for shape `v`",
        ),
        (
            "groove/arrow",
            Some(json!({ "shape": "u", "depthMm": 5, "angleDeg": 30 })),
            "radiusMm",
        ),
        (
            "groove/arrow",
            // 30 x (1 - sin 10) = 24.791.
            Some(json!({ "shape": "u", "depthMm": 12, "angleDeg": 10, "radiusMm": 30 })),
            "must be at least 24.791 mm",
        ),
        (
            "groove/other",
            Some(json!({ "shape": "fillet", "legMm": 8, "depthMm": 5 })),
            "must not be given for a fillet side",
        ),
        (
            "groove/intoDir",
            Some(json!([0.6, 0, -0.8])),
            "perpendicular to `acrossDir`",
        ),
        (
            "groove/intoDir",
            Some(json!([0, 0, 0])),
            "must be one nonzero direction",
        ),
        (
            "groove/jointThicknessMm",
            Some(json!(0)),
            "must be a positive number",
        ),
        (
            "groove/penetration",
            Some(json!("full")),
            "must be one of `complete`, `partial`",
        ),
        (
            "groove/rootOpeningMm",
            None,
            "is required; use 0 for a tight joint",
        ),
        (
            "groove/rootOpeningMm",
            Some(json!(-1)),
            "must be zero or a positive number",
        ),
        (
            "groove/backing",
            Some(json!({ "elementId": "NO" })),
            "references unknown element `NO`",
        ),
        (
            "groove/backing",
            Some(json!({ "removed": false })),
            "is required for backing that is not removed",
        ),
        (
            "groove/preparationIds",
            Some(json!(["NO"])),
            "references unknown edge preparation `NO`",
        ),
        (
            "groove/preparationIds",
            Some(json!(["PL1-prep-1", "PL1-prep-1"])),
            "twice",
        ),
        (
            "groove/tail",
            Some(json!("x".repeat(256))),
            "at most 255 bytes",
        ),
        (
            "groove/intermittent",
            Some(json!("yes")),
            "must be true, false or an object",
        ),
        (
            "mainId",
            Some(json!("PL1")),
            "must not be the main part itself",
        ),
    ];
    for (field, value, expected) in cases {
        let error = refusal(&format!("/operations/0/{field}"), value.clone());
        let whole = format!("{} {}", error.path, error.message);
        assert!(whole.contains(expected), "{field} = {value:?}: {whole}");
        assert!(whole.contains("(weld `W1`)"), "{whole}");
        assert!(error.path.starts_with("operations[0]"), "{whole}");
    }

    let mut scene = joint();
    change(&mut scene, "/operations/0/groove/arrow", None);
    change(&mut scene, "/operations/0/groove/other", None);
    let error = resolve(&scene, false).unwrap_err();
    assert_eq!(
        error.message,
        "must have a groove on the `arrow` or the `other` side (weld `W1`)"
    );
    change(
        &mut scene,
        "/operations/0/groove/arrow",
        Some(fillet.clone()),
    );
    change(&mut scene, "/operations/0/groove/other", Some(fillet));
    assert_eq!(resolve(&scene, false).unwrap_err(), error);
}

#[test]
fn a_malformed_edge_preparation_is_refused_by_name() {
    let cases = [
        ("edge", Some(json!(4)), "a whole number from 0 to 3"),
        ("edge", Some(json!(1.5)), "a whole number from 0 to 3"),
        (
            "front/depthMm",
            Some(json!(25)),
            "goes 31 mm deep in a plate 20 mm thick",
        ),
        ("front/angleDeg", Some(json!(0)), "above 0 and below 90"),
        (
            "front/form",
            Some(json!("round")),
            "must be one of `bevel`, `j`",
        ),
        ("front/form", Some(json!("j")), "radiusMm"),
        (
            "front/radiusMm",
            Some(json!(3)),
            "must not be given for a straight bevel",
        ),
        (
            "front/note",
            Some(json!("x")),
            "has an unknown field `note`",
        ),
        ("rootFaceMm", Some(json!(3)), "must be 2.000 mm"),
        ("landMm", Some(json!(3)), "has an unknown field `landMm`"),
    ];
    for (field, value, expected) in cases {
        let error = refusal(
            &format!("/elements/0/edgePreparations/0/{field}"),
            value.clone(),
        );
        let whole = format!("{} {}", error.path, error.message);
        assert!(whole.contains(expected), "{field} = {value:?}: {whole}");
        assert!(whole.contains("(edge preparation `PL1-prep-1`)"), "{whole}");
        assert!(
            error.path.starts_with("elements[0].edgePreparations[0]"),
            "{whole}"
        );
    }

    let list = "/elements/0/edgePreparations";
    let error = refusal(list, Some(json!({})));
    assert_eq!(error.path, "elements[0].edgePreparations");
    assert_eq!(error.message, "must be an array");
    let error = refusal(list, Some(json!([{ "id": "A", "edge": 1 }])));
    assert!(error.message.contains("must have a `front` or a `back`"));
    let error = refusal(
        list,
        Some(json!([front("A", 1, 5.0, 45.0), front("B", 1, 5.0, 45.0)])),
    );
    assert_eq!(error.path, "elements[0].edgePreparations[1].edge");
    assert_eq!(
        error.message,
        "already has a preparation on edge 1 (edge preparation `B`)"
    );
}

#[test]
fn removed_backing_needs_no_element_and_intermittent_is_kept_for_the_receipt() {
    let mut scene = joint();
    change(
        &mut scene,
        "/operations/0/groove/backing",
        Some(json!({ "removed": true })),
    );
    let intermittent = json!({ "lengthMm": 50, "pitchMm": 150 });
    change(
        &mut scene,
        "/operations/0/groove/intermittent",
        Some(intermittent.clone()),
    );
    let weld = only_weld(&scene).weld;
    assert_eq!(
        weld.backing,
        Some(Backing {
            element_id: None,
            removed: true
        })
    );
    assert_eq!(weld.intermittent, Some(intermittent));
    assert_eq!(
        weld.surfaces_not_carried("why"),
        [
            json!({ "field": "arrow.contour", "value": "flush", "reason": "why" }),
            json!({ "field": "arrow.finish", "value": "grind", "reason": "why" }),
        ]
    );
}

/// The cases the Tekla reader's tests run too (`cli-tekla/Tests/EdgePreparationSharedCaseTests.cs`).
#[test]
fn every_shared_case_is_read_as_it_states() {
    let shared: Value = serde_json::from_str(include_str!("../edge_prep.cases.json")).unwrap();
    let cases = shared["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let mut scene = shared["scenes"][case["scene"].as_str().unwrap()].clone();
        for (pointer, value) in case["set"].as_object().unwrap() {
            change(&mut scene, pointer, Some(value.clone()));
        }
        let read = resolve(&scene, false);
        if let Some(field) = case["refused"].as_str() {
            let Err(error) = read else {
                panic!("{name}: accepted");
            };
            // Without the record's own name, which could hold the text looked for.
            let within = ["elements[0].edgePreparations[0]", "operations[0]"]
                .iter()
                .find_map(|record| error.path.strip_prefix(record))
                .unwrap_or_else(|| panic!("{name}: {}", error.path));
            let rule = error
                .message
                .rsplit_once(" (")
                .map_or(error.message.as_str(), |(rule, _)| rule);
            assert!(
                within.contains(field) || rule.contains(field),
                "{name}: {within} {rule}"
            );
            continue;
        }
        let resolved = read.unwrap_or_else(|error| panic!("{name}: {error}"));
        if let Some(expected) = case.get("leftOut") {
            let mut left_out: Vec<&str> = resolved
                .plates
                .iter()
                .flat_map(|plate| &plate.body.left_out)
                .map(|left| left.id.as_str())
                .collect();
            left_out.sort_unstable();
            assert_eq!(&json!(left_out), expected, "{name}");
        }
        if let Some(expected) = case.get("fit") {
            assert_eq!(resolved.welds[0].fit.name(), expected, "{name}");
        }
        if let Some(expected) = case.get("warnings") {
            let mut codes: Vec<&str> = resolved.welds[0]
                .notes
                .iter()
                .map(|note| note.code)
                .collect();
            codes.sort_unstable();
            assert_eq!(&json!(codes), expected, "{name}");
        }
    }
}

#[test]
fn a_scene_without_the_new_fields_resolves_to_nothing() {
    let scene = json!({
        "elements": [{ "id": "P", "kind": "plate" }, { "id": "M", "kind": "member" }],
        "operations": [{ "id": "F", "kind": "weld", "weldType": "fillet", "sizeMm": 6 }]
    });
    assert!(resolved(&scene).is_empty());
}
