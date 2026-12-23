# Follow a request

See which programs a request went through and where it spent its time. kermanich makes the traces and sends them to a program of yours that takes OpenTelemetry, such as Jaeger or Tempo.

```yaml
kind: Telemetry
name: default
spec:
  traces: {sample: 10%}
  alsoSend: [{to: "http://traces.example.com:4317"}]
```

- The proxy of each machine sends a span for every request to a port of the type `http` or `grpc`, and for each that comes in through a `Route`.
- **Your programs have to pass on one header**, `traceparent`, from the request that they get to those that they make. Otherwise each step stands alone.
- `alsoSend` takes OTLP over gRPC. For the other way add `protocol: http`.
- Without this object nothing is sent.

All fields: [Telemetry](../reference/kinds/Telemetry.md).
