//! Vyre: ein Browser für Windows, der so wenig Arbeitsspeicher wie möglich braucht.

#![windows_subsystem = "windows"]

mod app;
mod blocker;
mod downloads;
mod edge;
mod engine;
mod fetch;
mod history;
mod importer;
mod pages;
mod paint;
mod privacy;
mod pwfill;
mod search;
mod session;
mod settings;
mod update;
mod vault;
mod view;

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Mutex;

/// Protokoll in `%LOCALAPPDATA%\Vyre\vyre.log` (privat: ohne Adressen auf der Platte, also gar nicht).
struct Log(Mutex<std::fs::File>);

impl log::Log for Log {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }

    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) && r.target().starts_with("vyre") {
            if let Ok(mut f) = self.0.lock() {
                let _ = writeln!(f, "[{}] {} {}", history::now(), r.level(), r.args());
            }
        }
    }

    fn flush(&self) {}
}

fn start_log() {
    let dir = engine::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("vyre.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = log::set_boxed_logger(Box::new(Log(Mutex::new(f))));
        log::set_max_level(log::LevelFilter::Info);
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let private = args.iter().any(|a| a == "--privat");
    if !private {
        start_log();
    }
    let done = |ok: bool| if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        // Kurzlebige Hilfsprozesse, damit ihr Speicher nicht im Browser bleibt.
        [blocker::BUILD_ARG, dir] => return done(blocker::build(Path::new(dir))),
        [fetch::ARG, url, file] => return done(fetch::run(url, Path::new(file))),
        _ => {}
    }
    // `vyre open <adresse>` gab es in früheren Versionen; Wyven benutzt es.
    let input = args.iter().find(|a| !a.starts_with("--") && *a != "open").cloned();
    match app::run(input, private) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("Vyre konnte nicht starten: {e}");
            ExitCode::FAILURE
        }
    }
}
