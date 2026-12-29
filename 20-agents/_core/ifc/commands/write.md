# IFC project information

The optional `scene.meta.project` block writes information onto the existing IFC spatial spine.
Omitting the block preserves the previous IFC bytes. Each nested block and field is optional.

```yaml
meta:
  name: Job 42
  project:
    project:
      name: Job 42
      longName: Main Office
      description: Office refurbishment
      objectType: Office
      phase: Design
      psets:
        - name: Job
          properties:
            - { name: Number, type: integer, value: 42 }
            - { name: Due, type: date, value: "2026-10-12" }
    site:
      name: West Campus
      address:
        addressLines: [10 Main St]
        internalLocation: Reception
        town: Warsaw
        postalCode: "00-001"
        country: Poland
    building:
      name: HQ
      description: Main building
    parties:
      author: Jane Miller
      organisation: Design Co
      actors:
        - { name: Design Co, role: architect }
```

`site` and `building` both accept `name`, `description`, `address`, and `psets`.
Both postal addresses accept `addressLines`, `internalLocation`, `postalBox`, `town`,
`region`, `postalCode`, and `country`. Labels accept up to 255 UTF-8 bytes.
Native descriptions use multiline IFC text. A rejected name falls back to the legacy name.

The three `psets` arrays use the same property shape and types as per-object `propertySets`,
including unit conversion. Spatial sets accept standard names such as `Pset_SiteCommon` and
`Pset_BuildingCommon`. The legacy `scene.meta.project_properties` accepts
`{ name, properties: { key: "value" } }` and emits one set of labels on the project.
If a typed project set has the same name, the legacy set takes precedence and the fit report
reports each skipped typed value. The export identity set name is reserved on the project.

`parties.author` and `parties.organisation` populate the STEP header. Each actor names an
organisation and assigns it to the project as `client`, `architect`, `engineer`, `contractor`,
`fabricator`, or `detailer`. Header dates remain fixed and owner history is omitted.

`projectFit` is returned whenever the block was supplied, including dry runs. Each row has a
relative `path` and status `written`, `converted` (with the unit conversion), or `not-written`
(with a reason). Address lines include their zero-based index in the path. Typed property rows
also include set and property indexes when present. A failed value is omitted from the IFC.
Check the writer's `ifc.write.project-info/1` capability when using an independently installed runtime.

# Bolt holes

Each bolt instance supplies its shank endpoints. Hole effects use those endpoints along the hole axis and extend through the nearest plate, flange or tube wall when the shank is short. Use a through shank to drill both walls. Standalone mesh and fastener targets retain their conservative bounds.

# Member weights

A `member` can supply `quantities.grossWeightKg` and/or `quantities.netWeightKg` as finite, non-negative numbers. The writer copies the supplied weights in kilograms into GrossWeight and NetWeight. It never estimates them from geometry. The receipt names the emitted `quantitySet` (Qto_BeamBaseQuantities, Qto_ColumnBaseQuantities or Qto_MemberBaseQuantities). Omit quantities if unknown.

# Bevelled plate edges, bevelled member ends and groove welds

The scene records, `edgePreparations` on a plate, `endPreparations` on a member and
`weldType: "groove"` on a weld, are described in `viewer-3d`'s `scene-schema.md`. A scene that uses none
of them gives the same IFC bytes as before. Check for `ifc.write.edge-preparation/1`,
`ifc.write.member-end-preparation/1` and `ifc.write.groove-weld/1` before sending them: an older writer
leaves the edge or end square without saying so.

| Scene | IFC4 |
|---|---|
| plate with bevels | the same `IfcPlate`, with its extrusion and round holes |
| member with bevelled ends | the same `IfcBeam`, `IfcColumn` or `IfcMember`, with its extrusion |
| each bevelled side | `IfcVoidingFeature` (`EDGE`) with a closed faceted tool, joined to the plate or member by `IfcRelVoidsElement`; its GlobalId comes from the preparation `id` and the side |
| bevel values | `Pset_AWARE_EdgePreparation`: `preparationId`, `edge` (plate) or `end` and `part` (member), `side`, `form`, `depthMm`, `angleDeg`, `radiusMm`, `rootFaceMm` |
| groove weld | `IfcFastener` (`WELD`) with an `Axis` line and a `Body` solid, joined to both parts by `IfcRelConnectsWithRealizingElements` |
| arrow side / other side | `Type1`, `Surface1` / `Type2`, `Surface2` in `Pset_FastenerWeld`; the weld's local Z points out of the arrow side |
| groove depth | `s` in `Pset_FastenerWeld`, only when every groove of the weld has the same depth |
| every authored value | `Pset_AWARE_Weld`, with the weld's `id` as `weldId` (without `path`, `acrossDir`, `intoDir` and `intermittent`) |

A bevel's or groove weld's `Name` contains its `id`. When that is over the 255 bytes of an `IfcLabel`
the `id` is cut there and gets a code that keeps it distinct; the property set holds it in full, as
`IfcText` when it is over 255 bytes itself.

`Type1` and `Type2` hold the ISO 2553 name in words, such as `single-bevel butt weld`. `contour` is
written in IFC's words: `flush` is `plane`, `convex` is `curved` and `concave` is `hollow`.

Each preparation has one row in `emitted` with `parentId` and its `features` (`side`, `ifcGuid`,
`relationshipGuid`). A bevel that cannot be made is in `unsupported` with code
`edge-preparation-not-possible` and the cause, and its edge or end stays square in the file. The code is
`end-not-cut` when the part does not end at the `plane` of a member's end preparation. All box
`boolean-cut`s of the member are judged together: `plane` must be the end of the member or a face of one of
them, and between them they must remove the whole part up to there. The code is the same when they have
removed the end or the steel that the bevel would be on. A bevel that a box cut removes only a part of is
still written, with a `bevel-partly-cut` warning. The tool of a flange's inner bevel stops at the inner
face, so the web is never cut; the preparation then has a `web-in-the-way` warning. A weld's row has
`fit` (`checked`, `differs` or `not-checked`), and `notCarried` when the solid does not show a value.
The reasons are in `warnings` with a `code`. A malformed record stops the export before a file is
written.
