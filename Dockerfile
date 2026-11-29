# tef-server container. Build and run: docker compose up -d --build   (see docs/DOCKER.md)
# Pinned toolchain (same Rust as development) and Debian release; bump both together.
# Fully qualified image names: Podman (Fedora) refuses or asks about short names.
FROM docker.io/library/rust:1.100-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# --locked: exactly the dependency versions in Cargo.lock
RUN cargo build --release --locked -p tef-server \
 && strip target/release/tef-server

FROM docker.io/library/debian:trixie-slim
# unprivileged user with a fixed id (the data folder on the host must be writable by uid 10001)
RUN useradd --system --uid 10001 --user-group --no-create-home --shell /usr/sbin/nologin tef \
 && mkdir -p /data /etc/tef \
 && chown 10001:10001 /data
COPY --from=build /src/target/release/tef-server /usr/local/bin/tef-server
COPY docker/tef.docker.toml /etc/tef/tef.toml
USER 10001:10001
WORKDIR /data
VOLUME /data
# 8080/tcp: login (register/*.php) and the optional bootstrap files; 25857/udp: DirectPlay game traffic
EXPOSE 8080/tcp 25857/udp
STOPSIGNAL SIGTERM
ENTRYPOINT ["tef-server", "--config", "/etc/tef/tef.toml"]
