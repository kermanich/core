# Coming from Compose

What stands in your `docker-compose.yml`, and where it goes. Nothing converts it for you, but a small file takes some minutes.

## An example

```yaml part
services:
  web:
    image: ghcr.io/acme/shop:1.4
    ports: ["80:8080"]
    environment: {LOG_LEVEL: info}
    env_file: [.env]          # with DB_PASSWORD
    volumes: ["uploads:/data"]
    depends_on: [db]
    restart: always
  db:
    image: postgres:18
    volumes: ["db:/var/lib/postgresql"]
volumes: {uploads: {}, db: {}}
```

becomes

```yaml
kind: Service
name: web
spec:
  oneVersionOnly: true
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: ghcr.io/acme/shop@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        env: {LOG_LEVEL: info}
        ports: {http: 8080}
        resources: {cpu: 200m, memory: 256Mi}
        checks:
          ready: {http: /}
  uses:
    - {ref: Postgres/db, as: DB}
    - {ref: Volume/uploads, at: /data}
---
kind: Route
name: web
spec:
  hosts: [shop.example.com]
  to: Service/web
---
kind: Postgres
name: db
spec: {class: dev}
---
kind: Volume
name: uploads
spec: {size: 10Gi}
```

## Word by word

| Compose | Here |
|---|---|
| `image: name:tag` | `image: name@sha256:…`. A tag can change, so it is refused |
| `build:` | Build it in your CI and push it. kermanich builds nothing |
| `ports: "80:8080"` | `ports` in the container and in the Service. From outside: a [Route](../reference/kinds/Route.md) |
| `environment:` | `env` |
| `env_file: .env` | A [Config](../reference/kinds/Config.md) for settings, a [Secret](../reference/kinds/Secret.md) for passwords |
| `volumes: name:/path` | A [Volume](../reference/kinds/Volume.md), and `uses` with `at` |
| `volumes: ./file:/path` | `files` in the container, or a `Config` |
| `depends_on:` | `uses`. A program starts when what it uses is ready |
| `restart: always` | Nothing. A Service always runs |
| `healthcheck:` | `checks` |
| `deploy.replicas` | `copies` |
| `deploy.resources.limits` | `resources` |
| the name of another service, such as `http://db` | The same name works for whatever stands in `uses`. Without `uses` the way is closed |
| `networks:` | Nothing for most. `uses` opens ways, and a [NetworkPolicy](../reference/kinds/NetworkPolicy.md) opens more |
| `user: root` | Refused. Set `user` to a number, or `relax` with a reason |
| `privileged:`, the socket of Docker | Not possible |

## Then

Check the file before anything runs: `kermanich check <folder>`. It names every line that is wrong and what was probably meant. [Write and check files on your computer](check.md)
