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
# Intel OpenCL runtime for the GPU pipeline (`tonemap_opencl`): not packaged in Debian trixie, so the
# official Intel .deb files are used, pinned by version and SHA-256 (a mismatch stops the build).
ARG INTEL_CR=26.35.39758.10
ARG INTEL_IGC=2.41.5
ARG INTEL_IGC_BUILD=2.41.5+22716
ARG INTEL_GMM=22.10.0
RUN set -eux; \
    if [ "$TARGETARCH" = "amd64" ]; then \
      sed -i 's/^Components: main$/Components: main non-free/' /etc/apt/sources.list.d/debian.sources; \
      hw="intel-media-va-driver-non-free libvpl2 libmfx-gen1.2"; \
    else hw=""; fi; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      libvips-tools libheif-plugin-libde265 libheif-plugin-dav1d \
      libraw-bin libimage-exiftool-perl ffmpeg tzdata ca-certificates $hw; \
    if [ "$TARGETARCH" = "amd64" ]; then \
      apt-get install -y --no-install-recommends curl ocl-icd-libopencl1; \
      mkdir /tmp/intel; cd /tmp/intel; \
      CR="https://github.com/intel/compute-runtime/releases/download/$INTEL_CR"; \
      IGC="https://github.com/intel/intel-graphics-compiler/releases/download/v$INTEL_IGC"; \
      curl -fsSLO "$IGC/intel-igc-core-2_${INTEL_IGC_BUILD}_amd64.deb"; \
      curl -fsSLO "$IGC/intel-igc-opencl-2_${INTEL_IGC_BUILD}_amd64.deb"; \
      curl -fsSLO "$CR/intel-opencl-icd_${INTEL_CR}-0_amd64.deb"; \
      curl -fsSLO "$CR/libigdgmm12_${INTEL_GMM}_amd64.deb"; \
      printf '%s  %s\n' \
        0a6e64a663ae65a0fa02d6912ae3b6b37cf85b90c21cc423fd9fef70aaf4f628 "intel-igc-core-2_${INTEL_IGC_BUILD}_amd64.deb" \
        779e1b9e88098eb25711e9a8f67c2752665bad22f134aa40ed5649f6e1b87058 "intel-igc-opencl-2_${INTEL_IGC_BUILD}_amd64.deb" \
        61712caaddeba3d38e4f79e2a0fb23fea25596ca2d72c3144c6eea2331ec4301 "intel-opencl-icd_${INTEL_CR}-0_amd64.deb" \
        6031a63d6e8a12ce61c14efc15f2c8e727061286e3820b8594e6d00615e04d54 "libigdgmm12_${INTEL_GMM}_amd64.deb" \
        | sha256sum -c -; \
      apt-get install -y --no-install-recommends ./*.deb; \
      cd /; rm -rf /tmp/intel; \
      apt-get purge -y curl; apt-get autoremove -y; \
      ffmpeg -hide_banner -filters | grep -q ' tonemap_opencl '; \
    fi; \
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
