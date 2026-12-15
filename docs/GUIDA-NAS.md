# Guida NAS: passaggio ad Archivio foto 1.6.0 (versione in Rust)

Questa guida è per Matteo. Per te non cambia niente nell'uso: stessa pagina, stessi nomi dei file, stessi messaggi
su Telegram. Cambia il programma che lavora sul NAS: usa meno memoria quando è fermo e regge meglio i riavvii.

Il passaggio è in tre momenti:
1. **prima**: una piccola modifica al compose;
2. **il passaggio**: lo fa Claude, dopo il tuo ok, e il NAS si aggiorna da solo;
3. **dopo**: qualche controllo.

Se qualcosa non va, c'è un modo semplice per tornare indietro (in fondo).

## 1. Prima: togliere il controllo di salute dal compose

Oggi il compose di Archivio foto contiene un blocco `healthcheck:` che usa Python. La nuova versione non contiene
più Python: con quel blocco il NAS penserebbe che l'app non funzioni e il bot tornerebbe indietro dopo 3 minuti.
La nuova immagine ha già il suo controllo, e funziona anche con la versione di oggi: per questo il blocco si può
togliere subito, senza rischi.

1. UGOS → **Docker** → **Progetti** → **archivio-foto** → apri il compose (**Modifica**).
2. Cancella queste righe, dalla riga `healthcheck:` fino a `start_period: 60s` compresa:
   ```yaml
       healthcheck:
         test: ["CMD", "python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8080/salute', timeout=5)"]
         interval: 30s
         timeout: 10s
         retries: 3
         start_period: 60s
   ```
3. Salva e **ricrea** il Progetto.
4. Controlla: dopo un minuto Kuma è verde e in UGOS il container risulta "healthy" (o "in salute").

Il resto del compose non cambia: stesse cartelle, stesso token e chat ID, stessa porta.

## 2. Il passaggio

Quando mi dai l'ok, unisco la versione nuova e GitHub pubblica la **1.6.0**. Il NAS la installa da solo al controllo
delle 6:00, oppure subito con `/aggiorna` su Telegram. Al primo avvio la nuova versione importa da sola i dati di
oggi (archivi recenti, impronte dei doppioni, invii lasciati a metà): non cancella niente.

Conviene farlo quando non stai inviando foto.

## 3. Dopo: cosa controllare

1. In fondo alla pagina c'è scritto **Archivio foto 1.6.0**.
2. "Ultimi archivi" mostra gli stessi archivi di prima.
3. Kuma è verde.
4. Prova con 2–3 foto e un video in una cartella di prova (per esempio "Prova 1.6"): arriva il messaggio su Telegram
   e i file sono in `Archivio/Foto/Prova 1.6`. Poi la cartella si può cancellare.
5. Facoltativo: in Beszel la memoria di `archivio-foto` da fermo dovrebbe essere sui 10 MB (prima circa 40).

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
con meno lavoro per il processore. La 1.6.0 lo sa usare ma **è spento**: prima va provato sul tuo NAS, perché a volte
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
- Le impostazioni facoltative nuove (`VIDEO_ACCELERATION`, `MAX_CONVERSIONS`, `UPLOAD_PARALLEL`) sono commentate nel
  compose di esempio: non serve toccarle.
