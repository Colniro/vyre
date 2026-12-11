//! Vyres eigene Seiten (`vyre://…`) als einfache Zeilenlisten. Sie werden direkt im Fenster
//! gezeichnet; dafür läuft keine Browser-Engine.

use url::Url;

use crate::app::{Act, App};
use crate::downloads::{self, State};
use crate::history::ago;
use crate::importer::Source;
use crate::search::ENGINES;
use crate::settings::SidebarMode;

pub const NEW_TAB: &str = "vyre://neuer-tab";
pub const HISTORY: &str = "vyre://verlauf";
pub const DOWNLOADS: &str = "vyre://downloads";
pub const PASSWORDS: &str = "vyre://passwoerter";
pub const SETTINGS: &str = "vyre://einstellungen";
/// Warnung vor einer Seite ohne HTTPS; die Adresse steht in `?u=`.
pub const INSECURE: &str = "vyre://unsicher";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    NewTab,
    History,
    Downloads,
    Passwords,
    Settings,
    Insecure,
}

impl Page {
    /// Die eigene Seite zu einer Adresse; `None` bei Webseiten.
    pub fn of(url: &Url) -> Option<Self> {
        if url.scheme() != "vyre" {
            return None;
        }
        Some(match url.host_str().unwrap_or("") {
            "verlauf" => Page::History,
            "downloads" => Page::Downloads,
            "passwoerter" => Page::Passwords,
            "einstellungen" => Page::Settings,
            "unsicher" => Page::Insecure,
            _ => Page::NewTab,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::NewTab => "Neuer Tab",
            Page::History => "Verlauf",
            Page::Downloads => "Downloads",
            Page::Passwords => "Passwörter",
            Page::Settings => "Einstellungen",
            Page::Insecure => "Keine sichere Verbindung",
        }
    }

    pub fn has_search(self) -> bool {
        matches!(self, Page::History | Page::Passwords)
    }
}

pub struct Button {
    pub label: String,
    pub act: Act,
    /// Hervorgehoben: ausgewählt oder Hauptaktion.
    pub on: bool,
}

impl Button {
    pub fn new(label: &str, act: Act, on: bool) -> Self {
        Self { label: label.into(), act, on }
    }
}

/// Knopf zum endgültigen Löschen: fragt nach dem ersten Klick nach.
fn delete(app: &App, label: &str, act: Act) -> Button {
    let sure = app.confirm.as_ref() == Some(&format!("{act:?}"));
    Button::new(if sure { "Wirklich?" } else { label }, act, sure)
}

#[derive(Default)]
pub struct Row {
    pub title: String,
    pub sub: String,
    pub act: Option<Act>,
    pub buttons: Vec<Button>,
    /// Fortschritt 0..1 als Balken unter der Zeile.
    pub progress: Option<f32>,
}

fn row(title: &str, sub: &str, buttons: Vec<Button>) -> Row {
    Row { title: title.into(), sub: sub.into(), buttons, ..Default::default() }
}

/// Die Adresse aus `vyre://unsicher?u=…`.
pub fn insecure_target(url: &Url) -> Option<String> {
    url.query_pairs().find(|(k, _)| k == "u").map(|(_, v)| v.into_owned())
}

/// Baut die Zeilen einer Seite.
pub fn rows(app: &App, page: Page, url: &Url, filter: &str) -> Vec<Row> {
    match page {
        Page::NewTab => Vec::new(),
        Page::History => history(app, filter),
        Page::Downloads => download_rows(app),
        Page::Passwords => passwords(app, filter),
        Page::Settings => settings(app),
        Page::Insecure => {
            let target = insecure_target(url).unwrap_or_default();
            vec![
                row(&target, "Diese Seite bietet keine verschlüsselte Verbindung (HTTPS) an.", vec![]),
                row(
                    "",
                    "Andere im selben Netz könnten mitlesen, was du dort siehst und eingibst.",
                    vec![
                        Button::new("Neuer Tab", Act::Go(NEW_TAB.into()), true),
                        Button::new("Trotzdem öffnen", Act::AllowHttp(target), false),
                    ],
                ),
            ]
        }
    }
}

fn history(app: &App, filter: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    if filter.is_empty() {
        rows.push(row(
            "Verlauf löschen",
            "",
            vec![
                delete(app, "Letzte Stunde", Act::ClearHistory(Some(3600))),
                delete(app, "Letzter Tag", Act::ClearHistory(Some(86400))),
                delete(app, "Alles", Act::ClearHistory(None)),
            ],
        ));
    }
    for e in app.history.recent(filter, 300) {
        rows.push(Row {
            title: if e.title.is_empty() { e.url.clone() } else { e.title },
            sub: format!("{} · {}", ago(e.last), e.url),
            buttons: vec![Button::new("Löschen", Act::DeleteHistory(e.url.clone()), false)],
            act: Some(Act::Go(e.url)),
            ..Default::default()
        });
    }
    if rows.len() <= 1 {
        rows.push(row("Nichts gefunden", "", vec![]));
    }
    rows
}

fn download_rows(app: &App) -> Vec<Row> {
    let mut rows = vec![row(
        "Ordner",
        &downloads::downloads_dir().display().to_string(),
        vec![Button::new("Öffnen", Act::OpenDownloadDir, false)],
    )];
    for e in app.downloads.list().into_iter().rev() {
        let b = |label: &str, op: &'static str| Button::new(label, Act::Download(e.id, op), false);
        let buttons = match e.state {
            State::Running => vec![b("Pause", "pause"), b("Abbrechen", "cancel")],
            State::Paused => vec![b("Weiter", "resume"), b("Abbrechen", "cancel")],
            // Programme nur über den Ordner, damit niemand aus Versehen eines startet.
            State::Done if e.is_program() => vec![b("Im Ordner zeigen", "folder"), b("Aus Liste", "remove")],
            State::Done => vec![b("Öffnen", "open"), b("Im Ordner zeigen", "folder"), b("Aus Liste", "remove")],
            _ => vec![b("Aus Liste", "remove")],
        };
        rows.push(Row {
            sub: downloads::status_text(&e),
            progress: e.is_active().then(|| downloads::progress(&e).unwrap_or(0.0)),
            title: e.name,
            buttons,
            act: None,
        });
    }
    rows
}

fn passwords(app: &App, filter: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    if filter.is_empty() {
        let buttons: Vec<Button> = Source::ALL
            .into_iter()
            .filter(|s| s.available())
            .map(|s| Button::new(s.name(), Act::Import(s), false))
            .collect();
        rows.push(row("Importieren aus", "Passwörter, Lesezeichen und Verlauf", buttons));
    }
    for l in app.vault.all(filter) {
        let shown = app.shown_password.as_ref().filter(|(id, _)| *id == l.id).map(|(_, p)| p.clone());
        let user = if l.username.is_empty() { "(ohne Benutzername)".to_string() } else { l.username };
        rows.push(Row {
            title: l.origin.trim_start_matches("https://").to_string(),
            sub: match &shown {
                Some(p) => format!("{user} · {p}"),
                None => format!("{user} · ••••••••"),
            },
            buttons: vec![
                Button::new(if shown.is_some() { "Verbergen" } else { "Zeigen" }, Act::ShowPassword(l.id), false),
                Button::new("Kopieren", Act::CopyPassword(l.id), false),
                delete(app, "Löschen", Act::DeletePassword(l.id)),
            ],
            act: Some(Act::Go(l.origin)),
            ..Default::default()
        });
    }
    if app.vault.count() == 0 {
        rows.push(row("Noch keine Passwörter", "Vyre fragt nach dem Anmelden, ob es das Passwort merken soll.", vec![]));
    }
    rows
}

fn settings(app: &App) -> Vec<Row> {
    let s = app.settings.get();
    let engine = crate::search::engine(s.search_engine.as_deref()).id;
    let sleep = |label: &str, secs: u32| Button::new(label, Act::SleepAfter(secs), s.sleep_after == secs);
    let updates_on = s.updates != "aus";
    let (own, web) = app.memory();
    let mut rows = vec![
        row(
            &format!("Arbeitsspeicher: {} MB", own + web),
            &format!("Vyre selbst {own} MB, Webseiten {web} MB"),
            vec![Button::new("Aktualisieren", Act::Refresh, false)],
        ),
        row(
            "Tabs im Hintergrund entladen",
            "Entladene Tabs laden beim Anklicken neu. Ton und angefangene Eingaben halten sie wach.",
            vec![sleep("30 Sek.", 30), sleep("2 Min.", 120), sleep("10 Min.", 600), sleep("Nie", 0)],
        ),
        row(
            "Grafikkarte für Webseiten",
            "Aus spart viel Speicher, dafür rechnet der Prozessor Videos und Animationen",
            vec![Button::new("An", Act::Gpu(true), s.gpu), Button::new("Aus", Act::Gpu(false), !s.gpu)],
        ),
        row(
            "Suchmaschine",
            "!Bangs wie „!w Berlin“ gehen immer",
            ENGINES.iter().map(|e| Button::new(e.name, Act::Engine(e.id), e.id == engine)).collect(),
        ),
        row(
            "Seitenleiste",
            "Umschalten geht auch mit Strg+B",
            vec![
                Button::new("Fest", Act::Sidebar(SidebarMode::Pinned), s.sidebar == SidebarMode::Pinned),
                Button::new("Beim Hovern", Act::Sidebar(SidebarMode::Hover), s.sidebar == SidebarMode::Hover),
            ],
        ),
        row(
            &format!("Version {}", crate::update::CURRENT),
            "Einmal am Tag nach Updates suchen",
            vec![
                Button::new("An", Act::Updates(true), updates_on),
                Button::new("Aus", Act::Updates(false), !updates_on),
                Button::new("Jetzt suchen", Act::CheckUpdate, false),
            ],
        ),
    ];
    for host in &s.adblock_off {
        rows.push(row(host, "Werbeblocker ist hier aus", vec![Button::new("Einschalten", Act::Shield(host.clone()), false)]));
    }
    for host in &s.http_allowed {
        rows.push(row(
            host,
            "Darf ohne HTTPS geöffnet werden",
            vec![Button::new("Nicht mehr erlauben", Act::ForbidHttp(host.clone()), false)],
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adressen_zu_seiten() {
        let page = |u: &str| Page::of(&Url::parse(u).unwrap());
        assert_eq!(page(NEW_TAB), Some(Page::NewTab));
        assert_eq!(page(HISTORY), Some(Page::History));
        assert_eq!(page(SETTINGS), Some(Page::Settings));
        assert_eq!(page("https://vyre.de/"), None);
        let u = Url::parse_with_params(INSECURE, [("u", "http://alt.de/a?b=c&d")]).unwrap();
        assert_eq!(insecure_target(&u).as_deref(), Some("http://alt.de/a?b=c&d"));
    }
}
