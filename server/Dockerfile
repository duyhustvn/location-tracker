# Stage 1: Build release binary (Rust 2024 edition + librdkafka via cmake)
FROM rust:1-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    cmake \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /usr/src/app

# Cache dependencies first
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs \
    && cargo build --release \
    && rm -rf src

# Copy actual source and static web UI
COPY src ./src
COPY static ./static
COPY migrations ./migrations

# Touch main.rs so cargo rebuilds the app crate using cached deps
RUN touch src/main.rs && cargo build --release

# Stage 2: Minimal runtime image
FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=builder /usr/src/app/target/release/location-server /app/location-server
COPY --from=builder /usr/src/app/static /app/static

# CARGO_MANIFEST_DIR at build time pointed to /usr/src/app, so also symlink /usr/src/app/static -> /app/static
RUN mkdir -p /usr/src/app && ln -s /app/static /usr/src/app/static

EXPOSE 8443

ENV BIND_ADDR=0.0.0.0:8443
ENV TLS_CERT_PATH=/app/certs/server.pem
ENV TLS_KEY_PATH=/app/certs/server.key

ENTRYPOINT ["/app/location-server"]
