//! Aufbau und Aussehen der Oberfläche: wo liegt was, und wie wird es gezeichnet.
//!
//! Beim Zeichnen entsteht nebenbei die Liste der anklickbaren Flächen ([`Hit`]).

use crate::app::{Act, App, Info, Surface, Tab};
use crate::pages::{self, Page};
use crate::paint::{Align, Color, Font, Painter, Rect, host_color};
use crate::search::ENGINES;
use crate::settings::SidebarMode;

pub const TOP: f32 = 46.0;
pub const SIDEBAR: f32 = 248.0;
/// So breit bleibt im Hover-Modus links der Rand, der die Leiste ausfahren lässt.
pub const EDGE: f32 = 5.0;
/// So breit ist im Hover-Modus die Zone am linken Rand, in der die Leiste ausfährt (sie liegt
/// unsichtbar über der Seite; die Maus wird dafür abgefragt).
pub const HOVER_ZONE: f32 = 24.0;
const SECTION_HEAD: f32 = 26.0;
const GROUP_HEAD: f32 = 28.0;
/// So weit sind die Tabs einer Gruppe eingerückt.
const GROUP_INDENT: f32 = 6.0;

/// Die feste Auswahl an Gruppenfarben (wie in Chrome und Helium) mit ihren Namen.
pub const GROUP_COLORS: [(Color, &str); 8] = [
    (Color::rgb(0x8a, 0xb4, 0xf8), "Blau"),
    (Color::rgb(0xf2, 0x8b, 0x82), "Rot"),
    (Color::rgb(0xfd, 0xd6, 0x63), "Gelb"),
    (Color::rgb(0x81, 0xc9, 0x95), "Grün"),
    (Color::rgb(0xff, 0x8b, 0xcb), "Pink"),
    (Color::rgb(0xd7, 0xae, 0xfb), "Lila"),
    (Color::rgb(0x78, 0xd9, 0xec), "Türkis"),
    (Color::rgb(0xfc, 0xad, 0x70), "Orange"),
];
/// Schrift auf den hellen Gruppenfarben.
const ON_GROUP: Color = Color::rgb(0x20, 0x21, 0x24);

/// Was in einer Zeile der Seitenleiste liegt (zum Ziehen und Ablegen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    MainHead,
    /// Ein Eintrag im obersten Abschnitt (Nummer in den Favoriten).
    Main(usize),
    NewTab,
    GroupHead(u32),
    Tab(u64),
    /// Unter dem letzten Tab.
    End,
}

/// Eine Zeile der Seitenleiste: oben und unten, gemessen vom Anfang der Liste (ohne Scrollen).
#[derive(Clone, Copy, Debug)]
pub struct SideRow {
    pub top: f32,
    pub bottom: f32,
    pub slot: Slot,
}
const INFO: f32 = 46.0;
const TAB: f32 = 36.0;
const FOOTER: f32 = 48.0;
const ROW: f32 = 58.0;
pub const SUGGESTION: f32 = 38.0;

pub struct Theme {
    pub bg: Color,
    pub surface: Color,
    pub hover: Color,
    pub active: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    pub close: Color,
}

pub static DARK: Theme = Theme {
    bg: Color::rgb(0x15, 0x15, 0x1c),
    surface: Color::rgb(0x21, 0x21, 0x2b),
    hover: Color::rgb(0x2d, 0x2d, 0x3a),
    active: Color::rgb(0x34, 0x32, 0x48),
    text: Color::rgb(0xe8, 0xe8, 0xf0),
    dim: Color::rgb(0x9a, 0x9a, 0xac),
    accent: Color::rgb(0x9d, 0x8c, 0xff),
    close: Color::rgb(0xc4, 0x2b, 0x1c),
};

/// Privates Fenster: deutlich violetter.
pub static PRIVATE: Theme = Theme {
    bg: Color::rgb(0x1b, 0x13, 0x26),
    surface: Color::rgb(0x29, 0x1e, 0x38),
    hover: Color::rgb(0x36, 0x28, 0x49),
    active: Color::rgb(0x47, 0x33, 0x63),
    text: Color::rgb(0xee, 0xe8, 0xf6),
    dim: Color::rgb(0xa8, 0x9a, 0xbc),
    accent: Color::rgb(0xc4, 0x8c, 0xff),
    close: Color::rgb(0xc4, 0x2b, 0x1c),
};

#[derive(Clone)]
pub struct Hit {
    pub rect: Rect,
    pub act: Act,
}

/// Wo die Teile des Hauptfensters liegen (in geräteunabhängigen Pixeln).
#[derive(Clone, Copy, Default)]
pub struct Layout {
    pub top: Rect,
    pub side: Rect,
    pub info: Rect,
    pub content: Rect,
    /// Das Adressfeld samt Schild und Stern.
    pub pill: Rect,
    pub address: Rect,
}

impl Layout {
    pub fn new(w: f32, h: f32, mode: SidebarMode, info: bool, web: bool) -> Self {
        let left = match mode {
            SidebarMode::Pinned => SIDEBAR,
            // Eigene Seiten gehen bis zum Rand, Webseiten lassen den Streifen zum Ausfahren frei.
            SidebarMode::Hover if web => EDGE,
            SidebarMode::Hover => 0.0,
        };
        let info_h = if info { INFO } else { 0.0 };
        // Adressfeld in der Mitte des Fensters, zwischen Navigation und Fensterknöpfen.
        let (min_x, max_x) = (4.0 * 38.0 + 20.0, w - 3.0 * 46.0 - 16.0);
        let pill_w = (max_x - min_x).clamp(80.0, 720.0);
        let pill_x = ((w - pill_w) / 2.0).clamp(min_x, (max_x - pill_w).max(min_x));
        let pill = Rect::new(pill_x, 7.0, pill_w, TOP - 14.0);
        Self {
            top: Rect::new(0.0, 0.0, w, TOP),
            side: Rect::new(0.0, TOP, if mode == SidebarMode::Pinned { SIDEBAR } else { 0.0 }, h - TOP),
            info: Rect::new(left, TOP, w - left, info_h),
            content: Rect::new(left, TOP + info_h, (w - left).max(0.0), (h - TOP - info_h).max(0.0)),
            pill,
            address: Rect::new(pill.x + 40.0, pill.y, pill.w - 80.0, pill.h),
        }
    }
}

/// Zeichnet auf einer Fläche und sammelt dabei die anklickbaren Stellen.
struct Pen<'a> {
    p: &'a Painter,
    t: &'a Theme,
    mouse: Option<(f32, f32)>,
    hits: &'a mut Vec<Hit>,
}

impl Pen<'_> {
    fn hit(&mut self, rect: Rect, act: Act) -> bool {
        self.hits.push(Hit { rect, act });
        self.mouse.is_some_and(|m| rect.contains(m))
    }

    /// Knopf mit Symbol; `on`: aktiv gefärbt, `enabled`: anklickbar.
    fn icon_button(&mut self, r: Rect, glyph: char, act: Act, on: bool, enabled: bool) {
        let hover = enabled && self.hit(r, act);
        if hover {
            self.p.round(r, 7.0, self.t.hover);
        }
        let c = match (enabled, on) {
            (false, _) => self.t.dim.alpha(0.4),
            (_, true) => self.t.accent,
            _ if hover => self.t.text,
            _ => self.t.dim,
        };
        self.p.icon(r, glyph, Font::Icon, c);
    }

    /// Knopf mit Text, rechtsbündig an `right`. Liefert die neue rechte Kante.
    fn text_button(&mut self, right: f32, cy: f32, label: &str, act: Act, on: bool) -> f32 {
        let w = label.chars().count() as f32 * 7.0 + 24.0;
        let r = Rect::new(right - w, cy - 15.0, w, 30.0);
        let hover = self.hit(r, act);
        let bg = match (on, hover) {
            (true, _) => self.t.active,
            (false, true) => self.t.hover,
            _ => self.t.surface,
        };
        self.p.round(r, 8.0, bg);
        if on {
            self.p.outline(r, 8.0, self.t.accent.alpha(0.7));
        }
        self.p.text(r, label, Font::Small, Align::Center, self.t.text);
        r.x - 6.0
    }

    fn letter(&self, r: Rect, name: &str, host: &str, alpha: f32) {
        self.p.round(r, r.w * 0.28, host_color(host).alpha(alpha));
        let c = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('·').to_uppercase().next().unwrap_or('·');
        let font = if r.w > 26.0 { Font::Bold } else { Font::Small };
        self.p.text(r, &c.to_string(), font, Align::Center, Color::rgb(255, 255, 255).alpha(alpha.max(0.6)));
    }
}

/// Host ohne "www." zum Anzeigen; bei eigenen Seiten der Name.
pub fn host_label(url: &str) -> String {
    crate::blocker::host_of(url).unwrap_or_else(|| url.to_string())
}

impl App {
    pub fn theme(&self) -> &'static Theme {
        if self.private { &PRIVATE } else { &DARK }
    }

    /// Zeichnet eine Fläche komplett neu. `zone` ist der Bereich, der gerade gezeichnet wird.
    pub fn draw(&self, surface: Surface, p: &Painter, zone: &str, hits: &mut Vec<Hit>) {
        let mouse = self.mouse.filter(|(s, _)| *s == surface).map(|(_, m)| m);
        let mut pen = Pen { p, t: self.theme(), mouse, hits };
        let l = self.layout;
        match zone {
            "top" => self.draw_top(&mut pen),
            "side" => self.draw_sidebar(&mut pen, l.side),
            "info" => self.draw_info(&mut pen),
            "content" => self.draw_content(&mut pen),
            "overlay" => self.draw_sidebar(&mut pen, Rect::new(0.0, 0.0, SIDEBAR, l.side.h)),
            "suggestions" => self.draw_suggestions(&mut pen),
            _ => {}
        }
    }

    fn draw_top(&self, pen: &mut Pen) {
        let (t, l) = (pen.t, self.layout);
        pen.p.fill(l.top, t.bg);
        let state = self.tab().state.borrow();
        let (back, fwd) = self.can_go();
        let web = !self.tab().is_internal();
        let button = |i: f32| Rect::new(8.0 + i * 38.0, 7.0, 34.0, 32.0);
        pen.icon_button(button(0.0), '\u{E90C}', Act::ToggleSidebar, false, true);
        pen.icon_button(button(1.0), '\u{E72B}', Act::Back, false, back);
        pen.icon_button(button(2.0), '\u{E72A}', Act::Forward, false, fwd);
        pen.icon_button(button(3.0), if state.loading { '\u{E711}' } else { '\u{E72C}' }, Act::Reload, false, web);

        // Adressfeld: links der Werbeblocker, rechts der Stern.
        pen.p.round(l.pill, 9.0, t.surface);
        if self.address_focused {
            pen.p.outline(l.pill, 9.0, t.accent);
        }
        let left = Rect::new(l.pill.x + 2.0, l.pill.y + 2.0, 36.0, l.pill.h - 4.0);
        let right = Rect::new(l.pill.x + l.pill.w - 38.0, l.pill.y + 2.0, 36.0, l.pill.h - 4.0);
        let url = state.url.as_ref().map(|u| u.to_string()).unwrap_or_default();
        if web {
            let host = host_label(&url);
            let on = !self.blocker.is_allowed(&host);
            pen.icon_button(left, '\u{EA18}', Act::Shield(host), on, true);
            if on && state.blocked > 0 {
                let badge = Rect::new(left.x + 18.0, left.y, 18.0, 13.0);
                pen.p.round(badge, 6.5, t.active);
                pen.p.text(badge.inset(-3.0), &state.blocked.min(99).to_string(), Font::Tiny, Align::Center, t.text);
            }
            let fav = self.favorites.iter().any(|f| f.url == url);
            pen.icon_button(right, if fav { '\u{E735}' } else { '\u{E734}' }, Act::Favorite, fav, true);
        } else {
            pen.p.icon(left, '\u{E721}', Font::Icon, t.dim);
        }

        // Fensterknöpfe.
        let w = l.top.w;
        for (i, glyph, act) in [
            (3.0, '\u{E921}', Act::Minimize),
            (2.0, if self.maximized { '\u{E923}' } else { '\u{E922}' }, Act::Maximize),
            (1.0, '\u{E8BB}', Act::CloseWindow),
        ] {
            let r = Rect::new(w - i * 46.0, 0.0, 46.0, TOP - 8.0);
            let is_close = matches!(act, Act::CloseWindow);
            let hover = pen.hit(r, act);
            if hover {
                pen.p.fill(r, if is_close { t.close } else { t.hover });
            }
            pen.p.icon(r, glyph, Font::SmallIcon, t.text);
        }
    }

    /// Oben der Abschnitt „Main“ (angepinnte Seiten als Tab-Zeilen), darunter die farbigen
    /// Gruppen und die übrigen Tabs, unten Knöpfe zu den eigenen Seiten.
    fn draw_sidebar(&self, pen: &mut Pen, r: Rect) {
        if r.w <= 0.0 {
            return;
        }
        let t = pen.t;
        pen.p.fill(r, t.bg);
        let footer = Rect::new(r.x, r.y + r.h - FOOTER, r.w, FOOTER);
        let list = Rect::new(r.x, r.y, r.w, r.h - FOOTER);
        let first_hit = pen.hits.len();
        pen.p.clip(list);
        // Zeilen werden vom Anfang der Liste aus gemessen, unabhängig von Scrollen und Fenster.
        let origin = r.y - self.tab_scroll;
        let mut y = origin + 4.0;
        let mut rows = Vec::new();
        let row = |rows: &mut Vec<SideRow>, top: f32, h: f32, slot: Slot| {
            rows.push(SideRow { top: top - origin, bottom: top + h - origin, slot });
        };

        // Main: die angepinnten Seiten, wie normale Tabs.
        let main_top = y;
        let head = Rect::new(r.x + 8.0, y, r.w - 16.0, SECTION_HEAD);
        pen.hit(head, Act::MainHeader);
        let name = self.settings.get().main_name.clone();
        pen.p.text(Rect::new(head.x + 8.0, head.y, head.w - 16.0, head.h), &name, Font::Small, Align::Left, t.dim);
        row(&mut rows, y, SECTION_HEAD, Slot::MainHead);
        y += SECTION_HEAD;
        for (i, f) in self.favorites.iter().enumerate() {
            let c = Rect::new(r.x + 8.0, y, r.w - 16.0, TAB - 2.0);
            let tab = self.tabs.iter().find(|t| t.main.as_deref() == Some(f.url.as_str()));
            let title = match tab {
                Some(tab) => tab.title(),
                None if f.title.trim().is_empty() => host_label(&f.url),
                None => f.title.clone(),
            };
            self.tab_row(pen, c, list, tab, &title, &f.url, Act::OpenFavorite(f.url.clone()));
            row(&mut rows, y, TAB, Slot::Main(i));
            y += TAB;
        }
        if self.favorites.is_empty() {
            let c = Rect::new(r.x + 16.0, y, r.w - 32.0, TAB - 6.0);
            pen.p.text(c, "Tabs hierher ziehen", Font::Small, Align::Left, t.dim.alpha(0.7));
            row(&mut rows, y, TAB - 4.0, Slot::Main(0));
            y += TAB - 4.0;
        }
        if self.drop_main {
            // Ein Tab wird gerade hineingezogen.
            pen.p.outline(Rect::new(r.x + 5.0, main_top, r.w - 10.0, y - main_top + 2.0), 10.0, t.accent.alpha(0.8));
        }
        y += 5.0;
        pen.p.fill(Rect::new(r.x + 14.0, y, r.w - 28.0, 1.0), t.surface);
        y += 6.0;

        let new = Rect::new(r.x + 8.0, y, r.w - 16.0, TAB - 2.0);
        if pen.hit(new, Act::NewTab) {
            pen.p.round(new, 9.0, t.hover);
        }
        pen.p.icon(Rect::new(new.x + 6.0, new.y, 24.0, new.h), '\u{E710}', Font::Icon, t.dim);
        pen.p.text(Rect::new(new.x + 38.0, new.y, new.w - 46.0, new.h), "Neuer Tab", Font::Body, Align::Left, t.dim);
        row(&mut rows, y, TAB, Slot::NewTab);
        y += TAB + 2.0;

        // Farbige Gruppen: ein voll gefärbter Kopf, die Tabs eingerückt mit einer Linie links.
        for g in &self.groups {
            let (color, _) = GROUP_COLORS[g.color as usize % GROUP_COLORS.len()];
            let members: Vec<&Tab> = self.tabs.iter().filter(|t| t.group == Some(g.id) && t.main.is_none()).collect();
            let h = Rect::new(r.x + 8.0, y, r.w - 16.0, GROUP_HEAD - 2.0);
            let hover = pen.hit(h, Act::ToggleGroup(g.id));
            pen.p.round(h, 7.0, if hover { color } else { color.alpha(0.9) });
            let label = match (g.collapsed, g.name.trim().is_empty()) {
                (true, true) => format!("Gruppe · {}", members.len()),
                (true, false) => format!("{} · {}", g.name, members.len()),
                (false, true) => "Gruppe".to_string(),
                (false, false) => g.name.clone(),
            };
            pen.p.text(Rect::new(h.x + 10.0, h.y, h.w - 40.0, h.h), &label, Font::Bold, Align::Left, ON_GROUP);
            let chevron = if g.collapsed { '\u{E76C}' } else { '\u{E70D}' };
            pen.p.icon(Rect::new(h.x + h.w - 28.0, h.y, 24.0, h.h), chevron, Font::SmallIcon, ON_GROUP);
            row(&mut rows, y, GROUP_HEAD, Slot::GroupHead(g.id));
            y += GROUP_HEAD;
            // Zugeklappt bleibt nur der gerade offene Tab sichtbar.
            let shown: Vec<&Tab> = members.into_iter().filter(|t| !g.collapsed || t.id == self.active).collect();
            let start = y;
            for tab in &shown {
                let c = Rect::new(r.x + 8.0 + GROUP_INDENT, y, r.w - 16.0 - GROUP_INDENT, TAB - 2.0);
                self.tab_row(pen, c, list, Some(tab), &tab.title(), "", Act::SelectTab(tab.id));
                row(&mut rows, y, TAB, Slot::Tab(tab.id));
                y += TAB;
            }
            if !shown.is_empty() {
                pen.p.round(Rect::new(r.x + 8.0, start + 3.0, 2.0, y - start - 8.0), 1.0, color);
            }
            y += 4.0;
        }

        for tab in self.tabs.iter().filter(|t| t.group.is_none() && t.main.is_none()) {
            let c = Rect::new(r.x + 8.0, y, r.w - 16.0, TAB - 2.0);
            self.tab_row(pen, c, list, Some(tab), &tab.title(), "", Act::SelectTab(tab.id));
            row(&mut rows, y, TAB, Slot::Tab(tab.id));
            y += TAB;
        }
        row(&mut rows, y, TAB, Slot::End);
        self.side_rows.replace(rows);
        self.side_height.set(y - origin + 8.0);
        pen.p.unclip();
        // Herausgescrollte Flächen dürfen unten nicht anklickbar sein.
        for h in &mut pen.hits[first_hit..] {
            let bottom = (h.rect.y + h.rect.h).min(list.y + list.h);
            let top = h.rect.y.max(list.y);
            h.rect.y = top;
            h.rect.h = (bottom - top).max(0.0);
        }

        pen.p.fill(Rect::new(footer.x + 12.0, footer.y, footer.w - 24.0, 1.0), t.surface);
        let busy = self.downloads.list().iter().any(|e| e.is_active());
        for (i, (glyph, url, on)) in [
            ('\u{E81C}', pages::HISTORY, false),
            ('\u{E896}', pages::DOWNLOADS, busy),
            ('\u{E8D7}', pages::PASSWORDS, false),
            ('\u{E713}', pages::SETTINGS, false),
        ]
        .into_iter()
        .enumerate()
        {
            let b = Rect::new(footer.x + 12.0 + i as f32 * 40.0, footer.y + 8.0, 34.0, 32.0);
            pen.icon_button(b, glyph, Act::OpenPage(url), on, true);
        }
    }

    fn draw_info(&self, pen: &mut Pen) {
        let Some(info) = &self.info else { return };
        let (t, r) = (pen.t, self.layout.info);
        pen.p.fill(r, t.surface);
        let cy = r.y + r.h / 2.0;
        let mut right = r.x + r.w - 44.0;
        pen.icon_button(Rect::new(right + 4.0, cy - 15.0, 32.0, 30.0), '\u{E711}', Act::CloseInfo, false, true);
        let text = match info {
            Info::Message(m) => m.clone(),
            Info::SavePassword { origin, username, .. } => {
                right = pen.text_button(right, cy, "Nie hier", Act::NeverSave, false);
                right = pen.text_button(right, cy, "Speichern", Act::SavePassword, true);
                let host = origin.split("://").nth(1).unwrap_or(origin);
                format!("Passwort für {username} auf {host} speichern?")
            }
            Info::Update(m) => {
                right = pen.text_button(right, cy, "Aktualisieren", Act::InstallUpdate, true);
                format!("Vyre {} ist da. {}", m.version, m.notes)
            }
        };
        pen.p.text(Rect::new(r.x + 16.0, r.y, right - r.x - 24.0, r.h), &text, Font::Body, Align::Left, t.text);
    }

    fn draw_content(&self, pen: &mut Pen) {
        let r = self.layout.content;
        pen.p.fill(r, pen.t.bg);
        let Some(page) = self.tab().page() else { return };
        pen.p.clip(r);
        if page == Page::NewTab {
            self.draw_new_tab(pen, r);
        } else {
            self.draw_rows(pen, r, page);
        }
        pen.p.unclip();
    }

    fn draw_new_tab(&self, pen: &mut Pen, r: Rect) {
        let t = pen.t;
        let cx = r.x + r.w / 2.0;
        let settings = self.settings.get();
        if settings.search_engine.is_none() {
            let w = (r.w - 40.0).min(520.0);
            let mut y = r.y + (r.h * 0.5 - 210.0).max(16.0);
            let x = cx - w / 2.0;
            pen.p.text(Rect::new(x, y, w, 40.0), "Womit willst du suchen?", Font::Title, Align::Center, t.text);
            y += 56.0;
            for e in ENGINES {
                let c = Rect::new(x, y, w, 56.0);
                let hover = pen.hit(c, Act::Engine(e.id));
                pen.p.round(c, 12.0, if hover { t.hover } else { t.surface });
                pen.p.text(Rect::new(x + 18.0, y + 8.0, w - 36.0, 20.0), e.name, Font::Bold, Align::Left, t.text);
                pen.p.text(Rect::new(x + 18.0, y + 29.0, w - 36.0, 18.0), e.note, Font::Small, Align::Left, t.dim);
                y += 64.0;
            }
            return;
        }
        let title = if self.private { "Privates Fenster" } else { "Vyre" };
        let mut y = r.y + (r.h * 0.32 - 60.0).max(16.0);
        pen.p.text(Rect::new(r.x, y, r.w, 40.0), title, Font::Title, Align::Center, t.text);
        y += 42.0;
        let hint = if self.private { "Verlauf, Cookies und Tabs werden nicht gespeichert" } else { "Oben tippen, um zu suchen" };
        pen.p.text(Rect::new(r.x, y, r.w, 20.0), hint, Font::Small, Align::Center, t.dim);
        y += 44.0;
        let (w, h, gap) = (116.0, 96.0, 12.0);
        let cols = (((r.w - 40.0 + gap) / (w + gap)) as usize).clamp(1, 6);
        let cols = cols.min(settings.tiles.len().max(1));
        let left = cx - (cols as f32 * (w + gap) - gap) / 2.0;
        for (i, tile) in settings.tiles.iter().enumerate() {
            let c = Rect::new(left + (i % cols) as f32 * (w + gap), y + (i / cols) as f32 * (h + gap), w, h);
            let hover = pen.hit(c, Act::Go(tile.url.clone()));
            pen.p.round(c, 14.0, if hover { t.hover } else { t.surface });
            pen.letter(Rect::new(c.x + w / 2.0 - 18.0, c.y + 16.0, 36.0, 36.0), &tile.title, &host_label(&tile.url), 1.0);
            pen.p.text(Rect::new(c.x + 8.0, c.y + 62.0, w - 16.0, 20.0), &tile.title, Font::Small, Align::Center, t.text);
            if hover {
                let x = Rect::new(c.x + w - 26.0, c.y + 4.0, 22.0, 22.0);
                if pen.hit(x, Act::RemoveTile(i)) {
                    pen.p.round(x, 6.0, t.active);
                }
                pen.p.icon(x, '\u{E711}', Font::SmallIcon, t.text);
            }
        }
    }

    /// Breite der Spalte auf Vyres eigenen Seiten.
    fn column(r: Rect) -> Rect {
        let w = (r.w - 48.0).clamp(0.0, 860.0);
        Rect::new(r.x + (r.w - w) / 2.0, r.y, w, r.h)
    }

    /// Wo das Suchfeld einer eigenen Seite liegt.
    pub fn page_search_rect(&self) -> Rect {
        let c = Self::column(self.layout.content);
        let w = 280.0_f32.min(c.w * 0.5);
        Rect::new(c.x + c.w - w, c.y + 24.0, w, 34.0)
    }

    pub fn page_height(&self) -> f32 {
        84.0 + self.rows.len() as f32 * (ROW + 6.0) + 24.0
    }

    fn draw_rows(&self, pen: &mut Pen, r: Rect, page: Page) {
        let t = pen.t;
        let c = Self::column(r);
        let mut y = c.y + 84.0 - self.page_scroll;
        let first_hit = pen.hits.len();
        for row in &self.rows {
            let b = Rect::new(c.x, y, c.w, ROW);
            y += ROW + 6.0;
            if b.y + b.h < r.y || b.y > r.y + r.h {
                continue;
            }
            let hover = match &row.act {
                Some(act) => pen.hit(b, act.clone()),
                None => false,
            };
            pen.p.round(b, 12.0, if hover { t.hover } else { t.surface.alpha(0.6) });
            let mut right = b.x + b.w - 12.0;
            for button in row.buttons.iter().rev() {
                right = pen.text_button(right, b.y + b.h / 2.0, &button.label, button.act.clone(), button.on);
            }
            let w = right - b.x - 24.0;
            match (row.title.is_empty(), row.sub.is_empty()) {
                (false, false) => {
                    pen.p.text(Rect::new(b.x + 16.0, b.y + 9.0, w, 20.0), &row.title, Font::Body, Align::Left, t.text);
                    pen.p.text(Rect::new(b.x + 16.0, b.y + 30.0, w, 18.0), &row.sub, Font::Small, Align::Left, t.dim);
                }
                (true, _) => pen.p.text(Rect::new(b.x + 16.0, b.y, w, b.h), &row.sub, Font::Small, Align::Left, t.dim),
                _ => pen.p.text(Rect::new(b.x + 16.0, b.y, w, b.h), &row.title, Font::Body, Align::Left, t.text),
            }
            if let Some(v) = row.progress {
                let bar = Rect::new(b.x + 16.0, b.y + b.h - 6.0, b.w - 32.0, 3.0);
                pen.p.round(bar, 1.5, t.hover);
                pen.p.round(Rect { w: bar.w * v, ..bar }, 1.5, t.accent);
            }
        }
        // Kopf liegt über den Zeilen und bleibt beim Scrollen stehen.
        let head = Rect::new(r.x, r.y, r.w, 76.0);
        for h in &mut pen.hits[first_hit..] {
            let top = h.rect.y.max(head.y + head.h);
            h.rect.h = (h.rect.y + h.rect.h - top).max(0.0);
            h.rect.y = top;
        }
        pen.p.fill(head, t.bg);
        pen.p.text(Rect::new(c.x, c.y + 20.0, c.w, 42.0), page.title(), Font::Title, Align::Left, t.text);
        if page.has_search() {
            let s = self.page_search_rect();
            pen.p.round(s, 9.0, t.surface);
            pen.p.icon(Rect::new(s.x + 6.0, s.y, 26.0, s.h), '\u{E721}', Font::Icon, t.dim);
        }
    }

    fn draw_suggestions(&self, pen: &mut Pen) {
        let t = pen.t;
        let w = self.layout.pill.w;
        let h = self.suggestions.len() as f32 * SUGGESTION + 8.0;
        pen.p.fill(Rect::new(0.0, 0.0, w, h), t.surface);
        for (i, s) in self.suggestions.iter().enumerate() {
            let r = Rect::new(4.0, 4.0 + i as f32 * SUGGESTION, w - 8.0, SUGGESTION);
            let hover = pen.hit(r, Act::Suggestion(i));
            if i == self.selected {
                pen.p.round(r, 8.0, t.active);
            } else if hover {
                pen.p.round(r, 8.0, t.hover);
            }
            let icon = Rect::new(r.x + 8.0, r.y + 9.0, 20.0, 20.0);
            if s.search {
                pen.p.icon(icon, '\u{E721}', Font::Icon, t.dim);
            } else {
                let host = host_label(&s.url);
                pen.letter(icon, &host, &host, 1.0);
            }
            let x = r.x + 38.0;
            let half = (r.w - 50.0) * if s.sub.is_empty() { 1.0 } else { 0.55 };
            pen.p.text(Rect::new(x, r.y, half, r.h), &s.title, Font::Body, Align::Left, t.text);
            pen.p.text(Rect::new(x + half + 8.0, r.y, r.w - 54.0 - half, r.h), &s.sub, Font::Small, Align::Left, t.dim);
        }
    }

    /// Eine Zeile wie ein Tab: Anfangsbuchstabe, Titel, beim Darüberfahren ×. `tab`: der offene
    /// Tab dazu (ein Eintrag in „Main“ kann auch ohne offenen Tab dastehen, dann schläft er).
    #[allow(clippy::too_many_arguments)]
    fn tab_row(&self, pen: &mut Pen, c: Rect, list: Rect, tab: Option<&Tab>, title: &str, url: &str, act: Act) {
        // Unsichtbare Zeilen überspringen.
        if c.y + c.h < list.y || c.y > list.y + list.h {
            return;
        }
        let t = pen.t;
        let active = tab.is_some_and(|tab| tab.id == self.active);
        let hover = pen.hit(c, act);
        if active || hover {
            pen.p.round(c, 9.0, if active { t.active } else { t.hover });
        }
        // Schlafende Tabs sind blasser.
        let asleep = tab.is_none_or(|tab| tab.view.is_none() && !tab.is_internal());
        let alpha = if asleep && !active { 0.45 } else { 1.0 };
        let url = match tab {
            Some(tab) => tab.state.borrow().url.as_ref().map(|u| u.to_string()).unwrap_or_default(),
            None => url.to_string(),
        };
        let icon = Rect::new(c.x + 8.0, c.y + (c.h - 20.0) / 2.0, 20.0, 20.0);
        if tab.is_some_and(|tab| tab.is_internal()) {
            pen.p.icon(icon, '\u{E7C3}', Font::Icon, t.dim);
        } else {
            let host = host_label(&url);
            pen.letter(icon, &host, &host, alpha);
        }
        let close = hover && tab.is_some();
        let close_w = if close { 30.0 } else { 8.0 };
        let label = Rect::new(c.x + 38.0, c.y, c.w - 38.0 - close_w, c.h);
        pen.p.text(label, title, Font::Body, Align::Left, t.text.alpha(alpha.max(0.6)));
        if let Some(tab) = tab {
            if tab.state.borrow().loading && tab.view.is_some() {
                pen.p.dot(icon.x + 19.0, icon.y + 1.0, 4.0, t.accent);
            }
            if close {
                let x = Rect::new(c.x + c.w - 28.0, c.y + 5.0, 24.0, 24.0);
                if pen.hit(x, Act::CloseTab(tab.id)) {
                    pen.p.round(x, 6.0, t.surface);
                }
                pen.p.icon(x, '\u{E711}', Font::SmallIcon, t.text);
            }
        }
    }

    /// Was beim Ziehen unter der Maus liegt (`side`: wo die Leiste gerade gezeichnet ist).
    pub fn side_slot(&self, side: Rect, y: f32) -> Slot {
        let at = y - side.y + self.tab_scroll;
        let rows = self.side_rows.borrow();
        if rows.first().is_some_and(|r| at < r.top) {
            return Slot::MainHead;
        }
        rows.iter().find(|r| at >= r.top && at < r.bottom).map_or(Slot::End, |r| r.slot)
    }

    /// Wie weit sich die Tab-Liste scrollen lässt.
    pub fn max_tab_scroll(&self) -> f32 {
        (self.side_height.get() - (self.layout.side.h - FOOTER)).max(0.0)
    }
}
