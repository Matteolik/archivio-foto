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

# 10. files that must not be archived as if they were one photo (2.0.7)
def unknown_raw(path, w=4032, h=3024, pw=64, ph=48):
    """A DNG as cameras write it: IFD0 is a small preview, the real picture sits in a SubIFD, here with a
    compression no decoder knows (like JPEG XL for LibRaw 0.21)."""
    s, l = lambda *v: struct.pack(f"<{len(v)}H", *v), lambda *v: struct.pack(f"<{len(v)}I", *v)
    preview = bytes((x * 255 // pw, y * 255 // ph, 128)[c] for y in range(ph) for x in range(pw) for c in range(3))
    raw, model = bytes(2000), b"iPhone 16 Pro\0"

    def ifd(entries, at):
        body, data, off = s(len(entries)), b"", at + 2 + 12 * len(entries) + 4
        for tag, kind, count, value in sorted(entries):
            inline = len(value) <= 4
            body += struct.pack("<HHI", tag, kind, count) + (value.ljust(4, b"\0") if inline else l(off + len(data)))
            data += b"" if inline else value + b"\0" * (len(value) % 2)
        return body + l(0) + data

    def both(sub, preview_at, raw_at):
        one = [(254, 4, 1, l(1)), (256, 4, 1, l(pw)), (257, 4, 1, l(ph)), (258, 3, 3, s(8, 8, 8)), (259, 3, 1, s(1)),
               (262, 3, 1, s(2)), (271, 2, 6, b"Apple\0"), (272, 2, len(model), model), (273, 4, 1, l(preview_at)),
               (277, 3, 1, s(3)), (278, 4, 1, l(ph)), (279, 4, 1, l(len(preview))), (284, 3, 1, s(1)),
               (330, 4, 1, l(sub)), (50706, 1, 4, bytes((1, 7, 1, 0)))]
        two = [(254, 4, 1, l(0)), (256, 4, 1, l(w)), (257, 4, 1, l(h)), (258, 3, 3, s(16, 16, 16)),
               (259, 3, 1, s(60000)), (262, 3, 1, s(34892)), (273, 4, 1, l(raw_at)), (277, 3, 1, s(3)),
               (278, 4, 1, l(h)), (279, 4, 1, l(len(raw))), (284, 3, 1, s(1))]
        first = ifd(one, 8)
        return first, ifd(two, 8 + len(first))

    a, b = both(0, 0, 0)
    sub, preview_at = 8 + len(a), 8 + len(a) + len(b)
    a, b = both(sub, preview_at, preview_at + len(preview))
    open(path, "wb").write(b"II*\0" + l(8) + a + b + preview + raw)

unknown_raw(f"{out}/m_raw_ignoto.dng")
quadro(320, 240, (120, 200, 120)).save(f"{out}/n_due_foto.heic", save_all=True, quality=60,
                                       append_images=[quadro(320, 240, (200, 120, 120))])
quadro(300, 400, (250, 250, 250)).save(f"{out}/o_biglietto.pdf", save_all=True,
                                       append_images=[quadro(300, 400, (240, 240, 200))])
