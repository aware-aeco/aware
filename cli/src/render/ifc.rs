//! `ifc.write` — write a generic 3D **scene** to a universal **IFC4** file (builtin transport).
//!
//! The file-writing sibling of `viewer-3d.render`: it consumes the SAME domain-agnostic scene
//! (members as `from`->`to` axes with an optional parametric cross-section + a `group`) and emits an
//! IFC4 STEP (SPF) document — IfcColumn/IfcBeam/IfcMember as extruded profiles placed on the member
//! axis, under an IfcProject -> IfcSite -> IfcBuilding -> IfcBuildingStorey spine. Each element may
//! carry an `xsection` (i/channel/angle/rhs/chs/solid-circle/rect/tee/double-angle) → the matching IfcProfileDef; a
//! neutral `role` → the element type; a `material` → an IfcMaterial association; and its `group`'s
//! colour → an IfcStyledItem. A `kind:"mesh"` element (tessellated `positions`+`indices`) is written
//! as an IfcTriangulatedFaceSet on an IfcBuildingElementProxy. The writer stays GENERIC: it applies
//! whatever descriptor the scene carries (the domain — e.g. floless steel — owns the meaning) and
//! falls back to a rectangle for a missing/invalid `xsection`.
//!
//! MVD: parametric profile defs are Design Transfer View content, so the header declares
//! `DesignTransferView_V1.0`.
//!
//! Determinism: identical `scene` input -> identical IFC bytes. GlobalIds come from an entity counter
//! (no randomness), shared colour/material entities are emitted in sorted (BTreeMap) order before the
//! elements, reals use a fixed invariant format, and the SPF stamp is fixed — no clock, no environment.

#[path = "ifc_opening.rs"]
mod opening;
use crate::error::AwareError;
use crate::json::type_name as json_type;
use crate::render::edge_prep;
use crate::render::geom::{
    Vec2, Vec3, add3, cross3, distance3, dot3, length3, normalized3, point_in_polygon,
    point_segment_distance, polygon_edges, polygon_is_simple_nonzero, scale3,
};
use crate::render::scene_extrusion::{
    Extrusion, ExtrusionClass, Quantities, QuantityMeasure, check_name, common_property_set_name,
    element_name, parse_extrusion, parse_quantities, quantity_set_name,
};
use crate::render::scene_roll::{SceneUp, ZeroFrameSource, member_frame, member_roll, scene_up};
use crate::render::section_outline::{OutlineSection, declared_envelope, parse_outline};
use opening::Target;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

#[path = "ifc_edge_prep.rs"]
mod edge_prep_ifc;
#[path = "ifc_project_info.rs"]
mod project_info;
#[path = "ifc_property_sets.rs"]
mod property_sets;

/// Base-64-ish charset for IFC GlobalIds (valid IFC GUID alphabet).
const B64: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";

/// A deterministic 22-char IFC GlobalId from an integer counter (no randomness, no clock).
fn guid(n: i64) -> String {
    let mut v = n + 1;
    let mut out = [b'0'; 22];
    for slot in out.iter_mut().rev() {
        *slot = B64[(v & 63) as usize];
        v >>= 6;
    }
    // ASCII by construction.
    String::from_utf8(out.to_vec()).unwrap_or_default()
}

/// A stable IFC GlobalId derived from a scene record id. Unlike the legacy entity-counter ids,
/// this survives unrelated scene insertions and re-ordering. The four leading pad bits required by
/// the 22-character IFC encoding keep the first character in `0..3`.
fn record_guid(namespace: &str, id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update([0]);
    hasher.update(id.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    let value = u128::from_be_bytes(bytes);
    let mut out = String::with_capacity(22);
    out.push(B64[((value >> 126) & 0x03) as usize] as char);
    for shift in (0..=120).rev().step_by(6) {
        out.push(B64[((value >> shift) & 0x3f) as usize] as char);
    }
    out
}

/// An IFC (ISO 10303-21) string literal: single-quoted, with Part 21 escaping. Apostrophe and
/// backslash (the Part 21 escape introducer) are doubled; any control or non-ASCII character is
/// emitted as a `\X2\<utf-16 hex…>\X0\` block so the SPF stays valid for strict parsers even when
/// names carry an em-dash, accented letters, etc.
fn s_lit(x: &str) -> String {
    /// Flush a run of accumulated UTF-16 code units as one `\X2\…\X0\` escape block.
    fn flush(out: &mut String, u16s: &mut Vec<u16>) {
        if u16s.is_empty() {
            return;
        }
        out.push_str("\\X2\\");
        for u in u16s.iter() {
            let _ = write!(out, "{u:04X}");
        }
        out.push_str("\\X0\\");
        u16s.clear();
    }

    let mut out = String::from("'");
    let mut u16s: Vec<u16> = Vec::new();
    for ch in x.chars() {
        if ch == ' ' || ch.is_ascii_graphic() {
            flush(&mut out, &mut u16s); // close any pending non-ASCII run first
            match ch {
                '\'' => out.push_str("''"),
                '\\' => out.push_str("\\\\"),
                _ => out.push(ch),
            }
        } else {
            // control or non-ASCII: batch the UTF-16 code unit(s) into the current escape run
            let mut buf = [0u16; 2];
            for u in ch.encode_utf16(&mut buf) {
                u16s.push(*u);
            }
        }
    }
    flush(&mut out, &mut u16s);
    out.push('\'');
    out
}

/// An IFC real: invariant, always with a decimal point, trailing zeros trimmed (but keep one).
fn r(d: f64) -> String {
    let d = if d == 0.0 { 0.0 } else { d }; // normalize -0.0 -> 0.0
    let mut s = format!("{d:.11}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.push('0');
        }
    }
    s
}

/// A number from an optional JSON value (int or float), defaulting to 0.0.
fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

/// A finite, strictly-positive f64 from a JSON field, else None (guards profile-def validity).
fn pos(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > 0.0)
}

/// A deterministic, scene-derived ascii filename for the SPF `FILE_NAME` metadata field.
fn file_name_meta(name: &str) -> String {
    let base = match name.find('(') {
        Some(i) => &name[..i],
        None => name,
    };
    let mut out = String::new();
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out = out.trim_matches('-').to_string();
    if out.len() > 60 {
        out.truncate(60);
        out = out.trim_matches('-').to_string();
    }
    if out.is_empty() {
        out.push_str("model");
    }
    format!("{out}.ifc")
}

/// Parse a `#RRGGBB` hex colour to r,g,b in 0..1. Only 6-digit hex is accepted (anything else → None,
/// i.e. no style rather than a fabricated colour).
fn parse_hex(s: &str) -> Option<(f64, f64, f64)> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let c = |a: usize| {
        u8::from_str_radix(&h[a..a + 2], 16)
            .ok()
            .map(|v| v as f64 / 255.0)
    };
    Some((c(0)?, c(2)?, c(4)?))
}

/// Resolve an element's colour via its `group` → the scene `groups` colour map. Returns the
/// normalized hex key (upper) + the rgb, or None when the group has no valid `#RRGGBB` colour.
fn resolve_color(
    el: &Value,
    group_colors: &BTreeMap<String, String>,
) -> Option<(String, (f64, f64, f64))> {
    let g = el.get("group").and_then(Value::as_str)?;
    let hex = group_colors.get(g)?;
    let rgb = parse_hex(hex)?;
    Some((hex.trim().to_uppercase(), rgb))
}

/// Resolve an element's material to (dedupe key, display name), or None when empty. Dedupe on a
/// trim+upper key; keep the trimmed original as the display name.
fn resolve_material(el: &Value) -> Option<(String, String)> {
    // An `extrusion` carries its material as ordered layers (validated in `scene_extrusion`, exactly
    // one today), and that one layer is the element's IfcMaterial. Several layers will map to an
    // IfcMaterialLayerSet / IfcMaterialLayerSetUsage in its own association, which is why the layers
    // are read here as a list and not as a name. Every other element carries the grade as a string.
    let material = el.get("material")?;
    let m = if el.get("kind").and_then(Value::as_str) == Some("extrusion") {
        match material.get("layers")?.as_array()?.as_slice() {
            [single] => single.get("name").and_then(Value::as_str)?,
            _ => return None,
        }
    } else {
        material.as_str()?
    }
    .trim();
    if m.is_empty() {
        return None;
    }
    Some((m.to_uppercase(), m.to_string()))
}

/// SPF entity emitter: assigns sequential `#ids` and accumulates the DATA section.
struct Spf {
    id: i64,
    buf: String,
}

impl Spf {
    fn new() -> Self {
        Spf {
            id: 0,
            buf: String::new(),
        }
    }

    /// Emit `#<n>=<line>;` and return the new entity's id.
    fn emit(&mut self, line: &str) -> i64 {
        self.id += 1;
        let _ = writeln!(self.buf, "#{}={};", self.id, line);
        self.id
    }
}

fn double_angle_outlines(
    d: f64,
    b: f64,
    t: f64,
    gap: f64,
    orientation: &str,
) -> Option<[Vec<Vec2>; 2]> {
    if ![d, b, t, gap].iter().all(|value| value.is_finite())
        || d <= 0.0
        || b <= 0.0
        || t <= 0.0
        || gap < 0.0
        || t >= d.min(b)
    {
        return None;
    }
    let (back, outstanding) = match orientation {
        "llbb" => (d, b),
        "slbb" => (b, d),
        _ => return None,
    };
    let half_back = back / 2.0;
    let half_gap = gap / 2.0;
    let mut left = vec![
        [-half_gap, -half_back],
        [-half_gap, half_back],
        [-half_gap - t, half_back],
        [-half_gap - t, -half_back + t],
        [-half_gap - outstanding, -half_back + t],
        [-half_gap - outstanding, -half_back],
    ];
    let mut right = left
        .iter()
        .rev()
        .map(|point| [-point[0], point[1]])
        .collect::<Vec<_>>();
    // IFC outer boundaries are counter-clockwise when viewed along the extrusion direction.
    for outline in [&mut left, &mut right] {
        let signed_area = outline
            .iter()
            .zip(outline.iter().cycle().skip(1))
            .take(outline.len())
            .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
            .sum::<f64>();
        if signed_area < 0.0 {
            outline.reverse();
        }
    }
    Some([left, right])
}

fn rotate_outline(outline: &[Vec2], degrees: f64) -> Vec<Vec2> {
    let radians = degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    outline
        .iter()
        .map(|point| {
            [
                point[0] * cos - point[1] * sin,
                point[0] * sin + point[1] * cos,
            ]
        })
        .collect()
}

/// Emit the profile for a member's `xsection`, positioned at `pos2d`. Falls back to an
/// `IfcRectangleProfileDef(w,d)` for a missing / unknown / IFC-WHERE-invalid descriptor. Returns the
/// profile entity id + an optional neutral warning reason (set only when a *present* xsection was
/// rejected). The generic writer never emits a schema-invalid profile.
fn emit_profile(
    spf: &mut Spf,
    xsection: Option<&Value>,
    (w, d): (f64, f64),
    name: &str,
    pos2d: i64,
    profile_rotation_degrees: f64,
    declared_section: Option<(f64, f64)>,
) -> (i64, Option<String>) {
    let rect = |spf: &mut Spf, ww: f64, dd: f64| {
        spf.emit(&format!(
            "IFCRECTANGLEPROFILEDEF(.AREA.,{},#{pos2d},{},{})",
            s_lit(name),
            r(ww),
            r(dd)
        ))
    };
    let bad = |reason: &str| Some(format!("{name}: {reason} — rectangle fallback"));
    let xs = match xsection {
        // Absent (or explicit null) → today's rectangle, silently (backward compat).
        None | Some(Value::Null) => return (rect(spf, w, d), None),
        Some(Value::Object(o)) => o,
        // Present but not an object (string/array/number) → rectangle WITH a warning.
        Some(_) => return (rect(spf, w, d), bad("xsection is not an object")),
    };
    let f = |k: &str| pos(xs.get(k));
    let envelope = |ww: f64, dd: f64| {
        let tolerance = 1.0e-6_f64.max(1.0e-9 * ww.abs().max(dd.abs()));
        (w - ww).abs() <= tolerance && (d - dd).abs() <= tolerance
    };
    match xs.get("shape").and_then(Value::as_str).unwrap_or("") {
        "i" | "channel" => {
            let (d0, bf, tw, tf) = (f("d"), f("bf"), f("tw"), f("tf"));
            if let (Some(d0), Some(bf), Some(tw), Some(tf)) = (d0, bf, tw, tf)
                && 2.0 * tf < d0
                && tw < bf
            {
                let ent = if xs.get("shape").and_then(Value::as_str) == Some("i") {
                    // IfcIShapeProfileDef(_,_,Position,OverallWidth,OverallDepth,WebThk,FlangeThk,Fillet,FlangeEdge,FlangeSlope)
                    format!(
                        "IFCISHAPEPROFILEDEF(.AREA.,{},#{pos2d},{},{},{},{},$,$,$)",
                        s_lit(name),
                        r(bf),
                        r(d0),
                        r(tw),
                        r(tf)
                    )
                } else {
                    // IfcUShapeProfileDef(_,_,Position,Depth,FlangeWidth,WebThk,FlangeThk,Fillet,EdgeRadius,FlangeSlope)
                    format!(
                        "IFCUSHAPEPROFILEDEF(.AREA.,{},#{pos2d},{},{},{},{},$,$,$)",
                        s_lit(name),
                        r(d0),
                        r(bf),
                        r(tw),
                        r(tf)
                    )
                };
                return (spf.emit(&ent), None);
            }
            (rect(spf, w, d), bad("invalid I/channel dims"))
        }
        "angle" => {
            if let (Some(d0), Some(b), Some(t)) = (f("d"), f("b"), f("t"))
                && t < d0
                && t < b
            {
                // IfcLShapeProfileDef(_,_,Position,Depth,Width,Thickness,Fillet,EdgeRadius,LegSlope)
                return (
                    spf.emit(&format!(
                        "IFCLSHAPEPROFILEDEF(.AREA.,{},#{pos2d},{},{},{},$,$,$)",
                        s_lit(name),
                        r(d0),
                        r(b),
                        r(t)
                    )),
                    None,
                );
            }
            (rect(spf, w, d), bad("invalid angle dims"))
        }
        "rhs" => {
            if let (Some(d0), Some(b), Some(t)) = (f("d"), f("b"), f("t"))
                && t < 0.5 * d0.min(b)
            {
                // IfcRectangleHollowProfileDef(_,_,Position,XDim,YDim,WallThickness,InnerFillet,OuterFillet)
                return (
                    spf.emit(&format!(
                        "IFCRECTANGLEHOLLOWPROFILEDEF(.AREA.,{},#{pos2d},{},{},{},$,$)",
                        s_lit(name),
                        r(b),
                        r(d0),
                        r(t)
                    )),
                    None,
                );
            }
            (rect(spf, w, d), bad("invalid rhs dims"))
        }
        "chs" => {
            if let (Some(od), Some(t)) = (f("od"), f("t")) {
                let radius = od / 2.0;
                if t < radius {
                    // IfcCircleHollowProfileDef(_,_,Position,Radius,WallThickness)
                    return (
                        spf.emit(&format!(
                            "IFCCIRCLEHOLLOWPROFILEDEF(.AREA.,{},#{pos2d},{},{})",
                            s_lit(name),
                            r(radius),
                            r(t)
                        )),
                        None,
                    );
                }
            }
            (rect(spf, w, d), bad("invalid chs dims"))
        }
        // A solid round bar used as a structural member (#811). It stays the member's
        // IfcBeam/IfcColumn/IfcMember — never a fastener, which is only `kind:"rod"`.
        "solid-circle" => {
            if let Some(diameter) = f("diameter")
                && envelope(diameter, diameter)
            {
                // IfcCircleProfileDef(_,_,Position,Radius)
                return (
                    spf.emit(&format!(
                        "IFCCIRCLEPROFILEDEF(.AREA.,{},#{pos2d},{})",
                        s_lit(name),
                        r(diameter / 2.0)
                    )),
                    None,
                );
            }
            (
                rect(spf, w, d),
                bad("invalid solid-circle diameter or envelope"),
            )
        }
        "rect" => {
            let ww = f("w").unwrap_or(w);
            let dd = f("d").unwrap_or(d);
            (rect(spf, ww, dd), None)
        }
        "tee" => {
            if let (Some(d0), Some(bf), Some(tw), Some(tf)) = (f("d"), f("bf"), f("tw"), f("tf"))
                && tw < bf
                && tf < d0
                && envelope(bf, d0)
            {
                // IfcTShapeProfileDef(_,_,Position,Depth,FlangeWidth,WebThickness,FlangeThickness,
                // Fillet,FlangeEdge,WebEdge,WebSlope,FlangeSlope)
                return (
                    spf.emit(&format!(
                        "IFCTSHAPEPROFILEDEF(.AREA.,{},#{pos2d},{},{},{},{},$,$,$,$,$)",
                        s_lit(name),
                        r(d0),
                        r(bf),
                        r(tw),
                        r(tf)
                    )),
                    None,
                );
            }
            (rect(spf, w, d), bad("invalid tee dims or envelope"))
        }
        "double-angle" => {
            let d0 = f("d");
            let b = f("b");
            let t = f("t");
            let gap = xs
                .get("gap")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite() && *value >= 0.0);
            let orientation = xs.get("orientation").and_then(Value::as_str);
            if let (Some(d0), Some(b), Some(t), Some(gap), Some(orientation)) =
                (d0, b, t, gap, orientation)
            {
                let expected = match orientation {
                    "llbb" => envelope(2.0 * b + gap, d0),
                    "slbb" => envelope(2.0 * d0 + gap, b),
                    _ => false,
                };
                if expected
                    && let Some(outlines) = double_angle_outlines(d0, b, t, gap, orientation)
                {
                    let mut profiles = Vec::with_capacity(2);
                    for (index, outline) in outlines.iter().enumerate() {
                        let rotated = rotate_outline(outline, profile_rotation_degrees);
                        let curve = emit_polyline2(spf, &rotated, true);
                        profiles.push(spf.emit(&format!(
                            "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{curve})",
                            s_lit(&format!("{name} angle {}", index + 1))
                        )));
                    }
                    return (
                        spf.emit(&format!(
                            "IFCCOMPOSITEPROFILEDEF(.AREA.,{},(#{},#{}),$)",
                            s_lit(name),
                            profiles[0],
                            profiles[1]
                        )),
                        None,
                    );
                }
            }
            (
                rect(spf, w, d),
                bad("invalid double-angle dims, orientation, or envelope"),
            )
        }
        // An arbitrary closed section with optional holes (#797). The points are used as sent, about
        // the member axis, rolled like every other section; an invalid outline is refused with its
        // exact reason and falls back to the rectangle WITH that warning, as every sibling shape does.
        "outline" => match parse_outline(xs, declared_section) {
            Ok(section) => (
                emit_outline_profile(spf, &section, name, profile_rotation_degrees),
                None,
            ),
            Err(reason) => (rect(spf, w, d), bad(&format!("invalid outline: {reason}"))),
        },
        other => (
            rect(spf, w, d),
            bad(&format!("unknown xsection shape '{other}'")),
        ),
    }
}

/// An `outline` section as `IfcArbitraryClosedProfileDef` over a closed `IfcPolyline`, or, when it
/// has holes, `IfcArbitraryProfileDefWithVoids` with one closed polyline per `InnerCurves` entry.
/// These profile definitions carry no `Position`, so the member's roll is applied to the points
/// themselves (the same way the double-angle composite does).
fn emit_outline_profile(
    spf: &mut Spf,
    section: &OutlineSection,
    name: &str,
    roll_degrees: f64,
) -> i64 {
    let outer = rotate_outline(&section.outer, roll_degrees);
    let outer_curve = emit_polyline2(spf, &outer, true);
    if section.holes.is_empty() {
        // IfcArbitraryClosedProfileDef(ProfileType, ProfileName, OuterCurve)
        return spf.emit(&format!(
            "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{outer_curve})",
            s_lit(name)
        ));
    }
    let inner: Vec<String> = section
        .holes
        .iter()
        .map(|hole| {
            let rotated = rotate_outline(hole, roll_degrees);
            format!("#{}", emit_polyline2(spf, &rotated, true))
        })
        .collect();
    // IfcArbitraryProfileDefWithVoids(ProfileType, ProfileName, OuterCurve, InnerCurves)
    spf.emit(&format!(
        "IFCARBITRARYPROFILEDEFWITHVOIDS(.AREA.,{},#{outer_curve},({}))",
        s_lit(name),
        inner.join(",")
    ))
}

/// Emit a tessellated `kind:"mesh"` element as an IfcTriangulatedFaceSet on an
/// IfcBuildingElementProxy at `place` (identity local placement → absolute world mm). Attaches an
/// `IfcStyledItem` to the face set when `style` resolves. Returns the proxy id, or None when
/// positions/indices are missing/malformed.
fn emit_mesh(spf: &mut Spf, el: &Value, place: i64, ctx: i64, style: Option<i64>) -> Option<i64> {
    let posarr = el.get("positions").and_then(Value::as_array)?;
    let idx = el.get("indices").and_then(Value::as_array)?;
    let npts = posarr.len() / 3;
    if npts < 3 || posarr.len() % 3 != 0 || idx.len() < 3 || idx.len() % 3 != 0 {
        return None;
    }
    let mut pts = String::new();
    for i in 0..npts {
        if i > 0 {
            pts.push(',');
        }
        let _ = write!(
            pts,
            "({},{},{})",
            r(num(posarr.get(i * 3))),
            r(num(posarr.get(i * 3 + 1))),
            r(num(posarr.get(i * 3 + 2)))
        );
    }
    let mut tris = String::new();
    for t in 0..(idx.len() / 3) {
        let a = idx.get(t * 3).and_then(Value::as_i64)?;
        let b = idx.get(t * 3 + 1).and_then(Value::as_i64)?;
        let c = idx.get(t * 3 + 2).and_then(Value::as_i64)?;
        if a < 0 || b < 0 || c < 0 || a as usize >= npts || b as usize >= npts || c as usize >= npts
        {
            return None; // an out-of-range index would make the SPF invalid — reject the element
        }
        if t > 0 {
            tris.push(',');
        }
        let _ = write!(tris, "({},{},{})", a + 1, b + 1, c + 1); // IFC CoordIndex is 1-based
    }
    let plist = spf.emit(&format!("IFCCARTESIANPOINTLIST3D(({pts}))"));
    let tfs = spf.emit(&format!("IFCTRIANGULATEDFACESET(#{plist},$,$,({tris}),$)"));
    if let Some(st) = style {
        spf.emit(&format!("IFCSTYLEDITEM(#{tfs},(#{st}),$)"));
    }
    let shape = spf.emit(&format!(
        "IFCSHAPEREPRESENTATION(#{ctx},'Body','Tessellation',(#{tfs}))"
    ));
    let pds = spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"));
    let name = el.get("id").and_then(Value::as_str).unwrap_or("Mesh");
    let g = record_guid("element", name);
    Some(spf.emit(&format!(
        "IFCBUILDINGELEMENTPROXY({},$,{},$,$,#{place},#{pds},$,$)",
        s_lit(&g),
        s_lit(name)
    )))
}

fn vec2(v: Option<&Value>) -> Option<Vec2> {
    let a = v?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    let p = [a.first()?.as_f64()?, a.get(1)?.as_f64()?];
    (p[0].is_finite() && p[1].is_finite()).then_some(p)
}

fn vec3(v: Option<&Value>) -> Option<Vec3> {
    let a = v?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let p = [
        a.first()?.as_f64()?,
        a.get(1)?.as_f64()?,
        a.get(2)?.as_f64()?,
    ];
    (p[0].is_finite() && p[1].is_finite() && p[2].is_finite()).then_some(p)
}

fn label(el: &Value) -> &str {
    el.as_object()
        .and_then(element_name)
        .map_or("Element", |(_, name)| name)
}

fn emit_axis_placement(spf: &mut Spf, origin: Vec3, axis: Vec3, ref_dir: Vec3, parent: i64) -> i64 {
    let a = emit_axis2_placement3d(spf, origin, axis, ref_dir);
    spf.emit(&format!("IFCLOCALPLACEMENT(#{parent},#{a})"))
}

fn emit_axis2_placement3d(spf: &mut Spf, origin: Vec3, axis: Vec3, ref_dir: Vec3) -> i64 {
    let p = spf.emit(&format!(
        "IFCCARTESIANPOINT(({},{},{}))",
        r(origin[0]),
        r(origin[1]),
        r(origin[2])
    ));
    let z = spf.emit(&format!(
        "IFCDIRECTION(({},{},{}))",
        r(axis[0]),
        r(axis[1]),
        r(axis[2])
    ));
    let x = spf.emit(&format!(
        "IFCDIRECTION(({},{},{}))",
        r(ref_dir[0]),
        r(ref_dir[1]),
        r(ref_dir[2])
    ));
    spf.emit(&format!("IFCAXIS2PLACEMENT3D(#{p},#{z},#{x})"))
}

fn axis_ref_dir(axis: Vec3) -> Vec3 {
    let seed = if axis[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    normalized3(cross3(seed, axis)).unwrap_or([1.0, 0.0, 0.0])
}

fn emit_polyline2(spf: &mut Spf, points: &[Vec2], close: bool) -> i64 {
    let mut ids = Vec::with_capacity(points.len() + 1);
    for &[x, y] in points {
        ids.push(spf.emit(&format!("IFCCARTESIANPOINT(({},{}))", r(x), r(y))));
    }
    if close && points.first() != points.last() && !ids.is_empty() {
        ids.push(ids[0]);
    }
    let refs = ids
        .iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(",");
    spf.emit(&format!("IFCPOLYLINE(({refs}))"))
}

fn emit_body(
    spf: &mut Spf,
    profile: i64,
    length: f64,
    ctx: i64,
    extrude_pos: i64,
    dir_z: i64,
    style: Option<i64>,
) -> i64 {
    let solid = spf.emit(&format!(
        "IFCEXTRUDEDAREASOLID(#{profile},#{extrude_pos},#{dir_z},{})",
        r(length)
    ));
    if let Some(st) = style {
        spf.emit(&format!("IFCSTYLEDITEM(#{solid},(#{st}),$)"));
    }
    let shape = spf.emit(&format!(
        "IFCSHAPEREPRESENTATION(#{ctx},'Body','SweptSolid',(#{solid}))"
    ));
    spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"))
}

fn emit_polyline3(spf: &mut Spf, points: &[Vec3]) -> i64 {
    let ids = points
        .iter()
        .map(|p| {
            spf.emit(&format!(
                "IFCCARTESIANPOINT(({},{},{}))",
                r(p[0]),
                r(p[1]),
                r(p[2])
            ))
        })
        .collect::<Vec<_>>();
    let refs = ids
        .iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(",");
    spf.emit(&format!("IFCPOLYLINE(({refs}))"))
}

/// The 2D cut profile of a `box` Boolean tool in its own u-v plane: a `2hu × 2hv` rectangle centred at the
/// origin, with the single re-entrant corner (at +u, on the `vsign` side) rounded by `rad` when given — so a
/// cope removes the true filleted notch, never a square over-cut. Returns an `IfcArbitraryClosedProfileDef`
/// (fillet, via an `IfcIndexedPolyCurve` with explicit line + arc segments) or an `IfcRectangleProfileDef`
/// (square). (Codex plan-review R2 #9 / R3 #9.)
fn emit_box_cut_profile(
    spf: &mut Spf,
    pos2d: i64,
    hu: f64,
    hv: f64,
    reentrant: Option<(f64, i64)>,
    name: &str,
) -> i64 {
    if let Some((rad, vsign)) = reentrant
        && rad > 0.0
    {
        let sy = if vsign >= 0 { 1.0 } else { -1.0 };
        let vy = sy * hv; // the rounded corner's y (top or bottom on the +u edge)
        let cx = hu - rad; // arc centre
        let cy = vy - sy * rad;
        let frac = std::f64::consts::FRAC_1_SQRT_2;
        let mid = (cx + rad * frac, cy + sy * rad * frac); // arc midpoint (45° toward the corner)
        let far_bl = (-hu, -hv);
        let far_tl = (-hu, hv);
        // Walk the outline CCW; the arc replaces exactly the rounded corner, with the tangent points on
        // the +u edge and the horizontal (vy) edge.
        let (pts, segs): (Vec<(f64, f64)>, &str) = if sy > 0.0 {
            (
                vec![
                    far_bl,
                    (hu, -hv),
                    (hu, vy - rad),
                    mid,
                    (hu - rad, vy),
                    far_tl,
                ],
                "IFCLINEINDEX((1,2)),IFCLINEINDEX((2,3)),IFCARCINDEX((3,4,5)),IFCLINEINDEX((5,6)),IFCLINEINDEX((6,1))",
            )
        } else {
            (
                vec![
                    far_bl,
                    (hu - rad, -hv),
                    mid,
                    (hu, -hv + rad),
                    (hu, hv),
                    far_tl,
                ],
                "IFCLINEINDEX((1,2)),IFCARCINDEX((2,3,4)),IFCLINEINDEX((4,5)),IFCLINEINDEX((5,6)),IFCLINEINDEX((6,1))",
            )
        };
        let coords = pts
            .iter()
            .map(|(x, y)| format!("({},{})", r(*x), r(*y)))
            .collect::<Vec<_>>()
            .join(",");
        let plist = spf.emit(&format!("IFCCARTESIANPOINTLIST2D(({coords}))"));
        let curve = spf.emit(&format!("IFCINDEXEDPOLYCURVE(#{plist},({segs}),.F.)"));
        return spf.emit(&format!(
            "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{curve})",
            s_lit(name)
        ));
    }
    spf.emit(&format!(
        "IFCRECTANGLEPROFILEDEF(.AREA.,{},#{pos2d},{},{})",
        s_lit(name),
        r(2.0 * hu),
        r(2.0 * hv)
    ))
}

struct FastenerSweep {
    start: Vec3,
    axis: Vec3,
    length: f64,
    bounding_diagonal: f64,
    profile: i64,
}

fn emit_fastener_sweep(spf: &mut Spf, el: &Value, pos2d: i64) -> Option<FastenerSweep> {
    let kind = el.get("kind").and_then(Value::as_str)?;
    let (start, axis, length, cross_section_diameter, profile) =
        if matches!(kind, "rod" | "bolt-shank") {
            let axis_obj = el.get("axis")?.as_object()?;
            let from = vec3(axis_obj.get("from"))?;
            let to = vec3(axis_obj.get("to"))?;
            let delta = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
            let axis = normalized3(delta)?;
            let length = length3(delta);
            let diameter = pos(el.get("diameterMm"))?;
            let circle = spf.emit(&format!("IFCCIRCLE(#{pos2d},{})", r(diameter / 2.0)));
            let profile = spf.emit(&format!(
                "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{circle})",
                s_lit(label(el))
            ));
            (from, axis, length, diameter, profile)
        } else {
            let center = vec3(el.get("center"))?;
            let axis = vec3(el.get("axis")).and_then(normalized3)?;
            let length = pos(el.get("thicknessMm"))?;
            let start = add3(center, scale3(axis, -length / 2.0));
            if kind == "washer" {
                let outer_d = pos(el.get("outerDiameterMm"))?;
                let inner_d = pos(el.get("innerDiameterMm"))?;
                if inner_d >= outer_d {
                    return None;
                }
                let outer = spf.emit(&format!("IFCCIRCLE(#{pos2d},{})", r(outer_d / 2.0)));
                let inner = spf.emit(&format!("IFCCIRCLE(#{pos2d},{})", r(inner_d / 2.0)));
                let profile = spf.emit(&format!(
                    "IFCARBITRARYPROFILEDEFWITHVOIDS(.AREA.,{},#{outer},(#{inner}))",
                    s_lit(label(el))
                ));
                (start, axis, length, outer_d, profile)
            } else {
                let af = pos(el.get("acrossFlatsMm"))?;
                let phase = el.get("phaseRad").and_then(Value::as_f64).unwrap_or(0.0);
                let radius = af / 3.0_f64.sqrt();
                let points = (0..6)
                    .map(|i| {
                        let a = phase + i as f64 * std::f64::consts::PI / 3.0;
                        [radius * a.cos(), radius * a.sin()]
                    })
                    .collect::<Vec<_>>();
                let outer = emit_polyline2(spf, &points, true);
                let profile = spf.emit(&format!(
                    "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{outer})",
                    s_lit(label(el))
                ));
                (start, axis, length, radius * 2.0, profile)
            }
        };
    Some(FastenerSweep {
        start,
        axis,
        length,
        bounding_diagonal: (length.powi(2) + 2.0 * cross_section_diameter.powi(2)).sqrt(),
        profile,
    })
}

fn mesh_bounding_diagonal(el: &Value) -> Option<f64> {
    let positions = el.get("positions")?.as_array()?;
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut bounded = false;
    for point in positions.chunks_exact(3) {
        bounded = true;
        for axis in 0..3 {
            let value = point[axis].as_f64()?;
            min[axis] = min[axis].min(value);
            max[axis] = max[axis].max(value);
        }
    }
    // No complete triple is no bounding box, so say so rather than measuring the
    // untouched seeds: `max - min` on those is `-inf`, whose square is `+inf`, and the
    // caller would record an INFINITE half-span for the product. `emit_mesh` refuses a
    // mesh under three points before this is asked for, so nothing reaches it today —
    // but a second caller would inherit the trap. (Codex review, #586.)
    if !bounded {
        return None;
    }
    Some(
        (0..3)
            .map(|axis| (max[axis] - min[axis]).powi(2))
            .sum::<f64>()
            .sqrt(),
    )
}

fn emit_positioned_sweep(
    spf: &mut Spf,
    sweep: &FastenerSweep,
    dir_z: i64,
    style: Option<i64>,
) -> i64 {
    let position = emit_axis2_placement3d(spf, sweep.start, sweep.axis, axis_ref_dir(sweep.axis));
    let solid = spf.emit(&format!(
        "IFCEXTRUDEDAREASOLID(#{},#{position},#{dir_z},{})",
        sweep.profile,
        r(sweep.length)
    ));
    if let Some(st) = style {
        spf.emit(&format!("IFCSTYLEDITEM(#{solid},(#{st}),$)"));
    }
    solid
}

fn receipt_row(id: &str, kind: &str, status: &str) -> serde_json::Map<String, Value> {
    let mut row = serde_json::Map::new();
    row.insert("id".into(), Value::String(id.to_string()));
    row.insert("kind".into(), Value::String(kind.to_string()));
    row.insert("status".into(), Value::String(status.to_string()));
    row
}

/// An element's own label property set (`meta.properties`, validated in `validate_element_labels`):
/// one `IfcPropertySet` of `IfcLabel` values on the element. Shared by members and extrusions so the
/// two carry labels through exactly one code path.
fn emit_label_property_set(
    spf: &mut Spf,
    elem: i64,
    elid: &str,
    set_name: &str,
    properties: &BTreeMap<&str, &str>,
) {
    let refs: Vec<String> = properties
        .iter()
        .map(|(key, value)| {
            let id = spf.emit(&format!(
                "IFCPROPERTYSINGLEVALUE({},$,IFCLABEL({}),$)",
                s_lit(key),
                s_lit(value)
            ));
            format!("#{id}")
        })
        .collect();
    let pset = spf.emit(&format!(
        "IFCPROPERTYSET({},$,{},$,({}))",
        s_lit(&record_guid("element-property-set", elid)),
        s_lit(set_name),
        refs.join(",")
    ));
    spf.emit(&format!(
        "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{elem}),#{pset})",
        s_lit(&record_guid("element-property-set-relation", elid))
    ));
}

fn member_weights(el: &Value, id: &str) -> Result<Quantities, AwareError> {
    parse_quantities(
        el.get("quantities"),
        &[
            ("grossWeightKg", "GrossWeight", QuantityMeasure::WeightKg),
            ("netWeightKg", "NetWeight", QuantityMeasure::WeightKg),
        ],
        "a member",
    )
    .map_err(|why| AwareError::Validation(format!("ifc write: member `{id}`: {why}")))
}

fn emit_quantities(
    spf: &mut Spf,
    shared: &mut ExtrusionShared,
    elem: i64,
    elid: &str,
    set_name: &str,
    quantities: &Quantities,
) {
    let mut refs = Vec::with_capacity(quantities.len());
    for (ifc_name, measure, value) in quantities {
        let line = match measure {
            QuantityMeasure::LengthMm => {
                format!("IFCQUANTITYLENGTH({},$,$,{},$)", s_lit(ifc_name), r(*value))
            }
            QuantityMeasure::AreaM2 => {
                format!("IFCQUANTITYAREA({},$,$,{},$)", s_lit(ifc_name), r(*value))
            }
            QuantityMeasure::VolumeM3 => {
                format!("IFCQUANTITYVOLUME({},$,$,{},$)", s_lit(ifc_name), r(*value))
            }
            QuantityMeasure::WeightKg => {
                let kg = *shared
                    .kilogram
                    .get_or_insert_with(|| spf.emit("IFCSIUNIT(*,.MASSUNIT.,.KILO.,.GRAM.)"));
                format!(
                    "IFCQUANTITYWEIGHT({},$,#{kg},{},$)",
                    s_lit(ifc_name),
                    r(*value)
                )
            }
        };
        refs.push(format!("#{}", spf.emit(&line)));
    }
    let qto = spf.emit(&format!(
        "IFCELEMENTQUANTITY({},$,{},$,$,({}))",
        s_lit(&record_guid("element-quantities", elid)),
        s_lit(set_name),
        refs.join(",")
    ));
    spf.emit(&format!(
        "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{elem}),#{qto})",
        s_lit(&record_guid("element-quantities-relation", elid))
    ));
}

/// Shared entities for extrusions and member quantities, created on first use.
#[derive(Default)]
struct ExtrusionShared {
    /// `IfcGeometricRepresentationSubContext('Axis', …)` for wall and footing axes.
    axis_context: Option<i64>,
    /// `IfcSIUnit` kilogram, for `IfcQuantityWeight` (the file's unit assignment has no mass unit).
    kilogram: Option<i64>,
}

/// What `emit_extrusion` wrote, for the receipt.
struct EmittedExtrusion {
    elem: i64,
    entity: &'static str,
    gid: String,
    description: bool,
    property_set: Option<String>,
}

/// Emit a validated `extrusion` (#3296 S3): `IfcWall` / `IfcSlab` / `IfcFooting` /
/// `IfcBuildingElementProxy` placed by its frame (Z = normal, X = uDir), a `Body` of one
/// `IfcExtrudedAreaSolid` per item (an `IfcArbitraryClosedProfileDef` or, with holes,
/// `IfcArbitraryProfileDefWithVoids` over `IfcPolyline`s, positioned at `fromMm` and extruded along
/// local +Z by `depthMm`), an `Axis` `Curve2D` polyline for a wall or footing that declares one,
/// `LoadBearing` in the class's common set, the class's base quantities, and the element's own
/// labels through the member label path.
#[allow(clippy::too_many_arguments)]
fn emit_extrusion(
    spf: &mut Spf,
    shared: &mut ExtrusionShared,
    el: &Value,
    elid: &str,
    ext: &Extrusion,
    ctx: i64,
    parent: i64,
    extrude_pos: i64,
    dir_z: i64,
    style: Option<i64>,
) -> EmittedExtrusion {
    let place = emit_axis_placement(spf, ext.frame.origin, ext.frame.normal, ext.frame.u, parent);
    let name = label(el);
    let mut solids = Vec::with_capacity(ext.items.len());
    for (index, item) in ext.items.iter().enumerate() {
        let outer = emit_polyline2(spf, &item.rings.outer, true);
        // The profile is named by its item alone: the element's own name (up to 255 bytes) already
        // names the product, and appending to it could exceed IfcLabel's 255-byte limit.
        let profile_name = format!("item {index}");
        let profile = if item.rings.holes.is_empty() {
            spf.emit(&format!(
                "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{outer})",
                s_lit(&profile_name)
            ))
        } else {
            let inner: Vec<String> = item
                .rings
                .holes
                .iter()
                .map(|hole| format!("#{}", emit_polyline2(spf, hole, true)))
                .collect();
            spf.emit(&format!(
                "IFCARBITRARYPROFILEDEFWITHVOIDS(.AREA.,{},#{outer},({}))",
                s_lit(&profile_name),
                inner.join(",")
            ))
        };
        let position = if item.from_mm == 0.0 {
            extrude_pos
        } else {
            let start = spf.emit(&format!("IFCCARTESIANPOINT((0.,0.,{}))", r(item.from_mm)));
            spf.emit(&format!("IFCAXIS2PLACEMENT3D(#{start},$,$)"))
        };
        let solid = spf.emit(&format!(
            "IFCEXTRUDEDAREASOLID(#{profile},#{position},#{dir_z},{})",
            r(item.depth_mm)
        ));
        if let Some(st) = style {
            spf.emit(&format!("IFCSTYLEDITEM(#{solid},(#{st}),$)"));
        }
        solids.push(format!("#{solid}"));
    }
    let body = spf.emit(&format!(
        "IFCSHAPEREPRESENTATION(#{ctx},'Body','SweptSolid',({}))",
        solids.join(",")
    ));
    let mut representations = Vec::with_capacity(2);
    if let Some((u0, u1)) = ext.axis {
        let axis_ctx = *shared.axis_context.get_or_insert_with(|| {
            spf.emit(&format!(
                "IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Axis','Model',*,*,*,*,#{ctx},$,.GRAPH_VIEW.,$)"
            ))
        });
        let line = emit_polyline2(spf, &[[u0, 0.0], [u1, 0.0]], false);
        representations.push(format!(
            "#{}",
            spf.emit(&format!(
                "IFCSHAPEREPRESENTATION(#{axis_ctx},'Axis','Curve2D',(#{line}))"
            ))
        ));
    }
    representations.push(format!("#{body}"));
    let pds = spf.emit(&format!(
        "IFCPRODUCTDEFINITIONSHAPE($,$,({}))",
        representations.join(",")
    ));

    let (entity, ifc_entity) = match ext.class {
        Some(ExtrusionClass::Wall) => ("IfcWall", "IFCWALL"),
        Some(ExtrusionClass::Slab) => ("IfcSlab", "IFCSLAB"),
        Some(ExtrusionClass::Footing) => ("IfcFooting", "IFCFOOTING"),
        None => ("IfcBuildingElementProxy", "IFCBUILDINGELEMENTPROXY"),
    };
    let meta = el.get("meta").and_then(Value::as_object);
    let description = meta
        .and_then(|m| m.get("description"))
        .and_then(Value::as_str);
    let property_set = meta
        .and_then(|m| m.get("properties"))
        .and_then(property_set_of);
    let gid = record_guid("element", elid);
    let elem = spf.emit(&format!(
        "{ifc_entity}({},$,{},{},{},#{place},#{pds},$,{})",
        s_lit(&gid),
        s_lit(name),
        description.map_or_else(|| "$".to_string(), s_lit),
        ext.object_type
            .as_deref()
            .map_or_else(|| "$".to_string(), s_lit),
        ext.predefined_type
            .as_deref()
            .map_or_else(|| "$".to_string(), |t| format!(".{t}."))
    ));

    if let (Some(class), Some(flag)) = (ext.class, ext.load_bearing) {
        let value = spf.emit(&format!(
            "IFCPROPERTYSINGLEVALUE('LoadBearing',$,IFCBOOLEAN({}),$)",
            if flag { ".T." } else { ".F." }
        ));
        let pset = spf.emit(&format!(
            "IFCPROPERTYSET({},$,{},$,(#{value}))",
            s_lit(&record_guid("element-common-set", elid)),
            s_lit(common_property_set_name(class))
        ));
        spf.emit(&format!(
            "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{elem}),#{pset})",
            s_lit(&record_guid("element-common-set-relation", elid))
        ));
    }
    if let Some(class) = ext.class
        && !ext.quantities.is_empty()
    {
        emit_quantities(
            spf,
            shared,
            elem,
            elid,
            quantity_set_name(class),
            &ext.quantities,
        );
    }
    if let Some((set_name, properties)) = &property_set {
        emit_label_property_set(spf, elem, elid, set_name, properties);
    }
    EmittedExtrusion {
        elem,
        entity,
        gid,
        description: description.is_some(),
        property_set: property_set.map(|(set_name, _)| set_name.to_string()),
    }
}

fn bolt_component_ids(instance: &Value) -> Vec<&str> {
    let mut ids = Vec::new();
    for field in ["shankId", "headId"] {
        if let Some(id) = instance.get(field).and_then(Value::as_str) {
            ids.push(id);
        }
    }
    for field in ["nutIds", "washerIds"] {
        if let Some(values) = instance.get(field).and_then(Value::as_array) {
            ids.extend(values.iter().filter_map(Value::as_str));
        }
    }
    ids
}

fn mechanical_semantics(el: &Value) -> (String, &'static str) {
    let role = el
        .get("fastener")
        .or_else(|| el.get("fastenerSemantics"))
        .or_else(|| el.get("profile"))
        .and_then(Value::as_object)
        .and_then(|o| o.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "washer" => ("Washer".into(), ".USERDEFINED."),
        "bolt-head" => ("Bolt head".into(), ".USERDEFINED."),
        "nut" => match role.as_str() {
            "leveling-nut" | "leveling nut" => ("Leveling nut".into(), ".USERDEFINED."),
            "anchor-nut" | "anchor nut" => ("Anchor nut".into(), ".USERDEFINED."),
            "nut" => ("Nut".into(), ".USERDEFINED."),
            _ => ("Hex fastener".into(), ".USERDEFINED."),
        },
        "rod" | "bolt-shank" => match role.as_str() {
            "anchor" | "anchor-rod" | "anchor-bolt" | "anchorbolt" => {
                ("Anchor bolt".into(), ".ANCHORBOLT.")
            }
            "bolt" | "shear-bolt" | "shear bolt" | "bolt-shank" => ("Bolt".into(), ".BOLT."),
            _ if kind == "bolt-shank" => ("Bolt".into(), ".BOLT."),
            _ => ("Round fastener".into(), ".NOTDEFINED."),
        },
        _ => ("Mechanical fastener".into(), ".NOTDEFINED."),
    }
}

/// The result of building an IFC document (pure — no IO).
struct BuildResult {
    doc: String,
    members: usize,
    columns: i64,
    beams: i64,
    meshes: i64,
    /// `kind:"extrusion"` elements written (walls, slabs, footings and generic shapes).
    extrusions: i64,
    profiles: BTreeMap<String, i64>,
    /// Neutral, deterministic (scene-order) warnings for elements whose PRESENT `xsection` was
    /// rejected and fell back to a rectangle. Empty for generic/rect scenes.
    warnings: Vec<(String, String)>,
    /// Finished warning rows about groove welds. Empty for a scene without one.
    weld_warnings: Vec<Value>,
    emitted: Vec<Value>,
    failed: Vec<Value>,
    unsupported: Vec<Value>,
    property_receipts: Vec<Value>,
    project_fit: Option<Vec<Value>>,
}

/// Build the full IFC4 SPF document from a scene object. Pure (no IO) so it is directly unit-testable.
fn try_build_ifc(scene: &Value) -> Result<BuildResult, AwareError> {
    let prepared = edge_prep::resolve(scene, false).map_err(|error| {
        AwareError::Validation(format!(
            "ifc write: `scene.{}` {}",
            error.path, error.message
        ))
    })?;
    let meta = scene.get("meta").and_then(Value::as_object);
    let proj_name = meta
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("Model");
    // Bind the artifact to the exact exported scene so a stale IFC with matching ids cannot pass
    // reconciliation — FloLess re-checks these against the scene it sent. (Codex plan-review R4 #1.)
    let source_id = meta
        .and_then(|m| m.get("sourceId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let scene_hash = meta
        .and_then(|m| m.get("sceneHash"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let mut spf = Spf::new();
    let mut project_fit = Vec::new();
    let project_meta = project_info::object(&scene["meta"], "project", &mut project_fit);
    let project_data = project_info::object(project_meta, "project", &mut project_fit);
    let site_data = project_info::object(project_meta, "site", &mut project_fit);
    let building_data = project_info::object(project_meta, "building", &mut project_fit);
    let parties = project_info::object(project_meta, "parties", &mut project_fit);

    // ── Phase 1: shared geometry primitives + the spatial spine ──
    let origin3d = spf.emit("IFCCARTESIANPOINT((0.,0.,0.))");
    let dir_z = spf.emit("IFCDIRECTION((0.,0.,1.))");
    let dir_x = spf.emit("IFCDIRECTION((1.,0.,0.))");
    let world_axes = spf.emit(&format!(
        "IFCAXIS2PLACEMENT3D(#{origin3d},#{dir_z},#{dir_x})"
    ));
    let ctx = spf.emit(&format!(
        "IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,{:.1E},#{world_axes},$)",
        crate::render::section_outline::TOLERANCE
    ));
    let origin2d = spf.emit("IFCCARTESIANPOINT((0.,0.))");
    let pos2d = spf.emit(&format!("IFCAXIS2PLACEMENT2D(#{origin2d},$)"));
    let extrude_pos = spf.emit(&format!("IFCAXIS2PLACEMENT3D(#{origin3d},$,$)"));
    let unit_l = spf.emit("IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.)");
    let unit_a = spf.emit("IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.)");
    let unit_v = spf.emit("IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.)");
    let units = spf.emit(&format!(
        "IFCUNITASSIGNMENT((#{unit_l},#{unit_a},#{unit_v}))"
    ));
    let world_place = spf.emit(&format!("IFCLOCALPLACEMENT($,#{world_axes})"));
    let [name, description, object_type, long_name, phase] =
        ["name", "description", "objectType", "longName", "phase"].map(|key| {
            project_info::field(project_data, key, "project", &mut project_fit).unwrap_or_else(
                || {
                    if key == "name" {
                        s_lit(proj_name)
                    } else {
                        "$".into()
                    }
                },
            )
        });
    let g = guid(spf.id);
    let project = spf.emit(&format!(
        "IFCPROJECT({},$,{name},{description},{object_type},{long_name},{phase},(#{ctx}),#{units})",
        s_lit(&g)
    ));
    if !source_id.is_empty() || !scene_hash.is_empty() {
        let p_src = spf.emit(&format!(
            "IFCPROPERTYSINGLEVALUE('sourceId',$,IFCIDENTIFIER({}),$)",
            s_lit(source_id)
        ));
        let p_scn = spf.emit(&format!(
            "IFCPROPERTYSINGLEVALUE('sceneHash',$,IFCIDENTIFIER({}),$)",
            s_lit(scene_hash)
        ));
        let g = guid(spf.id);
        let pset = spf.emit(&format!(
            "IFCPROPERTYSET({},$,'Pset_AWARE_ExportIdentity',$,(#{p_src},#{p_scn}))",
            s_lit(&g)
        ));
        let g = guid(spf.id);
        spf.emit(&format!(
            "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{project}),#{pset})",
            s_lit(&g)
        ));
    }
    // A caller's own project-level properties (`meta.project_properties`, validated in
    // `validate_scene`): one more set on the project, written only when sent, so a scene without it
    // keeps every `#n` and byte it had.
    if let Some((set_name, properties)) = meta.and_then(project_properties_of) {
        let refs: Vec<String> = properties
            .iter()
            .map(|(key, value)| {
                let id = spf.emit(&format!(
                    "IFCPROPERTYSINGLEVALUE({},$,IFCLABEL({}),$)",
                    s_lit(key),
                    s_lit(value)
                ));
                format!("#{id}")
            })
            .collect();
        let g = guid(spf.id);
        let pset = spf.emit(&format!(
            "IFCPROPERTYSET({},$,{},$,({}))",
            s_lit(&g),
            s_lit(set_name),
            refs.join(",")
        ));
        let g = guid(spf.id);
        spf.emit(&format!(
            "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{project}),#{pset})",
            s_lit(&g)
        ));
    }
    let spatial_fields =
        |spf: &mut Spf, block, prefix, default_name: &str, fit: &mut Vec<Value>| {
            let name = project_info::field(block, "name", prefix, fit)
                .unwrap_or_else(|| s_lit(default_name));
            let description = project_info::field(block, "description", prefix, fit)
                .unwrap_or_else(|| "$".into());
            let address = project_info::address(spf, block, prefix, fit);
            (name, description, address)
        };
    let (name, description, address) =
        spatial_fields(&mut spf, site_data, "site", "Site", &mut project_fit);
    let g = guid(spf.id);
    let site = spf.emit(&format!(
        "IFCSITE({},$,{name},{description},$,#{world_place},$,$,.ELEMENT.,$,$,$,$,{address})",
        s_lit(&g)
    ));
    let site_place = spf.emit(&format!("IFCLOCALPLACEMENT(#{world_place},#{world_axes})"));
    let (name, description, address) = spatial_fields(
        &mut spf,
        building_data,
        "building",
        "Building",
        &mut project_fit,
    );
    let g = guid(spf.id);
    let building = spf.emit(&format!(
        "IFCBUILDING({},$,{name},{description},$,#{site_place},$,$,.ELEMENT.,$,$,{address})",
        s_lit(&g)
    ));
    let bldg_place = spf.emit(&format!("IFCLOCALPLACEMENT(#{site_place},#{world_axes})"));
    let g = guid(spf.id);
    let storey = spf.emit(&format!(
        "IFCBUILDINGSTOREY({},$,'Storey',$,$,#{bldg_place},$,$,.ELEMENT.,0.)",
        s_lit(&g)
    ));
    let g = guid(spf.id);
    spf.emit(&format!(
        "IFCRELAGGREGATES({},$,$,$,#{project},(#{site}))",
        s_lit(&g)
    ));
    let g = guid(spf.id);
    spf.emit(&format!(
        "IFCRELAGGREGATES({},$,$,$,#{site},(#{building}))",
        s_lit(&g)
    ));
    let g = guid(spf.id);
    spf.emit(&format!(
        "IFCRELAGGREGATES({},$,$,$,#{building},(#{storey}))",
        s_lit(&g)
    ));

    // group -> colour (first-seen wins on a duplicate key).
    let mut group_colors: BTreeMap<String, String> = BTreeMap::new();
    if let Some(groups) = scene.get("groups").and_then(Value::as_array) {
        for go in groups {
            if let (Some(k), Some(c)) = (
                go.get("key").and_then(Value::as_str),
                go.get("color").and_then(Value::as_str),
            ) {
                group_colors
                    .entry(k.to_string())
                    .or_insert_with(|| c.to_string());
            }
        }
    }

    let empty: Vec<Value> = Vec::new();
    let elements = scene
        .get("elements")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let element_by_id = elements
        .iter()
        .filter_map(|element| {
            element
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), element))
        })
        .collect::<BTreeMap<_, _>>();
    let mut grouped_fastener_component_ids = BTreeSet::new();
    if let Some(operations) = scene.get("operations").and_then(Value::as_array) {
        for op in operations
            .iter()
            .filter(|op| op.get("kind").and_then(Value::as_str) == Some("bolt-array"))
        {
            if let Some(instances) = op.get("instances").and_then(Value::as_array) {
                for instance in instances {
                    grouped_fastener_component_ids.extend(
                        bolt_component_ids(instance)
                            .into_iter()
                            .map(ToOwned::to_owned),
                    );
                }
            }
        }
    }

    // Pre-scan for the distinct colours + materials actually used (deterministic BTreeMap order).
    let mut colors: BTreeMap<String, (f64, f64, f64)> = BTreeMap::new();
    let mut materials: BTreeMap<String, String> = BTreeMap::new();
    for el in elements {
        if let Some((hk, rgb)) = resolve_color(el, &group_colors) {
            colors.entry(hk).or_insert(rgb);
        }
        if let Some((mk, disp)) = resolve_material(el) {
            materials.entry(mk).or_insert(disp);
        }
    }

    // ── Phase 2a: shared, deduped colour styles ──
    let mut color_style: BTreeMap<String, i64> = BTreeMap::new();
    for (hk, (cr, cg, cb)) in &colors {
        let rgb = spf.emit(&format!("IFCCOLOURRGB($,{},{},{})", r(*cr), r(*cg), r(*cb)));
        let shade = spf.emit(&format!("IFCSURFACESTYLESHADING(#{rgb},$)"));
        let style = spf.emit(&format!("IFCSURFACESTYLE($,.BOTH.,(#{shade}))"));
        color_style.insert(hk.clone(), style);
    }
    // ── Phase 2b: shared, deduped materials ──
    let mut mat_id: BTreeMap<String, i64> = BTreeMap::new();
    for (mk, disp) in &materials {
        let mid = spf.emit(&format!("IFCMATERIAL({},$,$)", s_lit(disp)));
        mat_id.insert(mk.clone(), mid);
    }

    // ── Phase 3: one IFC element per scene element ──
    let mut elem_ids: Vec<i64> = Vec::new();
    let mut columns = 0i64;
    let mut beams = 0i64;
    let mut meshes = 0i64;
    let mut extrusions = 0i64;
    let mut extrusion_shared = ExtrusionShared::default();
    let mut profile_counts: BTreeMap<String, i64> = BTreeMap::new();
    let mut mat_members: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut warnings: Vec<(String, String)> = Vec::new();
    let mut emitted: Vec<Value> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    let mut unsupported: Vec<Value> = Vec::new();
    let mut product_by_id: BTreeMap<String, i64> = BTreeMap::new();
    let mut hole_targets = BTreeMap::new();
    let mut weld_warnings: Vec<Value> = Vec::new();
    let prepared_site = edge_prep_ifc::Site {
        ctx,
        building: bldg_place,
    };

    for (element_index, el) in elements.iter().enumerate() {
        let elid = el
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let style =
            resolve_color(el, &group_colors).and_then(|(hk, _)| color_style.get(&hk).copied());
        let matkey = resolve_material(el).map(|(mk, _)| mk);

        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("member");
        if kind == "assembly" || grouped_fastener_component_ids.contains(&elid) {
            continue;
        }
        if !matches!(
            kind,
            "member"
                | "line"
                | "box"
                | "plate"
                | "rod"
                | "bolt-shank"
                | "washer"
                | "nut"
                | "bolt-head"
                | "mesh"
                | "extrusion"
        ) {
            let mut row = receipt_row(&elid, kind, "unsupported");
            row.insert(
                "code".into(),
                Value::String("unsupported-element-kind".into()),
            );
            row.insert(
                "message".into(),
                Value::String(format!(
                    "element kind '{kind}' is not supported by ifc.write"
                )),
            );
            unsupported.push(Value::Object(row));
            continue;
        }
        if kind == "extrusion" {
            // Validated in alidate_scene; parsed again here so the writer reads exactly what the
            // validator accepted, never a second interpretation of the raw JSON.
            let Some(ext) = el.as_object().and_then(|o| parse_extrusion(o).ok()) else {
                continue;
            };
            let written = emit_extrusion(
                &mut spf,
                &mut extrusion_shared,
                el,
                &elid,
                &ext,
                ctx,
                bldg_place,
                extrude_pos,
                dir_z,
                style,
            );
            elem_ids.push(written.elem);
            product_by_id.insert(elid.clone(), written.elem);
            extrusions += 1;
            *profile_counts
                .entry(
                    ext.class
                        .map_or("EXTRUSION", |class| match class {
                            ExtrusionClass::Wall => "WALL",
                            ExtrusionClass::Slab => "SLAB",
                            ExtrusionClass::Footing => "FOOTING",
                        })
                        .to_string(),
                )
                .or_insert(0) += 1;
            if let Some(mk) = matkey {
                mat_members.entry(mk).or_default().push(written.elem);
            }
            let mut row = receipt_row(&elid, kind, "emitted");
            row.insert("ifcGuid".into(), Value::String(written.gid));
            row.insert("entityType".into(), Value::String(written.entity.into()));
            row.insert("items".into(), Value::from(ext.items.len() as u64));
            if written.description {
                row.insert("description".into(), Value::Bool(true));
            }
            if let Some(set_name) = written.property_set {
                row.insert("propertySet".into(), Value::String(set_name));
            }
            emitted.push(Value::Object(row));
            continue;
        }
        if kind == "plate" {
            let Some(frame) = el.get("frame").and_then(Value::as_object) else {
                continue;
            };
            let Some(origin) = vec3(frame.get("origin")) else {
                continue;
            };
            let Some(u) = vec3(frame.get("uDir")).and_then(normalized3) else {
                continue;
            };
            let Some(_v) = vec3(frame.get("vDir")).and_then(normalized3) else {
                continue;
            };
            let Some(normal) = vec3(frame.get("normal")).and_then(normalized3) else {
                continue;
            };
            let Some(thickness) = pos(el.get("thicknessMm")) else {
                continue;
            };
            let Some(outline) = el.get("outline").and_then(Value::as_array) else {
                continue;
            };
            let outline = outline
                .iter()
                .filter_map(|point| vec2(Some(point)))
                .collect::<Vec<_>>();
            if outline.len() < 3 {
                continue;
            }
            let outer = emit_polyline2(&mut spf, &outline, true);
            let mut inner_curves = Vec::new();
            if let Some(holes) = el.get("holes").and_then(Value::as_array) {
                for hole in holes {
                    let Some([x, y]) = vec2(hole.get("center")) else {
                        continue;
                    };
                    let Some(diameter) = pos(hole.get("diameterMm")) else {
                        continue;
                    };
                    let hp = spf.emit(&format!("IFCCARTESIANPOINT(({},{}))", r(x), r(y)));
                    let ha = spf.emit(&format!("IFCAXIS2PLACEMENT2D(#{hp},$)"));
                    inner_curves.push(spf.emit(&format!("IFCCIRCLE(#{ha},{})", r(diameter / 2.0))));
                }
            }
            let profile_name = format!("{} profile", label(el));
            let profile = if inner_curves.is_empty() {
                spf.emit(&format!(
                    "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{outer})",
                    s_lit(&profile_name)
                ))
            } else {
                let refs = inner_curves
                    .iter()
                    .map(|id| format!("#{id}"))
                    .collect::<Vec<_>>()
                    .join(",");
                spf.emit(&format!(
                    "IFCARBITRARYPROFILEDEFWITHVOIDS(.AREA.,{},#{outer},({refs}))",
                    s_lit(&profile_name)
                ))
            };
            let start = add3(origin, scale3(normal, -thickness / 2.0));
            let place = emit_axis_placement(&mut spf, start, normal, u, bldg_place);
            let pds = emit_body(&mut spf, profile, thickness, ctx, extrude_pos, dir_z, style);
            let gid = record_guid("element", &elid);
            let elem = spf.emit(&format!(
                "IFCPLATE({},$,{},$,$,#{place},#{pds},$,$)",
                s_lit(&gid),
                s_lit(label(el))
            ));
            elem_ids.push(elem);
            product_by_id.insert(elid.clone(), elem);
            let extent = outline
                .iter()
                .map(|[x, y]| x.hypot(*y).hypot(thickness / 2.))
                .fold(0., f64::max);
            hole_targets.insert(
                elid.clone(),
                Target::Plate {
                    origin,
                    normal,
                    thickness,
                    extent,
                },
            );
            *profile_counts.entry("PLATE".into()).or_insert(0) += 1;
            if let Some(mk) = matkey {
                mat_members.entry(mk).or_default().push(elem);
            }
            let mut row = receipt_row(&elid, kind, "emitted");
            row.insert("ifcGuid".into(), Value::String(gid.clone()));
            row.insert("entityType".into(), Value::String("IfcPlate".into()));
            emitted.push(Value::Object(row));
            if let Some(holes) = el.get("holes").and_then(Value::as_array) {
                for hole in holes {
                    let hid = hole.get("id").and_then(Value::as_str).unwrap_or("");
                    let mut row = receipt_row(hid, "hole", "emitted");
                    row.insert("realizedBy".into(), Value::String(elid.clone()));
                    row.insert("ifcGuid".into(), Value::String(gid.clone()));
                    emitted.push(Value::Object(row));
                }
            }
            if let Some(body) = prepared.plate(element_index) {
                edge_prep_ifc::emit_preparations(
                    &mut spf,
                    prepared_site,
                    body,
                    elem,
                    &mut emitted,
                    &mut unsupported,
                );
            }
            continue;
        }

        if matches!(kind, "rod" | "bolt-shank" | "washer" | "nut" | "bolt-head") {
            let Some(sweep) = emit_fastener_sweep(&mut spf, el, pos2d) else {
                continue;
            };
            let place = emit_axis_placement(
                &mut spf,
                sweep.start,
                sweep.axis,
                axis_ref_dir(sweep.axis),
                bldg_place,
            );
            let pds = emit_body(
                &mut spf,
                sweep.profile,
                sweep.length,
                ctx,
                extrude_pos,
                dir_z,
                style,
            );
            let (object_type, predefined) = mechanical_semantics(el);
            let gid = record_guid("element", &elid);
            let elem = spf.emit(&format!(
                "IFCMECHANICALFASTENER({},$,{},$,{},#{place},#{pds},$,$,$,{predefined})",
                s_lit(&gid),
                s_lit(label(el)),
                s_lit(&object_type)
            ));
            elem_ids.push(elem);
            product_by_id.insert(elid.clone(), elem);
            hole_targets.insert(
                elid.clone(),
                Target::Bounds(sweep.bounding_diagonal.max(1.0)),
            );
            *profile_counts.entry(kind.to_ascii_uppercase()).or_insert(0) += 1;
            if let Some(mk) = matkey {
                mat_members.entry(mk).or_default().push(elem);
            }
            let mut row = receipt_row(&elid, kind, "emitted");
            row.insert("ifcGuid".into(), Value::String(gid));
            row.insert(
                "entityType".into(),
                Value::String("IfcMechanicalFastener".into()),
            );
            emitted.push(Value::Object(row));
            continue;
        }

        // A tessellated mesh element (e.g. an imported connection).
        let is_mesh =
            el.get("kind").and_then(Value::as_str) == Some("mesh") || el.get("positions").is_some();
        if is_mesh {
            if let Some(elem) = emit_mesh(&mut spf, el, bldg_place, ctx, style) {
                elem_ids.push(elem);
                product_by_id.insert(elid.clone(), elem);
                if let Some(diagonal) = mesh_bounding_diagonal(el) {
                    hole_targets.insert(elid.clone(), Target::Bounds(diagonal.max(1.0)));
                }
                meshes += 1;
                let profile = el
                    .get("meta")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get("profile"))
                    .and_then(Value::as_str)
                    .unwrap_or("MESH")
                    .to_string();
                *profile_counts.entry(profile).or_insert(0) += 1;
                if let Some(mk) = matkey {
                    mat_members.entry(mk).or_default().push(elem);
                }
                let gid = record_guid("element", &elid);
                let mut row = receipt_row(&elid, "mesh", "emitted");
                row.insert("ifcGuid".into(), Value::String(gid));
                row.insert(
                    "entityType".into(),
                    Value::String("IfcBuildingElementProxy".into()),
                );
                emitted.push(Value::Object(row));
            }
            continue;
        }

        let from = el.get("from").and_then(Value::as_array);
        let to = el.get("to").and_then(Value::as_array);
        let (from, to) = match (from, to) {
            (Some(f), Some(t)) if f.len() >= 3 && t.len() >= 3 => (f, t),
            _ => continue,
        };
        let (x1, y1, z1) = (num(from.first()), num(from.get(1)), num(from.get(2)));
        let (x2, y2, z2) = (num(to.first()), num(to.get(1)), num(to.get(2)));
        let (dx, dy, dz) = (x2 - x1, y2 - y1, z2 - z1);
        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        if len < 1e-6 {
            continue; // degenerate member
        }
        let rot = member_roll(el.get("rot"), "scene element rot", "ifc write")?;
        let frame = member_frame([x1, y1, z1], [x2, y2, z2], rot, SceneUp::Z)?;
        debug_assert!(dot3(frame.axis, frame.zero_y).abs() <= 1e-10);
        debug_assert!(dot3(frame.axis, frame.rolled_x).abs() <= 1e-10);
        debug_assert!(dot3(frame.axis, frame.rolled_y).abs() <= 1e-10);
        let [zx, zy, zz] = frame.axis;
        let [xx, xy, xz] = frame.zero_x;

        let sec = el.get("section").and_then(Value::as_object);
        let mut w = sec
            .and_then(|s| s.get("w"))
            .and_then(Value::as_f64)
            .unwrap_or(100.0);
        let mut d = sec
            .and_then(|s| s.get("d"))
            .and_then(Value::as_f64)
            .unwrap_or(100.0);
        if w <= 0.0 {
            w = 100.0;
        }
        if d <= 0.0 {
            d = 100.0;
        }
        let profile = el
            .get("meta")
            .and_then(Value::as_object)
            .and_then(|m| m.get("profile"))
            .and_then(Value::as_str)
            .unwrap_or("RECT")
            .to_string();
        let group = el
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let role = el
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let p1 = spf.emit(&format!(
            "IFCCARTESIANPOINT(({},{},{}))",
            r(x1),
            r(y1),
            r(z1)
        ));
        let az = spf.emit(&format!("IFCDIRECTION(({},{},{}))", r(zx), r(zy), r(zz)));
        let ax = spf.emit(&format!("IFCDIRECTION(({},{},{}))", r(xx), r(xy), r(xz)));
        let a2p = spf.emit(&format!("IFCAXIS2PLACEMENT3D(#{p1},#{az},#{ax})"));
        let place = spf.emit(&format!("IFCLOCALPLACEMENT(#{bldg_place},#{a2p})"));

        // Section roll: `rot` is scene-space degrees (already reflection-corrected upstream). Apply
        // ONCE, positive, via the profile's 2D RefDirection. rot 0/absent → the shared identity pos2d.
        let rot = frame.normalized_degrees;
        let prof_pos = if rot.abs() > 1e-9 {
            let th = rot.to_radians();
            let rd = spf.emit(&format!("IFCDIRECTION(({},{}))", r(th.cos()), r(th.sin())));
            spf.emit(&format!("IFCAXIS2PLACEMENT2D(#{origin2d},#{rd})"))
        } else {
            pos2d
        };

        let (prof, warn) = emit_profile(
            &mut spf,
            el.get("xsection"),
            (w, d),
            &profile,
            prof_pos,
            rot,
            declared_envelope(el.get("section")),
        );
        hole_targets.insert(
            elid.clone(),
            Target::Member {
                origin: [x1, y1, z1],
                frame,
                profile: el.get("xsection").filter(|_| warn.is_none()),
                width: w,
                depth: d,
                length: len,
            },
        );
        if let Some(reason) = warn {
            warnings.push((elid.clone(), reason));
        }
        let solid = spf.emit(&format!(
            "IFCEXTRUDEDAREASOLID(#{prof},#{extrude_pos},#{dir_z},{})",
            r(len)
        ));
        if let Some(st) = style {
            spf.emit(&format!("IFCSTYLEDITEM(#{solid},(#{st}),$)"));
        }
        let shape = spf.emit(&format!(
            "IFCSHAPEREPRESENTATION(#{ctx},'Body','SweptSolid',(#{solid}))"
        ));
        let pds = spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"));
        let g = record_guid("element", &elid);
        // Element type from the neutral `role`; fall back to the legacy `group` when role is absent.
        let is_col = if role.is_empty() {
            group == "column"
        } else {
            role == "column"
        };
        let is_brace = if role.is_empty() {
            group == "brace"
        } else {
            role == "brace"
        };
        let (ifc_type, pdt) = if is_col {
            columns += 1;
            ("IFCCOLUMN", ".COLUMN.")
        } else if is_brace {
            ("IFCMEMBER", ".BRACE.")
        } else {
            beams += 1;
            ("IFCBEAM", ".BEAM.")
        };
        *profile_counts.entry(profile.clone()).or_insert(0) += 1;
        // The member's own labels (`meta.description`, `meta.properties`, validated in
        // `validate_member_labels`): written only when sent, so a member without them keeps every
        // `#n` and byte it had. ObjectType stays the profile designation either way.
        let member_meta = el.get("meta").and_then(Value::as_object);
        let description = member_meta
            .and_then(|m| m.get("description"))
            .and_then(Value::as_str);
        let property_set = member_meta
            .and_then(|m| m.get("properties"))
            .and_then(property_set_of);
        let elem = spf.emit(&format!(
            "{ifc_type}({},$,{},{},{},#{place},#{pds},$,{pdt})",
            s_lit(&g),
            s_lit(label(el)),
            description.map_or_else(|| "$".to_string(), s_lit),
            s_lit(&profile)
        ));
        if let Some((set_name, properties)) = &property_set {
            emit_label_property_set(&mut spf, elem, &elid, set_name, properties);
        }
        elem_ids.push(elem);
        product_by_id.insert(elid.clone(), elem);

        if let Some(mk) = matkey {
            mat_members.entry(mk).or_default().push(elem);
        }
        let mut row = receipt_row(&elid, kind, "emitted");
        row.insert("ifcGuid".into(), Value::String(g));
        if kind == "member" {
            let weights = member_weights(el, &elid)?;
            if !weights.is_empty() {
                let set_name = match ifc_type {
                    "IFCCOLUMN" => "Qto_ColumnBaseQuantities",
                    "IFCMEMBER" => "Qto_MemberBaseQuantities",
                    _ => "Qto_BeamBaseQuantities",
                };
                emit_quantities(
                    &mut spf,
                    &mut extrusion_shared,
                    elem,
                    &elid,
                    set_name,
                    &weights,
                );
                row.insert("quantitySet".into(), Value::String(set_name.into()));
            }
        }
        row.insert(
            "entityType".into(),
            Value::String(
                match ifc_type {
                    "IFCCOLUMN" => "IfcColumn",
                    "IFCMEMBER" => "IfcMember",
                    _ => "IfcBeam",
                }
                .into(),
            ),
        );
        // Present only when this member's own labels were written, so an existing reader is
        // unaffected and a caller can tell, per run, which members the file actually labelled.
        if matches!(
            el.as_object().and_then(element_name),
            Some(("meta.label" | "name", _))
        ) {
            row.insert("name".into(), Value::Bool(true));
        }
        if description.is_some() {
            row.insert("description".into(), Value::Bool(true));
        }
        if let Some((set_name, _)) = &property_set {
            row.insert("propertySet".into(), Value::String((*set_name).to_string()));
        }
        // Present only on members whose zero frame came from the vertical seed, where the
        // section's facing is fixed by convention rather than derived from the member's
        // own geometry (`scene_roll::member_frame` documents why that band exists and why
        // it cannot be removed). Absent means projected-up, so the field is additive and
        // an existing reader is unaffected. A consumer reconciling this file against
        // another toolchain reads it to see which members are the ones whose facing two
        // conforming implementations can legitimately disagree about — issue #432.
        if frame.zero_frame_source == ZeroFrameSource::VerticalSeed {
            row.insert("zeroFrame".into(), Value::String("vertical-seed".into()));
        }
        emitted.push(Value::Object(row));
        if let Some(body) = prepared.member(element_index) {
            edge_prep_ifc::emit_end_preparations(
                &mut spf,
                prepared_site,
                body,
                elem,
                &mut emitted,
                &mut unsupported,
            );
            weld_warnings.extend(edge_prep_ifc::end_warnings(body));
        }
    }

    // ── Phase 4: spatial containment ──
    // Native-operation intent creates one selectable IFC product per bolt array. The authored
    // heads, shanks, washers, and nuts remain exact solids inside that shared product.
    if let Some(operations) = scene.get("operations").and_then(Value::as_array) {
        for (op_index, op) in operations.iter().enumerate() {
            let op_id = op.get("id").and_then(Value::as_str).unwrap_or("");
            let op_kind = op.get("kind").and_then(Value::as_str).unwrap_or("unknown");

            // A finite Boolean cut (a cope or a drilled opening) becomes an IfcVoidingFeature voided from its
            // target, mirroring the proven bolt-hole-effect void pattern (building-relative placement + an
            // IfcRelVoidsElement). Box -> .NOTCH. with the true filleted profile; cylinder -> .HOLE.
            if op_kind == "boolean-cut" {
                let target_id = op.get("targetId").and_then(Value::as_str).unwrap_or("");
                let tool = op.get("tool").and_then(Value::as_object);
                let kind = tool
                    .and_then(|t| t.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let target = product_by_id.get(target_id).copied();
                let built: Option<(i64, i64)> = (|| {
                    let tool = tool?;
                    if kind == "box" {
                        let frame = tool.get("frame").and_then(Value::as_object)?;
                        let origin = vec3(frame.get("origin"))?;
                        let u = vec3(frame.get("uDir")).and_then(normalized3)?;
                        let normal = vec3(frame.get("normal")).and_then(normalized3)?;
                        let he = tool.get("halfExtents")?.as_array()?;
                        let hu = he.first().and_then(Value::as_f64)?;
                        let hv = he.get(1).and_then(Value::as_f64)?;
                        let hn = he.get(2).and_then(Value::as_f64)?;
                        if !(hu > 0.0 && hv > 0.0 && hn > 0.0) {
                            return None;
                        }
                        let reentrant =
                            tool.get("reentrant")
                                .and_then(Value::as_object)
                                .and_then(|re| {
                                    Some((
                                        re.get("radiusMm").and_then(Value::as_f64)?,
                                        re.get("vSign").and_then(Value::as_f64)? as i64,
                                    ))
                                });
                        let profile =
                            emit_box_cut_profile(&mut spf, pos2d, hu, hv, reentrant, op_id);
                        let base = add3(origin, scale3(normal, -hn)); // base at origin - normal*hn (Codex R3 #6)
                        let place = emit_axis_placement(&mut spf, base, normal, u, bldg_place);
                        let pds =
                            emit_body(&mut spf, profile, 2.0 * hn, ctx, extrude_pos, dir_z, None);
                        Some((place, pds))
                    } else if kind == "cylinder" {
                        let axis = tool.get("axis").and_then(Value::as_object)?;
                        let from = vec3(axis.get("from"))?;
                        let to = vec3(axis.get("to"))?;
                        let delta = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
                        let dir = normalized3(delta)?;
                        let len = length3(delta);
                        let dia = pos(tool.get("diameterMm"))?;
                        // Deliberately negated rather than `len <= 0.0`: this must also reject a
                        // NaN length, and every comparison against NaN is false, so `!(len > 0.0)`
                        // catches it while `len <= 0.0` would wave it through into the geometry.
                        #[allow(clippy::neg_cmp_op_on_partial_ord)]
                        if !(len > 0.0) {
                            return None;
                        }
                        let circle = spf.emit(&format!("IFCCIRCLE(#{pos2d},{})", r(dia / 2.0)));
                        let profile = spf.emit(&format!(
                            "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{circle})",
                            s_lit(op_id)
                        ));
                        let place =
                            emit_axis_placement(&mut spf, from, dir, axis_ref_dir(dir), bldg_place);
                        let pds = emit_body(&mut spf, profile, len, ctx, extrude_pos, dir_z, None);
                        Some((place, pds))
                    } else {
                        None
                    }
                })();
                match (target, built) {
                    (Some(target), Some((place, pds))) => {
                        let feat_type = if kind == "cylinder" {
                            ".HOLE."
                        } else {
                            ".NOTCH."
                        };
                        let gid = record_guid("voiding-feature", op_id);
                        let feature = spf.emit(&format!(
                            "IFCVOIDINGFEATURE({},$,{},$,$,#{place},#{pds},$,{feat_type})",
                            s_lit(&gid),
                            s_lit(op_id)
                        ));
                        product_by_id.insert(op_id.to_owned(), feature);
                        let rel_gid =
                            record_guid("void-relation", &format!("{target_id}\0{op_id}"));
                        spf.emit(&format!(
                            "IFCRELVOIDSELEMENT({},$,$,$,#{target},#{feature})",
                            s_lit(&rel_gid)
                        ));
                        let mut row = receipt_row(op_id, op_kind, "emitted");
                        row.insert("ifcGuid".into(), Value::String(gid));
                        row.insert(
                            "entityType".into(),
                            Value::String("IfcVoidingFeature".into()),
                        );
                        row.insert("voids".into(), Value::String(target_id.to_string()));
                        row.insert("relationshipGuid".into(), Value::String(rel_gid));
                        row.insert(
                            "relationshipType".into(),
                            Value::String("IfcRelVoidsElement".into()),
                        );
                        emitted.push(Value::Object(row));
                    }
                    _ => {
                        let mut row = receipt_row(op_id, op_kind, "failed");
                        row.insert(
                            "code".into(),
                            Value::String("boolean-cut-materialization-failed".into()),
                        );
                        row.insert(
                            "message".into(),
                            Value::String(format!(
                                "boolean-cut '{op_id}' could not resolve its target or tool geometry"
                            )),
                        );
                        failed.push(Value::Object(row));
                    }
                }
                continue;
            }

            // A groove weld has solids and its own values, and no `sizeMm`, so it goes its own way before
            // anything about a fillet is read.
            if let Some(resolved) = prepared.weld(op_index) {
                let part = |id: &str| product_by_id.get(id).copied();
                let parts = part(&resolved.weld.main_id).zip(part(&resolved.weld.secondary_id));
                match parts.filter(|(main, secondary)| main != secondary) {
                    Some((main, secondary)) => {
                        let fastener = edge_prep_ifc::emit_groove_weld(
                            &mut spf,
                            prepared_site,
                            op,
                            resolved,
                            [main, secondary],
                            &mut emitted,
                        );
                        elem_ids.push(fastener);
                        product_by_id.insert(op_id.to_owned(), fastener);
                        weld_warnings.extend(edge_prep_ifc::weld_warnings(resolved));
                    }
                    None => {
                        let mut row = receipt_row(op_id, op_kind, "failed");
                        row.insert(
                            "code".into(),
                            Value::String("weld-materialization-failed".into()),
                        );
                        row.insert(
                            "message".into(),
                            Value::String(format!("weld '{op_id}' has unresolved participants")),
                        );
                        failed.push(Value::Object(row));
                    }
                }
                continue;
            }

            // A fillet weld becomes an IfcFastener(.WELD.) with an Axis (Curve3D) polyline, the standard
            // Pset_FastenerWeld leg (z), a custom pset for around/shop, and an IfcRelConnectsWithRealizingElements
            // realizing the connection between the two authored members. v1 carries no bead solid (the contract
            // has no weld face-normal to orient one truthfully). (Codex plan-review R2 #10/#11, R3 #9/#10, R4 #8.)
            if op_kind == "weld" {
                let main_id = op.get("mainId").and_then(Value::as_str).unwrap_or("");
                let sec_id = op.get("secondaryId").and_then(Value::as_str).unwrap_or("");
                let size = pos(op.get("sizeMm"));
                let around = op.get("around").and_then(Value::as_bool).unwrap_or(false);
                let shop = op.get("shop").and_then(Value::as_bool).unwrap_or(false);
                let mut pts: Vec<Vec3> = op
                    .get("path")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|p| vec3(Some(p))).collect())
                    .unwrap_or_default();
                if around
                    && let (Some(&first), Some(&last)) = (pts.first(), pts.last())
                    && first != last
                {
                    pts.push(first); // close an around-weld only when the authored path is open (R4 #8)
                }
                let seg_len = |w: &[Vec3]| {
                    let d = (w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]);
                    (d.0 * d.0 + d.1 * d.1 + d.2 * d.2).sqrt()
                };
                let seg_ok = pts.windows(2).all(|w| seg_len(w) > 1e-6);
                let total: f64 = pts.windows(2).map(seg_len).sum();
                let main = product_by_id.get(main_id).copied();
                let sec = product_by_id.get(sec_id).copied();
                match (main, sec, size) {
                    (Some(main), Some(sec), Some(size))
                        if main_id != sec_id
                            && main != sec
                            && pts.len() >= 2
                            && seg_ok
                            && total > 1e-6 =>
                    {
                        let first = pts[0];
                        let local: Vec<Vec3> = pts
                            .iter()
                            .map(|p| [p[0] - first[0], p[1] - first[1], p[2] - first[2]])
                            .collect();
                        let place = emit_axis_placement(
                            &mut spf,
                            first,
                            [0.0, 0.0, 1.0],
                            [1.0, 0.0, 0.0],
                            bldg_place,
                        );
                        let axis_line = emit_polyline3(&mut spf, &local);
                        let shape = spf.emit(&format!(
                            "IFCSHAPEREPRESENTATION(#{ctx},'Axis','Curve3D',(#{axis_line}))"
                        ));
                        let pds = spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"));
                        let gid = record_guid("fastener-weld", op_id);
                        let fastener = spf.emit(&format!(
                            "IFCFASTENER({},$,{},$,$,#{place},#{pds},$,.WELD.)",
                            s_lit(&gid),
                            s_lit(&format!("Fillet weld {op_id}"))
                        ));
                        product_by_id.insert(op_id.to_owned(), fastener);
                        let p_z = spf.emit(&format!(
                            "IFCPROPERTYSINGLEVALUE('z',$,IFCPOSITIVELENGTHMEASURE({}),$)",
                            r(size)
                        ));
                        let g = guid(spf.id);
                        let pset = spf.emit(&format!(
                            "IFCPROPERTYSET({},$,'Pset_FastenerWeld',$,(#{p_z}))",
                            s_lit(&g)
                        ));
                        let g = guid(spf.id);
                        spf.emit(&format!(
                            "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{fastener}),#{pset})",
                            s_lit(&g)
                        ));
                        let p_around = spf.emit(&format!(
                            "IFCPROPERTYSINGLEVALUE('around',$,IFCBOOLEAN(.{}.),$)",
                            if around { "T" } else { "F" }
                        ));
                        let p_shop = spf.emit(&format!(
                            "IFCPROPERTYSINGLEVALUE('shop',$,IFCBOOLEAN(.{}.),$)",
                            if shop { "T" } else { "F" }
                        ));
                        let g = guid(spf.id);
                        let pset2 = spf.emit(&format!(
                            "IFCPROPERTYSET({},$,'Pset_AWARE_Weld',$,(#{p_around},#{p_shop}))",
                            s_lit(&g)
                        ));
                        let g = guid(spf.id);
                        spf.emit(&format!(
                            "IFCRELDEFINESBYPROPERTIES({},$,$,$,(#{fastener}),#{pset2})",
                            s_lit(&g)
                        ));
                        let rel_gid = record_guid("weld-realizes", op_id);
                        spf.emit(&format!(
                            "IFCRELCONNECTSWITHREALIZINGELEMENTS({},$,$,$,$,#{main},#{sec},(#{fastener}),$)",
                            s_lit(&rel_gid)
                        ));
                        let mut row = receipt_row(op_id, op_kind, "emitted");
                        row.insert("ifcGuid".into(), Value::String(gid));
                        row.insert("entityType".into(), Value::String("IfcFastener".into()));
                        row.insert(
                            "realizes".into(),
                            Value::Array(vec![
                                Value::String(main_id.to_string()),
                                Value::String(sec_id.to_string()),
                            ]),
                        );
                        row.insert("relationshipGuid".into(), Value::String(rel_gid));
                        row.insert(
                            "relationshipType".into(),
                            Value::String("IfcRelConnectsWithRealizingElements".into()),
                        );
                        emitted.push(Value::Object(row));
                    }
                    _ => {
                        let mut row = receipt_row(op_id, op_kind, "failed");
                        row.insert(
                            "code".into(),
                            Value::String("weld-materialization-failed".into()),
                        );
                        row.insert(
                            "message".into(),
                            Value::String(format!(
                                "weld '{op_id}' has unresolved participants or a degenerate path"
                            )),
                        );
                        failed.push(Value::Object(row));
                    }
                }
                continue;
            }

            if op_kind != "bolt-array" {
                let mut row = receipt_row(op_id, op_kind, "unsupported");
                row.insert(
                    "code".into(),
                    Value::String("ifc-relationship-unsupported".into()),
                );
                row.insert(
                    "message".into(),
                    Value::String(format!(
                        "IFC4 mapping for {op_kind} relationships is not supported"
                    )),
                );
                unsupported.push(Value::Object(row));
                continue;
            }

            let group_gid = record_guid("bolt-array", op_id);
            let mut solid_ids = Vec::new();
            let mut component_rows = Vec::new();
            let mut group_material = None;
            let mut shank_length = None;
            if let Some(instances) = op.get("instances").and_then(Value::as_array) {
                for instance in instances {
                    for component_id in bolt_component_ids(instance) {
                        let Some(component) = element_by_id.get(component_id).copied() else {
                            continue;
                        };
                        let style = resolve_color(component, &group_colors)
                            .and_then(|(key, _)| color_style.get(&key).copied());
                        let Some(sweep) = emit_fastener_sweep(&mut spf, component, pos2d) else {
                            continue;
                        };
                        if matches!(
                            component.get("kind").and_then(Value::as_str),
                            Some("rod" | "bolt-shank")
                        ) && shank_length.is_none()
                        {
                            shank_length = Some(sweep.length);
                        }
                        solid_ids.push(emit_positioned_sweep(&mut spf, &sweep, dir_z, style));
                        if group_material.is_none() {
                            group_material = resolve_material(component).map(|(key, _)| key);
                        }
                        let component_kind = component
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("mechanical-fastener");
                        *profile_counts
                            .entry(component_kind.to_ascii_uppercase())
                            .or_insert(0) += 1;
                        let mut row = receipt_row(component_id, component_kind, "emitted");
                        row.insert("ifcGuid".into(), Value::String(group_gid.clone()));
                        row.insert("realizedBy".into(), Value::String(op_id.to_string()));
                        row.insert(
                            "entityType".into(),
                            Value::String("IfcMechanicalFastener".into()),
                        );
                        component_rows.push(Value::Object(row));
                    }
                }
            }
            let solid_refs = solid_ids
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join(",");
            let shape = spf.emit(&format!(
                "IFCSHAPEREPRESENTATION(#{ctx},'Body','SweptSolid',({solid_refs}))"
            ));
            let pds = spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"));
            let group_place = emit_axis_placement(
                &mut spf,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                bldg_place,
            );
            let standard = op.get("standard").and_then(Value::as_str).unwrap_or("");
            let name = op
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if standard.is_empty() {
                        format!("Bolt array {op_id}")
                    } else {
                        format!("Bolt array {op_id} - {standard}")
                    }
                });
            let diameter = pos(op.get("diameterMm"))
                .map(r)
                .unwrap_or_else(|| "$".into());
            let nominal_length = shank_length.map(r).unwrap_or_else(|| "$".into());
            let fastener = spf.emit(&format!(
                "IFCMECHANICALFASTENER({},$,{},$,'Bolt array',#{group_place},#{pds},$,{diameter},{nominal_length},.BOLT.)",
                s_lit(&group_gid),
                s_lit(&name)
            ));
            elem_ids.push(fastener);
            product_by_id.insert(op_id.to_string(), fastener);
            if let Some(material) = group_material {
                mat_members.entry(material).or_default().push(fastener);
            }
            let mut op_row = receipt_row(op_id, op_kind, "emitted");
            op_row.insert("ifcGuid".into(), Value::String(group_gid.clone()));
            op_row.insert(
                "entityType".into(),
                Value::String("IfcMechanicalFastener".into()),
            );
            emitted.push(Value::Object(op_row));
            emitted.extend(component_rows);
            if let Some(instances) = op.get("instances").and_then(Value::as_array) {
                for instance in instances {
                    let instance_id = instance.get("id").and_then(Value::as_str).unwrap_or("");
                    let mut instance_row = receipt_row(instance_id, "bolt-instance", "emitted");
                    instance_row.insert("ifcGuid".into(), Value::String(group_gid.clone()));
                    instance_row.insert("realizedBy".into(), Value::String(op_id.to_string()));
                    emitted.push(Value::Object(instance_row));
                    if let Some(effects) = instance.get("holeEffects").and_then(Value::as_array) {
                        let shank=instance["shankId"].as_str().and_then(|id|element_by_id.get(id))
                            .and_then(|el|Some([vec3(el["axis"].get("from"))?,vec3(el["axis"].get("to"))?]))
                            .ok_or_else(||AwareError::Validation(format!("ifc write: bolt instance `{instance_id}` requires shank endpoints")))?;
                        for effect in effects {
                            let effect_id = effect.get("id").and_then(Value::as_str).unwrap_or("");
                            let target_id =
                                effect.get("targetId").and_then(Value::as_str).unwrap_or("");
                            let Some(target) = product_by_id.get(target_id).copied() else {
                                continue;
                            };
                            let Some(center) = vec3(effect.get("center")) else {
                                continue;
                            };
                            let Some(axis) = vec3(effect.get("axis")).and_then(normalized3) else {
                                continue;
                            };
                            let Some(diameter) = pos(effect.get("diameterMm")) else {
                                continue;
                            };
                            let opening::Span(low, high) = opening::opening(
                                hole_targets.get(target_id),
                                shank,
                                center,
                                axis,
                                diameter / 2.,
                            );
                            let depth = high - low;
                            let circle =
                                spf.emit(&format!("IFCCIRCLE(#{pos2d},{})", r(diameter / 2.0)));
                            let profile = spf.emit(&format!(
                                "IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,{},#{circle})",
                                s_lit(effect_id)
                            ));
                            let start = add3(center, scale3(axis, low));
                            let place = emit_axis_placement(
                                &mut spf,
                                start,
                                axis,
                                axis_ref_dir(axis),
                                bldg_place,
                            );
                            let pds =
                                emit_body(&mut spf, profile, depth, ctx, extrude_pos, dir_z, None);
                            let gid = record_guid("opening", effect_id);
                            let opening = spf.emit(&format!(
                                "IFCOPENINGELEMENT({},$,{},$,$,#{place},#{pds},$,.OPENING.)",
                                s_lit(&gid),
                                s_lit(effect_id)
                            ));
                            product_by_id.insert(effect_id.to_owned(), opening);
                            let rel_gid =
                                record_guid("void-relation", &format!("{target_id}\0{effect_id}"));
                            spf.emit(&format!(
                                "IFCRELVOIDSELEMENT({},$,$,$,#{target},#{opening})",
                                s_lit(&rel_gid)
                            ));
                            let mut row = receipt_row(effect_id, "hole-effect", "emitted");
                            row.insert("ifcGuid".into(), Value::String(gid));
                            row.insert("realizedBy".into(), Value::String(op_id.to_string()));
                            row.insert("targetId".into(), Value::String(target_id.to_string()));
                            row.insert(
                                "entityType".into(),
                                Value::String("IfcOpeningElement".into()),
                            );
                            emitted.push(Value::Object(row));
                        }
                    }
                }
            }
        }
    }
    let scene_element_count = elem_ids.len();

    let mut property_receipts = Vec::new();
    emit_assemblies(
        &mut spf,
        elements,
        &mut product_by_id,
        &mut elem_ids,
        &mut emitted,
        &mut property_receipts,
        bldg_place,
    )?;

    // Structural reference systems: IfcGrid/IfcGridAxis for plan axes and a rooted IfcAnnotation
    // with curve geometry for every Z datum (never a fabricated building storey).
    if let Some(reference_systems) = scene.get("referenceSystems").and_then(Value::as_array) {
        for grid in reference_systems {
            let grid_id = grid.get("id").and_then(Value::as_str).unwrap_or("");
            let grid_kind = grid
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            if grid_kind != "structural-grid" {
                let mut row = receipt_row(grid_id, grid_kind, "unsupported");
                row.insert(
                    "code".into(),
                    Value::String("unsupported-reference-system".into()),
                );
                row.insert(
                    "message".into(),
                    Value::String(format!(
                        "reference-system kind '{grid_kind}' is not supported"
                    )),
                );
                unsupported.push(Value::Object(row));
                for (collection, child_kind) in
                    [("axes", "grid-axis"), ("levels", "elevation-datum")]
                {
                    if let Some(children) = grid.get(collection).and_then(Value::as_array) {
                        for child in children {
                            let child_id = child.get("id").and_then(Value::as_str).unwrap_or("");
                            let mut child_row = receipt_row(child_id, child_kind, "unsupported");
                            child_row
                                .insert("code".into(), Value::String("unsupported-parent".into()));
                            child_row.insert("parentId".into(), Value::String(grid_id.into()));
                            child_row.insert(
                                "message".into(),
                                Value::String(format!(
                                    "parent reference-system kind '{grid_kind}' is not supported"
                                )),
                            );
                            unsupported.push(Value::Object(child_row));
                        }
                    }
                }
                continue;
            }
            let Some(origin) = vec3(grid.get("origin")) else {
                continue;
            };
            let Some(bounds) = grid.get("bounds").and_then(Value::as_object) else {
                continue;
            };
            let (min_x, max_x, min_y, max_y) = (
                num(bounds.get("minX")),
                num(bounds.get("maxX")),
                num(bounds.get("minY")),
                num(bounds.get("maxY")),
            );
            let grid_place = emit_axis_placement(
                &mut spf,
                origin,
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                bldg_place,
            );
            let mut u_axes = Vec::new();
            let mut v_axes = Vec::new();
            let mut axis_rows = Vec::new();
            if let Some(axes) = grid.get("axes").and_then(Value::as_array) {
                for axis in axes {
                    let axis_id = axis.get("id").and_then(Value::as_str).unwrap_or("");
                    let direction = axis.get("direction").and_then(Value::as_str).unwrap_or("");
                    let offset = num(axis.get("offsetMm"));
                    let start = axis.get("startMm").and_then(Value::as_f64);
                    let end = axis.get("endMm").and_then(Value::as_f64);
                    let points = if direction == "x" {
                        vec![
                            [offset, start.unwrap_or(min_y)],
                            [offset, end.unwrap_or(max_y)],
                        ]
                    } else {
                        vec![
                            [start.unwrap_or(min_x), offset],
                            [end.unwrap_or(max_x), offset],
                        ]
                    };
                    let curve = emit_polyline2(&mut spf, &points, false);
                    let tag = axis.get("label").and_then(Value::as_str).unwrap_or(axis_id);
                    let axis_ent = spf.emit(&format!("IFCGRIDAXIS({},#{curve},.T.)", s_lit(tag)));
                    if direction == "x" {
                        u_axes.push(axis_ent);
                    } else {
                        v_axes.push(axis_ent);
                    }
                    let mut row = receipt_row(axis_id, "grid-axis", "emitted");
                    row.insert("realizedBy".into(), Value::String(grid_id.to_string()));
                    row.insert("entityType".into(), Value::String("IfcGridAxis".into()));
                    axis_rows.push(Value::Object(row));
                }
            }
            let entity_refs = |ids: &[i64]| {
                ids.iter()
                    .map(|id| format!("#{id}"))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let grid_gid = record_guid("reference-system", grid_id);
            let grid_name = grid.get("name").and_then(Value::as_str).unwrap_or(grid_id);
            let grid_ent = spf.emit(&format!(
                "IFCGRID({},$,{},$,$,#{grid_place},$,({}),({}),$,$)",
                s_lit(&grid_gid),
                s_lit(grid_name),
                entity_refs(&u_axes),
                entity_refs(&v_axes)
            ));
            elem_ids.push(grid_ent);
            product_by_id.insert(grid_id.to_owned(), grid_ent);
            let mut grid_row = receipt_row(grid_id, grid_kind, "emitted");
            grid_row.insert("ifcGuid".into(), Value::String(grid_gid));
            grid_row.insert("entityType".into(), Value::String("IfcGrid".into()));
            emitted.push(Value::Object(grid_row));
            emitted.extend(axis_rows);

            if let Some(levels) = grid.get("levels").and_then(Value::as_array) {
                for level in levels {
                    let level_id = level.get("id").and_then(Value::as_str).unwrap_or("");
                    let elevation = num(level.get("elevationMm"));
                    let level_name = level
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(level_id);
                    let level_place = emit_axis_placement(
                        &mut spf,
                        [origin[0], origin[1], elevation],
                        [0.0, 0.0, 1.0],
                        [1.0, 0.0, 0.0],
                        bldg_place,
                    );
                    let p1 = spf.emit(&format!(
                        "IFCCARTESIANPOINT(({},{},0.))",
                        r(min_x),
                        r((min_y + max_y) / 2.0)
                    ));
                    let p2 = spf.emit(&format!(
                        "IFCCARTESIANPOINT(({},{},0.))",
                        r(max_x),
                        r((min_y + max_y) / 2.0)
                    ));
                    let p3 = spf.emit(&format!(
                        "IFCCARTESIANPOINT(({},{},0.))",
                        r((min_x + max_x) / 2.0),
                        r(min_y)
                    ));
                    let p4 = spf.emit(&format!(
                        "IFCCARTESIANPOINT(({},{},0.))",
                        r((min_x + max_x) / 2.0),
                        r(max_y)
                    ));
                    let line_x = spf.emit(&format!("IFCPOLYLINE((#{p1},#{p2}))"));
                    let line_y = spf.emit(&format!("IFCPOLYLINE((#{p3},#{p4}))"));
                    let curves = spf.emit(&format!("IFCGEOMETRICCURVESET((#{line_x},#{line_y}))"));
                    let rep = spf.emit(&format!(
                        "IFCSHAPEREPRESENTATION(#{ctx},'Annotation','GeometricCurveSet',(#{curves}))"
                    ));
                    let pds = spf.emit(&format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}))"));
                    let level_gid = record_guid("level", level_id);
                    let annotation = spf.emit(&format!(
                        "IFCANNOTATION({},$,{},$,'Elevation datum',#{level_place},#{pds})",
                        s_lit(&level_gid),
                        s_lit(level_name)
                    ));
                    elem_ids.push(annotation);
                    product_by_id.insert(level_id.to_owned(), annotation);
                    let mut row = receipt_row(level_id, "elevation-datum", "emitted");
                    row.insert("ifcGuid".into(), Value::String(level_gid));
                    row.insert("realizedBy".into(), Value::String(grid_id.to_string()));
                    row.insert("entityType".into(), Value::String("IfcAnnotation".into()));
                    emitted.push(Value::Object(row));
                }
            }
        }
    }

    if !elem_ids.is_empty() {
        let refs = elem_ids
            .iter()
            .map(|i| format!("#{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let g = guid(spf.id);
        spf.emit(&format!(
            "IFCRELCONTAINEDINSPATIALSTRUCTURE({},$,$,$,({refs}),#{storey})",
            s_lit(&g)
        ));
    }

    // ── Phase 5: material associations (from emitted products only; never an empty RelatedObjects) ──
    for (mk, members) in &mat_members {
        if members.is_empty() {
            continue;
        }
        let Some(mid) = mat_id.get(mk) else { continue };
        let refs = members
            .iter()
            .map(|i| format!("#{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let g = guid(spf.id);
        spf.emit(&format!(
            "IFCRELASSOCIATESMATERIAL({},$,$,$,({refs}),#{mid})",
            s_lit(&g)
        ));
    }

    // Append typed properties after the existing entities to preserve their entity numbers.
    let mut property_writer =
        property_sets::PropertyWriter::new(unit_l, unit_a, unit_v, extrusion_shared.kilogram);
    let product = |record: &Value| {
        record["id"]
            .as_str()
            .and_then(|id| product_by_id.get(id).copied())
    };
    let nested_reason = "nested record is not an independent IFC object";
    for (field, children) in [
        ("elements", &["holes"][..]),
        ("operations", &["instances"][..]),
        ("referenceSystems", &["axes", "levels"][..]),
    ] {
        let records = scene[field].as_array().into_iter().flatten();
        for record in records {
            let mut emit = |record: &Value, object| {
                let id = record["id"].as_str().unwrap_or_default();
                property_sets::emit_property_sets(
                    &mut spf,
                    &mut property_writer,
                    &mut property_receipts,
                    record,
                    id,
                    object,
                    field,
                );
            };
            emit(
                record,
                product(record).ok_or("object was not emitted as an independent IFC object"),
            );
            for &child_field in children {
                for child in record[child_field].as_array().into_iter().flatten() {
                    let object = product(child)
                        .filter(|_| child_field == "levels" && record["kind"] == "structural-grid");
                    emit(child, object.ok_or(nested_reason));
                    if child_field == "instances" {
                        for effect in child["holeEffects"].as_array().into_iter().flatten() {
                            let opening =
                                product(effect).filter(|_| record["kind"] == "bolt-array");
                            emit(effect, opening.ok_or(nested_reason));
                        }
                    }
                }
            }
        }
    }

    // ── assemble the SPF document ──
    for (id, object, data, legacy) in [
        (
            "project",
            project,
            project_data,
            meta.and_then(project_properties_of).map(|(name, _)| name),
        ),
        ("site", site, site_data, None),
        ("building", building, building_data, None),
    ] {
        if let Some(sets) = data.get("psets") {
            let start = project_fit.len();
            property_sets::emit_sets(
                &mut spf,
                &mut property_writer,
                &mut project_fit,
                sets,
                property_sets::SetTarget {
                    id,
                    object: Ok(object),
                    namespace: "spatial",
                    legacy,
                    spatial: true,
                },
            );
            for row in &mut project_fit[start..] {
                row["path"] = Value::String(format!("{id}.psets"));
            }
        }
    }
    project_info::actors(&mut spf, parties, project, &mut project_fit);
    let author = project_info::field(parties, "author", "parties", &mut project_fit)
        .unwrap_or_else(|| "''".into());
    let organisation = project_info::field(parties, "organisation", "parties", &mut project_fit)
        .unwrap_or_else(|| "''".into());
    let fname = file_name_meta(
        project_data["name"]
            .as_str()
            .filter(|_| {
                project_fit
                    .iter()
                    .any(|row| row["path"] == "project.name" && row["status"] == "written")
            })
            .unwrap_or(proj_name),
    );
    let mut doc = String::new();
    doc.push_str("ISO-10303-21;\n");
    doc.push_str("HEADER;\n");
    // DesignTransferView: the profile defs are parametric geometry (outside Reference View).
    // A caller's `meta.description` rides as a second description entry; without one the header is
    // exactly what it always was.
    match meta
        .and_then(|m| m.get("description"))
        .and_then(Value::as_str)
    {
        Some(description) => {
            let _ = writeln!(
                doc,
                "FILE_DESCRIPTION(('ViewDefinition [DesignTransferView_V1.0]',{}),'2;1');",
                s_lit(description)
            );
        }
        None => {
            doc.push_str("FILE_DESCRIPTION(('ViewDefinition [DesignTransferView_V1.0]'),'2;1');\n")
        }
    }
    let _ = writeln!(
        doc,
        "FILE_NAME('{fname}','1970-01-01T00:00:00',({author}),({organisation}),'AWARE ifc','AWARE','');"
    );
    doc.push_str("FILE_SCHEMA(('IFC4'));\n");
    doc.push_str("ENDSEC;\n");
    doc.push_str("DATA;\n");
    doc.push_str(&spf.buf);
    doc.push_str("ENDSEC;\n");
    doc.push_str("END-ISO-10303-21;\n");

    Ok(BuildResult {
        doc,
        members: scene_element_count,
        columns,
        beams,
        meshes,
        extrusions,
        profiles: profile_counts,
        warnings,
        weld_warnings,
        emitted,
        failed,
        unsupported,
        property_receipts,
        project_fit: scene["meta"].get("project").map(|_| project_fit),
    })
}

/// Group independently emitted elements under native IFC assembly products.
fn emit_assemblies(
    spf: &mut Spf,
    elements: &[Value],
    products: &mut BTreeMap<String, i64>,
    contained: &mut Vec<i64>,
    emitted: &mut Vec<Value>,
    property_receipts: &mut Vec<Value>,
    placement: i64,
) -> Result<(), AwareError> {
    let mut assemblies = elements
        .iter()
        .filter(|element| element["kind"] == "assembly")
        .peekable();
    if assemblies.peek().is_none() {
        return Ok(());
    }
    let physical: BTreeSet<i64> = contained.iter().copied().collect();
    let mut assembled = BTreeSet::new();
    for assembly in assemblies {
        let id = assembly["id"].as_str().unwrap_or_default();
        let members = assembly["memberIds"]
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or_else(|| {
                AwareError::Validation(format!(
                    "ifc write: assembly '{id}' requires a non-empty memberIds array"
                ))
            })?;
        let mut refs = Vec::with_capacity(members.len());
        for member in members {
            let child = member
                .as_str()
                .and_then(|member_id| products.get(member_id))
                .filter(|child| physical.contains(child))
                .ok_or_else(|| {
                    AwareError::Validation(format!(
                        "ifc write: assembly '{id}' member {member} is not an independent product"
                    ))
                })?;
            if !assembled.insert(*child) {
                return Err(AwareError::Validation(format!(
                    "ifc write: assembly '{id}' member {member} has already been assigned to an assembly"
                )));
            }
            refs.push(format!("#{child}"));
        }
        let guid = record_guid("element", id);
        let name = label(assembly);
        let name = if name.len() <= META_LABEL_MAX_BYTES {
            property_sets::step_string(name)
        } else {
            property_receipts.push(serde_json::json!({
                "id": id, "property": "Name", "type": "label", "status": "not-written",
                "reason": "assembly Name exceeds the IfcLabel limit of 255 UTF-8 bytes"
            }));
            "$".to_owned()
        };
        let element = spf.emit(&format!(
            "IFCELEMENTASSEMBLY('{guid}',$,{name},$,$,#{placement},$,$,$,.NOTDEFINED.)"
        ));
        let relation = record_guid("assembly-aggregates", id);
        spf.emit(&format!(
            "IFCRELAGGREGATES('{relation}',$,$,$,#{element},({}))",
            refs.join(",")
        ));
        products.insert(id.to_owned(), element);
        contained.push(element);
        let mut row = receipt_row(id, "assembly", "emitted");
        row.insert("ifcGuid".into(), Value::String(guid));
        row.insert(
            "entityType".into(),
            Value::String("IfcElementAssembly".into()),
        );
        emitted.push(Value::Object(row));
    }
    // Children inherit spatial containment through their assembly.
    contained.retain(|id| !assembled.contains(id));
    Ok(())
}

fn require_id<'a>(
    record: &'a Value,
    path: &str,
    seen: &mut BTreeSet<String>,
) -> Result<&'a str, AwareError> {
    let raw_id = record
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| AwareError::Validation(format!("ifc write: `{path}.id` is required")))?;
    if raw_id != raw_id.trim() {
        return Err(AwareError::Validation(format!(
            "ifc write: `{path}.id` must not have leading or trailing whitespace"
        )));
    }
    let id = raw_id;
    if id.is_empty() || id.len() > 256 || id.chars().any(|ch| (ch as u32) <= 0x1f || ch == '\u{7f}')
    {
        return Err(AwareError::Validation(format!(
            "ifc write: `{path}.id` must be 1..256 UTF-8 bytes with no C0/DEL controls"
        )));
    }
    if !seen.insert(id.to_string()) {
        return Err(AwareError::Validation(format!(
            "ifc write: duplicate scene record id `{id}`"
        )));
    }
    Ok(id)
}

fn require_positive(record: &Value, field: &str, path: &str) -> Result<f64, AwareError> {
    pos(record.get(field)).ok_or_else(|| {
        AwareError::Validation(format!(
            "ifc write: `{path}.{field}` must be a finite positive number"
        ))
    })
}

fn optional_nonnegative(record: &Value, field: &str, path: &str) -> Result<f64, AwareError> {
    match record.get(field) {
        None | Some(Value::Null) => Ok(0.0),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .ok_or_else(|| {
                AwareError::Validation(format!(
                    "ifc write: `{path}.{field}` must be a finite nonnegative number"
                ))
            }),
    }
}

fn is_physical_kind(kind: &str) -> bool {
    matches!(
        kind,
        "member"
            | "line"
            | "box"
            | "plate"
            | "rod"
            | "bolt-shank"
            | "washer"
            | "nut"
            | "bolt-head"
            | "mesh"
    )
}

/// One shared tolerance for every box-frame legality test (matches FloLess `BOX_TOOL_TOL`), so the
/// producer and all sinks accept/reject the SAME frames. (Codex plan-review R3 #5.)
const BOX_TOOL_TOL: f64 = 1e-6;

/// Validate a `box` Boolean tool's frame: finite origin, three positive half-extents, a unit orthonormal
/// right-handed (uDir, vDir, normal) frame with `normal == uDir×vDir`, and an in-range re-entrant fillet.
fn validate_box_tool(tool: &serde_json::Map<String, Value>, path: &str) -> Result<(), AwareError> {
    let frame = tool
        .get("frame")
        .and_then(Value::as_object)
        .ok_or_else(|| AwareError::Validation(format!("ifc write: `{path}.frame` is required")))?;
    let (Some(_origin), Some(u), Some(v), Some(n)) = (
        vec3(frame.get("origin")),
        vec3(frame.get("uDir")),
        vec3(frame.get("vDir")),
        vec3(frame.get("normal")),
    ) else {
        return Err(AwareError::Validation(format!(
            "ifc write: `{path}.frame` needs finite origin/uDir/vDir/normal Vec3"
        )));
    };
    let he = tool
        .get("halfExtents")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AwareError::Validation(format!("ifc write: `{path}.halfExtents` is required"))
        })?;
    if he.len() != 3
        || !he
            .iter()
            .all(|h| h.as_f64().is_some_and(|x| x.is_finite() && x > 0.0))
    {
        return Err(AwareError::Validation(format!(
            "ifc write: `{path}.halfExtents` must be three positive numbers"
        )));
    }
    let len = |a: Vec3| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let dot = |a: Vec3, b: Vec3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    for (name, vv) in [("uDir", u), ("vDir", v), ("normal", n)] {
        if (len(vv) - 1.0).abs() > BOX_TOOL_TOL {
            return Err(AwareError::Validation(format!(
                "ifc write: `{path}.frame.{name}` must be unit length"
            )));
        }
    }
    if dot(u, v).abs() > BOX_TOOL_TOL
        || dot(u, n).abs() > BOX_TOOL_TOL
        || dot(v, n).abs() > BOX_TOOL_TOL
    {
        return Err(AwareError::Validation(format!(
            "ifc write: `{path}.frame` axes must be mutually orthogonal"
        )));
    }
    let rh = cross3(u, v);
    if (rh[0] - n[0]).abs() > BOX_TOOL_TOL
        || (rh[1] - n[1]).abs() > BOX_TOOL_TOL
        || (rh[2] - n[2]).abs() > BOX_TOOL_TOL
    {
        return Err(AwareError::Validation(format!(
            "ifc write: `{path}.frame` must be right-handed (normal == uDir×vDir)"
        )));
    }
    if let Some(re) = tool.get("reentrant").and_then(Value::as_object) {
        let hu = he[0].as_f64().unwrap_or(0.0);
        let hv = he[1].as_f64().unwrap_or(0.0);
        if !matches!(re.get("radiusMm").and_then(Value::as_f64), Some(r) if r.is_finite() && r > 0.0 && r < (2.0 * hu).min(2.0 * hv))
        {
            return Err(AwareError::Validation(format!(
                "ifc write: `{path}.reentrant.radiusMm` must be finite and 0 < r < min(2hu,2hv)"
            )));
        }
        if !matches!(re.get("vSign").and_then(Value::as_f64), Some(s) if s == 1.0 || s == -1.0) {
            return Err(AwareError::Validation(format!(
                "ifc write: `{path}.reentrant.vSign` must be -1 or 1"
            )));
        }
    }
    Ok(())
}

/// Property-set name prefixes buildingSMART reserves for its standard sets (`Pset_`, and `Qto_` for quantities):
/// a caller's own set under one of them is flagged by IFC validators, and AWARE's identity set is one of them.
const RESERVED_SET_PREFIXES: [&str; 2] = ["pset_", "qto_"];
/// `FILE_DESCRIPTION` entries are Part 21 `STRING(256)`.
const META_TEXT_MAX_BYTES: usize = 256;
/// Property values are written as `IfcLabel`, which IFC4 defines as `STRING(255)`.
const META_LABEL_MAX_BYTES: usize = 255;
const PROJECT_PROPERTIES_MAX: usize = 16;

/// `^[A-Za-z][A-Za-z0-9_]{0,63}$` — a property set or property name.
fn is_ifc_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A caller-supplied header or label text: 1..`max_bytes` UTF-8 bytes, no C0/DEL controls.
fn is_meta_text(text: &str, max_bytes: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_bytes
        && !text.chars().any(|ch| (ch as u32) <= 0x1f || ch == '\u{7f}')
}

/// The validated `meta.project_properties` as (set name, properties in key order).
fn project_properties_of(
    meta: &serde_json::Map<String, Value>,
) -> Option<(&str, BTreeMap<&str, &str>)> {
    property_set_of(meta.get("project_properties")?)
}

/// A validated caller property set `{ name, properties }` (the scene's `meta.project_properties`
/// or a member's `meta.properties`) as (set name, properties in key order).
fn property_set_of(block: &Value) -> Option<(&str, BTreeMap<&str, &str>)> {
    let block = block.as_object()?;
    let name = block.get("name")?.as_str()?;
    let properties = block
        .get("properties")?
        .as_object()?
        .iter()
        .filter_map(|(key, value)| Some((key.as_str(), value.as_str()?)))
        .collect();
    Some((name, properties))
}

/// `meta.description` and `meta.project_properties` are optional; when present they must be well formed.
/// A malformed one is the caller's mistake, refused before anything is written.
fn validate_meta_provenance(meta: &serde_json::Map<String, Value>) -> Result<(), AwareError> {
    if let Some(description) = meta.get("description") {
        validate_meta_text_field(description, "scene", "description")?;
    }
    if let Some(block) = meta.get("project_properties") {
        validate_property_set(block, "scene", "project_properties")?;
    }
    Ok(())
}

/// Validate the member's authored Name, Description and property set before writing.
fn validate_member_labels(el: &Value, id: &str) -> Result<(), AwareError> {
    let subject = format!("member `{id}`");
    // Keep accepting the full legacy range of IDs when the Name falls back to the ID.
    if let Some((field @ ("meta.label" | "name"), name)) = el.as_object().and_then(element_name) {
        check_name(field, name)
            .map_err(|reason| AwareError::Validation(format!("ifc write: {subject}: {reason}")))?;
    }
    validate_element_labels(el, &subject)
}

/// The label rules of alidate_member_labels, for any element that carries them (a member, an
/// xtrusion), with subject naming it in the message.
/// The label rule an element's `meta` breaks, worded as `ifc.write` words it after its subject
/// (`` `meta.description` must be … ``), or `None` when the labels are valid or absent. `viewer-3d`
/// uses it so an extrusion is refused by both sinks with the same rule.
pub(crate) fn element_label_problem(meta: Option<&Value>) -> Option<String> {
    let element = serde_json::json!({ "meta": meta.cloned().unwrap_or(Value::Null) });
    let message = validate_element_labels(&element, "element")
        .err()?
        .to_string();
    let rule = message.find("`meta.").unwrap_or(0);
    Some(message[rule..].to_string())
}

fn validate_element_labels(el: &Value, subject: &str) -> Result<(), AwareError> {
    let Some(meta) = el.get("meta").and_then(Value::as_object) else {
        return Ok(());
    };
    if let Some(description) = meta.get("description") {
        validate_meta_text_field(description, subject, "description")?;
    }
    if let Some(block) = meta.get("properties") {
        validate_property_set(block, subject, "properties")?;
    }
    Ok(())
}

/// `{subject} meta.{field}` must be a string of 1..`META_TEXT_MAX_BYTES` UTF-8 bytes, no controls.
fn validate_meta_text_field(value: &Value, subject: &str, field: &str) -> Result<(), AwareError> {
    if value
        .as_str()
        .is_some_and(|text| is_meta_text(text, META_TEXT_MAX_BYTES))
    {
        return Ok(());
    }
    Err(AwareError::Validation(format!(
        "ifc write: {subject} `meta.{field}` must be a string of 1..{META_TEXT_MAX_BYTES} UTF-8 bytes with no C0/DEL controls"
    )))
}

/// `{subject} meta.{field}` must be a caller property set `{ name, properties }`: a non-reserved
/// IFC name and 1..`PROJECT_PROPERTIES_MAX` string properties, each an `IfcLabel`.
fn validate_property_set(block: &Value, subject: &str, field: &str) -> Result<(), AwareError> {
    let block = block.as_object().ok_or_else(|| {
        AwareError::Validation(format!(
            "ifc write: {subject} `meta.{field}` must be an object `{{ name, properties }}`"
        ))
    })?;
    if let Some(extra) = block.keys().find(|k| *k != "name" && *k != "properties") {
        return Err(AwareError::Validation(format!(
            "ifc write: {subject} `meta.{field}` has an unknown field `{extra}`"
        )));
    }
    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
    if !is_ifc_name(name) {
        return Err(AwareError::Validation(format!(
            "ifc write: {subject} `meta.{field}.name` must match ^[A-Za-z][A-Za-z0-9_]{{0,63}}$"
        )));
    }
    let lower = name.to_ascii_lowercase();
    if RESERVED_SET_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return Err(AwareError::Validation(format!(
            "ifc write: {subject} `meta.{field}.name` `{name}` may not start with Pset_ or Qto_, which buildingSMART reserves for its standard property sets"
        )));
    }
    let properties = block
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AwareError::Validation(format!(
                "ifc write: {subject} `meta.{field}.properties` must be an object of strings"
            ))
        })?;
    if properties.is_empty() || properties.len() > PROJECT_PROPERTIES_MAX {
        return Err(AwareError::Validation(format!(
            "ifc write: {subject} `meta.{field}.properties` must hold 1..{PROJECT_PROPERTIES_MAX} properties"
        )));
    }
    for (key, value) in properties {
        if !is_ifc_name(key) {
            return Err(AwareError::Validation(format!(
                "ifc write: {subject} `meta.{field}.properties` key `{key}` must match ^[A-Za-z][A-Za-z0-9_]{{0,63}}$"
            )));
        }
        if !value
            .as_str()
            .is_some_and(|text| is_meta_text(text, META_LABEL_MAX_BYTES))
        {
            return Err(AwareError::Validation(format!(
                "ifc write: {subject} `meta.{field}.properties.{key}` must be a string of 1..{META_LABEL_MAX_BYTES} UTF-8 bytes with no C0/DEL controls"
            )));
        }
    }
    Ok(())
}

fn validate_scene(scene: &Value) -> Result<(), AwareError> {
    scene_up(scene, false, "ifc write")?;
    if let Some(meta) = scene.get("meta").and_then(Value::as_object) {
        validate_meta_provenance(meta)?;
    }
    if let Some(units) = scene
        .get("meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("units"))
    {
        let units = units.as_str().ok_or_else(|| {
            AwareError::Validation(
                "ifc write: scene `meta.units` must be the string `mm` when present".into(),
            )
        })?;
        if units != "mm" {
            return Err(AwareError::Validation(format!(
                "ifc write: unsupported scene units `{units}`; only `mm` is accepted"
            )));
        }
    }

    let mut seen = BTreeSet::new();
    let mut element_ids = BTreeSet::new();
    let mut element_kinds = BTreeMap::new();
    let mut element_by_id = BTreeMap::new();
    if let Some(value) = scene.get("elements")
        && !value.is_array()
    {
        return Err(AwareError::Validation(
            "ifc write: `scene.elements` must be an array".into(),
        ));
    }
    if let Some(elements) = scene.get("elements").and_then(Value::as_array) {
        for (index, el) in elements.iter().enumerate() {
            let path = format!("scene.elements[{index}]");
            let id = require_id(el, &path, &mut seen)?;
            element_ids.insert(id.to_string());
            element_by_id.insert(id.to_string(), el);
            let kind = el.get("kind").and_then(Value::as_str).unwrap_or_else(|| {
                if el.get("positions").is_some() {
                    "mesh"
                } else {
                    "member"
                }
            });
            if matches!(
                kind,
                "plate" | "rod" | "bolt-shank" | "washer" | "nut" | "bolt-head" | "mesh"
            ) && el.get("rot").is_some()
            {
                return Err(AwareError::Validation(format!(
                    "ifc write: `{path}.rot` is applicable only to physical member, line, and box records"
                )));
            }
            element_kinds.insert(id.to_string(), kind.to_string());
            match kind {
                "plate" => {
                    let frame = el.get("frame").and_then(Value::as_object).ok_or_else(|| {
                        AwareError::Validation(format!("ifc write: `{path}.frame` is required"))
                    })?;
                    if vec3(frame.get("origin")).is_none() {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.frame.origin` must be Vec3"
                        )));
                    }
                    let u = vec3(frame.get("uDir"))
                        .and_then(normalized3)
                        .ok_or_else(|| {
                            AwareError::Validation(format!(
                                "ifc write: `{path}.frame.uDir` must be a nonzero Vec3"
                            ))
                        })?;
                    let v = vec3(frame.get("vDir"))
                        .and_then(normalized3)
                        .ok_or_else(|| {
                            AwareError::Validation(format!(
                                "ifc write: `{path}.frame.vDir` must be a nonzero Vec3"
                            ))
                        })?;
                    let normal =
                        vec3(frame.get("normal"))
                            .and_then(normalized3)
                            .ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{path}.frame.normal` must be a nonzero Vec3"
                                ))
                            })?;
                    let uv = normalized3(cross3(u, v)).ok_or_else(|| {
                        AwareError::Validation(format!(
                            "ifc write: `{path}.frame` axes are collinear"
                        ))
                    })?;
                    let agreement = dot3(uv, normal);
                    if dot3(u, v).abs() > 1.0e-6 || agreement < 1.0 - 1.0e-6 {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.frame` must be right-handed and orthonormal"
                        )));
                    }
                    require_positive(el, "thicknessMm", &path)?;
                    let outline = el.get("outline").and_then(Value::as_array).ok_or_else(|| {
                        AwareError::Validation(format!("ifc write: `{path}.outline` is required"))
                    })?;
                    let polygon = outline
                        .iter()
                        .map(|point| vec2(Some(point)))
                        .collect::<Option<Vec<_>>>();
                    let Some(polygon) =
                        polygon.filter(|polygon| polygon_is_simple_nonzero(polygon))
                    else {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.outline` must be a finite, nonzero, simple polygon"
                        )));
                    };
                    if el
                        .get("holes")
                        .is_some_and(|holes| !holes.is_null() && !holes.is_array())
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.holes` must be an array"
                        )));
                    }
                    if let Some(holes) = el.get("holes").and_then(Value::as_array) {
                        let mut circles: Vec<(Vec2, f64)> = Vec::with_capacity(holes.len());
                        for (hole_index, hole) in holes.iter().enumerate() {
                            let hole_path = format!("{path}.holes[{hole_index}]");
                            require_id(hole, &hole_path, &mut seen)?;
                            let Some(center) = vec2(hole.get("center")) else {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{hole_path}.center` must be Vec2"
                                )));
                            };
                            let diameter = require_positive(hole, "diameterMm", &hole_path)?;
                            if !point_in_polygon(center, &polygon)
                                || polygon_edges(&polygon).any(|(a, b)| {
                                    point_segment_distance(center, a, b) + 1.0e-9 < diameter / 2.0
                                })
                            {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{hole_path}` must lie wholly inside the plate outline"
                                )));
                            }
                            if circles.iter().any(|(other, other_diameter)| {
                                let distance = ((center[0] - other[0]).powi(2)
                                    + (center[1] - other[1]).powi(2))
                                .sqrt();
                                distance <= (diameter + *other_diameter) / 2.0 + 1.0e-9
                            }) {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{hole_path}` must not overlap or touch another hole"
                                )));
                            }
                            circles.push((center, diameter));
                        }
                    }
                    // Only the ids here; `edge_prep::resolve` checks the rest of each record.
                    let preparations = el.get("edgePreparations").and_then(Value::as_array);
                    for (index, preparation) in preparations.into_iter().flatten().enumerate() {
                        let preparation_path = format!("{path}.edgePreparations[{index}]");
                        require_id(preparation, &preparation_path, &mut seen)?;
                    }
                }
                "extrusion" => {
                    let object = el.as_object().ok_or_else(|| {
                        AwareError::Validation(format!("ifc write: `{path}` must be an object"))
                    })?;
                    parse_extrusion(object).map_err(|reason| {
                        AwareError::Validation(format!(
                            "ifc write: extrusion `{id}` (`{path}`): {reason}"
                        ))
                    })?;
                    validate_element_labels(el, &format!("extrusion `{id}`"))?;
                }
                "member" | "line" | "box" => {
                    let from = vec3(el.get("from"));
                    let to = vec3(el.get("to"));
                    if !matches!((from, to), (Some(a), Some(b)) if normalized3([b[0]-a[0],b[1]-a[1],b[2]-a[2]]).is_some())
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}` requires distinct finite from/to Vec3 points"
                        )));
                    }
                    member_roll(el.get("rot"), &format!("{path}.rot"), "ifc write")?;
                    validate_member_labels(el, id)?;
                    if el["kind"] == "member" {
                        member_weights(el, id)?;
                    }
                    let preparations = el.get("endPreparations").and_then(Value::as_array);
                    for (index, preparation) in preparations.into_iter().flatten().enumerate() {
                        let preparation_path = format!("{path}.endPreparations[{index}]");
                        require_id(preparation, &preparation_path, &mut seen)?;
                    }
                }
                "rod" | "bolt-shank" => {
                    let axis = el.get("axis").and_then(Value::as_object).ok_or_else(|| {
                        AwareError::Validation(format!("ifc write: `{path}.axis` is required"))
                    })?;
                    let from = vec3(axis.get("from"));
                    let to = vec3(axis.get("to"));
                    let valid_axis = match (from, to) {
                        (Some(from), Some(to)) => {
                            normalized3([to[0] - from[0], to[1] - from[1], to[2] - from[2]])
                                .is_some()
                        }
                        _ => false,
                    };
                    if !valid_axis {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.axis` must contain distinct finite from/to Vec3 points"
                        )));
                    }
                    require_positive(el, "diameterMm", &path)?;
                }
                "washer" => {
                    if vec3(el.get("center")).is_none()
                        || vec3(el.get("axis")).and_then(normalized3).is_none()
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}` requires finite center and nonzero axis Vec3"
                        )));
                    }
                    let outer = require_positive(el, "outerDiameterMm", &path)?;
                    let inner = require_positive(el, "innerDiameterMm", &path)?;
                    require_positive(el, "thicknessMm", &path)?;
                    if inner >= outer {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.innerDiameterMm` must be smaller than outerDiameterMm"
                        )));
                    }
                }
                "nut" | "bolt-head" => {
                    if vec3(el.get("center")).is_none()
                        || vec3(el.get("axis")).and_then(normalized3).is_none()
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}` requires finite center and nonzero axis Vec3"
                        )));
                    }
                    require_positive(el, "acrossFlatsMm", &path)?;
                    require_positive(el, "thicknessMm", &path)?;
                    if el
                        .get("phaseRad")
                        .is_some_and(|v| v.as_f64().is_none_or(|phase| !phase.is_finite()))
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.phaseRad` must be finite"
                        )));
                    }
                }
                "mesh" => {
                    let positions =
                        el.get("positions")
                            .and_then(Value::as_array)
                            .ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{path}.positions` must be an array"
                                ))
                            })?;
                    if positions.len() < 9
                        || positions.len() % 3 != 0
                        || positions
                            .iter()
                            .any(|value| value.as_f64().is_none_or(|number| !number.is_finite()))
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.positions` must contain finite xyz triples for at least one triangle"
                        )));
                    }
                    let indices = el.get("indices").and_then(Value::as_array).ok_or_else(|| {
                        AwareError::Validation(format!(
                            "ifc write: `{path}.indices` must be an array"
                        ))
                    })?;
                    let vertex_count = positions.len() / 3;
                    if indices.is_empty()
                        || indices.len() % 3 != 0
                        || indices.iter().any(|value| {
                            value
                                .as_u64()
                                .is_none_or(|index| index as usize >= vertex_count)
                        })
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.indices` must contain valid triangle index triples"
                        )));
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(value) = scene.get("operations")
        && !value.is_array()
    {
        return Err(AwareError::Validation(
            "ifc write: `scene.operations` must be an array".into(),
        ));
    }
    let realized_bolt_components = scene
        .get("operations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|op| op.get("kind").and_then(Value::as_str) == Some("bolt-array"))
        .filter_map(|op| op.get("instances").and_then(Value::as_array))
        .flatten()
        .flat_map(|instance| {
            let mut ids = Vec::new();
            for field in ["shankId", "headId"] {
                if let Some(id) = instance.get(field).and_then(Value::as_str) {
                    ids.push(id);
                }
            }
            for field in ["nutIds", "washerIds"] {
                if let Some(children) = instance.get(field).and_then(Value::as_array) {
                    ids.extend(children.iter().filter_map(Value::as_str));
                }
            }
            ids
        })
        .collect::<BTreeSet<_>>();
    let mut claimed_bolt_components = BTreeSet::new();
    if let Some(operations) = scene.get("operations").and_then(Value::as_array) {
        for (op_index, op) in operations.iter().enumerate() {
            let path = format!("scene.operations[{op_index}]");
            require_id(op, &path, &mut seen)?;
            let op_kind = op.get("kind").and_then(Value::as_str).unwrap_or("");
            if op_kind == "bolt-array" {
                let mut participants = Vec::with_capacity(2);
                for field in ["partToBoltTo", "partToBeBolted"] {
                    let target = op.get(field).and_then(Value::as_str).unwrap_or("");
                    if !element_kinds
                        .get(target)
                        .is_some_and(|kind| is_physical_kind(kind))
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.{field}` must reference a physical element (got `{target}`)"
                        )));
                    }
                    if realized_bolt_components.contains(target) {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.{field}` must reference an independently materialized physical element, not bolt-array component `{target}`"
                        )));
                    }
                    participants.push(target);
                }
                if participants[0] == participants[1] {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}` bolt participants must be distinct elements"
                    )));
                }
                let frame = op.get("frame").and_then(Value::as_object).ok_or_else(|| {
                    AwareError::Validation(format!("ifc write: `{path}.frame` is required"))
                })?;
                // Parse each frame field once, at the point of use, so the
                // validation and the extraction cannot drift apart.
                let frame_vec3 = |field: &str| {
                    vec3(frame.get(field)).ok_or_else(|| {
                        AwareError::Validation(format!(
                            "ifc write: `{path}.frame.{field}` must be a valid Vec3"
                        ))
                    })
                };
                let frame_direction = |field: &str| {
                    normalized3(frame_vec3(field)?).ok_or_else(|| {
                        AwareError::Validation(format!(
                            "ifc write: `{path}.frame.{field}` must be a valid Vec3"
                        ))
                    })
                };
                let origin = frame_vec3("origin")?;
                let u = frame_direction("uDir")?;
                let v = frame_direction("vDir")?;
                let normal = frame_direction("normal")?;
                // A zero-length cross product means `uDir` and `vDir` are
                // parallel — the same "not orthonormal" failure reported here.
                let right_handed = normalized3(cross3(u, v))
                    .is_some_and(|cross| dot3(cross, normal) >= 1.0 - 1.0e-6);
                if dot3(u, v).abs() > 1.0e-6 || !right_handed {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.frame` must be right-handed and orthonormal"
                    )));
                }
                let mut offsets = Vec::with_capacity(2);
                for field in ["uOffsetsMm", "vOffsetsMm"] {
                    let values = op.get(field).and_then(Value::as_array).ok_or_else(|| {
                        AwareError::Validation(format!(
                            "ifc write: `{path}.{field}` must be an array"
                        ))
                    })?;
                    // One pass: reject a non-finite entry and keep the parsed
                    // value, instead of checking and then re-reading it.
                    let parsed = values
                        .iter()
                        .map(|value| value.as_f64().filter(|number| number.is_finite()))
                        .collect::<Option<Vec<_>>>()
                        .filter(|parsed: &Vec<f64>| !parsed.is_empty())
                        .ok_or_else(|| {
                            AwareError::Validation(format!(
                                "ifc write: `{path}.{field}` must contain finite offsets"
                            ))
                        })?;
                    if parsed
                        .iter()
                        .enumerate()
                        .any(|(index, value)| parsed[..index].contains(value))
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.{field}` must contain unique offsets"
                        )));
                    }
                    offsets.push(parsed);
                }
                let diameter = require_positive(op, "diameterMm", &path)?;
                if op
                    .get("standard")
                    .and_then(Value::as_str)
                    .is_none_or(|standard| standard.trim().is_empty())
                {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.standard` must be a non-empty string"
                    )));
                }
                let tolerance = optional_nonnegative(op, "toleranceMm", &path)?;
                if !matches!(
                    op.get("boltType").and_then(Value::as_str),
                    Some("shop" | "site")
                ) {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.boltType` must be `shop` or `site`"
                    )));
                }
                let components =
                    op.get("components")
                        .and_then(Value::as_object)
                        .ok_or_else(|| {
                            AwareError::Validation(format!(
                                "ifc write: `{path}.components` must be an object"
                            ))
                        })?;
                for field in ["bolt", "nut", "washer"] {
                    if components
                        .get(field)
                        .is_some_and(|value| !value.is_boolean())
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.components.{field}` must be boolean"
                        )));
                    }
                }
                if components.get("bolt").and_then(Value::as_bool) == Some(false) {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.components.bolt` must be true when instances author shankId and headId"
                    )));
                }
                let instances = op
                    .get("instances")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        AwareError::Validation(format!("ifc write: `{path}.instances` is required"))
                    })?;
                let mut bolt_materials = BTreeSet::new();
                if instances.len() != offsets[0].len() * offsets[1].len() {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.instances` must match the Cartesian offset count"
                    )));
                }
                let mut expected_points = offsets[0]
                    .iter()
                    .flat_map(|u_offset| {
                        offsets[1].iter().map(move |v_offset| {
                            add3(add3(origin, scale3(u, *u_offset)), scale3(v, *v_offset))
                        })
                    })
                    .collect::<Vec<_>>();
                for (instance_index, instance) in instances.iter().enumerate() {
                    let instance_path = format!("{path}.instances[{instance_index}]");
                    require_id(instance, &instance_path, &mut seen)?;
                    let Some(instance_point) = vec3(instance.get("point")) else {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{instance_path}.point` must be Vec3"
                        )));
                    };
                    let Some(point_index) = expected_points
                        .iter()
                        .position(|expected| distance3(*expected, instance_point) <= 0.1)
                    else {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{instance_path}.point` must uniquely match an authored Cartesian offset position"
                        )));
                    };
                    expected_points.remove(point_index);
                    for (field, expected) in [
                        ("shankId", &["rod", "bolt-shank"][..]),
                        ("headId", &["bolt-head"][..]),
                    ] {
                        let child = instance.get(field).and_then(Value::as_str).unwrap_or("");
                        if !element_kinds
                            .get(child)
                            .is_some_and(|kind| expected.contains(&kind.as_str()))
                        {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{instance_path}.{field}` references wrong or unknown physical kind `{child}`"
                            )));
                        }
                        if !claimed_bolt_components.insert(child.to_string()) {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{instance_path}.{field}` reuses bolt component `{child}`"
                            )));
                        }
                        let child_element = element_by_id[child];
                        if let Some((material, _)) = resolve_material(child_element) {
                            bolt_materials.insert(material);
                        }
                        if field == "shankId" {
                            let axis = child_element
                                .get("axis")
                                .and_then(Value::as_object)
                                .ok_or_else(|| {
                                    AwareError::Validation(format!(
                                        "ifc write: `{instance_path}.{field}` requires an axis object"
                                    ))
                                })?;
                            let axis_endpoint = |end: &str| {
                                vec3(axis.get(end)).ok_or_else(|| {
                                    AwareError::Validation(format!(
                                        "ifc write: `{instance_path}.{field}` axis `{end}` must be a valid Vec3"
                                    ))
                                })
                            };
                            let from = axis_endpoint("from")?;
                            let to = axis_endpoint("to")?;
                            let direction =
                                normalized3([to[0] - from[0], to[1] - from[1], to[2] - from[2]])
                                    .ok_or_else(|| {
                                        AwareError::Validation(format!(
                                            "ifc write: `{instance_path}.{field}` shank axis must have nonzero length"
                                        ))
                                    })?;
                            let offset = [
                                instance_point[0] - from[0],
                                instance_point[1] - from[1],
                                instance_point[2] - from[2],
                            ];
                            let child_diameter = child_element
                                .get("diameterMm")
                                .and_then(Value::as_f64)
                                .ok_or_else(|| {
                                    AwareError::Validation(format!(
                                        "ifc write: `{instance_path}.{field}` requires a numeric `diameterMm`"
                                    ))
                                })?;
                            if (dot3(direction, normal).abs() - 1.0).abs() > 1.0e-6
                                || length3(cross3(offset, direction)) > 0.1
                                || (child_diameter - diameter).abs() > 0.1
                            {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` shank axis and diameter must match the bolt instance"
                                )));
                            }
                        } else {
                            let center = vec3(child_element.get("center")).ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` requires a valid `center`"
                                ))
                            })?;
                            let child_axis = vec3(child_element.get("axis"))
                                .and_then(normalized3)
                                .ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` requires a nonzero `axis`"
                                ))
                            })?;
                            let offset = [
                                center[0] - instance_point[0],
                                center[1] - instance_point[1],
                                center[2] - instance_point[2],
                            ];
                            if (dot3(child_axis, normal).abs() - 1.0).abs() > 1.0e-6
                                || length3(cross3(offset, normal)) > 0.1
                            {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` must be centered and aligned on the bolt instance axis"
                                )));
                            }
                        }
                    }
                    for (field, expected) in [("nutIds", "nut"), ("washerIds", "washer")] {
                        let children =
                            instance
                                .get(field)
                                .and_then(Value::as_array)
                                .ok_or_else(|| {
                                    AwareError::Validation(format!(
                                        "ifc write: `{instance_path}.{field}` must be an array"
                                    ))
                                })?;
                        for child in children {
                            let child = child.as_str().unwrap_or("");
                            if element_kinds.get(child).map(String::as_str) != Some(expected) {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` references wrong or unknown physical kind `{child}`"
                                )));
                            }
                            if !claimed_bolt_components.insert(child.to_string()) {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` reuses bolt component `{child}`"
                                )));
                            }
                            let child_element = element_by_id[child];
                            if let Some((material, _)) = resolve_material(child_element) {
                                bolt_materials.insert(material);
                            }
                            let center = vec3(child_element.get("center")).ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` requires a valid `center`"
                                ))
                            })?;
                            let child_axis = vec3(child_element.get("axis"))
                                .and_then(normalized3)
                                .ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` requires a nonzero `axis`"
                                ))
                            })?;
                            let offset = [
                                center[0] - instance_point[0],
                                center[1] - instance_point[1],
                                center[2] - instance_point[2],
                            ];
                            if (dot3(child_axis, normal).abs() - 1.0).abs() > 1.0e-6
                                || length3(cross3(offset, normal)) > 0.1
                            {
                                return Err(AwareError::Validation(format!(
                                    "ifc write: `{instance_path}.{field}` child `{child}` must be centered and aligned on the bolt instance axis"
                                )));
                            }
                        }
                    }
                    let effects = instance
                        .get("holeEffects")
                        .and_then(Value::as_array)
                        .ok_or_else(|| {
                            AwareError::Validation(format!(
                                "ifc write: `{instance_path}.holeEffects` must be an array"
                            ))
                        })?;
                    // ONE EFFECT PER PLY THE BOLT PASSES THROUGH — the declared pair at minimum, and more
                    // when the joint is genuinely multi-ply. A double-sided gusset bolts plate + angle leg
                    // + plate: three plies, three holes, one bolt in double shear, and that is an ordinary
                    // detail rather than an exotic one. Pinning the count at two made every such joint
                    // unexportable and refused the whole scene over it, so the effect list IS the ply stack
                    // and `partToBoltTo`/`partToBeBolted` name the primary pair within it (the pair the
                    // native hosts bind first). The emit pass already drills every effect it is given.
                    if effects.len() < participants.len() {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{instance_path}.holeEffects` must contain at least one effect per bolt participant"
                        )));
                    }
                    let mut effect_targets = BTreeSet::new();
                    for (effect_index, effect) in effects.iter().enumerate() {
                        let effect_path = format!("{instance_path}.holeEffects[{effect_index}]");
                        require_id(effect, &effect_path, &mut seen)?;
                        let target = effect.get("targetId").and_then(Value::as_str).unwrap_or("");
                        // A ply beyond the declared pair is held to exactly the bar the pair is held to.
                        // It has to be: the emit pass SKIPS a target it cannot resolve, so an unknown or
                        // mistyped id would validate here and then quietly not be drilled — a hole missing
                        // from a fabricated ply, with the receipt still reading clean.
                        if !element_kinds
                            .get(target)
                            .is_some_and(|kind| is_physical_kind(kind))
                        {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.targetId` must reference a physical element (got `{target}`)"
                            )));
                        }
                        if realized_bolt_components.contains(target) {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.targetId` must reference an independently materialized physical element, not bolt-array component `{target}`"
                            )));
                        }
                        if !effect_targets.insert(target) {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.targetId` must not hole the same ply twice"
                            )));
                        }
                        let Some(center) = vec3(effect.get("center")) else {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.center` must be a finite Vec3"
                            )));
                        };
                        if distance3(center, instance_point) > 0.1 {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.center` must match the bolt instance point"
                            )));
                        }
                        let Some(effect_axis) = vec3(effect.get("axis")).and_then(normalized3)
                        else {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.axis` must be a nonzero Vec3"
                            )));
                        };
                        if (dot3(effect_axis, normal).abs() - 1.0).abs() > 1.0e-6 {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.axis` must align with the bolt frame normal"
                            )));
                        }
                        let effect_diameter = require_positive(effect, "diameterMm", &effect_path)?;
                        if (effect_diameter - (diameter + tolerance)).abs() > 0.1 {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{effect_path}.diameterMm` must equal bolt diameter plus tolerance"
                            )));
                        }
                    }
                    // Extra plies are allowed; the declared pair is still mandatory. Counting effects
                    // against participants would let a 3-ply stack that MISSES one of the pair pass on
                    // arithmetic alone, so name the one that is absent instead.
                    if let Some(missing) = participants
                        .iter()
                        .find(|participant| !effect_targets.contains(*participant))
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{instance_path}.holeEffects` must cover bolt participant `{missing}`"
                        )));
                    }
                }
                if !expected_points.is_empty() {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.instances` must exhaust the authored Cartesian offset positions"
                    )));
                }
                if bolt_materials.len() > 1 {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.instances` bolt components must use one normalized material because the grouped IfcMechanicalFastener has one material association"
                    )));
                }
            } else if op_kind == "weld" {
                for field in ["mainId", "secondaryId"] {
                    let target = op.get(field).and_then(Value::as_str).unwrap_or("");
                    if !element_kinds
                        .get(target)
                        .is_some_and(|kind| is_physical_kind(kind))
                    {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.{field}` must reference a physical element"
                        )));
                    }
                }
                let weld_path = op.get("path").and_then(Value::as_array).ok_or_else(|| {
                    AwareError::Validation(format!("ifc write: `{path}.path` must be an array"))
                })?;
                if weld_path.len() < 2 || weld_path.iter().any(|point| vec3(Some(point)).is_none())
                {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.path` must contain at least two Vec3 points"
                    )));
                }
                match op.get("weldType").and_then(Value::as_str) {
                    Some("fillet") => {
                        if op.get("groove").is_some_and(|groove| !groove.is_null()) {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{path}.groove` is only for a groove weld"
                            )));
                        }
                        require_positive(op, "sizeMm", &path)?;
                    }
                    // `edge_prep::resolve` checks the rest of a groove weld.
                    Some("groove") => {}
                    _ => {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.weldType` must be `fillet` or `groove`"
                        )));
                    }
                }
                for field in ["around", "shop"] {
                    if !op.get(field).is_some_and(Value::is_boolean) {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.{field}` must be boolean"
                        )));
                    }
                }
            } else if op_kind == "boolean-cut" {
                let target = op.get("targetId").and_then(Value::as_str).unwrap_or("");
                if !element_kinds
                    .get(target)
                    .is_some_and(|kind| is_physical_kind(kind))
                {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{path}.targetId` must reference a physical element"
                    )));
                }
                let tool = op.get("tool").and_then(Value::as_object).ok_or_else(|| {
                    AwareError::Validation(format!("ifc write: `{path}.tool` is required"))
                })?;
                match tool.get("kind").and_then(Value::as_str) {
                    Some("cylinder") => {
                        let axis =
                            tool.get("axis").and_then(Value::as_object).ok_or_else(|| {
                                AwareError::Validation(format!(
                                    "ifc write: `{path}.tool.axis` is required"
                                ))
                            })?;
                        let from = vec3(axis.get("from"));
                        let to = vec3(axis.get("to"));
                        if !matches!((from, to), (Some(from), Some(to)) if normalized3([to[0]-from[0],to[1]-from[1],to[2]-from[2]]).is_some())
                        {
                            return Err(AwareError::Validation(format!(
                                "ifc write: `{path}.tool.axis` must contain distinct from/to Vec3 points"
                            )));
                        }
                        require_positive(
                            &Value::Object(tool.clone()),
                            "diameterMm",
                            &format!("{path}.tool"),
                        )?;
                    }
                    Some("box") => validate_box_tool(tool, &format!("{path}.tool"))?,
                    _ => {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{path}.tool.kind` must be `cylinder` or `box`"
                        )));
                    }
                }
            }
        }
    }

    if let Some(value) = scene.get("referenceSystems")
        && !value.is_array()
    {
        return Err(AwareError::Validation(
            "ifc write: `scene.referenceSystems` must be an array".into(),
        ));
    }
    if let Some(grids) = scene.get("referenceSystems").and_then(Value::as_array) {
        for (grid_index, grid) in grids.iter().enumerate() {
            let path = format!("scene.referenceSystems[{grid_index}]");
            require_id(grid, &path, &mut seen)?;
            if grid.get("kind").and_then(Value::as_str) != Some("structural-grid") {
                for collection in ["axes", "levels"] {
                    if let Some(children) = grid.get(collection).and_then(Value::as_array) {
                        for (child_index, child) in children.iter().enumerate() {
                            require_id(
                                child,
                                &format!("{path}.{collection}[{child_index}]"),
                                &mut seen,
                            )?;
                        }
                    }
                }
                continue;
            }
            if vec3(grid.get("origin")).is_none() {
                return Err(AwareError::Validation(format!(
                    "ifc write: `{path}.origin` must be Vec3"
                )));
            }
            let bounds = grid
                .get("bounds")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    AwareError::Validation(format!("ifc write: `{path}.bounds` is required"))
                })?;
            let finite_bound = |field: &str| {
                bounds
                    .get(field)
                    .and_then(Value::as_f64)
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        AwareError::Validation(format!(
                            "ifc write: `{path}.bounds.{field}` must be finite"
                        ))
                    })
            };
            let (min_x, max_x, min_y, max_y) = (
                finite_bound("minX")?,
                finite_bound("maxX")?,
                finite_bound("minY")?,
                finite_bound("maxY")?,
            );
            if min_x >= max_x || min_y >= max_y {
                return Err(AwareError::Validation(format!(
                    "ifc write: `{path}.bounds` must have positive X and Y spans"
                )));
            }
            let axes = grid.get("axes").and_then(Value::as_array).ok_or_else(|| {
                AwareError::Validation(format!("ifc write: `{path}.axes` must be an array"))
            })?;
            let mut has_x = false;
            let mut has_y = false;
            for (axis_index, axis) in axes.iter().enumerate() {
                let axis_path = format!("{path}.axes[{axis_index}]");
                require_id(axis, &axis_path, &mut seen)?;
                if axis.get("label").and_then(Value::as_str).is_none() {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{axis_path}.label` must be a string"
                    )));
                }
                match axis.get("direction").and_then(Value::as_str) {
                    Some("x") => has_x = true,
                    Some("y") => has_y = true,
                    _ => {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{axis_path}.direction` must be `x` or `y`"
                        )));
                    }
                }
                if axis
                    .get("offsetMm")
                    .and_then(Value::as_f64)
                    .is_none_or(|value| !value.is_finite())
                {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{axis_path}.offsetMm` must be finite"
                    )));
                }
                for field in ["startMm", "endMm"] {
                    if axis.get(field).is_some_and(|value| {
                        value.as_f64().is_none_or(|number| !number.is_finite())
                    }) {
                        return Err(AwareError::Validation(format!(
                            "ifc write: `{axis_path}.{field}` must be finite when present"
                        )));
                    }
                }
            }
            if !has_x || !has_y {
                return Err(AwareError::Validation(format!(
                    "ifc write: `{path}.axes` must include both x and y families"
                )));
            }
            let levels = grid
                .get("levels")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    AwareError::Validation(format!("ifc write: `{path}.levels` must be an array"))
                })?;
            if levels.is_empty() {
                return Err(AwareError::Validation(format!(
                    "ifc write: `{path}.levels` must contain at least one elevation datum"
                )));
            }
            for (level_index, level) in levels.iter().enumerate() {
                let level_path = format!("{path}.levels[{level_index}]");
                require_id(level, &level_path, &mut seen)?;
                if level.get("label").and_then(Value::as_str).is_none() {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{level_path}.label` must be a string"
                    )));
                }
                if level
                    .get("elevationMm")
                    .and_then(Value::as_f64)
                    .is_none_or(|value| !value.is_finite())
                {
                    return Err(AwareError::Validation(format!(
                        "ifc write: `{level_path}.elevationMm` must be finite"
                    )));
                }
            }
        }
    }

    Ok(())
}

pub fn ifc_write(args: &Value, dry_run: bool) -> Result<Value, AwareError> {
    let scene = match args.get("scene") {
        Some(v @ Value::Object(_)) => v,
        None | Some(Value::Null) => {
            return Err(AwareError::Validation(
                "ifc write: `scene` is required (an object with `elements`)".into(),
            ));
        }
        Some(other) => {
            return Err(AwareError::Validation(format!(
                "ifc write: `scene` must be an object (got {})",
                json_type(other)
            )));
        }
    };

    validate_scene(scene)?;
    let built = try_build_ifc(scene)?;

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), Value::Bool(true));
    out.insert("bytes".into(), Value::from(built.doc.len() as u64));
    out.insert("members".into(), Value::from(built.members as u64));
    out.insert("columns".into(), Value::from(built.columns));
    out.insert("beams".into(), Value::from(built.beams));
    out.insert("meshes".into(), Value::from(built.meshes));
    out.insert("extrusions".into(), Value::from(built.extrusions));
    out.insert(
        "profiles".into(),
        Value::Object(
            built
                .profiles
                .into_iter()
                .map(|(k, v)| (k, Value::from(v)))
                .collect(),
        ),
    );
    out.insert("emitted".into(), Value::Array(built.emitted));
    out.insert("failed".into(), Value::Array(built.failed));
    out.insert("unsupported".into(), Value::Array(built.unsupported));
    if !built.property_receipts.is_empty() {
        out.insert(
            "propertyReceipts".into(),
            Value::Array(built.property_receipts),
        );
    }
    if let Some(fit) = built.project_fit {
        out.insert("projectFit".into(), Value::Array(fit));
    }
    out.insert(
        "warnings".into(),
        Value::Array(
            built
                .warnings
                .into_iter()
                .map(|(id, reason)| {
                    let mut m = serde_json::Map::new();
                    m.insert("id".into(), Value::String(id));
                    m.insert("reason".into(), Value::String(reason));
                    m.insert("status".into(), Value::String("warning".into()));
                    m.insert("kind".into(), Value::String("element".into()));
                    m.insert("code".into(), Value::String("profile-fallback".into()));
                    Value::Object(m)
                })
                .chain(built.weld_warnings)
                .collect(),
        ),
    );

    super::write_artifact(&mut out, args, dry_run, built.doc.as_bytes(), "ifc")?;

    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build_ifc(scene: &Value) -> BuildResult {
        try_build_ifc(scene).unwrap()
    }

    fn sample_scene() -> Value {
        json!({
            "meta": { "name": "Test frame (sample)", "units": "mm", "up": "z" },
            "elements": [
                { "id": "C1", "group": "column", "kind": "box",
                  "from": [0,0,0], "to": [0,0,3000], "section": { "w": 300, "d": 300 },
                  "meta": { "profile": "UC305x305x97" } },
                { "id": "B1", "group": "beam", "kind": "box",
                  "from": [0,0,3000], "to": [6000,0,3000], "section": { "w": 150, "d": 250 },
                  "meta": { "profile": "W10x33" } }
            ]
        })
    }

    #[test]
    fn rejects_y_up_and_malformed_roll_instead_of_coercing_to_zero() {
        let mut scene = sample_scene();
        scene["meta"]["up"] = json!("y");
        assert!(
            validate_scene(&scene)
                .unwrap_err()
                .to_string()
                .contains("unsupported")
        );

        for invalid in [Value::Null, json!("82.7"), json!(true)] {
            let mut scene = sample_scene();
            scene["elements"][0]["rot"] = invalid;
            let error = validate_scene(&scene).unwrap_err().to_string();
            assert!(error.contains("finite JSON number"), "{error}");
        }

        let mut non_member = sample_scene();
        non_member["elements"][0]["kind"] = json!("mesh");
        non_member["elements"][0]["positions"] = json!([0, 0, 0, 1, 0, 0, 0, 1, 0]);
        non_member["elements"][0]["indices"] = json!([0, 1, 2]);
        non_member["elements"][0]["rot"] = json!(10);
        assert!(
            validate_scene(&non_member)
                .unwrap_err()
                .to_string()
                .contains("applicable only")
        );
    }

    #[test]
    fn equivalent_normalized_rolls_emit_identical_ifc_geometry() {
        let mut first = sample_scene();
        first["elements"][0]["rot"] = json!(82.7);
        let mut wrapped = sample_scene();
        wrapped["elements"][0]["rot"] = json!(442.7);
        let rolled = build_ifc(&first).doc;
        assert_eq!(rolled, build_ifc(&wrapped).doc);

        // Golden 2D RefDirection: prove the authored roll reaches IFC geometry rather than only
        // being normalized and carried alongside an unchanged zero-roll profile placement.
        assert!(
            rolled.contains("IFCDIRECTION((0.1270646086,0.99189444259))"),
            "82.7-degree profile RefDirection was not emitted"
        );
        let mut zero = sample_scene();
        zero["elements"][0]["rot"] = json!(0.0);
        assert_ne!(rolled, build_ifc(&zero).doc);
    }

    #[test]
    fn writes_ifc4_with_a_column_and_a_beam() {
        let b = build_ifc(&sample_scene());
        assert_eq!(b.members, 2);
        assert_eq!(b.columns, 1);
        assert_eq!(b.beams, 1);
        assert_eq!(b.meshes, 0);
        assert_eq!(b.profiles.get("UC305x305x97"), Some(&1));
        assert_eq!(b.profiles.get("W10x33"), Some(&1));
        assert!(b.doc.starts_with("ISO-10303-21;"));
        assert!(b.doc.contains("FILE_SCHEMA(('IFC4'));"));
        assert!(b.doc.contains("DesignTransferView_V1.0"));
        assert_eq!(b.doc.matches("IFCCOLUMN(").count(), 1);
        assert_eq!(b.doc.matches("IFCBEAM(").count(), 1);
        // No xsection on the sample → rectangle fallback, no warning.
        assert_eq!(b.doc.matches("IFCRECTANGLEPROFILEDEF(").count(), 2);
        assert!(b.warnings.is_empty());
        assert_eq!(
            b.doc.matches("IFCRELCONTAINEDINSPATIALSTRUCTURE(").count(),
            1
        );
        assert!(b.doc.trim_end().ends_with("END-ISO-10303-21;"));
    }

    #[test]
    fn is_deterministic() {
        assert_eq!(
            build_ifc(&sample_scene()).doc,
            build_ifc(&sample_scene()).doc
        );
    }

    #[test]
    fn deterministic_with_materials_and_colors() {
        // Repeated + distinct materials/colours: iteration must be sorted, GlobalIds stable.
        let scene = json!({
            "meta": { "name": "m" },
            "groups": [
                { "key": "W16X26", "color": "#3b82f6" },
                { "key": "HSS6X6", "color": "#f59e0b" }
            ],
            "elements": [
                { "id": "b1", "group": "W16X26", "role": "beam", "material": "A992",
                  "from": [0,0,0], "to": [3000,0,0], "section": { "w": 140, "d": 400 },
                  "meta": { "profile": "W16X26" },
                  "xsection": { "shape": "i", "d": 400, "bf": 140, "tw": 6, "tf": 9 } },
                { "id": "b2", "group": "W16X26", "role": "beam", "material": "a992",
                  "from": [0,500,0], "to": [3000,500,0], "section": { "w": 140, "d": 400 },
                  "meta": { "profile": "W16X26" },
                  "xsection": { "shape": "i", "d": 400, "bf": 140, "tw": 6, "tf": 9 } },
                { "id": "c1", "group": "HSS6X6", "role": "column", "material": "A500-GR.B",
                  "from": [0,0,0], "to": [0,0,3000], "section": { "w": 152, "d": 152 },
                  "meta": { "profile": "HSS6X6X3/8" },
                  "xsection": { "shape": "rhs", "d": 152, "b": 152, "t": 9 } }
            ]
        });
        let a = build_ifc(&scene);
        let b = build_ifc(&scene);
        assert_eq!(a.doc, b.doc, "identical scene → identical bytes");
        // "A992" and "a992" normalize to ONE material; A500-GR.B is a second.
        assert_eq!(a.doc.matches("IFCMATERIAL(").count(), 2);
        assert_eq!(a.doc.matches("IFCRELASSOCIATESMATERIAL(").count(), 2);
        // Two distinct colours → two surface styles; three elements → three styled items.
        assert_eq!(a.doc.matches("IFCSURFACESTYLE(").count(), 2);
        assert_eq!(a.doc.matches("IFCSTYLEDITEM(").count(), 3);
        assert_eq!(a.doc.matches("IFCISHAPEPROFILEDEF(").count(), 2);
        assert_eq!(a.doc.matches("IFCRECTANGLEHOLLOWPROFILEDEF(").count(), 1);
    }

    #[test]
    fn real_profiles_by_shape() {
        let mk = |xs: Value, prof: &str| {
            json!({ "meta": { "name": "x" }, "elements": [
                { "id": "e", "group": "beam", "role": "beam",
                  "from": [0,0,0], "to": [3000,0,0], "section": { "w": 100, "d": 300 },
                  "meta": { "profile": prof }, "xsection": xs }
            ]})
        };
        assert!(
            build_ifc(&mk(
                json!({"shape":"i","d":400,"bf":140,"tw":6,"tf":9}),
                "W16X26"
            ))
            .doc
            .contains("IFCISHAPEPROFILEDEF(")
        );
        assert!(
            build_ifc(&mk(
                json!({"shape":"channel","d":152,"bf":48,"tw":5,"tf":8}),
                "C6X8.2"
            ))
            .doc
            .contains("IFCUSHAPEPROFILEDEF(")
        );
        assert!(
            build_ifc(&mk(
                json!({"shape":"angle","d":102,"b":102,"t":9}),
                "L4X4X3/8"
            ))
            .doc
            .contains("IFCLSHAPEPROFILEDEF(")
        );
        assert!(
            build_ifc(&mk(json!({"shape":"rhs","d":152,"b":152,"t":9}), "HSS6X6"))
                .doc
                .contains("IFCRECTANGLEHOLLOWPROFILEDEF(")
        );
        assert!(
            build_ifc(&mk(json!({"shape":"chs","od":168,"t":7}), "HSS6.625"))
                .doc
                .contains("IFCCIRCLEHOLLOWPROFILEDEF(")
        );
        let tee = json!({ "meta": { "name": "x" }, "elements": [{
            "id":"tee", "from":[0,0,0], "to":[3000,0,0],
            "section":{"w":200,"d":300}, "xsection":{"shape":"tee","d":300,"bf":200,"tw":10,"tf":20}
        }]});
        assert!(build_ifc(&tee).doc.contains("IFCTSHAPEPROFILEDEF("));
    }

    #[test]
    fn round_bar_is_a_structural_member_with_a_solid_circle_never_a_fastener() {
        // #811: a solid round bar keeps its role's element type and an IfcCircleProfileDef;
        // the hollow circle beside it is unchanged.
        let scene = json!({ "meta": { "name": "x" }, "elements": [
            { "id":"RB-beam", "role":"beam", "from":[0,0,0], "to":[3000,0,0],
              "section":{"w":40,"d":40}, "meta":{"profile":"D40"},
              "xsection":{"shape":"solid-circle","diameter":40} },
            { "id":"RB-col", "role":"column", "from":[0,0,0], "to":[0,0,3000],
              "section":{"w":25.4,"d":25.4}, "xsection":{"shape":"solid-circle","diameter":25.4} },
            { "id":"RB-brace", "role":"brace", "from":[0,0,0], "to":[3000,0,3000],
              "section":{"w":20,"d":20}, "xsection":{"shape":"solid-circle","diameter":20} },
            { "id":"CHS", "role":"beam", "from":[0,1000,0], "to":[3000,1000,0],
              "section":{"w":168.3,"d":168.3}, "xsection":{"shape":"chs","od":168.3,"t":6} }
        ]});
        let result = build_ifc(&scene);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        assert_eq!(result.doc.matches("IFCCIRCLEPROFILEDEF(").count(), 3);
        assert!(result.doc.contains("IFCCIRCLEPROFILEDEF(.AREA.,'D40',"));
        for radius in [",20.0);", ",12.7);", ",10.0);"] {
            assert!(
                result
                    .doc
                    .lines()
                    .any(|l| l.contains("IFCCIRCLEPROFILEDEF(") && l.ends_with(radius)),
                "missing circle radius {radius}"
            );
        }
        assert_eq!(result.doc.matches("IFCCIRCLEHOLLOWPROFILEDEF(").count(), 1);
        assert!(
            result
                .doc
                .lines()
                .any(|l| l.contains("IFCCIRCLEHOLLOWPROFILEDEF(") && l.ends_with(",84.15,6.0);"))
        );
        assert!(!result.doc.contains("IFCMECHANICALFASTENER("));
        assert_eq!(result.doc.matches("IFCBEAM(").count(), 2);
        assert_eq!(result.doc.matches("IFCCOLUMN(").count(), 1);
        assert_eq!(result.doc.matches("IFCMEMBER(").count(), 1);
        assert!(!result.doc.contains("IFCRECTANGLEPROFILEDEF("));
    }

    #[test]
    fn solid_circle_with_a_bad_diameter_or_envelope_falls_back_with_a_warning() {
        for (xsection, w, d) in [
            (json!({"shape":"solid-circle"}), 40, 40),
            (json!({"shape":"solid-circle","diameter":0}), 40, 40),
            (json!({"shape":"solid-circle","diameter":-40}), 40, 40),
            (json!({"shape":"solid-circle","diameter":40}), 50, 40),
            (json!({"shape":"solid-circle","diameter":40}), 40, 50),
        ] {
            let scene = json!({ "meta": { "name": "x" }, "elements": [{
                "id":"RB", "role":"beam", "from":[0,0,0], "to":[3000,0,0],
                "section":{"w":w,"d":d}, "xsection": xsection
            }]});
            let result = build_ifc(&scene);
            assert!(!result.doc.contains("IFCCIRCLEPROFILEDEF("), "{xsection}");
            assert!(result.doc.contains("IFCRECTANGLEPROFILEDEF("), "{xsection}");
            assert_eq!(result.warnings.len(), 1, "{xsection}");
            assert!(
                result.warnings[0]
                    .1
                    .contains("invalid solid-circle diameter")
            );
        }
    }

    #[test]
    fn the_ifc_context_precision_is_the_outline_validators_tolerance() {
        // One constant: the file's declared precision and the validator's "touching" can't disagree.
        let doc = build_ifc(&json!({ "meta": { "name": "x" }, "elements": [] })).doc;
        assert!(
            doc.contains("IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.0E-5,"),
            "{doc}"
        );
        assert_eq!(crate::render::section_outline::TOLERANCE, 1.0e-5);
    }

    /// The `(x, y)` points of the `IFCPOLYLINE` entity `#id` in an SPF document.
    fn polyline_points(doc: &str, id: i64) -> Vec<(f64, f64)> {
        let line = |wanted: i64| {
            let prefix = format!("#{wanted}=");
            doc.lines()
                .find(|l| l.starts_with(&prefix))
                .unwrap_or_else(|| panic!("no #{wanted} in the document"))
        };
        let polyline = line(id);
        let list = polyline
            .strip_prefix(&format!("#{id}=IFCPOLYLINE(("))
            .and_then(|rest| rest.strip_suffix("));"))
            .unwrap_or_else(|| panic!("#{id} is not an IFCPOLYLINE: {polyline}"));
        list.split(',')
            .map(|reference| {
                let point = line(reference.trim_start_matches('#').parse().unwrap());
                let inner = point
                    .split_once("IFCCARTESIANPOINT((")
                    .and_then(|(_, rest)| rest.strip_suffix("));"))
                    .unwrap_or_else(|| panic!("not a 2D point: {point}"));
                let (x, y) = inner.split_once(',').unwrap();
                (x.parse().unwrap(), y.parse().unwrap())
            })
            .collect()
    }

    /// The text of the first `#<id>=<entity>(...)` line in the document, and its id.
    fn entity_line(doc: &str, entity: &str) -> (i64, String) {
        let line = doc
            .lines()
            .find(|l| l.contains(&format!("={entity}(")))
            .unwrap_or_else(|| panic!("no {entity} in the document"));
        (
            line[1..line.find('=').unwrap()].parse().unwrap(),
            line.to_string(),
        )
    }

    /// The outer curve id of an `IFCARBITRARYCLOSEDPROFILEDEF` line.
    fn closed_profile_curve(line: &str) -> i64 {
        line.rsplit_once(",#")
            .unwrap()
            .1
            .strip_suffix(");")
            .unwrap()
            .parse()
            .unwrap()
    }

    fn outline_member(xsection: Value, section: Value) -> Value {
        json!({ "meta": { "name": "x" }, "elements": [{
            "id":"OL", "role":"beam", "from":[0,0,0], "to":[3000,0,0],
            "section": section, "meta":{"profile":"CUSTOM-TRAP"}, "xsection": xsection
        }]})
    }

    #[test]
    fn an_outline_without_holes_is_a_closed_polyline_profile_never_a_rectangle() {
        // #797: a trapezoid, 300 wide at the bottom, 150 at the top, 200 deep, about the member axis.
        let scene = outline_member(
            json!({"shape":"outline","outer":[[-150,-100],[150,-100],[75,100],[-75,100]]}),
            json!({"w":300,"d":200}),
        );
        let result = build_ifc(&scene);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        assert_eq!(
            result.doc.matches("IFCARBITRARYCLOSEDPROFILEDEF(").count(),
            1
        );
        assert!(!result.doc.contains("IFCARBITRARYPROFILEDEFWITHVOIDS("));
        assert!(!result.doc.contains("IFCRECTANGLEPROFILEDEF("));
        let (_, profile) = entity_line(&result.doc, "IFCARBITRARYCLOSEDPROFILEDEF");
        assert!(
            profile.contains("IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,'CUSTOM-TRAP',#"),
            "{profile}"
        );
        // Closed: the first point is repeated, and the four corners are exactly as sent.
        assert_eq!(
            polyline_points(&result.doc, closed_profile_curve(&profile)),
            vec![
                (-150.0, -100.0),
                (150.0, -100.0),
                (75.0, 100.0),
                (-75.0, 100.0),
                (-150.0, -100.0)
            ]
        );
        assert_eq!(result.doc.matches("IFCBEAM(").count(), 1);
    }

    #[test]
    fn an_outline_with_a_hole_is_a_profile_with_voids_and_the_hole_is_an_inner_curve() {
        // A 200 x 200 box section with a 100 x 100 hole, both counter-clockwise as sent: the writer
        // makes the outer counter-clockwise and the hole clockwise.
        let scene = outline_member(
            json!({"shape":"outline",
                "outer":[[-100,-100],[100,-100],[100,100],[-100,100]],
                "holes":[[[-50,-50],[50,-50],[50,50],[-50,50]]]}),
            json!({"w":200,"d":200}),
        );
        let result = build_ifc(&scene);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        assert_eq!(
            result
                .doc
                .matches("IFCARBITRARYPROFILEDEFWITHVOIDS(")
                .count(),
            1
        );
        assert!(!result.doc.contains("IFCARBITRARYCLOSEDPROFILEDEF("));
        assert!(!result.doc.contains("IFCRECTANGLEPROFILEDEF("));
        let (id, line) = entity_line(&result.doc, "IFCARBITRARYPROFILEDEFWITHVOIDS");
        // IfcArbitraryProfileDefWithVoids(ProfileType, ProfileName, OuterCurve, InnerCurves)
        let arguments = line
            .strip_prefix(&format!(
                "#{id}=IFCARBITRARYPROFILEDEFWITHVOIDS(.AREA.,'CUSTOM-TRAP',#"
            ))
            .and_then(|rest| rest.strip_suffix("));"))
            .unwrap_or_else(|| panic!("unexpected entity text: {line}"));
        let (outer, inner) = arguments.split_once(",(#").unwrap();
        assert!(!inner.contains(','), "exactly one inner curve: {inner}");
        let outer_points = polyline_points(&result.doc, outer.parse().unwrap());
        let inner_points = polyline_points(&result.doc, inner.parse().unwrap());
        let area2 = |points: &[(f64, f64)]| {
            points
                .windows(2)
                .map(|pair| pair[0].0 * pair[1].1 - pair[1].0 * pair[0].1)
                .sum::<f64>()
        };
        assert_eq!(outer_points.first(), outer_points.last());
        assert_eq!(inner_points.first(), inner_points.last());
        assert_eq!(area2(&outer_points), 80000.0); // counter-clockwise, 200 x 200
        assert_eq!(area2(&inner_points), -20000.0); // clockwise, 100 x 100
        assert!(
            inner_points
                .iter()
                .all(|(x, y)| x.abs() <= 50.0 && y.abs() <= 50.0)
        );
    }

    #[test]
    fn an_outline_is_rolled_with_the_member_like_every_other_section() {
        let flat = outline_member(
            json!({"shape":"outline","outer":[[-150,-100],[150,-100],[75,100],[-75,100]]}),
            json!({"w":300,"d":200}),
        );
        let mut rolled = flat.clone();
        rolled["elements"][0]["rot"] = json!(90);
        let curve_of = |scene: &Value| {
            let result = build_ifc(scene);
            let (_, profile) = entity_line(&result.doc, "IFCARBITRARYCLOSEDPROFILEDEF");
            polyline_points(&result.doc, closed_profile_curve(&profile))
        };
        let before = curve_of(&flat);
        let after = curve_of(&rolled);
        // A 90 degree roll turns (x, y) into (-y, x).
        for (a, b) in before.iter().zip(&after) {
            assert!(
                (-a.1 - b.0).abs() < 1e-9 && (a.0 - b.1).abs() < 1e-9,
                "{a:?} -> {b:?}"
            );
        }
    }

    #[test]
    fn an_invalid_outline_is_a_labelled_warning_naming_the_rule_never_a_silent_rectangle() {
        let cases = [
            (
                json!({"shape":"outline","outer":[[0,0],[10,0]]}),
                "outer needs at least 3 distinct points",
            ),
            (
                json!({"shape":"outline","outer":[[0,0],[10,10],[10,0],[0,10]]}),
                "outer crosses or touches itself",
            ),
            (
                json!({"shape":"outline","outer":[[0,0],[10,0],[20,0]]}),
                "outer doubles back on itself",
            ),
            (
                json!({"shape":"outline","outer":[[0,0],[100,0],[100,100],[0,100]],
                    "holes":[[[90,40],[110,40],[110,60],[90,60]]]}),
                "holes[0] touches or crosses the outer boundary",
            ),
            (
                json!({"shape":"outline","outer":[[0,0],[400,0],[400,100],[0,100]]}),
                "does not fit the member section 300 x 200 mm",
            ),
            (json!({"shape":"outline"}), "outline needs `outer`"),
        ];
        for (xsection, expected) in cases {
            let result = build_ifc(&outline_member(xsection.clone(), json!({"w":300,"d":200})));
            assert_eq!(result.warnings.len(), 1, "{xsection}");
            assert_eq!(result.warnings[0].0, "OL");
            let reason = &result.warnings[0].1;
            assert!(reason.contains("invalid outline"), "{reason}");
            assert!(reason.contains(expected), "{xsection}: {reason}");
            assert!(reason.ends_with("rectangle fallback"), "{reason}");
            // The fallback is the labelled one: never the outline.
            assert!(!result.doc.contains("IFCARBITRARY"), "{xsection}");
            assert!(result.doc.contains("IFCRECTANGLEPROFILEDEF("), "{xsection}");
        }
    }

    #[test]
    fn double_angle_materializes_as_two_exact_composite_profiles() {
        for (orientation, w, d) in [("llbb", 212, 150), ("slbb", 312, 100)] {
            let scene = json!({ "meta": { "name": "x" }, "elements": [{
                "id":"2L", "from":[0,0,0], "to":[3000,0,0],
                "section":{"w":w,"d":d}, "xsection":{
                    "shape":"double-angle","d":150,"b":100,"t":10,"gap":12,"orientation":orientation
                }
            }]});
            let result = build_ifc(&scene);
            assert!(result.doc.contains("IFCCOMPOSITEPROFILEDEF("));
            assert_eq!(
                result.doc.matches("IFCARBITRARYCLOSEDPROFILEDEF(").count(),
                2
            );
            assert!(result.warnings.is_empty());
        }
    }

    #[test]
    fn double_angle_outlines_preserve_exact_gap_and_never_overlap() {
        for (orientation, expected_width, expected_depth) in
            [("llbb", 212.0, 150.0), ("slbb", 312.0, 100.0)]
        {
            let [left, right] = double_angle_outlines(150.0, 100.0, 10.0, 12.0, orientation)
                .expect("valid double angle");
            let left_max = left.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
            let right_min = right.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
            let min_x = left
                .iter()
                .chain(&right)
                .map(|p| p[0])
                .fold(f64::INFINITY, f64::min);
            let max_x = left
                .iter()
                .chain(&right)
                .map(|p| p[0])
                .fold(f64::NEG_INFINITY, f64::max);
            let min_y = left
                .iter()
                .chain(&right)
                .map(|p| p[1])
                .fold(f64::INFINITY, f64::min);
            let max_y = left
                .iter()
                .chain(&right)
                .map(|p| p[1])
                .fold(f64::NEG_INFINITY, f64::max);
            assert_eq!(right_min - left_max, 12.0);
            assert_eq!(max_x - min_x, expected_width);
            assert_eq!(max_y - min_y, expected_depth);
            let mut left_tip_y = left
                .iter()
                .filter(|point| point[0] == min_x)
                .map(|point| point[1])
                .collect::<Vec<_>>();
            let mut right_tip_y = right
                .iter()
                .filter(|point| point[0] == max_x)
                .map(|point| point[1])
                .collect::<Vec<_>>();
            left_tip_y.sort_by(f64::total_cmp);
            right_tip_y.sort_by(f64::total_cmp);
            let bottom_leg = vec![-expected_depth / 2.0, -expected_depth / 2.0 + 10.0];
            assert_eq!(left_tip_y, bottom_leg);
            assert_eq!(right_tip_y, bottom_leg);
        }

        let [left, right] =
            double_angle_outlines(150.0, 100.0, 10.0, 0.0, "slbb").expect("touching");
        assert_eq!(
            right.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min)
                - left.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max),
            0.0
        );
        assert!(double_angle_outlines(150.0, 100.0, 10.0, -0.001, "slbb").is_none());
    }

    #[test]
    fn invalid_xsection_falls_back_to_rectangle_with_warning() {
        // tf too large (2·tf >= d) → invalid I-shape → rectangle + one warning.
        let scene = json!({ "meta": { "name": "x" }, "elements": [
            { "id": "bad", "group": "beam", "role": "beam",
              "from": [0,0,0], "to": [3000,0,0], "section": { "w": 100, "d": 200 },
              "meta": { "profile": "W" }, "xsection": { "shape": "i", "d": 200, "bf": 100, "tw": 6, "tf": 120 } }
        ]});
        let b = build_ifc(&scene);
        assert!(b.doc.contains("IFCRECTANGLEPROFILEDEF("));
        assert!(!b.doc.contains("IFCISHAPEPROFILEDEF("));
        assert_eq!(b.warnings.len(), 1);
        assert_eq!(b.warnings[0].0, "bad");
    }

    #[test]
    fn malformed_xsection_non_object_warns_absent_does_not() {
        // A present-but-non-object xsection → rectangle + warning; an absent one → rectangle, no warning.
        let el = |xs: Value| {
            json!({ "meta": { "name": "x" }, "elements": [
                { "id": "m", "group": "beam", "role": "beam", "from": [0,0,0], "to": [3000,0,0],
                  "section": { "w": 100, "d": 200 }, "meta": { "profile": "W" }, "xsection": xs }
            ]})
        };
        let bad = build_ifc(&el(json!("not-an-object")));
        assert_eq!(bad.warnings.len(), 1);
        assert_eq!(bad.warnings[0].0, "m");
        assert!(bad.doc.contains("IFCRECTANGLEPROFILEDEF("));
        // Absent xsection → no warning (backward compat).
        let absent = build_ifc(&json!({ "meta": { "name": "x" }, "elements": [
            { "id": "m", "group": "beam", "from": [0,0,0], "to": [3000,0,0], "section": { "w": 100, "d": 200 } }
        ]}));
        assert!(absent.warnings.is_empty());
    }

    #[test]
    fn role_types_brace_as_member_and_column_as_column() {
        let scene = json!({ "meta": { "name": "x" }, "elements": [
            { "id": "br", "group": "W12X19", "role": "brace",
              "from": [0,0,0], "to": [3000,0,3000], "section": { "w": 100, "d": 300 },
              "meta": { "profile": "W12X19" } },
            { "id": "co", "group": "W14X193", "role": "column",
              "from": [0,0,0], "to": [0,0,3000], "section": { "w": 400, "d": 400 },
              "meta": { "profile": "W14X193" } }
        ]});
        let b = build_ifc(&scene);
        assert_eq!(b.doc.matches("IFCMEMBER(").count(), 1); // brace
        assert_eq!(b.doc.matches("IFCCOLUMN(").count(), 1);
        assert_eq!(b.columns, 1);
        assert_eq!(b.beams, 0);
    }

    #[test]
    fn the_receipt_marks_only_members_whose_facing_is_convention() {
        // Issue #432: inside the vertical band the zero frame is seeded from scene `+X`
        // and the section's facing is convention, not geometry. The receipt says so per
        // member, and says nothing for the ordinary case, so a reader reconciling this
        // file against another toolchain can find the members the two may legitimately
        // disagree about. `lean` is one step past the threshold, `plumb` a true column.
        let scene = json!({ "meta": { "name": "x" }, "elements": [
            { "id": "plumb", "group": "g", "from": [0,0,0], "to": [0,0,3000],
              "section": { "w": 400, "d": 400 } },
            { "id": "lean", "group": "g", "from": [0,0,0], "to": [3.003,0,3000],
              "section": { "w": 400, "d": 400 } },
            { "id": "beam", "group": "g", "from": [0,0,0], "to": [3000,0,0],
              "section": { "w": 400, "d": 400 } }
        ]});
        let zero_frame_of = |id: &str| {
            build_ifc(&scene)
                .emitted
                .iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
                .and_then(|row| row.get("zeroFrame").and_then(Value::as_str))
                .map(str::to_string)
        };
        assert_eq!(zero_frame_of("plumb").as_deref(), Some("vertical-seed"));
        assert_eq!(zero_frame_of("lean"), None);
        assert_eq!(zero_frame_of("beam"), None);
    }

    #[test]
    fn dry_run_returns_counts_and_writes_nothing() {
        let out = ifc_write(&json!({ "scene": sample_scene() }), true).unwrap();
        assert_eq!(out["members"].as_u64().unwrap(), 2);
        assert_eq!(out["columns"].as_u64().unwrap(), 1);
        assert_eq!(out["beams"].as_u64().unwrap(), 1);
        assert!(out["bytes"].as_u64().unwrap() > 0);
        assert!(out["warnings"].as_array().unwrap().is_empty());
        assert!(out.get("path").is_none());
    }

    #[test]
    fn brace_group_fallback_when_no_role() {
        let scene = json!({
            "meta": { "name": "x" },
            "elements": [
                { "id": "BR1", "group": "brace", "from": [0,0,0], "to": [3000,0,3000],
                  "section": { "w": 90, "d": 90 }, "meta": { "profile": "L90" } }
            ]
        });
        let b = build_ifc(&scene);
        assert_eq!(b.members, 1);
        assert_eq!(b.columns, 0);
        assert_eq!(b.beams, 0);
        assert_eq!(b.doc.matches("IFCMEMBER(").count(), 1);
        assert_eq!(b.profiles.get("L90"), Some(&1));
    }

    #[test]
    fn degenerate_and_malformed_elements_are_skipped() {
        let scene = json!({
            "meta": { "name": "x" },
            "elements": [
                { "id": "ZERO", "group": "beam", "from": [0,0,0], "to": [0,0,0] },
                { "id": "SHORT", "group": "beam", "from": [0,0], "to": [1,1] },
                { "id": "OK", "group": "beam", "from": [0,0,0], "to": [1000,0,0] }
            ]
        });
        let b = build_ifc(&scene);
        assert_eq!(b.members, 1);
        assert_eq!(b.beams, 1);
    }

    #[test]
    fn writes_a_triangulated_mesh_element() {
        let scene = json!({
            "meta": { "name": "conn" },
            "elements": [
                { "id": "PL-1", "kind": "mesh", "group": "connection",
                  "positions": [0.0,0.0,0.0, 100.0,0.0,0.0, 100.0,100.0,0.0, 0.0,100.0,0.0],
                  "indices": [0,1,2, 0,2,3],
                  "meta": { "profile": "PLATE" } }
            ]
        });
        let b = build_ifc(&scene);
        assert_eq!(b.members, 1);
        assert_eq!(b.meshes, 1);
        assert_eq!(b.profiles.get("PLATE"), Some(&1));
        assert_eq!(b.doc.matches("IFCTRIANGULATEDFACESET(").count(), 1);
        assert!(b.doc.contains("((1,2,3),(1,3,4))"));
        assert!(b.doc.contains("'Tessellation'"));
        // The vertices themselves, in order and in their slots. The source gates prove
        // every ordinate is spelled through `r()`; only the content proves it is the
        // RIGHT ordinate — an X/Y swap emits well-formed tokens in the wrong places (#600).
        assert!(
            b.doc.contains(
                "IFCCARTESIANPOINTLIST3D(((0.0,0.0,0.0),(100.0,0.0,0.0),(100.0,100.0,0.0),(0.0,100.0,0.0)))"
            ),
            "the mesh vertices must reach the point list unchanged and in order:\n{}",
            b.doc
        );
    }

    #[test]
    fn styled_and_unstyled_mesh() {
        // A mesh with a valid group colour gets a styled item; one without gets none.
        let styled = json!({ "meta": { "name": "x" }, "groups": [{ "key": "c", "color": "#abcdef" }], "elements": [
            { "id": "m", "kind": "mesh", "group": "c",
              "positions": [0,0,0, 1,0,0, 1,1,0], "indices": [0,1,2] }
        ]});
        let plain = json!({ "meta": { "name": "x" }, "elements": [
            { "id": "m", "kind": "mesh", "group": "c",
              "positions": [0,0,0, 1,0,0, 1,1,0], "indices": [0,1,2] }
        ]});
        assert_eq!(build_ifc(&styled).doc.matches("IFCSTYLEDITEM(").count(), 1);
        assert_eq!(build_ifc(&plain).doc.matches("IFCSTYLEDITEM(").count(), 0);
    }

    #[test]
    fn missing_scene_is_a_validation_error() {
        let err = ifc_write(&json!({}), true).unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)));
    }

    #[test]
    fn non_object_scene_is_a_validation_error() {
        let err = ifc_write(&json!({ "scene": "nope" }), true).unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)));
    }

    #[test]
    fn s_lit_applies_part21_escaping() {
        assert_eq!(s_lit("plain text"), "'plain text'");
        assert_eq!(s_lit("a'b"), "'a''b'");
        assert_eq!(s_lit("a\\b"), "'a\\\\b'");
        assert_eq!(s_lit("a\u{2014}b"), "'a\\X2\\2014\\X0\\b'");
    }

    #[test]
    fn polyline_emitter_only_closes_profile_boundaries() {
        let mut open = Spf::new();
        emit_polyline2(&mut open, &[[0.0, 0.0], [1.0, 0.0]], false);
        assert!(open.buf.contains("IFCPOLYLINE((#1,#2))"));

        let mut closed = Spf::new();
        emit_polyline2(&mut closed, &[[0.0, 0.0], [1.0, 0.0]], true);
        assert!(closed.buf.contains("IFCPOLYLINE((#1,#2,#1))"));
    }

    pub(super) fn connection_scene() -> Value {
        json!({
            "meta": { "name": "Connection and grid", "units": "mm", "sourceId": "takeoff-1", "sceneHash": "sha256:test" },
            "elements": [
                { "id": "BEAM-1", "kind": "member", "role": "beam",
                  "from": [0,0,0], "to": [3000,0,0], "section": { "w": 200, "d": 400 } },
                { "id": "PL-1", "kind": "plate", "material": "S355",
                  "frame": { "origin": [100,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
                  "outline": [[-100,-150],[100,-150],[100,150],[-100,150]], "thicknessMm": 12,
                  "holes": [{ "id": "PL-1-H-INDEPENDENT", "center": [0,100], "diameterMm": 22 }] },
                { "id": "SHANK-1", "kind": "bolt-shank", "axis": { "from": [100,0,-20], "to": [100,0,20] },
                  "diameterMm": 20, "fastener": { "role": "shear-bolt" } },
                { "id": "HEAD-1", "kind": "bolt-head", "center": [100,0,24], "axis": [0,0,1],
                  "acrossFlatsMm": 30, "thicknessMm": 8 },
                { "id": "NUT-1", "kind": "nut", "center": [100,0,-24], "axis": [0,0,1],
                  "acrossFlatsMm": 30, "thicknessMm": 10, "fastener": { "role": "nut" } },
                { "id": "WASHER-1", "kind": "washer", "center": [100,0,-16], "axis": [0,0,1],
                  "outerDiameterMm": 36, "innerDiameterMm": 22, "thicknessMm": 3 }
            ],
            "operations": [
                { "id": "BA-1", "kind": "bolt-array", "partToBoltTo": "PL-1", "partToBeBolted": "BEAM-1",
                  "frame": { "origin": [100,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
                  "uOffsetsMm": [0], "vOffsetsMm": [0], "diameterMm": 20, "standard": "A325N", "toleranceMm": 2,
                  "boltType": "shop", "components": { "bolt": true, "nut": true, "washer": true },
                  "instances": [{ "id": "BA-1-I1", "point": [100,0,0], "shankId": "SHANK-1", "headId": "HEAD-1",
                    "nutIds": ["NUT-1"], "washerIds": ["WASHER-1"],
                    "holeEffects": [
                      { "id": "BA-1-H-PL", "targetId": "PL-1", "center": [100,0,0], "axis": [0,0,1], "diameterMm": 22 },
                      { "id": "BA-1-H-BEAM", "targetId": "BEAM-1", "center": [100,0,0], "axis": [0,0,1], "diameterMm": 22 }
                    ] }] },
                { "id": "WELD-1", "kind": "weld", "mainId": "BEAM-1", "secondaryId": "PL-1",
                  "path": [[0,0,0],[0,100,0]], "weldType": "fillet", "sizeMm": 6, "around": false, "shop": true },
                { "id": "CUT-1", "kind": "boolean-cut", "targetId": "BEAM-1",
                  "tool": { "kind": "cylinder", "axis": { "from": [0,0,-10], "to": [0,0,10] }, "diameterMm": 20 } }
            ],
            "referenceSystems": [{
                "id": "GRID-1", "kind": "structural-grid", "name": "Main grid", "origin": [0,0,0],
                "axes": [
                  { "id": "GRID-X-A", "direction": "x", "offsetMm": 0, "label": "A" },
                  { "id": "GRID-Y-1", "direction": "y", "offsetMm": 0, "label": "1" }
                ],
                "levels": [{ "id": "LEVEL-0", "elevationMm": 0, "label": "TOS 0" }],
                "bounds": { "minX": -1000, "maxX": 4000, "minY": -2000, "maxY": 2000 }
            }]
        })
    }

    #[test]
    fn writes_connection_products_voids_grid_and_exhaustive_receipt() {
        let scene = connection_scene();
        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        assert_eq!(built.doc.matches("IFCPLATE(").count(), 1);
        assert_eq!(built.doc.matches("IFCMECHANICALFASTENER(").count(), 1);
        assert_eq!(built.doc.matches("IFCOPENINGELEMENT(").count(), 2);
        // Two bolt-hole-effect openings + one cylinder cut (CUT-1) now voided as an IfcVoidingFeature(.HOLE.).
        assert_eq!(built.doc.matches("IFCRELVOIDSELEMENT(").count(), 3);
        assert_eq!(built.doc.matches("IFCVOIDINGFEATURE(").count(), 1);
        assert!(
            built.doc.contains(".HOLE.)"),
            "the cylinder cut is a HOLE voiding feature"
        );
        // WELD-1 is materialized as an IfcFastener(.WELD.) realizing the member↔plate connection.
        assert_eq!(built.doc.matches("IFCFASTENER(").count(), 1);
        assert_eq!(
            built
                .doc
                .matches("IFCRELCONNECTSWITHREALIZINGELEMENTS(")
                .count(),
            1
        );
        assert!(
            built.doc.contains("'Pset_FastenerWeld'")
                && built.doc.contains("IFCPOSITIVELENGTHMEASURE(6.0)")
        );
        // The artifact is bound to the exact exported scene identity.
        assert!(
            built.doc.contains("'Pset_AWARE_ExportIdentity'")
                && built.doc.contains("IFCIDENTIFIER('takeoff-1')")
        );
        assert_eq!(built.doc.matches("IFCGRID(").count(), 1);
        assert_eq!(built.doc.matches("IFCGRIDAXIS(").count(), 2);
        assert_eq!(built.doc.matches("IFCANNOTATION(").count(), 1);
        assert_eq!(built.profiles.get("BOLT-SHANK"), Some(&1));
        assert_eq!(built.profiles.get("BOLT-HEAD"), Some(&1));
        assert_eq!(built.profiles.get("NUT"), Some(&1));
        assert_eq!(built.profiles.get("WASHER"), Some(&1));
        assert!(built.doc.contains("'Elevation datum'"));
        assert!(built.doc.contains(".BOLT."));
        let fastener_line = built
            .doc
            .lines()
            .find(|line| line.contains("IFCMECHANICALFASTENER("))
            .unwrap();
        assert!(
            fastener_line.contains(",$,20.0,40.0,.BOLT.);"),
            "the grouped array carries bolt semantics and nominal dimensions"
        );
        let grouped_shape_line = built
            .doc
            .lines()
            .find(|line| {
                line.contains("IFCSHAPEREPRESENTATION(")
                    && line.contains("'Body','SweptSolid'")
                    && line.matches('#').count() == 6
            })
            .expect("one grouped body shape must contain four fastener solids");
        assert_eq!(
            grouped_shape_line.matches('#').count(),
            6,
            "entity id, context, and four physical component solids"
        );
        // Welds and copes are now materialized, so nothing is left unsupported.
        assert_eq!(built.unsupported.len(), 0);
        assert_eq!(built.emitted.len(), 17);
        assert!(built.failed.is_empty());
        let ids = built
            .emitted
            .iter()
            .filter_map(|row| row.get("id").and_then(Value::as_str))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            ids.len(),
            built.emitted.len(),
            "every receipt row is unique"
        );
        let receipt_ids = built
            .emitted
            .iter()
            .filter_map(|row| row.get("id").and_then(Value::as_str))
            .collect::<Vec<_>>();
        let position = |id| {
            receipt_ids
                .iter()
                .position(|candidate| *candidate == id)
                .unwrap()
        };
        assert!(position("GRID-1") < position("GRID-X-A"));
        assert!(position("GRID-X-A") < position("GRID-Y-1"));
        assert!(position("GRID-Y-1") < position("LEVEL-0"));
        assert!(
            built
                .doc
                .contains("IFCCARTESIANPOINT((17.32050807569,0.0))"),
            "phaseRad=0 places the first hex vertex on local +u"
        );
        let group_guid = record_guid("bolt-array", "BA-1");
        for id in ["BA-1", "BA-1-I1", "SHANK-1", "HEAD-1", "NUT-1", "WASHER-1"] {
            let row = built
                .emitted
                .iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
                .unwrap();
            assert_eq!(
                row.get("ifcGuid").and_then(Value::as_str),
                Some(group_guid.as_str()),
                "{id} must resolve to the selectable bolt-array product"
            );
        }
    }

    #[test]
    fn record_global_id_is_stable_and_pinned() {
        assert_eq!(record_guid("element", "PL-1"), "0YATHppfuyHQeKy4B2inuk");
        let before = build_ifc(&connection_scene()).doc;
        let mut after_scene = connection_scene();
        after_scene["elements"].as_array_mut().unwrap().insert(
            0,
            json!({ "id": "UNRELATED", "kind": "member", "from": [0,0,0], "to": [0,0,1000] }),
        );
        let after = build_ifc(&after_scene).doc;
        let gid = record_guid("element", "PL-1");
        assert!(before.contains(&s_lit(&gid)));
        assert!(after.contains(&s_lit(&gid)));
    }

    #[test]
    fn rejects_duplicate_ids_and_explicit_non_mm_units() {
        let mut duplicate = connection_scene();
        duplicate["referenceSystems"][0]["levels"][0]["id"] = json!("PL-1");
        let err = ifc_write(&json!({ "scene": duplicate }), true).unwrap_err();
        assert!(err.to_string().contains("duplicate scene record id `PL-1`"));

        let mut metres = connection_scene();
        metres["meta"]["units"] = json!("m");
        let err = ifc_write(&json!({ "scene": metres }), true).unwrap_err();
        assert!(err.to_string().contains("only `mm` is accepted"));

        let mut numeric = connection_scene();
        numeric["meta"]["units"] = json!(1);
        let err = ifc_write(&json!({ "scene": numeric }), true).unwrap_err();
        assert!(err.to_string().contains("must be the string `mm`"));
    }

    #[test]
    fn connection_validation_accepts_zero_tolerance_and_line_participants() {
        let mut scene = connection_scene();
        scene["elements"][0]["kind"] = json!("line");
        scene["operations"].as_array_mut().unwrap().remove(2);
        scene["operations"][0]["toleranceMm"] = json!(0);
        for effect in scene["operations"][0]["instances"][0]["holeEffects"]
            .as_array_mut()
            .unwrap()
        {
            effect["diameterMm"] = json!(20);
        }

        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        assert_eq!(built.doc.matches("IFCOPENINGELEMENT(").count(), 2);
        assert!(built.failed.is_empty());
    }

    #[test]
    fn connection_validation_rejects_non_cartesian_instance_counts() {
        let mut scene = connection_scene();
        scene["operations"][0]["uOffsetsMm"] = json!([0, 100]);
        let err = validate_scene(&scene).unwrap_err();
        assert!(err.to_string().contains("Cartesian offset count"));

        let mut duplicate = connection_scene();
        duplicate["operations"][0]["uOffsetsMm"] = json!([0, 0]);
        let err = validate_scene(&duplicate).unwrap_err();
        assert!(err.to_string().contains("unique offsets"));
    }

    #[test]
    fn connection_validation_rejects_disabled_or_non_boolean_bolt_components() {
        let mut disabled = connection_scene();
        disabled["operations"][0]["components"]["bolt"] = json!(false);
        let err = validate_scene(&disabled).unwrap_err();
        assert!(err.to_string().contains("components.bolt` must be true"));

        let mut non_boolean = connection_scene();
        non_boolean["operations"][0]["components"]["washer"] = json!("yes");
        let err = validate_scene(&non_boolean).unwrap_err();
        assert!(
            err.to_string()
                .contains("components.washer` must be boolean")
        );
    }

    #[test]
    fn connection_validation_requires_bolt_standard_and_grid_labels_and_levels() {
        let mut no_standard = connection_scene();
        no_standard["operations"][0]
            .as_object_mut()
            .unwrap()
            .remove("standard");
        let err = validate_scene(&no_standard).unwrap_err();
        assert!(err.to_string().contains("standard"));

        let mut no_axis_label = connection_scene();
        no_axis_label["referenceSystems"][0]["axes"][0]
            .as_object_mut()
            .unwrap()
            .remove("label");
        let err = validate_scene(&no_axis_label).unwrap_err();
        assert!(err.to_string().contains("axes[0].label"));

        let mut no_level_label = connection_scene();
        no_level_label["referenceSystems"][0]["levels"][0]
            .as_object_mut()
            .unwrap()
            .remove("label");
        let err = validate_scene(&no_level_label).unwrap_err();
        assert!(err.to_string().contains("levels[0].label"));

        let mut empty_levels = connection_scene();
        empty_levels["referenceSystems"][0]["levels"] = json!([]);
        let err = validate_scene(&empty_levels).unwrap_err();
        assert!(err.to_string().contains("at least one elevation datum"));
    }

    #[test]
    fn connection_validation_rejects_plate_holes_outside_or_overlapping() {
        let mut outside = connection_scene();
        outside["elements"][1]["holes"][0]["center"] = json!([95, 100]);
        let err = validate_scene(&outside).unwrap_err();
        assert!(err.to_string().contains("wholly inside the plate outline"));

        let mut overlap = connection_scene();
        overlap["elements"][1]["holes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "PL-1-H-OVERLAP", "center": [0,110], "diameterMm": 22 }));
        let err = validate_scene(&overlap).unwrap_err();
        assert!(err.to_string().contains("must not overlap or touch"));

        let mut bowtie = connection_scene();
        bowtie["elements"][1]["outline"] =
            json!([[-100, -150], [100, 150], [-100, 150], [100, -150]]);
        let err = validate_scene(&bowtie).unwrap_err();
        assert!(err.to_string().contains("nonzero, simple polygon"));
    }

    #[test]
    fn connection_openings_cover_the_shank_and_the_actual_ply() {
        let built = build_ifc(&connection_scene());
        // Plate 12 mm, shank -20..20. The 400 mm solid beam is a separate target.
        assert!(built.doc.contains(",42.0);"));
        assert!(built.doc.contains(",402.0);"));
        let plate = Target::Plate {
            origin: [0., 0., 101.5],
            normal: [0., 0., 1.],
            thickness: 3.,
            extent: 36.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&plate),
            [[0., 0., -80.], [0., 0., 80.]],
            [0.; 3],
            [0., 0., -1.],
            11.,
        );
        assert_eq!((lo, hi), (-104., 81.));
        let tilted = Target::Plate {
            origin: [0.; 3],
            normal: [0.6, 0., 0.8],
            thickness: 12.,
            extent: 180.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&tilted),
            [[0., 0., -1.], [0., 0., 1.]],
            [0.; 3],
            [0., 0., 1.],
            11.,
        );
        assert!(
            lo < -15.75 && hi > 15.75,
            "the entire rim of the oblique bore clears both plate faces"
        );
    }

    #[test]
    fn short_and_through_bolts_cut_only_the_reached_flange_or_tube_walls() {
        let mut scene = connection_scene();
        for (profile, top, bottom) in [
            (
                json!({"shape":"i","d":254,"bf":254,"tf":14.2,"tw":8.6}),
                127.,
                112.8,
            ),
            (json!({"shape":"rhs","d":100,"b":100,"t":4}), 50., 46.),
            (json!({"shape":"chs","od":100,"t":4}), 50., 46.),
        ] {
            let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&profile),
                width: top * 2.,
                depth: top * 2.,
                length: 3000.,
            };
            for end in [top + 2., top - 1., bottom - 2., -top - 10.] {
                let opening::Span(lo, hi) = opening::opening(
                    Some(&target),
                    [[100., 0., top + 20.], [100., 0., end]],
                    [100., 0., 0.],
                    [0., 0., 1.],
                    11.,
                );
                assert!(hi > top && lo < bottom);
                if end > 0. {
                    assert!(lo > -bottom);
                } else {
                    assert!(lo < -top);
                }
            }
            let inside = if profile["shape"] == "chs" {
                (bottom * bottom - 11.0_f64.powi(2)).sqrt()
            } else {
                bottom
            };
            scene["elements"][0]["xsection"] = profile;
            scene["elements"][0]["section"] = json!({"w":top*2.,"d":top*2.});
            scene["elements"][2]["axis"] = json!({"from":[100,0,top+20.],"to":[100,0,top-1.]});
            validate_scene(&scene).unwrap();
            let built = build_ifc(&scene);
            assert!(built.doc.contains(&format!(",{});", r(top + 22. - inside))));
        }
    }

    #[test]
    fn oblique_short_bores_clear_the_rim_at_the_nearest_wall() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let rhs = json!({"shape":"rhs","d":100,"b":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&rhs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        // The bolt enters the side, although its vertical component is larger.
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 50., 0.], [100., 49.4, -0.8]],
            [100., 50., 0.],
            [0., 0.6, 0.8],
            5.,
        );
        assert!(lo < -13.33 && lo > -20. && hi > 6.66 && hi < 10.);
        let flange = json!({"shape":"i","d":254,"bf":254,"tf":14.2,"tw":8.6});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&flange),
            width: 254.,
            depth: 254.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 0., 127.], [99.4, 0., 126.2]],
            [100., 0., 127.],
            [0.6, 0., 0.8],
            11.,
        );
        assert!(lo < -(14.2 + 11. * 0.6) / 0.8 && hi > 11. * 0.6 / 0.8 && lo > -30.);
    }

    #[test]
    fn oblique_flange_entry_does_not_extend_to_the_web_and_axial_bores_cover_solid_stock() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"i","d":254,"bf":254,"tf":14.2,"tw":8.6});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 254.,
            depth: 254.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 90., 127.], [100., 89.2, 126.4]],
            [100., 90., 127.],
            [0., 0.8, 0.6],
            11.,
        );
        assert!(lo < -38.3 && lo > -40. && hi > 14.66, "{lo}..{hi}");
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: None,
            width: 40.,
            depth: 40.,
            length: 80.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[0.; 3], [12., 0., 0.]],
            [0.; 3],
            [1., 0., 0.],
            4.,
        );
        assert_eq!((lo, hi), (-1., 81.));
    }

    #[test]
    fn cutter_clearance_never_nicks_an_unreached_opposite_ply() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        for (xs, end, limit) in [
            (
                json!({"shape":"i","d":254,"bf":254,"tf":14.2,"tw":8.6}),
                -112.3,
                -112.8,
            ),
            (
                json!({"shape":"chs","od":100,"t":4}),
                -45.,
                -(46.0_f64.powi(2) - 11.0_f64.powi(2)).sqrt(),
            ),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: 254.,
                depth: 254.,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[100., 0., 150.], [100., 0., end]],
                [100., 0., 0.],
                [0., 0., 1.],
                11.,
            );
            assert!(lo >= limit - 1e-9 && lo < 0. && hi > 150., "{lo}..{hi}");
        }
    }

    #[test]
    fn a_tube_wall_beyond_the_member_end_is_not_the_nearest_ply() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        for xs in [
            json!({"shape":"rhs","b":100,"d":100,"t":4}),
            json!({"shape":"chs","od":100,"t":4}),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: 100.,
                depth: 100.,
                length: 3000.,
            };
            // At z=46 the axis is outside the member (x=-24.5). The bottom wall is at x>44.
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[2.5, 0., 10.], [1., 0., 12.]],
                [10., 0., 0.],
                [-0.6, 0., 0.8],
                5.,
            );
            assert!(lo < -62.5 && hi < 20., "{lo}..{hi}");
        }
    }

    #[test]
    fn a_flange_root_and_bores_overhanging_a_member_end_still_clear_the_ply() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let flange = json!({"shape":"i","d":100,"bf":100,"tf":5,"tw":6});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&flange),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 2., 50.], [100., 1.4, 49.2]],
            [100., 2., 50.],
            [0., 0.6, 0.8],
            5.,
        );
        assert!(
            (lo + 10.).abs() < 1e-9 && (hi - 4.75).abs() < 1e-9,
            "{lo}..{hi}"
        );
        for xs in [
            flange,
            json!({"shape":"rhs","b":100,"d":100,"t":4}),
            json!({"shape":"chs","od":100,"t":4}),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: 100.,
                depth: 100.,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[-2., 0., 60.], [-2., 0., 49.]],
                [-2., 0., 0.],
                [0., 0., 1.],
                5.,
            );
            assert!(lo <= 45. && lo > 0. && hi > 50., "{lo}..{hi}");
        }
    }

    #[test]
    fn a_near_rim_beats_a_far_centreline_and_a_shallow_tilt_is_not_a_web_bolt() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        for xs in [
            json!({"shape":"rhs","b":100,"d":100,"t":4}),
            json!({"shape":"i","d":100,"bf":100,"tf":5,"tw":6}),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: 100.,
                depth: 100.,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[-5., 0., 50.], [-4.4, 0., 49.2]],
                [32.5, 0., 0.],
                [-0.6, 0., 0.8],
                5.,
            );
            assert!(lo > 0. && hi > 62.5, "{lo}..{hi}");
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[100., 0., 50.], [100., -0.06, 44.]],
                [100., 0., 50.],
                normalized3([0., 0.01, 1.]).unwrap(),
                5.,
            );
            assert!(lo > -10. && hi > 0., "{lo}..{hi}");
        }
    }

    #[test]
    fn a_round_wall_needs_one_bore_point_inside_both_the_wall_and_the_end() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"chs","od":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[0.9, 40., 0.8], [0.3, 40., 1.6]],
            [1.5, 40., 0.],
            [-0.6, 0., 0.8],
            5.,
        );
        assert!(lo < -37.5 && hi < 8., "{lo}..{hi}");
    }

    #[test]
    fn in_plane_flange_holes_and_continuous_round_chords_clear_the_stock() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"i","d":100,"bf":100,"tf":5,"tw":6});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 50., 48.], [100., 49., 48.]],
            [100., 0., 48.],
            [0., 1., 0.],
            1.,
        );
        assert_eq!((lo, hi), (-51., 51.));
        let xs = json!({"shape":"chs","od":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[3., 47., -12.], [2.4, 47., -11.2]],
            [-6., 47., 0.],
            [-0.6, 0., 0.8],
            2.,
        );
        assert!(lo < -20. && hi >= -10., "{lo}..{hi}");
    }

    #[test]
    fn a_flange_corner_must_be_inside_the_round_bore_to_count() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"i","d":100,"bf":100,"tf":5,"tw":6});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        // Four mm beyond the end leaves only three mm for transverse reach.
        // Descending misses the corner by four mm, ascending touches it.
        for sign in [-1., 1.] {
            let opening::Span(_, hi) = opening::opening(
                Some(&target),
                [
                    [-4., -53.8, 45. + 1.6 * sign],
                    [-4., -53.2, 45. + 2.4 * sign],
                ],
                [-4., -55., 45.],
                [0., 0.6, 0.8 * sign],
                5.,
            );
            if sign < 0. {
                assert!(hi > 96.6, "{hi}");
            } else {
                assert!(hi > 7. && hi < 20., "{hi}");
            }
        }
    }

    #[test]
    fn oblique_end_bores_use_actual_rhs_contact_and_clear_a_web_without_flanges() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"rhs","b":100,"d":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[2.8, 36.76, 7.68], [2.2, 37.24, 8.32]],
            [10., 31., 0.],
            [-0.6, 0.48, 0.64],
            5.,
        );
        assert!(lo < -78. && hi < 16., "{lo}..{hi}");
        let xs = json!({"shape":"i","d":100,"bf":100,"tf":5,"tw":6});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 80.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[40., 0., 0.], [40.8, 0., 0.6]],
            [40., 0., 0.],
            [0.8, 0., 0.6],
            2.,
        );
        assert!(lo < -50. && hi > 50., "{lo}..{hi}");
    }

    #[test]
    fn web_bolt_without_flange_contact_and_overhanging_circle_keep_the_air_gap() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"i","d":300,"bf":150,"tf":10,"tw":12});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 150.,
            depth: 300.,
            length: 3000.,
        };
        let axis = normalized3([0., 0.04, 1.]).unwrap();
        let center = [100., 5., 0.];
        let opening::Span(_, hi) = opening::opening(
            Some(&target),
            [center, add3(center, axis)],
            center,
            axis,
            3.,
        );
        assert!(hi > 99. && hi < 110., "{hi}");
        let xs = json!({"shape":"chs","od":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[-4., 40., 40.], [-4., 40., -12.]],
            [-4., 40., 0.],
            [0., 0., 1.],
            5.,
        );
        assert!(lo > -16. && hi > 40., "{lo}..{hi}");
    }

    #[test]
    fn oblique_short_grip_picks_the_first_web_and_preserves_a_clear_tube_cavity() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"i","d":300,"bf":150,"tf":10,"tw":12});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 150.,
            depth: 300.,
            length: 3000.,
        };
        let opening::Span(_, hi) = opening::opening(
            Some(&target),
            [[-8., 4.68, -8.], [-4., 4.84, -4.]],
            [0., 5., 0.],
            normalized3([1., 0.04, 1.]).unwrap(),
            3.,
        );
        assert!(hi > 140. && hi < 150., "{hi}");
        let xs = json!({"shape":"chs","od":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[130., 40., 40.], [94., 40., -8.]],
            [100., 40., 0.],
            [0.6, 0., 0.8],
            5.,
        );
        assert!(lo <= -10. && lo > -12. && hi > 50., "{lo}..{hi}");
    }

    #[test]
    fn oblique_rim_clearance_does_not_count_as_through_penetration() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"chs","od":100,"t":4});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 100.,
            depth: 100.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[37.5, 40., -40.], [0.6, 40., 9.2]],
            [7.5, 40., 0.],
            [-0.6, 0., 0.8],
            5.,
        );
        assert!(lo < -50. && (11.5..12.).contains(&hi), "{lo}..{hi}");
    }

    #[test]
    fn a_rim_only_hit_is_not_a_second_through_wall() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        for (xs, end) in [
            (json!({"shape":"rhs","b":100,"d":100,"t":4}), [0., 0., 44.]),
            (json!({"shape":"chs","od":100,"t":4}), [-2.4, 0., 47.2]),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: 100.,
                depth: 100.,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[78., 0., -60.], end],
                [33., 0., 0.],
                [-0.6, 0., 0.8],
                5.,
            );
            assert!(lo < -75. && hi < 54., "{lo}..{hi}");
        }
    }

    #[test]
    fn a_short_shank_between_walls_compares_both_bore_distances() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        for xs in [
            json!({"shape":"rhs","b":100,"d":100,"t":4}),
            json!({"shape":"chs","od":100,"t":4}),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: 100.,
                depth: 100.,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[34.2, 0., -1.6], [33.6, 0., -0.8]],
                [33., 0., 0.],
                [-0.6, 0., 0.8],
                5.,
            );
            assert!(lo < -62.5 && hi < 1., "{lo}..{hi}");
        }
    }

    #[test]
    fn short_shanks_clear_round_stock_custom_rings_and_the_near_angle_only() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        for (profile, expected) in [
            (
                json!({"shape":"solid-circle","diameter":200}),
                (-101., 101.),
            ),
            (
                json!({"shape":"outline","outer":[[-100,-100],[100,-100],[100,100],[-100,100]]}),
                (-101., 101.),
            ),
        ] {
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&profile),
                width: 200.,
                depth: 200.,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[100., 0., -20.], [100., 0., 20.]],
                [100., 0., 0.],
                [0., 0., 1.],
                5.,
            );
            assert_eq!((lo, hi), expected);
        }
        let hollow = json!({"shape":"outline","outer":[[-100,-100],[100,-100],[100,100],[-100,100]],"holes":[[[-50,-50],[50,-50],[50,50],[-50,50]]]});
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&hollow),
            width: 200.,
            depth: 200.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 0., 70.], [100., 0., 90.]],
            [100., 0., 0.],
            [0., 0., 1.],
            5.,
        );
        assert_eq!((lo, hi), (49., 101.));
        for (mode, w, d) in [("llbb", 212., 150.), ("slbb", 312., 100.)] {
            let xs =
                json!({"shape":"double-angle","b":100,"d":150,"gap":12,"t":10,"orientation":mode});
            let target = Target::Member {
                origin: [0.; 3],
                frame,
                profile: Some(&xs),
                width: w,
                depth: d,
                length: 3000.,
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[100., 9., 0.], [100., 13., 0.]],
                [100., 0., 0.],
                [0., 1., 0.],
                5.,
            );
            assert_eq!((lo, hi), (5., 17.));
            // The outstanding leg is at a different elevation in each orientation.
            let (z, expected) = if mode == "llbb" {
                (-70., (-76., -64.))
            } else {
                (-45., (-51., -39.))
            };
            let opening::Span(lo, hi) = opening::opening(
                Some(&target),
                [[100., 50., z - 1.], [100., 50., z + 1.]],
                [100., 50., 0.],
                [0., 0., 1.],
                5.,
            );
            assert_eq!((lo, hi), expected);
        }
    }

    #[test]
    fn a_narrow_notch_cannot_hide_material_from_the_rim() {
        let frame = member_frame([0.; 3], [3000., 0., 0.], 0., SceneUp::Z).unwrap();
        let xs = json!({"shape":"outline","outer":[[-100,-100],[100,-100],[100,100],[2,100],[2,50],[-2,50],[-2,100],[-100,100]]});
        assert!(parse_outline(xs.as_object().unwrap(), Some((200., 200.))).is_ok());
        let target = Target::Member {
            origin: [0.; 3],
            frame,
            profile: Some(&xs),
            width: 200.,
            depth: 200.,
            length: 3000.,
        };
        let opening::Span(lo, hi) = opening::opening(
            Some(&target),
            [[100., 0., -20.], [100., 0., 20.]],
            [100., 0., 0.],
            [0., 0., 1.],
            5.,
        );
        assert_eq!((lo, hi), (-101., 101.));
    }

    #[test]
    fn connection_openings_cover_fastener_and_mesh_participants() {
        let mut fastener = connection_scene();
        fastener["elements"].as_array_mut().unwrap().push(json!({
            "id": "TARGET-ROD",
            "kind": "rod",
            "axis": { "from": [95,0,0], "to": [105,0,0] },
            "diameterMm": 1000
        }));
        fastener["operations"][0]["partToBeBolted"] = json!("TARGET-ROD");
        fastener["operations"][0]["instances"][0]["holeEffects"][1]["targetId"] =
            json!("TARGET-ROD");
        validate_scene(&fastener).unwrap();
        let built = build_ifc(&fastener);
        let fastener_depth = 2.0 * (10.0_f64.powi(2) + 2.0 * 1000.0_f64.powi(2)).sqrt() + 2.0;
        assert!(
            built.doc.contains(&format!(",{});", r(fastener_depth))),
            "transverse openings must span the complete standalone fastener"
        );

        let mut mesh = connection_scene();
        mesh["elements"][0] = json!({
            "id": "BEAM-1",
            "kind": "mesh",
            "positions": [0,0,-500, 1000,0,500, 0,1000,500],
            "indices": [0,1,2]
        });
        validate_scene(&mesh).unwrap();
        let built = build_ifc(&mesh);
        let mesh_depth =
            2.0 * (1000.0_f64.powi(2) + 1000.0_f64.powi(2) + 1000.0_f64.powi(2)).sqrt() + 2.0;
        assert!(
            built.doc.contains(&format!(",{});", r(mesh_depth))),
            "mesh openings must span the complete authored mesh bounds"
        );
    }

    #[test]
    fn grouped_bolt_array_rejects_mixed_authored_materials() {
        let mut scene = connection_scene();
        scene["elements"][2]["material"] = json!("A325");
        scene["elements"][3]["material"] = json!("A490");

        let err = validate_scene(&scene).unwrap_err();
        assert!(
            err.to_string()
                .contains("bolt components must use one normalized material"),
            "{err}"
        );
    }

    #[test]
    fn connection_preflight_rejects_degenerate_legacy_and_mesh_geometry() {
        let mut member = connection_scene();
        member["elements"][0]["to"] = member["elements"][0]["from"].clone();
        let err = validate_scene(&member).unwrap_err();
        assert!(err.to_string().contains("distinct finite from/to"), "{err}");

        let mut mesh = connection_scene();
        mesh["elements"].as_array_mut().unwrap().push(json!({
            "id": "BAD-MESH", "kind": "mesh",
            "positions": [0,0,0, 1,0,0, 1,1,0], "indices": [0,1,3]
        }));
        let err = validate_scene(&mesh).unwrap_err();
        assert!(err.to_string().contains("valid triangle index triples"));

        let mut skewed_plate = connection_scene();
        skewed_plate["elements"][1]["frame"]["vDir"] = json!([0.5, 1, 0]);
        let err = validate_scene(&skewed_plate).unwrap_err();
        assert!(err.to_string().contains("right-handed and orthonormal"));
    }

    #[test]
    fn connection_preflight_preserves_implicit_mesh_detection() {
        let scene = json!({
            "elements": [{
                "id": "LEGACY-MESH",
                "positions": [0,0,0, 1,0,0, 0,1,0],
                "indices": [0,1,2]
            }]
        });

        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        assert_eq!(built.meshes, 1);
        assert!(built.emitted.iter().any(|row| row["id"] == "LEGACY-MESH"));
    }

    #[test]
    fn bolt_participants_must_be_independently_materialized_products() {
        let mut scene = connection_scene();
        scene["operations"][0]["partToBoltTo"] = json!("SHANK-1");

        let err = validate_scene(&scene).unwrap_err();
        assert!(
            err.to_string()
                .contains("independently materialized physical element")
        );
    }

    /// A double-sided gusset: plate + member + plate clamped by ONE bolt, i.e. double shear. Three
    /// plies, three holes. The commonest multi-ply detail there is, and the shape the old two-effect
    /// cap refused outright — taking the whole scene down with it.
    fn double_shear_scene() -> Value {
        let mut scene = connection_scene();
        scene["elements"].as_array_mut().unwrap().push(json!({
            "id": "PL-2", "kind": "plate", "material": "S355",
            "frame": { "origin": [100,0,-40], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
            "outline": [[-100,-150],[100,-150],[100,150],[-100,150]], "thicknessMm": 12
        }));
        scene["operations"][0]["instances"][0]["holeEffects"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "BA-1-H-PL2", "targetId": "PL-2",
                          "center": [100,0,0], "axis": [0,0,1], "diameterMm": 22 }));
        scene
    }

    /// Pins the orthonormality rejection across this module's frame-parsing
    /// rewrite (validation and extraction merged into `frame_vec3` /
    /// `frame_direction`).
    ///
    /// Unlike the viewer's equivalent, this is *not* a panic regression test —
    /// the `normalized3(cross3(u, v)).unwrap()` it replaced was unreachable, and
    /// a mutation check confirms it: `dot3(u, v).abs() > 1.0e-6` short-circuits
    /// first for a parallel frame, and for a genuinely perpendicular pair of
    /// unit vectors the cross product has length 1, never 0. This module's
    /// `normalized3` also guards `n.is_finite()`, so the overflowing-direction
    /// route that *does* reach the viewer's panic is caught here as an invalid
    /// `Vec3` well before the frame check.
    #[test]
    fn parallel_bolt_frame_is_rejected() {
        let mut scene = double_shear_scene();
        scene["operations"][0]["frame"]["vDir"] = json!([1, 0, 0]);
        let error = validate_scene(&scene).unwrap_err();
        assert!(
            error.to_string().contains("right-handed and orthonormal"),
            "expected an orthonormality error, got: {error}"
        );
    }

    #[test]
    fn a_bolt_may_hole_more_plies_than_the_declared_pair() {
        let scene = double_shear_scene();
        validate_scene(&scene).unwrap();

        // Accepting the scene is only half of it: the far plate must actually be VOIDED. A relaxation
        // that validated the third effect and then dropped it would ship a plate fabricated with no
        // hole in it, which is worse than the refusal it replaced.
        let built = build_ifc(&scene);
        let row = built
            .emitted
            .iter()
            .find(|row| row["id"] == "BA-1-H-PL2")
            .expect("the third ply's hole effect is emitted");
        assert_eq!(row["targetId"], json!("PL-2"));
        assert_eq!(row["entityType"], json!("IfcOpeningElement"));
        assert_eq!(
            built.doc.matches("IFCRELVOIDSELEMENT(").count(),
            4,
            "three bolt holes (plate, member, far plate) plus the plate's own independent hole"
        );
    }

    #[test]
    fn an_extra_ply_must_still_be_a_holeable_element() {
        // Unknown id: the emit pass skips a target it cannot resolve, so without this guard the hole
        // would validate and then silently not be drilled.
        let mut unknown = double_shear_scene();
        unknown["operations"][0]["instances"][0]["holeEffects"][2]["targetId"] = json!("PL-NOPE");
        assert!(
            validate_scene(&unknown)
                .unwrap_err()
                .to_string()
                .contains("must reference a physical element")
        );

        // …and a bolt does not drill itself: an extra ply may not be one of the array's own components.
        let mut component = double_shear_scene();
        component["operations"][0]["instances"][0]["holeEffects"][2]["targetId"] =
            json!("WASHER-1");
        assert!(
            validate_scene(&component)
                .unwrap_err()
                .to_string()
                .contains("not bolt-array component")
        );
    }

    #[test]
    fn one_ply_may_not_be_holed_twice_by_the_same_bolt() {
        let mut twice = double_shear_scene();
        twice["operations"][0]["instances"][0]["holeEffects"][2]["targetId"] = json!("PL-1");
        assert!(
            validate_scene(&twice)
                .unwrap_err()
                .to_string()
                .contains("must not hole the same ply twice")
        );
    }

    #[test]
    fn extra_plies_do_not_excuse_a_missing_declared_participant() {
        // Three effects, but the MEMBER is not among them. A count test would pass this on arithmetic
        // alone (3 effects ≥ 2 participants) — the bolt would clamp two plates and miss the beam.
        let mut scene = double_shear_scene();
        scene["operations"][0]["instances"][0]["holeEffects"][1]["targetId"] = json!("PL-2");
        scene["operations"][0]["instances"][0]["holeEffects"][2]["targetId"] = json!("PL-2");
        let err = validate_scene(&scene).unwrap_err().to_string();
        assert!(
            err.contains("must not hole the same ply twice"),
            "got: {err}"
        );

        // The same shape without the duplicate: two distinct plates, no member.
        let mut scene = double_shear_scene();
        scene["operations"][0]["instances"][0]["holeEffects"]
            .as_array_mut()
            .unwrap()
            .remove(1);
        let err = validate_scene(&scene).unwrap_err().to_string();
        assert!(
            err.contains("must cover bolt participant `BEAM-1`"),
            "got: {err}"
        );
    }

    #[test]
    fn a_single_hole_effect_is_still_refused() {
        let mut scene = connection_scene();
        scene["operations"][0]["instances"][0]["holeEffects"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        let err = validate_scene(&scene).unwrap_err().to_string();
        assert!(
            err.contains("at least one effect per bolt participant"),
            "got: {err}"
        );
    }

    #[test]
    fn bolt_children_must_match_their_authored_instance_geometry() {
        let mut displaced = connection_scene();
        displaced["elements"][2]["axis"]["from"] = json!([200, 0, -20]);
        displaced["elements"][2]["axis"]["to"] = json!([200, 0, 20]);
        let err = validate_scene(&displaced).unwrap_err();
        assert!(err.to_string().contains("shank axis and diameter"));

        let mut wrong_diameter = connection_scene();
        wrong_diameter["elements"][2]["diameterMm"] = json!(16);
        let err = validate_scene(&wrong_diameter).unwrap_err();
        assert!(err.to_string().contains("shank axis and diameter"));

        let mut displaced_nut = connection_scene();
        displaced_nut["elements"][4]["center"] = json!([200, 0, -24]);
        let err = validate_scene(&displaced_nut).unwrap_err();
        assert!(err.to_string().contains("centered and aligned"));
    }

    #[test]
    fn grid_axis_optional_extents_must_be_finite_when_present() {
        let mut scene = connection_scene();
        scene["referenceSystems"][0]["axes"][0]["startMm"] = json!("not-a-number");

        let err = validate_scene(&scene).unwrap_err();
        assert!(err.to_string().contains("startMm` must be finite"));
    }

    #[test]
    fn boolean_cut_preflight_accepts_every_physical_target_kind() {
        // A cut may target any independently-materialized product (here a plate, not just a beam).
        let mut scene = connection_scene();
        scene["operations"][2]["targetId"] = json!("PL-1");
        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        let row = built
            .emitted
            .iter()
            .find(|row| row["id"] == "CUT-1")
            .expect("the cylinder cut is materialized as a voiding feature");
        assert_eq!(row["entityType"], "IfcVoidingFeature");
        assert_eq!(row["voids"], "PL-1");
        assert!(built.failed.is_empty());
    }

    #[test]
    fn box_cope_voids_the_target_as_a_filleted_notch() {
        let mut scene = connection_scene();
        // Replace the cylinder cut with an oriented box cope carrying a re-entrant fillet.
        scene["operations"][2] = json!({
            "id": "COPE-1", "kind": "boolean-cut", "targetId": "BEAM-1",
            "tool": { "kind": "box",
                      "frame": { "origin": [50,0,180], "uDir": [1,0,0], "vDir": [0,0,1], "normal": [0,-1,0] },
                      "halfExtents": [60, 20, 110],
                      "reentrant": { "radiusMm": 12.7, "vSign": -1 } }
        });
        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        assert_eq!(built.doc.matches("IFCVOIDINGFEATURE(").count(), 1);
        assert!(built.doc.contains(".NOTCH.)"), "a box cope is a NOTCH");
        assert_eq!(
            built.doc.matches("IFCINDEXEDPOLYCURVE(").count(),
            1,
            "the fillet uses an indexed poly-curve with an arc"
        );
        assert!(built.doc.contains("IFCARCINDEX("));
        // The notch outline in profile (u, v), worked from the tool alone: `halfExtents`
        // is [u, v, depth], so hu = 60, hv = 20, r = 12.7, vSign = -1 and the rounded
        // corner is (+u, -v). Walked CCW: far bottom-left, the bottom tangent point
        // (hu - r, -hv), the arc midpoint 45° toward the corner, (hu - r + r/√2,
        // -hv + r - r/√2) = (56.28025612107, -16.28025612107), the side tangent point
        // (hu, -hv + r), then the two far corners. A transposed or degraded ordinate
        // fails this; the source gates cannot see it (#600).
        assert!(
            built.doc.contains(
                "IFCCARTESIANPOINTLIST2D(((-60.0,-20.0),(47.3,-20.0),(56.28025612107,-16.28025612107),(60.0,-7.3),(60.0,20.0),(-60.0,20.0)))"
            ),
            "the filleted notch outline must be emitted point for point:\n{}",
            built.doc
        );
        let row = built
            .emitted
            .iter()
            .find(|row| row["id"] == "COPE-1")
            .unwrap();
        assert_eq!(row["entityType"], "IfcVoidingFeature");
        assert_eq!(row["voids"], "BEAM-1");
        assert_eq!(row["relationshipType"], "IfcRelVoidsElement");
        assert!(built.failed.is_empty() && built.unsupported.is_empty());

        // A square cope (no fillet) is still voided, but with no fillet arc.
        let mut square = scene.clone();
        square["operations"][2]["tool"]
            .as_object_mut()
            .unwrap()
            .remove("reentrant");
        let built = build_ifc(&square);
        assert_eq!(
            built.doc.matches("IFCINDEXEDPOLYCURVE(").count(),
            0,
            "a square cope has no fillet arc"
        );
        assert!(
            built
                .emitted
                .iter()
                .any(|row| row["id"] == "COPE-1" && row["entityType"] == "IfcVoidingFeature")
        );
    }

    #[test]
    fn weld_realizes_the_connection_with_a_fastener_and_size_property() {
        let built = build_ifc(&connection_scene());
        let row = built
            .emitted
            .iter()
            .find(|row| row["id"] == "WELD-1")
            .expect("the weld is materialized");
        assert_eq!(row["entityType"], "IfcFastener");
        assert_eq!(
            row["relationshipType"],
            "IfcRelConnectsWithRealizingElements"
        );
        assert_eq!(row["realizes"], json!(["BEAM-1", "PL-1"]));
        assert!(built.doc.contains(".WELD.)"));
        assert!(built.doc.contains("'Pset_AWARE_Weld'") && built.doc.contains("IFCBOOLEAN(.T.)"));
    }

    #[test]
    fn unsupported_element_kinds_are_exhaustively_reported() {
        let mut scene = connection_scene();
        scene["elements"].as_array_mut().unwrap().push(json!({
            "id": "FUTURE-1", "kind": "future-native-part", "rot": 82.7
        }));
        scene["referenceSystems"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "id": "FUTURE-GRID", "kind": "future-reference",
                "axes": [{"id":"FUTURE-AXIS"}], "levels": [{"id":"FUTURE-LEVEL"}]
            }));
        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        let row = built
            .unsupported
            .iter()
            .find(|row| row["id"] == "FUTURE-1")
            .expect("unsupported record must be receipted");
        assert_eq!(row["code"], "unsupported-element-kind");
        for id in ["FUTURE-GRID", "FUTURE-AXIS", "FUTURE-LEVEL"] {
            assert!(built.unsupported.iter().any(|row| row["id"] == id));
        }
        assert_eq!(
            built
                .unsupported
                .iter()
                .find(|row| row["id"] == "FUTURE-AXIS")
                .unwrap()["code"],
            "unsupported-parent"
        );
    }

    // ────────────────────────────────────────────────────────────────────────────
    // The pure encoding + descriptor-resolution layer: the helpers that turn scene
    // JSON into SPF tokens and IFC semantics. Every one of them was reachable only
    // through a whole-document build before this block, so a wrong token was only
    // ever caught when it happened to fall inside a `doc.contains(...)` a
    // higher-level test already spelled out.
    // ────────────────────────────────────────────────────────────────────────────

    #[test]
    fn reals_carry_the_invariant_format_the_determinism_contract_promises() {
        // A whole number still needs its decimal point: `5` is an INTEGER token in
        // Part 21 and an IfcLengthMeasure slot takes a REAL.
        assert_eq!(r(5.0), "5.0");
        assert_eq!(r(-12.0), "-12.0");
        // Trailing zeros are trimmed — but never the last one.
        assert_eq!(r(0.5), "0.5");
        assert_eq!(r(1e20), "100000000000000000000.0");
        // Negative zero is normalized, so two builds differing only in the sign of a
        // zero ordinate emit identical bytes.
        assert_eq!(r(-0.0), "0.0");
        assert_eq!(r(0.0), "0.0");
        // Eleven decimal places, fixed — not shortest-round-trip, whose output moves
        // with the float formatter. A value finer than that grid rounds into it.
        assert_eq!(r(1.234567890123), "1.23456789012");
        assert_eq!(r(1.0 / 3.0), "0.33333333333");
        assert_eq!(r(1e-12), "0.0");
        // The normalization above is an equality test against zero, so it does not
        // reach a value that is merely finer than the grid: that keeps its sign.
        assert_eq!(r(-1e-12), "-0.0");
    }

    #[test]
    fn every_emitted_ordinate_goes_through_the_invariant_real_formatter() {
        // Guards the other half of the contract above: that `r` is what the document
        // actually uses. `Display` on an f64 prints `3000` for a whole value, which is
        // an INTEGER token — schema-invalid in an IfcLengthMeasure slot, and invisible
        // to a test that only greps for entity names.
        //
        // THREE fixtures, deliberately. The member path and the placement emitter are
        // different call sites, and `sample_scene` reaches only the first: a bypass in
        // `emit_axis2_placement3d` (fasteners, welds, swept solids) is invisible to it,
        // which is exactly how the first draft of this test passed under that mutation.
        //
        // The third carries a coordinate finer than the eleven-place grid, and it is
        // pinned to the EXACT token `r` must produce. An upper bound on the fraction
        // length is not enough on its own: a site formatting with `{:.6}` emits
        // `0.123457`, which is a finite REAL with six decimals and clears any `<= 11`
        // check while having silently lost the grid. (Codex review, #586.)
        const FINE_X: &str = "0.123456789012345";
        const FINE_VALUE: f64 = 0.123456789012345;
        const FINE_TOKEN: &str = "0.12345678901";
        // The MEMBER path.
        let fine_member = json!({
            "meta": { "name": "fine member" },
            "elements": [
                { "id": "C1", "role": "column",
                  "from": [0.123456789012345, 0.0, 0.0],
                  "to": [0.123456789012345, 0.0, 3000.0],
                  "section": { "w": 100, "d": 100 } }
            ]
        });
        // The PLACEMENT path, which is a different emitter: a plate's frame origin
        // reaches `emit_axis2_placement3d` (via `emit_axis_placement`), where the
        // member fixture above never goes. Without this one a `{:.6}` in the
        // placement emitter alone still passed. (Codex review, #586.)
        let fine_placement = json!({
            "meta": { "name": "fine placement", "units": "mm" },
            "elements": [
                { "id": "PL-1", "kind": "plate",
                  "frame": { "origin": [0.123456789012345, 0.0, 0.0], "uDir": [1,0,0],
                             "vDir": [0,1,0], "normal": [0,0,1] },
                  // A fine OUTLINE vertex too: the outline goes through
                  // `emit_polyline2`, a third emit site that neither the member nor the
                  // frame-origin sentinel reaches. (Codex review, #586.)
                  "outline": [[-100,-150],[100,-150],[100,0.123456789012345],
                              [0.123456789012345,150],[-100,150]],
                  "thicknessMm": 12 }
            ]
        });
        // The sentinel is only load-bearing if `r` really does shorten it, so say so
        // here rather than trusting the two literals above to stay in step.
        assert_eq!(r(FINE_X.parse().expect("a finite literal")), FINE_TOKEN);

        for (fixture, scene, floor, fine, sentinel_floor) in [
            ("sample", sample_scene(), 3, false, 0),
            ("connection", connection_scene(), 30, false, 0),
            ("fine member", fine_member, 3, true, 1),
            ("fine placement", fine_placement, 3, true, 3),
        ] {
            let doc = build_ifc(&scene).doc;
            let mut ordinates = 0;
            let mut sentinels = 0;
            for chunk in doc.split("IFCCARTESIANPOINT((").skip(1) {
                let inner = chunk.split("))").next().expect("closed point literal");
                for ordinate in inner.split(',') {
                    let (whole, fraction) = ordinate
                        .split_once('.')
                        .unwrap_or_else(|| panic!("{fixture}: {ordinate:?} is an INTEGER token"));
                    assert!(
                        ordinate.parse::<f64>().is_ok_and(f64::is_finite),
                        "{fixture}: {ordinate:?} is not a finite REAL"
                    );
                    assert!(
                        fraction.len() <= 11,
                        "{fixture}: {ordinate:?} carries more precision than the \
                         eleven-place grid, so two builds of it need not agree"
                    );
                    assert!(
                        !whole.is_empty(),
                        "{fixture}: {ordinate:?} has no whole part"
                    );
                    ordinates += 1;

                    // EVERY ordinate near the sentinel must be spelled exactly as `r`
                    // spells it. A document-wide `contains` is not enough: these
                    // fixtures reach three separate emitters, so one going coarse still
                    // leaves the token present from the other two and the check passes.
                    // Checking per ordinate makes a single coarse site red.
                    // (Codex review, #586.)
                    if fine {
                        let value: f64 = ordinate.parse().expect("checked finite above");
                        if (value - FINE_VALUE).abs() < 1e-6 {
                            assert_eq!(
                                ordinate, FINE_TOKEN,
                                "{fixture}: an ordinate carrying the fine sentinel was \
                                 spelled {ordinate:?} — its emit site rounded to a \
                                 coarser grid than `r` does"
                            );
                            sentinels += 1;
                        }
                    }
                }
            }
            // PER FIXTURE, not summed. Against one aggregate floor the connection scene
            // clears it alone, so either of the others could stop emitting points
            // entirely — and the fine fixture going quiet is what makes the precision
            // check above vacuous. (Codex review, #586.)
            assert!(
                ordinates >= floor,
                "{fixture} contributed only {ordinates} ordinates, expected at least \
                 {floor} — it has stopped reaching the emitters, so this test went \
                 quiet rather than red"
            );
            if fine {
                // ...and the sentinel must actually be reached, or the per-ordinate
                // check above never runs. `fine placement` carries three: two outline
                // vertices through `emit_polyline2` and the frame origin through
                // `emit_axis2_placement3d`.
                assert!(
                    sentinels >= sentinel_floor,
                    "{fixture} emitted {sentinels} sentinel ordinates, expected at \
                     least {sentinel_floor} — the fixture stopped reaching the emitter \
                     it was written to cover"
                );
                assert!(
                    !doc.contains(FINE_X),
                    "{fixture}: the raw {FINE_X:?} reached the document unrounded"
                );
            }
        }
    }

    #[test]
    fn the_header_file_name_is_a_deterministic_ascii_slug() {
        // A parenthetical is dropped, so a name carrying a revision marker slugs to the
        // same file name across revisions.
        assert_eq!(file_name_meta("Portal frame (rev B)"), "portal-frame.ifc");
        // A run of non-alphanumerics collapses to one dash; a leading run contributes
        // nothing, so the slug never opens or closes on a separator.
        assert_eq!(file_name_meta("  A///B  "), "a-b.ifc");
        assert_eq!(file_name_meta("x-y"), "x-y.ifc");
        // Never non-ASCII — the SPF header is read by parsers that assume it is.
        assert_eq!(file_name_meta("Stahlträger"), "stahltr-ger.ifc");
        // A name that slugs to nothing still names a file, rather than emitting a bare
        // `.ifc` with no stem.
        for unsluggable in ["", "(x)", "---", "中文"] {
            assert_eq!(file_name_meta(unsluggable), "model.ifc", "{unsluggable:?}");
        }
        // Capped at 60 characters before the extension.
        assert_eq!(
            file_name_meta(&"a".repeat(70)),
            format!("{}.ifc", "a".repeat(60))
        );
        // Truncation is re-trimmed, so the cap cannot leave a dangling separator.
        let cut = file_name_meta(&format!("{}-{}", "a".repeat(60), "b".repeat(10)));
        assert_eq!(cut, format!("{}.ifc", "a".repeat(60)));
    }

    #[test]
    fn the_header_carries_the_slug_not_the_raw_project_name() {
        let scene = json!({
            "meta": { "name": "Stahlträger (Halle 3)" },
            "elements": [
                { "id": "C1", "role": "column", "from": [0, 0, 0], "to": [0, 0, 3000],
                  "section": { "w": 100, "d": 100 } }
            ]
        });
        let doc = build_ifc(&scene).doc;
        let header = doc.split("ENDSEC;").next().expect("header section");
        assert!(header.contains("FILE_NAME('stahltr-ger.ifc'"), "{header}");
        // The raw name must not reach the header at all. `FILE_NAME` is written by a
        // plain `writeln!`, not through `s_lit`, so a byte that got there would carry
        // no `\X2\` escaping and no quote doubling either.
        assert!(header.is_ascii(), "non-ascii header: {header}");
        assert!(!header.contains("Halle"), "{header}");
    }

    #[test]
    fn a_colour_is_accepted_only_as_six_hex_digits() {
        assert_eq!(parse_hex("#FF8000"), Some((1.0, 128.0 / 255.0, 0.0)));
        // Case and surrounding whitespace are tolerated, and change nothing.
        assert_eq!(parse_hex("#ff8000"), parse_hex("#FF8000"));
        assert_eq!(parse_hex("  #00FF00  "), Some((0.0, 1.0, 0.0)));
        // Everything else yields NO colour rather than a fabricated one: three-digit
        // shorthand, an alpha channel, a missing `#`, and non-hex letters alike.
        for rejected in ["#fff", "#FF000000", "FF0000", "#GGGGGG", "#", ""] {
            assert_eq!(parse_hex(rejected), None, "{rejected:?}");
        }
        // Six BYTES is not six hex digits. The ascii-hexdigit guard is what makes this
        // None: without it the `&h[a..a + 2]` slices land mid-character and panic.
        assert_eq!(parse_hex("#aäbcd"), None);
    }

    #[test]
    fn a_group_colour_is_shared_by_value_not_by_spelling() {
        let scene = json!({
            "meta": { "name": "colours" },
            "groups": [
                { "key": "lower", "color": "#ff0000" },
                { "key": "upper", "color": "  #FF0000  " },
                { "key": "bogus", "color": "red" }
            ],
            "elements": [
                { "id": "A", "group": "lower", "role": "column", "from": [0, 0, 0], "to": [0, 0, 1000],
                  "section": { "w": 100, "d": 100 } },
                { "id": "B", "group": "upper", "role": "column", "from": [1000, 0, 0], "to": [1000, 0, 1000],
                  "section": { "w": 100, "d": 100 } },
                { "id": "C", "group": "bogus", "role": "column", "from": [2000, 0, 0], "to": [2000, 0, 1000],
                  "section": { "w": 100, "d": 100 } }
            ]
        });
        let doc = build_ifc(&scene).doc;
        // Two spellings of one colour are ONE entity chain, not two: the dedupe key is
        // the trimmed upper hex, not the authored string.
        assert_eq!(doc.matches("IFCCOLOURRGB(").count(), 1, "{doc}");
        assert_eq!(doc.matches("IFCSURFACESTYLE(").count(), 1);
        assert!(doc.contains("IFCCOLOURRGB($,1.0,0.0,0.0)"), "{doc}");
        // A group whose colour is not `#RRGGBB` contributes no style at all, rather
        // than a fabricated one — so the style count above stays at one even though
        // three elements each name a group.
        assert_eq!(doc.matches("IFCSTYLEDITEM(").count(), 2, "{doc}");
    }

    #[test]
    fn a_material_dedupes_case_insensitively_and_keeps_its_authored_spelling() {
        let scene = json!({
            "meta": { "name": "materials" },
            "elements": [
                { "id": "A", "material": "  s355jr  ", "role": "column", "from": [0, 0, 0], "to": [0, 0, 1000],
                  "section": { "w": 100, "d": 100 } },
                { "id": "B", "material": "S355JR", "role": "column", "from": [1000, 0, 0], "to": [1000, 0, 1000],
                  "section": { "w": 100, "d": 100 } },
                { "id": "C", "material": "   ", "role": "column", "from": [2000, 0, 0], "to": [2000, 0, 1000],
                  "section": { "w": 100, "d": 100 } }
            ]
        });
        let doc = build_ifc(&scene).doc;
        // One IfcMaterial for the two spellings — and it carries the first authored
        // spelling TRIMMED, not the uppercased dedupe key and not the raw padding.
        assert_eq!(doc.matches("IFCMATERIAL(").count(), 1, "{doc}");
        assert!(doc.contains("IFCMATERIAL('s355jr',$,$)"), "{doc}");
        // A blank material is no material, so it joins no association.
        assert_eq!(doc.matches("IFCRELASSOCIATESMATERIAL(").count(), 1);
        let association = doc
            .split("IFCRELASSOCIATESMATERIAL(")
            .nth(1)
            .expect("one association")
            .split(");")
            .next()
            .expect("closed association");
        // Both materialized elements hang off that single material, so the association
        // names two products.
        assert_eq!(
            association.matches('#').count(),
            3,
            "expected two members plus the material: {association}"
        );
    }

    #[test]
    fn an_element_label_prefers_meta_label_then_name_then_id() {
        // Every rung of the chain, in order — a swap between any adjacent pair changes
        // the IfcElement Name written into the file.
        assert_eq!(
            label(&json!({ "meta": { "label": "L" }, "name": "N", "id": "I" })),
            "L"
        );
        assert_eq!(label(&json!({ "name": "N", "id": "I" })), "N");
        assert_eq!(label(&json!({ "id": "I" })), "I");
        // A non-string at a rung falls THROUGH to the next one rather than stringifying
        // it, so a numeric label cannot reach the file unquoted.
        assert_eq!(label(&json!({ "meta": { "label": 7 }, "name": "N" })), "N");
        assert_eq!(label(&json!({ "meta": "not-an-object", "id": "I" })), "I");
        // Nothing usable still names the element.
        assert_eq!(label(&json!({})), "Element");
    }

    #[test]
    fn fastener_semantics_map_kind_and_role_to_a_predefined_type() {
        let sem = |el: Value| {
            let (name, predefined) = mechanical_semantics(&el);
            (name, predefined.to_string())
        };
        // A rod's role decides the IFC PredefinedType, not just its display name.
        assert_eq!(
            sem(json!({ "kind": "rod", "fastener": { "role": "anchor-rod" } })),
            ("Anchor bolt".to_string(), ".ANCHORBOLT.".to_string())
        );
        assert_eq!(
            sem(json!({ "kind": "rod", "fastener": { "role": "shear bolt" } })),
            ("Bolt".to_string(), ".BOLT.".to_string())
        );
        // The role is matched case-insensitively.
        assert_eq!(
            sem(json!({ "kind": "rod", "fastener": { "role": "ANCHOR" } })),
            ("Anchor bolt".to_string(), ".ANCHORBOLT.".to_string())
        );
        // An unrecognized role on a `rod` is NOT defaulted to a bolt — the writer says
        // it does not know rather than asserting a fastening type.
        assert_eq!(
            sem(json!({ "kind": "rod", "fastener": { "role": "spigot" } })),
            ("Round fastener".to_string(), ".NOTDEFINED.".to_string())
        );
        // `bolt-shank` is the exception: the kind alone is enough, so a missing or
        // unknown role still lands on `.BOLT.`.
        assert_eq!(
            sem(json!({ "kind": "bolt-shank" })),
            ("Bolt".to_string(), ".BOLT.".to_string())
        );
        assert_eq!(
            sem(json!({ "kind": "bolt-shank", "fastener": { "role": "spigot" } })),
            ("Bolt".to_string(), ".BOLT.".to_string())
        );
        assert_eq!(
            sem(json!({ "kind": "rod" })),
            ("Round fastener".to_string(), ".NOTDEFINED.".to_string())
        );
        // Both spellings of a nut role, and a kind that ignores the role entirely.
        assert_eq!(
            sem(json!({ "kind": "nut", "profile": { "role": "leveling nut" } })).0,
            "Leveling nut"
        );
        assert_eq!(
            sem(json!({ "kind": "nut", "profile": { "role": "leveling-nut" } })).0,
            "Leveling nut"
        );
        assert_eq!(sem(json!({ "kind": "nut" })).0, "Hex fastener");
        assert_eq!(
            sem(json!({ "kind": "washer", "fastener": { "role": "anchor" } })).0,
            "Washer"
        );
        assert_eq!(sem(json!({ "kind": "bolt-head" })).0, "Bolt head");
        // An unknown kind is named but left undefined.
        assert_eq!(
            sem(json!({ "kind": "plate" })),
            (
                "Mechanical fastener".to_string(),
                ".NOTDEFINED.".to_string()
            )
        );
        // The descriptor chain is ordered: `fastener` wins over `fastenerSemantics`,
        // which wins over `profile`.
        assert_eq!(
            sem(json!({ "kind": "rod", "fastener": { "role": "anchor" },
                        "fastenerSemantics": { "role": "bolt" }, "profile": { "role": "bolt" } })),
            ("Anchor bolt".to_string(), ".ANCHORBOLT.".to_string())
        );
        assert_eq!(
            sem(
                json!({ "kind": "rod", "fastenerSemantics": { "role": "anchor" },
                        "profile": { "role": "bolt" } })
            ),
            ("Anchor bolt".to_string(), ".ANCHORBOLT.".to_string())
        );
    }

    #[test]
    fn a_mesh_span_measures_the_extent_and_refuses_a_non_numeric_ordinate() {
        // The diagonal of the bounding box, not of the first triple: a 3-4-12 extent is
        // 13, which a min/max swap or a dropped axis cannot reproduce.
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [0, 0, 0, 3, 4, 12] })),
            Some(13.0)
        );
        // Order does not matter — the box is the same whichever corner came first.
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [3, 4, 12, 0, 0, 0] })),
            Some(13.0)
        );
        // Negative coordinates span rather than cancel.
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [-3, 0, 0, 3, 0, 0] })),
            Some(6.0)
        );
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [5, 5, 5] })),
            Some(0.0)
        );
        // A non-numeric ordinate in a COMPLETE triple refuses the span, rather than
        // silently treating it as zero and reporting a span the mesh does not have.
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [0, 0, 0, "x", "y", "z"] })),
            None
        );
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [0, 0, null] })),
            None
        );
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": "nope" })),
            None
        );
        assert_eq!(mesh_bounding_diagonal(&json!({})), None);
        // A trailing PARTIAL triple is ignored, whatever it holds — `chunks_exact`
        // never hands the loop a short chunk to index past the end of.
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [0, 0, 0, 1, 1] })),
            Some(0.0)
        );
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [0, 0, 0, "x", "y"] })),
            Some(0.0)
        );
        // No complete triple is no bounding box, so there is no span to report. This
        // asserts `None` rather than accepting the `Some(inf)` the untouched
        // INFINITY/NEG_INFINITY seeds used to produce: a test that pinned the leak
        // would have to be rewritten by anyone who fixed it, which is backwards.
        // (Codex review, #586.)
        assert_eq!(mesh_bounding_diagonal(&json!({ "positions": [] })), None);
        assert_eq!(
            mesh_bounding_diagonal(&json!({ "positions": [1, 1] })),
            None
        );
    }

    #[test]
    fn a_bolt_names_its_shank_head_nuts_and_washers_in_that_order() {
        // Order is load-bearing: the caller pairs these ids against materialized
        // products, and the shank is what carries the hole effects.
        assert_eq!(
            bolt_component_ids(&json!({
                "headId": "H", "shankId": "S",
                "washerIds": ["W1", "W2"], "nutIds": ["N1"]
            })),
            vec!["S", "H", "N1", "W1", "W2"]
        );
        // Absent fields contribute nothing rather than a placeholder.
        assert_eq!(bolt_component_ids(&json!({ "shankId": "S" })), vec!["S"]);
        assert!(bolt_component_ids(&json!({})).is_empty());
        // A non-string entry is skipped, not stringified — an id the scene never
        // authored must not enter the participant set.
        assert_eq!(
            bolt_component_ids(&json!({
                "shankId": 7, "nutIds": ["N1", 2, null, "N2"], "washerIds": "W1"
            })),
            vec!["N1", "N2"]
        );
    }

    #[test]
    fn a_reference_direction_stays_perpendicular_across_the_pole_switch() {
        // The seed flips at |z| = 0.9 so the cross product never collapses near the
        // pole. Pinned at both canonical axes: a moved threshold sends the vertical
        // case down the degenerate fallback instead.
        assert_eq!(axis_ref_dir([0.0, 0.0, 1.0]), [0.0, -1.0, 0.0]);
        assert_eq!(axis_ref_dir([1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
        // Whatever the axis, the result is a well-conditioned unit vector orthogonal to
        // it — an IfcAxis2Placement3D with a RefDirection parallel to its Axis is
        // schema-invalid, and one barely off parallel is numerically junk.
        for axis in [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.6, 0.8],
            [0.0, 0.43, 0.9028],
            [0.001, 0.0, 0.9999995],
            [0.577, 0.577, 0.577],
        ] {
            let axis = normalized3(axis).expect("a non-degenerate axis");
            let reference = axis_ref_dir(axis);
            assert!(
                (length3(reference) - 1.0).abs() < 1e-9,
                "{axis:?} -> {reference:?} is not a unit vector"
            );
            assert!(
                dot3(axis, reference).abs() < 1e-9,
                "{axis:?} -> {reference:?} is not orthogonal"
            );
        }
        // A degenerate axis cannot produce a direction, so it falls back to a fixed one
        // rather than emitting a zero IfcDirection.
        assert_eq!(axis_ref_dir([0.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn an_outline_rotates_counter_clockwise_about_the_extrusion_axis() {
        // The sign of the rotation is the whole contract: a transposed matrix mirrors
        // every asymmetric profile — an angle's legs swap sides — while leaving the
        // outline closed, self-consistent and schema-valid, so nothing downstream
        // notices.
        let quarter = rotate_outline(&[[1.0, 0.0]], 90.0);
        assert!(
            (quarter[0][0] - 0.0).abs() < 1e-9 && (quarter[0][1] - 1.0).abs() < 1e-9,
            "+90 deg must take +x to +y, got {quarter:?}"
        );
        let back = rotate_outline(&[[0.0, 1.0]], 90.0);
        assert!(
            (back[0][0] + 1.0).abs() < 1e-9 && (back[0][1] - 0.0).abs() < 1e-9,
            "+90 deg must take +y to -x, got {back:?}"
        );
        // Rotation preserves the outline: same vertex count, same distances from the
        // origin, in the same order.
        let outline = vec![[10.0, 0.0], [10.0, 4.0], [-2.0, 4.0]];
        let rotated = rotate_outline(&outline, 37.0);
        assert_eq!(rotated.len(), outline.len());
        for (before, after) in outline.iter().zip(&rotated) {
            let radius = |p: &Vec2| (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((radius(before) - radius(after)).abs() < 1e-9);
        }
        // A zero rotation is the identity, so an unrotated profile is byte-identical to
        // one that never went through the rotation at all.
        assert_eq!(rotate_outline(&outline, 0.0), outline);
    }

    #[test]
    fn a_counter_derived_global_id_fills_the_ifc_guid_alphabet() {
        // These ids go into the file as IfcGloballyUniqueId, which is exactly 22
        // characters from a fixed 64-symbol alphabet. The counter is base-64 and
        // one-based, so the rollover at 63 is the digit carry.
        assert_eq!(guid(0), "0000000000000000000001");
        assert_eq!(guid(63), "0000000000000000000010");
        assert_eq!(guid(4095), "0000000000000000000100");

        // Spelled out here, NOT read from `B64`. Checking the output against the same
        // constant the producer indexes is no check at all: swapping a symbol for one
        // outside the IFC GUID set changes producer and oracle together and the
        // assertion stays green. This literal is the ISO 10303-21 GlobalId alphabet as
        // the spec gives it, so a change to `B64` has to disagree with something.
        // (Codex review, #586.)
        const IFC_GUID_ALPHABET: &str = "0123456789\
             ABCDEFGHIJKLMNOPQRSTUVWXYZ\
             abcdefghijklmnopqrstuvwxyz\
             _$";
        assert_eq!(IFC_GUID_ALPHABET.len(), 64);
        assert_eq!(
            IFC_GUID_ALPHABET.as_bytes(),
            B64,
            "the writer's alphabet has drifted from the IFC GUID set"
        );
        for n in [0, 1, 63, 64, 4095, 1_000_000, i32::MAX as i64] {
            let id = guid(n);
            assert_eq!(id.len(), 22, "{n} -> {id}");
            assert!(
                id.chars().all(|c| IFC_GUID_ALPHABET.contains(c)),
                "{n} -> {id} leaves the IFC GUID alphabet"
            );
        }
        // Distinct counters are distinct ids — the id is a key, and a collision would
        // silently merge two products in a consuming model.
        let ids: BTreeSet<String> = (0..512).map(guid).collect();
        assert_eq!(ids.len(), 512);
    }

    /// The argument text filling each positional placeholder of the format string whose
    /// closing quote sits at byte `close`, read to the close of the enclosing macro call.
    fn positional_arguments_after(source: &str, close: usize) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        let mut depth = 0i32;
        let mut current = String::new();
        for ch in source[close + 1..].chars() {
            match ch {
                '(' | '[' => {
                    depth += 1;
                    current.push(ch);
                }
                ')' | ']' if depth > 0 => {
                    depth -= 1;
                    current.push(ch);
                }
                // depth 0 here is the close of the enclosing `format!` / `write!`.
                ')' => break,
                ',' if depth == 0 => {
                    if !current.trim().is_empty() {
                        args.push(current.trim().to_string());
                    }
                    current.clear();
                }
                _ => current.push(ch),
            }
        }
        if !current.trim().is_empty() {
            args.push(current.trim().to_string());
        }
        args
    }

    /// Every point / direction literal in `source`, paired with the argument text
    /// filling each of its positional `{}` placeholders. Used by the gate below and
    /// by its negative control, so the scan is exercised over planted input too.
    fn point_literal_arguments(source: &str) -> Vec<(String, Vec<String>)> {
        let mut found = Vec::new();
        for token in ["IFCCARTESIANPOINT((", "IFCDIRECTION(("] {
            for (at, _) in source.match_indices(token) {
                let open = source[..at]
                    .rfind('"')
                    .expect("a string literal opens the token");
                let close = open + 1 + source[open + 1..].find('"').expect("the literal closes");
                let literal = &source[open + 1..close];
                let args = if literal.contains("{}") {
                    positional_arguments_after(source, close)
                } else {
                    Vec::new()
                };
                found.push((literal.to_string(), args));
            }
        }
        found
    }

    /// This module's own implementation half — everything before its test module.
    ///
    /// The marker is `"\n#[cfg(test)]\nmod tests {"`, not the bare attribute, and it is
    /// required to be UNIQUE. Matched as plain text the bare `#[cfg(test)]` also occurs in
    /// prose, and a doc comment mentioning it truncated a third of the module out of both
    /// source gates while every floor in them stayed satisfied. `.next()` on a `Split`
    /// cannot fail, so the old `.expect(..)` here was never a check: if the marker moved,
    /// it silently returned the whole file, test module included.
    fn implementation_half(source: &str) -> &str {
        let halves: Vec<&str> = source.split("\n#[cfg(test)]\nmod tests {").collect();
        assert_eq!(
            halves.len(),
            2,
            "expected exactly one `#[cfg(test)] mod tests {{` marker, found {}",
            halves.len() - 1
        );
        halves[0]
    }

    /// `source` with every `//`-to-EOL and `/* … */` comment blanked to spaces, keeping
    /// byte offsets intact.
    ///
    /// The scans below are text matches, so without this a comment IS code to them. A
    /// stale `// was: write!(pts, "({},{},{})", r(x), r(y), r(z));` left beside a
    /// bypassed write — the most likely artefact of exactly the edit this gate exists to
    /// catch — otherwise mints a phantom clean tuple for `pts` and the gate reports the
    /// module clean. Verified: that two-line edit passed the whole suite before this.
    fn without_comments(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        // Char-wise, not byte-wise: this file carries multi-byte text (em dashes in the
        // module docs), and a byte cursor lands mid-character and panics on the next
        // slice.
        let mut chars = source.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '/' if chars.peek() == Some(&'/') => {
                    out.push_str("  ");
                    chars.next();
                    for ch in chars.by_ref() {
                        if ch == '\n' {
                            out.push('\n');
                            break;
                        }
                        // One space per char, so offsets into the stripped copy still line
                        // up line-for-line with the original for a panic message.
                        out.push(' ');
                    }
                }
                '/' if chars.peek() == Some(&'*') => {
                    out.push_str("  ");
                    chars.next();
                    let mut prev = '\0';
                    for ch in chars.by_ref() {
                        let closing = prev == '*' && ch == '/';
                        out.push(if ch == '\n' { '\n' } else { ' ' });
                        if closing {
                            break;
                        }
                        prev = ch;
                    }
                }
                '"' => {
                    // Kept verbatim: the literals are what the scan reads.
                    out.push('"');
                    while let Some(ch) = chars.next() {
                        out.push(ch);
                        if ch == '\\' {
                            if let Some(escaped) = chars.next() {
                                out.push(escaped);
                            }
                        } else if ch == '"' {
                            break;
                        }
                    }
                }
                '\'' => {
                    // A char literal is blanked so a lone `'('` — `name.find('(')` at
                    // ifc.rs:137 — cannot unbalance `parenthesised`. A lifetime (`'a`) is
                    // not a literal and is left alone.
                    let mut lookahead = chars.clone();
                    let first = lookahead.next();
                    let body_len = if first == Some('\\') { 2 } else { 1 };
                    let mut probe = chars.clone();
                    for _ in 0..body_len {
                        probe.next();
                    }
                    if probe.next() == Some('\'') {
                        out.push_str(&" ".repeat(body_len + 2));
                        for _ in 0..=body_len {
                            chars.next();
                        }
                    } else {
                        out.push('\'');
                    }
                }
                _ => out.push(ch),
            }
        }
        out
    }

    /// The byte range between the parentheses opened at `open`, which must index a `(`.
    ///
    /// Parentheses inside string literals are counted. That is only ever used to decide
    /// which `write!` call a tuple literal sits in, and the gate below no longer relies
    /// on that attribution being right to catch a bypass — attribution now only grants
    /// an *exemption* to the index buffer, so a mis-span loses an exemption rather than
    /// a check. Char literals are blanked by `without_comments`, which is what keeps
    /// `name.find('(')` at ifc.rs:137 from unbalancing anything.
    fn parenthesised(source: &str, open: usize) -> (usize, usize) {
        let mut depth = 0i32;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return (open + 1, open + offset);
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced parentheses from byte {open}");
    }

    /// The byte index of the `;` closing the statement starting at `from`, or `None` when
    /// there is none at depth zero.
    ///
    /// `None` rather than the end of `source`, which is what this used to return: this
    /// scan does not understand `if let` / `let else`, and the text `let weld {op_id}`
    /// inside the string literal at ifc.rs:1685 mints a binding whose braces never
    /// balance — so the fallback handed it a span covering half the module, large enough
    /// to relabel unrelated tuples `weld`. A binding with no terminator is not a usable
    /// span, so it is dropped. That can only cost an exemption, never a check.
    fn statement_end(source: &str, from: usize) -> Option<usize> {
        let mut depth = 0i32;
        for (offset, ch) in source[from..].char_indices() {
            match ch {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ';' if depth == 0 => return Some(from + offset),
                _ => {}
            }
        }
        None
    }

    /// Whether `literal` is a bare positional ordinate tuple — `({},{})`,
    /// `({},{},{})`, or either with the element separator moved into the literal.
    ///
    /// An exact comparison, deliberately. A looser one that merely strips the punctuation
    /// accepts `"({},{},{}),"` *and* would accept a rearrangement, and the whole point is
    /// that the only thing between `(` and `)` is positional placeholders — anything with
    /// a format spec (`{:.6}`), an inline capture (`{x}`) or stray whitespace carries its
    /// own formatting and must be refused rather than read.
    fn is_bare_ordinate_tuple(literal: &str) -> bool {
        let literal = literal.strip_suffix(',').unwrap_or(literal);
        let placeholders = literal.matches("{}").count();
        placeholders >= 2 && literal == format!("({})", vec!["{}"; placeholders].join(","))
    }

    /// Whether `literal` is written in a way that makes it a candidate ordinate tuple at
    /// all: it opens a tuple and interpolates something.
    fn looks_like_an_ordinate_tuple(literal: &str) -> bool {
        literal.starts_with('(') && literal.contains('{')
    }

    /// Every candidate ordinate-tuple literal in `source`, as
    /// (destination buffer, literal, argument text per placeholder).
    ///
    /// The destination is read so the gate can EXEMPT the one buffer that legitimately
    /// carries non-`r` arguments: `emit_mesh` writes coordinates and 1-based triangle
    /// indices with the identical literal `"({},{},{})"` (ifc.rs:502 and ifc.rs:520), and
    /// the indices are `i64` that must not go through `r`. Everything else is checked
    /// whether or not its destination resolved, so an unresolvable one fails rather than
    /// vanishing — that direction was a live bypass: a builder bound at the top of the
    /// module got the empty destination and was checked by nobody.
    fn coordinate_tuple_destinations(source: &str) -> Vec<(String, String, Vec<String>)> {
        let writes: Vec<(usize, usize, String)> = source
            .match_indices("write!(")
            .chain(source.match_indices("writeln!("))
            .map(|(at, token)| {
                let (from, to) = parenthesised(source, at + token.len() - 1);
                let target = source[from..to]
                    .split(',')
                    .next()
                    .expect("splitting always yields a first field")
                    .trim()
                    .to_string();
                (from, to, target)
            })
            .collect();
        let bindings: Vec<(usize, usize, String)> = source
            .match_indices("let ")
            .filter_map(|(at, token)| {
                let rest = &source[at + token.len()..];
                let name = rest
                    .strip_prefix("mut ")
                    .unwrap_or(rest)
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()
                    .filter(|name| !name.is_empty())?;
                Some((at, statement_end(source, at)?, name.to_string()))
            })
            .collect();

        let mut found = Vec::new();
        for (open, _) in source.match_indices("\"(") {
            let close = open + 1 + source[open + 1..].find('"').expect("the literal closes");
            let literal = &source[open + 1..close];
            if !looks_like_an_ordinate_tuple(literal) {
                continue;
            }
            // Innermost span wins, and a `write!` destination beats an enclosing `let`,
            // because the pushed shape reads `let _ = write!(pts, …)` and `_` names no
            // buffer.
            let innermost = |spans: &[(usize, usize, String)]| {
                spans
                    .iter()
                    .filter(|(from, to, _)| (*from..*to).contains(&open))
                    .min_by_key(|(from, to, _)| to - from)
                    .map(|(_, _, name)| name.clone())
            };
            let destination = innermost(&writes)
                .or_else(|| innermost(&bindings))
                .unwrap_or_default();
            found.push((
                destination,
                literal.to_string(),
                positional_arguments_after(source, close),
            ));
        }
        found
    }

    /// Each point-list entity in `source`, paired with the buffer it interpolates its
    /// flat coordinate list from.
    fn point_list_buffers(source: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for token in ["IFCCARTESIANPOINTLIST3D((", "IFCCARTESIANPOINTLIST2D(("] {
            for (at, _) in source.match_indices(token) {
                let rest = &source[at + token.len()..];
                let buffer = rest
                    .strip_prefix('{')
                    .unwrap_or_else(|| {
                        let shown: String = rest.chars().take(8).collect();
                        panic!("{token} should interpolate a buffer, found {shown:?}")
                    })
                    .split('}')
                    .next()
                    .expect("the capture closes");
                // An identifier is the only shape the scan can follow back to a builder,
                // and a capture that parsed to nothing would collide with the empty
                // destination an unattributed tuple carries.
                assert!(
                    !buffer.is_empty() && buffer.chars().all(|c| c.is_alphanumeric() || c == '_'),
                    "{token} interpolates {buffer:?}, which is not a buffer identifier"
                );
                found.push((token.trim_end_matches("((").to_string(), buffer.to_string()));
            }
        }
        found
    }

    #[test]
    fn every_point_ordinate_in_the_source_goes_through_the_invariant_formatter() {
        // A fixture-driven test only covers the emit sites its fixtures reach, and this
        // module has at least six. Codex review on #586 caught a `{:.6}` bypass at a
        // THIRD one (`emit_polyline2`) after two rounds of adding fixtures for the
        // first two — so this gate stops chasing them one at a time and covers every
        // site structurally: each positional ordinate of a point or direction literal
        // must be an `r(...)` call, whether or not any scene reaches it.
        //
        // Implementation half only. The test module below quotes these same entity
        // names inside assertions, which are not emit sites.
        // A CRLF checkout (`core.autocrlf` on Windows) would hide the `\n`-anchored marker.
        let source = include_str!("ifc.rs").replace("\r\n", "\n");
        let implementation = implementation_half(&source);

        let sites = point_literal_arguments(implementation);
        // An EQUALITY, not a floor. A floor cannot tell "nothing regressed" from "I
        // stopped looking", which is the one thing a test that scans its own source has to
        // get right — and the floor this replaces was set at 6 against 18 real sites, so
        // two thirds of them could have vanished unnoticed.
        assert_eq!(
            sites.len(),
            19,
            "the point-literal census moved — {} sites found. If you added or removed an \
             emit site, update this count deliberately; if you did not, the scan has \
             stopped matching.",
            sites.len()
        );
        for (literal, args) in sites {
            let placeholders = literal.matches("{}").count();
            // An inline capture (`{x}`) would carry its own formatting and slip past the
            // argument check entirely, so it is refused rather than skipped.
            assert_eq!(
                literal.matches('{').count(),
                placeholders,
                "{literal:?} interpolates something other than a positional placeholder"
            );
            assert_eq!(
                args.len(),
                placeholders,
                "{literal:?} has {placeholders} placeholders but {} arguments were read \
                 — the scan mis-parsed this site",
                args.len()
            );
            for arg in args {
                assert!(
                    arg.starts_with("r("),
                    "{literal:?} fills a placeholder with {arg:?}, which does not go \
                     through `r` — every ordinate in the SPF must use the invariant \
                     eleven-place format or two builds of one scene can disagree"
                );
            }
        }
    }

    #[test]
    fn the_point_ordinate_scan_reports_a_planted_bypass() {
        // The gate above scans real source that is correct today, so it reports clean
        // both when it works and when it has stopped matching anything. This drives the
        // same scan over planted input, so a classifier that quietly matches nothing
        // fails here first.
        let planted = r#"
            spf.emit(&format!("IFCCARTESIANPOINT(({},{},{}))", r(a), format!("{b:.6}"), r(c)));
            spf.emit(&format!("IFCDIRECTION(({},{}))", r(x), r(y)));
            spf.emit("IFCCARTESIANPOINT((0.,0.,0.))");
        "#;
        let sites = point_literal_arguments(planted);
        assert_eq!(sites.len(), 3, "{sites:?}");
        // Looked up BY LITERAL, not by index: the scan walks one entity token at a time,
        // so its output is grouped by token rather than by source order, and an
        // index-keyed control asserts the wrong thing. (It did, and failed — which is
        // the control earning its place.)
        let args_for = |literal: &str| {
            sites
                .iter()
                .find(|(found, _)| found == literal)
                .unwrap_or_else(|| panic!("{literal:?} not found in {sites:?}"))
                .1
                .clone()
        };

        // The planted bypass: one argument out of three does not go through `r`.
        let bypass = args_for("IFCCARTESIANPOINT(({},{},{}))");
        assert_eq!(bypass, vec!["r(a)", "format!(\"{b:.6}\")", "r(c)"]);
        assert!(
            !bypass.iter().all(|arg| arg.starts_with("r(")),
            "the planted bypass was not detected"
        );

        // A clean site passes the same check, so the classifier is not simply rejecting
        // everything it is shown.
        let clean = args_for("IFCDIRECTION(({},{}))");
        assert_eq!(clean, vec!["r(x)", "r(y)"]);
        assert!(clean.iter().all(|arg| arg.starts_with("r(")));

        // A literal with no placeholders yields no arguments, so it cannot bypass —
        // this is the shape of the two hardcoded origin points in this module.
        let hardcoded = args_for("IFCCARTESIANPOINT((0.,0.,0.))");
        assert!(hardcoded.is_empty());
    }

    #[test]
    fn every_point_list_ordinate_in_the_source_goes_through_the_invariant_formatter() {
        // The gate above reaches singular `IFCCARTESIANPOINT` / `IFCDIRECTION` literals.
        // This module also emits coordinates in bulk, as the flat tuple lists inside
        // `IFCCARTESIANPOINTLIST3D` (`emit_mesh`, the `pts` buffer) and
        // `IFCCARTESIANPOINTLIST2D` (the indexed-profile path, `coords`), which that scan
        // does not see at all — so swapping `r` for `{:.6}` at either builder halved
        // coordinate precision with the whole suite green. (Codex review, #586.)
        //
        // The check runs the other way round from the obvious one, and that matters.
        // EVERY candidate ordinate tuple in the module must be clean; a destination
        // buffer only ever buys an EXEMPTION, and exactly one buffer has it. Keying it
        // the other way — find each point list's buffer, check the tuples attributed to
        // it — was a sieve, because a tuple the scan attributed somewhere else was then
        // checked by nobody: a clean tuple bound to a variable named `coords` anywhere in
        // the module satisfied the 2D list while the real builder emitted six decimals.
        // Attribution is by bare name across 3,300 lines and `pts` is already a distinct
        // local in three functions, so those collisions are not hypothetical.
        //
        // WHAT THIS STILL CANNOT SEE: `starts_with("r(")` is a prefix test on source
        // text, so it proves only that the outermost call is `r`. `r(snap(x))`,
        // `r((x * 1e6).round() / 1e6)` and friends degrade the value inside the
        // parentheses and pass. No source scan can close that; it needs an assertion on
        // the emitted document, and `every_emitted_ordinate_goes_through_the_invariant_
        // real_formatter` is the test that should grow to cover the two point lists.
        // Recorded rather than left for the next reviewer to rediscover.
        // A CRLF checkout (`core.autocrlf` on Windows) would hide the `\n`-anchored marker.
        let normalized = include_str!("ifc.rs").replace("\r\n", "\n");
        let source = without_comments(implementation_half(&normalized));

        // Every candidate tuple is REFUSED unless it is a bare positional ordinate
        // tuple. The previous version skipped a non-conforming one with `continue`, which
        // silently dropped the likeliest bypass spelling of all — the format spec written
        // straight into the literal, `"({:.6},{:.6},{:.6})"`, which has no `{}`
        // placeholders at all — along with `"({},{},{}),"` and `"({x},{y})"`.
        let tuples = coordinate_tuple_destinations(&source);
        // Buffers that legitimately carry non-`r` arguments. `tris` is `emit_mesh`'s
        // 1-based triangle-index list: `i64`, and wrong if it went through `r`.
        const INDEX_BUFFERS: [&str; 1] = ["tris"];
        let mut exempted = 0;
        let mut checked = 0;
        for (destination, literal, args) in &tuples {
            let placeholders = literal.matches("{}").count();
            assert!(
                is_bare_ordinate_tuple(literal),
                "{literal:?} (written into {destination:?}) opens a coordinate tuple but \
                 is not a bare positional one, so this scan cannot tell what formats its \
                 ordinates — spell it `({{}},{{}},{{}})` and format the arguments, or \
                 teach this gate the new shape deliberately"
            );
            assert_eq!(
                args.len(),
                placeholders,
                "{literal:?} has {placeholders} placeholders but {} arguments were read \
                 — the scan mis-parsed this site",
                args.len()
            );
            if INDEX_BUFFERS.contains(&destination.as_str()) {
                exempted += 1;
                continue;
            }
            for arg in args {
                assert!(
                    arg.starts_with("r("),
                    "the tuple {literal:?} written into {destination:?} fills a \
                     placeholder with {arg:?}, which does not go through `r` — every \
                     ordinate in the SPF must use the invariant eleven-place format or \
                     two builds of one scene can disagree"
                );
            }
            checked += 1;
        }
        // Pin both counts. A floor cannot tell "nothing regressed" from "I stopped
        // looking", which is the one thing a test that scans its own source has to get
        // right. Today: `pts` and `coords` are checked, `tris` is exempt.
        assert_eq!(
            (checked, exempted),
            (2, 1),
            "the coordinate-tuple census moved: {tuples:?}"
        );
        // Every exemption must still be earned, so a buffer that stopped existing cannot
        // leave a standing licence behind for the next thing to reuse its name.
        for buffer in INDEX_BUFFERS {
            assert!(
                tuples.iter().any(|(destination, ..)| destination == buffer),
                "{buffer:?} is exempted from the `r` check but nothing writes a tuple \
                 into it any more — drop the exemption"
            );
        }
        // And each point list must still have a builder, so one going quiet is loud.
        let lists = point_list_buffers(&source);
        assert_eq!(lists.len(), 2, "the point-list census moved: {lists:?}");
        for (entity, buffer) in lists {
            assert!(
                tuples
                    .iter()
                    .any(|(destination, ..)| *destination == buffer),
                "{entity} interpolates `{buffer}`, but no coordinate tuple is written \
                 into it — either its builder changed to a shape this scan cannot see, \
                 or the buffer is no longer filled here. Found: {tuples:?}"
            );
        }
    }

    #[test]
    fn the_point_list_ordinate_scan_tells_coordinates_from_indices() {
        // Drives the scan over planted input, so a classifier that has quietly stopped
        // matching fails here rather than reporting the module clean. The planted text is
        // `emit_mesh`'s real shape — a coordinate buffer and an index buffer whose tuple
        // literals are character-for-character identical — plus the indexed-profile
        // path's mapped-and-joined shape, with one bypass planted in the coordinate
        // buffer.
        let planted = r#"
            let mut pts = String::new();
            let _ = write!(
                pts,
                "({},{},{})",
                r(num(a)),
                format!("{b:.6}"),
                r(num(c))
            );
            let mut tris = String::new();
            let _ = write!(tris, "({},{},{})", a + 1, b + 1, c + 1);
            let coords = raw
                .iter()
                .map(|(x, y)| format!("({},{})", r(*x), r(*y)))
                .collect::<Vec<_>>()
                .join(",");
            let plist = spf.emit(&format!("IFCCARTESIANPOINTLIST3D(({pts}))"));
            let flat = spf.emit(&format!("IFCCARTESIANPOINTLIST2D(({coords}))"));
        "#;

        assert_eq!(
            point_list_buffers(planted),
            vec![
                ("IFCCARTESIANPOINTLIST3D".to_string(), "pts".to_string()),
                ("IFCCARTESIANPOINTLIST2D".to_string(), "coords".to_string()),
            ]
        );

        let tuples = coordinate_tuple_destinations(planted);
        assert_eq!(tuples.len(), 3, "{tuples:?}");
        let args_for = |buffer: &str| {
            tuples
                .iter()
                .find(|(destination, ..)| destination == buffer)
                .unwrap_or_else(|| panic!("nothing written into {buffer:?} in {tuples:?}"))
                .2
                .clone()
        };

        // The coordinate write and the index write share one literal and are told apart
        // by destination alone — which is the whole reason the scan reads it.
        assert_eq!(
            args_for("pts"),
            vec!["r(num(a))", "format!(\"{b:.6}\")", "r(num(c))"]
        );
        assert_eq!(args_for("tris"), vec!["a + 1", "b + 1", "c + 1"]);
        assert_eq!(args_for("coords"), vec!["r(*x)", "r(*y)"]);

        // The planted bypass is detected, and in the coordinate buffer only.
        assert!(!args_for("pts").iter().all(|arg| arg.starts_with("r(")));
        // A clean buffer passes the same check, so the classifier is not simply rejecting
        // everything it is shown.
        assert!(args_for("coords").iter().all(|arg| arg.starts_with("r(")));
        // `tris` is no point list's buffer — it is exempt from the `r` check by name, not
        // by being invisible, and a scan that condemned its indices would reject correct
        // code.
        assert!(
            !point_list_buffers(planted)
                .iter()
                .any(|(_, buffer)| buffer == "tris")
        );

        // A comment is not code. Without the stripper, the commented-out clean write
        // below mints a phantom tuple for `pts` and vouches for the bypassed real one —
        // a two-line edit that passed the entire suite.
        let decoyed = r#"
            // was: write!(pts, "({},{},{})", r(x), r(y), r(z));
            let _ = write!(pts, "({:.6},{:.6},{:.6})", x, y, z);
            let plist = spf.emit(&format!("IFCCARTESIANPOINTLIST3D(({pts}))"));
        "#;
        let stripped = without_comments(decoyed);
        assert!(
            !stripped.contains("was:"),
            "the comment survived stripping: {stripped:?}"
        );
        let decoy_tuples = coordinate_tuple_destinations(&stripped);
        assert_eq!(decoy_tuples.len(), 1, "{decoy_tuples:?}");
        // What survives is the bypass itself, and it is not a bare positional tuple — so
        // the gate refuses it instead of skipping it.
        let (destination, literal, _) = &decoy_tuples[0];
        assert_eq!(destination, "pts");
        assert_eq!(literal, "({:.6},{:.6},{:.6})");
        assert_eq!(literal.matches("{}").count(), 0);
        assert!(looks_like_an_ordinate_tuple(literal));
        assert!(
            !is_bare_ordinate_tuple(literal),
            "the bypass spelling must be refused, not read"
        );

        // The shapes the old filter skipped in silence, each now a candidate the gate
        // refuses: an inline format spec, an inline capture, stray whitespace, and a
        // single placeholder.
        for shape in ["({:.6},{:.6})", "({x},{y})", "({}, {})", "({})"] {
            assert!(looks_like_an_ordinate_tuple(shape), "{shape:?}");
            assert!(
                !is_bare_ordinate_tuple(shape),
                "{shape:?} should not pass the bare-positional test"
            );
        }
        // And the shapes that must keep passing — including the separator moved into the
        // literal, a legitimate refactor of the `push(',')` dance, which is read rather
        // than refused.
        for shape in ["({},{})", "({},{},{})", "({},{},{},{})", "({},{},{}),"] {
            assert!(is_bare_ordinate_tuple(shape), "{shape:?}");
        }
    }

    // ── meta.description / meta.project_properties (caller provenance) ──

    fn sha_hex(text: &str) -> String {
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn with_provenance(mut scene: Value) -> Value {
        let meta = scene["meta"].as_object_mut().unwrap();
        meta.insert(
            "description".into(),
            json!("Quick model \u{b7} 12 AI decisions not reviewed"),
        );
        meta.insert(
            "project_properties".into(),
            json!({
                "name": "AWARE_CallerProvenance",
                "properties": { "Label": "It's \u{b7} quick", "BuildMode": "Quick model" }
            }),
        );
        scene
    }

    #[test]
    fn project_info_absent_keeps_the_legacy_ifc_bytes() {
        assert_eq!(
            sha_hex(&build_ifc(&sample_scene()).doc),
            "e73ef7c961406968e9c0f83c224918cc9bf2beee87e4fa9672f7c3c0876920ae"
        );
        let mut scene = with_provenance(sample_scene());
        let legacy = build_ifc(&scene).doc;
        let out = ifc_write(&json!({"scene": scene}), false).unwrap();
        assert!(out.get("projectFit").is_none());
        scene["meta"]["project"] = json!({});
        assert_eq!(build_ifc(&scene).doc, legacy);
    }

    #[test]
    fn project_info_writes_spatial_fields_and_reports_every_unfit_value() {
        let mut scene = with_provenance(sample_scene());
        scene["meta"]["project"] = json!({
            "project": {
                "name": "Job 42", "longName": "The office", "objectType": "Office",
                "description": "First line\nSecond line", "phase": "Design",
                "psets": [
                    {"name":"AWARE_CallerProvenance","properties":[
                        {"name":"Collision","type":"integer","value":42}
                    ]},
                    {"name":"Job","properties":[
                        {"name":"Due","type":"date","value":"2026-10-12"},
                        {"name":"Bad","type":"label","value":"x".repeat(256)},
                        {"name":"Height","type":"length","value":2.5,"unit":"m"}
                    ]}
                ]
            },
            "site": {"name": "x".repeat(256), "address": {
                "town": "Warsaw", "internalLocation":"Reception",
                "addressLines":["10 Main St", "x".repeat(256), "Floor 2"]
            }, "psets":[{"name":"Pset_SiteCommon","properties":[
                {"name":"Reference","type":"label","value":"Site 42"}
            ]}]},
            "building": {"name":"HQ","description":"Office building"},
            "parties": {"author":"O'Brien","organisation":"Design Co",
                "actors":[{"name":"Design Co","role":"architect"}]}
        });
        let args = json!({"scene": scene});
        let built = try_build_ifc(&args["scene"]).unwrap();
        let doc = &built.doc;
        assert!(doc.contains(
            "'Job 42','First line\\X2\\000A\\X0\\Second line','Office','The office','Design'"
        ));
        assert!(doc.contains(
            "IFCPOSTALADDRESS($,$,$,'Reception',('10 Main St','Floor 2'),$,'Warsaw',$,$,$)"
        ));
        assert!(doc.contains("'HQ','Office building'"));
        assert!(doc.contains("('O''Brien'),('Design Co')"));
        assert!(doc.contains("IFCACTORROLE(.ARCHITECT.,$,$)"));
        assert!(doc.contains("IFCRELASSIGNSTOACTOR("));
        assert!(doc.contains("'Pset_SiteCommon'"));
        assert!(doc.contains("IFCDATE('2026-10-12')"));
        assert!(!doc.contains("'Collision'"));
        assert_eq!(doc.matches("'AWARE_CallerProvenance'").count(), 1);
        assert_eq!(doc, &try_build_ifc(&args["scene"]).unwrap().doc);
        let out = ifc_write(&args, true).unwrap();
        let rows = out["projectFit"].as_array().unwrap();
        for path in ["site.name", "site.address.addressLines[1]"] {
            assert!(
                rows.iter()
                    .any(|r| r["path"] == path && r["status"] == "not-written")
            );
        }
        for property in ["Collision", "Bad"] {
            assert!(
                rows.iter()
                    .any(|r| r["property"] == property && r["status"] == "not-written")
            );
        }
        assert!(
            rows.iter()
                .any(|r| r["property"] == "Height" && r["status"] == "converted")
        );
    }

    #[test]
    fn a_scene_without_provenance_writes_exactly_the_bytes_it_always_did() {
        // Digests of the output of the writer BEFORE these fields existed (main at v0.163.2), so
        // adding them cannot have moved a single byte or `#n` of a scene that does not send them.
        assert_eq!(
            sha_hex(&build_ifc(&sample_scene()).doc),
            "e73ef7c961406968e9c0f83c224918cc9bf2beee87e4fa9672f7c3c0876920ae",
            "sample scene output changed"
        );
        assert_eq!(
            sha_hex(&build_ifc(&connection_scene()).doc),
            // #972 intentionally replaces the two diagonal-sized bolt cutters.
            "87bed790dac1e1db9eb556bd8271649b2b8a6a1c18d4285c281445aaec5daba7",
            "connection scene output changed"
        );
    }

    #[test]
    fn meta_description_is_a_second_file_description_entry() {
        let doc = build_ifc(&with_provenance(sample_scene())).doc;
        assert!(doc.contains(
            "FILE_DESCRIPTION(('ViewDefinition [DesignTransferView_V1.0]','Quick model \\X2\\00B7\\X0\\ 12 AI decisions not reviewed'),'2;1');\n"
        ), "{}", &doc[..doc.find("DATA;").unwrap()]);
        assert!(doc.is_ascii());
    }

    #[test]
    fn meta_project_properties_is_one_set_on_the_project_in_key_order() {
        let doc = build_ifc(&with_provenance(connection_scene())).doc;
        let project = doc
            .lines()
            .find(|l| l.contains("=IFCPROJECT("))
            .and_then(|l| l.split('=').next())
            .unwrap()
            .to_string();
        let build_mode = doc
            .lines()
            .position(|l| {
                l.contains("IFCPROPERTYSINGLEVALUE('BuildMode',$,IFCLABEL('Quick model'),$)")
            })
            .expect("BuildMode property");
        let label = doc
            .lines()
            .position(|l| {
                l.contains(
                    "IFCPROPERTYSINGLEVALUE('Label',$,IFCLABEL('It''s \\X2\\00B7\\X0\\ quick'),$)",
                )
            })
            .expect("Label property, escaped");
        assert!(build_mode < label, "properties are written in key order");
        let set_line = doc
            .lines()
            .find(|l| l.contains("'AWARE_CallerProvenance'"))
            .expect("the caller's set");
        let set_id = set_line.split('=').next().unwrap();
        assert!(doc.lines().any(|l| l.contains("IFCRELDEFINESBYPROPERTIES(")
            && l.ends_with(&format!(",({project}),{set_id});"))));
        // The identity set is still there, and still exactly one.
        assert_eq!(doc.matches("'Pset_AWARE_ExportIdentity'").count(), 1);
        // ...and the caller's set is the only one added.
        let without = build_ifc(&connection_scene()).doc;
        assert_eq!(
            doc.matches("IFCPROPERTYSET(").count(),
            without.matches("IFCPROPERTYSET(").count() + 1
        );
    }

    #[test]
    fn malformed_provenance_is_refused_before_anything_is_written() {
        let long = "x".repeat(257);
        let many: serde_json::Map<String, Value> =
            (0..17).map(|i| (format!("P{i}"), json!("v"))).collect();
        let cases: Vec<(&str, Value)> = vec![
            ("description", json!("")),
            ("description", json!(long)),
            ("description", json!("line\nbreak")),
            ("description", json!(7)),
            ("project_properties", json!("not an object")),
            (
                "project_properties",
                json!({"name": "1bad", "properties": {"A": "v"}}),
            ),
            (
                "project_properties",
                json!({"name": "Has space", "properties": {"A": "v"}}),
            ),
            (
                "project_properties",
                json!({"name": "Pset_AWARE_ExportIdentity", "properties": {"A": "v"}}),
            ),
            (
                "project_properties",
                json!({"name": "pset_mine", "properties": {"A": "v"}}),
            ),
            (
                "project_properties",
                json!({"name": "Qto_Mine", "properties": {"A": "v"}}),
            ),
            (
                "project_properties",
                json!({"name": "P", "properties": {"A": "y".repeat(256)}}),
            ),
            ("project_properties", json!({"name": "P", "properties": {}})),
            (
                "project_properties",
                json!({"name": "P", "properties": many}),
            ),
            (
                "project_properties",
                json!({"name": "P", "properties": {"bad key": "v"}}),
            ),
            (
                "project_properties",
                json!({"name": "P", "properties": {"A": 1}}),
            ),
            (
                "project_properties",
                json!({"name": "P", "properties": {"A": long}}),
            ),
            (
                "project_properties",
                json!({"name": "P", "properties": {"A": "v"}, "extra": 1}),
            ),
        ];
        for (field, value) in cases {
            let mut scene = sample_scene();
            scene["meta"][field] = value.clone();
            let err = ifc_write(&json!({ "scene": scene }), true)
                .expect_err(&format!("{field} = {value} must be refused"));
            assert!(
                matches!(&err, AwareError::Validation(m) if m.contains(&format!("meta.{field}"))),
                "{field} = {value}: {err:?}"
            );
        }
        // The bounds are exact: a 255-byte label and a 256-byte description pass.
        let mut edge = with_provenance(sample_scene());
        edge["meta"]["description"] = json!("d".repeat(256));
        edge["meta"]["project_properties"]["properties"]["Label"] = json!("l".repeat(255));
        assert!(ifc_write(&json!({ "scene": edge }), true).is_ok());
        // And a well-formed pair passes the same gate.
        assert!(ifc_write(&json!({ "scene": with_provenance(sample_scene()) }), true).is_ok());
    }

    // ── per-member meta.description / meta.properties (#818) ──

    /// The sample frame with B1 as an exact W16X26 I-section, and no member labels.
    fn member_scene() -> Value {
        let mut scene = sample_scene();
        let b1 = &mut scene["elements"][1];
        b1["section"] = json!({ "w": 139.7, "d": 398.8 });
        b1["xsection"] = json!({ "shape": "i", "d": 398.8, "bf": 139.7, "tw": 6.35, "tf": 8.76 });
        b1["meta"] = json!({ "profile": "W16X26" });
        scene
    }

    const B1_DESCRIPTION: &str = "Read from S-201, grid B/2-3; it's assumed";

    /// `member_scene` with B1 carrying both a description and a property set.
    fn labelled_member_scene() -> Value {
        let mut scene = member_scene();
        let meta = &mut scene["elements"][1]["meta"];
        meta["description"] = json!(B1_DESCRIPTION);
        meta["properties"] = json!({
            "name": "FloLess_Member",
            "properties": { "Source": "S-201", "Confidence": "assumed \u{b7} not reviewed" }
        });
        scene
    }

    fn line_with<'a>(doc: &'a str, needles: &[&str]) -> &'a str {
        doc.lines()
            .find(|l| needles.iter().all(|n| l.contains(n)))
            .unwrap_or_else(|| panic!("no line with {needles:?}"))
    }

    fn entity_ref(line: &str) -> &str {
        line.split('=').next().unwrap()
    }

    fn receipt_for<'a>(built: &'a BuildResult, id: &str) -> &'a serde_json::Map<String, Value> {
        built
            .emitted
            .iter()
            .filter_map(Value::as_object)
            .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
            .unwrap_or_else(|| panic!("no receipt row for {id}"))
    }

    #[test]
    fn a_member_description_and_property_set_label_that_member() {
        let built = build_ifc(&labelled_member_scene());
        let doc = &built.doc;
        assert!(doc.is_ascii());
        // Description is the 4th attribute, Part 21 escaped like Name; ObjectType keeps the profile.
        let beam = line_with(doc, &["=IFCBEAM(", "'B1'"]);
        assert!(
            beam.contains(",$,'B1','Read from S-201, grid B/2-3; it''s assumed','W16X26',#"),
            "{beam}"
        );
        let beam_ref = entity_ref(beam);

        // One caller set, its properties in key order (Confidence before Source).
        assert_eq!(doc.matches("IFCPROPERTYSET(").count(), 1);
        let confidence = line_with(
            doc,
            &[
                "IFCPROPERTYSINGLEVALUE('Confidence',$,IFCLABEL('assumed \\X2\\00B7\\X0\\ not reviewed'),$)",
            ],
        );
        let source = line_with(
            doc,
            &["IFCPROPERTYSINGLEVALUE('Source',$,IFCLABEL('S-201'),$)"],
        );
        let set = line_with(doc, &["IFCPROPERTYSET(", ",$,'FloLess_Member',$,("]);
        assert!(
            set.contains(&format!(
                "IFCPROPERTYSET('{}',",
                record_guid("element-property-set", "B1")
            )),
            "{set}"
        );
        assert!(
            set.ends_with(&format!(
                ",$,'FloLess_Member',$,({},{}));",
                entity_ref(confidence),
                entity_ref(source)
            )),
            "{set}"
        );
        // ...attached to that beam, and only that beam, by its own relation.
        let rel = line_with(doc, &["IFCRELDEFINESBYPROPERTIES("]);
        assert!(
            rel.contains(&format!(
                "IFCRELDEFINESBYPROPERTIES('{}',",
                record_guid("element-property-set-relation", "B1")
            )),
            "{rel}"
        );
        assert!(
            rel.ends_with(&format!(",$,$,$,({beam_ref}),{});", entity_ref(set))),
            "{rel}"
        );
        assert_eq!(doc.matches("IFCRELDEFINESBYPROPERTIES(").count(), 1);

        // The receipt says which member the file labelled, and how.
        let b1 = receipt_for(&built, "B1");
        assert_eq!(b1.get("description"), Some(&json!(true)));
        assert_eq!(b1.get("propertySet"), Some(&json!("FloLess_Member")));
        let c1 = receipt_for(&built, "C1");
        assert!(!c1.contains_key("description") && !c1.contains_key("propertySet"));
    }

    #[test]
    fn member_quantities_follow_the_emitted_class_and_keep_the_supplied_weights() {
        for (role, set) in [
            ("beam", "Qto_BeamBaseQuantities"),
            ("column", "Qto_ColumnBaseQuantities"),
            ("brace", "Qto_MemberBaseQuantities"),
        ] {
            let mut scene = member_scene();
            scene["elements"][1]["kind"] = json!("member");
            scene["elements"][1]["role"] = json!(role);
            let old = build_ifc(&scene);
            assert!(!receipt_for(&old, "B1").contains_key("quantitySet"));
            scene["elements"][1]["quantities"] = json!({});
            assert_eq!(build_ifc(&scene).doc, old.doc);
            scene["elements"][1]["quantities"] = json!({"grossWeightKg":294.83,"netWeightKg":0});
            validate_scene(&scene).unwrap();
            let built = build_ifc(&scene);
            let kg = entity_ref(line_with(
                &built.doc,
                &["IFCSIUNIT(*,.MASSUNIT.,.KILO.,.GRAM.)"],
            ));
            for (name, value) in [("GrossWeight", "294.83"), ("NetWeight", "0.0")] {
                assert!(
                    built
                        .doc
                        .contains(&format!("IFCQUANTITYWEIGHT('{name}',$,{kg},{value},$)"))
                );
            }
            assert!(built.doc.contains(&format!("'{set}'")));
            assert_eq!(receipt_for(&built, "B1")["quantitySet"], set);
        }
    }

    #[test]
    fn rejects_bad_member_quantities_before_writing() {
        let mut scene = member_scene();
        scene["elements"][1]["kind"] = json!("member");
        for bad in [
            json!({"lengthMm":2}),
            json!({"grossWeightKg":-1}),
            json!({"netWeightKg":"1"}),
            json!([]),
        ] {
            scene["elements"][1]["quantities"] = bad.clone();
            let err = validate_scene(&scene).unwrap_err().to_string();
            assert!(err.contains("B1") && err.contains("quantities"), "{err}");
            if bad.get("lengthMm").is_some() {
                assert!(err.contains("grossWeightKg") && err.contains("netWeightKg"));
            }
        }
    }

    #[test]
    fn a_member_without_labels_writes_exactly_the_bytes_it_always_did() {
        // Digest of `member_scene` as written by the writer BEFORE member labels existed
        // (main at d1167f02d), so the new fields cannot have moved a byte of a scene without them.
        let built = build_ifc(&member_scene());
        assert_eq!(
            sha_hex(&built.doc),
            "bd4b928172196a01689cf2c31ee4ff12f23b0f88dd33a60a5b0d99a6df6f8bf0",
            "member scene output changed"
        );
        let beam = line_with(&built.doc, &["=IFCBEAM(", "'B1'"]);
        assert!(beam.contains(",$,'B1',$,'W16X26',#"), "{beam}");
        for row in &built.emitted {
            let row = row.as_object().unwrap();
            assert!(
                !row.contains_key("description") && !row.contains_key("propertySet"),
                "{row:?}"
            );
        }
        // Labelling B1 changes nothing written before B1, and nothing about C1.
        let labelled = build_ifc(&labelled_member_scene()).doc;
        let cut = built.doc.find(beam).unwrap();
        assert_eq!(&labelled[..cut], &built.doc[..cut]);
    }

    #[test]
    fn a_member_label_changes_only_the_ifc_occurrence_name() {
        let mut scene = member_scene();
        let plain = build_ifc(&scene);
        scene["elements"][1]["meta"]["label"] = json!("Grid A girder");
        let labelled = build_ifc(&scene);

        let beam = line_with(&labelled.doc, &["=IFCBEAM(", "'W16X26'"]);
        assert!(beam.contains(",$,'Grid A girder',$,'W16X26',#"), "{beam}");
        let plain_beam = line_with(&plain.doc, &["=IFCBEAM(", "'B1'"]);
        let expected_beam = plain_beam.replacen(",$,'B1',$,", ",$,'Grid A girder',$,", 1);
        // Comparing the whole file also checks the GlobalId and all relationships.
        assert_eq!(
            labelled.doc,
            plain.doc.replacen(plain_beam, &expected_beam, 1)
        );
        assert_eq!(
            receipt_for(&labelled, "B1").get("id"),
            receipt_for(&plain, "B1").get("id")
        );
        assert_eq!(receipt_for(&labelled, "B1").get("name"), Some(&json!(true)));
        assert!(receipt_for(&plain, "B1").get("name").is_none());
    }

    #[test]
    fn a_member_name_fallback_is_escaped_and_length_checked() {
        let mut scene = member_scene();
        let b1 = &mut scene["elements"][1];
        b1["name"] = json!("Girder's café");
        validate_scene(&scene).unwrap();
        let built = build_ifc(&scene);
        let beam = line_with(&built.doc, &["=IFCBEAM(", "'W16X26'"]);
        assert!(beam.contains(r",'Girder''s caf\X2\00E9\X0\',"), "{beam}");

        for (field, pointer) in [("name", "/name"), ("meta.label", "/meta/label")] {
            let b1 = &mut scene["elements"][1];
            b1["meta"]["label"] = Value::Null;
            *b1.pointer_mut(pointer).unwrap() = json!("é".repeat(128));
            let error = validate_scene(&scene).unwrap_err().to_string();
            assert!(error.contains("member `B1`"), "{error}");
            assert!(
                error.contains(&format!("{field} names the element")),
                "{error}"
            );
        }
    }

    #[test]
    fn a_labelled_member_keeps_its_exact_profile_and_section() {
        let plain = build_ifc(&member_scene());
        let labelled = build_ifc(&labelled_member_scene());
        let beam = line_with(&labelled.doc, &["=IFCBEAM(", "'B1'"]);
        // ObjectType is still the designation, right after the new Description.
        assert!(beam.contains("it''s assumed','W16X26',#"), "{beam}");
        assert_eq!(
            line_with(&labelled.doc, &["IFCISHAPEPROFILEDEF("]),
            line_with(&plain.doc, &["IFCISHAPEPROFILEDEF("])
        );
        assert_eq!(labelled.profiles, plain.profiles);
        assert_eq!(labelled.profiles.get("W16X26"), Some(&1));
        assert_eq!(labelled.warnings, plain.warnings);
        assert_eq!(
            receipt_for(&labelled, "B1").get("entityType"),
            Some(&json!("IfcBeam"))
        );
    }

    #[test]
    fn a_labelled_member_scene_writes_identical_bytes_every_time() {
        let a = build_ifc(&labelled_member_scene()).doc;
        let b = build_ifc(&labelled_member_scene()).doc;
        assert!(a.contains("'FloLess_Member'"));
        assert_eq!(a, b);
        // Authoring order of the properties does not matter: they are written in key order.
        let mut reordered = labelled_member_scene();
        reordered["elements"][1]["meta"]["properties"]["properties"] = json!({
            "Confidence": "assumed \u{b7} not reviewed", "Source": "S-201"
        });
        assert_eq!(build_ifc(&reordered).doc, a);
    }

    fn export_typed_property_sets(scene: &Value) -> (String, Value) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.ifc");
        let receipt = ifc_write(&json!({"scene": scene, "output-path": path}), false).unwrap();
        (std::fs::read_to_string(path).unwrap(), receipt)
    }

    fn decode_step_string(mut literal: &str) -> String {
        literal = literal
            .strip_prefix('\'')
            .unwrap()
            .strip_suffix('\'')
            .unwrap();
        let mut decoded = String::new();
        while !literal.is_empty() {
            if let Some(rest) = literal.strip_prefix("\\X2\\") {
                let (hex, rest) = rest.split_once("\\X0\\").unwrap();
                let units = (0..hex.len())
                    .step_by(4)
                    .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).unwrap())
                    .collect::<Vec<_>>();
                decoded.push_str(&String::from_utf16(&units).unwrap());
                literal = rest;
            } else if let Some(rest) = literal.strip_prefix("\\X4\\") {
                let (hex, rest) = rest.split_once("\\X0\\").unwrap();
                decoded.push(char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap());
                literal = rest;
            } else {
                let byte = literal.as_bytes()[0];
                assert!((b' '..=b'~').contains(&byte));
                literal = &literal[1..];
                if matches!(byte, b'\'' | b'\\') {
                    literal = literal.strip_prefix(char::from(byte)).unwrap();
                }
                decoded.push(char::from(byte));
            }
        }
        decoded
    }

    #[test]
    fn typed_property_sets_round_trip_long_text() {
        let body = "'quote' \\ path \u{017c}\u{94a2}\u{1f680}\r\nsecond line\n".repeat(400);
        assert!(body.len() >= 10 * 1024);
        let mut scene = labelled_member_scene();
        scene["elements"][1]["propertySets"] = json!([{
            "name": "Review", "properties": [{"name": "Notes", "type": "text", "value": body}]
        }]);
        let (doc, receipt) = export_typed_property_sets(&scene);
        let line = line_with(&doc, &["IFCPROPERTYSINGLEVALUE('Notes',$,IFCTEXT("]);
        let literal = line
            .split_once("IFCTEXT(")
            .unwrap()
            .1
            .strip_suffix("),$);")
            .unwrap();
        assert_eq!(decode_step_string(literal).as_bytes(), body.as_bytes());
        assert_eq!(receipt["propertyReceipts"][0]["status"], "written");
    }

    #[test]
    fn typed_property_sets_read_back_two_plate_sets_and_stable_guids() {
        let mut scene = connection_scene();
        scene["elements"][1]["propertySets"] = json!([
            {"name": "Dimensions", "properties": [
                {"name": "Span", "type": "length", "value": 123.5, "unit": "mm"},
                {"name": "Offset", "type": "length", "value": 0.25, "unit": "m"},
                {"name": "Surface", "type": "area", "value": 2500, "unit": "cm2"},
                {"name": "Capacity", "type": "volume", "value": 500000, "unit": "mm3"},
                {"name": "Weight", "type": "mass", "value": 250, "unit": "g"}
            ]},
            {"name": "Review", "properties": [
                {"name": "Due", "type": "date", "value": "2028-02-29"},
                {"name": "State", "type": "enumerated", "value": "Ready"},
                {"name": "Count", "type": "integer", "value": -3},
                {"name": "Ratio", "type": "real", "value": 1e-15},
                {"name": "Checked", "type": "boolean", "value": true},
                {"name": "Short", "type": "label", "value": "Good"},
                {"name": "Oversize", "type": "label", "value": "\u{00e9}".repeat(128)},
                {"name": "BadDate", "type": "date", "value": "2027-02-29"},
                {"name": "BadUnit", "type": "mass", "value": 1, "unit": "mm"},
                {"name": "Unknown", "type": "other", "value": 1}
            ]}
        ]);
        let (doc, receipt) = export_typed_property_sets(&scene);
        let (again, _) = export_typed_property_sets(&scene);
        let plate = entity_ref(line_with(&doc, &["=IFCPLATE(", "'PL-1'"]));
        let attached = |doc: &str, name: &str| {
            let set = line_with(doc, &["=IFCPROPERTYSET(", name]);
            let target = format!(",({plate}),{});", entity_ref(set));
            let rel = line_with(doc, &["=IFCRELDEFINESBYPROPERTIES(", &target]);
            let guid = |line: &str| line.split('\'').nth(1).unwrap().to_owned();
            (guid(set), guid(rel))
        };
        let dimensions = attached(&doc, "'Dimensions'");
        let review = attached(&doc, "'Review'");
        assert_ne!(dimensions.0, review.0);
        assert_ne!(dimensions.1, review.1);
        assert_eq!(attached(&again, "'Dimensions'"), dimensions);
        assert_eq!(attached(&again, "'Review'"), review);

        let unit = entity_ref(line_with(
            &doc,
            &["=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.)"],
        ));
        assert!(doc.contains(&format!("'Span',$,IFCLENGTHMEASURE(123.5),{unit})")));
        assert!(doc.contains(&format!("'Offset',$,IFCLENGTHMEASURE(250.0),{unit})")));
        for expected in [
            "'Surface',$,IFCAREAMEASURE(0.25)",
            "'Capacity',$,IFCVOLUMEMEASURE(0.0005)",
            "'Weight',$,IFCMASSMEASURE(0.25)",
            "'Due',$,IFCDATE('2028-02-29')",
            "'Count',$,IFCINTEGER(-3)",
            "'Checked',$,IFCBOOLEAN(.T.)",
            "'Short',$,IFCLABEL('Good')",
        ] {
            assert!(doc.contains(expected), "missing {expected}");
        }
        let real = line_with(&doc, &["'Ratio',$,IFCREAL("]);
        assert_eq!(
            real.split_once("IFCREAL(")
                .unwrap()
                .1
                .split(')')
                .next()
                .unwrap()
                .parse::<f64>()
                .unwrap(),
            1e-15
        );
        let enumeration = entity_ref(line_with(
            &doc,
            &["=IFCPROPERTYENUMERATION('State',(IFCLABEL('Ready')),$)"],
        ));
        assert!(doc.contains(&format!(
            "=IFCPROPERTYENUMERATEDVALUE('State',$,(IFCLABEL('Ready')),{enumeration})"
        )));

        let rows = receipt["propertyReceipts"].as_array().unwrap();
        assert_eq!(rows.len(), 15);
        let row = |name: &str| rows.iter().find(|row| row["property"] == name).unwrap();
        assert_eq!(row("Span")["status"], "written");
        assert_eq!(row("Offset")["status"], "converted");
        assert_eq!(row("Offset")["conversion"], "m -> mm");
        for name in ["Oversize", "BadDate", "BadUnit", "Unknown"] {
            assert_eq!(row(name)["status"], "not-written");
            assert!(row(name)["reason"].is_string());
            assert!(!doc.contains(&format!("'{name}'")));
        }
        assert!(row("Oversize")["reason"].as_str().unwrap().contains("text"));
    }

    #[test]
    fn typed_property_sets_attach_to_each_independent_object() {
        let mut scene = connection_scene();
        let sets = json!([{"name": "Review", "properties": [
            {"name": "State", "type": "enumerated", "value": ["Open", "Checked"]}
        ]}]);
        for record in scene["elements"].as_array_mut().unwrap().iter_mut().take(3) {
            record["propertySets"] = sets.clone();
        }
        scene["elements"].as_array_mut().unwrap().extend([
            json!({"id": "WALL-1", "kind": "extrusion", "class": "wall", "loadBearing": true,
                "frame": {"origin": [0,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1]},
                "items": [{"outline": [[0,0],[100,0],[0,100]], "fromMm": 0, "depthMm": 10}],
                "propertySets": sets}),
            json!({"id": "ASSEMBLY-1", "kind": "assembly", "memberIds": ["BEAM-1", "PL-1"],
                "propertySets": sets}),
            json!({"id": "ROD-1", "kind": "rod", "axis": {"from": [0,0,0], "to": [0,0,25]},
                "diameterMm": 10, "propertySets": sets}),
        ]);
        for op in scene["operations"].as_array_mut().unwrap() {
            op["propertySets"] = sets.clone();
        }
        let (doc, receipt) = export_typed_property_sets(&scene);
        let rows = receipt["propertyReceipts"]
            .as_array()
            .expect("missing property receipts");
        let row = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap();
        for id in [
            "BEAM-1",
            "PL-1",
            "WALL-1",
            "ASSEMBLY-1",
            "ROD-1",
            "BA-1",
            "WELD-1",
            "CUT-1",
        ] {
            assert_eq!(row(id)["status"], "written", "{id}");
            let guid = receipt["emitted"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["id"] == id)
                .unwrap()["ifcGuid"]
                .as_str()
                .unwrap();
            let target = entity_ref(line_with(&doc, &[guid]));
            let relation = format!(",({target}),");
            assert!(
                doc.lines().any(|line| {
                    line.contains("=IFCRELDEFINESBYPROPERTIES(")
                        && line
                            .split_once(&relation)
                            .and_then(|(_, set)| set.strip_suffix(");"))
                            .is_some_and(|set| {
                                doc.contains(&format!("{set}=IFCPROPERTYSET("))
                                    && line_with(&doc, &[&format!("{set}=IFCPROPERTYSET(")])
                                        .contains("'Review'")
                            })
                }),
                "{id} has no attached Review set"
            );
        }
        assert_eq!(row("SHANK-1")["status"], "not-written");
        assert_eq!(doc.matches("IFCPROPERTYENUMERATION('State'").count(), 1);
        assert!(doc.contains("=IFCELEMENTASSEMBLY("));
        assert!(doc.contains("'Pset_WallCommon'"));
        assert!(
            doc.contains(
                "IFCPROPERTYENUMERATION('State',(IFCLABEL('Open'),IFCLABEL('Checked')),$)"
            )
        );
    }

    #[test]
    fn typed_property_sets_reject_conflicting_enumeration_choices() {
        let mut scene = connection_scene();
        for (index, (value, choices)) in [
            (json!("Open"), json!(["Open", "Checked"])),
            (json!(["Checked"]), json!(["Open", "Checked"])),
            (json!("Open"), json!(["Checked", "Open"])),
            (json!(["Open", "Missing"]), json!(["Open", "Checked"])),
        ]
        .into_iter()
        .enumerate()
        {
            scene["elements"].as_array_mut().unwrap().push(json!({
                "id": format!("STATE-{index}"), "kind": "rod",
                "axis": {"from": [0,0,0], "to": [0,0,25]}, "diameterMm": 10,
                "propertySets": [{"name": "Review", "properties": [
                    {"name": "State", "type": "enumerated", "value": value, "choices": choices}
                ]}]
            }));
        }
        let (doc, receipt) = export_typed_property_sets(&scene);
        let rows = receipt["propertyReceipts"].as_array().unwrap();
        assert_eq!(rows[2]["status"], "not-written");
        let conflict = rows[2]["reason"].as_str().unwrap();
        assert!(
            conflict.contains("State") && conflict.contains("conflict"),
            "{conflict}"
        );
        assert_eq!(rows[3]["status"], "not-written");
        assert!(rows[3]["reason"].as_str().unwrap().contains("Missing"));
        assert_eq!(rows[0]["status"], "written");
        assert_eq!(rows[1]["status"], "written");
        let enumeration = line_with(&doc, &["IFCPROPERTYENUMERATION('State'"]);
        assert!(enumeration.contains("(IFCLABEL('Open'),IFCLABEL('Checked'))"));
        let reference = entity_ref(enumeration);
        for selected in ["Open", "Checked"] {
            assert!(doc.contains(&format!(
                "IFCPROPERTYENUMERATEDVALUE('State',$,(IFCLABEL('{selected}')),{reference})"
            )));
        }
        assert_eq!(doc.matches("IFCPROPERTYENUMERATION('State'").count(), 1);
    }

    #[test]
    fn typed_property_sets_attach_to_nested_products() {
        let mut scene = connection_scene();
        let instance = &mut scene["operations"][0]["instances"][0];
        instance["holeEffects"][0]["propertySets"] = json!([{
            "name": "Opening review", "properties": [{"name": "Checked", "type": "boolean", "value": true}]
        }]);
        let (doc, receipt) = export_typed_property_sets(&scene);
        let opening = entity_ref(line_with(&doc, &["=IFCOPENINGELEMENT(", "'BA-1-H-PL'"]));
        let set = entity_ref(line_with(&doc, &["=IFCPROPERTYSET(", "'Opening review'"]));
        assert!(
            doc.lines()
                .any(|line| line.contains("=IFCRELDEFINESBYPROPERTIES(")
                    && line.ends_with(&format!(",({opening}),{set});")))
        );
        assert_eq!(receipt["propertyReceipts"][0]["id"], "BA-1-H-PL");
        assert_eq!(receipt["propertyReceipts"][0]["status"], "written");
    }

    #[test]
    fn typed_property_sets_receipt_for_nested_records_without_products() {
        let mut scene = connection_scene();
        let sets = json!([{
            "name": "Nested review", "properties": [{"name": "Checked", "type": "boolean", "value": true}]
        }]);
        scene["elements"][1]["holes"][0]["propertySets"] = sets.clone();
        scene["operations"][0]["instances"][0]["propertySets"] = sets.clone();
        scene["referenceSystems"][0]["axes"][0]["propertySets"] = sets;
        let (doc, receipt) = export_typed_property_sets(&scene);
        let rows = receipt["propertyReceipts"]
            .as_array()
            .expect("missing nested property receipts");
        for id in ["PL-1-H-INDEPENDENT", "BA-1-I1", "GRID-X-A"] {
            let row = rows.iter().find(|row| row["id"] == id).unwrap();
            assert_eq!(row["status"], "not-written", "{id}");
            assert_eq!(
                row["reason"], "nested record is not an independent IFC object",
                "{id}"
            );
        }
        assert!(!doc.contains("'Nested review'"));
    }

    #[test]
    fn typed_property_sets_receipt_for_oversize_assembly_name() {
        let mut scene = connection_scene();
        let name = "a".repeat(256);
        scene["elements"].as_array_mut().unwrap().push(json!({
            "id": "ASSEMBLY-1", "kind": "assembly", "memberIds": ["BEAM-1"], "name": name
        }));
        let (doc, receipt) = export_typed_property_sets(&scene);
        assert!(doc.contains("=IFCELEMENTASSEMBLY("));
        assert!(!doc.contains(&name), "oversize assembly Name was written");
        let rows = receipt["propertyReceipts"].as_array().unwrap();
        let row = rows.iter().find(|row| row["id"] == "ASSEMBLY-1").unwrap();
        assert_eq!(row["property"], "Name");
        assert_eq!(row["status"], "not-written");
        assert!(row["reason"].as_str().unwrap().contains("255"));
    }

    #[test]
    fn typed_property_sets_preserve_legacy_label_file() {
        let (doc, _) = export_typed_property_sets(&labelled_member_scene());
        // Capture the legacy writer's bytes before introducing typed property sets.
        assert_eq!(
            sha_hex(&doc),
            "bd46a81ffb14d6fd04b4157d062cf1130626eb13b9011702f983f8dd2749ba4f"
        );
    }

    #[test]
    fn two_members_with_different_sets_each_get_their_own_set_and_relation() {
        let mut scene = member_scene();
        scene["elements"][0]["meta"]["properties"] =
            json!({ "name": "Column_Set", "properties": { "Mark": "C1" } });
        scene["elements"][1]["meta"]["properties"] =
            json!({ "name": "Beam_Set", "properties": { "Mark": "B1" } });
        let built = build_ifc(&scene);
        let doc = &built.doc;
        assert_eq!(doc.matches("IFCPROPERTYSET(").count(), 2);
        assert_eq!(doc.matches("IFCRELDEFINESBYPROPERTIES(").count(), 2);
        for (id, ty, set_name) in [
            ("C1", "=IFCCOLUMN(", "Column_Set"),
            ("B1", "=IFCBEAM(", "Beam_Set"),
        ] {
            let product = entity_ref(line_with(doc, &[ty, &format!("'{id}'")]));
            let mark = entity_ref(line_with(
                doc,
                &[&format!(
                    "IFCPROPERTYSINGLEVALUE('Mark',$,IFCLABEL('{id}'),$)"
                )],
            ));
            let set = line_with(doc, &["IFCPROPERTYSET(", &format!("'{set_name}'")]);
            assert!(set.ends_with(&format!("({mark}));")), "{set}");
            assert!(set.contains(&record_guid("element-property-set", id)));
            let rel = line_with(
                doc,
                &[
                    "IFCRELDEFINESBYPROPERTIES(",
                    &format!(",({product}),{});", entity_ref(set)),
                ],
            );
            assert!(rel.contains(&record_guid("element-property-set-relation", id)));
            let row = receipt_for(&built, id);
            assert_eq!(row.get("propertySet"), Some(&json!(set_name)));
            assert!(!row.contains_key("description"));
        }
    }

    #[test]
    fn malformed_member_labels_are_refused_before_anything_is_written() {
        let many: serde_json::Map<String, Value> =
            (0..17).map(|i| (format!("P{i}"), json!("v"))).collect();
        let cases: Vec<(&str, Value)> = vec![
            ("description", json!("")),
            ("description", json!("x".repeat(257))),
            ("description", json!("line\nbreak")),
            ("description", json!("del\u{7f}")),
            ("description", json!(7)),
            ("properties", json!("not an object")),
            (
                "properties",
                json!({"name": "Pset_Mine", "properties": {"A": "v"}}),
            ),
            (
                "properties",
                json!({"name": "qto_mine", "properties": {"A": "v"}}),
            ),
            (
                "properties",
                json!({"name": "1bad", "properties": {"A": "v"}}),
            ),
            (
                "properties",
                json!({"name": "P", "properties": {"bad key": "v"}}),
            ),
            (
                "properties",
                json!({"name": "P", "properties": {"A": "y".repeat(256)}}),
            ),
            ("properties", json!({"name": "P", "properties": {"A": 1}})),
            ("properties", json!({"name": "P", "properties": {}})),
            ("properties", json!({"name": "P", "properties": many})),
            (
                "properties",
                json!({"name": "P", "properties": {"A": "v"}, "extra": 1}),
            ),
        ];
        for (field, value) in cases {
            let mut scene = member_scene();
            scene["elements"][1]["meta"][field] = value.clone();
            let err = ifc_write(&json!({ "scene": scene }), true)
                .expect_err(&format!("member {field} = {value} must be refused"));
            assert!(
                matches!(&err, AwareError::Validation(m)
                    if m.starts_with(&format!("ifc write: member `B1` `meta.{field}")) ),
                "{field} = {value}: {err:?}"
            );
        }
        // The message names the member and the rule.
        let mut scene = member_scene();
        scene["elements"][1]["meta"]["description"] = json!("");
        let err = ifc_write(&json!({ "scene": scene }), true).unwrap_err();
        assert!(
            matches!(&err, AwareError::Validation(m) if m ==
            "ifc write: member `B1` `meta.description` must be a string of 1..256 UTF-8 bytes with no C0/DEL controls"),
            "{err:?}"
        );
        // The bounds are exact: a 256-byte description, a 255-byte label and 16 properties pass.
        let sixteen: serde_json::Map<String, Value> = (0..16)
            .map(|i| (format!("P{i}"), json!("l".repeat(255))))
            .collect();
        let mut edge = member_scene();
        edge["elements"][1]["meta"]["description"] = json!("d".repeat(256));
        edge["elements"][1]["meta"]["properties"] = json!({ "name": "P", "properties": sixteen });
        assert!(ifc_write(&json!({ "scene": edge }), true).is_ok());
    }

    #[test]
    fn a_refused_member_label_leaves_an_existing_output_file_untouched() {
        // A real write (not a preview): the refusal comes before the file is opened, so what
        // was already at the output path survives byte for byte.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model.ifc");
        std::fs::write(&path, b"sentinel bytes").unwrap();
        let mut scene = member_scene();
        scene["elements"][1]["meta"]["properties"] =
            json!({"name": "Pset_Mine", "properties": {"A": "v"}});
        let args = json!({ "scene": scene, "output-path": path.to_str().unwrap() });
        let err = ifc_write(&args, false).unwrap_err();
        assert!(
            matches!(&err, AwareError::Validation(m)
                if m.starts_with("ifc write: member `B1` `meta.properties")),
            "{err:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"sentinel bytes");
    }

    /// The member-label cases every sink is tested against: the CAD-host sinks' C# mirror
    /// (`cli-shared/AwareMemberLabels.cs`) runs this same file, so a rule changed here and not
    /// there (or there and not here) turns one side red.
    const MEMBER_LABEL_CASES: &str = include_str!("scene_member_labels.cases.json");

    #[test]
    fn member_labels_are_accepted_and_refused_exactly_as_the_shared_cases_say() {
        let fixture: Value = serde_json::from_str(MEMBER_LABEL_CASES).unwrap();
        assert_eq!(fixture["member"], json!("B1"));
        let cases = fixture["cases"].as_array().unwrap();
        assert!(
            cases.len() >= 40,
            "the shared cases shrank to {}",
            cases.len()
        );
        let (mut accepted, mut refused) = (0, 0);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut scene = member_scene();
            let meta = scene["elements"][1]["meta"].as_object_mut().unwrap();
            for (key, value) in case["meta"].as_object().unwrap() {
                meta.insert(key.clone(), value.clone());
            }
            let result = ifc_write(&json!({ "scene": scene.clone() }), true);
            match case["refusal"].as_str() {
                Some(expected) => {
                    refused += 1;
                    let err = result.expect_err(&format!("`{name}` must be refused"));
                    assert!(
                        matches!(&err, AwareError::Validation(m) if *m == format!("ifc write: {expected}")),
                        "`{name}`: {err:?}"
                    );
                }
                None => {
                    accepted += 1;
                    assert!(result.is_ok(), "`{name}` must be accepted: {result:?}");
                    let built = build_ifc(&scene);
                    let row = receipt_for(&built, "B1");
                    let labels = &case["labels"];
                    let beam = line_with(&built.doc, &["=IFCBEAM(", "'B1'"]);
                    match labels["description"].as_str() {
                        Some(text) => {
                            assert_eq!(row.get("description"), Some(&json!(true)), "`{name}`");
                            assert!(
                                beam.contains(&format!(",'B1',{},'W16X26',#", s_lit(text))),
                                "`{name}`: {beam}"
                            );
                        }
                        None => {
                            assert!(!row.contains_key("description"), "`{name}`");
                            assert!(beam.contains(",'B1',$,'W16X26',#"), "`{name}`: {beam}");
                        }
                    }
                    match labels["propertySet"].as_str() {
                        Some(set) => {
                            assert_eq!(row.get("propertySet"), Some(&json!(set)), "`{name}`");
                            // The properties are written in the order the shared cases list them.
                            let written: Vec<(String, String)> = built
                                .doc
                                .lines()
                                .filter(|l| l.contains("=IFCPROPERTYSINGLEVALUE("))
                                .map(|l| {
                                    let key = l.split("IFCPROPERTYSINGLEVALUE('").nth(1).unwrap();
                                    let key = key.split('\'').next().unwrap().to_string();
                                    let value = l.split("IFCLABEL(").nth(1).unwrap();
                                    (key, value.trim_end_matches("),$);").to_string())
                                })
                                .collect();
                            let expected: Vec<(String, String)> = labels["properties"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|pair| {
                                    (
                                        pair[0].as_str().unwrap().to_string(),
                                        s_lit(pair[1].as_str().unwrap()),
                                    )
                                })
                                .collect();
                            assert_eq!(written, expected, "`{name}`");
                        }
                        None => {
                            assert!(!row.contains_key("propertySet"), "`{name}`");
                            assert_eq!(built.doc.matches("IFCPROPERTYSET(").count(), 0, "`{name}`");
                        }
                    }
                }
            }
        }
        assert!(
            accepted >= 5 && refused >= 30,
            "{accepted} accepted, {refused} refused"
        );
    }
}

#[cfg(test)]
#[path = "ifc_extrusion_tests.rs"]
mod extrusion_tests;

#[cfg(test)]
#[path = "ifc_groove_tests.rs"]
mod groove_tests;
