# Telemetry

Where numbers, logs and traces go. One for the whole installation. Without it nothing is sent anywhere.

## Example

```yaml
kind: Telemetry
name: all
spec:
  alerts:
    to:
      - name: chat
        webhook: {address: Secret/chat-address, format: slack}
      - name: duty
        mail: {server: "smtp.example.com:587", from: kermanich@example.com, to: [duty@example.com], login: Secret/mail}
    quiet: {from: "22:00", until: "07:00", zone: Europe/Berlin}
    alive: {address: Secret/alive-address}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `traces` | fields below |  | in place | Spans of the requests that go through the built-in proxy. Off until `alsoSend` names a place for them. |
| `traces.sample` | text | `100%` | in place | Share of the requests, such as 10% or 0.1%. It is decided from the trace ID, so all machines keep the same traces. Between programs, a caller that has decided already is followed. |
| `alsoSend` | list: fields below |  | in place | Places that take OTLP, for now one. |
| `alsoSend[].to` | text | **required** | in place | Such as http://10.0.0.5:4317, or https. |
| `alsoSend[].protocol` | `grpc`, `http` | `grpc` | in place | How OTLP is spoken there. Mostly port 4317 is grpc and 4318 http. |
| `alsoSend[].signals` | list: `traces` |  | in place | For now only traces. |
| `alerts` | fields below |  | in place | Who is told when something needs a person. The built-in alerts are always on: `kermanich alert` lists them, also without this. |
| `alerts.to` | list: fields below |  | in place | Everybody here gets every message. |
| `alerts.to[].name` | text | **required** | in place | For `kermanich alert` and for you. |
| `alerts.to[].webhook` | fields below |  | in place | A POST to an address. Each one has this or `mail`. |
| `alerts.to[].webhook.address` | `Secret/name` | **required** | in place | The key `url` in it. Whoever knows such an address can write there, so it is a secret. It has to list this object in its `access`. |
| `alerts.to[].webhook.format` | `json`, `slack` | `json` | in place | `slack` also fits Mattermost, Google Chat, and Discord with `/slack` at the end. |
| `alerts.to[].mail` | fields below |  | in place | A mail for each message. |
| `alerts.to[].mail.server` | text | **required** | in place | Such as smtp.example.com:587. Port 465 begins with TLS, every other one has to offer STARTTLS. |
| `alerts.to[].mail.from` | text | **required** | in place | Address of the sender. Your server has to allow it. |
| `alerts.to[].mail.to` | list: text | **required** | in place | Everybody who gets it. |
| `alerts.to[].mail.login` | `Secret/name` |  | in place | The keys `username` and `password` in it. |
| `alerts.repeat` | time, such as `30s` | `24h` | in place | How often a message comes again for something that goes on. |
| `alerts.quiet` | fields below |  | in place | Every day in this time only urgent alerts are sent. The others wait for its end. |
| `alerts.quiet.from` | text | **required** | in place | Such as 22:00. |
| `alerts.quiet.until` | text | **required** | in place | Such as 07:00. |
| `alerts.quiet.zone` | text | `UTC` | in place | Such as Europe/Berlin. |
| `alerts.off` | list: `machine`, `ready`, `full`, `renewal`, `certificate`, `backup`, `question`, `address`, `hardware`, `updates`, `power` |  | in place | Built-in alerts that nobody wants to hear of. |
| `alerts.alive` | fields below |  | in place | An address outside that is called again and again, and that tells you when the calls stop. Nothing in here can say that the core itself is down. |
| `alerts.alive.address` | `Secret/name` | **required** | in place | The key `url` in it. |
| `alerts.alive.every` | time, such as `30s` | `1m` | in place | 30s to 1h. |

## Planned

These names are kept for later. A file that uses one is refused: `traces.keep`, `alsoSend[].auth`, `class`, `logs`, `metrics`, `limits`, `redact`.

On the command line: `kermanich explain Telemetry`. Version of this kind: 1.1.0.
