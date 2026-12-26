# Guida NAS: passaggio ad Archivio foto 2.0.0 (versione in Rust)

Questa guida è per Matteo. Per te non cambia niente nell'uso: stessa pagina, stessi nomi dei file, stessi messaggi
su Telegram. Cambia il programma che lavora sul NAS: usa meno memoria quando è fermo e regge meglio i riavvii.

Il passaggio non richiede niente da parte tua: il NAS installa la 2.0.0 da solo. Dopo ci sono qualche controllo
e una piccola pulizia facoltativa. Se qualcosa non va, c'è un modo semplice per tornare indietro (in fondo).

## 1. Prima: niente

Il compose di oggi contiene un blocco `healthcheck:` che chiama `python`. Nella versione nuova Python non c'è, ma
l'immagine contiene un piccolo adattatore che risponde a quel controllo: il bot vede l'app verde e non torna
indietro. Puoi togliere il blocco più avanti, con calma (sezione «Pulizia»).

## 2. Il passaggio

Con il tuo ok Claude unisce la versione nuova e GitHub pubblica la **2.0.0**. Il NAS la installa da solo al controllo
delle 6:00, oppure subito con `/aggiorna` su Telegram. Al primo avvio la nuova versione importa da sola i dati di
oggi (archivi recenti, impronte dei doppioni, invii lasciati a metà): non cancella niente.

Conviene farlo quando non stai inviando foto.

## 3. Dopo: cosa controllare

1. In fondo alla pagina c'è scritto **Archivio foto 2.0.0**.
2. "Ultimi archivi" mostra gli stessi archivi di prima.
3. Kuma è verde.
4. Prova con 2–3 foto e un video in una cartella di prova (per esempio "Prova 2.0"): arriva il messaggio su Telegram
   e i file sono in `Archivio/Foto/Prova 2.0`. Poi la cartella si può cancellare.
5. Facoltativo: in Beszel la memoria di `archivio-foto` da fermo dovrebbe essere sui 10 MB (prima circa 40).

## Pulizia (facoltativa, quando vuoi)

1. UGOS → **Docker** → **Progetti** → **archivio-foto** → **Modifica**.
2. Cancella le righe dalla riga `healthcheck:` fino a `start_period: 60s` compresa:
   ```yaml
       healthcheck:
         test: ["CMD", "python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8080/salute', timeout=5)"]
         interval: 30s
         timeout: 10s
         retries: 3
         start_period: 60s
   ```
3. Salva e **ricrea** il Progetto. Dopo un minuto Kuma è verde e il container risulta "healthy".

## Tornare indietro (se qualcosa non va)

1. UGOS → Docker → Progetti → archivio-foto → Modifica.
2. Cambia la riga dell'immagine in:
   ```yaml
       image: ghcr.io/matteolik/archivio-foto:1.5.0
   ```
3. Salva e ricrea. Torna la versione di oggi, con gli stessi archivi e il riconoscimento dei doppioni (la versione
   nuova li tiene aggiornati anche nel formato vecchio). Gli invii che erano in corso in quel momento vanno rifatti.
4. Con l'immagine fissata a `:1.5.0` il NAS non si aggiorna più da solo: per tornare agli aggiornamenti automatici
   rimetti `:latest`.

In alternativa, se l'aggiornamento è appena arrivato, il bot su Telegram ha il pulsante ⏪ per tornare alla versione
precedente.

## Prova di Quick Sync (facoltativa, più avanti)

Il processore del NAS (Intel N100) ha un acceleratore video, Quick Sync, che può convertire i video più in fretta e
con meno lavoro per il processore. La 2.0.0 lo sa usare ma **è spento**: prima va provato sul tuo NAS, perché a volte
la qualità è un po' più bassa a parità di dimensione del file.

La prova si fa con un secondo container separato, che non tocca il tuo archivio:

1. UGOS → Docker → Progetti → **Crea**, nome `archivio-foto-prova`, con il compose che trovi in `docs/BENCHMARK.md`
   (porta 8078, cartella `Archivio/Prova-rust`).
2. Dal Mac copia 2–3 video veri dell'iPhone nella cartella `Archivio/Prova-rust` (un 4K HDR, un video normale, uno
   lungo).
3. UGOS → Docker → Container → `archivio-foto-prova` → **Terminale** → `sh`, e per ogni video scrivi:
   `archivio-benchmark /foto/NOME-DEL-VIDEO.MOV`
4. Mandami quello che esce. Ti dico io se conviene accenderlo; in quel caso basta aggiungere due righe al compose.
5. Alla fine cancella il Progetto `archivio-foto-prova` e la cartella `Archivio/Prova-rust`.

## Da sapere

- Come prima, si tengono solo i JPEG e gli MP4 convertiti: da un RAW o da un video 4K HDR portato a Full HD si perde
  qualche informazione rispetto all'originale. Questa scelta non è cambiata.
- Novità: i video che sono già nel formato giusto (per esempio un video H.264 normale) vengono copiati senza
  riconvertirli, quindi senza perdere qualità.
- Dalla 2.0.3 i file che non si riescono ad archiviare non vengono più cancellati: restano in
  `/volume3/docker/archivio-foto/in-arrivo/non-archiviati/<nome> - <codice>/` con il loro nome originale, per 30
  giorni (`GIORNI_NON_ARCHIVIATI`). Il messaggio su Telegram dice quanti sono e dove.
- Dalla 2.0.3 i video possono passare tutti dalla GPU (`VIDEO_PIPELINE=gpu`). Prima di accenderlo si fa la prova dei
  colori: `archivio-benchmark /foto/<cartella>/<video>.MOV` su 2–3 video HDR veri dell'iPhone. Accanto al video
  compare `confronto-<nome>.mp4` (a sinistra il processore, a destra la GPU): guarda pelle, cielo e luci forti.
  Se va bene, aggiungi `- VIDEO_PIPELINE=gpu` al compose e ricrea il Progetto; nel log deve comparire
  `video pipeline: GPU`.
- Dalla 2.0.7 il NAS tiene per 30 giorni anche gli originali di quello che ha archiviato o saltato come doppione, in
  `/volume3/docker/archivio-foto/in-arrivo/originali/<nome> - <codice>/`. Il nome dice a quale file corrispondono:
  `Roma_001 - IMG_1234.HEIC` è l'originale di `Roma_001.jpg`, `saltato - IMG_1235.HEIC` era già in archivio. Se una foto o
  un video convertito non ti convince, l'originale è lì. Poi si cancellano da soli, e prima se occupano più di un decimo
  dell'SSD. Per cambiare i giorni: `GIORNI_ORIGINALI` nel compose (0 = cancellati subito, come prima).
- Dalla 2.0.7 il messaggio dice quali file sono stati saltati e a quale corrispondono (`IMG_1234.HEIC = Roma_001.jpg`).
- Dalla 2.0.6, se la versione archiviata è incompleta (video con audio illeggibile, WebP animata, dalla
  2.0.7 anche file con più immagini), l'originale finisce
  anch'esso in `non-archiviati/` e il messaggio dice «archiviati solo in parte».
- Dalla 2.0.5 un invio lasciato a metà si può riprendere per 48 ore dall'ultimo file arrivato (`ORE_RIPRESA`). Poi le
  foto arrivate intere vanno in `non-archiviati/` e arriva un messaggio su Telegram.
- Dalla 2.0.5 `/salute` (Kuma) diventa rosso anche se il database non si può scrivere o se sull'SSD restano meno di
  5 GB (`MIN_LIBERO_GB`): in quel caso l'app rifiuta già i nuovi invii.
- La pagina risponde dagli indirizzi IP, da `foto.internal` e da Tailscale. Per un dominio pubblico va aggiunto
  `INDIRIZZI_CONSENTITI=nome.del.dominio` nel compose, altrimenti compare «Indirizzo non autorizzato».
- Le impostazioni facoltative nuove (`VIDEO_ACCELERATION`, `MAX_CONVERSIONS`, `UPLOAD_PARALLEL`) sono commentate nel
  compose di esempio: non serve toccarle.
