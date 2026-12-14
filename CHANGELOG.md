# Changelog

Tutte le versioni di Archivio foto. Numerazione `1.MINORE.CORREZIONE`: si resta alla **1** finché l'app è questa;
**minore** per funzioni nuove, **correzione** per errori corretti. Se un aggiornamento richiede un intervento
a mano sul NAS (compose, cartelle) la versione ha una sezione **Da fare sul NAS**.
A ogni pubblicazione GitHub Actions legge la prima versione qui sotto e crea tag `vX.Y.Z`, Release e immagine
`ghcr.io/matteolik/archivio-foto:X.Y.Z` (e `:latest`). Le Release esistono dalla 1.5.0; le precedenti sono solo qui.

## [1.5.0] – 2026-12-14

### Novità
- Versioni numerate con changelog: ogni aggiornamento ha la sua Release su GitHub e la sua immagine.
- La versione installata si vede in fondo alla pagina e nel log del container.

## [1.4.0] – 2026-12-14

### Novità
- Toccando una miniatura (✕) quel file esce dalla selezione.
- Doppioni riconosciuti anche negli archivi creati prima delle impronte: alla prima aggiunta i JPEG già
  presenti vengono registrati (le foto nate HEIC e i video no: l'originale non c'è più).

### Manutenzione
- Azioni di GitHub aggiornate (checkout v7, buildx v4, login v4, build-push v7).

## [1.3.0] – 2026-12-14

### Da fare sul NAS
- Nuovo compose: immagine `ghcr.io/matteolik/archivio-foto:latest` al posto di `python:3.12-slim`;
  non servono più le cartelle `app` e `lib` (resta solo `in-arrivo`).

### Novità
- Codice su GitHub, immagine costruita da GitHub Actions a ogni modifica e ogni lunedì; il bot la installa da solo.
- Invio a pezzi da 8 MB con ripresa dopo un calo di linea (rete cellulare), 3 file in parallelo,
  schermo tenuto acceso, tempo rimanente.
- Lo stato degli invii è salvato su disco: dopo un riavvio la conversione riprende da dove era arrivata.
- File già archiviati nella stessa cartella riconosciuti e saltati.
- «Esiste già · N file» sotto il nome mentre si scrive; ultimi archivi toccabili per riusarne il nome.

### Correzioni
- Il NAS rifiuta l'invio se sul disco delle app resterebbero meno di 5 GB.
- Nomi senza distinzione tra maiuscole e minuscole; `CON`, `NUL` e simili vietati (Windows).
- Se la cartella si riempie mentre si invia, si usa «<nome> (2)» invece di fallire.
- Il testo «Dopo la spunta…» non resta più bloccato se si chiude il selettore senza scegliere (**Annulla**).
- Le librerie non vengono più scaricate all'avvio: l'app parte anche senza internet.

## [1.2.0] – 2026-12-14
- Cartella già esistente: **Aggiungi a quello esistente**, **Crea un nuovo archivio «<nome> (2)»** o **Annulla**.

## [1.1.0] – 2026-12-13
- Nuova grafica (crema e verde, tema scuro, miniature), icona dell'app blu.
- Trascinamento di file e cartelle dal PC.

## [1.0.0] – 2026-12-13
- Prima versione: foto in JPEG 92 (HEIC, RAW, PNG…), video in MP4 H.264 compatibile con tutto,
  ordine per data di scatto, nomi `<nome>_001.jpg`…, messaggio Telegram.
