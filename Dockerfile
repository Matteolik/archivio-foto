# Archivio foto: immagine pronta con Python e tutte le librerie (costruita da GitHub Actions)
FROM python:3.12-slim
ARG VERSIONE=sviluppo
LABEL org.opencontainers.image.version="$VERSIONE" \
      org.opencontainers.image.source="https://github.com/Matteolik/archivio-foto" \
      org.opencontainers.image.description="Archivio foto: dall'iPhone al NAS, foto in JPEG e video in MP4"
ENV VERSIONE=$VERSIONE PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 MALLOC_ARENA_MAX=2 TZ=Europe/Rome
COPY requirements.txt /tmp/requirements.txt
RUN pip install --no-cache-dir --disable-pip-version-check --root-user-action=ignore -r /tmp/requirements.txt \
 && rm /tmp/requirements.txt \
 && python -c "import PIL, pillow_heif, rawpy, imageio_ffmpeg, subprocess; subprocess.run([imageio_ffmpeg.get_ffmpeg_exe(), '-version'], check=True, capture_output=True)"
COPY app/ /app/
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=10s --start-period=30s --retries=3 \
  CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8080/salute', timeout=5)"
CMD ["python", "/app/app.py"]
