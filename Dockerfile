# Archivio Foto: Rust backend + libvips, libheif, LibRaw, ExifTool and FFmpeg from Debian.
# Built by GitHub Actions; the final image contains no compiler and no Python.

FROM rust:1-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY static static
RUN cargo build --release --locked && cp target/release/archivio-foto /archivio-foto

FROM debian:trixie-slim
ARG VERSIONE=dev
ARG TARGETARCH
LABEL org.opencontainers.image.version="$VERSIONE" \
      org.opencontainers.image.source="https://github.com/Matteolik/archivio-foto" \
      org.opencontainers.image.description="Archivio Foto: photos and videos from the iPhone to the NAS (JPEG and MP4)"
# Media tools from Debian (security updates come with the base image).
# amd64 also gets the Intel media drivers for optional Quick Sync / VAAPI encoding (non-free component).
RUN set -eux; \
    if [ "$TARGETARCH" = "amd64" ]; then \
      sed -i 's/^Components: main$/Components: main non-free/' /etc/apt/sources.list.d/debian.sources; \
      hw="intel-media-va-driver-non-free libvpl2 libmfx-gen1.2"; \
    else hw=""; fi; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      libvips-tools libheif-plugin-libde265 libheif-plugin-dav1d \
      libraw-bin libimage-exiftool-perl ffmpeg tzdata ca-certificates $hw; \
    rm -rf /var/lib/apt/lists/*; \
    ffmpeg -hide_banner -filters | grep -q ' zscale '; \
    ffmpeg -hide_banner -filters | grep -q ' tonemap '; \
    ffmpeg -hide_banner -encoders | grep -q ' libx264 '; \
    vips -l | grep -q heifload; \
    command -v dcraw_emu raw-identify exiftool ffprobe nice ionice
COPY --from=build /archivio-foto /usr/local/bin/archivio-foto
COPY scripts/archivio-benchmark /usr/local/bin/archivio-benchmark
# The 1.x compose healthcheck calls `python -c "...urlopen(.../salute)..."`: keep it working without Python.
COPY scripts/python-healthcheck-compat /usr/local/bin/python
ENV VERSIONE=$VERSIONE TZ=Europe/Rome
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=10s --start-period=20s --retries=3 \
  CMD ["/usr/local/bin/archivio-foto", "health"]
STOPSIGNAL SIGTERM
CMD ["/usr/local/bin/archivio-foto"]
