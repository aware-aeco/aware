//! `ifc.write` for bevelled plate edges and groove welds. The written STEP is read back: each solid
//! is put in the world through its own placement and compared with corners and volumes worked out by
//! hand.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::extrusion_tests::{Entity, index, numbers, reference, references, string};
use super::tests::connection_scene;
use super::{BuildResult, ifc_write, try_build_ifc, validate_scene};
use crate::render::edge_prep::Mesh;
use crate::render::edge_prep::tests::{
    PLACED_CORNERS, change, crowded, has_point, joint, near, one_sided, placed, unequal, volume,
    wide_baseline, wide_baseline_scene,
};
use crate::render::geom::{Vec3, cross3};

type Entities = BTreeMap<i64, Entity>;

fn build(scene: &Value) -> BuildResult {
    validate_scene(scene).unwrap();
    try_build_ifc(scene).unwrap()
}

fn vector(entities: &Entities, id: &str) -> Vec3 {
    numbers(&entities[&reference(id)].args[0])
        .try_into()
        .unwrap()
}

/// Every number in a list of points or triangles, three at a time.
fn triples(arg: &str) -> Vec<[f64; 3]> {
    let numbers: Vec<f64> = arg
        .split(['(', ')', ','])
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap())
        .collect();
    numbers
        .chunks(3)
        .map(|three| three.try_into().unwrap())
        .collect()
}

/// The product of one entity type with this `Name`.
fn product(entities: &Entities, entity: &str, name: &str) -> i64 {
    entities
        .iter()
        .find(|(_, e)| e.name == entity && string(&e.args[2]).as_deref() == Some(name))
        .map(|(id, _)| *id)
        .unwrap_or_else(|| panic!("no {entity} named {name}"))
}

/// The items of one representation of a product.
fn items(entities: &Entities, product: i64, identifier: &str) -> Vec<i64> {
    let shape = &entities[&reference(&entities[&product].args[6])];
    references(&shape.args[2])
        .iter()
        .map(|id| &entities[id])
        .filter(|representation| string(&representation.args[1]).as_deref() == Some(identifier))
        .flat_map(|representation| references(&representation.args[3]))
        .collect()
}

/// A point of a product's own axes, in the world.
fn to_world(entities: &Entities, product: i64) -> impl Fn(Vec3) -> Vec3 {
    let placement = &entities[&reference(&entities[&product].args[5])];
    let axes = &entities[&reference(&placement.args[1])];
    let origin = vector(entities, &axes.args[0]);
    let z = vector(entities, &axes.args[1]);
    let x = vector(entities, &axes.args[2]);
    let y = cross3(z, x);
    move |p| [0, 1, 2].map(|i| origin[i] + p[0] * x[i] + p[1] * y[i] + p[2] * z[i])
}

/// The product's closed triangulated solids, in the world.
fn solids(entities: &Entities, product: i64) -> Vec<Mesh> {
    let world = to_world(entities, product);
    items(entities, product, "Body")
        .iter()
        .map(|id| {
            let set = &entities[id];
            assert_eq!(set.name, "IFCTRIANGULATEDFACESET");
            assert_eq!(set.args[2], ".T.", "the solid is closed");
            let points = &entities[&reference(&set.args[0])];
            Mesh {
                positions: triples(&points.args[0]).into_iter().map(&world).collect(),
                triangles: triples(&set.args[3])
                    .into_iter()
                    .map(|triangle| triangle.map(|index| index as usize - 1))
                    .collect(),
            }
        })
        .collect()
}

/// Property name -> value text of one of the product's property sets.
fn properties(entities: &Entities, product: i64, name: &str) -> BTreeMap<String, String> {
    let set = entities
        .values()
        .filter(|e| e.name == "IFCRELDEFINESBYPROPERTIES")
        .filter(|e| references(&e.args[4]).contains(&product))
        .map(|e| &entities[&reference(&e.args[5])])
        .find(|set| string(&set.args[2]).as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no {name}"));
    references(&set.args[4])
        .iter()
        .map(|id| &entities[id])
        .map(|property| (string(&property.args[0]).unwrap(), property.args[2].clone()))
        .collect()
}

fn row<'a>(rows: &'a [Value], id: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no row for {id}"))
}

/// `ifc_groove_baseline.ifc` is what the released 0.193.0 wrote for `ifc_groove_baseline.scene.json`.
#[test]
fn an_older_scene_is_written_byte_for_byte_as_0_193_0_wrote_it() {
    let scene: Value =
        serde_json::from_str(include_str!("ifc_groove_baseline.scene.json")).unwrap();
    assert_eq!(build(&scene).doc, include_str!("ifc_groove_baseline.ifc"));
}

/// The same for a scene with bolts, a cut, a grid, a rolled member, a hole and a fillet weld, together
/// with the receipt.
#[test]
fn an_older_connection_is_written_and_reported_as_by_0_193_0() {
    let args = json!({ "scene": wide_baseline_scene() });
    assert_eq!(build(&args["scene"]).doc, wide_baseline("ifc"));
    // Both receipts are read from text, so that a number is rounded alike in both.
    let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    let receipt = ifc_write(&args, true).unwrap().to_string();
    assert_eq!(read(&receipt), read(&wide_baseline("ifc-receipt.json")));
}

/// Everything the wide scene is there for is really written, so that its baseline covers it.
#[test]
fn the_older_connection_leaves_nothing_out() {
    let built = build(&wide_baseline_scene());
    assert!(built.failed.is_empty(), "{:?}", built.failed);
    assert!(built.unsupported.is_empty(), "{:?}", built.unsupported);
    for id in ["ROLLED-1", "PL-1", "BA-1", "WELD-1", "CUT-1", "GRID-1"] {
        row(&built.emitted, id);
    }
}

#[test]
fn an_id_too_long_for_a_label_is_cut_in_names_and_kept_in_values() {
    // A bevel's name adds " front" to its id and a weld's puts "Groove weld " before it, so these
    // pass 255 bytes from an id of 250 and of 244. A property holds 255 as an identifier, 256 as text.
    for (length, kind) in [
        (250, "IFCIDENTIFIER"),
        (255, "IFCIDENTIFIER"),
        (256, "IFCTEXT"),
    ] {
        let long = |last: &str| format!("{}{last}", "x".repeat(length - 1));
        let mut scene = joint();
        change(
            &mut scene,
            "/elements/0/edgePreparations/0/id",
            Some(json!(long("p"))),
        );
        change(
            &mut scene,
            "/operations/0/groove/preparationIds",
            Some(json!([long("p")])),
        );
        change(&mut scene, "/operations/0/id", Some(json!(long("w"))));
        let mut second = scene["operations"][0].clone();
        second["id"] = json!(long("v"));
        scene["operations"].as_array_mut().unwrap().push(second);
        let entities = index(&build(&scene).doc);

        let named = |entity: &str| -> Vec<(i64, String)> {
            entities
                .iter()
                .filter(|(_, e)| e.name == entity)
                .map(|(id, e)| (*id, string(&e.args[2]).unwrap()))
                .collect()
        };
        let welds = named("IFCFASTENER");
        let bevels = named("IFCVOIDINGFEATURE");
        assert_eq!((welds.len(), bevels.len()), (2, 2), "{length}");
        for (_, name) in welds.iter().chain(&bevels) {
            assert!(name.len() <= 255, "{length}: {}", name.len());
        }
        // The ids differ only in their last letter, which is cut off.
        assert_ne!(welds[0].1, welds[1].1, "{length}");
        assert_ne!(bevels[0].1, bevels[1].1, "{length}");
        assert!(bevels.iter().any(|(_, name)| name.ends_with(" front")));

        for (id, last) in [(welds[0].0, "w"), (welds[1].0, "v")] {
            let own = properties(&entities, id, "Pset_AWARE_Weld");
            assert_eq!(own["weldId"], format!("{kind}('{}')", long(last)));
            assert_eq!(own["preparationIds"], format!("({kind}('{}'))", long("p")));
        }
    }
}

#[test]
fn an_enormous_radius_is_written_without_an_enormous_file() {
    let face = json!({ "form": "j", "depthMm": 16, "angleDeg": 89.99999, "radiusMm": 1.0e15 });
    let side = json!({ "shape": "j", "preparedPart": "secondary", "depthMm": 16,
                       "angleDeg": 89.99999, "radiusMm": 1.0e15 });
    let mut scene = one_sided(side, 3.0);
    scene["elements"][0]["edgePreparations"] = json!([{ "id": "A", "edge": 1, "front": face }]);
    let built = build(&scene);
    assert_eq!(
        row(&built.unsupported, "A")["code"],
        "edge-preparation-not-possible"
    );
    assert_eq!(built.doc.matches("IFCPLATE(").count(), 3);
    assert!(built.doc.len() < 50_000, "{}", built.doc.len());
    let entities = index(&built.doc);
    let weld = product(&entities, "IFCFASTENER", "Groove weld W1");
    let bodies = solids(&entities, weld);
    assert_eq!(bodies.len(), 1);
    assert!(volume(&bodies[0]) > 0.0);
}

#[test]
fn a_scene_without_the_new_fields_is_written_as_before() {
    let scene = connection_scene();
    let built = build(&scene);
    for text in [
        "IFCTRIANGULATEDFACESET",
        ".EDGE.",
        "Groove weld",
        "Pset_AWARE_EdgePreparation",
    ] {
        assert!(!built.doc.contains(text), "{text}");
    }
    assert!(built.weld_warnings.is_empty());
    // An empty value says the same as none at all, down to the byte.
    for empty in [Value::Null, json!([])] {
        let mut same = scene.clone();
        same["elements"][1]["edgePreparations"] = empty;
        same["operations"][1]["groove"] = Value::Null;
        let same = build(&same);
        assert_eq!(same.doc, built.doc);
        assert_eq!(same.emitted, built.emitted);
    }
}

#[test]
fn bevels_and_weld_of_a_turned_joint_are_where_the_scene_puts_them() {
    let built = build(&placed(joint()));
    let entities = index(&built.doc);

    let weld = product(&entities, "IFCFASTENER", "Groove weld W1");
    assert_eq!(entities[&weld].args[8], ".WELD.");
    let bodies = solids(&entities, weld);
    assert_eq!(bodies.len(), 1);
    near(volume(&bodies[0]), 30_000.0, 1.0e-3);
    for corner in PLACED_CORNERS {
        assert!(has_point(&bodies[0], corner), "{corner:?}");
    }
    // Its line runs from (301.5, 0, 10) to (301.5, 200, 10).
    let line = items(&entities, weld, "Axis");
    let world = to_world(&entities, weld);
    let points: Vec<Vec3> = references(&entities[&line[0]].args[0])
        .iter()
        .map(|id| world(numbers(&entities[id].args[0]).try_into().unwrap()))
        .collect();
    for (point, expected) in points.iter().zip([
        [1_207.666_666_667, 2_197.666_666_667, 2_906.166_666_667],
        [1141.0, 2331.0, 3039.5],
    ]) {
        for axis in 0..3 {
            near(point[axis], expected[axis], 1.0e-6);
        }
    }
    assert_eq!(points.len(), 2);

    // PL1 keeps its extrusion; each bevelled face cuts it with its own tool. The front slope is the
    // plane x + z = 298 of the plate, which is 4X + Y + Z = 9894 in the world, and the steel it
    // removes lies above. The back slope is x - z = 304, or Y - Z = -696.
    let plate = product(&entities, "IFCPLATE", "PL1");
    type Slope = fn(&Vec3) -> f64;
    let slopes: [(&str, Slope, f64); 2] = [
        ("PL1-prep-1 front", |p| 4.0 * p[0] + p[1] + p[2], 9_894.0),
        ("PL1-prep-1 back", |p| p[1] - p[2], -696.0),
    ];
    for (name, height, slope) in slopes {
        let feature = product(&entities, "IFCVOIDINGFEATURE", name);
        assert_eq!(entities[&feature].args[8], ".EDGE.");
        assert!(entities.values().any(|e| e.name == "IFCRELVOIDSELEMENT"
            && reference(&e.args[4]) == plate
            && reference(&e.args[5]) == feature));
        let tools = solids(&entities, feature);
        assert_eq!(tools.len(), 1);
        assert!(volume(&tools[0]) > 0.0);
        let heights: Vec<f64> = tools[0].positions.iter().map(height).collect();
        assert!(heights.iter().all(|h| *h > slope - 1.0e-6), "{name}");
        let on_slope = heights
            .iter()
            .filter(|h| (*h - slope).abs() < 1.0e-6)
            .count();
        assert!(on_slope >= 4, "{name}: {on_slope}");
    }
}

#[test]
fn every_value_of_the_joint_is_in_the_file() {
    let built = build(&joint());
    let entities = index(&built.doc);
    let weld = product(&entities, "IFCFASTENER", "Groove weld W1");
    let standard = properties(&entities, weld, "Pset_FastenerWeld");
    assert_eq!(standard["Type1"], "IFCLABEL('single-bevel butt weld')");
    assert_eq!(standard["Surface1"], "IFCLABEL('plane')");
    assert_eq!(standard["Type2"], "IFCLABEL('single-bevel butt weld')");
    assert!(!standard.contains_key("s"), "12 and 6 mm are not one depth");

    let own = properties(&entities, weld, "Pset_AWARE_Weld");
    for (name, value) in [
        ("around", "IFCBOOLEAN(.F.)"),
        ("shop", "IFCBOOLEAN(.T.)"),
        ("penetration", "IFCLABEL('complete')"),
        ("rootOpeningMm", "IFCLENGTHMEASURE(3.0)"),
        ("jointThicknessMm", "IFCLENGTHMEASURE(20.0)"),
        ("arrowShape", "IFCLABEL('bevel')"),
        ("arrowPreparedPart", "IFCLABEL('secondary')"),
        ("arrowDepthMm", "IFCLENGTHMEASURE(12.0)"),
        ("arrowAngleDeg", "IFCREAL(45.0)"),
        ("arrowContour", "IFCLABEL('flush')"),
        ("arrowFinish", "IFCLABEL('grind')"),
        ("otherDepthMm", "IFCLENGTHMEASURE(6.0)"),
        ("backingElementId", "IFCIDENTIFIER('BB1')"),
        ("backingRemoved", "IFCBOOLEAN(.F.)"),
        ("tail", "IFCLABEL('WPS-12')"),
        ("preparationIds", "(IFCIDENTIFIER('PL1-prep-1'))"),
    ] {
        assert_eq!(own[name], value, "{name}");
    }

    let feature = product(&entities, "IFCVOIDINGFEATURE", "PL1-prep-1 back");
    let own = properties(&entities, feature, "Pset_AWARE_EdgePreparation");
    for (name, value) in [
        ("preparationId", "IFCIDENTIFIER('PL1-prep-1')"),
        ("edge", "IFCINTEGER(1)"),
        ("side", "IFCLABEL('back')"),
        ("form", "IFCLABEL('bevel')"),
        ("depthMm", "IFCLENGTHMEASURE(6.0)"),
        ("angleDeg", "IFCREAL(45.0)"),
        ("rootFaceMm", "IFCLENGTHMEASURE(2.0)"),
    ] {
        assert_eq!(own[name], value, "{name}");
    }
}

#[test]
fn the_receipt_names_both_faces_and_their_guids_stay() {
    let built = build(&joint());
    let preparation = row(&built.emitted, "PL1-prep-1");
    assert_eq!(preparation["kind"], "edge-preparation");
    assert_eq!(preparation["parentId"], "PL1");
    assert_eq!(preparation["entityType"], "IfcVoidingFeature");
    assert_eq!(preparation["features"][0]["side"], "front");
    assert_eq!(preparation["features"][1]["side"], "back");
    assert_ne!(
        preparation["features"][0]["ifcGuid"],
        preparation["features"][1]["ifcGuid"]
    );
    let weld = row(&built.emitted, "W1");
    assert_eq!(weld["entityType"], "IfcFastener");
    assert_eq!(weld["realizes"], json!(["PL2", "PL1"]));
    assert_eq!(weld["fit"], "checked");
    let missing: Vec<&Value> = weld["notCarried"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["field"])
        .collect();
    assert_eq!(missing, ["arrow.contour", "arrow.finish"]);
    assert!(built.weld_warnings.is_empty());
    for guid in [
        &preparation["features"][0]["ifcGuid"],
        &preparation["features"][1]["relationshipGuid"],
        &weld["ifcGuid"],
        &weld["relationshipGuid"],
    ] {
        assert!(built.doc.contains(&format!("'{}'", guid.as_str().unwrap())));
    }

    let mut longer = joint();
    longer["elements"].as_array_mut().unwrap().insert(
        0,
        json!({ "id": "M0", "kind": "member", "from": [0,900,0], "to": [500,900,0],
                "section": { "w": 100, "d": 100 } }),
    );
    let longer = build(&longer);
    assert_eq!(row(&longer.emitted, "PL1-prep-1"), preparation);
    assert_eq!(row(&longer.emitted, "W1"), weld);
}

#[test]
fn an_impossible_bevel_is_reported_and_the_rest_is_written() {
    let built = build(&crowded());
    assert!(built.failed.is_empty(), "{:?}", built.failed);
    assert_eq!(built.doc.matches("IFCPLATE(").count(), 3);
    assert_eq!(built.doc.matches(".EDGE.)").count(), 1);
    assert_eq!(row(&built.emitted, "good")["parentId"], "PL1");
    assert_eq!(built.unsupported.len(), 3, "{:?}", built.unsupported);
    for (id, plate, cause) in [
        ("hole", "PL1", "hole `H1` reaches the steel it removes"),
        ("bolt", "PL1", "hole `HE1` reaches the steel it removes"),
        ("edge", "PL9", "edge 1 would be used up"),
    ] {
        let row = row(&built.unsupported, id);
        assert_eq!(row["code"], "edge-preparation-not-possible");
        assert_eq!(row["parentId"], plate);
        let message = row["message"].as_str().unwrap();
        assert!(message.contains(cause), "{message}");
        assert!(message.contains(&format!("`{id}`")), "{message}");
    }
}

#[test]
fn plates_of_different_thickness_are_joined_without_a_misfit() {
    let mut scene = unequal(0.0, 20.5, 30.0);
    scene["meta"] = json!({ "name": "Unequal", "units": "mm" });
    let built = build(&scene);
    assert_eq!(row(&built.emitted, "W4")["fit"], "checked");
    assert!(built.weld_warnings.is_empty());
    let entities = index(&built.doc);
    let weld = product(&entities, "IFCFASTENER", "Groove weld W4");
    // 2 x 20 + 18 x 18 tan 30 = 227.0615 mm2 over 200 mm.
    let total: f64 = solids(&entities, weld).iter().map(volume).sum();
    near(total, 45_412.297, 0.01);
}

#[test]
fn the_sides_of_a_weld_are_written_apart() {
    let bevel =
        json!({ "shape": "bevel", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 45 });
    let standard = |scene: &Value| {
        let entities = index(&build(scene).doc);
        let weld = product(&entities, "IFCFASTENER", "Groove weld W1");
        // 3 x 12 + 72 = 108 mm2 over 200 mm, on either side.
        near(volume(&solids(&entities, weld)[0]), 21_600.0, 1.0e-3);
        properties(&entities, weld, "Pset_FastenerWeld")
    };
    let mut scene = one_sided(bevel.clone(), 3.0);
    let arrow = standard(&scene);
    assert_eq!(arrow["Type1"], "IFCLABEL('single-bevel butt weld')");
    assert_eq!(arrow["s"], "IFCPOSITIVELENGTHMEASURE(12.0)");
    assert!(!arrow.contains_key("Type2"));

    change(&mut scene, "/operations/0/groove/arrow", None);
    change(
        &mut scene,
        "/operations/0/groove/other",
        Some(bevel.clone()),
    );
    let other = standard(&scene);
    assert_eq!(other["Type2"], "IFCLABEL('single-bevel butt weld')");
    assert!(!other.contains_key("Type1"));

    // A fillet on the arrow side, the groove on the other.
    let fillet = json!({ "shape": "fillet", "legMm": 8 });
    change(&mut scene, "/operations/0/groove/arrow", Some(fillet));
    let entities = index(&build(&scene).doc);
    let weld = product(&entities, "IFCFASTENER", "Groove weld W1");
    let standard = properties(&entities, weld, "Pset_FastenerWeld");
    assert_eq!(standard["Type1"], "IFCLABEL('fillet weld')");
    assert_eq!(standard["Type2"], "IFCLABEL('single-bevel butt weld')");
    let own = properties(&entities, weld, "Pset_AWARE_Weld");
    assert_eq!(own["arrowLegMm"], "IFCLENGTHMEASURE(8.0)");

    change(&mut scene, "/operations/0/groove/arrow", None);
    change(&mut scene, "/operations/0/groove/other", None);
    let error = ifc_write(&json!({ "scene": scene }), true).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("must have a groove on the `arrow` or the `other` side (weld `W1`)"),
        "{error}"
    );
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
    let built = build(&scene);
    let missing = row(&built.emitted, "W1")["notCarried"].as_array().unwrap();
    assert!(
        missing.contains(&json!({ "field": "intermittent", "value": true,
        "reason": "the weld is written as continuous" }))
    );
    let entities = index(&built.doc);
    let weld = product(&entities, "IFCFASTENER", "Groove weld W1");
    let own = properties(&entities, weld, "Pset_AWARE_Weld");
    assert_eq!(own["backingRemoved"], "IFCBOOLEAN(.T.)");
    assert!(!own.contains_key("backingElementId"));
}

#[test]
fn a_weld_without_its_bevel_is_written_with_a_warning() {
    let mut scene = joint();
    scene["elements"][0]["holes"] = json!([{ "id": "H", "center": [285, 100], "diameterMm": 10 }]);
    let out = ifc_write(&json!({ "scene": scene }), true).unwrap();
    let emitted = out["emitted"].as_array().unwrap();
    assert_eq!(row(emitted, "W1")["fit"], "not-checked");
    let warning = row(out["warnings"].as_array().unwrap(), "W1");
    assert_eq!(warning["code"], "groove-preparation-missing");
    assert_eq!(warning["kind"], "weld");
}
