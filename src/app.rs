//! Das Programm: Fenster, Tabs, Eingaben und das Entladen von Tabs.
//!
//! Alles läuft auf einem Thread. Der Zustand ([`App`]) liegt in einer `RefCell`; Windows ruft
//! [`wndproc`] manchmal verschachtelt auf, während er gerade benutzt wird. Solche Aufrufe gehen
//! an `DefWindowProcW` oder werden als eigene Nachricht nachgeholt.

use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use url::Url;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::Controls::{EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::blocker::Blocker;
use crate::downloads::{self, Downloads};
use crate::edge::{EdgeEvent, EdgeRuntime, EdgeShared, EdgeView, Shortcut, current_modifiers, shortcut};
use crate::engine::{PROBE_SLEEP, PageState, data_dir};
use crate::history::{Favorite, Store};
use crate::importer::{self, Imported, Source};
use crate::pages::{self, Page, Row};
use crate::paint::{Painter, Rect};
use crate::session::{Group, Session};
use crate::settings::{Shared as Settings, SidebarMode, Tile};
use crate::update::{self, Manifest};
use crate::vault::{Vault, origin_of};
use crate::view::{self, Hit, Layout, SideRow, Slot};

/// Es gibt Neues: von WebView2, einem Hintergrund-Thread oder einem Download.
pub const WM_EVENTS: u32 = WM_APP + 1;
/// Nachgeholte Fenstergröße.
const WM_LAYOUT: u32 = WM_APP + 2;
/// Nachgeholte Meldung eines Eingabefelds.
const WM_EDIT: u32 = WM_APP + 3;
/// Rechtsklick-Menü öffnen.
const WM_MENU: u32 = WM_APP + 4;

const TIMER_SLEEP: usize = 1;
const TIMER_OVERLAY: usize = 2;
/// Fragt im Hover-Modus ab, ob die Maus am linken Rand ist (über der Seite kommen keine
/// Mausmeldungen an).
const TIMER_EDGE: usize = 3;
const ID_ADDRESS: usize = 10;
const ID_SEARCH: usize = 11;
const ID_RENAME: usize = 12;
/// So lange muss die Maus in der Zone am Rand bleiben, bis die Leiste ausfährt (direkt am
/// Fensterrand sofort).
const EDGE_DELAY: Duration = Duration::from_millis(120);

/// So lange darf ein Tab wach bleiben, der gerade Eingaben oder Ton hat, bis zur nächsten Prüfung.
const RETRY: Duration = Duration::from_secs(60);
/// Antwortet eine Seite so lange nicht auf die Prüfung, hängt sie und wird trotzdem entladen.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Bei minimiertem Fenster schläft auch der sichtbare Tab, aber später.
const MINIMIZED_FACTOR: u32 = 4;

/// Alles, was man anklicken kann.
#[derive(Clone, Debug)]
pub enum Act {
    Back,
    Forward,
    Reload,
    ToggleSidebar,
    Favorite,
    Minimize,
    Maximize,
    CloseWindow,
    NewTab,
    SelectTab(u64),
    CloseTab(u64),
    OpenFavorite(String),
    /// Kopf des obersten Abschnitts („Main“): nur fürs Rechtsklick-Menü.
    MainHeader,
    /// Kopf einer Gruppe: auf- oder zuklappen.
    ToggleGroup(u32),
    OpenPage(&'static str),
    Go(String),
    Suggestion(usize),
    RemoveTile(usize),
    Engine(&'static str),
    /// Werbeblocker für einen Host umschalten.
    Shield(String),
    AllowHttp(String),
    ForbidHttp(String),
    DeleteHistory(String),
    ClearHistory(Option<i64>),
    Download(u64, &'static str),
    OpenDownloadDir,
    ShowPassword(i64),
    CopyPassword(i64),
    DeletePassword(i64),
    Import(Source),
    SleepAfter(u32),
    Gpu(bool),
    Sidebar(SidebarMode),
    Updates(bool),
    CheckUpdate,
    InstallUpdate,
    SavePassword,
    NeverSave,
    CloseInfo,
    Refresh,
}

/// Die Leiste über der Seite.
pub enum Info {
    Message(String),
    SavePassword { origin: String, username: String, password: String },
    Update(Manifest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Main,
    /// Ausgefahrene Seitenleiste im Hover-Modus.
    Overlay,
    Suggestions,
}

pub struct Suggestion {
    pub title: String,
    pub sub: String,
    pub url: String,
    pub search: bool,
}

pub struct Tab {
    pub id: u64,
    pub state: Rc<RefCell<PageState>>,
    /// Die geladene Seite; `None`, wenn der Tab schläft oder eine eigene Seite zeigt.
    pub view: Option<EdgeView>,
    hidden_since: Option<Instant>,
    probing: Option<Instant>,
    retry_at: Option<Instant>,
    /// Vor- und Zurück-Adressen aus der Zeit vor dem Schlafen, die nächste jeweils am Ende.
    back: Vec<String>,
    forward: Vec<String>,
    /// Scrollposition, die nach dem Aufwachen wiederhergestellt wird.
    scroll: Option<(i64, i64)>,
    crashes: u8,
    /// Die farbige Gruppe, in der der Tab liegt.
    pub group: Option<u32>,
    /// Der Eintrag in „Main“, zu dem der Tab gehört (seine Adresse dort). Solche Tabs stehen
    /// nur oben in „Main“, nicht noch einmal in der Liste.
    pub main: Option<String>,
}

impl Tab {
    fn url(&self) -> Option<Url> {
        self.state.borrow().url.clone()
    }

    pub fn page(&self) -> Option<Page> {
        match self.state.borrow().url.as_ref() {
            Some(u) => Page::of(u),
            None => Some(Page::NewTab),
        }
    }

    pub fn is_internal(&self) -> bool {
        self.page().is_some()
    }

    pub fn title(&self) -> String {
        if let Some(p) = self.page() {
            return p.title().to_string();
        }
        let s = self.state.borrow();
        match s.title.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => s.url.as_ref().map(|u| view::host_label(u.as_str())).unwrap_or_default(),
        }
    }
}

/// Antworten, die später auf demselben Thread ankommen.
enum Later {
    Probe(u64, String),
    Navigation(u64, String),
    Open(String),
}

/// Ergebnisse aus Hintergrund-Threads.
enum Inbox {
    Update(update::Event),
    Import(Source, std::result::Result<Imported, String>),
}

static INBOX: Mutex<Vec<Inbox>> = Mutex::new(Vec::new());
static MAIN: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static LATER: RefCell<Vec<Later>> = const { RefCell::new(Vec::new()) };
}

fn main_window() -> HWND {
    HWND(MAIN.load(Ordering::Relaxed) as *mut _)
}

fn post(msg: u32) {
    // SAFETY: Ein ungültiges Fenster führt nur zu einem Fehler.
    let _ = unsafe { PostMessageW(Some(main_window()), msg, WPARAM(0), LPARAM(0)) };
}

fn send_inbox(item: Inbox) {
    if let Ok(mut i) = INBOX.lock() {
        i.push(item);
    }
    post(WM_EVENTS);
}

fn later(item: Later) {
    LATER.with(|l| l.borrow_mut().push(item));
    post(WM_EVENTS);
}

enum Menu {
    Tab(u64),
    Favorite(String),
    Group(u32),
    MainHeader,
}

/// Was gerade umbenannt wird.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rename {
    Main,
    Group(u32),
}

pub struct App {
    hwnd: HWND,
    overlay: HWND,
    popup: HWND,
    address: HWND,
    search: HWND,
    painter: Painter,
    font: HFONT,
    edit_brush: HBRUSH,
    scale: f32,
    pub private: bool,
    pub maximized: bool,
    minimized_since: Option<Instant>,
    pub layout: Layout,
    hits: [Vec<Hit>; 3],
    pub mouse: Option<(Surface, (f32, f32))>,
    pressed: Option<Act>,
    dragging: Option<u64>,
    /// Ein Eintrag aus „Main“ wird gezogen: seine Adresse, ob er dort verschoben wurde und
    /// wohin er außerhalb abgelegt würde.
    dragging_main: Option<(String, bool, Option<Slot>)>,
    /// Ein gezogener Tab ist über „Main“ (wird dort angepinnt).
    pub drop_main: bool,
    menu: Option<Menu>,
    /// Die Zeilen der Seitenleiste beim letzten Zeichnen und ihre ganze Höhe.
    pub side_rows: RefCell<Vec<SideRow>>,
    pub side_height: Cell<f32>,
    pub groups: Vec<Group>,
    rename: HWND,
    renaming: Option<Rename>,
    /// Seit wann die Maus in der Zone am linken Rand ist (Hover-Modus).
    edge_since: Option<Instant>,

    pub tabs: Vec<Tab>,
    pub active: u64,
    next_id: u64,
    closed: Vec<String>,
    pub tab_scroll: f32,
    pub page_scroll: f32,
    pub rows: Vec<Row>,
    pub favorites: Vec<Favorite>,
    pub info: Option<Info>,
    pub address_focused: bool,
    /// Text, den Vyre selbst ins Adressfeld geschrieben hat (löst keine Vorschläge aus).
    address_text: String,
    pub suggestions: Vec<Suggestion>,
    pub selected: usize,
    overlay_open: bool,
    /// Ausfahr-Animation der Seitenleiste, 0..1.
    overlay_shown: f32,
    pub shown_password: Option<(i64, String)>,
    /// Löschen, das noch einen zweiten Klick braucht.
    pub confirm: Option<String>,

    pub settings: Settings,
    pub history: Arc<Store>,
    pub vault: Vault,
    pub blocker: Arc<Blocker>,
    pub downloads: Downloads,
    shared: Rc<EdgeShared>,
    runtime: EdgeRuntime,
}

// ---------------------------------------------------------------- Start

/// Eigener Fensterklassen-Name pro Profil, damit sich verschiedene Profile nicht verwechseln.
fn class_name(private: bool) -> HSTRING {
    let mut h = DefaultHasher::new();
    data_dir().hash(&mut h);
    HSTRING::from(format!("Vyre{}-{:x}", if private { "Privat" } else { "" }, h.finish()))
}

/// Läuft Vyre schon? Dann dort einen Tab öffnen.
fn hand_over(class: &HSTRING, input: Option<&str>) -> bool {
    // SAFETY: Die Daten leben, bis SendMessageW zurückkommt.
    unsafe {
        let Ok(other) = FindWindowW(class, PCWSTR::null()) else { return false };
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let text = input.unwrap_or("");
        let data = COPYDATASTRUCT {
            dwData: 1,
            cbData: text.len() as u32,
            lpData: text.as_ptr() as *mut _,
        };
        SendMessageW(other, WM_COPYDATA, None, Some(LPARAM(&data as *const _ as isize)));
    }
    true
}

pub fn run(input: Option<String>, private: bool) -> Result<()> {
    let class = class_name(private);
    if hand_over(&class, input.as_deref()) {
        return Ok(());
    }
    // SAFETY: Übliche Einrichtung eines Win32-Programms auf dem Hauptthread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        dark_menus();
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let mut wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        wc.lpszClassName = w!("VyreFlaeche");
        wc.style = CS_DROPSHADOW;
        RegisterClassExW(&wc);

        let settings = Settings::load(!private);
        let place = settings.get().window;
        let [x, y, width, height, max] = place.filter(|p| on_screen(p)).unwrap_or([CW_USEDEFAULT, 0, 0, 0, 0]);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            &class,
            w!("Vyre"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            if width > 0 { width } else { CW_USEDEFAULT },
            if width > 0 { height } else { CW_USEDEFAULT },
            None,
            None,
            Some(instance),
            None,
        )?;
        MAIN.store(hwnd.0 as isize, Ordering::Relaxed);
        dwm(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        let app = App::new(hwnd, instance, settings, private)?;
        APP.with(|a| *a.borrow_mut() = Some(app));
        with(|app| app.start(input));
        // Rahmen neu berechnen, damit die Titelleiste verschwindet.
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        let _ = ShowWindow(hwnd, if max == 1 { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL });
        post(WM_LAYOUT);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !translate(&msg) {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

/// Liegt die gespeicherte Fensterposition noch auf einem Bildschirm?
fn on_screen(p: &[i32; 5]) -> bool {
    let r = RECT { left: p[0] + 40, top: p[1] + 10, right: p[0] + p[2] - 40, bottom: p[1] + 60 };
    // SAFETY: nur eine Abfrage.
    unsafe { !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid() }
}

fn dwm(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: i32) {
    // SAFETY: DWM liest genau vier Bytes.
    let _ = unsafe { DwmSetWindowAttribute(hwnd, attribute, &value as *const i32 as *const _, 4) };
}

/// Dunkle Rechtsklick-Menüs: `SetPreferredAppMode(ForceDark)`, eine Windows-Funktion ohne Namen.
fn dark_menus() {
    // SAFETY: Ordinal 135 hat seit Windows 10 1903 diese Signatur; fehlt es, passiert nichts.
    unsafe {
        let Ok(lib) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let Some(f) = GetProcAddress(lib, windows::core::PCSTR(135 as *const u8)) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(2);
        }
    }
}

/// Führt `f` mit dem Programmzustand aus; `None`, wenn er gerade schon benutzt wird.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

/// Tasten abfangen, bevor sie an ein Fenster gehen. `true`: erledigt.
fn translate(msg: &MSG) -> bool {
    if !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        // Strg+Rücktaste tippt im Eingabefeld sonst ein Kästchen.
        return msg.message == WM_CHAR && msg.wParam.0 == 0x7f;
    }
    with(|app| app.key(msg.hwnd, msg.wParam.0 as u32)).unwrap_or(false)
}

impl App {
    fn new(hwnd: HWND, instance: HINSTANCE, settings: Settings, private: bool) -> Result<Self> {
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let theme = if private { &view::PRIVATE } else { &view::DARK };
        // SAFETY: Fenster werden auf dem UI-Thread angelegt, der sie auch benutzt.
        let (overlay, popup, address, search, rename, edit_brush) = unsafe {
            let window = |ex: WINDOW_EX_STYLE| {
                CreateWindowExW(
                    ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("VyreFlaeche"),
                    PCWSTR::null(),
                    WS_POPUP,
                    0,
                    0,
                    10,
                    10,
                    Some(hwnd),
                    None,
                    Some(instance),
                    None,
                )
            };
            let edit = |id: usize, hint: PCWSTR| -> Result<HWND> {
                let h = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    PCWSTR::null(),
                    WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    0,
                    0,
                    10,
                    10,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                // Grauer Hinweistext, solange das Feld leer ist (EM_SETCUEBANNER).
                SendMessageW(h, 0x1501, Some(WPARAM(1)), Some(LPARAM(hint.0 as isize)));
                Ok(h)
            };
            (
                window(WINDOW_EX_STYLE(0))?,
                window(WINDOW_EX_STYLE(0))?,
                edit(ID_ADDRESS, w!("Suchen oder Adresse eingeben"))?,
                edit(ID_SEARCH, w!("Suchen"))?,
                edit(ID_RENAME, w!("Name"))?,
                CreateSolidBrush(COLORREF(theme.surface.colorref())),
            )
        };
        dwm(popup, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);

        let history = if private {
            Store::in_memory()
        } else {
            Store::open(&dir.join("verlauf.sqlite"))
        };
        // Das private Fenster darf Favoriten und Passwörter benutzen, schreibt aber keinen Verlauf.
        let favorites = if private { Store::open(&dir.join("verlauf.sqlite")).favorites() } else { history.favorites() };
        let history = Arc::new(if private { history.read_only() } else { history });
        let blocker = Blocker::new(dir.join("Filter"), settings.get().adblock_off.iter().cloned().collect());
        let store = (!private).then(|| dir.join("downloads.json"));
        let downloads = Downloads::new(downloads::downloads_dir(), store, || post(WM_EVENTS));
        let shared = Rc::new(EdgeShared {
            main: hwnd,
            history: history.clone(),
            blocker: blocker.clone(),
            settings: settings.clone(),
            upgraded: Default::default(),
            downloads: downloads.clone(),
            download_ops: Default::default(),
            events: Default::default(),
        });
        let profile = dir.join(if private { "WebView2-privat" } else { "WebView2" });
        Ok(Self {
            hwnd,
            overlay,
            popup,
            address,
            search,
            rename,
            renaming: None,
            edge_since: None,
            dragging_main: None,
            drop_main: false,
            side_rows: RefCell::new(Vec::new()),
            side_height: Cell::new(0.0),
            groups: Vec::new(),
            painter: Painter::new()?,
            font: HFONT::default(),
            edit_brush,
            scale: 1.0,
            private,
            maximized: false,
            minimized_since: None,
            layout: Layout::default(),
            hits: Default::default(),
            mouse: None,
            pressed: None,
            dragging: None,
            menu: None,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            closed: Vec::new(),
            tab_scroll: 0.0,
            page_scroll: 0.0,
            rows: Vec::new(),
            favorites,
            info: None,
            address_focused: false,
            address_text: String::new(),
            suggestions: Vec::new(),
            selected: 0,
            overlay_open: false,
            overlay_shown: 0.0,
            shown_password: None,
            confirm: None,
            vault: Vault::open(&dir.join("passwoerter.sqlite")),
            runtime: EdgeRuntime::new(shared.clone(), profile, private),
            settings,
            history,
            blocker,
            downloads,
            shared,
        })
    }

    fn start(&mut self, input: Option<String>) {
        self.set_scale();
        if !self.private {
            if let Some(s) = Session::load(&crate::session::path()) {
                for (url, group) in &s.tabs {
                    self.add_tab(url);
                    if let Some(tab) = self.tabs.last_mut() {
                        tab.group = *group;
                    }
                }
                self.groups = s.groups;
                self.active = self.tabs[s.active.min(self.tabs.len() - 1)].id;
            }
            self.link_main();
        }
        match input.as_deref().and_then(|i| self.resolve(i)) {
            Some(url) => self.active = self.add_tab(url.as_str()),
            None if self.tabs.is_empty() => self.active = self.add_tab(pages::NEW_TAB),
            None => {}
        }
        self.measure();
        self.show_active();
        self.watch_edge();
        let source = self.settings.get().updates.clone();
        if !self.private && source != "aus" && update::due() {
            self.check_update(false);
        }
    }

    fn set_scale(&mut self) {
        // SAFETY: gültiges Fenster; die alte Schrift wird erst nach dem Wechsel gelöscht.
        unsafe {
            self.scale = GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0;
            let font = CreateFontW(
                -(14.0 * self.scale).round() as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI Variable Text"),
            );
            for edit in [self.address, self.search, self.rename] {
                SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
            let old = std::mem::replace(&mut self.font, font);
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }

    // ------------------------------------------------------------ Tabs

    pub fn tab(&self) -> &Tab {
        self.tabs.iter().find(|t| t.id == self.active).unwrap_or(&self.tabs[0])
    }

    fn index(&self) -> usize {
        self.tabs.iter().position(|t| t.id == self.active).unwrap_or(0)
    }

    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn resolve(&self, input: &str) -> Option<Url> {
        crate::search::resolve_input(input, self.settings.get().search_engine.as_deref())
    }

    /// Legt einen schlafenden Tab am Ende an.
    fn add_tab(&mut self, url: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let state = PageState {
            url: Url::parse(url).ok(),
            title: self.history.title_of(url),
            ..Default::default()
        };
        self.tabs.push(Tab {
            id,
            state: Rc::new(RefCell::new(state)),
            view: None,
            hidden_since: None,
            probing: None,
            retry_at: None,
            back: Vec::new(),
            forward: Vec::new(),
            scroll: None,
            crashes: 0,
            group: None,
            main: None,
        });
        id
    }

    /// Öffnet eine Adresse in einem neuen Tab. Im Hintergrund lädt sie erst beim Anklicken.
    fn open_tab(&mut self, url: &str, background: bool) {
        let id = self.add_tab(url);
        if let Some(tab) = self.tabs.pop() {
            let at = (self.index() + 1).min(self.tabs.len());
            self.tabs.insert(at, tab);
        }
        if background {
            self.save_session();
            self.redraw();
        } else {
            self.activate(id);
        }
    }

    fn activate(&mut self, id: u64) {
        if id != self.active {
            let old = self.active;
            if let Some(view) = self.tab_mut(old).and_then(|t| {
                t.hidden_since = Some(Instant::now());
                t.view.as_ref()
            }) {
                view.set_visible(false);
            }
            self.active = id;
        }
        self.shown_password = None;
        self.confirm = None;
        self.page_scroll = 0.0;
        self.set_text(self.search, "");
        self.show_active();
        self.save_session();
    }

    /// Zeigt den aktiven Tab: weckt seine Seite oder zeichnet die eigene Seite.
    fn show_active(&mut self) {
        self.refresh_rows();
        self.measure();
        let internal = self.tab().is_internal();
        if !internal {
            self.wake(self.active);
        }
        let (visible, bounds) = (self.minimized_since.is_none(), self.page_bounds());
        let active = self.active;
        if let Some(tab) = self.tab_mut(active) {
            tab.hidden_since = None;
            tab.probing = None;
            tab.retry_at = None;
            if let Some(v) = &tab.view {
                v.set_bounds(bounds);
                v.set_visible(visible);
            }
        }
        self.update_address();
        self.update_title();
        self.schedule_sleep();
        if self.tab().page() == Some(Page::NewTab) {
            self.focus_address();
        } else if let Some(v) = &self.tab().view {
            v.focus();
        } else {
            self.focus_main();
        }
        self.redraw();
    }

    /// Lädt die Seite eines Tabs, falls er schläft.
    fn wake(&mut self, id: u64) {
        let bounds = self.page_bounds();
        let visible = id == self.active && self.minimized_since.is_none();
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        let Some(url) = self.tabs[i].url().filter(|u| Page::of(u).is_none()) else { return };
        if self.tabs[i].view.is_none() {
            self.blocker.load();
            let view = self.runtime.create_view(id, url, bounds, visible, self.tabs[i].state.clone());
            self.tabs[i].view = Some(view);
        }
    }

    /// Entlädt die Seite eines Tabs. Adresse, Titel, Vor/Zurück und Scrollposition bleiben.
    fn unload(&mut self, id: u64) {
        let Some(tab) = self.tab_mut(id) else { return };
        if tab.view.take().is_none() {
            return;
        }
        tab.probing = None;
        tab.retry_at = None;
        let mut s = tab.state.borrow_mut();
        s.loading = false;
        s.can_back = false;
        s.can_forward = false;
        drop(s);
        // Keine Seite mehr geladen: Engine und Werbefilter ganz aus dem Speicher nehmen.
        if self.tabs.iter().all(|t| t.view.is_none()) {
            self.shared.download_ops.borrow_mut().clear();
            self.runtime.release();
            self.blocker.unload();
        }
        self.redraw();
    }

    /// Lädt `url` im Tab. Eigene Seiten ersetzen die Webseite.
    fn load(&mut self, id: u64, url: Url) {
        let internal = Page::of(&url).is_some();
        let is_active = id == self.active;
        let Some(tab) = self.tab_mut(id) else { return };
        tab.scroll = None;
        tab.crashes = 0;
        if !internal {
            if let Some(v) = &tab.view {
                tab.state.borrow_mut().loading = true;
                v.load(&url);
                if is_active {
                    v.focus();
                }
                return;
            }
        }
        {
            let mut s = tab.state.borrow_mut();
            s.url = Some(url);
            s.title = None;
            s.blocked = 0;
        }
        if internal {
            self.unload(id);
        }
        self.page_scroll = 0.0;
        if id == self.active {
            self.show_active();
        }
        self.save_session();
    }

    /// Öffnet eine Eingabe oder Adresse im aktiven Tab.
    fn go(&mut self, input: &str) {
        if let Some(url) = self.resolve(input) {
            self.load(self.active, url);
        }
    }

    pub fn can_go(&self) -> (bool, bool) {
        let t = self.tab();
        let s = t.state.borrow();
        (s.can_back || !t.back.is_empty(), s.can_forward || (!s.can_back && !t.forward.is_empty()))
    }

    /// Zurück (`true`) oder vor. Über einen Schlaf hinweg geht es mit den gemerkten Adressen weiter.
    fn go_history(&mut self, back: bool) {
        let active = self.active;
        let Some(tab) = self.tab_mut(active) else { return };
        let (can_back, can_forward) = {
            let s = tab.state.borrow();
            (s.can_back, s.can_forward)
        };
        if let Some(v) = tab.view.as_ref().filter(|_| if back { can_back } else { can_forward }) {
            if back { v.go_back() } else { v.go_forward() }
            return;
        }
        if !back && can_back {
            return;
        }
        let Some(target) = (if back { tab.back.pop() } else { tab.forward.pop() }) else { return };
        let Ok(url) = Url::parse(&target) else { return };
        if let Some(now) = tab.url() {
            if back { tab.forward.push(now.into()) } else { tab.back.push(now.into()) }
        }
        // Mit frischer Seite, damit deren eigene Liste wieder zur gemerkten passt.
        tab.view = None;
        self.load(active, url);
    }

    fn close_tab(&mut self, id: u64) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        if let Some(url) = self.tabs[i].url().filter(|u| Page::of(u).is_none()) {
            self.closed.push(url.into());
            self.closed.drain(..self.closed.len().saturating_sub(20));
        }
        if self.tabs.len() == 1 {
            // Der letzte Tab: Vyre schließen, beim nächsten Start kommt ein neuer Tab.
            if self.tabs[0].is_internal() {
                post(WM_CLOSE);
            } else {
                self.load(id, Url::parse(pages::NEW_TAB).expect("feste Adresse"));
                self.tabs[0].back.clear();
                self.tabs[0].forward.clear();
            }
            return;
        }
        self.unload(id);
        self.tabs.remove(i);
        self.prune_groups();
        if id == self.active {
            let next = self.tabs[i.min(self.tabs.len() - 1)].id;
            self.active = next;
            self.activate(next);
        } else {
            self.save_session();
            self.redraw();
        }
    }

    fn save_session(&self) {
        if self.private || self.tabs.is_empty() {
            return;
        }
        let tabs = self
            .tabs
            .iter()
            .map(|t| (t.url().map_or_else(|| pages::NEW_TAB.into(), String::from), t.group))
            .collect();
        Session { tabs, active: self.index(), groups: self.groups.clone() }.save(&crate::session::path());
    }

    // ------------------------------------------------------------ Schlafen

    /// Stellt den Timer nur, solange es etwas zu entladen gibt.
    fn schedule_sleep(&self) {
        let awake = self.tabs.iter().any(|t| {
            t.view.is_some() && (t.id != self.active || self.minimized_since.is_some())
        });
        // SAFETY: Timer am eigenen Fenster.
        unsafe {
            if awake && self.settings.get().sleep_after > 0 {
                SetTimer(Some(self.hwnd), TIMER_SLEEP, 5000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_SLEEP);
            }
        }
    }

    fn sleep_tick(&mut self) {
        let active = self.active;
        let after = Duration::from_secs(self.settings.get().sleep_after as u64);
        let now = Instant::now();
        let mut stuck = Vec::new();
        for tab in &mut self.tabs {
            let Some(view) = &tab.view else { continue };
            let hidden = if tab.id == active {
                self.minimized_since.filter(|t| now - *t >= after * MINIMIZED_FACTOR)
            } else {
                tab.hidden_since.filter(|t| now - *t >= after)
            };
            if hidden.is_none() || tab.retry_at.is_some_and(|t| now < t) {
                continue;
            }
            if let Some(t) = tab.probing {
                if now - t >= PROBE_TIMEOUT {
                    stuck.push(tab.id);
                }
                continue;
            }
            if !view.is_ready() || view.is_playing_audio() || self.shared.has_download(tab.id) {
                tab.retry_at = Some(now + RETRY / 4);
                continue;
            }
            tab.probing = Some(now);
            let id = tab.id;
            view.eval(PROBE_SLEEP, move |json| later(Later::Probe(id, json)));
        }
        for id in stuck {
            log::info!("Tab {id} antwortet nicht und wird entladen");
            self.unload(id);
        }
        self.schedule_sleep();
    }

    /// Legt den Tab nach der Prüfung schlafen, wenn nichts verloren geht.
    fn probed(&mut self, id: u64, json: &str) {
        let Some(tab) = self.tab_mut(id).filter(|t| t.probing.is_some()) else { return };
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let flag = |i: usize| v.get(i).and_then(|x| x.as_bool()).unwrap_or(false);
        if flag(0) || flag(1) {
            tab.probing = None;
            tab.retry_at = Some(Instant::now() + RETRY);
            return;
        }
        let num = |i: usize| v.get(i).and_then(|x| x.as_i64()).unwrap_or(0);
        tab.scroll = Some((num(2), num(3))).filter(|s| *s != (0, 0));
        if let Some(view) = &tab.view {
            view.navigation_history(move |json| later(Later::Navigation(id, json)));
        }
    }

    fn fall_asleep(&mut self, id: u64, json: &str) {
        let Some(tab) = self.tab_mut(id).filter(|t| t.probing.is_some()) else { return };
        let (before, after) = split_history(json);
        if !before.is_empty() || !after.is_empty() {
            tab.back.extend(before);
            let drop = tab.back.len().saturating_sub(50);
            tab.back.drain(..drop);
            tab.forward = after;
        }
        self.unload(id);
        log::info!("Tab {id} schläft");
        self.schedule_sleep();
    }

    // ------------------------------------------------------------ Ereignisse

    fn events(&mut self) {
        let events = std::mem::take(&mut *self.shared.events.borrow_mut());
        for (id, event) in events {
            match event {
                EdgeEvent::Shortcut(s) => self.run_shortcut(s),
                EdgeEvent::Focused => {
                    self.close_suggestions();
                    self.address_focused = false;
                    self.update_address();
                }
                EdgeEvent::OpenTab(url) => {
                    let m = current_modifiers();
                    // SAFETY: nur eine Abfrage. Mittelklick öffnet wie überall im Hintergrund.
                    let middle = unsafe { GetAsyncKeyState(VK_MBUTTON.0 as i32) } & 1 != 0;
                    self.open_tab(&url, (m.ctrl && !m.shift) || middle);
                }
                EdgeEvent::NoHttps(url) => {
                    if let Ok(page) = Url::parse_with_params(pages::INSECURE, [("u", url.replacen("https", "http", 1))]) {
                        self.load(id, page);
                    }
                }
                EdgeEvent::Message(page, message) => self.page_message(id, &page, &message),
                EdgeEvent::Loaded => {
                    let scroll = self.tab_mut(id).and_then(|t| t.scroll.take());
                    if let (Some((x, y)), Some(v)) = (scroll, self.tab_mut(id).and_then(|t| t.view.as_ref())) {
                        v.eval(&format!("scrollTo({x},{y})"), |_| {});
                    }
                    self.save_session();
                }
                EdgeEvent::Broken => {
                    self.unload(id);
                    let Some(tab) = self.tab_mut(id) else { continue };
                    tab.crashes += 1;
                    let again = tab.crashes <= 2;
                    if id != self.active {
                        continue;
                    }
                    if again {
                        self.show_active();
                    } else {
                        self.message("Die Seite ist abgestürzt. Mit F5 lädst du sie neu.");
                    }
                }
            }
        }
        for item in LATER.with(|l| std::mem::take(&mut *l.borrow_mut())) {
            match item {
                Later::Probe(id, json) => self.probed(id, &json),
                Later::Navigation(id, json) => self.fall_asleep(id, &json),
                Later::Open(input) => {
                    if let Some(url) = self.resolve(&input) {
                        self.open_tab(url.as_str(), false);
                    } else if !input.is_empty() {
                        log::warn!("Adresse nicht verstanden");
                    }
                    // SAFETY: eigenes Fenster.
                    unsafe {
                        if IsIconic(self.hwnd).as_bool() {
                            let _ = ShowWindow(self.hwnd, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(self.hwnd);
                    }
                }
            }
        }
        let inbox = INBOX.lock().map(|mut i| std::mem::take(&mut *i)).unwrap_or_default();
        for item in inbox {
            match item {
                Inbox::Update(e) => self.update_event(e),
                Inbox::Import(source, result) => self.imported(source, result),
            }
        }
        if self.tab().page() == Some(Page::Downloads) {
            self.refresh_rows();
        }
        if !self.address_focused {
            self.update_address();
        }
        self.update_title();
        self.redraw_bars();
    }

    fn page_message(&mut self, id: u64, page: &str, message: &str) {
        use crate::pwfill::{self, Message};
        let (Some(origin), Some(message)) = (origin_of(page), pwfill::parse(message)) else { return };
        let script = match message {
            Message::Focus => {
                let logins = self.vault.logins_for(&origin);
                (!logins.is_empty()).then(|| pwfill::show_script(&logins))
            }
            // Eine Seite bekommt nur ihre eigenen Konten.
            Message::Fill(login) => self
                .vault
                .get(login)
                .filter(|l| l.origin == origin)
                .and_then(|l| Some(pwfill::fill_script(&l.username, &self.vault.password(login)?))),
            Message::Submit { username, password } => {
                let known = self.vault.has_exact(&origin, &username, &password) || self.vault.is_never(&origin);
                if !known && !self.private {
                    self.set_info(Some(Info::SavePassword { origin, username, password }));
                }
                None
            }
        };
        if let (Some(s), Some(v)) = (script, self.tab_mut(id).and_then(|t| t.view.as_ref())) {
            v.eval(&s, |_| {});
        }
    }

    fn imported(&mut self, source: Source, result: std::result::Result<Imported, String>) {
        match result {
            Err(e) => self.message(&format!("Import aus {}: {e}", source.name())),
            Ok(data) => {
                let logins = data
                    .logins
                    .iter()
                    .filter(|(url, user, pw)| origin_of(url).is_some_and(|o| self.vault.save(&o, user, pw)))
                    .count();
                let marks = data.bookmarks.iter().filter(|(title, url)| self.history.add_favorite(url, title)).count();
                let visits = self.history.import_visits(&data.history);
                self.favorites = self.history.favorites();
                let mut text = format!("{logins} Passwörter, {marks} Lesezeichen und {visits} Verlaufseinträge übernommen.");
                if data.skipped_passwords > 0 {
                    text += &format!(" {} Passwörter ließen sich nicht lesen.", data.skipped_passwords);
                }
                for note in &data.notes {
                    text += &format!(" {note}");
                }
                self.message(&text);
            }
        }
        self.refresh_rows();
        self.redraw();
    }

    fn update_source(&self) -> String {
        let s = self.settings.get().updates.clone();
        if s.is_empty() || s == "aus" { update::OFFICIAL.into() } else { s }
    }

    fn check_update(&mut self, manual: bool) {
        update::check(self.update_source(), manual, |e| send_inbox(Inbox::Update(e)));
    }

    fn update_event(&mut self, event: update::Event) {
        match event {
            update::Event::Checked { found: Some(m), .. } => self.set_info(Some(Info::Update(m))),
            update::Event::Checked { found: None, manual: true } => self.message("Vyre ist aktuell."),
            update::Event::Checked { .. } => {}
            update::Event::Ready(path) => match update::run_installer(&path) {
                Ok(()) => post(WM_CLOSE),
                Err(e) => self.message(&e),
            },
            update::Event::Failed(e) => {
                log::warn!("Update: {e}");
                if matches!(self.tab().page(), Some(Page::Settings)) || matches!(self.info, Some(Info::Message(_))) {
                    self.message(&format!("Update: {e}"));
                }
            }
        }
    }

    fn message(&mut self, text: &str) {
        self.set_info(Some(Info::Message(text.into())));
    }

    fn set_info(&mut self, info: Option<Info>) {
        self.info = info;
        self.relayout();
        self.redraw();
    }

    // ------------------------------------------------------------ Aktionen

    fn run_shortcut(&mut self, s: Shortcut) {
        match s {
            Shortcut::Address => self.focus_address(),
            Shortcut::Reload => self.reload(),
            Shortcut::NewTab => self.act(Act::NewTab),
            Shortcut::CloseTab => self.close_tab(self.active),
            Shortcut::ReopenTab => {
                if let Some(url) = self.closed.pop() {
                    self.open_tab(&url, false);
                }
            }
            Shortcut::NextTab | Shortcut::PrevTab => {
                let n = self.tabs.len();
                let step = if s == Shortcut::NextTab { 1 } else { n - 1 };
                self.activate(self.tabs[(self.index() + step) % n].id);
            }
            Shortcut::Tab(i) => {
                let i = if i == 8 { self.tabs.len() - 1 } else { i };
                if let Some(id) = self.tabs.get(i).map(|t| t.id) {
                    self.activate(id);
                }
            }
            Shortcut::Sidebar => self.act(Act::ToggleSidebar),
            Shortcut::Favorite => self.act(Act::Favorite),
            Shortcut::History => self.act(Act::OpenPage(pages::HISTORY)),
            Shortcut::Downloads => self.act(Act::OpenPage(pages::DOWNLOADS)),
            Shortcut::Private => {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).arg("--privat").spawn();
                }
            }
            Shortcut::Sleep => {
                // Zum Nachbarn wechseln und sofort entladen.
                let id = self.active;
                if self.tabs.len() > 1 && !self.tab().is_internal() {
                    let n = self.tabs.len();
                    self.activate(self.tabs[(self.index() + n - 1) % n].id);
                    self.unload(id);
                }
            }
            Shortcut::Back => self.go_history(true),
            Shortcut::Forward => self.go_history(false),
        }
    }

    fn reload(&mut self) {
        if self.tab().is_internal() {
            self.refresh_rows();
            return self.redraw();
        }
        match &self.tab().view {
            Some(v) if self.tab().state.borrow().loading => v.stop(),
            Some(v) => v.reload(),
            None => {
                let active = self.active;
                if let Some(t) = self.tab_mut(active) {
                    t.crashes = 0;
                }
                self.set_info(None);
                self.show_active();
            }
        }
    }

    fn act(&mut self, act: Act) {
        // Was sich nicht zurückholen lässt, braucht zwei Klicks.
        if matches!(act, Act::DeletePassword(_) | Act::ClearHistory(_)) {
            let key = format!("{act:?}");
            if self.confirm.as_ref() != Some(&key) {
                self.confirm = Some(key);
                self.refresh_rows();
                return self.redraw();
            }
        }
        self.confirm = None;
        match act {
            Act::Back => self.go_history(true),
            Act::Forward => self.go_history(false),
            Act::Reload => self.reload(),
            Act::ToggleSidebar => {
                let mode = match self.settings.get().sidebar {
                    SidebarMode::Pinned => SidebarMode::Hover,
                    SidebarMode::Hover => SidebarMode::Pinned,
                };
                self.act(Act::Sidebar(mode));
            }
            Act::Sidebar(mode) => {
                self.settings.update(|s| s.sidebar = mode);
                self.close_overlay();
                self.relayout();
                self.watch_edge();
            }
            Act::Favorite => {
                let (url, title) = (self.tab().url(), self.tab().title());
                if let Some(url) = url.filter(|u| Page::of(u).is_none()) {
                    self.toggle_favorite(url.as_str(), &title);
                }
            }
            // SAFETY: eigenes Fenster.
            Act::Minimize => unsafe {
                let _ = ShowWindowAsync(self.hwnd, SW_MINIMIZE);
            },
            Act::Maximize => unsafe {
                let _ = ShowWindowAsync(self.hwnd, if self.maximized { SW_RESTORE } else { SW_MAXIMIZE });
            },
            Act::CloseWindow => post(WM_CLOSE),
            Act::NewTab => {
                // Ein leerer neuer Tab reicht.
                let empty = self.tabs.iter().find(|t| t.page() == Some(Page::NewTab)).map(|t| t.id);
                match empty {
                    Some(id) => self.activate(id),
                    None => {
                        let id = self.add_tab(pages::NEW_TAB);
                        self.activate(id);
                    }
                }
            }
            Act::SelectTab(id) => self.activate(id),
            Act::CloseTab(id) => self.close_tab(id),
            Act::OpenFavorite(url) => {
                // Sein Tab ist offen? Dann dorthin wechseln statt doppelt laden.
                let linked = self.tabs.iter().find(|t| t.main.as_deref() == Some(url.as_str())).map(|t| t.id);
                let same = || self.tabs.iter().find(|t| t.main.is_none() && t.url().is_some_and(|u| u.as_str() == url)).map(|t| t.id);
                let id = match linked.or_else(same) {
                    Some(id) => id,
                    None if self.tab().page() == Some(Page::NewTab) => {
                        let id = self.active;
                        self.go(&url);
                        id
                    }
                    None => self.add_tab(&url),
                };
                if let Some(tab) = self.tab_mut(id) {
                    tab.main = Some(url);
                    tab.group = None;
                }
                self.prune_groups();
                self.activate(id);
            }
            Act::MainHeader => {}
            Act::ToggleGroup(id) => {
                if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
                    g.collapsed = !g.collapsed;
                }
                self.save_session();
                self.redraw();
            }
            Act::OpenPage(url) => {
                let page = Url::parse(url).ok().and_then(|u| Page::of(&u));
                let open = self.tabs.iter().find(|t| t.page() == page).map(|t| t.id);
                match open {
                    Some(id) => self.activate(id),
                    None if self.tab().is_internal() => self.go(url),
                    None => self.open_tab(url, false),
                }
            }
            Act::Go(url) => {
                if current_modifiers().ctrl {
                    self.open_tab(&url, true);
                } else {
                    self.go(&url);
                }
            }
            Act::Suggestion(i) => {
                self.selected = i;
                self.submit_address();
            }
            Act::RemoveTile(i) => self.settings.update(|s| {
                if i < s.tiles.len() {
                    s.tiles.remove(i);
                }
            }),
            Act::Engine(id) => {
                self.settings.update(|s| s.search_engine = Some(id.into()));
                if self.tab().page() == Some(Page::NewTab) {
                    self.focus_address();
                }
            }
            Act::Shield(host) => {
                self.blocker.toggle(&host);
                let allowed = self.blocker.allowed_hosts();
                self.settings.update(|s| s.adblock_off = allowed);
                if !self.tab().is_internal() {
                    self.reload();
                }
            }
            Act::AllowHttp(url) => {
                if let Some(host) = crate::blocker::host_of(&url) {
                    self.settings.update(|s| {
                        if !s.http_allowed.contains(&host) {
                            s.http_allowed.push(host);
                        }
                    });
                    self.go(&url);
                }
            }
            Act::ForbidHttp(host) => self.settings.update(|s| s.http_allowed.retain(|h| *h != host)),
            Act::DeleteHistory(url) => self.history.delete_url(&url),
            Act::ClearHistory(seconds) => self.history.delete_recent(seconds),
            Act::Download(id, op) => {
                match (op, self.downloads.get(id)) {
                    ("open", Some(e)) => downloads::open_file(&e.path),
                    ("folder", Some(e)) => downloads::show_in_folder(&e.path),
                    ("remove", _) => self.downloads.remove(id),
                    _ => self.runtime.download_control(id, op),
                }
            }
            Act::OpenDownloadDir => downloads::open_file(&downloads::downloads_dir()),
            Act::ShowPassword(id) => {
                let hide = self.shown_password.as_ref().is_some_and(|(i, _)| *i == id);
                self.shown_password = if hide { None } else { self.vault.password(id).map(|p| (id, p)) };
            }
            Act::CopyPassword(id) => {
                if let Some(p) = self.vault.password(id) {
                    copy(self.hwnd, &p, true);
                    self.message("Passwort kopiert.");
                }
            }
            Act::DeletePassword(id) => self.vault.delete(id),
            Act::Import(source) => {
                let _ = std::thread::Builder::new()
                    .name("vyre-import".into())
                    .spawn(move || send_inbox(Inbox::Import(source, importer::import(source))));
            }
            Act::SleepAfter(secs) => {
                self.settings.update(|s| s.sleep_after = secs);
                self.schedule_sleep();
            }
            Act::Gpu(on) => {
                self.settings.update(|s| s.gpu = on);
                // Die Engine liest das nur beim Start: alle Seiten entladen, sie wachen neu auf.
                let ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
                for id in ids {
                    self.unload(id);
                }
                self.show_active();
            }
            Act::Updates(on) => self.settings.update(|s| s.updates = if on { String::new() } else { "aus".into() }),
            Act::CheckUpdate => {
                self.message("Suche nach Updates …");
                self.check_update(true);
            }
            Act::InstallUpdate => {
                if let Some(Info::Update(m)) = self.info.take() {
                    self.message(&format!("Vyre {} wird geladen …", m.version));
                    update::download(self.update_source(), m, |e| send_inbox(Inbox::Update(e)));
                }
            }
            Act::SavePassword => {
                if let Some(Info::SavePassword { origin, username, password }) = self.info.take() {
                    self.vault.save(&origin, &username, &password);
                }
                self.set_info(None);
            }
            Act::NeverSave => {
                if let Some(Info::SavePassword { origin, .. }) = self.info.take() {
                    self.vault.never_save(&origin);
                }
                self.set_info(None);
            }
            Act::CloseInfo => self.set_info(None),
            Act::Refresh => {}
        }
        self.refresh_rows();
        self.redraw();
    }

    fn toggle_favorite(&mut self, url: &str, title: &str) {
        if self.private {
            return;
        }
        let pinned = self.history.toggle_favorite(url, title);
        self.favorites = self.history.favorites();
        if pinned {
            // Der offene Tab dazu wandert nach „Main“.
            if !self.tabs.iter().any(|t| t.main.as_deref() == Some(url))
                && let Some(tab) = self.tabs.iter_mut().find(|t| t.url().is_some_and(|u| u.as_str() == url))
            {
                tab.main = Some(url.to_string());
                tab.group = None;
            }
        } else {
            for tab in self.tabs.iter_mut().filter(|t| t.main.as_deref() == Some(url)) {
                tab.main = None;
            }
        }
        self.prune_groups();
        self.save_session();
    }

    /// Nach dem Start: offene Tabs mit der Adresse eines Eintrags in „Main“ gehören dorthin.
    fn link_main(&mut self) {
        for f in &self.favorites {
            if self.tabs.iter().any(|t| t.main.as_deref() == Some(f.url.as_str())) {
                continue;
            }
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.main.is_none() && t.url().is_some_and(|u| u.as_str() == f.url)) {
                tab.main = Some(f.url.clone());
                tab.group = None;
            }
        }
    }

    /// Gruppen ohne Tabs verschwinden.
    fn prune_groups(&mut self) {
        let tabs = &self.tabs;
        self.groups.retain(|g| tabs.iter().any(|t| t.group == Some(g.id) && t.main.is_none()));
    }

    /// Neue Gruppe mit einem Tab; die erste noch freie Farbe, der Name wird gleich eingetippt.
    fn new_group(&mut self, tab: u64) {
        let id = self.groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
        let color = (0..view::GROUP_COLORS.len() as u8)
            .find(|c| !self.groups.iter().any(|g| g.color == *c))
            .unwrap_or((self.groups.len() % view::GROUP_COLORS.len()) as u8);
        self.groups.push(Group { id, name: "Neue Gruppe".into(), color, collapsed: false });
        if let Some(t) = self.tab_mut(tab) {
            t.group = Some(id);
        }
        self.prune_groups();
        self.save_session();
        self.redraw();
        self.start_rename(Rename::Group(id));
    }

    /// Pinnt einen Tab in „Main“ an (abgelegt beim Ziehen).
    fn pin_tab(&mut self, id: u64) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return };
        let Some(url) = tab.url().filter(|_| !tab.is_internal() && !self.private) else {
            return self.message("Eigene Seiten lassen sich nicht anpinnen.");
        };
        let (url, title) = (String::from(url), tab.title());
        if self.tabs.iter().any(|t| t.main.as_deref() == Some(url.as_str())) {
            return;
        }
        self.history.add_favorite(&url, &title);
        self.favorites = self.history.favorites();
        if let Some(tab) = self.tab_mut(id) {
            tab.main = Some(url);
            tab.group = None;
        }
        self.prune_groups();
    }

    /// Ein Eintrag wurde aus „Main“ herausgezogen: er wird ein normaler Tab an der Stelle.
    fn unpin(&mut self, url: &str, slot: Slot) {
        if self.private {
            return;
        }
        self.history.remove_favorite(url);
        self.favorites = self.history.favorites();
        let id = match self.tabs.iter_mut().find(|t| t.main.as_deref() == Some(url)) {
            Some(tab) => {
                tab.main = None;
                tab.id
            }
            // Noch nicht offen: kommt als schlafender Tab dorthin.
            None => self.add_tab(url),
        };
        self.move_tab(id, slot);
        self.prune_groups();
    }

    /// Legt einen Tab an einer Stelle der Liste ab (auch in eine Gruppe hinein oder heraus).
    /// `true`, wenn sich etwas geändert hat.
    fn move_tab(&mut self, id: u64, slot: Slot) -> bool {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else { return false };
        let first_of = |g: u32| self.tabs.iter().position(|t| t.group == Some(g) && t.id != id && t.main.is_none());
        let (group, to) = match slot {
            Slot::GroupHead(g) => (Some(g), first_of(g).unwrap_or(from)),
            Slot::Tab(other) if other != id => {
                let Some(i) = self.tabs.iter().position(|t| t.id == other) else { return false };
                (self.tabs[i].group, i)
            }
            Slot::End => (None, self.tabs.len() - 1),
            _ => return false,
        };
        if self.tabs[from].group == group && from == to {
            return false;
        }
        let mut tab = self.tabs.remove(from);
        tab.group = group;
        self.tabs.insert(to.min(self.tabs.len()), tab);
        true
    }

    // ------------------------------------------------------------ Umbenennen

    /// Zeigt ein Eingabefeld über dem Kopf von „Main“ oder einer Gruppe.
    fn start_rename(&mut self, what: Rename) {
        let slot = match what {
            Rename::Main => Slot::MainHead,
            Rename::Group(id) => Slot::GroupHead(id),
        };
        self.renaming = Some(what);
        self.close_overlay();
        self.relayout();
        // Gleich zeichnen, damit die Zeilen (auch die einer neuen Gruppe) bekannt sind.
        // SAFETY: eigenes Fenster.
        let _ = unsafe { UpdateWindow(self.hwnd) };
        let Some(row) = self.side_rows.borrow().iter().find(|r| r.slot == slot).copied() else {
            self.renaming = None;
            return self.relayout();
        };
        let name = match what {
            Rename::Main => self.settings.get().main_name.clone(),
            Rename::Group(id) => self.groups.iter().find(|g| g.id == id).map(|g| g.name.clone()).unwrap_or_default(),
        };
        let y = self.layout.side.y + row.top - self.tab_scroll;
        let r = Rect::new(18.0, y + (row.bottom - row.top - 22.0) / 2.0, view::SIDEBAR - 60.0, 22.0).px(self.scale);
        self.set_text(self.rename, &name);
        // SAFETY: eigenes Eingabefeld.
        unsafe {
            let _ = SetWindowPos(
                self.rename,
                Some(HWND_TOP),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_SHOWWINDOW,
            );
            let _ = SetFocus(Some(self.rename));
            SendMessageW(self.rename, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    /// Übernimmt den Namen (`keep`) oder verwirft ihn und blendet das Feld aus.
    fn finish_rename(&mut self, keep: bool) {
        let Some(what) = self.renaming.take() else { return };
        let name = text_of(self.rename).trim().to_string();
        // SAFETY: eigenes Eingabefeld.
        let _ = unsafe { ShowWindow(self.rename, SW_HIDE) };
        if keep && !name.is_empty() {
            match what {
                Rename::Main => self.settings.update(|s| s.main_name = name),
                Rename::Group(id) => {
                    if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
                        g.name = name;
                    }
                    self.save_session();
                }
            }
        }
        match &self.tab().view {
            Some(v) => v.focus(),
            None => self.focus_main(),
        }
        self.relayout();
    }

    // ------------------------------------------------------------ Hover-Zone

    /// Im Hover-Modus wird die Maus regelmäßig abgefragt, sonst nicht.
    fn watch_edge(&mut self) {
        let hover = self.settings.get().sidebar == SidebarMode::Hover;
        self.edge_since = None;
        // SAFETY: Timer am eigenen Fenster.
        unsafe {
            if hover {
                SetTimer(Some(self.hwnd), TIMER_EDGE, 40, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_EDGE);
            }
        }
    }

    /// Ist die Maus in der Zone am linken Rand (24 px, über der ganzen Höhe unter der oberen
    /// Leiste)? Nach kurzer Zeit fährt die Leiste aus, direkt am Fensterrand sofort.
    fn edge_tick(&mut self) {
        if self.overlay_open || self.renaming.is_some() || self.minimized_since.is_some() {
            self.edge_since = None;
            return;
        }
        // SAFETY: nur Abfragen.
        let (cursor, foreground, button) = unsafe {
            let mut c = POINT::default();
            let _ = GetCursorPos(&mut c);
            let mut origin = POINT::default();
            let _ = ClientToScreen(self.hwnd, &mut origin);
            let at = ((c.x - origin.x) as f32 / self.scale, (c.y - origin.y) as f32 / self.scale);
            (at, GetForegroundWindow() == self.hwnd, GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0)
        };
        let (x, y) = cursor;
        let bottom = self.layout.side.y + self.layout.side.h;
        let inside = foreground && !button && x >= 0.0 && x < view::HOVER_ZONE && y > view::TOP && y < bottom;
        if !inside {
            self.edge_since = None;
            return;
        }
        let since = *self.edge_since.get_or_insert_with(Instant::now);
        if x < 2.0 || since.elapsed() >= EDGE_DELAY {
            self.edge_since = None;
            self.open_overlay();
        }
    }

    fn refresh_rows(&mut self) {
        let rows = match (self.tab().page(), self.tab().url()) {
            (Some(p), Some(url)) if p != Page::NewTab => {
                let filter = if p.has_search() { text_of(self.search) } else { String::new() };
                pages::rows(self, p, &url, filter.trim())
            }
            _ => Vec::new(),
        };
        self.rows = rows;
    }

    /// Arbeitsspeicher in MB wie im Task-Manager: Vyre selbst und die WebView2-Prozesse.
    pub fn memory(&self) -> (u64, u64) {
        let own = private_memory(std::process::id());
        let web: u64 = self.runtime.process_ids().into_iter().map(private_memory).sum();
        (own >> 20, web >> 20)
    }

    // ------------------------------------------------------------ Adressfeld

    fn focus_main(&mut self) {
        self.address_focused = false;
        // SAFETY: eigenes Fenster.
        let _ = unsafe { SetFocus(Some(self.hwnd)) };
    }

    fn focus_address(&mut self) {
        // SAFETY: eigenes Eingabefeld.
        let _ = unsafe { SetFocus(Some(self.address)) };
        self.address_got_focus();
    }

    fn address_got_focus(&mut self) {
        self.address_focused = true;
        self.update_address();
        // SAFETY: eigenes Eingabefeld.
        unsafe { SendMessageW(self.address, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1))) };
        self.redraw_bars();
    }

    /// Zeigt die Adresse des aktiven Tabs: im Fokus ganz, sonst ohne "https://".
    fn update_address(&mut self) {
        let tab = self.tab();
        let text = match tab.url() {
            Some(u) if !tab.is_internal() => {
                let full = String::from(u);
                if self.address_focused {
                    full
                } else {
                    full.strip_prefix("https://").unwrap_or(&full).trim_end_matches('/').to_string()
                }
            }
            _ => String::new(),
        };
        if text != self.address_text || (text.is_empty() && !self.address_focused) {
            self.address_text = text.clone();
            self.set_text(self.address, &text);
        }
    }

    fn set_text(&self, edit: HWND, text: &str) {
        if text_of(edit) != text {
            // SAFETY: eigenes Eingabefeld.
            let _ = unsafe { SetWindowTextW(edit, &HSTRING::from(text)) };
        }
    }

    fn update_title(&self) {
        let title = format!("{} – Vyre{}", self.tab().title(), if self.private { " (privat)" } else { "" });
        // SAFETY: eigenes Fenster.
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(title)) };
    }

    /// Meldung eines Eingabefelds: Fokus oder neuer Text.
    fn edit_event(&mut self, id: usize, code: u32) {
        match (id, code) {
            (ID_ADDRESS, EN_SETFOCUS) if !self.address_focused => self.address_got_focus(),
            (ID_ADDRESS, EN_KILLFOCUS) => {
                // SAFETY: nur eine Abfrage.
                if unsafe { GetFocus() } != self.address {
                    self.address_focused = false;
                    self.close_suggestions();
                    self.update_address();
                    self.redraw_bars();
                }
            }
            (ID_ADDRESS, EN_CHANGE) if self.address_focused => {
                let text = text_of(self.address);
                if text != self.address_text {
                    self.address_text = text.clone();
                    self.suggest(&text);
                }
            }
            (ID_RENAME, EN_KILLFOCUS) => self.finish_rename(true),
            (ID_SEARCH, EN_CHANGE) => {
                self.page_scroll = 0.0;
                self.refresh_rows();
                self.redraw_content();
            }
            _ => {}
        }
    }

    fn suggest(&mut self, text: &str) {
        let text = text.trim();
        self.selected = 0;
        self.suggestions.clear();
        if let Some(url) = self.resolve(text) {
            let search = crate::search::search_url(text, self.settings.get().search_engine.as_deref()).as_ref() == Some(&url);
            let sub = if search { "Suchen" } else { "Öffnen" };
            self.suggestions.push(Suggestion { title: text.into(), sub: sub.into(), url: url.into(), search });
            for e in self.history.suggest(text, 6) {
                let short = e.url.split("://").nth(1).unwrap_or(&e.url).trim_end_matches('/').to_string();
                let title = if e.title.is_empty() { short.clone() } else { e.title };
                self.suggestions.push(Suggestion { title, sub: short, url: e.url, search: false });
            }
        }
        self.place_popup();
    }

    fn place_popup(&mut self) {
        if self.suggestions.is_empty() {
            return self.close_suggestions();
        }
        let pill = self.layout.pill;
        let h = self.suggestions.len() as f32 * view::SUGGESTION + 8.0;
        let r = Rect::new(pill.x, pill.y + pill.h + 6.0, pill.w, h).px(self.scale);
        let mut at = POINT { x: r.left, y: r.top };
        // SAFETY: eigene Fenster.
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut at);
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let _ = SetWindowPos(self.popup, Some(HWND_TOP), at.x, at.y, r.right - r.left, r.bottom - r.top, flags);
            let _ = InvalidateRect(Some(self.popup), None, false);
        }
    }

    fn close_suggestions(&mut self) {
        self.suggestions.clear();
        self.selected = 0;
        self.hits[Surface::Suggestions as usize].clear();
        // SAFETY: eigenes Fenster.
        let _ = unsafe { ShowWindow(self.popup, SW_HIDE) };
    }

    fn submit_address(&mut self) {
        let chosen = self.suggestions.get(self.selected).map(|s| s.url.clone());
        let target = chosen.unwrap_or_else(|| text_of(self.address));
        self.close_suggestions();
        if target.trim().is_empty() {
            return;
        }
        self.address_focused = false;
        self.focus_main();
        self.go(&target);
    }

    // ------------------------------------------------------------ Tastatur und Maus

    /// `true`, wenn die Taste verarbeitet ist.
    fn key(&mut self, target: HWND, vk: u32) -> bool {
        // Tasten in der Seite meldet WebView2 selbst.
        if target == self.rename {
            match VIRTUAL_KEY(vk as u16) {
                VK_RETURN => self.finish_rename(true),
                VK_ESCAPE => self.finish_rename(false),
                _ => return false,
            }
            return true;
        }
        if ![self.hwnd, self.address, self.search].contains(&target) {
            return false;
        }
        if let Some(s) = shortcut(vk, current_modifiers()) {
            self.run_shortcut(s);
            return true;
        }
        let key = VIRTUAL_KEY(vk as u16);
        if target == self.address {
            match key {
                VK_RETURN => self.submit_address(),
                VK_ESCAPE => {
                    if self.suggestions.is_empty() {
                        match &self.tab().view {
                            Some(v) => v.focus(),
                            None => self.focus_main(),
                        }
                        self.address_focused = false;
                    } else {
                        self.close_suggestions();
                    }
                    self.address_text.clear();
                    self.update_address();
                    self.redraw_bars();
                }
                VK_DOWN | VK_UP if !self.suggestions.is_empty() => {
                    let n = self.suggestions.len();
                    self.selected = (self.selected + if key == VK_DOWN { 1 } else { n - 1 }) % n;
                    // SAFETY: eigenes Fenster.
                    let _ = unsafe { InvalidateRect(Some(self.popup), None, false) };
                }
                _ => return false,
            }
            return true;
        }
        if target == self.search && key == VK_ESCAPE {
            self.focus_main();
            return true;
        }
        if target == self.hwnd {
            let page = self.layout.content.h * 0.85;
            let by = match key {
                VK_DOWN => 60.0,
                VK_UP => -60.0,
                VK_NEXT | VK_SPACE => page,
                VK_PRIOR => -page,
                VK_HOME => f32::MIN,
                VK_END => f32::MAX,
                _ => return false,
            };
            self.scroll_page(by);
            return true;
        }
        false
    }

    fn surface(&self, hwnd: HWND) -> Surface {
        match hwnd {
            h if h == self.overlay => Surface::Overlay,
            h if h == self.popup => Surface::Suggestions,
            _ => Surface::Main,
        }
    }

    fn hit(&self, s: Surface, at: (f32, f32)) -> Option<&Hit> {
        self.hits[s as usize].iter().rev().find(|h| h.rect.contains(at))
    }

    /// Alle Flächen unter der Maus; ändert sich das, muss neu gezeichnet werden.
    fn under(&self, m: Option<(Surface, (f32, f32))>) -> Vec<usize> {
        let Some((s, at)) = m else { return Vec::new() };
        let mut v: Vec<usize> =
            self.hits[s as usize].iter().enumerate().filter(|(_, h)| h.rect.contains(at)).map(|(i, _)| i).collect();
        v.push(1000 + s as usize);
        v
    }

    fn mouse_move(&mut self, s: Surface, at: (f32, f32)) {
        let before = (self.mouse.map(|(s, _)| s), self.under(self.mouse));
        self.mouse = Some((s, at));
        if before != (Some(s), self.under(self.mouse)) {
            self.redraw_hover(before.0);
            self.redraw_hover(Some(s));
        }
        let side = match s {
            Surface::Overlay => Rect::new(0.0, 0.0, view::SIDEBAR, self.layout.side.h),
            _ => self.layout.side,
        };
        if let Some(id) = self.dragging {
            // Über „Main“ wird der Tab beim Loslassen angepinnt, sonst wandert er gleich mit.
            let slot = self.side_slot(side, at.1);
            let into_main = matches!(slot, Slot::MainHead | Slot::Main(_));
            let mut changed = into_main != self.drop_main;
            self.drop_main = into_main;
            if !into_main {
                changed |= self.move_tab(id, slot);
            }
            if changed {
                self.redraw_hover(Some(s));
            }
        }
        if let Some((url, moved, _)) = self.dragging_main.clone() {
            let slot = self.side_slot(side, at.1);
            let out = match slot {
                Slot::Main(j) => {
                    // Innerhalb von „Main“ verschieben.
                    if let Some(from) = self.favorites.iter().position(|f| f.url == url).filter(|f| *f != j)
                        && j < self.favorites.len()
                    {
                        let f = self.favorites.remove(from);
                        self.favorites.insert(j, f);
                        self.dragging_main = Some((url, true, None));
                        self.redraw_hover(Some(s));
                        return;
                    }
                    None
                }
                Slot::MainHead => None,
                other => Some(other),
            };
            self.dragging_main = Some((url, moved, out));
        }
        // Am linken Rand fährt die Seitenleiste aus.
        let edge = s == Surface::Main && at.0 < view::EDGE && at.1 > view::TOP;
        if edge && self.settings.get().sidebar == SidebarMode::Hover {
            self.open_overlay();
        }
    }

    fn mouse_down(&mut self, s: Surface, at: (f32, f32)) {
        self.pressed = self.hit(s, at).map(|h| h.act.clone());
        match &self.pressed {
            Some(Act::SelectTab(id)) => self.dragging = Some(*id),
            Some(Act::OpenFavorite(url)) => self.dragging_main = Some((url.clone(), false, None)),
            _ => {}
        }
        if s == Surface::Main && self.pressed.is_none() {
            self.close_suggestions();
            self.focus_main();
            self.update_address();
            self.redraw_bars();
        }
    }

    fn mouse_up(&mut self, s: Surface, at: (f32, f32)) {
        let pressed = self.pressed.take();
        if let Some(id) = self.dragging.take() {
            if std::mem::take(&mut self.drop_main) {
                self.pin_tab(id);
            }
            self.prune_groups();
            self.save_session();
            self.redraw();
        }
        if let Some((url, moved, out)) = self.dragging_main.take() {
            match out {
                Some(slot) => {
                    self.unpin(&url, slot);
                    self.save_session();
                    return self.redraw();
                }
                None if moved => {
                    let urls: Vec<String> = self.favorites.iter().map(|f| f.url.clone()).collect();
                    self.history.set_favorite_order(&urls);
                    return self.redraw();
                }
                None => {}
            }
        }
        // Nur auslösen, wenn auf derselben Fläche losgelassen wird.
        if let (Some(p), Some(h)) = (pressed, self.hit(s, at)) {
            if format!("{p:?}") == format!("{:?}", h.act) {
                self.act(p);
            }
        }
    }

    fn middle_click(&mut self, s: Surface, at: (f32, f32)) {
        // SAFETY: setzt nur den "seit der letzten Abfrage gedrückt"-Merker zurück.
        unsafe { GetAsyncKeyState(VK_MBUTTON.0 as i32) };
        match self.hit(s, at).map(|h| h.act.clone()) {
            Some(Act::SelectTab(id) | Act::CloseTab(id)) => self.close_tab(id),
            Some(Act::OpenFavorite(url) | Act::Go(url)) => self.open_tab(&url, true),
            _ => {}
        }
    }

    fn right_click(&mut self, s: Surface, at: (f32, f32)) {
        self.menu = match self.hit(s, at).map(|h| h.act.clone()) {
            Some(Act::SelectTab(id) | Act::CloseTab(id)) => Some(Menu::Tab(id)),
            Some(Act::OpenFavorite(url)) => Some(Menu::Favorite(url)),
            Some(Act::ToggleGroup(id)) => Some(Menu::Group(id)),
            Some(Act::MainHeader) => Some(Menu::MainHeader),
            _ => None,
        };
        if self.menu.is_some() {
            post(WM_MENU);
        }
    }

    fn wheel(&mut self, s: Surface, at: (f32, f32), delta: f32) {
        let by = -delta * 80.0;
        let on_side = s == Surface::Overlay || self.layout.side.contains(at);
        if on_side {
            self.tab_scroll = (self.tab_scroll + by).clamp(0.0, self.max_tab_scroll());
            self.redraw_hover(Some(s));
        } else if s == Surface::Main {
            self.scroll_page(by);
        }
    }

    fn scroll_page(&mut self, by: f32) {
        if self.tab().page().is_none_or(|p| p == Page::NewTab) {
            return;
        }
        let max = (self.page_height() - self.layout.content.h).max(0.0);
        self.page_scroll = (self.page_scroll + by).clamp(0.0, max);
        self.redraw_content();
    }

    // ------------------------------------------------------------ Rechtsklick-Menüs

    fn menu_items(&self) -> Vec<(u32, String)> {
        let item = |id: u32, label: &str| (id, label.to_string());
        let sep = || (0, String::new());
        match &self.menu {
            Some(Menu::Tab(id)) => {
                let Some(tab) = self.tabs.iter().find(|t| t.id == *id) else { return Vec::new() };
                let mut v = Vec::new();
                if !tab.is_internal() {
                    let pinned = tab.main.is_some();
                    v.extend([item(1, "Neu laden"), item(2, "Duplizieren")]);
                    v.push(item(3, if pinned { "Aus Main lösen" } else { "In Main anpinnen" }));
                    v.extend([item(4, "Zum Schnellzugriff"), item(5, "Adresse kopieren")]);
                }
                if tab.main.is_none() {
                    // Gruppen: neue Gruppe, in eine andere, aus der Gruppe heraus.
                    v.push(sep());
                    v.push(item(20, "Zu neuer Gruppe"));
                    for (i, g) in self.groups.iter().enumerate().filter(|(_, g)| tab.group != Some(g.id)) {
                        let name = if g.name.trim().is_empty() { "Gruppe" } else { g.name.as_str() };
                        v.push((100 + i as u32, format!("In Gruppe „{name}“")));
                    }
                    if tab.group.is_some() {
                        v.push(item(21, "Aus Gruppe nehmen"));
                    }
                }
                v.push(sep());
                if !tab.is_internal() && tab.view.is_some() {
                    v.push(item(6, "Jetzt schlafen legen"));
                }
                v.push(item(7, "Schließen"));
                if self.tabs.len() > 1 {
                    v.push(item(8, "Andere schließen"));
                }
                v
            }
            Some(Menu::Favorite(url)) => {
                let open = self.tabs.iter().any(|t| t.main.as_deref() == Some(url.as_str()));
                let mut v = vec![item(10, "In neuem Tab öffnen"), item(5, "Adresse kopieren"), sep()];
                if open {
                    v.push(item(11, "Tab schließen"));
                }
                v.push(item(3, "Aus Main lösen"));
                v
            }
            Some(Menu::Group(id)) => {
                let Some(g) = self.groups.iter().find(|g| g.id == *id) else { return Vec::new() };
                let mut v = vec![item(30, "Umbenennen"), item(31, if g.collapsed { "Aufklappen" } else { "Zuklappen" }), sep()];
                for (i, (_, name)) in view::GROUP_COLORS.iter().enumerate() {
                    let mark = if g.color as usize == i { "● " } else { "" };
                    v.push((40 + i as u32, format!("{mark}{name}")));
                }
                v.extend([sep(), item(32, "Gruppe auflösen"), item(33, "Tabs der Gruppe schließen")]);
                v
            }
            Some(Menu::MainHeader) => vec![item(30, "Umbenennen")],
            None => Vec::new(),
        }
    }

    fn menu_command(&mut self, command: u32) {
        match self.menu.take() {
            Some(Menu::Tab(id)) => {
                let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return };
                let (url, title) = (tab.url().map(String::from).unwrap_or_default(), tab.title());
                match command {
                    1 => {
                        self.activate(id);
                        self.reload();
                    }
                    2 => self.open_tab(&url, false),
                    3 => match self.tab_mut(id).and_then(|t| t.main.clone()) {
                        Some(main) => self.toggle_favorite(&main, &title),
                        None => {
                            self.pin_tab(id);
                            self.save_session();
                        }
                    },
                    4 => self.settings.update(|s| s.tiles.push(Tile::new(&title, &url))),
                    5 => copy(self.hwnd, &url, false),
                    6 if id == self.active => self.run_shortcut(Shortcut::Sleep),
                    6 => self.unload(id),
                    7 => self.close_tab(id),
                    8 => {
                        self.activate(id);
                        let others: Vec<u64> = self.tabs.iter().map(|t| t.id).filter(|t| *t != id).collect();
                        for t in others {
                            self.close_tab(t);
                        }
                    }
                    20 => return self.new_group(id),
                    21 => {
                        if let Some(t) = self.tab_mut(id) {
                            t.group = None;
                        }
                        // Hinter die übrigen Tabs der Gruppe, damit die Reihenfolge stimmt.
                        self.prune_groups();
                        self.save_session();
                    }
                    c if c >= 100 => {
                        if let Some(g) = self.groups.get((c - 100) as usize).map(|g| g.id) {
                            self.move_tab(id, Slot::GroupHead(g));
                            if let Some(t) = self.tab_mut(id) {
                                t.group = Some(g);
                            }
                            self.prune_groups();
                            self.save_session();
                        }
                    }
                    _ => {}
                }
            }
            Some(Menu::Favorite(url)) => match command {
                10 => self.open_tab(&url, false),
                5 => copy(self.hwnd, &url, false),
                3 => self.toggle_favorite(&url, ""),
                11 => {
                    // Der Eintrag bleibt in Main, nur der Tab geht zu.
                    if let Some(id) = self.tabs.iter().find(|t| t.main.as_deref() == Some(url.as_str())).map(|t| t.id) {
                        self.close_tab(id);
                    }
                }
                _ => {}
            },
            Some(Menu::Group(id)) => match command {
                30 => return self.start_rename(Rename::Group(id)),
                31 => self.act(Act::ToggleGroup(id)),
                c @ 40..48 => {
                    if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
                        g.color = (c - 40) as u8;
                    }
                    self.save_session();
                }
                32 => {
                    for t in self.tabs.iter_mut().filter(|t| t.group == Some(id)) {
                        t.group = None;
                    }
                    self.prune_groups();
                    self.save_session();
                }
                33 => {
                    let ids: Vec<u64> = self.tabs.iter().filter(|t| t.group == Some(id)).map(|t| t.id).collect();
                    for t in ids {
                        self.close_tab(t);
                    }
                    self.prune_groups();
                    self.save_session();
                }
                _ => {}
            },
            Some(Menu::MainHeader) => {
                if command == 30 {
                    return self.start_rename(Rename::Main);
                }
            }
            None => {}
        }
        self.redraw();
    }

    // ------------------------------------------------------------ Seitenleiste im Hover-Modus

    fn open_overlay(&mut self) {
        if self.overlay_open {
            return;
        }
        self.overlay_open = true;
        // SAFETY: Timer am eigenen Fenster.
        unsafe { SetTimer(Some(self.hwnd), TIMER_OVERLAY, 15, None) };
    }

    fn close_overlay(&mut self) {
        self.overlay_open = false;
        self.overlay_shown = 0.0;
        self.hits[Surface::Overlay as usize].clear();
        // SAFETY: eigene Fenster.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_OVERLAY);
            let _ = ShowWindow(self.overlay, SW_HIDE);
        }
    }

    /// Fährt die Leiste aus oder ein und schließt sie, wenn die Maus weg ist.
    fn overlay_tick(&mut self) {
        // SAFETY: eigene Fenster.
        unsafe {
            let mut c = POINT::default();
            let _ = GetCursorPos(&mut c);
            let mut origin = POINT::default();
            let _ = ClientToScreen(self.hwnd, &mut origin);
            let r = Rect::new(-8.0, view::TOP - 4.0, view::SIDEBAR + 20.0, self.layout.side.h + 8.0);
            let inside = r.contains(((c.x - origin.x) as f32 / self.scale, (c.y - origin.y) as f32 / self.scale));
            let keep = inside || self.dragging.is_some() || self.dragging_main.is_some() || self.menu.is_some();
            let before = self.overlay_shown;
            self.overlay_shown = (before + if keep { 0.14 } else { -0.14 }).clamp(0.0, 1.0);
            if self.overlay_shown == 0.0 {
                return self.close_overlay();
            }
            if self.overlay_shown == before {
                // Fertig ausgefahren: nur noch ab und zu nach der Maus sehen.
                SetTimer(Some(self.hwnd), TIMER_OVERLAY, 120, None);
                return;
            }
            SetTimer(Some(self.hwnd), TIMER_OVERLAY, 15, None);
            let eased = 1.0 - (1.0 - self.overlay_shown).powi(3);
            let area = Rect::new(0.0, view::TOP, view::SIDEBAR * eased, self.layout.side.h).px(self.scale);
            let _ = SetWindowPos(
                self.overlay,
                Some(HWND_TOP),
                origin.x + area.left,
                origin.y + area.top,
                area.right - area.left,
                area.bottom - area.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.overlay), None, false);
        }
    }

    // ------------------------------------------------------------ Fenster

    fn page_bounds(&self) -> (i32, i32, u32, u32) {
        let r = self.layout.content.px(self.scale);
        (r.left, r.top, (r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
    }

    /// Berechnet, wo alles liegt.
    fn measure(&mut self) {
        let mut r = RECT::default();
        // SAFETY: eigenes Fenster.
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
            self.maximized = IsZoomed(self.hwnd).as_bool();
        }
        if r.right == 0 || r.bottom == 0 {
            return;
        }
        let (w, h) = (r.right as f32 / self.scale, r.bottom as f32 / self.scale);
        // Beim Umbenennen steht die Leiste kurz fest: die ausgefahrene kann keine Tastatur bekommen.
        let mode = if self.renaming.is_some() { SidebarMode::Pinned } else { self.settings.get().sidebar };
        let page = self.tab().page();
        self.layout = Layout::new(w, h, mode, self.info.is_some(), page.is_none());
        self.tab_scroll = self.tab_scroll.min(self.max_tab_scroll());
        // Eingabefelder: so hoch wie eine Zeile und senkrecht in der Mitte.
        let place = |edit: HWND, area: Rect, show: bool| {
            let h = 19.0;
            let a = Rect::new(area.x, area.y + (area.h - h) / 2.0, area.w, h).px(self.scale);
            let show = if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
            // SAFETY: eigenes Eingabefeld.
            unsafe {
                let _ = SetWindowPos(
                    edit,
                    None,
                    a.left,
                    a.top,
                    a.right - a.left,
                    a.bottom - a.top,
                    SWP_NOZORDER | SWP_NOACTIVATE | show,
                );
            }
        };
        place(self.address, self.layout.address, true);
        let s = self.page_search_rect();
        place(self.search, Rect::new(s.x + 36.0, s.y, s.w - 46.0, s.h), page.is_some_and(|p| p.has_search()));
    }

    fn relayout(&mut self) {
        self.measure();
        let bounds = self.page_bounds();
        if let Some(v) = &self.tab().view {
            v.set_bounds(bounds);
        }
        if !self.suggestions.is_empty() {
            self.place_popup();
        }
        self.redraw();
    }

    fn resized(&mut self) {
        // SAFETY: nur eine Abfrage.
        let minimized = unsafe { IsIconic(self.hwnd) }.as_bool();
        if minimized != self.minimized_since.is_some() {
            self.minimized_since = minimized.then(Instant::now);
            if minimized {
                self.close_suggestions();
                self.close_overlay();
                if let Some(v) = &self.tab().view {
                    v.set_visible(false);
                }
                self.schedule_sleep();
                return;
            }
            self.show_active();
        }
        if !minimized {
            self.relayout();
        }
    }

    /// Fenster schließt: alles merken und die Seiten beenden.
    fn shut_down(&mut self) {
        self.save_session();
        if !self.private {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            // SAFETY: eigenes Fenster.
            if unsafe { GetWindowPlacement(self.hwnd, &mut p) }.is_ok() {
                let r = p.rcNormalPosition;
                let place = [r.left, r.top, r.right - r.left, r.bottom - r.top, self.maximized as i32];
                self.settings.update(|s| s.window = Some(place));
            }
        }
        self.tabs.clear();
        self.runtime.release();
    }

    fn invalidate(&self, r: Rect) {
        let px = r.px(self.scale);
        // SAFETY: eigenes Fenster.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), Some(&px), false) };
    }

    fn redraw(&self) {
        // SAFETY: eigene Fenster.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            if self.overlay_open {
                let _ = InvalidateRect(Some(self.overlay), None, false);
            }
        }
    }

    /// Alles außer dem großen Seitenbereich.
    fn redraw_bars(&self) {
        self.invalidate(self.layout.top);
        self.invalidate(self.layout.side);
        self.invalidate(self.layout.info);
        if self.tab().is_internal() {
            self.redraw_content();
        }
        if self.overlay_open {
            // SAFETY: eigenes Fenster.
            let _ = unsafe { InvalidateRect(Some(self.overlay), None, false) };
        }
    }

    fn redraw_content(&self) {
        self.invalidate(self.layout.content);
    }

    fn redraw_hover(&self, s: Option<Surface>) {
        // SAFETY: eigene Fenster.
        match s {
            Some(Surface::Main) => self.redraw_bars(),
            Some(Surface::Overlay) => drop(unsafe { InvalidateRect(Some(self.overlay), None, false) }),
            Some(Surface::Suggestions) => drop(unsafe { InvalidateRect(Some(self.popup), None, false) }),
            None => {}
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        let surface = self.surface(hwnd);
        // Klickflächen entstehen beim Zeichnen; deshalb immer alle Bereiche durchgehen und nur
        // die ungültigen wirklich ausgeben (Windows schneidet den Rest ab).
        let l = self.layout;
        let zones: Vec<(&str, Rect)> = match surface {
            Surface::Main => vec![("top", l.top), ("side", l.side), ("info", l.info), ("content", l.content)],
            Surface::Overlay => vec![("overlay", Rect::new(0.0, 0.0, view::SIDEBAR, l.side.h))],
            Surface::Suggestions => {
                let h = self.suggestions.len() as f32 * view::SUGGESTION + 8.0;
                vec![("suggestions", Rect::new(0.0, 0.0, l.pill.w, h))]
            }
        };
        let mut hits = std::mem::take(&mut self.hits[surface as usize]);
        hits.clear();
        // SAFETY: BeginPaint und EndPaint gehören zusammen; der Painter wird nur hier benutzt.
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let painter = self.painter.share();
            for (name, zone) in zones {
                if name == "content" && !self.tab().is_internal() {
                    // Darunter liegt die Webseite; nur der schmale Rand ist zu sehen.
                    let t = self.theme().bg;
                    let edge = Rect::new(0.0, zone.y, zone.x.max(0.0), zone.h);
                    if self.layout.side.w == 0.0 {
                        painter.zone(hdc, edge, self.scale, |p| p.fill(edge, t));
                    }
                    if self.tab().view.is_none() {
                        painter.zone(hdc, zone, self.scale, |p| p.fill(zone, t));
                    }
                    continue;
                }
                painter.zone(hdc, zone, self.scale, |p| self.draw(surface, p, name, &mut hits));
            }
            let _ = EndPaint(hwnd, &ps);
        }
        self.hits[surface as usize] = hits;
    }
}

// ---------------------------------------------------------------- Hilfen

/// Teilt `Page.getNavigationHistory` in Adressen davor und danach (die nächste jeweils am Ende).
fn split_history(json: &str) -> (Vec<String>, Vec<String>) {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let now = v.get("currentIndex").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
    let urls: Vec<String> = v
        .get("entries")
        .and_then(|e| e.as_array())
        .map(|a| a.iter().filter_map(|e| e.get("url")?.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let web = |u: &&String| crate::history::is_recordable(u);
    let before = urls.iter().take(now).filter(web).cloned().collect();
    let after = urls.iter().skip(now + 1).rev().filter(web).cloned().collect();
    (before, after)
}

fn text_of(edit: HWND) -> String {
    // SAFETY: Der Puffer ist so groß wie angegeben.
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
        let n = GetWindowTextW(edit, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}

/// Kopiert Text. `secret`: nicht in den Zwischenablage-Verlauf von Windows aufnehmen.
fn copy(hwnd: HWND, text: &str, secret: bool) {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: Der Speicherblock ist groß genug; nach SetClipboardData gehört er Windows.
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(mem);
                let _ = SetClipboardData(13, Some(HANDLE(mem.0)));
            }
        }
        if secret {
            let format = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
            if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4) {
                let _ = SetClipboardData(format, Some(HANDLE(mem.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Privater Arbeitsspeicher eines Prozesses in Bytes (wie im Task-Manager).
fn private_memory(pid: u32) -> u64 {
    use windows::Win32::System::ProcessStatus::*;
    use windows::Win32::System::Threading::*;
    // SAFETY: Windows füllt höchstens `cb` Bytes; das Handle wird wieder geschlossen.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let mut c = PROCESS_MEMORY_COUNTERS_EX2::default();
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
        let ok = GetProcessMemoryInfo(process, &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, size).is_ok();
        let _ = CloseHandle(process);
        if ok { c.PrivateWorkingSetSize as u64 } else { 0 }
    }
}

// ---------------------------------------------------------------- Fensterprozedur

fn point(lp: LPARAM) -> POINT {
    POINT { x: (lp.0 & 0xffff) as i16 as i32, y: (lp.0 >> 16 & 0xffff) as i16 as i32 }
}

/// Mausposition einer Nachricht in geräteunabhängigen Pixeln.
fn dips(hwnd: HWND, lp: LPARAM, screen: bool) -> (f32, f32) {
    let mut p = point(lp);
    // SAFETY: nur Umrechnungen.
    unsafe {
        if screen {
            let _ = ScreenToClient(hwnd, &mut p);
        }
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        (p.x as f32 / scale, p.y as f32 / scale)
    }
}

/// Welcher Teil des rahmenlosen Fensters liegt unter der Maus?
fn hit_test(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Standardbehandlung für die Ränder links, rechts und unten.
    let default = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, wp, lp) };
    if default.0 != HTCLIENT as isize {
        return default;
    }
    let at = dips(hwnd, lp, true);
    let code = with(|app| {
        if !app.maximized && at.1 < 5.0 {
            return HTTOP;
        }
        if at.1 >= view::TOP {
            return HTCLIENT;
        }
        match app.hit(Surface::Main, at).map(|h| &h.act) {
            // Für das Anordnen-Menü von Windows 11 muss Windows diesen Knopf kennen.
            Some(Act::Maximize) => HTMAXBUTTON,
            Some(_) => HTCLIENT,
            None if app.layout.pill.contains(at) => HTCLIENT,
            None => HTCAPTION,
        }
    });
    LRESULT(code.unwrap_or(HTCLIENT) as isize)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let main = hwnd == main_window();
    // SAFETY: Alle Zeiger in den Nachrichten kommen von Windows und gelten für deren Dauer.
    unsafe {
        match msg {
            WM_NCCALCSIZE if main && wp.0 == 1 => {
                // Titelleiste weg, Ränder zum Ziehen bleiben.
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                let top = p.rgrc[0].top;
                let r = DefWindowProcW(hwnd, msg, wp, lp);
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                p.rgrc[0].top = top;
                if IsZoomed(hwnd).as_bool() {
                    let dpi = GetDpiForWindow(hwnd);
                    p.rgrc[0].top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                }
                return r;
            }
            WM_NCHITTEST if main => return hit_test(hwnd, wp, lp),
            WM_NCMOUSEMOVE if main => {
                // Über dem Maximieren-Knopf meldet Windows die Maus nur hier.
                if wp.0 == HTMAXBUTTON as usize {
                    let at = dips(hwnd, lp, true);
                    with(|a| a.mouse_move(Surface::Main, at));
                    track_leave(hwnd, TME_LEAVE | TME_NONCLIENT);
                    return LRESULT(0);
                }
                with(|a| {
                    if a.mouse.take().is_some() {
                        a.redraw_bars();
                    }
                });
            }
            WM_NCLBUTTONDOWN if main && wp.0 == HTMAXBUTTON as usize => return LRESULT(0),
            WM_NCLBUTTONUP if main && wp.0 == HTMAXBUTTON as usize => {
                with(|a| a.act(Act::Maximize));
                return LRESULT(0);
            }
            WM_NCMOUSELEAVE | WM_MOUSELEAVE => {
                with(|a| {
                    let before = a.mouse.take().map(|(s, _)| s);
                    a.redraw_hover(before);
                });
            }
            WM_GETMINMAXINFO if main => {
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                let s = GetDpiForWindow(hwnd).max(96) as i32;
                info.ptMinTrackSize = POINT { x: 620 * s / 96, y: 400 * s / 96 };
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                if with(|a| a.paint(hwnd)).is_some() {
                    return LRESULT(0);
                }
            }
            WM_SIZE if main => {
                if with(|a| a.resized()).is_none() {
                    post(WM_LAYOUT);
                }
                return LRESULT(0);
            }
            WM_LAYOUT => {
                with(|a| a.resized());
                return LRESULT(0);
            }
            WM_MOVE if main => {
                with(|a| {
                    a.close_suggestions();
                    if let Some(v) = &a.tab().view {
                        v.moved();
                    }
                });
            }
            WM_DPICHANGED if main => {
                let r = *(lp.0 as *const RECT);
                with(|a| a.set_scale());
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                with(|a| a.relayout());
                return LRESULT(0);
            }
            WM_MOUSEACTIVATE if !main => return LRESULT(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE => {
                let at = dips(hwnd, lp, false);
                track_leave(hwnd, TME_LEAVE);
                with(|a| a.mouse_move(a.surface(hwnd), at));
                return LRESULT(0);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(hwnd);
                let at = dips(hwnd, lp, false);
                with(|a| a.mouse_down(a.surface(hwnd), at));
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let at = dips(hwnd, lp, false);
                let _ = ReleaseCapture();
                with(|a| a.mouse_up(a.surface(hwnd), at));
                return LRESULT(0);
            }
            WM_MBUTTONUP => {
                let at = dips(hwnd, lp, false);
                with(|a| a.middle_click(a.surface(hwnd), at));
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let at = dips(hwnd, lp, false);
                with(|a| a.right_click(a.surface(hwnd), at));
                return LRESULT(0);
            }
            WM_XBUTTONUP => {
                with(|a| a.go_history(wp.0 >> 16 == 1));
                return LRESULT(1);
            }
            WM_MOUSEWHEEL => {
                let at = dips(hwnd, lp, true);
                let delta = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
                with(|a| {
                    // Windows schickt das Rad ans Fenster mit Fokus; die Leiste liegt darüber.
                    let over = a.overlay_open && at.0 < view::SIDEBAR && at.1 > view::TOP;
                    let s = if over { Surface::Overlay } else { a.surface(hwnd) };
                    a.wheel(s, at, delta);
                });
                return LRESULT(0);
            }
            WM_COMMAND if lp.0 != 0 => {
                // Kommt oft mitten aus eigenen Aufrufen: immer als eigene Nachricht nachholen.
                let _ = PostMessageW(Some(hwnd), WM_EDIT, wp, lp);
                return LRESULT(0);
            }
            WM_EDIT => {
                with(|a| a.edit_event(wp.0 & 0xffff, (wp.0 >> 16) as u32));
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                // Auch während eigener Aufrufe: nur lesend auf Farben zugreifen.
                let hdc = HDC(wp.0 as *mut _);
                let colors = APP.with(|a| {
                    a.try_borrow().ok().and_then(|a| a.as_ref().map(|a| (a.theme().text, a.theme().surface, a.edit_brush)))
                });
                let (text, back, brush) = colors.unwrap_or((
                    view::DARK.text,
                    view::DARK.surface,
                    HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ));
                SetTextColor(hdc, COLORREF(text.colorref()));
                SetBkColor(hdc, COLORREF(back.colorref()));
                return LRESULT(brush.0 as isize);
            }
            WM_SETFOCUS if main => {
                with(|a| {
                    if let Some(v) = a.tab().view.as_ref().filter(|_| !a.address_focused) {
                        v.focus();
                    }
                });
                return LRESULT(0);
            }
            WM_ACTIVATE if main && wp.0 & 0xffff == 0 => {
                with(|a| a.close_suggestions());
            }
            WM_TIMER => {
                with(|a| match wp.0 {
                    TIMER_SLEEP => a.sleep_tick(),
                    TIMER_OVERLAY => a.overlay_tick(),
                    TIMER_EDGE => a.edge_tick(),
                    _ => {}
                });
                return LRESULT(0);
            }
            WM_EVENTS => {
                // Viele Meldungen auf einmal nur einmal bearbeiten.
                let mut m = MSG::default();
                while PeekMessageW(&mut m, Some(hwnd), WM_EVENTS, WM_EVENTS, PM_REMOVE).as_bool() {}
                with(|a| a.events());
                return LRESULT(0);
            }
            WM_MENU => {
                show_menu(hwnd);
                return LRESULT(0);
            }
            WM_COPYDATA if main => {
                let d = &*(lp.0 as *const COPYDATASTRUCT);
                if d.dwData == 1 && d.cbData < 64 * 1024 {
                    let bytes = if d.cbData == 0 {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(d.lpData as *const u8, d.cbData as usize)
                    };
                    later(Later::Open(String::from_utf8_lossy(bytes).into_owned()));
                }
                return LRESULT(1);
            }
            WM_CLOSE if main => {
                with(|a| a.shut_down());
                // Erst aus der Zelle nehmen, dann das Fenster zerstören.
                let app = APP.with(|a| a.borrow_mut().take());
                drop(app);
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_ENDSESSION if main && wp.0 != 0 => {
                with(|a| a.shut_down());
            }
            WM_DESTROY if main => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn track_leave(hwnd: HWND, flags: TRACKMOUSEEVENT_FLAGS) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: flags,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: gültige Struktur für ein eigenes Fenster.
    let _ = unsafe { TrackMouseEvent(&mut t) };
}

/// Zeigt das Rechtsklick-Menü. Läuft in einer eigenen Nachrichtenschleife von Windows, deshalb
/// ist der Programmzustand dabei nicht ausgeliehen.
fn show_menu(hwnd: HWND) {
    let items = with(|a| a.menu_items()).unwrap_or_default();
    if items.is_empty() {
        return;
    }
    // SAFETY: Das Menü wird nach dem Zeigen wieder zerstört.
    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (id, label) in items {
            if id == 0 {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            } else {
                let _ = AppendMenuW(menu, MF_STRING, id as usize, &HSTRING::from(label));
            }
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(hwnd);
        let c = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        c.0 as u32
    };
    with(|a| a.menu_command(command));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verlauf_eines_tabs_teilen() {
        let json = r#"{"currentIndex":1,"entries":[{"url":"https://a.de/"},{"url":"https://b.de/"},
            {"url":"https://c.de/"},{"url":"https://d.de/"}]}"#;
        let (before, after) = split_history(json);
        assert_eq!(before, ["https://a.de/"]);
        // Die nächste Seite steht am Ende, damit `pop` sie liefert.
        assert_eq!(after, ["https://d.de/", "https://c.de/"]);
        assert_eq!(split_history("kaputt"), (vec![], vec![]));
    }

}
