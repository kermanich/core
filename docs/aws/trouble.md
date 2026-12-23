# When something is wrong in AWS

> **This has only met a simulated AWS**, and nothing of this page was carried out in a real account. Take an empty account for it, and look at what it costs each day.

| You see | Do this |
|---|---|
| `AccessDenied` or `UnauthorizedOperation`, in `kermanich status aws` or at an object in `kermanich status` | `kermanich doctor aws` names it. Run `cloud connect` again with `--from` and that folder, and apply the new file |
| `the members have different roles in AWS` | One machine was made in another way. Give all of them the same instance profile |
| `… no part for AWS` | The programs were built without it. [Upgrade](../operate/upgrade.md) with a complete release |
| A member was not told about the account | Correct what the message says, and run the same command again. Doing it twice does no harm |
| CloudFormation says `ROLLBACK_COMPLETE` | Nothing was made. `aws cloudformation describe-stack-events` says why. Delete the stack and apply the file again |
| CloudFormation says `ROLLBACK_FAILED` | Something is left and may cost money. The same command names it |

What an object lacks: `kermanich why <object>`. Every fault by its name: [Faults](../reference/faults.md). A type that does not work: [Types of AWS](../reference/aws-types.md).
