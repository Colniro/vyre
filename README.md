# Vyre

Ein Browser für Windows, der so wenig Arbeitsspeicher wie möglich braucht. Webseiten stellt
WebView2 dar (Chromium, in Windows 11 schon enthalten), alles andere zeichnet Vyre selbst.

## Was Vyre gegen Speicherverbrauch tut

- **Keine Seite offen, keine Engine**: Neuer Tab, Verlauf, Downloads, Passwörter und Einstellungen
  sind keine Webseiten. WebView2 startet mit der ersten Webseite und endet, sobald alle Tabs schlafen.
- **Tabs schlafen schnell**: Nach 30 Sekunden im Hintergrund wird die Seite entladen (einstellbar).
  Adresse, Titel, Vor/Zurück und Scrollposition bleiben, ein Klick lädt sie neu. Ton, laufende
  Downloads und angefangene Eingaben halten einen Tab wach. Ist das Fenster minimiert, schläft nach
  der vierfachen Zeit auch der sichtbare Tab.
- **Im Hintergrund geöffnete Tabs** und die der letzten Sitzung laden erst beim Anklicken.
- **Oberfläche ohne Grafikkarte**: Direct2D im Software-Modus, gezeichnet wird nur bei Änderungen.
- **Hilfsprozesse** bauen die Filterlisten und laden Updates; ihr Speicher ist danach sicher frei.
- **Grafikkarte für Webseiten aus** (Einstellungen) spart noch mehr, Videos rechnet dann der Prozessor.

Wie viel gerade belegt ist, steht oben in den Einstellungen.

## Installieren

`vyre-setup.exe` gibt es unter [Releases](https://github.com/Colniro/vyre/releases/latest), ohne
Adminrechte. Vyre schaut höchstens einmal am Tag nach Updates und fragt vor dem Installieren.

## Entwickeln

```
cargo run --profile fast -- [adresse oder suchbegriff]
cargo test --profile fast
```

Release: `powershell -File scripts\release.ps1 [-Notes "Was ist neu"] [-Publish]` (braucht Inno Setup 6).

## Tasten

| Taste | Wirkung |
|---|---|
| Strg+L, F6 | Adressleiste |
| F5, Strg+R | Neu laden |
| Alt+← / Alt+→ | Zurück / Vor |
| Strg+T, Strg+W, Strg+Umschalt+T | Tab öffnen, schließen, wieder öffnen |
| Strg+Tab, Strg+1 … 9 | Tab wechseln |
| Strg+B | Seitenleiste: fest ↔ beim Hovern |
| Strg+D | In „Main“ anpinnen / lösen |
| Strg+H, Strg+J | Verlauf, Downloads |
| Strg+Umschalt+N | Privates Fenster |
| Strg+Umschalt+Z | Aktiven Tab sofort schlafen legen |
| Strg+F, F12 | Suchen in der Seite, Entwicklerwerkzeuge (von WebView2) |

Rechtsklick auf Tabs und Favoriten öffnet ein Menü, Ziehen sortiert Tabs um.

Seitenleiste: Oben steht der Abschnitt „Main“ (Name per Rechtsklick änderbar) mit den angepinnten
Seiten, die wie normale Tabs aussehen; ohne offenen Tab sind sie blass. Einen Tab hineinziehen pinnt
ihn an, herausziehen löst ihn. Darunter liegen farbige Gruppen (Rechtsklick auf einen Tab → „Zu
neuer Gruppe“); ein Klick auf den Kopf klappt sie zu, Rechtsklick ändert Name und Farbe. Im
Hover-Modus fährt die Leiste aus, wenn die Maus kurz in den linken 24 Pixeln bleibt. !Bangs wie `!w`, `!yt`
oder `!gh` löst Vyre lokal auf (Liste in `src/search.rs`).

## Passwörter und Datenschutz

- Jedes Passwort ist einzeln mit Windows DPAPI verschlüsselt. Ein Klick in ein Login-Feld zeigt die
  Konten für genau diese Seite; sie bekommt das Passwort erst nach deiner Auswahl. Import aus Chrome,
  Edge, Brave, Firefox, Zen oder CSV.
- Werbeblocker mit Braves [adblock-rust](https://github.com/brave/adblock-rust) und den Listen von
  uBlock Origin. Das Schild in der Adressleiste schaltet ihn pro Seite um.
- Nur HTTPS mit Warnseite, strenger Tracking-Schutz, Schutz vor Fingerprinting, keine Popups ohne Klick.
- Crash-Berichte, SmartScreen, Sync und Autofill von WebView2 sind aus. Was es darüber hinaus selbst
  sendet, lässt sich von außen nicht garantiert abstellen.

## Daten

Alles liegt in `%LOCALAPPDATA%\Vyre`, die Einstellungen in `einstellungen.txt`. Den Ordner `Profil`
(Servo) aus Versionen bis 0.16 benutzt Vyre nicht mehr.

## Aufbau

`app.rs` Fenster, Tabs, Schlafen · `view.rs` Layout und Zeichnen · `paint.rs` Direct2D · `pages.rs` eigene
Seiten · `edge.rs` WebView2 · `blocker.rs` Werbeblocker · `vault.rs`, `pwfill.rs`, `importer.rs`
Passwörter · `fetch.rs`, `update.rs` Netz-Hilfsprozess und Updates

## Lizenz

MIT oder Apache-2.0, nach Wahl ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)).
