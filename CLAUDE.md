# Regole per questo repository (Archivio foto)

- Si scrive in italiano: codice, commenti, messaggi, changelog.
- **Ogni modifica pubblicata è una versione**: aggiungere in cima a `CHANGELOG.md` una sezione
  `## [X.Y.Z] – AAAA-MM-GG` (si resta alla 1: minore = novità, correzione = errori;
  se serve un intervento a mano sul NAS, sezione «Da fare sul NAS»), fare il commit, poi il tag `vX.Y.Z` sullo stesso commit e fare push di commit e tag.
  Il tag fa partire GitHub Actions: immagine `:X.Y.Z` + `:latest` e Release con le note del changelog.
  Mai pubblicare su `main` senza tag di versione.
- Nessuna credenziale nel repository: token e chat ID Telegram stanno solo nel compose sul NAS.
- Prima di pubblicare: provare in locale (server con `CARTELLA_FOTO`/`CARTELLA_ARRIVO`/`PORTA` e pagina con Playwright).
- Scheda del progetto (fuori da qui): `claude/progetti/archivio-foto.md` nel Project "Self Hosting", più una riga in `claude/registro.md`.
