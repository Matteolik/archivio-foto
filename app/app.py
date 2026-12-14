"""
Archivio foto - piccola app del NAS (Progetto UGOS "archivio-foto").

Dalla pagina (iPhone): nome cartella + foto e video scelti dal rullino -> Archivia.
Il NAS crea <CARTELLA_FOTO>/<nome>/, ordina tutto per data di scatto/ripresa,
converte qualunque foto (HEIC, RAW/DNG, PNG, WebP...) in JPEG (qualita' QUALITA_JPEG) mantenendo EXIF, profilo colore
e orientamento (i JPEG sono copiati cosi' come sono), converte qualunque video in MP4 H.264 + AAC
compatibile con tutto (HDR portato a colori normali), e rinomina <nome>_001.jpg, <nome>_002.mp4...
Se la cartella esiste gia' la pagina chiede se aggiungere a quella, creare un nuovo archivio
«<nome> (2)» o annullare. I file gia' archiviati in quella cartella vengono riconosciuti e saltati
(per gli archivi di prima: solo le foto che erano gia' JPEG).

I file arrivano a pezzi (ripresa dopo un calo di linea) e lo stato di ogni invio e' salvato
su disco: dopo un riavvio del container la conversione riprende da dove si era fermata.
A fine lavoro: risultato nella pagina e messaggio Telegram (se TELEGRAM_TOKEN e
TELEGRAM_CHAT_ID sono impostati).

Solo libreria standard + Pillow, pillow-heif, rawpy (RAW/DNG) e ffmpeg (da imageio-ffmpeg). Una foto alla volta (RAM contenuta).
La pagina puo' solo aggiungere foto: non legge, non sovrascrive, non cancella nulla.
"""
import ctypes
import gc
import hashlib
import io
import json
import os
import queue
import re
import shutil
import subprocess
import threading
import time
import unicodedata
import urllib.parse
import urllib.request
import uuid
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from PIL import Image, ImageDraw, ImageOps, UnidentifiedImageError
import pillow_heif

pillow_heif.register_heif_opener()

FOTO = os.environ.get("CARTELLA_FOTO", "/foto")
ARRIVO = os.environ.get("CARTELLA_ARRIVO", "/in-arrivo")
MOSTRA = os.environ.get("NOME_MOSTRATO", "Archivio/Foto")  # come appare nei messaggi
PORTA = int(os.environ.get("PORTA", "8080"))
QUALITA = int(os.environ.get("QUALITA_JPEG", "92"))
MAX_FILE_MB = int(os.environ.get("MAX_FILE_MB", "4096"))  # per singolo file (i video sono grandi)
MAX_FOTO = int(os.environ.get("MAX_FOTO", "500"))         # file per singolo invio
MIN_LIBERO_GB = float(os.environ.get("MIN_LIBERO_GB", "5"))  # spazio da lasciare libero sul disco delle app
VIDEO_CRF = os.environ.get("VIDEO_CRF", "20")             # qualita' H.264 (piu' basso = migliore e piu' grande)
VIDEO_PRESET = os.environ.get("VIDEO_PRESET", "veryfast")
VIDEO_MAX_LATO = int(os.environ.get("VIDEO_MAX_LATO", "1920"))  # lato lungo massimo (Full HD); 0 = originale (4K: ~1,5 GB di RAM)
TOKEN = os.environ.get("TELEGRAM_TOKEN", "").strip()
CHAT_ID = os.environ.get("TELEGRAM_CHAT_ID", "").strip()
QUI = os.path.dirname(os.path.abspath(__file__))
VERSIONE = os.environ.get("VERSIONE", "sviluppo")
IMPRONTE = os.path.join(ARRIVO, "impronte")   # per cartella: impronta dell'originale -> file archiviato
FILE_ULTIMI = os.path.join(ARRIVO, "ultimi.json")
PEZZO_MAX = 64 * 1024 ** 2                    # un pezzo di file per richiesta (la pagina ne manda 8 MB)

VIETATI = set('/\\:*?"<>|')
RISERVATI = {"CON", "PRN", "AUX", "NUL"} | {f"COM{i}" for i in range(1, 10)} | {f"LPT{i}" for i in range(1, 10)}
lock = threading.Lock()
sessioni = {}        # id -> dati della sessione
in_scrittura = set() # (id, n) dei file che stanno arrivando adesso
coda = queue.Queue() # sessioni da convertire, una alla volta
ultimi = []          # ultimi risultati (per la pagina)


try:
    _libc = ctypes.CDLL("libc.so.6")
except OSError:
    _libc = None


def libera_memoria():
    """Dopo ogni foto restituisce la RAM al sistema (da ferma l'app resta sui 40 MB)."""
    gc.collect()
    if _libc:
        try:
            _libc.malloc_trim(0)
        except Exception:
            pass


def log(*a):
    print(time.strftime("%d/%m %H:%M:%S"), *a, flush=True)


def scrivi_json(percorso, dati):
    tmp = percorso + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(dati, f, ensure_ascii=False)
    os.replace(tmp, percorso)


def leggi_json(percorso, predefinito):
    try:
        with open(percorso, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return predefinito


# ---------- sessioni salvate su disco ----------

def salva(s):
    """Stato dell'invio in /in-arrivo/<id>/stato.json: sopravvive ai riavvii."""
    with lock:
        dati = dict(s, ricevute={str(k): v for k, v in s["ricevute"].items()})
        try:
            scrivi_json(os.path.join(ARRIVO, s["id"], "stato.json"), dati)
        except OSError as e:
            log("stato non salvato", s["id"], e)


def ricarica_sessioni():
    """All'avvio: gli invii a meta' tornano disponibili, le conversioni interrotte ripartono."""
    global ultimi
    ultimi = leggi_json(FILE_ULTIMI, [])[:10]
    da_riprendere = []
    for x in os.listdir(ARRIVO):
        cartella = os.path.join(ARRIVO, x)
        if x == "impronte" or not os.path.isdir(cartella):
            continue
        s = leggi_json(os.path.join(cartella, "stato.json"), None)
        if not s or s.get("stato") not in ("caricamento", "in coda", "conversione"):
            shutil.rmtree(cartella, ignore_errors=True)
            continue
        s["ricevute"] = {int(k): v for k, v in s["ricevute"].items()}
        sessioni[s["id"]] = s
        if s["stato"] != "caricamento":
            s["stato"] = "in coda"
            s["ripresa"] = True
            da_riprendere.append(s)
    for s in sorted(da_riprendere, key=lambda s: s["creata"]):
        log(f"riprendo «{s['nome']}» dopo un riavvio")
        coda.put(s["id"])


# ---------- nomi e cartelle ----------

def pulisci_nome(s):
    s = unicodedata.normalize("NFC", s if isinstance(s, str) else "")
    s = re.sub(r"\s+", " ", s).strip().rstrip(".").strip()
    if not s or len(s) > 80 or s.startswith("."):
        return None
    if any(c in VIETATI or ord(c) < 32 for c in s):
        return None
    if s.split(".")[0].strip().upper() in RISERVATI:  # CON, NUL... non si aprono da Windows
        return None
    return s


def trova_cartella(nome):
    """Nome reale della cartella gia' esistente, senza badare a maiuscole/minuscole (None se non c'e')."""
    if os.path.isdir(os.path.join(FOTO, nome)):
        return nome
    cerca = nome.casefold()
    try:
        for x in os.listdir(FOTO):
            if unicodedata.normalize("NFC", x).casefold() == cerca and os.path.isdir(os.path.join(FOTO, x)):
                return x
    except OSError:
        pass
    return None


def ultima_foto(nome):
    """(numero piu' alto tra i file <nome>_NNN.jpg/.mp4, quanti file ci sono); None se la cartella non c'e'."""
    cartella = os.path.join(FOTO, nome)
    if not os.path.isdir(cartella):
        return None
    rx = re.compile(re.escape(unicodedata.normalize("NFC", nome)) + r"_(\d+)\.(jpe?g|mp4)$", re.IGNORECASE)
    n = quanti = 0
    for f in os.listdir(cartella):
        if f.startswith(".") or f.endswith(".parziale"):
            continue
        quanti += 1
        m = rx.match(unicodedata.normalize("NFC", f))
        if m:
            n = max(n, int(m.group(1)))
    return n, quanti


def nome_libero(nome):
    """Per un archivio nuovo con lo stesso nome: «<nome> (2)», «<nome> (3)»... il primo libero."""
    i = 2
    while True:
        base = nome[:80 - len(f" ({i})")].rstrip()
        candidato = f"{base} ({i})"
        if trova_cartella(candidato) is None:
            return candidato
        i += 1


def proprietario_di(percorso):
    try:
        st = os.stat(percorso)
        return st.st_uid, st.st_gid
    except OSError:
        return None


def dai_proprietario(percorso, prop):
    """I file nuovi prendono lo stesso proprietario della cartella Foto (accesso da SMB)."""
    if prop and os.geteuid() == 0:
        try:
            os.chown(percorso, *prop)
        except OSError:
            pass


# ---------- impronte (niente doppioni) ----------

def file_impronte(nome):
    return os.path.join(IMPRONTE, hashlib.sha1(nome.casefold().encode()).hexdigest() + ".json")


def impronta(percorso):
    h = hashlib.sha256()
    with open(percorso, "rb") as f:
        for blocco in iter(lambda: f.read(1024 * 1024), b""):
            h.update(blocco)
    return h.hexdigest()


# ---------- foto ----------

def esamina_foto(percorso, ultima_modifica_ms):
    """Se e' una foto leggibile da Pillow: (data, frazione, data_da_exif). None se non lo e'.
    Data: EXIF DateTimeOriginal (+ frazioni), altrimenti data del file."""
    try:
        im = Image.open(percorso)
    except Exception:
        return None
    with im:
        try:
            ex = im.getexif()
            sub = ex.get_ifd(0x8769)
            d = sub.get(36867) or sub.get(36868) or ex.get(306)
            frazione = str(sub.get(37521) or "0").strip().ljust(3, "0")[:3]
            if d:
                dt = datetime.strptime(str(d).strip()[:19], "%Y:%m:%d %H:%M:%S")
                return dt, int(frazione) if frazione.isdigit() else 0, True
        except Exception:
            pass
    return data_file(ultima_modifica_ms), 0, False


def data_file(ultima_modifica_ms):
    return datetime.fromtimestamp(ultima_modifica_ms / 1000) if ultima_modifica_ms else datetime.max


TAG_BASE = (0x010F, 0x0110, 0x0131, 0x0132, 0x013B, 0x8298)  # marca, modello, software, data, autore, copyright


def exif_pulito(ex):
    """EXIF essenziale (marca, modello, date, scatto, GPS) con orientamento 1, per i RAW."""
    nuovo = Image.Exif()
    for t in TAG_BASE:
        if t in ex:
            nuovo[t] = ex[t]
    nuovo[0x0112] = 1
    for ifd in (0x8769, 0x8825):
        sorgente = ex.get_ifd(ifd)
        if sorgente:
            dest = nuovo.get_ifd(ifd)
            for k, v in sorgente.items():
                if k != 0x927C and not isinstance(v, dict):  # niente MakerNote
                    dest[k] = v
    return nuovo.tobytes()


def apri_raw(src):
    """RAW e DNG (anche Apple ProRAW) sviluppati con LibRaw; None se non e' un RAW."""
    try:
        import rawpy
        with rawpy.imread(src) as raw:
            rgb = raw.postprocess(use_camera_wb=True, output_bps=8)
        return Image.fromarray(rgb)
    except Exception:
        return None


def e_raw(src):
    """True se LibRaw riconosce il file come RAW (solo lettura dell'intestazione)."""
    try:
        import rawpy
        with rawpy.imread(src):
            return True
    except Exception:
        return False


def converti(src, dst):
    """Scrive dst (.jpg) da qualunque foto. JPEG: copia identica. Tutto il resto
    (HEIC, RAW/DNG, PNG, WebP, AVIF, TIFF, GIF, BMP...): JPEG con EXIF e profilo colore."""
    try:
        im = Image.open(src)
        formato = im.format
    except UnidentifiedImageError:
        im, formato = None, None
    try:
        if formato in ("JPEG", "MPO"):  # MPO = JPEG dell'iPhone con dati extra: e' gia' un JPEG
            shutil.copyfile(src, dst)
            return "copiata"
        raw = apri_raw(src) if formato in (None, "TIFF") else None
        if raw is not None:
            exif = None
            if im is not None:
                try:
                    exif = exif_pulito(im.getexif())
                except Exception:
                    exif = None
            img, icc = raw, None  # LibRaw restituisce gia' sRGB, raddrizzato
        elif im is None:
            raise UnidentifiedImageError("formato non riconosciuto")
        else:
            im.seek(0)  # GIF/immagini animate: il primo fotogramma
            im.load()
            icc = im.info.get("icc_profile")
            if formato == "HEIF":
                # pillow-heif ha gia' raddrizzato l'immagine e messo l'orientamento EXIF a 1
                exif = im.info.get("exif")
                if exif and im.getexif().get(0x0112, 1) != 1:
                    ex = im.getexif()
                    ex[0x0112] = 1
                    exif = ex.tobytes()
                img = im
            else:
                img = ImageOps.exif_transpose(im)
                exif = img.info.get("exif")
        if img.mode in ("RGBA", "LA", "P", "PA") and img.mode != "RGB":
            img = img.convert("RGBA")
            sfondo = Image.new("RGB", img.size, "white")  # trasparenze su bianco
            sfondo.paste(img, mask=img.getchannel("A"))
            img = sfondo
        elif img.mode != "RGB":
            img = img.convert("RGB")
        opzioni = {"quality": QUALITA}
        if exif:
            opzioni["exif"] = exif
        if icc:
            opzioni["icc_profile"] = icc
        img.save(dst, "JPEG", **opzioni)
        if img is not im:
            img.close()
    finally:
        if im is not None:
            im.close()
    return "convertita"


# ---------- video ----------

def ffmpeg_exe():
    import imageio_ffmpeg
    return imageio_ffmpeg.get_ffmpeg_exe()


def info_video(percorso):
    """Legge con ffmpeg durata, data di ripresa, HDR. None se non e' un video."""
    try:
        r = subprocess.run([ffmpeg_exe(), "-hide_banner", "-nostdin", "-i", percorso],
                           capture_output=True, text=True, errors="replace", timeout=60)
    except Exception:
        return None
    t = r.stderr
    v = re.search(r"Stream #\d+:\d+.*?: Video: ([^\n]*)", t)
    if not v or "attached pic" in v.group(1):
        return None
    info = {"hdr": bool(re.search(r"arib-std-b67|smpte2084", v.group(1))), "durata": 0.0, "data": None}
    d = re.search(r"Duration: (\d+):(\d+):([\d.]+)", t)
    if d:
        info["durata"] = int(d.group(1)) * 3600 + int(d.group(2)) * 60 + float(d.group(3))
    a = re.search(r"com\.apple\.quicktime\.creationdate\s*:\s*(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)", t)
    if a:  # ora locale del luogo di ripresa, come l'EXIF delle foto
        info["data"] = datetime.strptime(a.group(1), "%Y-%m-%dT%H:%M:%S")
    else:
        c = re.search(r"creation_time\s*:\s*(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)", t)
        if c and not c.group(1).startswith("1970"):
            utc = datetime.strptime(c.group(1), "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc)
            info["data"] = utc.astimezone().replace(tzinfo=None)
    return info


def converti_video(src, dst, info, avanzamento=None):
    """Qualunque video -> MP4 H.264 High 8 bit + AAC stereo, compatibile con tutto.
    Rotazione applicata, HDR (HLG/PQ dell'iPhone) portato a colori normali, metadati e luogo copiati."""
    filtri = []
    if VIDEO_MAX_LATO:
        filtri.append(f"scale=w='min(iw,{VIDEO_MAX_LATO})':h='min(ih,{VIDEO_MAX_LATO})'"
                      ":force_original_aspect_ratio=decrease:force_divisible_by=2")
    if info["hdr"]:
        filtri.append("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,"
                      "tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv")
    filtri.append("scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p,"
                  "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709")
    cmd = ["nice", "-n", "10", ffmpeg_exe(), "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
           "-i", src, "-map", "0:v:0", "-map", "0:a:0?", "-map_metadata", "0",
           "-vf", ",".join(filtri),
           "-c:v", "libx264", "-preset", VIDEO_PRESET, "-crf", VIDEO_CRF, "-profile:v", "high",
           "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709",
           "-c:a", "aac", "-b:a", "192k", "-ac", "2",
           "-movflags", "+faststart+use_metadata_tags", "-f", "mp4",
           "-progress", "pipe:1", "-nostats", dst]
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace")
    for riga in p.stdout:
        if avanzamento and riga.startswith("out_time_us=") and info["durata"]:
            try:
                avanzamento(min(99, int(int(riga.split("=")[1]) / 1e6 / info["durata"] * 100)))
            except ValueError:
                pass
    errore = p.stderr.read()
    if p.wait() != 0:
        raise RuntimeError("video non convertito: " + (errore.strip().splitlines() or ["errore di ffmpeg"])[-1][:200])


# ---------- telegram ----------

def telegram(testo):
    if not TOKEN or not CHAT_ID or "INCOLLA" in TOKEN:
        return
    try:
        dati = urllib.parse.urlencode({"chat_id": CHAT_ID, "text": testo}).encode()
        urllib.request.urlopen(f"https://api.telegram.org/bot{TOKEN}/sendMessage", dati, timeout=15).read()
    except Exception as e:
        log("Telegram non raggiungibile:", e)


# ---------- lavoro in sottofondo ----------

def lavora():
    while True:
        sid = coda.get()
        s = sessioni.get(sid)
        if not s:
            continue
        try:
            esegui(s)
        except Exception as e:
            s["stato"] = "errore"
            s["messaggio"] = f"Errore imprevisto: {e}"
            log("ERRORE", sid, repr(e))
            telegram(f"⚠️ Archivio foto: «{s['nome']}» non completato ({e})")
        finally:
            s["dettaglio"] = ""
            shutil.rmtree(os.path.join(ARRIVO, sid), ignore_errors=True)
            with lock:
                ultimi.insert(0, riassunto(s))
                del ultimi[10:]
                try:
                    scrivi_json(FILE_ULTIMI, ultimi)
                except OSError:
                    pass


def prepara_cartella(s):
    """Prima volta: crea la cartella (o sceglie «<nome> (2)» se nel frattempo e' stata riempita).
    Dopo un riavvio: riusa la stessa e toglie i file lasciati a meta'."""
    nome = s["nome"]
    if s.get("avviata"):
        cartella = os.path.join(FOTO, nome)
        os.makedirs(cartella, exist_ok=True)
        for f in os.listdir(cartella):
            if f.endswith(".parziale"):
                os.remove(os.path.join(cartella, f))
        return nome
    reale = trova_cartella(nome)
    if reale is None:
        os.makedirs(os.path.join(FOTO, nome))
        dai_proprietario(os.path.join(FOTO, nome), proprietario_di(FOTO))
    elif s["modo"] != "coda" and ultima_foto(reale)[0] > 0:
        nome = nome_libero(nome)  # qualcuno l'ha riempita nel frattempo: niente errore, nuova cartella
        os.makedirs(os.path.join(FOTO, nome))
        dai_proprietario(os.path.join(FOTO, nome), proprietario_di(FOTO))
        s["rinominata"] = True
    else:
        nome = reale
    s["nome"] = nome
    s["avviata"] = True
    s["cartella"] = f"{MOSTRA}/{nome}"
    salva(s)
    return nome


def impara_esistenti(s, cartella, nome, indice):
    """Archivi di prima delle impronte: i JPEG gia' presenti vengono registrati una volta sola,
    cosi' le stesse foto rimandate vengono riconosciute (i JPEG sono copie identiche dell'originale;
    HEIC convertiti e video no, perche' l'originale non c'e' piu')."""
    conosciuti = set(indice.values())
    nuovi = [x for x in os.listdir(cartella) if not x.startswith(".") and x not in conosciuti
             and x.lower().endswith((".jpg", ".jpeg"))]
    if not nuovi:
        return
    for i, x in enumerate(nuovi):
        s["dettaglio"] = f"controllo dei file già presenti: {i + 1} di {len(nuovi)}"
        try:
            indice.setdefault(impronta(os.path.join(cartella, x)), x)
        except OSError:
            pass
    s["dettaglio"] = ""
    try:
        os.makedirs(IMPRONTE, exist_ok=True)
        scrivi_json(file_impronte(nome), {"nome": nome, "impronte": indice})
    except OSError as e:
        log("impronte non salvate", e)
    log(f"«{nome}»: registrate le impronte di {len(nuovi)} file già presenti")


def esegui(s):
    s["stato"] = "conversione"
    file = [dict(s["ricevute"][k], n=k) for k in sorted(s["ricevute"]) if not s["ricevute"][k].get("fatto")]
    occupato = sum(os.path.getsize(f["percorso"]) for f in file)
    if shutil.disk_usage(FOTO).free < occupato * 3 + 1024 ** 3:
        raise RuntimeError("spazio quasi finito sul disco dell'Archivio")

    # foto o video, e ordine per data di scatto/ripresa
    for i, f in enumerate(file):
        f["video"] = None
        esame = esamina_foto(f["percorso"], f["modifica"])
        if esame is None:
            if e_raw(f["percorso"]):
                esame = (data_file(f["modifica"]), 0, False)
            else:
                f["video"] = info_video(f["percorso"])  # None anche per i file non validi
        if f["video"]:
            dt = f["video"]["data"]
            f["da_exif"] = dt is not None
            esame = (dt or data_file(f["modifica"]), 0, dt is not None)
        elif esame is None:
            esame = (data_file(f["modifica"]), 0, False)
        dt, frazione, da_exif = esame
        f["da_exif"] = da_exif
        f["chiave"] = (dt, frazione, f["nome_file"].lower(), f["n"])
    file.sort(key=lambda f: f["chiave"])

    nome = prepara_cartella(s)
    cartella = os.path.join(FOTO, nome)
    prop = proprietario_di(FOTO)
    gia = ultima_foto(nome)[0]
    indice = leggi_json(file_impronte(nome), {}).get("impronte", {})
    impara_esistenti(s, cartella, nome, indice)
    salva(s)

    numero = gia
    cifre = max(3, len(str(gia + len(file))))
    for f in file:
        temp = None
        try:
            h = impronta(f["percorso"])
            gia_qui = indice.get(h)
            if gia_qui and os.path.exists(os.path.join(cartella, gia_qui)):
                s["doppioni"] += 1  # stesso originale gia' archiviato in questa cartella
            else:
                numero += 1
                estensione = "mp4" if f["video"] else "jpg"
                finale = os.path.join(cartella, f"{nome}_{numero:0{cifre}d}.{estensione}")
                temp = finale + ".parziale"
                if os.path.exists(finale):
                    raise RuntimeError("esiste gia' un file con questo nome")
                if f["video"]:
                    s["dettaglio"] = f"video {f['nome_file']}: 0%"
                    converti_video(f["percorso"], temp, f["video"],
                                   lambda pc, nf=f["nome_file"]: s.__setitem__("dettaglio", f"video {nf}: {pc}%"))
                    s["video"] += 1
                else:
                    converti(f["percorso"], temp)
                os.replace(temp, finale)
                dai_proprietario(finale, prop)
                s["nomi"].append(os.path.basename(finale))
                if not f["da_exif"]:
                    s["senza_data"] += 1
                indice[h] = os.path.basename(finale)
                try:
                    os.makedirs(IMPRONTE, exist_ok=True)
                    scrivi_json(file_impronte(nome), {"nome": nome, "impronte": indice})
                except OSError as e:
                    log("impronte non salvate", e)
        except Exception as e:
            if temp:
                numero -= 1
                try:
                    os.remove(temp)
                except OSError:
                    pass
            motivo = "non è una foto né un video leggibile" if isinstance(e, UnidentifiedImageError) else str(e)
            s["errori"].append(f"{f['nome_file']}: {motivo}")
            log("foto saltata", f["nome_file"], repr(e))
        s["fatte"] += 1
        s["dettaglio"] = ""
        s["ricevute"][f["n"]]["fatto"] = True
        salva(s)
        libera_memoria()
        try:
            os.remove(f["percorso"])
        except OSError:
            pass

    s["stato"] = "fatto"
    n = len(s["nomi"])
    v = s["video"]
    cosa = f"{n - v} foto" + (f" e {v} video" if v else "")
    righe = [f"📷 Archivio foto: {cosa} in «{nome}»"]
    if n:
        righe.append(f"{s['nomi'][0]} … {s['nomi'][-1]}" if n > 1 else s["nomi"][0])
    righe.append(s["cartella"])
    if s.get("rinominata"):
        righe.append("La cartella era stata riempita nel frattempo: usato un nome nuovo")
    if s["doppioni"]:
        righe.append(f"{s['doppioni']} già presenti in questo archivio: saltati")
    if s["senza_data"]:
        righe.append(f"{s['senza_data']} senza data di scatto (in ordine per data del file)")
    if s.get("ripresa"):
        righe.append("Ripreso dopo un riavvio del NAS")
    if s["errori"]:
        righe.append(f"⚠️ {len(s['errori'])} non archiviati: " + "; ".join(s["errori"][:5]))
    s["messaggio"] = "\n".join(righe)
    log("fatto:", s["messaggio"].replace("\n", " | "))
    telegram(s["messaggio"])


def riassunto(s):
    return {k: s.get(k) for k in ("id", "nome", "modo", "stato", "totale", "fatte", "nomi", "doppioni",
                                  "errori", "senza_data", "cartella", "messaggio", "creata", "video", "dettaglio")}


def pulizia():
    """Toglie i caricamenti abbandonati (pagina chiusa a meta') dopo 12 ore."""
    while True:
        time.sleep(3600)
        limite = time.time() - 12 * 3600
        for sid, s in list(sessioni.items()):
            if s["creata"] < limite and s["stato"] in ("caricamento", "fatto", "errore"):
                shutil.rmtree(os.path.join(ARRIVO, sid), ignore_errors=True)
                sessioni.pop(sid, None)


# ---------- icona per la schermata Home ----------

def crea_icona(lato=180):
    k = 4
    L = lato * k
    im = Image.new("RGB", (L, L), (32, 88, 140))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((0.18 * L, 0.32 * L, 0.82 * L, 0.76 * L), radius=0.07 * L, fill="white")
    d.rounded_rectangle((0.36 * L, 0.24 * L, 0.56 * L, 0.36 * L), radius=0.03 * L, fill="white")
    d.ellipse((0.36 * L, 0.40 * L, 0.64 * L, 0.68 * L), fill=(32, 88, 140))
    d.ellipse((0.41 * L, 0.45 * L, 0.59 * L, 0.63 * L), fill="white")
    im = im.resize((lato, lato), Image.LANCZOS)
    b = io.BytesIO()
    im.save(b, "PNG")
    return b.getvalue()


ICONA = crea_icona()
MANIFEST = json.dumps({
    "name": "Archivio foto", "short_name": "Archivio foto", "start_url": "/",
    "display": "standalone", "background_color": "#f6f4ef", "theme_color": "#1f6f5c",
    "icons": [{"src": "/icona.png", "sizes": "180x180", "type": "image/png"}],
}).encode()


# ---------- web ----------

class Gestore(BaseHTTPRequestHandler):
    server_version = "ArchivioFoto"
    timeout = 90  # una connessione ferma (linea caduta) si chiude da sola

    def log_message(self, *a):
        pass

    def rispondi(self, codice, corpo, tipo="application/json; charset=utf-8"):
        if isinstance(corpo, (dict, list)):
            corpo = json.dumps(corpo, ensure_ascii=False).encode()
        elif isinstance(corpo, str):
            corpo = corpo.encode()
        self.send_response(codice)
        self.send_header("Content-Type", tipo)
        self.send_header("Content-Length", str(len(corpo)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(corpo)

    def errore(self, testo, codice=400, **altro):
        self.rispondi(codice, {"ok": False, "errore": testo, **altro})

    def leggi_json(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n > 100_000:
            return {}
        try:
            d = json.loads(self.rfile.read(n) or b"{}")
            return d if isinstance(d, dict) else {}
        except ValueError:
            return {}

    def do_GET(self):
        u = urllib.parse.urlsplit(self.path)
        q = urllib.parse.parse_qs(u.query)
        p = u.path
        if p in ("/", "/index.html"):
            with open(os.path.join(QUI, "index.html"), "rb") as f:
                pagina = f.read().replace(b"{{VERSIONE}}", VERSIONE.encode())
            return self.rispondi(200, pagina, "text/html; charset=utf-8")
        if p in ("/icona.png", "/apple-touch-icon.png", "/apple-touch-icon-precomposed.png"):
            return self.rispondi(200, ICONA, "image/png")
        if p == "/manifest.json":
            return self.rispondi(200, MANIFEST, "application/manifest+json")
        if p == "/salute":
            ok = os.path.isdir(FOTO) and os.access(FOTO, os.W_OK)
            return self.rispondi(200 if ok else 503, "ok" if ok else "cartella foto non scrivibile", "text/plain")
        if p == "/api/controlla":
            nome = pulisci_nome((q.get("nome") or [""])[0])
            if not nome:
                return self.errore("Nome non valido: niente / \\ : * ? \" < > |, niente CON/NUL, al massimo 80 caratteri.")
            reale = trova_cartella(nome) or nome
            info = ultima_foto(reale)
            gia, quanti = info or (0, 0)
            return self.rispondi(200, {"ok": True, "nome": reale, "esiste": info is not None,
                                       "ultima": gia, "quanti": quanti, "cartella": f"{MOSTRA}/{reale}",
                                       "proposta": nome_libero(reale) if gia else None})
        m = re.fullmatch(r"/api/foto/([0-9a-f]{12})/(\d{1,4})", p)
        if m:  # quanto e' gia' arrivato di un file (per riprendere dopo un calo di linea)
            s = sessioni.get(m.group(1))
            if not s:
                return self.errore("Invio non trovato.", 404)
            n = int(m.group(2))
            if n in s["ricevute"]:
                return self.rispondi(200, {"ok": True, "ricevuti": s["ricevute"][n]["dimensione"], "completo": True})
            parte = os.path.join(ARRIVO, s["id"], f"{n:04d}.parte")
            return self.rispondi(200, {"ok": True, "ricevuti": os.path.getsize(parte) if os.path.exists(parte) else 0,
                                       "completo": False})
        if p.startswith("/api/stato/"):
            sid = p.rsplit("/", 1)[1]
            s = sessioni.get(sid)
            if s:
                return self.rispondi(200, {"ok": True, **riassunto(s)})
            with lock:
                for u in ultimi:
                    if u["id"] == sid:
                        return self.rispondi(200, {"ok": True, **u})
            return self.errore("Invio non trovato.", 404)
        if p == "/api/ultimi":
            with lock:
                return self.rispondi(200, {"ok": True, "ultimi": ultimi[:5]})
        self.errore("Pagina non trovata", 404)

    def do_POST(self):
        p = urllib.parse.urlsplit(self.path).path
        if p == "/api/sessione":
            d = self.leggi_json()
            nome = pulisci_nome(d.get("nome"))
            modo = d.get("modo")
            try:
                totale = int(d.get("totale") or 0)
            except (TypeError, ValueError):
                totale = 0
            if not nome:
                return self.errore("Nome non valido.")
            if modo not in ("nuova", "coda"):
                return self.errore("Modo non valido.")
            if not 1 <= totale <= MAX_FOTO:
                return self.errore(f"Da 1 a {MAX_FOTO} file per volta.")
            nome = trova_cartella(nome) or nome
            info = ultima_foto(nome)
            if modo == "nuova" and info and info[0]:
                return self.errore("La cartella esiste già con delle foto: scegli «Aggiungi».", 409)
            sid = uuid.uuid4().hex[:12]
            os.makedirs(os.path.join(ARRIVO, sid))
            s = {"id": sid, "nome": nome, "modo": modo, "totale": totale, "ricevute": {},
                 "stato": "caricamento", "fatte": 0, "nomi": [], "errori": [],
                 "senza_data": 0, "video": 0, "doppioni": 0, "dettaglio": "",
                 "cartella": f"{MOSTRA}/{nome}", "messaggio": "", "creata": time.time()}
            sessioni[sid] = s
            salva(s)
            log(f"nuovo invio {sid}: «{nome}», {totale} file, {modo}")
            return self.rispondi(200, {"ok": True, "id": sid})
        m = re.fullmatch(r"/api/archivia/([0-9a-f]{12})", p)
        if m:
            s = sessioni.get(m.group(1))
            if not s:
                return self.errore("Invio non trovato.", 404)
            if s["stato"] != "caricamento":
                return self.rispondi(200, {"ok": True})
            if len(s["ricevute"]) != s["totale"]:
                return self.errore(f"Arrivati {len(s['ricevute'])} file su {s['totale']}.")
            s["stato"] = "in coda"
            salva(s)
            coda.put(s["id"])
            return self.rispondi(200, {"ok": True})
        self.errore("Pagina non trovata", 404)

    def do_PUT(self):
        """Un pezzo di file: /api/foto/<id>/<n>?da=<posizione>&totale=<dimensione del file>.
        I pezzi si accodano in <n>.parte; quando il file e' completo diventa <n>."""
        u = urllib.parse.urlsplit(self.path)
        m = re.fullmatch(r"/api/foto/([0-9a-f]{12})/(\d{1,4})", u.path)
        if not m:
            return self.errore("Pagina non trovata", 404)
        q = urllib.parse.parse_qs(u.query)
        s = sessioni.get(m.group(1))
        n = int(m.group(2))
        if not s or s["stato"] != "caricamento":
            return self.errore("Invio non trovato o già chiuso.", 404)
        if not 0 <= n < s["totale"]:
            return self.errore("Numero di file fuori dall'invio.")
        try:
            da = int((q.get("da") or ["0"])[0])
            dimensione = int((q.get("totale") or ["0"])[0])
            lunghezza = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            return self.errore("Richiesta non valida.")
        if not 0 < dimensione <= MAX_FILE_MB * 1024 ** 2:
            return self.errore(f"File vuoto o più grande di {MAX_FILE_MB} MB.", 413)
        if n in s["ricevute"]:
            return self.rispondi(200, {"ok": True, "ricevuti": dimensione, "completo": True})
        if not 0 < lunghezza <= PEZZO_MAX or da + lunghezza > dimensione:
            return self.errore("Pezzo non valido.")
        if shutil.disk_usage(ARRIVO).free < lunghezza + MIN_LIBERO_GB * 1024 ** 3:
            return self.errore("Spazio quasi finito sul disco delle app del NAS: invio fermato.", 507)
        chiave = (s["id"], n)
        with lock:
            if chiave in in_scrittura:  # la richiesta precedente sta ancora arrivando
                occupato = True
            else:
                in_scrittura.add(chiave)
                occupato = False
        parte = os.path.join(ARRIVO, s["id"], f"{n:04d}.parte")
        if occupato:
            return self.errore("occupato", 409, ricevuti=os.path.getsize(parte) if os.path.exists(parte) else 0)
        try:
            gia = os.path.getsize(parte) if os.path.exists(parte) else 0
            if da != gia:  # la pagina riparte dal punto giusto
                return self.errore("posizione", 409, ricevuti=gia)
            resto = lunghezza
            with open(parte, "ab") as f:
                try:
                    while resto:
                        blocco = self.rfile.read(min(resto, 1024 * 1024))
                        if not blocco:
                            break
                        f.write(blocco)
                        resto -= len(blocco)
                except OSError:
                    pass  # linea caduta: quello che e' arrivato resta, si riprende da li'
            ricevuti = os.path.getsize(parte)
            if resto:
                self.close_connection = True
                return self.errore("Caricamento interrotto.", 400, ricevuti=ricevuti)
            completo = ricevuti == dimensione
            if completo:
                percorso = os.path.join(ARRIVO, s["id"], f"{n:04d}")
                os.replace(parte, percorso)
                nome_file = urllib.parse.unquote(self.headers.get("X-Nome-File") or f"foto{n}")[:200]
                try:
                    modifica = int(self.headers.get("X-Ultima-Modifica") or 0)
                except ValueError:
                    modifica = 0
                with lock:
                    s["ricevute"][n] = {"percorso": percorso, "nome_file": nome_file, "modifica": modifica,
                                        "dimensione": dimensione}
                salva(s)
            self.rispondi(200, {"ok": True, "ricevuti": ricevuti, "completo": completo,
                                "arrivati": len(s["ricevute"])})
        finally:
            with lock:
                in_scrittura.discard(chiave)


def main():
    os.makedirs(ARRIVO, exist_ok=True)
    os.makedirs(IMPRONTE, exist_ok=True)
    ricarica_sessioni()
    threading.Thread(target=lavora, daemon=True).start()
    threading.Thread(target=pulizia, daemon=True).start()
    srv = ThreadingHTTPServer(("0.0.0.0", PORTA), Gestore)
    srv.daemon_threads = True
    log(f"Archivio foto {VERSIONE} in ascolto sulla porta {PORTA}; foto in {FOTO}; Telegram "
        + ("attivo" if TOKEN and CHAT_ID and "INCOLLA" not in TOKEN else "spento"))
    srv.serve_forever()


if __name__ == "__main__":
    main()
