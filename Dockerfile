# tef-server container. Build: docker compose build   (see docs/DOCKER.md)
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p tef-server

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --home-dir /data tef \
 && mkdir -p /data /etc/tef && chown tef /data
COPY --from=build /src/target/release/tef-server /usr/local/bin/tef-server
COPY docker/tef.docker.toml /etc/tef/tef.toml
USER tef
WORKDIR /data
VOLUME /data
# 8080/tcp: HTTP bootstrap + login (map host port 80 to it); 25857/udp: DirectPlay game traffic
EXPOSE 8080/tcp 25857/udp
ENTRYPOINT ["tef-server", "--config", "/etc/tef/tef.toml"]
