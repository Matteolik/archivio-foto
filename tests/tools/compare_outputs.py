"""Compares two archive folders produced from the same inputs (1.5.0 vs Rust). Test-only."""
import json, os, subprocess, sys
import numpy as np
from PIL import Image
a, b = sys.argv[1], sys.argv[2]
fa, fb = sorted(os.listdir(a)), sorted(os.listdir(b))
print("stessi nomi:", fa == fb)
tags = ["ImageSize", "Orientation", "DateTimeOriginal", "SubSecTimeOriginal", "GPSLatitude", "GPSLongitude", "Make", "Model", "ProfileDescription", "ColorSpace"]
def info(p):
    out = subprocess.run(["exiftool", "-j", "-n"] + [f"-{t}" for t in tags] + [p], capture_output=True, text=True).stdout
    d = json.loads(out)[0]; d.pop("SourceFile", None); return d
def vinfo(p):
    out = subprocess.run(["ffprobe", "-v", "error", "-of", "json", "-show_streams", "-show_format", p], capture_output=True, text=True).stdout
    j = json.loads(out); v = [s for s in j["streams"] if s["codec_type"] == "video"][0]
    au = [s for s in j["streams"] if s["codec_type"] == "audio"]
    rot = [sd.get("rotation") for sd in v.get("side_data_list", []) if "rotation" in sd]
    t = j["format"].get("tags", {})
    return dict(codec=v["codec_name"], profile=v.get("profile"), pix=v["pix_fmt"], size=f'{v["width"]}x{v["height"]}', rot=rot,
                trc=v.get("color_transfer"), audio=[s["codec_name"] for s in au], date=t.get("com.apple.quicktime.creationdate"), loc=t.get("com.apple.quicktime.location.ISO6709"))
for f in fa:
    if f not in fb: continue
    pa, pb = os.path.join(a, f), os.path.join(b, f)
    if f.endswith(".mp4"):
        ia, ib = vinfo(pa), vinfo(pb)
        print(f, "VIDEO uguale" if ia == ib else "VIDEO diverso", ia if ia == ib else (ia, ib), "dim KB", os.path.getsize(pa)//1024, os.path.getsize(pb)//1024)
        continue
    same = open(pa, "rb").read() == open(pb, "rb").read()
    ia, ib = info(pa), info(pb)
    diff = {k: (ia.get(k), ib.get(k)) for k in set(ia) | set(ib) if ia.get(k) != ib.get(k)}
    x = np.asarray(Image.open(pa).convert("RGB"), dtype=np.int16); y = np.asarray(Image.open(pb).convert("RGB"), dtype=np.int16)
    pix = "dimensioni diverse" if x.shape != y.shape else f"diff media pixel {np.abs(x - y).mean():.2f}"
    print(f, "IDENTICO" if same else "", "metadati uguali" if not diff else f"metadati diversi {diff}", pix, "dim KB", os.path.getsize(pa)//1024, os.path.getsize(pb)//1024)
