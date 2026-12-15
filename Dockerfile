FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --home-dir /data bridge
COPY --from=build /src/target/release/protondrive-bridge /usr/local/bin/
# La CLI Proton Drive n'est pas redistribuée : elle est montée depuis l'hôte
# (voir compose.yaml).
USER bridge
ENV HOME=/data
EXPOSE 8787
CMD ["protondrive-bridge"]
