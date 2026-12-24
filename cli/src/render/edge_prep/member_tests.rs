//! Bevelled member ends. Every expected number here is worked out by hand from the shapes, never by
//! the code under test.
//!
//! The beam of plan section 3.4 has 2 x 180 x 14 + 372 x 9 = 8 388 mm² of steel and is 2 990 mm
//! long, so it holds 25 080 120 mm³. Its bevel, 12 deep at 30 degrees over the 180 mm flange, removes
//! 0.5 x 12 x 12 tan 30 x 180 = 7 482.459 mm³. Corners are `[w, d, t]` in the member's own frame
//! unless a test says otherwise; 12 tan 30 = 6.928 203 230.

use serde_json::{Value, json};

use super::tests::{bevel, change, has_point, near, only_weld, resolved, volume, weld_volume};
use super::*;
use crate::render::geom::{Vec3, cross3};

const BEAM: f64 = 25_080_120.0;
const BEVEL: f64 = 7_482.459;
const SETBACK: f64 = 6.928_203_230;

/// The beam of plan section 3.4 with these end preparations. Its `w` is world Y and its `d` world Z.
fn beam(preparations: Value) -> Value {
    json!({ "id": "B1", "kind": "member", "role": "beam", "from": [10,0,0], "to": [3000,0,0],
        "section": { "w": 180, "d": 400 },
        "xsection": { "shape": "i", "d": 400, "bf": 180, "tw": 9, "tf": 14 },
        "endPreparations": preparations })
}

fn one(id: &str, end: &str, part: &str, side: &str, cut: Value) -> Value {
    let mut record = json!({ "id": id, "end": end, "part": part });
    record[side] = cut;
    record
}

/// The example's bevel at the start of `part`, from the end plane through `origin` facing `normal`.
fn on_plane(part: &str, origin: Vec3, normal: Vec3) -> Value {
    let mut record = one("A", "start", part, "front", bevel(12.0, 30.0));
    record["plane"] = json!({ "origin": origin, "normal": normal });
    record
}

/// Out of the start of a level beam, leaning inward towards its top by `degrees`.
fn leaning(degrees: f64) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [-cos, 0.0, sin]
}

/// A box cut on `B1` that ends the steel at the plane through `point` facing `out`, which is square
/// to world Y. `half` is its size along Y, along the plane and out of the member.
pub(crate) fn box_cut(point: Vec3, out: Vec3, half: Vec3) -> Value {
    let across = [0.0, 1.0, 0.0];
    let origin = [0, 1, 2].map(|axis| point[axis] + out[axis] * half[2]);
    json!({ "id": "CUT", "kind": "boolean-cut", "targetId": "B1", "tool": {
        "kind": "box",
        "frame": { "origin": origin, "uDir": across, "vDir": cross3(out, across), "normal": out },
        "halfExtents": half } })
}

/// A box cut on `B1` between two opposite corners.
fn box_between(low: Vec3, high: Vec3) -> Value {
    let origin = [0, 1, 2].map(|axis| (low[axis] + high[axis]) / 2.0);
    let half = [0, 1, 2].map(|axis| (high[axis] - low[axis]) / 2.0);
    json!({ "id": "CUT", "kind": "boolean-cut", "targetId": "B1", "tool": {
        "kind": "box",
        "frame": { "origin": origin, "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
        "halfExtents": half } })
}

fn scene(member: Value, operations: Value) -> Value {
    json!({ "elements": [member], "operations": operations })
}

/// The joint of plan section 3.4: B1 with a bevelled top flange 6 mm from the face of column C1, and
/// the groove weld W2 with a fillet on its inner side.
pub(crate) fn flange_joint() -> Value {
    let mut preparation = on_plane("topFlange", [10.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
    preparation["id"] = json!("B1-prep-1");
    preparation["rootFaceMm"] = json!(2);
    json!({
        "meta": { "name": "Moment joint", "units": "mm", "up": "z" },
        "elements": [
            beam(json!([preparation])),
            { "id": "C1", "kind": "member", "role": "column", "from": [-96,0,-1000],
              "to": [-96,0,1000], "section": { "w": 200, "d": 300 } }
        ],
        "operations": [{
            "id": "W2", "kind": "weld", "mainId": "C1", "secondaryId": "B1", "weldType": "groove",
            "path": [[7,-90,200],[7,90,200]], "around": false, "shop": false,
            "groove": { "acrossDir": [1,0,0], "intoDir": [0,0,-1], "jointThicknessMm": 14,
                "penetration": "complete", "rootOpeningMm": 6,
                "arrow": { "shape": "bevel", "preparedPart": "secondary", "depthMm": 12,
                           "angleDeg": 30 },
                "other": { "shape": "fillet", "legMm": 14 },
                "preparationIds": ["B1-prep-1"] }
        }]
    })
}

/// `flange_joint()` with a cope over half the width of the top flange, from its end to x = 110.
pub(crate) fn coped_flange_joint() -> Value {
    let mut scene = flange_joint();
    let cope = box_cut([110.0, 90.0, 193.0], [-1.0, 0.0, 0.0], [90.0, 7.0, 60.0]);
    scene["operations"].as_array_mut().unwrap().push(cope);
    scene
}

/// A beam rising 3 in 4 (its length runs along (0.8, 0, 0.6), its `d` along (-0.6, 0, 0.8)), cut
/// plumb at x = 200, with both flanges bevelled there and the top one welded to a column face.
///
/// The plane crosses the beam's own line at t = 200 / 0.8 = 250.
pub(crate) fn sloped_joint() -> Value {
    let mut scene = flange_joint();
    let plumb = [-1.0, 0.0, 0.0];
    let mut top = on_plane("topFlange", [200.0, 0.0, 150.0], plumb);
    top["id"] = json!("B1-prep-1");
    let mut bottom = on_plane("bottomFlange", [200.0, 0.0, 150.0], plumb);
    bottom["id"] = json!("B1-prep-2");
    let beam = &mut scene["elements"][0];
    beam["from"] = json!([0, 0, 0]);
    beam["to"] = json!([4000, 0, 3000]);
    beam["endPreparations"] = json!([top, bottom]);
    scene["elements"][1]["from"] = json!([94, 0, -1000]);
    scene["elements"][1]["to"] = json!([94, 0, 1000]);
    // The top flange's outer face, d = 200, meets the plane at t = (200 + 0.6 x 200) / 0.8 = 400 and
    // z = 0.8 x 200 + 0.6 x 400 = 400. Along the plumb end the flange is 14 / 0.8 = 17.5 thick and
    // the bevel 12 / 0.8 = 15 deep.
    let weld = &mut scene["operations"][0];
    weld["path"] = json!([[197, -90, 400], [197, 90, 400]]);
    weld["groove"]["jointThicknessMm"] = json!(17.5);
    weld["groove"]["arrow"]["depthMm"] = json!(15);
    weld["groove"].as_object_mut().unwrap().remove("other");
    let cut = box_cut([200.0, 0.0, 150.0], plumb, [200.0, 600.0, 400.0]);
    scene["operations"].as_array_mut().unwrap().push(cut);
    scene
}

/// A channel column drawn from high to low with every part of its upper end bevelled.
///
/// 2 x 80 x 12 + 176 x 8 = 3 328 mm² over 2 000 mm is 6 656 000 mm³. The bevels remove
/// 0.5 x 10 x 10 x 80 = 4 000, 0.5 x 6 x 6 x 80 = 1 440 and 0.5 x 5 x 5 x 176 = 2 200.
pub(crate) fn channel_column() -> Value {
    json!({
        "meta": { "name": "Channel column", "units": "mm", "up": "z" },
        "elements": [{ "id": "C2", "kind": "member", "role": "column", "from": [0,0,2000],
            "to": [0,0,0], "section": { "w": 80, "d": 200 },
            "xsection": { "shape": "channel", "d": 200, "bf": 80, "tw": 8, "tf": 12 },
            "endPreparations": [
                one("T", "start", "topFlange", "front", bevel(10.0, 45.0)),
                one("U", "start", "bottomFlange", "back", bevel(6.0, 45.0)),
                one("V", "start", "web", "front", bevel(5.0, 45.0))
            ] }]
    })
}

/// The volume of `channel_column()` with its bevels cut.
pub(crate) const CHANNEL_COLUMN: f64 = 6_648_360.0;

fn body(scene: &Value) -> MemberBody {
    resolved(scene).members.remove(0).body
}

/// The finished member of a scene in which every preparation can be made.
fn made(scene: &Value) -> Mesh {
    let body = body(scene);
    assert!(body.left_out.is_empty(), "{:?}", body.left_out);
    assert!(!body.preparations.is_empty());
    body.mesh().unwrap()
}

fn made_beam(preparations: Value) -> Mesh {
    made(&scene(beam(preparations), json!([])))
}

/// Triangles of the member's own frame, in the world.
fn in_world(body: &MemberBody, mesh: Mesh) -> Mesh {
    let (origin, [w, d, t]) = body.frame();
    let place = |p: Vec3| [0, 1, 2].map(|i| origin[i] + p[0] * w[i] + p[1] * d[i] + p[2] * t[i]);
    Mesh {
        positions: mesh.positions.into_iter().map(place).collect(),
        triangles: mesh.triangles,
    }
}

fn expect_points(mesh: &Mesh, points: &[Vec3]) {
    for point in points {
        assert!(has_point(mesh, *point), "{point:?}");
    }
}

/// The least and the greatest coordinate of a mesh along one axis.
pub(crate) fn extent(mesh: &Mesh, axis: usize) -> [f64; 2] {
    let along = || mesh.positions.iter().map(|point| point[axis]);
    [
        along().fold(f64::INFINITY, f64::min),
        along().fold(f64::NEG_INFINITY, f64::max),
    ]
}

// ───────────────────────────── square ends ─────────────────────────────

#[test]
fn the_example_loses_the_triangle_along_its_flange() {
    let mesh = made(&flange_joint());
    near(volume(&mesh), BEAM - BEVEL, 0.01);
    expect_points(
        &mesh,
        &[
            [-90.0, 188.0, 0.0],
            [90.0, 188.0, 0.0],
            [-90.0, 200.0, SETBACK],
            [90.0, 200.0, SETBACK],
            // The root face and the web's end stay where they were.
            [90.0, 186.0, 0.0],
            [4.5, 186.0, 0.0],
            [-4.5, -186.0, 0.0],
        ],
    );
    assert!(!has_point(&mesh, [90.0, 200.0, 0.0]));
}

#[test]
fn a_bevel_without_a_plane_starts_at_the_end_of_the_member() {
    for (end, face) in [("start", 0.0), ("end", 2_990.0)] {
        let mesh = made_beam(json!([one(
            "A",
            end,
            "topFlange",
            "front",
            bevel(12.0, 30.0)
        )]));
        near(volume(&mesh), BEAM - BEVEL, 0.01);
        let inward = if end == "start" { SETBACK } else { -SETBACK };
        expect_points(&mesh, &[[90.0, 188.0, face], [90.0, 200.0, face + inward]]);
        assert_eq!(extent(&mesh, 2), [0.0, 2_990.0]);
    }
}

#[test]
fn every_part_of_both_ends_can_be_bevelled_at_once() {
    // Start: both flanges as in the example, the web 0.5 x 6 x 6 x 372 = 6 696. End: the inner face
    // of the top flange, 0.5 x 8 x 8 x 180 = 5 760. Together 27 420.918.
    let mesh = made_beam(json!([
        one("A", "start", "topFlange", "front", bevel(12.0, 30.0)),
        one("B", "start", "bottomFlange", "front", bevel(12.0, 30.0)),
        one("C", "start", "web", "front", bevel(6.0, 45.0)),
        one("D", "end", "topFlange", "back", bevel(8.0, 45.0))
    ]));
    near(volume(&mesh), BEAM - 27_420.918, 0.01);
    expect_points(
        &mesh,
        &[
            [90.0, 200.0, SETBACK],
            [-90.0, -188.0, 0.0],
            [-90.0, -200.0, SETBACK],
            // The web's front is its +w face.
            [4.5, 186.0, 6.0],
            [-1.5, -186.0, 0.0],
            [-4.5, -186.0, 0.0],
            [90.0, 194.0, 2_990.0],
            [90.0, 186.0, 2_982.0],
        ],
    );
}

#[test]
fn a_flange_bevelled_on_both_faces_leaves_the_web_whole() {
    // 0.5 x 8 x 8 x 180 = 5 760 and 0.5 x 4 x 4 x 180 = 1 440, all of it flange: the inner bevel
    // runs behind the web's end, which stays square and keeps its corner under the flange.
    let mut both = one("A", "start", "topFlange", "front", bevel(8.0, 45.0));
    both["back"] = bevel(4.0, 45.0);
    both["rootFaceMm"] = json!(2);
    let body = body(&scene(beam(json!([both])), json!([])));
    let mesh = body.mesh().unwrap();
    near(volume(&mesh), BEAM - 7_200.0, 0.01);
    expect_points(
        &mesh,
        &[
            [90.0, 200.0, 8.0],
            [90.0, 192.0, 0.0],
            [90.0, 190.0, 0.0],
            [90.0, 186.0, 4.0],
            [4.5, 186.0, 0.0],
            [-4.5, 186.0, 0.0],
        ],
    );

    // The tools reach 1 mm past the steel, but the inner one ends exactly on the inner face.
    let tool = |face: Face| body.cutting_tool(&body.preparations[0], face).unwrap();
    let (front, back) = (tool(Face::Front), tool(Face::Back));
    assert!(volume(&front) > 5_760.0 && volume(&back) > 1_440.0);
    assert_eq!(extent(&front, 1), [192.0, 201.0]);
    assert_eq!(extent(&back, 1), [186.0, 190.0]);
    assert_eq!(extent(&back, 0), [-91.0, 91.0]);
    near(extent(&back, 2)[0], -1.0, 1.0e-9);
    near(extent(&back, 2)[1], 4.0, 1.0e-9);

    let notes = body.notes(&body.preparations[0]);
    assert_eq!(notes.len(), 1);
    let note = &notes[0];
    assert_eq!(note.code, "web-in-the-way");
    assert!(
        note.message.contains("end preparation `A`"),
        "{}",
        note.message
    );
}

#[test]
fn a_web_tool_stops_at_both_flanges() {
    let record = one("A", "start", "web", "front", bevel(6.0, 45.0));
    let body = body(&scene(beam(json!([record])), json!([])));
    let tool = body
        .cutting_tool(&body.preparations[0], Face::Front)
        .unwrap();
    assert!(volume(&tool) > 6_696.0);
    assert_eq!(extent(&tool, 1), [-186.0, 186.0]);
    assert_eq!(extent(&tool, 0), [-1.5, 5.5]);
    assert!(body.notes(&body.preparations[0]).is_empty());
}

#[test]
fn a_j_follows_its_arc() {
    // r 8, 30 degrees, 12 deep removes 93.5547 mm2, as on a plate: 16 839.85 over 180 mm. Straight
    // pieces lie inside the arc.
    let cut = json!({ "form": "j", "depthMm": 12, "angleDeg": 30, "radiusMm": 8 });
    let mesh = made_beam(json!([one("A", "start", "topFlange", "front", cut)]));
    let removed = BEAM - volume(&mesh);
    assert!((16_776.0..=16_839.86).contains(&removed), "{removed}");
    // 8 cos 30 = 6.928 203 at 4 high, and 8 tan 30 = 4.618 802 more at the face.
    expect_points(
        &mesh,
        &[[90.0, 192.0, 6.928_203_230], [90.0, 200.0, 11.547_005_384]],
    );
}

#[test]
fn a_channel_and_a_tee_have_their_own_parts() {
    let channel = channel_column();
    let mesh = made(&channel);
    near(volume(&mesh), CHANNEL_COLUMN, 0.01);
    expect_points(
        &mesh,
        &[
            [40.0, 100.0, 10.0],
            [40.0, -88.0, 6.0],
            // The web lies on the -w side; its front face is at -40 + 8.
            [-32.0, 88.0, 5.0],
            [-37.0, 88.0, 0.0],
        ],
    );

    // 150 x 15 + 135 x 10 = 3 600 mm2 over 1 000 mm. The flange loses 0.5 x 10 x 10 x 150 = 7 500,
    // the web 2 x 0.5 x 4 x 4 x 135 = 2 160.
    let mut web = one("W", "start", "web", "front", bevel(4.0, 45.0));
    web["back"] = bevel(4.0, 45.0);
    let mut tee = json!({ "id": "T1", "kind": "member", "from": [0,0,0], "to": [1000,0,0],
        "section": { "w": 150, "d": 150 },
        "xsection": { "shape": "tee", "d": 150, "bf": 150, "tw": 10, "tf": 15 },
        "endPreparations": [one("F", "start", "topFlange", "front", bevel(10.0, 45.0)), web] });
    let mesh = made(&scene(tee.clone(), json!([])));
    near(volume(&mesh), 3_590_340.0, 0.01);
    expect_points(
        &mesh,
        &[
            [75.0, 75.0, 10.0],
            [5.0, -75.0, 4.0],
            [-5.0, 60.0, 4.0],
            [1.0, -75.0, 0.0],
        ],
    );

    tee["endPreparations"] = json!([one("B", "end", "bottomFlange", "front", bevel(5.0, 45.0))]);
    let left_out = body(&scene(tee, json!([]))).left_out;
    assert_eq!(left_out[0].code, NOT_POSSIBLE);
    assert_eq!(left_out[0].cause, "the section has no bottom flange");
}

// ───────────────────────────── placement ─────────────────────────────

#[test]
fn a_bevel_turns_with_its_member() {
    // The corner (90, 200, 12 tan 30) of the bevel, for each line, length and roll.
    let cases = [
        // `d` turns from Z to -Y and `w` from Y to Z.
        (
            [10, 0, 0],
            [3000, 0, 0],
            2_990.0,
            90.0,
            [16.928_203_230, -200.0, 90.0],
        ),
        // y = 90 cos 37 - 200 sin 37, z = 90 sin 37 + 200 cos 37.
        (
            [10, 0, 0],
            [3000, 0, 0],
            2_990.0,
            37.0,
            [16.928_203_230, -48.485_808_726, 213.890_454_093],
        ),
        // Drawn from high to low along (0.8, 0, -0.6): `d` is (0.6, 0, 0.8), `w` stays Y.
        (
            [0, 0, 3000],
            [4000, 0, 0],
            5_000.0,
            0.0,
            [125.542_562_584, 90.0, 3_155.843_078_062],
        ),
        // Columns: `w` is X; `d` is Y going up and -Y going down.
        (
            [0, 0, 0],
            [0, 0, 3000],
            3_000.0,
            0.0,
            [90.0, 200.0, SETBACK],
        ),
        (
            [0, 0, 3000],
            [0, 0, 0],
            3_000.0,
            0.0,
            [90.0, -200.0, 3_000.0 - SETBACK],
        ),
    ];
    for (from, to, length, rot, corner) in cases {
        let mut member = beam(json!([one(
            "A",
            "start",
            "topFlange",
            "front",
            bevel(12.0, 30.0)
        )]));
        member["from"] = json!(from);
        member["to"] = json!(to);
        member["rot"] = json!(rot);
        let body = body(&scene(member, json!([])));
        let mesh = in_world(&body, body.mesh().unwrap());
        assert!(has_point(&mesh, corner), "{from:?} {to:?} {rot}");
        // Still outward: a mirrored frame would turn the body inside out.
        near(volume(&mesh), 8_388.0 * length - BEVEL, 0.1);
    }
}

// ───────────────────────────── cut ends ─────────────────────────────

#[test]
fn a_tilted_end_is_bevelled_from_its_own_plane() {
    // The plane crosses the beam's line at x = 110, which leaves 8 388 x 2 890 = 24 241 320. Leaning
    // towards the bevel by 10 degrees it removes 72 (tan 40 - tan 10) x 180, away from it
    // 72 (tan 20 + tan 10) x 180.
    for (tilt, removed) in [(10.0, 8_589.534), (-10.0, 7_002.252)] {
        let (at, out) = ([110.0, 0.0, 0.0], leaning(tilt));
        let cut = box_cut(at, out, [300.0, 500.0, 200.0]);
        let scene = scene(beam(json!([on_plane("topFlange", at, out)])), json!([cut]));
        near(volume(&made(&scene)), 24_241_320.0 - removed, 0.05);
    }
}

#[test]
fn a_sloped_beam_with_a_plumb_cut_is_bevelled_on_both_flanges() {
    // 8 388 x (5 000 - 250) = 39 843 000. With tan b = 0.75 the top bevel leans with the end and
    // removes 72 (tan(30 + b) - 0.75) x 180 = 72 x 1.591 058 x 180 = 20 620.11; the bottom one
    // removes 72 (0.75 - tan(b - 30)) x 180 = 72 x 0.629 520 x 180 = 8 158.58.
    let scene = sloped_joint();
    let body = body(&scene);
    let mesh = in_world(&body, made(&scene));
    near(volume(&mesh), 39_843_000.0 - 20_620.11 - 8_158.58, 0.1);
    // The top root line, d = 188: t = (200 + 0.6 x 188) / 0.8 = 391, z = 0.8 x 188 + 0.6 x 391.
    expect_points(&mesh, &[[200.0, 90.0, 385.0], [200.0, -90.0, 385.0]]);
    near(extent(&mesh, 0)[0], 200.0, 1.0e-6);

    // The weld measures along the plumb end: 6 x 17.5 + 0.5 x 15 x 15 tan 30 = 169.9519 mm2.
    let weld = only_weld(&scene);
    assert_eq!(weld.fit, Fit::Checked, "{:?}", weld.notes);
    assert!(weld.notes.is_empty(), "{:?}", weld.notes);
    near(weld_volume(&weld), 30_591.343, 0.01);
}

#[test]
fn a_cut_that_only_ends_the_flange_leaves_the_web_at_the_members_end() {
    // The box is 28 mm high about the outer face of the top flange, down to its inner one. It takes
    // 100 mm off the flange, 2 520 x 100, and the bevel comes out of what is left.
    let out = [-1.0, 0.0, 0.0];
    let cut = box_cut([110.0, 0.0, 200.0], out, [300.0, 14.0, 200.0]);
    let record = on_plane("topFlange", [110.0, 0.0, 0.0], out);
    let mesh = made(&scene(beam(json!([record])), json!([cut])));
    near(volume(&mesh), BEAM - 252_000.0 - BEVEL, 0.01);
    expect_points(
        &mesh,
        &[
            [90.0, 188.0, 100.0],
            [90.0, 200.0, 100.0 + SETBACK],
            [4.5, 186.0, 0.0],
            [90.0, -186.0, 0.0],
        ],
    );
}

#[test]
fn a_plane_that_no_cut_makes_leaves_the_end_square() {
    let own = [-1.0, 0.0, 0.0];
    let full = [300.0, 500.0, 200.0];
    let tilted = leaning(10.0);
    let cases = [
        // Plane, cut, and whether the cut or the member's own end makes the plane.
        ([10.0, 0.0, 0.0], own, None, true),
        ([10.4, 0.0, 0.0], own, None, true),
        ([10.6, 0.0, 0.0], own, None, false),
        ([10.0, 0.0, 0.0], leaning(0.09), None, true),
        ([10.0, 0.0, 0.0], leaning(0.2), None, false),
        ([110.0, 0.0, 0.0], own, None, false),
        (
            [110.0, 0.0, 0.0],
            own,
            Some(box_cut([110.0, 0.0, 0.0], own, full)),
            true,
        ),
        // Another tilt, and a box beside the member.
        (
            [110.0, 0.0, 0.0],
            tilted,
            Some(box_cut([110.0, 0.0, 0.0], own, full)),
            false,
        ),
        (
            [110.0, 0.0, 0.0],
            own,
            Some(box_cut([110.0, 900.0, 0.0], own, full)),
            false,
        ),
        // Through the middle of the member's own end: at the top the cut is 35 mm inside it.
        (
            [10.0, 0.0, 0.0],
            tilted,
            Some(box_cut([10.0, 0.0, 0.0], tilted, full)),
            true,
        ),
    ];
    for (index, (origin, normal, cut, made)) in cases.into_iter().enumerate() {
        let member = beam(json!([on_plane("topFlange", origin, normal)]));
        let body = body(&scene(member, json!(cut.into_iter().collect::<Vec<_>>())));
        assert_eq!(body.preparations.len(), usize::from(made), "case {index}");
        if !made {
            let left = &body.left_out[0];
            assert_eq!(left.code, END_NOT_CUT);
            assert_eq!(
                left.message(),
                "end preparation `A` cannot be made on the top flange at the start of member `B1`: \
                 its `plane` is neither the end of the member nor a face of a box cut there; \
                 the end is left square"
            );
            near(volume(&body.mesh().unwrap()), BEAM, 0.01);
        }
    }

    // At the bottom that same cut would lie 35 mm outside the member, where it cuts nothing.
    let at = [10.0, 0.0, 0.0];
    let member = beam(json!([on_plane("bottomFlange", at, tilted)]));
    let body = body(&scene(member, json!([box_cut(at, tilted, full)])));
    assert_eq!(body.left_out[0].code, END_NOT_CUT);
}

#[test]
fn only_a_cut_that_takes_the_whole_flange_makes_its_end() {
    // The box runs from y = -90 up to `side`; the flange ends at y = 90. A box from x = 60 on is a
    // notch: the flange in front of it stays.
    for (from, side, made) in [
        (10.0, 90.0, true),
        (10.0, 89.6, true),
        (10.0, 89.0, false),
        (10.0, 0.0, false),
        (60.0, 90.0, false),
    ] {
        let record = on_plane("topFlange", [110.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
        let cut = box_between([from, -90.0, 186.0], [110.0, side, 200.0]);
        let body = body(&scene(beam(json!([record])), json!([cut])));
        assert_eq!(
            body.preparations.len(),
            usize::from(made),
            "{from} to {side}"
        );
        for left in &body.left_out {
            assert_eq!(left.code, END_NOT_CUT);
            assert_eq!(
                left.cause,
                "the box cuts do not remove the whole top flange from the member's end up to its \
                 `plane`"
            );
        }
    }
}

/// The start bevel of the top flange at x = 60, where a box over the whole section ends, with a
/// second box over the top flange from x = 10 to `to` and from y = `side` to 90.
fn end_cut_and_cope(to: f64, side: f64) -> Value {
    let record = on_plane("topFlange", [60.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
    let end = box_between([-90.0, -90.0, -200.0], [60.0, 90.0, 200.0]);
    let cope = box_between([10.0, side, 186.0], [to, 90.0, 200.0]);
    scene(beam(json!([record])), json!([end, cope]))
}

#[test]
fn a_bevel_whose_steel_another_cut_has_removed_is_not_made() {
    let body = body(&end_cut_and_cope(110.0, -90.0));
    assert!(body.preparations.is_empty());
    assert_eq!(body.left_out[0].code, END_NOT_CUT);
    assert_eq!(
        body.left_out[0].cause,
        "a box cut has removed the top flange where the bevel would be"
    );
}

#[test]
fn a_bevel_that_loses_a_part_to_another_cut_is_made_with_a_warning() {
    // The bevel runs from x = 60 to 66.93. A cope up to 60.4 is within the tolerance of its start,
    // one up to 64 takes a strip, and one from y = 89.6 on takes less than 0.5 mm of the width.
    for (to, side, partly) in [
        (110.0, 0.0, true),
        (64.0, -90.0, true),
        (60.4, -90.0, false),
        (110.0, 89.6, false),
        (60.0, -90.0, false),
    ] {
        let body = body(&end_cut_and_cope(to, side));
        assert!(body.left_out.is_empty(), "{to} {side}: {:?}", body.left_out);
        let notes = body.notes(&body.preparations[0]);
        assert_eq!(notes.len(), usize::from(partly), "{to} {side}");
        for note in notes {
            assert_eq!(note.code, "bevel-partly-cut");
            assert_eq!(
                note.message,
                "a box cut removes a part of the bevel of end preparation `A` on the top flange at \
                 the start of member `B1`"
            );
        }
    }
}

#[test]
fn a_bevel_on_two_sides_is_left_out_only_when_both_are_gone() {
    // The front bevel is above z = 194 and the back one below z = 192. The cope takes the flange
    // above `low`.
    for (low, made) in [(193.0, true), (186.0, false)] {
        let mut record = on_plane("topFlange", [60.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
        record["front"] = bevel(6.0, 45.0);
        record["back"] = bevel(6.0, 45.0);
        let end = box_between([-90.0, -90.0, -200.0], [60.0, 90.0, 200.0]);
        let cope = box_between([10.0, -90.0, low], [110.0, 90.0, 200.0]);
        let body = body(&scene(beam(json!([record])), json!([end, cope])));
        assert_eq!(body.preparations.len(), usize::from(made), "{low}");
        if made {
            let codes = body.notes(&body.preparations[0]);
            let codes: Vec<&str> = codes.iter().map(|note| note.code).collect();
            assert_eq!(codes, ["web-in-the-way", "bevel-partly-cut"]);
        }
    }
}

#[test]
fn of_two_faces_near_the_stated_plane_the_closest_is_the_end() {
    // Both boxes take the whole flange; x = 110.4 is stated, so 110.3 is meant and not 110.
    let record = on_plane("topFlange", [110.4, 0.0, 0.0], [-1.0, 0.0, 0.0]);
    let cut = |to: f64| box_between([10.0, -90.0, 186.0], [to, 90.0, 200.0]);
    let mesh = made(&scene(
        beam(json!([record])),
        json!([cut(110.0), cut(110.3)]),
    ));
    near(volume(&mesh), BEAM - 2_520.0 * 100.3 - BEVEL, 0.01);
}

#[test]
fn a_part_that_the_cut_only_notches_keeps_the_members_end() {
    // The box takes 100 mm off the whole top flange, 2 520 x 100, but reaches down only to z = 100,
    // so it does not end the web, which still starts at the member's own end.
    let record = on_plane("topFlange", [110.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
    let cut = box_between([10.0, -90.0, 100.0], [110.0, 90.0, 200.0]);
    let mesh = made(&scene(beam(json!([record])), json!([cut])));
    near(volume(&mesh), BEAM - 252_000.0 - BEVEL, 0.01);
}

#[test]
fn an_end_that_a_box_cut_has_removed_is_not_bevelled() {
    // The box runs from x = -90 to `to` and from y = -90 to `side`. At x = 10 it only touches the
    // end, and up to y = 89 it leaves a strip of the flange.
    for (to, side, made) in [
        (110.0, 90.0, false),
        (10.0, 90.0, true),
        (110.0, 89.0, true),
        (110.0, 0.0, true),
    ] {
        let cut = box_between([-90.0, -90.0, -200.0], [to, side, 200.0]);
        for record in [
            one("A", "start", "topFlange", "front", bevel(12.0, 30.0)),
            on_plane("topFlange", [10.0, 0.0, 0.0], [-1.0, 0.0, 0.0]),
        ] {
            let body = body(&scene(beam(json!([record])), json!([cut])));
            assert_eq!(body.preparations.len(), usize::from(made), "{to} {side}");
            for left in &body.left_out {
                assert_eq!(left.code, END_NOT_CUT);
                assert_eq!(
                    left.cause,
                    "a box cut has removed that end, and `plane` must say where the part ends now"
                );
            }
        }
    }
}

#[test]
fn a_plane_between_the_members_end_and_a_near_cut_means_the_cut() {
    // The cut ends at x = 10.8, within 0.5 mm of the stated 10.4, and takes 8 388 x 0.8 off the end.
    let record = on_plane("topFlange", [10.4, 0.0, 0.0], [-1.0, 0.0, 0.0]);
    let cut = box_between([-90.0, -90.0, -200.0], [10.8, 90.0, 200.0]);
    let mesh = made(&scene(beam(json!([record])), json!([cut])));
    near(volume(&mesh), BEAM - 6_710.4 - BEVEL, 0.01);
}

#[test]
fn a_bevel_that_never_reaches_the_face_of_a_sloped_end_is_left_out() {
    // Leaning 40 degrees towards a 60 degree bevel, the slope would run away from the outer face.
    let (at, out) = ([510.0, 0.0, 0.0], leaning(40.0));
    let mut record = on_plane("topFlange", at, out);
    record["front"] = bevel(12.0, 60.0);
    let cut = box_cut(at, out, [300.0, 500.0, 400.0]);
    let left_out = body(&scene(beam(json!([record])), json!([cut]))).left_out;
    assert_eq!(left_out[0].code, NOT_POSSIBLE);
    assert_eq!(
        left_out[0].cause,
        "on this sloped end its front face would never reach the surface of the top flange"
    );
}

// ───────────────────────────── left out ─────────────────────────────

#[test]
fn a_section_without_flat_parts_keeps_its_square_end_by_name() {
    let double_angle = json!({ "shape": "double-angle", "d": 100, "b": 75, "t": 8, "gap": 10,
                               "orientation": "llbb" });
    let hollow = json!({ "shape": "rhs", "d": 200, "b": 100, "t": 6 });
    let broken = json!({ "shape": "i", "d": 400, "bf": 180, "tw": 9 });
    for (section, cause) in [
        (
            double_angle,
            "a member with section shape `double-angle` has no flange or web that can be bevelled",
        ),
        (
            hollow,
            "a member with section shape `rhs` has no flange or web that can be bevelled",
        ),
        (
            broken,
            "the `xsection` sizes do not make a section of shape `i`",
        ),
        (
            Value::Null,
            "the member has no `xsection`, so it has no flange or web",
        ),
    ] {
        let mut member = beam(json!([
            one("A", "start", "topFlange", "front", bevel(12.0, 30.0)),
            one("B", "end", "web", "front", bevel(4.0, 30.0))
        ]));
        member["xsection"] = section;
        let body = body(&scene(member, json!([])));
        assert!(body.preparations.is_empty(), "{cause}");
        assert_eq!(body.left_out.len(), 2, "{cause}");
        for (left, id) in body.left_out.iter().zip(["A", "B"]) {
            assert_eq!((left.id.as_str(), left.code), (id, NOT_POSSIBLE));
            assert_eq!(left.cause, cause);
        }
    }
}

#[test]
fn bevels_that_would_use_up_a_part_are_left_out() {
    // 12 deep at 45 degrees goes 12 back: too much alone on 10 mm, and together on 20 mm.
    let steep = |id: &str, end: &str| one(id, end, "topFlange", "front", bevel(12.0, 45.0));
    let web = one("W", "start", "web", "front", bevel(2.0, 45.0));
    let cause = "it would leave no steel between the two ends of the top flange";
    for (length, causes) in [
        (10, [cause.to_owned(), cause.to_owned()]),
        (
            20,
            [
                format!("{cause} together with `B`"),
                format!("{cause} together with `A`"),
            ],
        ),
    ] {
        let mut member = beam(json!([steep("A", "start"), steep("B", "end"), web]));
        member["to"] = json!([10 + length, 0, 0]);
        let body = body(&scene(member, json!([])));
        let found: Vec<&str> = body
            .left_out
            .iter()
            .map(|left| left.cause.as_str())
            .collect();
        assert_eq!(found, causes, "{length}");
        // The web's bevel is still made: 0.5 x 2 x 2 x 372 = 744.
        assert_eq!(body.preparations.len(), 1);
        near(
            volume(&body.mesh().unwrap()),
            8_388.0 * f64::from(length) - 744.0,
            0.01,
        );
    }
}

#[test]
fn a_hole_that_reaches_the_removed_steel_keeps_the_end_square() {
    let bore = |x: f64, from: f64, to: f64| {
        json!({ "id": "BORE", "kind": "boolean-cut", "targetId": "B1", "tool": {
            "kind": "cylinder", "axis": { "from": [x, 40, from], "to": [x, 40, to] },
            "diameterMm": 10 } })
    };
    // The bevel reaches 6.93 mm into the flange, the hole's edge 5 mm less than its centre.
    for (hole, reached) in [
        (bore(20.0, 180.0, 220.0), true),
        (bore(30.0, 180.0, 220.0), false),
        // The same place, but only through the bottom flange.
        (bore(20.0, -220.0, -180.0), false),
        // It ends on the flange's inner face, exactly or up to rounding, or inside the bevel.
        (bore(15.0, 0.0, 186.0), false),
        (bore(15.0, 0.0, 186.000_000_5), false),
        (bore(15.0, 0.0, 195.0), true),
    ] {
        let record = one("A", "start", "topFlange", "front", bevel(12.0, 30.0));
        let body = body(&scene(beam(json!([record])), json!([hole])));
        let causes: Vec<&str> = body
            .left_out
            .iter()
            .map(|left| left.cause.as_str())
            .collect();
        let expected: &[&str] = if reached {
            &["hole `BORE` reaches the steel it removes"]
        } else {
            &[]
        };
        assert_eq!(causes, expected);
    }
}

// ───────────────────────────── welds ─────────────────────────────

#[test]
fn the_example_weld_fits_and_is_warned_about_the_web() {
    // The fillet's leg of 14 starts at the column face, x = 4, and reaches x = 18, 8 mm into the
    // beam. There it meets 0.5 x 8 x 8 x 9 = 288 mm3 of the web.
    let weld = only_weld(&flange_joint());
    assert_eq!(weld.fit, Fit::Checked);
    let volumes: Vec<f64> = weld.bodies.iter().map(volume).collect();
    // The fillet stands on the groove, so the two are one solid.
    assert_eq!(volumes.len(), 1);
    // (6 x 14 + 0.5 x 12 x 12 tan 30) x 180 for the groove, and 0.5 x 14 x 14 x 180 for the fillet.
    near(volumes[0], 22_602.459 + 17_640.0, 0.01);
    assert_eq!(weld.notes.len(), 1, "{:?}", weld.notes);
    assert_eq!(weld.notes[0].code, "web-in-the-way");
    assert_eq!(
        weld.notes[0].message,
        "the weld runs through the web of member `B1` over 9.0 mm (288 mm3 of overlap): it needs \
         an access hole, a backing bar, or a separate weld on each side of the web"
    );
}

#[test]
fn inner_welds_clear_of_the_web_are_not_warned_about() {
    // The groove alone, with an ordinary fillet weld on the inner side at each side of the web.
    let mut scene = flange_joint();
    change(&mut scene, "/operations/0/groove/other", None);
    for (id, from, to) in [("F1", -90.0, -4.5), ("F2", 4.5, 90.0)] {
        scene["operations"].as_array_mut().unwrap().push(json!({
            "id": id, "kind": "weld", "mainId": "C1", "secondaryId": "B1", "weldType": "fillet",
            "sizeMm": 8, "path": [[10, from, 186], [10, to, 186]]
        }));
    }
    let weld = only_weld(&scene);
    assert_eq!(weld.fit, Fit::Checked);
    assert!(weld.notes.is_empty(), "{:?}", weld.notes);

    // The example's weld in two pieces that stop at the web's faces, fillets included.
    let mut scene = flange_joint();
    let mut second = scene["operations"][0].clone();
    second["id"] = json!("W3");
    second["path"] = json!([[7, 4.5, 200], [7, 90, 200]]);
    scene["operations"][0]["path"] = json!([[7, -90, 200], [7, -4.5, 200]]);
    scene["operations"].as_array_mut().unwrap().push(second);
    for weld in resolved(&scene).welds {
        assert_eq!(weld.fit, Fit::Checked, "{}", weld.weld.id);
        assert!(weld.notes.is_empty(), "{:?}", weld.notes);
    }
}

#[test]
fn a_weld_is_compared_with_the_flange_and_the_web() {
    let codes = |weld: &ResolvedWeld| -> Vec<&'static str> {
        weld.notes.iter().map(|note| note.code).collect()
    };
    let mut other_angle = flange_joint();
    change(
        &mut other_angle,
        "/operations/0/groove/arrow/angleDeg",
        Some(json!(35)),
    );
    let weld = only_weld(&other_angle);
    assert_eq!(weld.fit, Fit::Differs);
    assert!(codes(&weld).contains(&"groove-misfit"));

    let mut moved = flange_joint();
    let path = json!([[8.5, -90, 200], [8.5, 90, 200]]);
    change(&mut moved, "/operations/0/path", Some(path));
    assert_eq!(only_weld(&moved).fit, Fit::Differs);

    let mut square = flange_joint();
    change(
        &mut square,
        "/elements/0/xsection",
        Some(json!({ "shape": "rhs", "d": 400, "b": 180, "t": 9 })),
    );
    let weld = only_weld(&square);
    assert_eq!(weld.fit, Fit::NotChecked);
    assert_eq!(codes(&weld), ["groove-preparation-missing"]);

    // Along the web, from its +w face, which is y = 4.5: (6 x 9 + 0.5 x 6 x 6) x 372.
    let mut web = flange_joint();
    web["elements"][0]["endPreparations"] =
        json!([one("B1-prep-1", "start", "web", "front", bevel(6.0, 45.0))]);
    web["operations"][0]["path"] = json!([[7, 4.5, -186], [7, 4.5, 186]]);
    let groove = &mut web["operations"][0]["groove"];
    groove["intoDir"] = json!([0, -1, 0]);
    groove["jointThicknessMm"] = json!(9);
    groove["arrow"]["depthMm"] = json!(6);
    groove["arrow"]["angleDeg"] = json!(45);
    groove.as_object_mut().unwrap().remove("other");
    let weld = only_weld(&web);
    assert_eq!(weld.fit, Fit::Checked, "{:?}", weld.notes);
    assert!(weld.notes.is_empty(), "{:?}", weld.notes);
    near(weld_volume(&weld), 26_784.0, 0.01);
}

// ───────────────────────────── records ─────────────────────────────

#[test]
fn a_malformed_end_preparation_is_refused_by_name() {
    let cases = [
        ("end", json!("middle"), "must be one of `start`, `end`"),
        ("end", Value::Null, "is required and must be one of `start`"),
        ("part", json!("flange"), "must be one of `topFlange`"),
        ("edge", json!(1), "has an unknown field `edge`"),
        ("front", Value::Null, "must have a `front` or a `back`"),
        (
            "front/depthMm",
            json!(15),
            "goes 15 mm deep in a flange 14 mm thick",
        ),
        ("front/angleDeg", json!(90), "above 0 and below 90"),
        ("rootFaceMm", json!(3), "must be 2.000 mm"),
        (
            "plane/normal",
            json!([1, 0, 0]),
            "must point out of the member at its start",
        ),
        (
            "plane/normal",
            json!([0, 0, 1]),
            "must point out of the member at its start",
        ),
        (
            "plane/normal",
            json!([0, 0, 0]),
            "must not have zero length",
        ),
        (
            "plane/origin",
            json!([10, 0]),
            "must contain exactly 3 finite numbers",
        ),
        ("plane/tilt", json!(5), "has an unknown field `tilt`"),
    ];
    for (field, value, expected) in cases {
        let mut scene = flange_joint();
        change(
            &mut scene,
            &format!("/elements/0/endPreparations/0/{field}"),
            Some(value.clone()),
        );
        let error = resolve(&scene, false).unwrap_err();
        let whole = format!("{} {}", error.path, error.message);
        assert!(whole.contains(expected), "{field} = {value}: {whole}");
        assert!(whole.contains("(end preparation `B1-prep-1`)"), "{whole}");
        assert!(
            error.path.starts_with("elements[0].endPreparations[0]"),
            "{whole}"
        );
    }

    let refused =
        |preparations: Value| resolve(&scene(beam(preparations), json!([])), false).unwrap_err();
    let error = refused(json!({}));
    assert_eq!(error.path, "elements[0].endPreparations");
    assert_eq!(error.message, "must be an array");
    let error = refused(json!([one(
        "A",
        "start",
        "web",
        "front",
        bevel(10.0, 30.0)
    )]));
    assert!(
        error
            .message
            .contains("goes 10 mm deep in a web 9 mm thick")
    );
    let error = refused(json!([
        one("A", "start", "topFlange", "front", bevel(5.0, 30.0)),
        one("B", "end", "topFlange", "front", bevel(5.0, 30.0)),
        one("C", "start", "topFlange", "back", bevel(5.0, 30.0))
    ]));
    assert_eq!(error.path, "elements[0].endPreparations[2].part");
    assert_eq!(
        error.message,
        "already has a preparation on the top flange at the start (end preparation `C`)"
    );
}

/// The cases another reader of `endPreparations` must accept, leave out or refuse in the same way.
#[test]
fn every_shared_case_is_read_as_it_states() {
    let shared: Value =
        serde_json::from_str(include_str!("../member_end_prep.cases.json")).unwrap();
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
            let within = error
                .path
                .strip_prefix("elements[0].endPreparations[0]")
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
        let body = &resolved.members[0].body;
        let left_out: Map<String, Value> = body
            .left_out
            .iter()
            .map(|left| (left.id.clone(), left.code.into()))
            .collect();
        let expected = case.get("leftOut").cloned().unwrap_or_else(|| json!({}));
        assert_eq!(Value::Object(left_out), expected, "{name}");
        if let Some(expected) = case.get("volumeMm3") {
            near(
                volume(&body.mesh().unwrap()),
                expected.as_f64().unwrap(),
                0.1,
            );
        }
        if let Some(expected) = case.get("endWarnings") {
            let codes: Vec<&str> = body
                .preparations
                .iter()
                .flat_map(|one| body.notes(one))
                .map(|note| note.code)
                .collect();
            assert_eq!(&json!(codes), expected, "{name}");
        }
        if let Some(expected) = case.get("fit") {
            assert_eq!(resolved.welds[0].fit.name(), expected, "{name}");
        }
        if let Some(expected) = case.get("warnings") {
            let codes: Vec<&str> = resolved.welds[0]
                .notes
                .iter()
                .map(|note| note.code)
                .collect();
            assert_eq!(&json!(codes), expected, "{name}");
        }
    }
}

/// `bevelTable` of the shared cases: every pair of box cuts on two bevels, at each end of each flange.
#[test]
fn every_pair_of_cuts_on_two_bevels_is_reported_as_the_table_states() {
    let shared: Value =
        serde_json::from_str(include_str!("../member_end_prep.cases.json")).unwrap();
    let table = &shared["bevelTable"];
    // `None` is a side without a bevel.
    let choices = |side: &str| -> Vec<Option<Value>> {
        let boxes = table[side]["boxes"].as_array().unwrap();
        std::iter::once(None)
            .chain(boxes.iter().cloned().map(Some))
            .collect()
    };
    let mut wrong = Vec::new();
    let mut tried = 0;
    for (front, back) in choices("front")
        .iter()
        .flat_map(|front| {
            choices("back")
                .into_iter()
                .map(move |back| (front.clone(), back))
        })
        .filter(|(front, back)| front.is_some() || back.is_some())
    {
        for (end, part, backwards) in [
            ("start", "topFlange", false),
            ("start", "topFlange", true),
            ("start", "bottomFlange", false),
            ("start", "bottomFlange", true),
            ("end", "topFlange", false),
            ("end", "topFlange", true),
            ("end", "bottomFlange", false),
            ("end", "bottomFlange", true),
        ] {
            let mut record = json!({ "id": "A", "end": end, "part": part });
            let mut cuts = Vec::new();
            for (side, chosen) in [("front", &front), ("back", &back)] {
                let Some(chosen) = chosen else { continue };
                record[side] = table[side]["cut"].clone();
                if chosen["box"].is_null() {
                    continue;
                }
                let read = |key: &str| -> Vec3 {
                    std::array::from_fn(|axis| chosen["box"][key][axis].as_f64().unwrap())
                };
                let (mut point, mut out) = (read("point"), read("out"));
                if end == "end" {
                    (point[0], out[0]) = (3010.0 - point[0], -out[0]);
                }
                if part == "bottomFlange" {
                    (point[2], out[2]) = (-point[2], -out[2]);
                }
                let mut cut = box_cut(point, out, read("half"));
                cut["id"] = json!(side);
                cuts.push(cut);
            }
            if backwards {
                cuts.reverse();
            }
            let takes: Vec<&str> = [&front, &back]
                .into_iter()
                .flatten()
                .map(|chosen| chosen["takes"].as_str().unwrap())
                .collect();
            let expected = if takes.iter().all(|takes| *takes == "all") {
                "end-not-cut"
            } else if takes.iter().any(|takes| *takes != "nothing") {
                "bevel-partly-cut"
            } else {
                "made"
            };
            let body = body(&scene(beam(json!([record])), json!(cuts)));
            let partly = body
                .preparations
                .iter()
                .flat_map(|one| body.notes(one))
                .any(|note| note.code == "bevel-partly-cut");
            let found = match body.left_out.first() {
                Some(left) => left.code,
                None if partly => "bevel-partly-cut",
                None => "made",
            };
            tried += 1;
            if found != expected {
                let name = |chosen: &Option<Value>| {
                    chosen
                        .as_ref()
                        .map_or(json!("no bevel"), |one| one["name"].clone())
                };
                wrong.push(format!(
                    "{end} {part}, backwards {backwards}, front {}, back {}: {found}, not {expected}",
                    name(&front),
                    name(&back)
                ));
            }
        }
    }
    assert_eq!(tried, 504);
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

#[test]
fn a_member_without_end_preparations_resolves_to_nothing() {
    for empty in [Value::Null, json!([])] {
        assert!(resolved(&scene(beam(empty), json!([]))).is_empty());
    }
}
