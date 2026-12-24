#!/usr/bin/env bash
# Starts the built image on temporary folders, archives the test fixtures through the real API,
# and prints a Markdown report (image size, RAM idle/peak from `docker stats`, time, result).
# Usage: container_smoke.sh <image> <expected version>
set -euo pipefail
IMAGE="$1"
VERSION="$2"
WORK="$(mktemp -d)"
FIX="$(cd "$(dirname "$0")/../fixtures" && pwd)"
mkdir -p "$WORK/foto" "$WORK/arrivo"
NAME="archivio-foto-smoke-$$"
cleanup() { docker rm -f "$NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT

docker run -d --name "$NAME" -p 18077:8080 --memory 1536m \
  -v "$WORK/foto:/foto" -v "$WORK/arrivo:/in-arrivo" "$IMAGE" >/dev/null
for _ in $(seq 1 60); do
  [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = "healthy" ] && break
  sleep 1
done
[ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = "healthy" ] || { docker logs "$NAME"; exit 1; }
curl -fs http://127.0.0.1:18077/ | grep -q "Archivio foto $VERSION" || { echo "wrong version on the page"; exit 1; }
# The healthcheck written in 1.x compose files must keep passing.
docker exec "$NAME" python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8080/salute', timeout=5)" ||
  { echo "1.x compose healthcheck fails"; exit 1; }

mem() { docker stats --no-stream --format '{{.MemUsage}}' "$NAME" | cut -d/ -f1 | tr -d ' '; }
IDLE="$(mem)"
peak_file="$WORK/peak"
( while true; do mem >> "$peak_file"; sleep 0.5; done ) &
SAMPLER=$!

FILES=(a_jpeg_orient6.jpg b_foto.heic c_ruotata.heic d_trasparente.png e_animata.gif f_icc.webp i_proraw.dng j_hdr_ruotato.MOV l_h264_sdr.mp4)
SID="$(curl -fs -X POST -H 'Content-Type: application/json' \
  -d "{\"nome\":\"Prova\",\"modo\":\"nuova\",\"totale\":${#FILES[@]}}" http://127.0.0.1:18077/api/sessione |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')"
i=0
for f in "${FILES[@]}"; do
  size="$(stat -c %s "$FIX/$f")"
  curl -fs -X PUT --data-binary "@$FIX/$f" -H "X-Nome-File: $f" -H "X-Ultima-Modifica: 0" \
    "http://127.0.0.1:18077/api/foto/$SID/$i?da=0&totale=$size" >/dev/null
  i=$((i + 1))
done
START="$(date +%s.%N)"
curl -fs -X POST "http://127.0.0.1:18077/api/archivia/$SID" >/dev/null
for _ in $(seq 1 300); do
  state="$(curl -fs "http://127.0.0.1:18077/api/stato/$SID" | python3 -c 'import json,sys; print(json.load(sys.stdin)["stato"])')"
  [ "$state" = "fatto" ] || [ "$state" = "errore" ] && break
  sleep 0.5
done
END="$(date +%s.%N)"
kill "$SAMPLER" 2>/dev/null || true
MESSAGE="$(curl -fs "http://127.0.0.1:18077/api/stato/$SID" | python3 -c 'import json,sys; print(json.load(sys.stdin)["messaggio"])')"
PEAK="$(python3 - "$peak_file" <<'PY'
import re, sys
def mb(v):
    m = re.match(r"([\d.]+)([KMG]i?B)", v)
    if not m: return 0
    n, u = float(m.group(1)), m.group(2)
    return n / 1024 if u.startswith("K") else n * 1024 if u.startswith("G") else n
vals = [mb(l.strip()) for l in open(sys.argv[1]) if l.strip()]
print(f"{max(vals):.0f} MiB" if vals else "n/a")
PY
)"
SIZE="$(docker image inspect -f '{{.Size}}' "$IMAGE" | awk '{printf "%.0f MB", $1/1000000}')"
HW="$(docker exec "$NAME" sh -c "ffmpeg -hide_banner -encoders 2>/dev/null | grep -oE 'h264_(qsv|vaapi)' | tr '\n' ' '")"
FILES_OUT="$(ls "$WORK/foto/Prova" | tr '\n' ' ')"
docker stop -t 10 "$NAME" >/dev/null

echo "### Container test ($VERSION)"
echo
echo "| Measure (GitHub runner, amd64) | Value |"
echo "|---|---|"
echo "| Image size | $SIZE |"
echo "| RAM idle | $IDLE |"
echo "| RAM peak while archiving the fixtures | $PEAK |"
echo "| Conversion time (9 fixtures incl. HDR video) | $(python3 -c "print(round($END - $START, 1))") s |"
echo "| Hardware encoders in FFmpeg | ${HW:-none} |"
echo
echo '```'
echo "$MESSAGE"
echo "$FILES_OUT"
echo '```'
echo "$MESSAGE" | grep -q "6 foto e 3 video" || { echo "unexpected result"; exit 1; }
