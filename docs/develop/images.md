# Private images

An image that not everybody may load needs a login. It goes to the machine that loads the image, and never into the program.

> Nobody has carried out this page yet: it needs a registry of yours.

## 1. Always with a digest

A tag such as `:latest` can mean another program tomorrow. So kermanich takes only images with their digest, and `plan` refuses the rest. This prints it:

```sh skip="needs Docker and a registry of yours"
docker buildx imagetools inspect ghcr.io/acme/shop:1.4
```

In CI, take the digest from the step that pushes the image, and write it into the file.

## 2. The login

```yaml
kind: Secret
name: images
spec:
  registry: ghcr.io/acme
  source: {import: {keys: [username, password]}}
  access:
    - {to: Service/shop, role: pull}
---
kind: Service
name: shop
spec:
  pod:
    logins: [Secret/images]
    containers:
      main:
        image: ghcr.io/acme/shop@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        resources: {cpu: 100m, memory: 128Mi}
```

- `registry` is the only place that this login is sent to. With a folder behind the name it counts only for images below that.
- `role: pull` lets the machine use it. The program itself cannot read it.
- `pod.logins` says that this program needs it.

Make a login that can only read, not your own password: a token with `read:packages` at GitHub, a deploy token with `read_registry` at GitLab.

```sh skip="needs a login of yours"
kermanich secret set Secret/images --key username --key password
```

Until then the Service waits, and `kermanich why Service/shop` says for what.

## Two hosts

Some registries let another host give out the login. For `registry.gitlab.com` that is `gitlab.com`. Name it, or the login is not sent there:

```yaml part
  registry: registry.gitlab.com/acme
  loginAt: gitlab.com
```

## A new password

Give it again with `secret set`. Copies that run are not touched, because they have their image already.

## If the registry is away

A machine that has the image starts copies without the registry. One that never had it waits. So a machine that comes new needs the registry.
