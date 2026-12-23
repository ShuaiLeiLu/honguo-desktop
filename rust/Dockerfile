# Rust HTTP/Docker server for Hongguo Drama.
FROM rust:1.85-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p hg-server

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 1000 --create-home --shell /usr/sbin/nologin hongguo \
    && mkdir -p /data /downloads \
    && chown hongguo:hongguo /data /downloads
WORKDIR /app
COPY --from=builder /src/target/release/hg-server /usr/local/bin/hg-server
# Release builds may mount/override bundled ffmpeg/librempeg binaries via env:
#   FFMPEG_PATH=/usr/local/bin/ffmpeg FFPROBE_PATH=/usr/local/bin/ffprobe LIBREMPEG_PATH=/usr/local/bin/librempeg
ENV ENV=production PORT=3000 DATA_DIR=/data DOWNLOAD_DIR=/downloads \
    FFMPEG_PATH=/usr/bin/ffmpeg FFPROBE_PATH=/usr/bin/ffprobe
ENV HONGGUO_TOKEN=""
EXPOSE 3000
USER hongguo
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["/usr/local/bin/hg-server", "--healthcheck", "http://127.0.0.1:3000/health"]
CMD ["/usr/local/bin/hg-server"]
