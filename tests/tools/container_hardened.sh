#!/usr/bin/env bash
# Archives a photo, a HEIC and a video with the container's privileges reduced to the minimum: no
# capabilities but the three about file ownership, no privilege escalation, read-only root.
# Usage: container_hardened.sh <image>
set -euo pipefail
IMAGE="$1"
WORK="$(mktemp -d)"
FIX="$(cd "$(dirname "$0")/../fixtures" && pwd)"
mkdir -p "$WORK/foto" "$WORK/arrivo"
NAME="archivio-foto-hardened-$$"
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT
docker run -d --name "$NAME" -p 18078:8080 --memory 1536m \
  --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
  --security-opt no-new-privileges:true --read-only --tmpfs /tmp \
  -v "$WORK/foto:/foto" -v "$WORK/arrivo:/in-arrivo" "$IMAGE" >/dev/null
U=http://127.0.0.1:18078
for _ in $(seq 1 30); do curl -fs "$U/salute" >/dev/null && break; sleep 1; done
curl -fs "$U/salute" >/dev/null || { docker logs "$NAME"; exit 1; }
FILES=(a_jpeg_orient6.jpg b_foto.heic i_proraw.dng j_hdr_ruotato.MOV)
SID="$(curl -fs -X POST -d "{\"nome\":\"Prova\",\"modo\":\"nuova\",\"totale\":${#FILES[@]}}" "$U/api/sessione" |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')"
i=0
for f in "${FILES[@]}"; do
  curl -fs -X PUT --data-binary "@$FIX/$f" -H "X-Nome-File: $f" \
    "$U/api/foto/$SID/$i?da=0&totale=$(stat -c %s "$FIX/$f")" >/dev/null
  i=$((i + 1))
done
curl -fs -X POST "$U/api/archivia/$SID" >/dev/null
for _ in $(seq 1 120); do
  R="$(curl -fs "$U/api/stato/$SID")"
  echo "$R" | grep -qE '"stato": ?"(fatto|errore)"' && break
  sleep 0.5
done
echo "### Reduced privileges: $(echo "$R" | python3 -c 'import json,sys; s=json.load(sys.stdin); print(s["stato"], len(s["nomi"]), "files,", s["errori"])')"
echo "$R" | python3 -c 'import json,sys; s=json.load(sys.stdin); sys.exit(not (s["stato"]=="fatto" and len(s["nomi"])==4 and not s["errori"]))' ||
  { docker logs "$NAME"; exit 1; }
