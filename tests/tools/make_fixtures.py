"""Test-only generator of sample media (never used at runtime)."""
import io, os, sys, struct
import numpy as np
from PIL import Image, ImageDraw
import pillow_heif
pillow_heif.register_heif_opener()
out = sys.argv[1]
os.makedirs(out, exist_ok=True)

def quadro(w, h, colore):
    im = Image.new("RGB", (w, h), colore)
    d = ImageDraw.Draw(im)
    d.rectangle((0, 0, w // 4, h // 4), fill=(255, 0, 0))      # red square top-left = orientation marker
    d.ellipse((w // 2, h // 2, w // 2 + h // 5, h // 2 + h // 5), fill=(0, 0, 255))
    return im

def exif(data, orient=1, gps=True, sub="123"):
    ex = Image.Exif()
    ex[0x010F] = "Apple"; ex[0x0110] = "iPhone 15 Pro"; ex[0x0112] = orient; ex[0x0132] = data
    e = ex.get_ifd(0x8769); e[36867] = data; e[36868] = data; e[37521] = sub
    if gps:
        g = ex.get_ifd(0x8825)
        g[1] = "N"; g[2] = (47.0, 29.0, 52.44); g[3] = "E"; g[4] = (19.0, 2.0, 24.72)
    return ex

# 1. JPEG with EXIF + GPS + orientation 6 (must be copied byte for byte)
quadro(640, 480, (200, 220, 180)).save(f"{out}/a_jpeg_orient6.jpg", exif=exif("2026:08:02 10:00:05", 6), quality=90)
# 2. HEIC with EXIF/GPS, date earlier
quadro(800, 600, (180, 200, 230)).save(f"{out}/b_foto.heic", exif=exif("2026:08:02 09:00:00"), quality=80)
# 3. HEIC rotated like an iPhone (EXIF orientation 6 -> pillow-heif writes irot)
im = quadro(800, 600, (230, 200, 180))
im.save(f"{out}/c_ruotata.heic", exif=exif("2026:08:02 09:30:00", 6), quality=80)
# 4. PNG with transparency, no EXIF
p = Image.new("RGBA", (400, 300), (0, 0, 0, 0)); ImageDraw.Draw(p).ellipse((50, 50, 350, 250), fill=(0, 128, 0, 255)); p.save(f"{out}/d_trasparente.png")
# 5. animated GIF (3 frames)
fr = [Image.new("RGB", (120, 90), (80 * i, 40, 200 - 80 * i)) for i in range(3)]  # different, or Pillow merges them
fr[0].save(f"{out}/e_animata.gif", save_all=True, append_images=fr[1:], duration=200, loop=0)
# 6. WebP with ICC profile (Display P3-like: reuse sRGB ICC from Pillow ImageCms if available)
try:
    from PIL import ImageCms
    icc = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes()
except Exception:
    icc = None
quadro(500, 400, (210, 210, 120)).save(f"{out}/f_icc.webp", icc_profile=icc, exif=exif("2026:08:02 11:00:00", 1, False), quality=85)
# 7. corrupted file and a text file
open(f"{out}/g_rotta.heic", "wb").write(b"\x00\x00\x00\x18ftypheic" + os.urandom(3000))
open(f"{out}/h_testo.txt", "w").write("non sono una foto\n" * 100)
# 8. DNG (raw bayer) via pidng
try:
    from pidng.core import RAW2DNG, DNGTags, Tag
    from pidng.defs import CFAPattern, PhotometricInterpretation, CalibrationIlluminant, DNGVersion, PreviewColorSpace
    w, h = 320, 240
    raw = (np.random.default_rng(0).integers(400, 3500, (h, w))).astype(np.uint16)
    raw[: h // 4, : w // 4] = 4000
    t = DNGTags()
    t.set(Tag.ImageWidth, w); t.set(Tag.ImageLength, h); t.set(Tag.TileWidth, w); t.set(Tag.TileLength, h)
    t.set(Tag.Orientation, 1); t.set(Tag.PhotometricInterpretation, PhotometricInterpretation.Color_Filter_Array)
    t.set(Tag.SamplesPerPixel, 1); t.set(Tag.BitsPerSample, 12); t.set(Tag.CFARepeatPatternDim, [2, 2])
    t.set(Tag.CFAPattern, CFAPattern.RGGB); t.set(Tag.BlackLevel, 256); t.set(Tag.WhiteLevel, 4095)
    t.set(Tag.ColorMatrix1, [[1, 1], [0, 1], [0, 1], [0, 1], [1, 1], [0, 1], [0, 1], [0, 1], [1, 1]])
    t.set(Tag.CalibrationIlluminant1, CalibrationIlluminant.D65)
    t.set(Tag.AsShotNeutral, [[1, 2], [1, 1], [1, 2]])
    t.set(Tag.Make, "Apple"); t.set(Tag.Model, "iPhone 15 Pro"); t.set(Tag.DNGVersion, DNGVersion.V1_4)
    t.set(Tag.DNGBackwardVersion, DNGVersion.V1_2); t.set(Tag.PreviewColorSpace, PreviewColorSpace.sRGB)
    t.set(Tag.DateTimeOriginal if hasattr(Tag, "DateTimeOriginal") else Tag.DateTime, "2026:08:02 08:00:00")
    d = RAW2DNG(); d.options(t, path="", compress=False); d.convert(raw, filename=f"{out}/i_proraw")
except Exception as e:
    print("DNG non creato:", repr(e))
print(sorted(os.listdir(out)))
# 9. compatible H.264 SDR clip (archived by remux, no re-encode):
#    ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 1 \
#      -c:v libx264 -profile:v high -pix_fmt yuv420p -crf 30 -c:a aac -ac 2 \
#      -metadata creation_time=2026-08-02T06:00:00Z -movflags +faststart l_h264_sdr.mp4
# j_hdr_ruotato.MOV (HEVC 10-bit HLG, rotated, Apple tags) and k_clip444.mp4 come from the 1.5.0 test set.
