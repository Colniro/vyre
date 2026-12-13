//! Offene Tabs über einen Neustart retten: `%LOCALAPPDATA%\Vyre\sitzung.txt`.
//!
//! Wird bei jeder Änderung der Tabs geschrieben, damit auch nach einem Absturz nichts verloren
//! geht. Format: eine Adresse pro Zeile, die Zeile des aktiven Tabs beginnt mit `*`. Ein Tab in
//! einer Gruppe hat davor `g<Nummer> `; die Gruppen selbst stehen in Zeilen
//! `!gruppe <Nummer> <Farbe> <zu: 0/1> <Name>`.

use std::path::{Path, PathBuf};

/// Eine farbige Gruppe von Tabs in der Seitenleiste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub id: u32,
    pub name: String,
    /// Nummer in [`crate::view::GROUP_COLORS`].
    pub color: u8,
    pub collapsed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// Adresse und Gruppe jedes Tabs.
    pub tabs: Vec<(String, Option<u32>)>,
    pub active: usize,
    pub groups: Vec<Group>,
}

pub fn path() -> PathBuf {
    crate::engine::data_dir().join("sitzung.txt")
}

impl Session {
    pub fn load(path: &Path) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(path).ok()?)
    }

    fn parse(text: &str) -> Option<Self> {
        let mut s = Session::default();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if let Some(rest) = line.strip_prefix("!gruppe ") {
                let mut parts = rest.splitn(4, ' ');
                let (Some(id), Some(color), Some(collapsed)) = (parts.next(), parts.next(), parts.next()) else { continue };
                let (Ok(id), Ok(color)) = (id.parse(), color.parse::<u8>()) else { continue };
                let name = parts.next().unwrap_or("").trim().to_string();
                s.groups.push(Group { id, name, color: color % 8, collapsed: collapsed == "1" });
                continue;
            }
            let (active, rest) = match line.strip_prefix('*') {
                Some(rest) => (true, rest.trim()),
                None => (false, line),
            };
            // "g3 https://…": der Tab gehört zu Gruppe 3.
            let (group, url) = match rest.split_once(' ') {
                Some((g, url)) if g.len() > 1 && g.starts_with('g') && g[1..].bytes().all(|b| b.is_ascii_digit()) => {
                    (g[1..].parse().ok(), url.trim())
                }
                _ => (None, rest),
            };
            if url::Url::parse(url).is_err() {
                continue;
            }
            if active {
                s.active = s.tabs.len();
            }
            s.tabs.push((url.to_string(), group));
        }
        // Tabs in Gruppen, die es nicht (mehr) gibt, sind lose.
        for (_, g) in &mut s.tabs {
            if g.is_some_and(|id| !s.groups.iter().any(|x| x.id == id)) {
                *g = None;
            }
        }
        (!s.tabs.is_empty()).then_some(s)
    }

    fn to_text(&self) -> String {
        let mut t = String::from("# Vyre-Sitzung: offene Tabs, * = aktiver Tab, g<Nummer> = in Gruppe\n");
        for g in &self.groups {
            t += &format!("!gruppe {} {} {} {}\n", g.id, g.color, u8::from(g.collapsed), g.name.replace('\n', " "));
        }
        for (i, (u, group)) in self.tabs.iter().enumerate() {
            if i == self.active {
                t.push('*');
            }
            if let Some(g) = group {
                t += &format!("g{g} ");
            }
            t += u;
            t.push('\n');
        }
        t
    }

    pub fn save(&self, path: &Path) {
        // Erst in eine Hilfsdatei schreiben, dann umbenennen: so ist die Datei nie halb geschrieben.
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, self.to_text()).and_then(|_| std::fs::rename(&tmp, path)).is_err() {
            log::warn!("Sitzung nicht gespeichert: {}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hin_und_zurueck() {
        let s = Session {
            tabs: vec![("https://a.de/".into(), Some(2)), ("vyre://neuer-tab".into(), None)],
            active: 1,
            groups: vec![Group { id: 2, name: "Schule und so".into(), color: 3, collapsed: true }],
        };
        assert_eq!(Session::parse(&s.to_text()), Some(s));
        assert_eq!(Session::parse("# leer\n"), None);
        assert_eq!(Session::parse("kaputt\nhttps://b.de/").unwrap().tabs, [("https://b.de/".to_string(), None)]);
    }

    #[test]
    fn alte_sitzungen_und_fehlende_gruppen() {
        // Format aus früheren Versionen: nur Adressen.
        let s = Session::parse("https://a.de/\n*https://b.de/\n").unwrap();
        assert_eq!(s.active, 1);
        assert!(s.groups.is_empty());
        // Gruppe 7 gibt es nicht: der Tab ist lose.
        let s = Session::parse("g7 https://a.de/\n").unwrap();
        assert_eq!(s.tabs[0].1, None);
    }
}
