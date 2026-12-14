# Regole per questo repository (Archivio foto)

- Si scrive in italiano: codice, commenti, messaggi, changelog.
- **Ogni modifica pubblicata è una versione** (scelta dell'utente): nello stesso commit aggiungere in cima a
  `CHANGELOG.md` una sezione `## [X.Y.Z] – AAAA-MM-GG` (si resta alla 1: minore = novità, correzione = errori;
  se serve un intervento a mano sul NAS, sezione «Da fare sul NAS»), poi push su `main`.
  GitHub Actions legge la versione dal changelog e crea immagine `:X.Y.Z` + `:latest`, tag `vX.Y.Z` e Release
  con quelle note (automatismo approvato dall'utente il 14/12/2026). Se la versione esiste già si ferma.
  I tag non si creano da qui: il push dei tag da Claude è rifiutato.
- Nessuna credenziale nel repository: token e chat ID Telegram stanno solo nel compose sul NAS.
- Prima di pubblicare: provare in locale (server con `CARTELLA_FOTO`/`CARTELLA_ARRIVO`/`PORTA` e pagina con Playwright).
- Scheda del progetto (fuori da qui): `claude/progetti/archivio-foto.md` nel Project "Self Hosting", più una riga in `claude/registro.md`.
