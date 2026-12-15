# Video benchmark on the NAS (software vs Intel Quick Sync / VAAPI)

Goal: decide whether `VIDEO_ACCELERATION=auto` is worth enabling on the DXP2800 (Intel N100). Never on the real
archive: a separate test container on port 8078 with its own folders. Matteo's Italian step-by-step is in
`GUIDA-NAS.md` ("Prova di Quick Sync").

## Test container (UGOS Project `archivio-foto-prova`)

```yaml
services:
  archivio-foto-prova:
    image: ghcr.io/matteolik/archivio-foto:latest
    container_name: archivio-foto-prova
    ports:
      - "8078:8080"
    environment:
      - TZ=Europe/Rome
      - VIDEO_ACCELERATION=auto
    volumes:
      - /volume3/docker/archivio-foto-prova/in-arrivo:/in-arrivo
      - /volume1/Archivio/Prova-rust:/foto
    devices:
      - /dev/dri/renderD128:/dev/dri/renderD128
    mem_limit: 1536m
```

The container runs as root, so the render device needs no extra group. If the log says the device cannot be opened,
add `group_add: ["<GID of /dev/dri/renderD128>"]` (find it with `ls -ln /dev/dri` on the NAS).

## What to run

1. Copy 2–3 real iPhone videos into `Archivio/Prova-rust` (Finder → smb share): one 4K HDR (Dolby Vision/HLG), one
   1080p SDR, one long (> 1 min).
2. In UGOS → Docker → Container → `archivio-foto-prova` → Terminal (`sh`):
   `archivio-benchmark /foto/<video>` for each file. It prints, for software / QSV / VAAPI: time, size, and SSIM of
   each hardware result against the software one.
3. Look at the container log line `video encoder encoder=…` after start (what `auto` picked).
4. While a benchmark runs, watch CPU and RAM in Beszel.

## Reading the results

- SSIM ≥ 0.98 is visually the same; below 0.97, lower `VIDEO_QSV_QUALITY` / `VIDEO_VAAPI_QP` (smaller = better quality,
  bigger files) and repeat.
- Switch the production compose to `VIDEO_ACCELERATION=auto` (+ the `devices` lines) only if the hardware result is
  visually equivalent, clearly faster or lighter on CPU, and the file size is comparable.
- Record the numbers in `docs/MIGRATION-RUST.md` (section "On the NAS") and in the project notes.

## Full GPU pipeline (2.0.3, `VIDEO_PIPELINE=gpu`)

Since 2.0.3 `archivio-benchmark` also runs the full GPU pipeline (VAAPI decode, `transpose_vaapi`, `tonemap_opencl`,
`scale_vaapi`, `h264_qsv`) and, for HDR sources, a colour check: A = CPU tone mapping (`zscale` + `hable`), B = GPU
tone mapping (`tonemap_opencl`), both re-encoded with x264 CRF 12 so SSIM measures tone mapping, not compression. It
writes `confronto-<name>.mp4` (left CPU, right GPU) next to the source.

- iPhone HDR is HLG (Dolby Vision 8.4 with an HLG base). `tonemap_vaapi` and `vpp_qsv=tonemap=1` are built for HDR10
  (PQ) and give wrong colours on HLG without an error, so they are not used.
- SSIM says how similar A and B are, not which one is right; `zscale` + `hable` is not a perfect HLG reference
  either. Judge skin, sky and highlights against the same video played on the iPhone.
- Set `VIDEO_PIPELINE=gpu` only after that check. At startup the app tests the pipeline on a synthetic 10-bit clip and
  logs `video pipeline: GPU …`; if the OpenCL runtime or a filter is missing it logs a warning and stays hybrid.
- The Intel OpenCL runtime is not packaged in Debian trixie: the image installs Intel's official .deb files, pinned
  by version and SHA-256 (`Dockerfile`, `INTEL_*` build arguments).
