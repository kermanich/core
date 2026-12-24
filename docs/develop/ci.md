# Plans in CI

A job in GitHub Actions or GitLab CI can check the files of a change and show what it would do. It keeps no key for that, and it can never apply anything.

> **(planned)** The commands are there. They were tested against a stand-in for GitHub and GitLab, and not with the real ones.

You do not need CI to deploy. The installation reads Git by itself and applies what is merged. If it is connected to GitHub with its App, it also writes the plan on every pull request, and you can stop reading here. Take a job if you use GitLab, if the installation must not reach GitHub, or if you want the check without any server.

## Let a repository in

An owner of the installation says which jobs may come:

```sh skip="needs a repository at GitHub"
kermanich ci allow shop --github acme/shop --event pull_request --branch main --namespace /shop
```

It prints the file for the repository. Every condition has to be met, and at least one of `--event`, `--branch` and `--environment` is needed. `--branch` is the one that the pull request wants to go into. There is no `*`.

For GitLab:

```sh skip="needs a project at GitLab"
kermanich ci allow shop --gitlab https://gitlab.com --project acme/shop --event merge_request_event --namespace /shop
```

The repository is kept by its number, because a name can be given up and taken by somebody else. kermanich asks the forge for it. If the repository is private, find the number yourself and add `--number`.

```sh skip="needs a repository at GitHub"
kermanich ci list
kermanich ci forget shop
```

`forget` ends it at once, also for jobs that run now.

## What such a job can do

It sends files and gets their plan, for 15 minutes, in the namespaces of the rule. It sees no list of objects, no logs and no values of secrets, and it cannot apply, answer or approve. In the audit log it is called `shop (ci)`.

The names in a plan are what the job may see. **Whoever can push a branch to the repository can ask for a plan** of files that they write, and so find out what is in the namespaces of the rule. Give a rule the namespaces of the repository and no more.

## How it signs in

GitHub or GitLab gives the job a token that says which repository, branch and event it runs for. The job makes a key, and shows the token with the key to a core. The core checks who signed the token, that it was made for this installation, how old it is, and that nobody has used it before. From then on only the key counts.

- **GitHub:** the token is made for the key of this one job. Whoever steals it cannot use it.
- **GitLab:** the token cannot name the key. The first job that shows it gets in, and nobody after it.

The job has to reach a core on port 14610. If your cores are not on the internet, take a runner in your own network.

## Pull requests from forks

They are checked and never planned. GitHub gives them no token, and the installation refuses another repository even if somebody has one. If you trust the change, push its commit to a branch of your repository.

Never run a plan from `pull_request_target`, `workflow_run` or `issue_comment`. Such jobs have rights and may have the files of a stranger. The action stops there, and the installation refuses them too.

In a private repository, leave "Send write tokens to workflows from pull requests" switched off, in the settings under Actions. With it, a fork gets the same token as you, and kermanich cannot see the difference.

## Who can read the plan

Whoever may read the repository. In a public one the plan shows kinds and numbers, and no names. In the action, `names: always` shows them there too.

## A plan that has to pass

- **GitHub:** in the rules of the branch, require the job by its name.
- **GitLab:** in the settings for merge requests, choose "Pipelines must succeed".

The job fails if a target cannot be planned. With `strict: true` the action also fails if something would be lost or a person has to approve a step.

## A key instead

For another CI system, make a key and give it the role `planner`:

```sh skip="shown as an example"
kermanich key add jenkins <key>
kermanich role grant jenkins planner --namespace /shop
```

This key is a secret that you keep, and it works until you remove it. The first role that you give ends the rule that every member of the group `kermanich` may do everything, and it stops names and cloud accounts of namespaces without a share: [Before the first role](../operate/people.md#before-the-first-role).

## Tests in an environment of their own

In an installation for tests, a job can take an environment from a pool, test in it and give it back:

```sh skip="needs a repository at GitHub"
kermanich ci allow shop-tests --github acme/shop --event pull_request --branch main --namespace /test --role tester
```

It prints the job. The command in it that matters:

```sh skip="needs a pool and a program to test"
kermanich env run shop --patch Service/web:image=ghcr.io/acme/web@sha256:… --connect Service/web -- npm test
```

- The tests find the environment in `KERMANICH_ENV` and the address of the service in `KERMANICH_SERVICE_WEB`.
- The exit code is that of the tests. The environment goes back whatever happens, also when the job is cancelled. If the runner is lost, that takes 10 minutes.
- In its environment the job may do everything, also run commands and read secrets. Outside it only sees what is in the namespaces of the rule. **So what you capture for a pool belongs to a test, and never comes from production.**
- Each job has a name of its own in the audit log, such as `shop-tests 1a2b… (ci)`, and cannot touch the environment of another job.
- Its key lives as long as it has an environment, and 15 minutes longer. After 24 hours it ends in any case.

## From dev to production

Describe the program once as a package, and list its targets in groups in a `TargetSet`: first dev, then production. A `Promotion` takes each new commit of the package from group to group, as long as it stays healthy. The installation does that itself, without a job of CI.

## Results for other programs

```sh skip="needs a running installation"
kermanich plan targets/dev targets/production --format junit --output plan.xml
```

| `--format` | For |
|---|---|
| `text` | people |
| `json` | programs |
| `markdown` | a comment. `--counts` leaves out all names |
| `junit` | reports of tests: one case for each target |

Exit code: 0 nothing changes, 2 changes, 3 a person has to approve something, 1 there is no plan. With several folders the worst one counts.
