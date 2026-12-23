# Something is not ready

An object has not been as you described it for 15 minutes.

| Name | Urgent | Told after |
|---|---|---|
| `ready:<namespace>/<object>` | yes | 15 minutes, 1 hour for something in a cloud |

## What it means

For a `Service` that means: fewer copies work than you asked for. The old version may still serve everybody.

One reason gives one alert. If a machine is lost, or if a part of the object is the reason, only that one is told.

## What to do

`kermanich why <object> -n <namespace>` says what is in the way and what to do. The word in brackets in the alert is the reason in short. What is often behind it:

| What you see | What to do |
|---|---|
| The program ends again and again | `kermanich logs <object> -n <namespace>`. Go back to the version before in your files, if a change was the reason |
| No room on any machine | Ask for less in `resources`, or add a machine |
| The image cannot be fetched | Look at its name, and at the login for the registry |
| The check does not succeed | Ask the program yourself: `kermanich exec <object> -n <namespace> -- <command>` |
| It waits for another object | Look at that one with `why` |

## When it is over

When it was ready for 5 minutes, or when it was deleted.
