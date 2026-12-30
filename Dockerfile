# The gateway. See crates/lang-api-gateway/README.md.
# The Rust version is that of rust-toolchain.toml.
FROM rust:1.95-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p lang-api-gateway

# Holds the C library and root certificates, and no shell.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/lang-api-gateway /usr/local/bin/
# Others can reach this address, so the gateway will not start without LANG_API_GATEWAY_KEY.
ENV LANG_API_GATEWAY_ADDRESS=0.0.0.0:4000
EXPOSE 4000
ENTRYPOINT ["lang-api-gateway"]
