//! Dateien aus dem Netz holen (Filterlisten, Updates).
//!
//! Das passiert nie im Hauptprozess: TLS und HTTP würden dort dauerhaft Speicher belegen. Vyre
//! startet sich dafür selbst kurz mit [`ARG`]; danach ist der Speicher wieder frei.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Aufruf von Vyre selbst: `--holen <adresse> <datei>`.
pub const ARG: &str = "--holen";

fn bytes(url: &str) -> Result<Vec<u8>, String> {
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .user_agent("Vyre")
        .tls_config(tls)
        .build()
        .into();
    let resp = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
    resp.into_body().with_config().limit(1 << 28).read_to_vec().map_err(|e| format!("{url}: {e}"))
}

/// Holt einen Text direkt (nur aus Hilfsprozessen aufrufen).
pub fn text(url: &str) -> Result<String, String> {
    bytes(url).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Der Hilfsprozess: holt `url` und schreibt sie nach `file`.
pub fn run(url: &str, file: &Path) -> bool {
    match bytes(url).and_then(|b| std::fs::write(file, b).map_err(|e| e.to_string())) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("{e}");
            false
        }
    }
}

/// Holt `url` über einen Hilfsprozess. Blockiert, also nur aus einem eigenen Thread.
pub fn via_child(url: &str) -> Result<Vec<u8>, String> {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!("vyre-{}-{n}.tmp", std::process::id()));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let ok = std::process::Command::new(exe).arg(ARG).arg(url).arg(&file).status().is_ok_and(|s| s.success());
    let result =
        if ok { std::fs::read(&file).map_err(|e| e.to_string()) } else { Err(format!("{url} nicht erreichbar")) };
    let _ = std::fs::remove_file(&file);
    result
}
