---
name: steel-detailer-eu-steel-grades
description: Use for European steel material-grade questions — EN 10025-2 grades (S235/S275/S355/S420/S460), the designation meaning, design values fy and fu by thickness from EN 1993-1-1 Table 3.1, the toughness subgrades (JR/J0/J2/K2), hollow-section grades, and bolt property classes. EN 1993-1-1 Table 3.1 + EN 10025.
---

# Steel grades (Eurocode 3 — EN design values)

**Designation:** `S` + number = nominal yield strength **fy** (N/mm²) for the *thinnest*
thickness range (S = structural). Common grades per EN 10025-2: S235, S275, S355, S420, S460.

## Design values fy and fu — EN 1993-1-1:2005 Table 3.1

**fy has two sources, and they differ between 16 and 40 mm.** Table 3.1 keeps one fy up to
40 mm; the product standards step it down at 16 mm. Say which one you are giving. The
National Annex may settle the choice (the UK NA allows the product-standard values).

fy in EN 1993-1-1 Table 3.1:

| Grade | fy (t ≤ 40) | fy (40–80) |
|---|---|---|
| **S235** | 235 | 215 |
| **S275** | 275 | 255 |
| **S355** | 355 | 335 |
| **S420** (N/NL, M/ML) | 420 | 390 |
| **S460** (N/NL, M/ML) | 460 | 430 |

Minimum fy in the product standards (S235–S355: EN 10025-2; S420 and S460: EN 10025-4,
M/ML). Up to 40 mm the `material.*.fy.*` lookup rows return these lower values:

| Grade | fy (t ≤ 16) | fy (16–40) | fy (40–63) | fy (63–80) |
|---|---|---|---|---|
| **S235** | 235 | 225 | 215 | 215 |
| **S275** | 275 | 265 | 255 | 245 |
| **S355** | 355 | 345 | 335 | 325 |
| **S420** | 420 | 400 | 390 | 380 |
| **S460** | 460 | 440 | 430 | 410 |

fu in EN 1993-1-1 Table 3.1, as corrected by EN 1993-1-1:2005/AC:2009:

| Grade | fu (t ≤ 40) | fu (40–80) |
|---|---|---|
| **S235** | 360 | 360 |
| **S275** | 430 | 410 |
| **S355** | 490 | 470 |
| **S420** (N/NL, M/ML) | 520 | 520 (N/NL), 500 (M/ML) |
| **S460** (N/NL, M/ML) | 540 | 540 (N/NL), 530 (M/ML) |

*All values in N/mm².*

**S355 fu is 490, not 510, for EN 10025-2 plates and sections.** The 2005 text printed 510;
AC:2009 replaced it with 490. Older tables and software may still show 510, which makes a
fillet weld look about 4 % stronger than it is. Table 3.1 still gives 510 for **S355H hollow
sections** (EN 10210-1 and EN 10219-1), so check the product before correcting someone.

**Note — fu and weld design:** The fu values above (from EN 1993-1-1 Table 3.1) are the
design nominal values used in EN 1993-1-8 weld calculations (Table 4.1 βw correlation).
EN 10025-2 gives **minimum** specified tensile strength (e.g. S275 min fu = 410 N/mm²
for all thicknesses), which is lower than the Table 3.1 nominal. Weld design uses the
Table 3.1 value (430 for S275 t ≤ 40 mm); member fracture checks also use these values.

## Toughness subgrades — Charpy impact energy (EN 10025-2)

| Subgrade | Energy | Test temperature |
|---|---|---|
| **JR** | 27 J | +20 °C |
| **J0** | 27 J | 0 °C |
| **J2** | 27 J | −20 °C |
| **K2** | 40 J | −20 °C |

Subgrade selection is governed by minimum service temperature and reference temperature
as per EN 1993-1-10 (not covered by this agent — see EN 1993-1-10 directly).

## Hollow sections

- **EN 10210** (hot-finished): grades S275J2H, S355J2H, S355K2H (H = hollow section)
- **EN 10219** (cold-formed): e.g. S275J2H, S355J0H

## Bolt property classes and standards

| Class | fub (N/mm²) | Standard |
|---|---|---|
| 4.6 | 400 | Non-preloaded assemblies (BS EN 15048) |
| 8.8 | 800 | Non-preloaded or preloaded (BS EN 15048 / BS EN 14399) |
| 10.9 | 1000 | Preloaded assemblies (BS EN 14399) |

fu for bolt = fub for shear/bearing checks.

## Source

- **EN 1993-1-1:2005 Table 3.1 with AC:2009** (fy / fu design values), via the
  **eurocodeapplied.com** material properties page (free). The S355 change from 510 to 490
  is in **ČSN EN 1993-1-1 Oprava 1**, the Czech edition of AC:2009 (free,
  technickenormy.cz/publicdoc/85905.pdf).
- **EN 10025-2 / EN 10025-4** (minimum yield and tensile strength — distinct from Table 3.1
  nominal); CEN-paywalled, cited by reference. fy by thickness via **steelconstruction.info**
  "Steel material properties" (S275, S355) and **ArcelorMittal** catalogues A30 (S235) and
  H40 (S420M, S460M).
- Subgrades: **steelconstruction.info** "Steel material properties" (free, cite ?oldid).
- Hollow sections: **EN 10210 / EN 10219** cited by reference; grade designations via
  steelconstruction.info.
