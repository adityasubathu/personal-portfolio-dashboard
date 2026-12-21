FROM rust:1.100.1-slim-bookworm AS chef
RUN cargo install cargo-chef --version 0.1.78 --locked
WORKDIR /build

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
ARG CARGO_PROFILE=release
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --profile ${CARGO_PROFILE} --recipe-path recipe.json
COPY . .
RUN cargo build --profile ${CARGO_PROFILE} --bin backend \
    && cp target/${CARGO_PROFILE}/backend /build/backend-bin

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /build/backend-bin /usr/local/bin/backend
EXPOSE 8000
CMD ["backend"]
