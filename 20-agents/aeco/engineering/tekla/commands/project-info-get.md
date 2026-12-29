# project-info-get

Read `result.modelIdentity` for the open model. It contains the absolute model folder `path` and the native project `guid`. Pass both back unchanged on a guarded write.

`result.fields` includes `name`, `projectNumber`, `builder`, `object`, `designer`, `location`, `address`, `postalBox`, `town`, `region`, `postalCode`, `country`, `startDate`, `endDate`, `info1`, `info2`, `description`, and `guid`.

`result.userProperties` lists the native string, int and double UDAs as rows with `name`, `type`, and `value`. Supply `userPropertyNames` to include entries for explicitly requested but unset UDAs. These have `type: null` and `value: {"absent":true}`.

Supply `dynamicStringNames` to read named dynamic strings. Each `result.dynamicStrings` row has `name`, `bytes` (UTF-8 length), and `value`. An unset string has `bytes: null` and `value: {"absent":true}`. Tekla exposes dynamic strings by name.

Tekla can return empty text for an unset dynamic string. Both read as absent. Spaces count as text.
