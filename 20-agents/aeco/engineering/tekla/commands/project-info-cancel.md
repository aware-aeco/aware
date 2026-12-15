# project-info-cancel

Pass `operationId` while the same model is open. Use `version` or `pid` if needed to select the host.

Cancelling an `unknown` or `admitted` ID records a terminal tombstone with `outcome: rejected` and `cancelled: true`. The ID can never start a write in that model. Cancellation of an admitted operation lists its requested values as rejected.

An operation whose bridge is still running returns `in-progress` and can be polled with `project-info-receipt`. If its recorded process ID and start time identify a bridge that has stopped, cancellation records a terminal `interrupted` outcome with per-value status `unknown`. Read the model back before using a new ID for any remaining changes. Cancelling a terminal operation returns the recorded receipt unchanged.
