//! Geometry refusals carry their receipt code from the point of detection.
//! Keep their names in the scene guide so a caller can explain them before export.

use super::{END_NOT_CUT, NOT_POSSIBLE};

#[derive(Debug, Clone)]
pub(super) struct Omission {
    code: &'static str,
    pub message: String,
}

impl Omission {
    pub(super) fn code(&self) -> &'static str {
        self.code
    }
}

// The only constructors. A new reason needs a matching entry in the guide.
macro_rules! reasons {
    ($($name:ident => $code:ident, $heading:literal;)+) => {
        impl Omission {
            $(pub(super) fn $name(message: impl Into<String>) -> Self {
                Self { code: $code, message: message.into() }
            })+
        }

        #[test]
        fn every_bevel_omission_is_in_the_scene_guide() {
            let guide = include_str!("../../../../20-agents/_core/viewer-3d/skills/scene-schema.md");
            let reasons = [
                $(($code, $heading),)+
                (NOT_POSSIBLE, "Tekla cutter"),
                (NOT_POSSIBLE, "Tekla profile"),
            ];
            for (code, heading) in reasons {
                let row = format!("| `{code}` | {heading} |");
                assert!(guide.lines().any(|line| line.starts_with(&row)), "missing {row}");
            }
        }
    };
}

reasons! {
    used_edge => NOT_POSSIBLE, "Edge used up";
    across_plate => NOT_POSSIBLE, "Another edge across the plate";
    hole => NOT_POSSIBLE, "Hole or bore";
    no_section => NOT_POSSIBLE, "Missing section";
    shape => NOT_POSSIBLE, "Unsupported section";
    sizes => NOT_POSSIBLE, "Section dimensions";
    missing_part => NOT_POSSIBLE, "Missing part";
    no_surface => NOT_POSSIBLE, "Slope misses the surface";
    breakthrough => NOT_POSSIBLE, "Slope breaks through";
    no_steel => NOT_POSSIBLE, "Ends meet";
    plate_mesh => NOT_POSSIBLE, "Plate faces";
    tool_mesh => NOT_POSSIBLE, "Cut faces";
    member_mesh => NOT_POSSIBLE, "Member faces";
    removed_end => END_NOT_CUT, "End removed";
    no_end => END_NOT_CUT, "No matching plane";
    incomplete => END_NOT_CUT, "Incomplete cut";
    removed_bevel => END_NOT_CUT, "Bevel removed";
}
