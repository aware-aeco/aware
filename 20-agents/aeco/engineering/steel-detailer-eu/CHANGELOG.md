# Changelog

## 0.4.1

- S355 to EN 10025-2 (plates and sections): tensile strength fu is 490 N/mm² for t ≤ 40 mm, not 510 (aware#951). EN 1993-1-1:2005/AC:2009 corrected Table 3.1. Changes `material.s355.fu.40`, `weld.fillet.fu.s355` and the text of `weld.fillet.bw.s355`. The indicative S355 fillet weld strength drops from 262 to 251 N/mm²: recheck welds in that steel sized with the old value. S355H hollow sections keep 510.
- The `material.*.fy.40` rows (16 < t ≤ 40 mm) say that they give the product-standard value and what Table 3.1 gives instead. The values are the same as before.
- `steel-grades` shows both fy tables and corrects three more fu cells: S355 40–80 mm is 470 (was 490), S235 40–80 mm is 360 (was 340), and S460 N/M is 540 up to 40 mm (was 550). Above 40 mm, S420 and S460 are split by N and M grade.
