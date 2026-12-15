# project-info-receipt

Pass the `operationId` used for `project-info-set` while the same model is open. Use `version` or `pid` if needed to select the host. Poll this read command after a caller timeout.

- `unknown` means the journal has no record of the ID for the active model.
- `admitted` means the bridge reserved the ID and the write has yet to start. It can still be cancelled.
- `in-progress` means the bridge started processing the write. Poll for the terminal result.
- `terminal` contains an `outcome` and per-value `values`. `applied` means every requested value was written as supplied. `partial` means at least one value was written and the result includes a cut, fold, or rejection. `rejected` means the operation was refused or no value was confirmed written. Cancelled operations have `cancelled: true`. `interrupted` means the executing bridge stopped before publishing a receipt. Each requested value has status `unknown`.

The journal lives under the bridge user's local application data and is scoped to the model folder and project GUID. A duplicate operation ID returns its recorded state without re-executing the write. Receipt lookup, cancellation, and duplicate admission check the recorded process ID and start time to recover a stopped writer. After an `interrupted` outcome, read the model to see which values were written and use a new operation ID for any remaining changes.
