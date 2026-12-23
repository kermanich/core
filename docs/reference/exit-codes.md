# Exit codes

The number with which a command ends, for scripts and for CI. `0` always means: it was done, and nothing is wrong.

| Code | When |
|---|---|
| 0 | Done. For `plan`: nothing would change |
| 1 | It did not work, or the command was written wrongly. The reason is on standard error |
| 2 | `plan`: there are changes. `cloud left`: something is still there |
| 3 | `plan` and `apply`: something would be lost, and a person has to [sign](../operate/approvals.md) it. `apply` has applied everything else. `uninstall --with-store`: the same, and nothing was removed yet |

- **`exec` and `logs`** end with the code of the program in the copy.
- **`doctor`, `node power` and `storage ceph set`** end with 1 if they find something that does not work.
- **`cloud left`** ends with 0 if nothing is left in the account, with 2 if something is, and with 1 if it could not look.
- **`alert test`** ends with 1 if one of the receivers did not take the message.
- **`check`** ends with 1 if there is a mistake. With `--strict` a warning is enough.
- **`fmt --check`** ends with 1 if a file is not in its canonical form, and **`schema --check`** if the schemas are missing or from another release.

With `--json` the reason is JSON too, with the fields `code`, `text` and `fix`:

```json
{"code": "NotFound", "text": "there is no node m9", "fix": ""}
```

`code` stays the same from release to release as far as possible. `text` and `fix` are for people and may change.
