//! End-to-end tests: the real binary on temporary folders, driven over HTTP like the page does.
//! Media tests need vips, LibRaw (raw-identify, dcraw_emu), ExifTool and FFmpeg on the PATH;
//! they are skipped (with a message) when the tools are missing.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn tools_available() -> bool {
    [
        "vips",
        "vipsheader",
        "raw-identify",
        "dcraw_emu",
        "exiftool",
        "ffmpeg",
        "ffprobe",
    ]
    .iter()
    .all(|t| {
        Command::new("sh")
            .args(["-c", &format!("command -v {t}")])
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("free port")
}

struct Server {
    child: Child,
    port: u16,
    root: PathBuf,
    env: Vec<(String, String)>,
}

impl Server {
    fn start(root: &Path, extra: &[(&str, &str)]) -> Server {
        let mut env: Vec<(String, String)> = vec![
            (
                "CARTELLA_FOTO".into(),
                root.join("foto").display().to_string(),
            ),
            (
                "CARTELLA_ARRIVO".into(),
                root.join("arrivo").display().to_string(),
            ),
            ("MIN_LIBERO_GB".into(), "0".into()),
            ("VERSIONE".into(), "test".into()),
            ("TZ".into(), "Europe/Rome".into()),
        ];
        for (k, v) in extra {
            env.retain(|(ek, _)| ek != k);
            env.push((k.to_string(), v.to_string()));
        }
        std::fs::create_dir_all(root.join("foto")).expect("mkdir");
        Self::spawn(root.to_path_buf(), env)
    }

    fn spawn(root: PathBuf, env: Vec<(String, String)>) -> Server {
        let port = free_port();
        let child = Command::new(env!("CARGO_BIN_EXE_archivio-foto"))
            .envs(env.iter().cloned())
            .env("PORTA", port.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("server starts");
        let s = Server {
            child,
            port,
            root,
            env,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return s;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("server did not start");
    }

    /// Hard kill (like a crash or OOM), then start again on the same folders.
    fn crash_and_restart(mut self) -> Server {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let (root, env) = (self.root.clone(), self.env.clone());
        Server::spawn(root, env)
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }

    fn photos(&self) -> PathBuf {
        self.root.join("foto")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn call(
    method: reqwest::Method,
    url: &str,
    body: Option<Vec<u8>>,
    headers: &[(&str, &str)],
) -> (u16, Value) {
    let client = reqwest::Client::new();
    let mut r = client.request(method, url);
    for (k, v) in headers {
        r = r.header(*k, *v);
    }
    if let Some(b) = body {
        r = r.body(b);
    }
    let resp = r.send().await.expect("request");
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

async fn get(s: &Server, path: &str) -> (u16, Value) {
    call(reqwest::Method::GET, &s.url(path), None, &[]).await
}

async fn new_session(s: &Server, name: &str, mode: &str, total: usize) -> (u16, Value) {
    let body = json!({ "nome": name, "modo": mode, "totale": total })
        .to_string()
        .into_bytes();
    call(
        reqwest::Method::POST,
        &s.url("/api/sessione"),
        Some(body),
        &[("content-type", "application/json")],
    )
    .await
}

/// Uploads a file in pieces, resuming from the server's position like the page.
async fn upload(s: &Server, id: &str, n: usize, file: &Path, piece: usize) {
    let data = std::fs::read(file).expect("fixture");
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("x")
        .to_string();
    let (_, pos) = get(s, &format!("/api/foto/{id}/{n}")).await;
    let mut from = pos["ricevuti"].as_u64().unwrap_or(0) as usize;
    loop {
        let to = (from + piece).min(data.len());
        let (code, r) = call(
            reqwest::Method::PUT,
            &s.url(&format!(
                "/api/foto/{id}/{n}?da={from}&totale={}",
                data.len()
            )),
            Some(data[from..to].to_vec()),
            &[("x-nome-file", &name), ("x-ultima-modifica", "0")],
        )
        .await;
        if code == 409 {
            from = r["ricevuti"].as_u64().unwrap_or(0) as usize;
            continue;
        }
        assert_eq!(code, 200, "{r}");
        from = r["ricevuti"].as_u64().unwrap_or(0) as usize;
        if r["completo"] == json!(true) {
            return;
        }
    }
}

async fn archive_and_wait(s: &Server, id: &str) -> Value {
    let (code, r) = call(
        reqwest::Method::POST,
        &s.url(&format!("/api/archivia/{id}")),
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200, "{r}");
    wait(s, id).await
}

async fn wait(s: &Server, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let (_, st) = get(s, &format!("/api/stato/{id}")).await;
        if st["stato"] == "fatto" || st["stato"] == "errore" {
            return st;
        }
        assert!(Instant::now() < deadline, "timeout: {st}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(FIXTURES).join(name)
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn exif_tag(path: &Path, tag: &str) -> String {
    let out = Command::new("exiftool")
        .args(["-s", "-s", "-s", "-n", &format!("-{tag}")])
        .arg(path)
        .output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

#[tokio::test]
async fn validations_and_errors_match_1_5_0() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = Server::start(dir.path(), &[("MAX_FILE_MB", "1"), ("MAX_FOTO", "10")]);

    let (code, r) = get(&s, "/api/controlla?nome=CON").await;
    assert_eq!((code, r["ok"].clone()), (400, json!(false)));
    assert!(r["errore"]
        .as_str()
        .unwrap_or("")
        .starts_with("Nome non valido"));
    let (code, r) = get(&s, "/api/controlla?nome=Nuova%20gita").await;
    assert_eq!(code, 200);
    assert_eq!(
        r,
        json!({"ok": true, "nome": "Nuova gita", "esiste": false, "ultima": 0, "quanti": 0,
        "cartella": "Archivio/Foto/Nuova gita", "proposta": null})
    );

    let body = json!({"nome": "X", "modo": "nuova", "totale": "abc"})
        .to_string()
        .into_bytes();
    let (code, r) = call(
        reqwest::Method::POST,
        &s.url("/api/sessione"),
        Some(body),
        &[],
    )
    .await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (400, Some("Da 1 a 10 file per volta."))
    );
    let (code, r) = call(
        reqwest::Method::POST,
        &s.url("/api/sessione"),
        Some(b"[1,2]".to_vec()),
        &[],
    )
    .await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (400, Some("Nome non valido."))
    );
    let (code, r) = new_session(&s, "X", "boh", 1).await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (400, Some("Modo non valido."))
    );

    let (_, r) = new_session(&s, "Limiti", "nuova", 2).await;
    let id = r["id"].as_str().expect("id").to_string();
    assert_eq!(id.len(), 12);
    let put = |q: String, body: Vec<u8>| {
        let url = s.url(&format!("/api/foto/{id}/{q}"));
        async move { call(reqwest::Method::PUT, &url, Some(body), &[]).await }
    };
    let (code, r) = put("0?da=0&totale=2000000".into(), vec![0; 10]).await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (413, Some("File vuoto o più grande di 1 MB."))
    );
    let (code, _) = put("5?da=0&totale=10".into(), vec![0; 10]).await;
    assert_eq!(code, 400);
    let (code, r) = put("0?da=x&totale=10".into(), vec![0; 10]).await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (400, Some("Richiesta non valida."))
    );
    let (code, r) = put("0?da=5&totale=10".into(), vec![0; 5]).await;
    assert_eq!(
        (code, r["errore"].as_str(), r["ricevuti"].as_u64()),
        (409, Some("posizione"), Some(0))
    );
    let (code, r) = put("0?da=0&totale=10".into(), vec![0; 4]).await;
    assert_eq!(
        (code, r["completo"].clone(), r["ricevuti"].as_u64()),
        (200, json!(false), Some(4))
    );
    let (code, r) = call(
        reqwest::Method::POST,
        &s.url(&format!("/api/archivia/{id}")),
        None,
        &[],
    )
    .await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (400, Some("Arrivati 0 file su 2."))
    );

    let (code, r) = get(&s, "/api/stato/000000000000").await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (404, Some("Invio non trovato."))
    );
    let (code, r) = get(&s, "/non/esiste").await;
    assert_eq!(
        (code, r["errore"].as_str()),
        (404, Some("Pagina non trovata"))
    );
    let (code, _) = call(reqwest::Method::POST, &s.url("/"), None, &[]).await;
    assert_eq!(code, 404);

    let page = reqwest::get(s.url("/")).await.expect("page");
    assert_eq!(page.headers()["cache-control"], "no-store");
    let html = page.text().await.unwrap_or_default();
    assert!(html.contains("Archivio foto test") && html.contains("Number(\"3\")"));
    let (code, _) = get(&s, "/salute").await;
    assert_eq!(code, 200);
    let icon = reqwest::get(s.url("/icona.png")).await.expect("icon");
    assert_eq!(icon.headers()["content-type"], "image/png");

    // Healthcheck subcommand used by Docker.
    let health = Command::new(env!("CARGO_BIN_EXE_archivio-foto"))
        .arg("health")
        .env("PORTA", s.port.to_string())
        .status()
        .expect("health");
    assert!(health.success());
}

#[tokio::test]
async fn no_space_left_stops_uploads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = Server::start(dir.path(), &[("MIN_LIBERO_GB", "1000000")]);
    let (_, r) = new_session(&s, "Spazio", "nuova", 1).await;
    let id = r["id"].as_str().expect("id");
    let (code, r) = call(
        reqwest::Method::PUT,
        &s.url(&format!("/api/foto/{id}/0?da=0&totale=10")),
        Some(vec![0; 10]),
        &[],
    )
    .await;
    assert_eq!(code, 507, "{r}");
}

#[tokio::test]
async fn concurrent_chunks_of_the_same_file_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = Server::start(dir.path(), &[]);
    let (_, r) = new_session(&s, "Gara", "nuova", 1).await;
    let id = r["id"].as_str().expect("id").to_string();
    // A slow request: headers and half the body, then silence.
    let mut slow = TcpStream::connect(("127.0.0.1", s.port)).expect("connect");
    write!(
        slow,
        "PUT /api/foto/{id}/0?da=0&totale=100 HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\n"
    )
    .expect("write");
    slow.write_all(&[1u8; 50]).expect("write");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (code, r) = call(
        reqwest::Method::PUT,
        &s.url(&format!("/api/foto/{id}/0?da=0&totale=100")),
        Some(vec![2; 100]),
        &[],
    )
    .await;
    assert_eq!((code, r["errore"].as_str()), (409, Some("occupato")));
    // The connection drops: what arrived stays and the upload resumes from there.
    drop(slow);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, p) = get(&s, &format!("/api/foto/{id}/0")).await;
    assert_eq!(p["ricevuti"].as_u64(), Some(50));
    let (code, r) = call(
        reqwest::Method::PUT,
        &s.url(&format!("/api/foto/{id}/0?da=50&totale=100")),
        Some(vec![3; 50]),
        &[],
    )
    .await;
    assert_eq!((code, r["completo"].clone()), (200, json!(true)));
    let mut buf = Vec::new();
    std::fs::File::open(dir.path().join("arrivo").join(&id).join("0000"))
        .and_then(|mut f| f.read_to_end(&mut buf))
        .expect("received file");
    assert_eq!(buf.len(), 100);
}

#[tokio::test]
async fn archives_every_format_in_order_and_skips_duplicates() {
    if !tools_available() {
        eprintln!("media tools missing: test skipped");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let s = Server::start(dir.path(), &[]);
    let names = [
        "a_jpeg_orient6.jpg",
        "b_foto.heic",
        "c_ruotata.heic",
        "d_trasparente.png",
        "e_animata.gif",
        "f_icc.webp",
        "g_rotta.heic",
        "h_testo.txt",
        "i_proraw.dng",
        "j_hdr_ruotato.MOV",
        "k_clip444.mp4",
        "l_h264_sdr.mp4",
    ];
    let (_, r) = new_session(&s, "Budapest", "nuova", names.len()).await;
    let id = r["id"].as_str().expect("id").to_string();
    for (i, n) in names.iter().enumerate() {
        upload(&s, &id, i, &fixture(n), 64 * 1024).await;
    }
    let st = archive_and_wait(&s, &id).await;
    let msg = st["messaggio"].as_str().unwrap_or("");
    assert!(
        msg.starts_with("📷 Archivio foto: 7 foto e 3 video in «Budapest»"),
        "{msg}"
    );
    assert!(
        msg.contains(
            "⚠️ 2 non archiviati: g_rotta.heic: non è una foto né un video leggibile; h_testo.txt"
        ),
        "{msg}"
    );
    // The two originals that could not be archived are kept, with their names, not deleted.
    assert!(msg.contains("📁 2 originali non archiviati"), "{msg}");
    let kept = dir
        .path()
        .join("arrivo/non-archiviati")
        .join(format!("Budapest - {id}"));
    assert_eq!(listing(&kept), ["g_rotta.heic", "h_testo.txt"]);
    assert!(!dir.path().join("arrivo").join(&id).exists());
    let folder = s.photos().join("Budapest");
    let files = listing(&folder);
    assert_eq!(files.len(), 10, "{files:?}");
    assert!(files
        .iter()
        .all(|f| f.starts_with("Budapest_0") && !f.contains("parziale")));
    // Chronological order (undated files last, like 1.5.0 when the page sends no file date):
    // k (Jul 30) · SDR clip 08:00 local · HEIC 09:00 · rotated HEIC 09:30 · JPEG 10:00:05 · HDR video 10:30 ·
    // WebP 11:00 · then the undated PNG, GIF and DNG (its date sits in IFD0, which 1.5.0 ignored too).
    // Failed files take no number.
    let expected = [
        "001.mp4", "002.mp4", "003.jpg", "004.jpg", "005.jpg", "006.mp4", "007.jpg", "008.jpg",
        "009.jpg", "010.jpg",
    ];
    let got: Vec<String> = files
        .iter()
        .map(|f| f.trim_start_matches("Budapest_").to_string())
        .collect();
    assert_eq!(got, expected);
    // JPEG copied byte for byte.
    let jpeg = folder.join(&files[4]);
    assert_eq!(
        std::fs::read(&jpeg).expect("jpeg"),
        std::fs::read(fixture("a_jpeg_orient6.jpg")).expect("src")
    );
    // HEIC: EXIF date, GPS and orientation 1.
    let heic = folder.join(&files[2]);
    assert_eq!(exif_tag(&heic, "DateTimeOriginal"), "2026:08:02 09:00:00");
    assert!(exif_tag(&heic, "GPSLatitude").starts_with("47.49"));
    assert_eq!(exif_tag(&heic, "Orientation"), "1");
    // RAW: make/model copied, orientation 1.
    assert_eq!(exif_tag(&folder.join(&files[9]), "Model"), "iPhone 15 Pro");
    assert_eq!(exif_tag(&folder.join(&files[9]), "Orientation"), "1");
    let probe = |f: &str, arg: &str| {
        Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                arg,
                "-of",
                "csv=p=0",
            ])
            .arg(folder.join(f))
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    };
    // HDR video: H.264 High 8-bit bt709, Full HD, portrait.
    assert_eq!(
        probe(
            &files[5],
            "stream=codec_name,profile,pix_fmt,width,height,color_transfer"
        ),
        "h264,High,1080,1920,yuv420p,bt709"
    );
    // Compatible SDR clip: remuxed, same size as the original stream.
    assert_eq!(
        probe(&files[1], "stream=codec_name,width,height"),
        "h264,1280,720"
    );

    // Sending the same files again to the same archive: all recognised.
    let again = ["a_jpeg_orient6.jpg", "b_foto.heic", "l_h264_sdr.mp4"];
    let (_, r) = new_session(&s, "budapest", "coda", again.len()).await;
    let id = r["id"].as_str().expect("id").to_string();
    for (i, n) in again.iter().enumerate() {
        upload(&s, &id, i, &fixture(n), 1 << 20).await;
    }
    let st = archive_and_wait(&s, &id).await;
    assert!(
        st["messaggio"]
            .as_str()
            .unwrap_or("")
            .contains("3 già presenti in questo archivio: saltati"),
        "{st}"
    );
    assert_eq!(listing(&folder).len(), 10);

    let (_, recent) = get(&s, "/api/ultimi").await;
    assert_eq!(recent["ultimi"].as_array().map(Vec::len), Some(2));
    let (_, c) = get(&s, "/api/controlla?nome=BUDAPEST").await;
    assert_eq!(
        (
            c["nome"].as_str(),
            c["ultima"].as_u64(),
            c["proposta"].as_str()
        ),
        (Some("Budapest"), Some(10), Some("Budapest (2)"))
    );
}

#[tokio::test]
async fn restart_resumes_uploads_and_conversions() {
    if !tools_available() {
        eprintln!("media tools missing: test skipped");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let s = Server::start(dir.path(), &[("VIDEO_MAX_LATO", "0")]);
    let names = ["b_foto.heic", "j_hdr_ruotato.MOV", "a_jpeg_orient6.jpg"];
    let (_, r) = new_session(&s, "Riavvio", "nuova", names.len()).await;
    let id = r["id"].as_str().expect("id").to_string();
    // Half of the first file, then a crash.
    let data = std::fs::read(fixture(names[0])).expect("fixture");
    call(
        reqwest::Method::PUT,
        &s.url(&format!("/api/foto/{id}/0?da=0&totale={}", data.len())),
        Some(data[..1000].to_vec()),
        &[],
    )
    .await;
    let s = s.crash_and_restart();
    let (_, p) = get(&s, &format!("/api/foto/{id}/0")).await;
    assert_eq!(p["ricevuti"].as_u64(), Some(1000));
    for (i, n) in names.iter().enumerate() {
        upload(&s, &id, i, &fixture(n), 256 * 1024).await;
    }
    let (code, _) = call(
        reqwest::Method::POST,
        &s.url(&format!("/api/archivia/{id}")),
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200);
    // Crash while the video converts.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (_, st) = get(&s, &format!("/api/stato/{id}")).await;
        if st["dettaglio"].as_str().unwrap_or("").starts_with("video") {
            break;
        }
        assert!(
            Instant::now() < deadline && st["stato"] != "fatto",
            "conversion too fast to interrupt: {st}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let s = s.crash_and_restart();
    let st = wait(&s, &id).await;
    let msg = st["messaggio"].as_str().unwrap_or("");
    assert!(
        msg.contains("1 video") && msg.contains("Ripreso dopo un riavvio del NAS"),
        "{msg}"
    );
    let files = listing(&s.photos().join("Riavvio"));
    assert_eq!(
        files,
        vec!["Riavvio_001.jpg", "Riavvio_002.jpg", "Riavvio_003.mp4"]
    );
}

#[tokio::test]
async fn imports_data_from_1_5_0_and_mirrors_it_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let up = root.join("arrivo");
    std::fs::create_dir_all(up.join("impronte")).expect("mkdir");
    std::fs::create_dir_all(root.join("foto/Vecchio")).expect("mkdir");
    std::fs::copy(
        fixture("a_jpeg_orient6.jpg"),
        root.join("foto/Vecchio/Vecchio_001.jpg"),
    )
    .expect("copy");
    // An archive from before fingerprints, a recent list and an upload left half-way by 1.5.0.
    std::fs::write(up.join("ultimi.json"), r#"[{"id": "aaaaaaaaaaaa", "nome": "Vecchio", "modo": "nuova", "stato": "fatto", "totale": 1, "fatte": 1, "nomi": ["Vecchio_001.jpg"], "doppioni": 0, "errori": [], "senza_data": 0, "cartella": "Archivio/Foto/Vecchio", "messaggio": "x", "creata": 1.0, "video": 0, "dettaglio": ""}]"#).expect("write");
    let sid = "bbbbbbbbbbbb";
    std::fs::create_dir_all(up.join(sid)).expect("mkdir");
    let data = std::fs::read(fixture("a_jpeg_orient6.jpg")).expect("fixture");
    std::fs::write(up.join(sid).join("0000.parte"), &data[..2000]).expect("write");
    std::fs::write(
        up.join(sid).join("stato.json"),
        format!(r#"{{"id": "{sid}", "nome": "Vecchio", "modo": "coda", "totale": 1, "ricevute": {{}}, "stato": "caricamento", "fatte": 0, "nomi": [], "errori": [], "senza_data": 0, "video": 0, "doppioni": 0, "dettaglio": "", "cartella": "Archivio/Foto/Vecchio", "messaggio": "", "creata": 2.0}}"#),
    )
    .expect("write");

    let s = Server::start(root, &[]);
    let (_, recent) = get(&s, "/api/ultimi").await;
    assert_eq!(recent["ultimi"][0]["nome"], "Vecchio");
    let (_, p) = get(&s, &format!("/api/foto/{sid}/0")).await;
    assert_eq!(p["ricevuti"].as_u64(), Some(2000));
    upload(&s, sid, 0, &fixture("a_jpeg_orient6.jpg"), 4096).await;
    let st = archive_and_wait(&s, sid).await;
    // The JPEG already in the old archive is learned and recognised.
    assert!(
        st["messaggio"]
            .as_str()
            .unwrap_or("")
            .contains("1 già presenti in questo archivio: saltati"),
        "{st}"
    );
    // Fingerprints are mirrored for a rollback to 1.5.0.
    let mirrored = listing(&up.join("impronte"));
    assert_eq!(mirrored.len(), 1);
    let v: Value = serde_json::from_slice(
        &std::fs::read(up.join("impronte").join(&mirrored[0])).expect("json"),
    )
    .expect("json");
    assert_eq!(v["nome"], "Vecchio");
    assert_eq!(v["impronte"].as_object().map(|m| m.len()), Some(1));
    // The 1.5.0 state file is never deleted while its session exists; the session folder is removed at the end.
    assert!(!up.join(sid).exists());
}

#[tokio::test]
async fn telegram_message_is_sent_without_leaking_the_token() {
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let captured = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().expect("accept");
        conn.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut buf = vec![0u8; 16384];
        let mut got = Vec::new();
        while let Ok(n) = conn.read(&mut buf) {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
            if String::from_utf8_lossy(&got).contains("text=") {
                break;
            }
        }
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
        String::from_utf8_lossy(&got).to_string()
    });
    let api = format!("http://127.0.0.1:{port}");
    let s = Server::start(
        dir.path(),
        &[
            ("TELEGRAM_TOKEN", "123:segreto"),
            ("TELEGRAM_CHAT_ID", "42"),
            ("TELEGRAM_API_URL", &api),
        ],
    );
    let (_, r) = new_session(&s, "Telegram", "nuova", 1).await;
    let id = r["id"].as_str().expect("id").to_string();
    upload(&s, &id, 0, &fixture("a_jpeg_orient6.jpg"), 1 << 20).await;
    archive_and_wait(&s, &id).await;
    let request = captured.join().expect("request");
    assert!(
        request.starts_with("POST /bot123:segreto/sendMessage"),
        "{request}"
    );
    assert!(request.contains("chat_id=42"));
    let text: String =
        form_urlencoded::parse(request.split("\r\n\r\n").nth(1).unwrap_or("").as_bytes())
            .find(|(k, _)| k == "text")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
    assert!(
        text.starts_with(
            "📷 Archivio foto: 1 foto in «Telegram»\nTelegram_001.jpg\nArchivio/Foto/Telegram"
        ),
        "{text}"
    );
}

#[tokio::test]
async fn copy_of_a_failed_file_is_not_skipped_as_duplicate() {
    if !tools_available() {
        eprintln!("media tools missing: test skipped");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let s = Server::start(dir.path(), &[]);
    // Same unreadable content twice, plus one good photo.
    let names = ["g_rotta.heic", "g_rotta.heic", "a_jpeg_orient6.jpg"];
    let (_, r) = new_session(&s, "Copie", "nuova", names.len()).await;
    let id = r["id"].as_str().expect("id").to_string();
    for (i, n) in names.iter().enumerate() {
        upload(&s, &id, i, &fixture(n), 1 << 20).await;
    }
    let st = archive_and_wait(&s, &id).await;
    let msg = st["messaggio"].as_str().unwrap_or("");
    // Before 2.0.3 the second copy counted as a duplicate of the first, which was never archived.
    assert!(!msg.contains("già presenti"), "{msg}");
    assert!(msg.contains("⚠️ 2 non archiviati"), "{msg}");
    assert_eq!(listing(&s.photos().join("Copie")), ["Copie_001.jpg"]);
    let kept = dir
        .path()
        .join("arrivo/non-archiviati")
        .join(format!("Copie - {id}"));
    assert_eq!(listing(&kept), ["g_rotta (2).heic", "g_rotta.heic"]);
}
