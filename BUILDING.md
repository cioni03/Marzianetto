# Build e distribuzione

Il percorso più semplice è **compilare su ciascun sistema** (tre macchine, VM o runner CI). Da macOS non basta `cargo build --target ...` per produrre automaticamente una build Windows o Linux: servono linker, SDK e librerie della piattaforma di destinazione.

Tutti i comandi partono dalla radice del progetto. Conserva `Cargo.lock`; gli script usano `--locked`.

## macOS: `.app` e `.dmg` (Apple Silicon)

Prerequisiti: Rust stabile, Python 3 (3.8+), Xcode Command Line Tools.

```sh
xcode-select --install
cargo test
bash scripts/package-macos.sh
```

Lo script produce app, DMG e `marzianetto-aarch64-apple-darwin.app.zip` (per gli aggiornamenti in-app) in `dist/macos/aarch64-apple-darwin/`. Lo ZIP non sostituisce il DMG per l'installazione manuale.

Apri il DMG e copia `marzianetto.app` in **Applicazioni**. Avvia la copia installata e reinstalla il menu contestuale dalla sua UI, così non rimarrà collegato all'eseguibile di `target/` o al DMG.

### Aggiornamenti in-app

All'avvio la `.app` installata cerca su GitHub una release stabile più recente con lo ZIP della stessa architettura e un digest SHA-256. **Aggiorna** scarica e verifica lo ZIP, poi chiude, sostituisce e riavvia l'app. **Salta questa versione** ricorda solo il tag selezionato. L'aggiornamento richiede una cartella scrivibile, non chiede privilegi elevati e non cambia le regole di Gatekeeper. Windows e Linux non usano questo updater.

Per pubblicare un aggiornamento, avvia il workflow manuale descritto sotto e inserisci una versione nuova, ad esempio `0.1.1`. Non servono token sul client o chiavi dedicate all'updater: la fiducia si basa su GitHub Releases e il digest verifica l'integrità del download.

### Distribuzione pubblica e Gatekeeper

Lo script applica una **firma ad hoc**, adatta al collaudo locale ma non sufficiente per distribuire un'app riconosciuta da Gatekeeper. Per una distribuzione pubblica servono Apple Developer Program, certificato **Developer ID Application**, firma con hardened runtime e notarizzazione. Dopo avere configurato un profilo `notarytool` nel Portachiavi:

```sh
APP="dist/macos/aarch64-apple-darwin/marzianetto.app"
DMG="dist/macos/aarch64-apple-darwin/marzianetto-aarch64-apple-darwin.dmg"
codesign --force --deep --options runtime --timestamp --sign "Developer ID Application: NOME (TEAMID)" "$APP"
STAGE="$(mktemp -d)"
ditto "$APP" "$STAGE/marzianetto.app"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "marzianetto" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"
xcrun notarytool submit "$DMG" --keychain-profile "PROFILO_NOTARIZZAZIONE" --wait
xcrun stapler staple "$DMG"
```

Sostituisci architettura, nome del certificato e profilo con i tuoi valori reali. Non inserire credenziali o certificati privati nel repository.

## Windows: `.exe` e ZIP portabile

Prerequisiti: Rust stabile **MSVC**, Visual Studio Build Tools con **Desktop development with C++** e Windows SDK. Per ARM64 installa anche gli strumenti C++ ARM64.

Da PowerShell:

```powershell
cargo test
powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1
```

Output: `dist/windows/x86_64-pc-windows-msvc/marzianetto.exe` e ZIP con l'eseguibile e la documentazione. Per ARM64:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1 -Target aarch64-pc-windows-msvc
```

L'EXE è portabile; spostalo nella cartella definitiva prima di installare il menu contestuale dalla UI. Su Windows 11 la voce è in **Mostra altre opzioni**. Lo script non crea un installer MSI/Setup. Per un installer puoi aggiungere Inno Setup o WiX; per ridurre gli avvisi SmartScreen serve la firma Authenticode con un certificato appropriato, non basta compilare in release. Verifica la disponibilità del runtime Microsoft Visual C++ sui PC di destinazione.

## Linux: build nativa

Su Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libx11-dev libxrandr-dev libxi-dev libxcursor-dev libxinerama-dev libgl1-mesa-dev libwayland-dev libxkbcommon-dev xdg-desktop-portal xdg-desktop-portal-gtk
cargo build --locked --release
```

L'eseguibile nativo è `target/release/marzianetto`. Per distribuire un binario nativo, compila su una distribuzione con glibc non più recente di quelle che vuoi supportare, oppure usa AppImage.

## Linux: AppImage

Il workflow compila su Ubuntu 22.04 e produce `marzianetto-linux-x86_64.AppImage`, includendo le librerie distribuibili tramite linuxdeploy. Per crearlo manualmente su Linux x64, installa le dipendenze della build nativa più `curl`, `file`, `patchelf` e `desktop-file-utils`, poi esegui `bash scripts/package-linux.sh`. Lo script scarica linuxdeploy dalla sua release `continuous` e richiede accesso alla rete.

Per avviare il download: `chmod +x marzianetto-linux-x86_64.AppImage`, poi apri il file. Se FUSE non è disponibile, usa `./marzianetto-linux-x86_64.AppImage --appimage-extract-and-run`. Servono comunque driver grafici e, per il selettore file, un portale desktop funzionante. Non è una garanzia di compatibilità con ogni distribuzione: la build richiede glibc 2.35 o successiva e non è destinata ad Alpine/musl o Linux ARM64. Sposta il file nella posizione definitiva prima di installare il menu contestuale dall'app.

## Build manuale e release automatica con GitHub Actions

Il workflow [`.github/workflows/build.yml`](.github/workflows/build.yml) compila i pacchetti direttamente sui runner GitHub con cache Cargo (`Swatinem/rust-cache@v2`). **Non devi caricare la tua `.app`, `target/` o `dist/`**: bastano sorgenti, `Cargo.toml`, `Cargo.lock`, script, asset e workflow. `.gitignore` esclude già i file generati.

Vai in **Actions → Build desktop packages → Run workflow**, seleziona `main`, inserisci **version** (ad esempio `0.1.1`) e avvia. I push, i tag e le pull request non avviano la build. La versione viene applicata a `Cargo.toml` e `Cargo.lock` solo sui runner: non devi modificarli, fare un commit di versione o creare un tag a mano. Usa una versione stabile più recente di quelle pubblicate.

| Job | Artefatto |
| --- | --- |
| macOS | `.dmg` e `.app.zip` Apple Silicon (`aarch64-apple-darwin` su `macos-15`) |
| Windows | ZIP portabile con `.exe` x64 e documentazione |
| Linux | `.AppImage` x64 |

Trovi i file anche nella sezione **Artifacts** dell'esecuzione, per 7 giorni. Se tutte e tre le build riescono, il workflow carica i pacchetti in una bozza e poi pubblica automaticamente **marzianetto vVERSIONE** come ultima release. GitHub crea il tag sul commit compilato; non vengono sovrascritte release esistenti. Al prossimo avvio, le app macOS compatibili che includono già l'updater propongono il nuovo aggiornamento.

La versione macOS usa firma ad hoc: **non** è notarizzata ed è solo per Apple Silicon. Le build Windows non sono firmate Authenticode. Per firmare pubblicamente servono certificati/credenziali e un workflow dedicato; non inserirli nei sorgenti. Controlla inoltre disponibilità dei runner, impostazioni Actions del repository e quote/costi del tuo piano GitHub, soprattutto per repository privati.

Sotto il nome dell'app compare solo la versione `X.Y.Z`, incorporata nella build e corrispondente al tag della release. Le build locali usano la versione di `Cargo.toml`. Il DMG macOS contiene solo l'app e il collegamento ad Applicazioni, senza documentazione aggiuntiva.

## Stato delle verifiche

Sul Mac di sviluppo sono verificati i test Rust, Clippy e la creazione di **`.app` e `.dmg` Apple Silicon** con lo script macOS. Windows e Linux vengono verificati dai rispettivi runner GitHub Actions. La firma pubblica/notarizzazione richiede le tue credenziali e non è automatizzata.
