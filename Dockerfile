FROM rust:1-slim-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY public/conversion/Recto-Validate-IDML.jsx ./public/conversion/
RUN cargo build --locked --release -p recto-cli

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/recto /usr/local/bin/recto
WORKDIR /workspace
ENTRYPOINT ["recto"]
CMD ["--help"]
