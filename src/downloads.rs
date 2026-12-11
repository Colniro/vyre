//! Downloads: Übersicht über die Downloads von WebView2.
//!
//! Dateien landen im Windows-Downloads-Ordner; gleiche Namen bekommen " (1)", " (2)" …
//! Fertige Downloads werden in `%LOCALAPPDATA%\Vyre\downloads.json` gemerkt.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Endungen, bei denen "Öffnen" ein Programm starten würde (mit Nachfrage).
const PROGRAM_EXTENSIONS: &[&str] = &[
    "exe", "msi", "msix", "appx", "appxbundle", "bat", "cmd", "com", "ps1", "vbs", "js", "jar", "scr", "lnk", "reg",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Paused,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: u64,
    pub url: String,
    pub name: String,
    pub path: PathBuf,
    pub received: u64,
    pub total: Option<u64>,
    pub state: State,
}

impl Entry {
    pub fn is_active(&self) -> bool {
        matches!(self.state, State::Running | State::Paused)
    }

    pub fn is_program(&self) -> bool {
        extension(&self.name).is_some_and(|e| PROGRAM_EXTENSIONS.contains(&e.as_str()))
    }
}

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    next_id: u64,
}

/// Alle Downloads.
#[derive(Clone)]
pub struct Downloads {
    inner: Arc<Mutex<Inner>>,
    dir: PathBuf,
    store: Option<PathBuf>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub fn extension(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && ext.len() <= 12).then(|| ext.to_ascii_lowercase())
}

/// Der Windows-Downloads-Ordner.
pub fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")).unwrap_or_else(std::env::temp_dir)
}

/// Entfernt Zeichen, die Windows in Dateinamen nicht erlaubt.
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() { "download".into() } else { cleaned.chars().take(180).collect() }
}

/// Ein freier Pfad im Ordner: "name.ext", sonst "name (1).ext" usw.
pub fn unique_path(dir: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let name = sanitize(name);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    for i in 0.. {
        let candidate = if i == 0 { dir.join(&name) } else { dir.join(format!("{stem} ({i}){ext}")) };
        if !candidate.exists() && !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

impl Downloads {
    pub fn new(dir: PathBuf, store: Option<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let d = Self { inner: Arc::default(), dir, store, wake: Arc::new(wake) };
        d.load();
        d
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list(&self) -> Vec<Entry> {
        self.lock().entries.clone()
    }

    pub fn get(&self, id: u64) -> Option<Entry> {
        self.lock().entries.iter().find(|e| e.id == id).cloned()
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut Entry)) {
        if let Some(e) = self.lock().entries.iter_mut().find(|e| e.id == id) {
            f(e);
        }
    }

    pub fn remove(&self, id: u64) {
        let mut inner = self.lock();
        inner.entries.retain(|e| e.id != id || e.is_active());
        drop(inner);
        self.save();
        (self.wake)();
    }

    fn new_entry(&self, url: &str, name: &str) -> Entry {
        let mut inner = self.lock();
        inner.next_id += 1;
        let taken: Vec<PathBuf> = inner.entries.iter().filter(|e| e.is_active()).map(|e| e.path.clone()).collect();
        let path = unique_path(&self.dir, name, &taken);
        let entry = Entry {
            id: inner.next_id,
            url: url.to_string(),
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string()),
            path,
            received: 0,
            total: None,
            state: State::Running,
        };
        inner.entries.push(entry.clone());
        entry
    }

    /// Meldet einen WebView2-Download an und liefert den Pfad, unter dem er speichern soll.
    pub fn add_edge(&self, url: &str, suggested_name: &str) -> Entry {
        let e = self.new_entry(url, suggested_name);
        (self.wake)();
        e
    }

    /// Fortschritt eines WebView2-Downloads.
    pub fn update_edge(&self, id: u64, received: u64, total: Option<u64>, state: State) {
        let done = state != State::Running && state != State::Paused;
        self.update(id, |e| {
            e.received = received;
            e.total = total.or(e.total);
            e.state = state;
        });
        if done {
            self.save();
        }
        (self.wake)();
    }

    /// Fertige Downloads merken (eine Zeile JSON pro Eintrag).
    fn save(&self) {
        let Some(store) = &self.store else { return };
        let entries = self.list();
        let lines: Vec<String> = entries
            .iter()
            .filter(|e| e.state == State::Done)
            .rev()
            .take(200)
            .map(|e| {
                serde_json::json!({ "url": e.url, "name": e.name, "path": e.path.to_string_lossy(), "size": e.received })
                    .to_string()
            })
            .collect();
        let _ = std::fs::write(store, lines.join("\n"));
    }

    fn load(&self) {
        let Some(text) = self.store.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) else { return };
        let mut inner = self.lock();
        for line in text.lines().rev() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            inner.next_id += 1;
            let size = v.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
            let entry = Entry {
                id: inner.next_id,
                url: get("url"),
                name: get("name"),
                path: PathBuf::from(get("path")),
                received: size,
                total: Some(size),
                state: State::Done,
            };
            inner.entries.push(entry);
        }
    }
}

/// Öffnet eine fertige Datei mit dem zugehörigen Programm.
pub fn open_file(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Zeigt die Datei im Explorer an.
pub fn show_in_folder(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
}

/// "12,3 MB" usw.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]).replace('.', ",") }
}

/// Kurzer Zustandstext, z. B. "12,3 MB von 40,0 MB".
pub fn status_text(e: &Entry) -> String {
    match &e.state {
        State::Running => {
            match e.total {
                Some(total) => format!("{} von {}", size(e.received), size(total)),
                None => size(e.received),
            }
        }
        State::Paused => format!("Pausiert · {}", size(e.received)),
        State::Done => format!("Fertig · {}", size(e.received)),
        State::Failed(err) => format!("Fehlgeschlagen: {err}"),
        State::Cancelled => "Abgebrochen".into(),
    }
}

/// Fortschritt 0..1, wenn die Größe bekannt ist.
pub fn progress(e: &Entry) -> Option<f32> {
    match e.state {
        State::Done => Some(1.0),
        _ => e.total.filter(|t| *t > 0).map(|t| (e.received as f64 / t as f64).min(1.0) as f32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dateinamen() {
        assert_eq!(sanitize("a:b/c?.txt"), "a_b_c_.txt");
        assert_eq!(size(1536), "1,5 KB");
    }

    #[test]
    fn freie_namen() {
        let dir = std::env::temp_dir().join(format!("vyre-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.zip"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "a.zip", &[]), dir.join("a (1).zip"));
        assert_eq!(unique_path(&dir, "a.zip", &[dir.join("a (1).zip")]), dir.join("a (2).zip"));
        assert_eq!(unique_path(&dir, "neu", &[]), dir.join("neu"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
