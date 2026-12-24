//! `viewer-3d` for bevelled plate edges and groove welds: the triangles embedded in the page are read
//! back and compared with corners and volumes worked out by hand, and a record is refused in the same
//! words as by `ifc.write`.

use serde_json::{Value, json};

use super::viewer_3d_render;
use crate::render::edge_prep::Mesh;
use crate::render::edge_prep::tests::{
    PLACED_CORNERS, change, crowded, has_point, joint, near, one_sided, placed, unequal, volume,
    wide_baseline, wide_baseline_scene,
};
use crate::render::geom::Vec3;
use crate::render::ifc::ifc_write;

fn render(scene: &Value) -> Value {
    viewer_3d_render(&json!({ "scene": scene }), true).unwrap()
}

fn render_partial(scene: &Value) -> Value {
    viewer_3d_render(&json!({ "scene": scene, "partial": true }), true).unwrap()
}

/// The scene JSON the page draws from.
fn payload(out: &Value) -> &str {
    let html = out["html"].as_str().unwrap();
    let start = html.find("const SCENE = ").expect("scene payload") + "const SCENE = ".len();
    let end = html[start..].find(";\nconst el=").expect("payload end");
    &html[start..start + end]
}

fn embedded(out: &Value) -> Value {
    serde_json::from_str(payload(out)).unwrap()
}

fn vector(value: &Value) -> Vec3 {
    [0, 1, 2].map(|axis| value[axis].as_f64().unwrap())
}

/// Triangles as the page places them: along `axes` from `origin`.
fn page_mesh(mesh: &Value, axes: [Vec3; 3], origin: Vec3) -> Mesh {
    let positions: Vec<f64> = mesh["positions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|number| number.as_f64().unwrap())
        .collect();
    let indices: Vec<usize> = mesh["indices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|index| index.as_u64().unwrap() as usize)
        .collect();
    let [x, y, z] = axes;
    Mesh {
        positions: positions
            .chunks(3)
            .map(|p| [0, 1, 2].map(|i| origin[i] + p[0] * x[i] + p[1] * y[i] + p[2] * z[i]))
            .collect(),
        triangles: indices
            .chunks(3)
            .map(|triangle| triangle.try_into().unwrap())
            .collect(),
    }
}

fn plate_mesh(plate: &Value) -> Mesh {
    let frame = &plate["frame"];
    let axes = ["uDir", "vDir", "normal"].map(|field| vector(&frame[field]));
    page_mesh(&plate["_edgePrepMesh"], axes, vector(&frame["origin"]))
}

fn weld_mesh(weld: &Value) -> Mesh {
    let mesh = &weld["_weldMesh"];
    let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    page_mesh(mesh, axes, vector(&mesh["origin"]))
}

fn row<'a>(out: &'a Value, list: &str, id: &str) -> &'a Value {
    out[list]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no {list} row for {id}: {}", out[list]))
}

/// `joint()` with square edges and a fillet weld: a scene as it could be written before.
fn plain() -> Value {
    let mut scene = joint();
    change(&mut scene, "/elements/0/edgePreparations", None);
    change(&mut scene, "/operations/0/groove", None);
    change(&mut scene, "/operations/0/weldType", Some(json!("fillet")));
    change(&mut scene, "/operations/0/sizeMm", Some(json!(6)));
    scene["meta"]["name"] = json!("a < b");
    scene
}

#[test]
fn a_scene_without_the_new_fields_is_embedded_as_given() {
    let scene = plain();
    let out = render(&scene);
    let given = serde_json::to_string(&scene)
        .unwrap()
        .replace('<', "\\u003C");
    assert_eq!(payload(&out), given);
    assert_eq!(render_partial(&scene)["html"], out["html"]);
    assert!(out["warnings"].as_array().unwrap().is_empty());
    let weld = row(&out, "emitted", "W1");
    assert!(weld.get("fit").is_none() && weld.get("notCarried").is_none());
    assert_ne!(weld["renderedKind"], "weld-solid");

    // An empty list adds nothing to the receipt either.
    let mut empty = scene;
    empty["elements"][0]["edgePreparations"] = json!([]);
    assert_eq!(render(&empty)["emitted"], out["emitted"]);
}

/// `ifc_groove_baseline_wide.viewer-*.json` hold what the released 0.193.0 embedded and reported for
/// `ifc_groove_baseline_wide.scene.json`. The page around the scene may change, so the receipt is
/// compared without the page and its size.
#[test]
fn an_older_connection_is_embedded_and_reported_as_by_0_193_0() {
    let mut out = render(&wide_baseline_scene());
    assert_eq!(payload(&out), wide_baseline("viewer-data.json").trim_end());
    let receipt = out.as_object_mut().unwrap();
    receipt.remove("html");
    receipt.remove("bytes");
    // Both receipts are read from text, so that a number is rounded alike in both.
    let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    assert_eq!(
        read(&out.to_string()),
        read(&wide_baseline("viewer-receipt.json"))
    );
}

/// Everything the wide scene is there for is really drawn, so that its baseline covers it. The viewer
/// draws no cut and says so.
#[test]
fn the_older_connection_leaves_out_only_the_cut() {
    let out = render(&wide_baseline_scene());
    assert_eq!(out["failed"], json!([]));
    assert_eq!(out["unsupported"].as_array().unwrap().len(), 1);
    row(&out, "unsupported", "CUT-1");
    for id in ["ROLLED-1", "PL-1", "BA-1", "WELD-1", "GRID-1"] {
        row(&out, "emitted", id);
    }
}

#[test]
fn bevels_and_weld_of_a_turned_joint_are_where_the_scene_puts_them() {
    let out = render(&placed(joint()));
    let scene = embedded(&out);
    let plate = plate_mesh(&scene["elements"][0]);
    let weld = weld_mesh(&scene["operations"][0]);
    near(volume(&plate), 1_182_000.0, 1.0e-2);
    near(volume(&weld), 30_000.0, 1.0e-2);
    for corner in PLACED_CORNERS {
        assert!(has_point(&plate, corner), "{corner:?}");
        assert!(has_point(&weld, corner), "{corner:?}");
    }
    // Only the bevelled plate gets triangles.
    assert!(scene["elements"][1].get("_edgePrepMesh").is_none());
}

#[test]
fn a_y_up_joint_is_placed_in_its_own_axes() {
    // `joint()` with its z as y and its y as -z: (288, 0, 10) is at (288, 10, 0) and
    // (300, 200, -4) at (300, -4, -200). The page's `conv` turns z-up scenes only.
    let mut scene = joint();
    scene["meta"]["up"] = json!("y");
    let origins = [[0, 0, 0], [303, 0, 0], [290, -13, 0]];
    for (element, origin) in scene["elements"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(origins)
    {
        element["frame"] = json!({ "origin": origin, "uDir": [1, 0, 0], "vDir": [0, 0, -1],
                                   "normal": [0, 1, 0] });
    }
    let weld = &mut scene["operations"][0];
    weld["path"] = json!([[301.5, 10, 0], [301.5, 10, -200]]);
    weld["groove"]["intoDir"] = json!([0, -1, 0]);

    let out = render(&scene);
    assert_eq!(row(&out, "emitted", "W1")["fit"], "checked");
    let drawn = embedded(&out);
    assert_eq!(drawn["meta"]["up"], "y");
    let plate = plate_mesh(&drawn["elements"][0]);
    let weld = weld_mesh(&drawn["operations"][0]);
    near(volume(&plate), 1_182_000.0, 1.0e-2);
    near(volume(&weld), 30_000.0, 1.0e-2);
    for corner in [[288.0, 10.0, 0.0], [300.0, -4.0, -200.0]] {
        assert!(has_point(&plate, corner), "{corner:?}");
        assert!(has_point(&weld, corner), "{corner:?}");
    }
}

#[test]
fn an_enormous_radius_is_drawn_without_an_enormous_page() {
    let face = json!({ "form": "j", "depthMm": 16, "angleDeg": 89.99999, "radiusMm": 1.0e15 });
    let side = json!({ "shape": "j", "preparedPart": "secondary", "depthMm": 16,
                       "angleDeg": 89.99999, "radiusMm": 1.0e15 });
    let mut scene = one_sided(side, 3.0);
    scene["elements"][0]["edgePreparations"] = json!([{ "id": "A", "edge": 1, "front": face }]);
    let out = render(&scene);
    assert_eq!(
        row(&out, "unsupported", "A")["code"],
        "edge-preparation-not-possible"
    );
    assert!(payload(&out).len() < 50_000, "{}", payload(&out).len());
    assert!(volume(&weld_mesh(&embedded(&out)["operations"][0])) > 0.0);
}

#[test]
fn a_hole_that_touches_an_edge_or_a_bevel_never_stops_the_page() {
    // 10 mm from edge 0, which is square; and 10 mm from u = 288, where the front bevel starts.
    for (centre, bevelled) in [([100, 10], true), ([278, 100], false)] {
        let mut scene = joint();
        scene["elements"][0]["holes"] = json!([{ "id": "H", "center": centre, "diameterMm": 20 }]);
        let out = render(&scene);
        for id in ["PL1", "PL2", "BB1", "W1"] {
            row(&out, "emitted", id);
        }
        let drawn = embedded(&out);
        assert!(drawn["operations"][0].get("_weldMesh").is_some());
        let mesh = drawn["elements"][0].get("_edgePrepMesh");
        assert_eq!(mesh.is_some(), bevelled, "{centre:?}");
        if bevelled {
            assert!(volume(&plate_mesh(&drawn["elements"][0])) > 0.0);
            row(&out, "emitted", "PL1-prep-1");
        } else {
            assert_eq!(
                row(&out, "unsupported", "PL1-prep-1")["code"],
                "edge-preparation-not-possible"
            );
        }
    }
}

#[test]
fn the_receipt_names_the_bevel_the_fit_and_what_is_not_shown() {
    let out = render(&joint());
    let preparation = row(&out, "emitted", "PL1-prep-1");
    assert_eq!(preparation["kind"], "edge-preparation");
    assert_eq!(preparation["parentId"], "PL1");
    assert_eq!(preparation["renderedKind"], "bevelled-edge");
    let weld = row(&out, "emitted", "W1");
    assert_eq!(weld["renderedKind"], "weld-solid");
    assert_eq!(weld["fit"], "checked");
    let missing: Vec<&Value> = weld["notCarried"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["field"])
        .collect();
    assert_eq!(
        missing,
        ["arrow.contour", "arrow.finish", "backing.elementId", "tail"]
    );
    assert!(out["warnings"].as_array().unwrap().is_empty());
    assert!(out["unsupported"].as_array().unwrap().is_empty());
}

#[test]
fn the_page_draws_and_measures_the_triangles() {
    let out = render(&joint());
    let html = out["html"].as_str().unwrap();
    for code in [
        "function triangleMesh(m,axes,origin,up,mat)",
        "if(e._edgePrepMesh){ const f=e.frame; return triangleMesh(",
        "if(solid)return triangleMesh(solid,",
        // Fit and maxDim take in the weld's solid, not only its line.
        "const W=op&&op._weldMesh; if(W)for(",
    ] {
        assert!(html.contains(code), "{code}");
    }
}

#[test]
fn authored_triangles_are_never_drawn() {
    let fake = json!({ "positions": [0,0,0, 1,0,0, 0,1,0], "indices": [0,1,2], "origin": [0,0,0] });
    let mut scene = plain();
    scene["elements"][0]["_edgePrepMesh"] = fake.clone();
    scene["operations"][0]["_weldMesh"] = fake;
    let out = render(&scene);
    assert_eq!(embedded(&out), plain());
}

#[test]
fn an_impossible_bevel_is_reported_and_the_rest_is_drawn() {
    let out = render(&crowded());
    assert_eq!(row(&out, "emitted", "good")["parentId"], "PL1");
    assert_eq!(out["unsupported"].as_array().unwrap().len(), 3);
    for (id, plate, cause) in [
        ("hole", "PL1", "hole `H1` reaches the steel it removes"),
        ("bolt", "PL1", "hole `HE1` reaches the steel it removes"),
        ("edge", "PL9", "edge 1 would be used up"),
    ] {
        let row = row(&out, "unsupported", id);
        assert_eq!(row["code"], "edge-preparation-not-possible");
        assert_eq!(row["parentId"], plate);
        let message = row["message"].as_str().unwrap();
        assert!(message.contains(cause), "{message}");
        assert!(message.contains(&format!("`{id}`")), "{message}");
    }
    let scene = embedded(&out);
    let plate = plate_mesh(&scene["elements"][0]);
    assert!(volume(&plate) > 0.0);
    assert!(has_point(&plate, [288.0, 0.0, 10.0]));
    // A plate whose only bevel is left out is drawn as any square plate.
    assert!(scene["elements"][1].get("_edgePrepMesh").is_none());
}

#[test]
fn plates_of_different_thickness_are_joined_without_a_misfit() {
    let mut scene = unequal(0.0, 20.5, 30.0);
    scene["meta"] = json!({ "name": "Unequal", "units": "mm" });
    let out = render(&scene);
    assert_eq!(row(&out, "emitted", "W4")["fit"], "checked");
    assert!(out["warnings"].as_array().unwrap().is_empty());
    // 2 x 20 + 18 x 18 tan 30 = 227.0615 mm2 over 200 mm.
    let weld = weld_mesh(&embedded(&out)["operations"][0]);
    near(volume(&weld), 45_412.297, 0.01);
}

#[test]
fn each_side_of_a_weld_is_drawn_on_its_own() {
    let bevel =
        json!({ "shape": "bevel", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 45 });
    let mut scene = one_sided(bevel.clone(), 3.0);
    let arrow = weld_mesh(&embedded(&render(&scene))["operations"][0]);
    near(volume(&arrow), 21_600.0, 1.0e-3);
    assert!(has_point(&arrow, [288.0, 0.0, 10.0]));

    change(&mut scene, "/operations/0/groove/arrow", None);
    change(&mut scene, "/operations/0/groove/other", Some(bevel));
    let other = weld_mesh(&embedded(&render(&scene))["operations"][0]);
    near(volume(&other), 21_600.0, 1.0e-3);
    assert!(has_point(&other, [288.0, 0.0, -10.0]));
}

#[test]
fn removed_backing_and_an_intermittent_weld_are_told() {
    let mut scene = joint();
    let backing = "/operations/0/groove/backing";
    change(&mut scene, backing, Some(json!({ "removed": true })));
    change(
        &mut scene,
        "/operations/0/groove/intermittent",
        Some(json!(true)),
    );
    let out = render(&scene);
    let missing = row(&out, "emitted", "W1")["notCarried"].as_array().unwrap();
    for (field, reason) in [
        (
            "backing.removed",
            "the viewer does not show that the backing is removed",
        ),
        ("intermittent", "the weld is drawn as continuous"),
    ] {
        assert!(
            missing.contains(&json!({ "field": field, "value": true, "reason": reason })),
            "{field}: {missing:?}"
        );
    }
}

/// The reason after the sink's own prefix.
fn reason(error: impl std::fmt::Display, prefix: &str) -> String {
    let text = error.to_string();
    let (_, reason) = text
        .split_once(prefix)
        .unwrap_or_else(|| panic!("no {prefix:?} in {text}"));
    reason.to_owned()
}

#[test]
fn both_sinks_refuse_a_malformed_record_in_the_same_words() {
    let groove = "/operations/0/groove";
    let preparation = "/elements/0/edgePreparations/0";
    let cases = [
        (
            "/operations/0/sizeMm".to_owned(),
            json!(8),
            "must not be given for a groove weld (weld `W1`)",
        ),
        (
            format!("{groove}/foo"),
            json!(1),
            "has an unknown field `foo`",
        ),
        (
            format!("{groove}/backing"),
            json!({ "removed": false }),
            "is required for backing that is not removed (weld `W1`)",
        ),
        (
            format!("{groove}/preparationIds"),
            json!(["NO"]),
            "references unknown edge preparation `NO` (weld `W1`)",
        ),
        (
            format!("{groove}/arrow/angleDeg"),
            json!(90),
            "above 0 and below 90",
        ),
        (
            format!("{preparation}/edge"),
            json!(4),
            "a whole number from 0 to 3",
        ),
        (
            format!("{preparation}/front/depthMm"),
            json!(25),
            "goes 31 mm deep in a plate 20 mm thick",
        ),
        (
            format!("{preparation}/landMm"),
            json!(3),
            "has an unknown field `landMm`",
        ),
    ];
    for (pointer, value, expected) in cases {
        let mut scene = joint();
        change(&mut scene, &pointer, Some(value));
        let args = json!({ "scene": scene });
        let viewer = reason(
            viewer_3d_render(&args, true).unwrap_err(),
            "viewer-3d render: `",
        );
        let ifc = reason(ifc_write(&args, true).unwrap_err(), "ifc write: `scene.");
        assert_eq!(viewer, ifc, "{pointer}");
        assert!(viewer.contains(expected), "{pointer}: {viewer}");
    }
}

#[test]
fn an_id_used_twice_is_refused_by_both_sinks() {
    let mut scene = joint();
    change(
        &mut scene,
        "/elements/0/edgePreparations/0/id",
        Some(json!("PL2")),
    );
    let args = json!({ "scene": scene });
    let viewer = viewer_3d_render(&args, true).unwrap_err().to_string();
    assert!(
        viewer.contains("`elements[1].id` must be globally unique"),
        "{viewer}"
    );
    let ifc = ifc_write(&args, true).unwrap_err().to_string();
    assert!(ifc.contains("duplicate scene record id `PL2`"), "{ifc}");
}

#[test]
fn a_groove_on_a_fillet_and_another_weld_type_are_refused_by_both_sinks() {
    let mut fillet = plain();
    change(&mut fillet, "/operations/0/groove", Some(json!({})));
    let mut other = plain();
    change(&mut other, "/operations/0/weldType", Some(json!("plug")));
    for (scene, expected) in [
        (fillet, "is only for a groove weld"),
        (other, "must be `fillet` or `groove`"),
    ] {
        let args = json!({ "scene": scene });
        for error in [
            viewer_3d_render(&args, true).unwrap_err(),
            ifc_write(&args, true).unwrap_err(),
        ] {
            assert!(error.to_string().contains(expected), "{error}");
        }
    }
}

#[test]
fn partial_mode_leaves_out_only_the_bevel_that_cannot_be_read() {
    for (field, value, code) in [
        ("edge", json!(9), "invalid-edge-preparation"),
        ("id", json!("PL1"), "duplicate-id"),
    ] {
        let mut scene = joint();
        change(
            &mut scene,
            &format!("/elements/0/edgePreparations/0/{field}"),
            Some(value),
        );
        let args = json!({ "scene": scene });
        assert!(viewer_3d_render(&args, true).is_err());

        let out = render_partial(&scene);
        let failed = out["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0]["code"], code);
        assert_eq!(failed[0]["kind"], "edge-preparation");
        assert_eq!(failed[0]["parentId"], "PL1");
        assert_eq!(failed[0]["path"], "elements[0].edgePreparations[0]");

        for id in ["PL1", "PL2", "BB1", "W1"] {
            row(&out, "emitted", id);
        }
        assert_eq!(row(&out, "emitted", "W1")["fit"], "not-checked");
        assert_eq!(
            row(&out, "warnings", "W1")["code"],
            "groove-preparation-missing"
        );
        let drawn = embedded(&out);
        assert!(drawn["elements"][0].get("_edgePrepMesh").is_none());
        near(
            volume(&weld_mesh(&drawn["operations"][0])),
            30_000.0,
            1.0e-3,
        );
    }
}
