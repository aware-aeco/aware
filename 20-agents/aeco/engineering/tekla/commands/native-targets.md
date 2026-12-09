# native-targets

Read-only. Asks the open Tekla model whether parts with the given GUIDs still exist. FloLess
uses it before telling a person that a removed user-attribute value stays on a part: if the
part is gone, nothing stays on it.

```powershell
'{"modelPath":"C:/TeklaStructuresModels/FloLess EU","guids":["8f3c2a10-0b6e-4c55-9a53-5d2f0b1c7e01"]}' |
  aware-tekla native-targets --json-stdin
```

Nothing is selected for the user, modified, inserted, committed or saved. The embedded script
calls `Model.GetIdentifierByGUID`, `Model.SelectModelObject` and `GetInfo()` for the model path.

## Input

| Field | Type | Description |
|---|---|---|
| `modelPath` | string | The model path the caller expects to be open. Required. |
| `guids` | string[] | Part GUIDs, at most 500. Duplicates are ignored. |
| `version`, `pid` | | As for `exec`. |

## Output (`result`)

```json
{
  "model_path": "C:/TeklaStructuresModels/FloLess EU",
  "count": 2,
  "results": [
    { "guid": "8f3c2a10-0b6e-4c55-9a53-5d2f0b1c7e01", "state": "present" },
    { "guid": "00000000-0000-0000-0000-000000000000", "state": "unknown" }
  ]
}
```

`state` is `present`, `absent` or `unknown`. `absent` needs both lookups to find nothing. A
malformed or empty GUID, a failed read, or two lookups that disagree is `unknown`: the caller
must treat it as "cannot tell", never as gone.

## Failures (`ok: false`)

- No model is open.
- A different model is open than `modelPath` names, so no part was looked up.
- The open model changed while the parts were being read; the answer is discarded.
- More than 500 GUIDs.
