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
