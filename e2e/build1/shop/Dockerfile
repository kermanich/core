FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
COPY . /src
WORKDIR /src
RUN cargo build --release --locked
FROM scratch
COPY --from=build /src/target/release/shop /shop
USER 10001:10001
ENTRYPOINT ["/shop"]
