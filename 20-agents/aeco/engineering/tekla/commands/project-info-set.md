# project-info-set

Send the `modelIdentity` returned by `project-info-get`, a caller-generated `operationId`, and an `expected` map keyed by project property name. Use the value you read or `{"absent":true}` for an unset value. A mismatch prevents all writes. The result's `differences` map contains the current value for each differing name. Read `result.outcome` for the write verdict. A structured rejection still returns a successful CLI envelope. When `identityMatches` is false, `modelIdentity` gives the current identity.

Supply any combination of `fields` (partial built-in string field map), `userProperties` (rows with `name`, `type` of `string`, `int` or `double`, and `value`), and `dynamicStrings` (rows with `name` and a string `value`). The `guid` field is read-only. Property names share one case-insensitive reservation across the three request collections.

After modifying, the bridge reads back every requested value. The `values` array reports `written`, `cut` with `storedLength` in UTF-16 code units, `folded` for a Windows ANSI best-fit conversion, or `rejected` with the available reason. When read-back succeeds, each row includes `storedValue`, using `{"absent":true}` for an unset value. Tekla may keep cut or folded values in the model. The Tekla dialog documents 78 characters for Description. Verify the actual Description, text UDA and UDA name limits against the target installation using read-back.

An empty dynamic string reads as absent. For that property, both `{"absent":true}` and the older `""` expectation match absence. Writing `""` clears the value. Empty fields and text UDAs remain distinct from absence.
