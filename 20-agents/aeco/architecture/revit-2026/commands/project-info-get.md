# project-info-get

Read the active Revit document's Project Information through the AwareRevit add-in. Pass `version` or `host_pid` to select an instance when several are open. The bridge opens no transaction.

The result includes `documentTitle` and `documentPath` as returned by Revit. An unsaved document can have an empty path. The `fields` object contains `name`, `number`, `clientName`, `buildingName`, `author`, `organizationName`, `organizationDescription`, `address`, `status`, and `issueDate`.

Each `parameters` entry contains `name`, `storageType`, `value`, and `isShared`. Shared parameters include their `guid`. Values use Revit storage types and internal units. Measurable doubles include the parameter's `unitTypeId` reported by Revit. Element IDs are integer IDs, and parameters without values return `null`.
