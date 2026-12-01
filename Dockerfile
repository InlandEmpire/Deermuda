# deermuda container. Build and run: docker compose up -d --build   (see docs/DOCKER.md)
# Pinned toolchain (same Rust as development) and Debian release; bump both together.
# Fully qualified image names: Podman (Fedora) refuses or asks about short names.
FROM docker.io/library/rust:1.100-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# --locked: exactly the dependency versions in Cargo.lock
RUN cargo build --release --locked -p deermuda \
 && strip target/release/deermuda

FROM docker.io/library/debian:trixie-slim
# unprivileged user with a fixed id (the data folder on the host must be writable by uid 10001)
RUN useradd --system --uid 10001 --user-group --no-create-home --shell /usr/sbin/nologin deermuda \
 && mkdir -p /data /etc/deermuda \
 && chown 10001:10001 /data
COPY --from=build /src/target/release/deermuda /usr/local/bin/deermuda
COPY docker/deermuda.docker.toml /etc/deermuda/deermuda.toml
USER 10001:10001
WORKDIR /data
VOLUME /data
# 8080/tcp: login (register/*.php) and optional static files; 25857/udp: DirectPlay game traffic
EXPOSE 8080/tcp 25857/udp
STOPSIGNAL SIGTERM
ENTRYPOINT ["deermuda", "--config", "/etc/deermuda/deermuda.toml"]
