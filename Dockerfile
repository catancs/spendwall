# syntax=docker/dockerfile:1

# ---- ui: build the panel bundle that the daemon embeds ----------------------
FROM node:20-bookworm-slim AS ui
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

# ---- chef: pin toolchain + install cargo-chef -------------------------------
FROM rust:1.92-bookworm AS chef
RUN cargo install cargo-chef --locked
WORKDIR /app

# ---- plan: capture the dependency recipe ------------------------------------
FROM chef AS plan
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# ---- build: cook deps (cached), then build the two binaries -----------------
FROM chef AS build
COPY --from=plan /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
# ui/dist is .dockerignore'd so a stale host build can't leak in.
COPY --from=ui /ui/dist ui/dist
RUN cargo build --release --bin spendwall-daemon --bin spendwall
RUN mkdir -p /data && chown -R 10001:10001 /data

# ---- runtime: distroless glibc, no shell ------------------------------------
FROM gcr.io/distroless/cc-debian12 AS runtime
COPY --from=build /app/target/release/spendwall-daemon /usr/bin/spendwall-daemon
COPY --from=build /app/target/release/spendwall        /usr/bin/spendwall
# Seed /data owned by the non-root UID so a fresh named volume is writable
# (Docker copies the image path's ownership into a new named volume).
COPY --from=build --chown=10001:10001 /data /data
# Non-root. /data is the mounted config-dir volume (db, auth.toml, socket, ...).
USER 10001:10001
VOLUME ["/data"]
EXPOSE 4747 4748
# Healthcheck via the in-image CLI (loopback probe, passes the access guard).
HEALTHCHECK --interval=15s --timeout=5s --start-period=20s --retries=3 \
  CMD ["/usr/bin/spendwall", "doctor", "--dir", "/data", "--health"]
ENTRYPOINT ["/usr/bin/spendwall-daemon", "--config-dir", "/data"]
