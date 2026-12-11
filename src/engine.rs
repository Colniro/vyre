//! Kleine gemeinsame Bausteine: Datenordner, Zustand einer Seite und Skripte für die Seiten.

use std::path::PathBuf;

use url::Url;

/// Sammelt alle Klassen und IDs der Seite, für die allgemeinen Ausblend-Regeln des Werbeblockers.
pub const COLLECT_CLASSES_IDS: &str = "(function(){var c=new Set(),i=new Set();\
    document.querySelectorAll('[class],[id]').forEach(function(e){if(e.id)i.add(e.id);\
    if(e.classList)e.classList.forEach(function(x){c.add(x)});});\
    return [Array.from(c),Array.from(i)];})()";

/// Läuft in jeder Seite und merkt sich Felder, in die man selbst getippt hat. Was die Seite per
/// Skript vorausfüllt (`isTrusted` ist dann falsch), soll den Tab nicht wach halten.
pub const TRACK_INPUT: &str = "(function(){var s=new Set();window.__vyreTyped=s;\
    addEventListener('input',function(e){if(e.isTrusted&&e.target)s.add(e.target);},true);\
    addEventListener('submit',function(e){s.forEach(function(x){if(x.form===e.target)s.delete(x);});},true);})()";

/// Vor dem Einschlafen: Gibt es ungesendete Eingaben, läuft Ton oder Video? Dazu die Scrollposition.
pub const PROBE_SLEEP: &str = "(function(){var d=false,p=false;\
    (window.__vyreTyped||[]).forEach(function(e){if(!e.isConnected)return;\
    var t=(e.type||'').toLowerCase();\
    if(t==='checkbox'||t==='radio'||e.tagName==='SELECT')d=true;\
    else if(e.isContentEditable?(e.innerText||'').trim():e.value)d=true;});\
    document.querySelectorAll('audio,video').forEach(function(m){if(!m.paused&&!m.muted&&m.volume>0)p=true;});\
    return [d,p,Math.round(scrollX),Math.round(scrollY)];})()";

/// Was die Oberfläche über die Seite eines Tabs wissen muss. Überlebt das Schlafen des Tabs.
#[derive(Clone, Debug, Default)]
pub struct PageState {
    pub url: Option<Url>,
    pub title: Option<String>,
    pub loading: bool,
    pub can_back: bool,
    pub can_forward: bool,
    /// Vom Werbeblocker gestoppte Anfragen auf dieser Seite.
    pub blocked: u32,
}

/// Datenordner von Vyre: `%LOCALAPPDATA%\Vyre`.
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Vyre")
}

/// Text als JavaScript-String-Literal.
pub fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '<' => out.push_str("\\u003c"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
