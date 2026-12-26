"""Drives the real page in a browser against the real program (test-only Python).

    pip install playwright && playwright install chromium
    python3 tests/tools/page_test.py target/release/archivio-foto [chromium|webkit]
"""
import os, pathlib, socket, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

BIN = os.path.abspath(sys.argv[1])
BROWSER = sys.argv[2] if len(sys.argv) > 2 else "chromium"
JPEG = (pathlib.Path(__file__).parent.parent / "fixtures/a_jpeg_orient6.jpg").read_bytes()

# Dropped folders as the browser hands them over; `null` is a file it cannot read.
DROP = """folders => {
  const file = n => ({ isFile: true, isDirectory: false, file: (ok, ko) => n === null
    ? ko(new DOMException('unreadable', 'NotReadableError'))
    : ok(new File([new Uint8Array(2000)], n, { type: 'image/jpeg' })) });
  const folder = names => ({ isFile: false, isDirectory: true, createReader: () => {
    let given = false;
    return { readEntries: ok => { ok(given ? [] : names.map(file)); given = true; } };
  } });
  const event = new Event('drop', { bubbles: true, cancelable: true });
  event.dataTransfer = { items: folders.map(f => ({ webkitGetAsEntry: () => folder(f) })), files: [] };
  document.dispatchEvent(event);
}"""


def photo(name, n):
    return {"name": name, "mimeType": "image/jpeg", "buffer": JPEG + bytes([n])}


def archive(page, name, photos):
    """What a person does: name, photos, Archivia, and «Aggiungi» if the folder exists. Returns the result."""
    page.fill("#nome", name)
    page.set_input_files("#foto", photos)
    page.click("#archivia")
    page.wait_for_selector("#domanda:not(.nascosto), #esito:not(.nascosto)")
    if page.is_visible("#inCoda"):
        page.click("#inCoda")
    page.wait_for_selector("#esito:not(.nascosto)")
    return page.inner_text("#testoEsito")


def test_archive_and_result(page):
    text = archive(page, "Roma", [photo("IMG_1.jpg", 1), photo("IMG_2.jpg", 2)])
    assert text.startswith("✓ Archiviate"), text
    assert "2 foto in «Roma»" in text, text


def test_unreadable_dropped_file_leaves_the_others(page):
    page.evaluate(DROP, [["a.jpg", "b.jpg"], [None, "c.jpg", "d.jpg"], ["e.jpg", "f.jpg"]])
    page.wait_for_function("!/Lettura/.test(document.querySelector('#scelte').textContent)")
    assert "6 file scelti" in page.inner_text("#scelte"), page.inner_text("#scelte")
    assert "1 file non leggibile" in page.inner_text("#avviso"), page.inner_text("#avviso")


def test_nothing_new_is_not_called_archived(page):
    photos = [photo(f"IMG_{n}.jpg", n) for n in range(1, 8)]
    archive(page, "Roma", photos)
    page.click("#nuovo")
    text = archive(page, "Roma", photos)
    assert text.startswith("✓ Erano già in archivio"), text
    # The message shows five of them; the rest is one tap away and does not push the button down.
    assert "IMG_7.jpg = Roma_007.jpg" not in text, text
    page.click("#testoEsito summary")
    text = page.inner_text("#testoEsito")
    assert "IMG_7.jpg = Roma_007.jpg" in text, text


def test_nothing_archived_is_not_called_archived(page):
    text = archive(page, "Roma", [{"name": "note.txt", "mimeType": "text/plain", "buffer": b"no photo here\n" * 100}])
    assert text.startswith("Nessun file archiviato"), text
    assert "note.txt" in text, text


def file_requests(page):
    """Requests about single files, in order, as `PUT 0` or `GET 1`."""
    seen = []
    page.on("request", lambda r: "/api/foto/" in r.url and seen.append(f"{r.method} {r.url.split('/')[-1].split('?')[0]}"))
    return seen


def test_new_photos_take_one_request_each(page):
    seen = file_requests(page)
    archive(page, "Roma", [photo(f"IMG_{n}.jpg", n) for n in range(3)])
    assert sorted(seen) == ["PUT 0", "PUT 1", "PUT 2"], seen


def test_interrupted_upload_sends_only_what_is_missing(page):
    photos = [photo("IMG_1.jpg", 1), photo("IMG_2.jpg", 2)]
    # The page was closed after the first photo.
    page.evaluate("""async size => {
      const s = await (await fetch('/api/sessione', { method: 'POST', body: JSON.stringify({ nome: 'Roma', modo: 'nuova', totale: 2 }) })).json();
      localStorage.setItem('archivioFotoInvio', s.id);
      localStorage.setItem('archivioFotoElenco', JSON.stringify({ id: s.id, nome: 'Roma', elenco: [['IMG_1.jpg', size], ['IMG_2.jpg', size]] }));
    }""", len(JPEG) + 1)
    page.evaluate("""async bytes => {
      const id = localStorage.getItem('archivioFotoInvio');
      await fetch(`/api/foto/${id}/0?da=0&totale=${bytes.length}`, { method: 'PUT', body: new Uint8Array(bytes), headers: { 'X-Nome-File': 'IMG_1.jpg' } });
    }""", list(photos[0]["buffer"]))
    page.reload()
    page.wait_for_selector("#ripresa:not(.nascosto)")
    assert "1 di 2 file sono già sul NAS" in page.inner_text("#testoRipresa"), page.inner_text("#testoRipresa")
    seen = file_requests(page)
    page.set_input_files("#foto", photos)
    page.click("#archivia")
    page.wait_for_selector("#esito:not(.nascosto)")
    text = page.inner_text("#testoEsito")
    assert text.startswith("✓ Archiviate") and "2 foto in «Roma»" in text, text
    assert "PUT 0" not in seen and seen.count("PUT 1") == 1, seen


def main():
    failed = 0
    tests = [f for n, f in globals().items() if n.startswith("test_")]
    with sync_playwright() as p:
        browser = getattr(p, BROWSER).launch()
        for test in tests:
            with tempfile.TemporaryDirectory() as root, socket.socket() as probe:
                probe.bind(("127.0.0.1", 0)); port = probe.getsockname()[1]; probe.close()
                os.mkdir(f"{root}/foto")
                env = dict(os.environ, CARTELLA_FOTO=f"{root}/foto", CARTELLA_ARRIVO=f"{root}/arrivo", PORTA=str(port),
                           MIN_LIBERO_GB="0", TZ="Europe/Rome")
                server = subprocess.Popen([BIN], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                context = browser.new_context(viewport={"width": 390, "height": 844})
                page = context.new_page(); page.set_default_timeout(15000)
                errors = []; page.on("pageerror", lambda e: errors.append(str(e)))
                try:
                    for _ in range(100):
                        try: socket.create_connection(("127.0.0.1", port), 0.2).close(); break
                        except OSError: time.sleep(0.05)
                    page.goto(f"http://127.0.0.1:{port}/")
                    test(page)
                    assert not errors, errors
                    print("ok  ", test.__name__)
                except Exception as e:
                    failed += 1; print("FAIL", test.__name__, "-", str(e).split("\n")[0][:300])
                finally:
                    context.close(); server.kill(); server.wait()
        browser.close()
    print(f"{len(tests) - failed} of {len(tests)} passed ({BROWSER})")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
