# Archivio foto

Piccola web app per il NAS di casa: dall'iPhone (pagina aggiunta alla schermata Home) si sceglie un nome e
le foto/i video dal rullino, e il NAS li archivia in `Archivio/Foto/<nome>/`:

- ordinati per data di scatto, rinominati `<nome>_001.jpg`, `<nome>_002.mp4`…
- foto in JPEG (HEIC, RAW/ProRAW, PNG… convertiti; i JPEG copiati identici), con EXIF e orientamento
- video in MP4 H.264 + AAC, compatibili con tutto (HDR portato a colori normali, al massimo Full HD)
- cartella già esistente: si sceglie se aggiungere (i file già archiviati vengono saltati) o creare «<nome> (2)»
- invio a pezzi con ripresa (va bene anche in rete cellulare), 3 file in parallelo, schermo tenuto acceso
- se il container si riavvia, la conversione riprende da dove era arrivata
- messaggio Telegram a fine lavoro

## Come funziona l'aggiornamento

A ogni modifica di questo repository (e ogni lunedì) GitHub Actions costruisce l'immagine
`ghcr.io/matteolik/archivio-foto:latest`. Sul NAS Diun vede la versione nuova e il bot la installa da solo.

Il compose da usare sul NAS è in `docker-compose.esempio.yaml`. Token e chat ID Telegram vanno scritti
solo lì, sul NAS: mai in questo repository.
