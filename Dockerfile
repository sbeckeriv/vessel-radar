# radar-server for Unraid (or any Docker host).
#   docker build -t vessel-radar .
#   docker run -p 8080:8080 -p 8081:8081 -e HOME_LAT=48.275 -e HOME_LON=-122.805 \
#     -e AIS_API_KEY=... -e TZ=America/Los_Angeles vessel-radar

FROM rust:1-bookworm AS build
WORKDIR /src
# Manifests first so dependency builds cache across source edits.
COPY Cargo.toml Cargo.lock ./
COPY radar-core/Cargo.toml radar-core/
COPY radar-sim/Cargo.toml radar-sim/
COPY radar-server/Cargo.toml radar-server/
RUN mkdir -p radar-core/src radar-sim/src radar-server/src \
 && echo "fn main() {}" > radar-sim/src/main.rs \
 && echo "fn main() {}" > radar-server/src/main.rs \
 && touch radar-core/src/lib.rs radar-server/src/lib.rs \
 && cargo fetch --locked
COPY radar-core radar-core
COPY radar-server radar-server
COPY capture.jsonl ./
RUN touch radar-core/src/lib.rs radar-server/src/lib.rs radar-server/src/main.rs \
 && cargo build --release --locked -p radar-server

# Distroless: glibc + libgcc (what the Rust binary links), CA certs and
# time zones (the Kindle's refresh clock honors TZ), and nothing else — no
# shell or package manager. Same Debian 12 base as the build stage, so the
# glibc versions match. ~25 MB instead of ~80 MB for debian-slim.
FROM gcr.io/distroless/cc-debian12
COPY --from=build /src/target/release/radar-server /usr/local/bin/radar-server
# Demo feed: REPLAY_FILE=/usr/share/vessel-radar/capture.jsonl
COPY --from=build /src/capture.jsonl /usr/share/vessel-radar/capture.jsonl
ENV RADAR_CONFIG=/config/cfg.toml \
    HTTP_PORT=8080 \
    RELAY_PORT=8081 \
    TZ=America/Los_Angeles
VOLUME /config
EXPOSE 8080 8081
# Unraid's nobody:users.
USER 99:100
ENTRYPOINT ["/usr/local/bin/radar-server"]
