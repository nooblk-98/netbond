//! What the user typed in, kept between runs.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// `host:port`, or just `host` (port 5151).
    pub server: String,
    pub key: String,
    pub route_all: bool,
    pub dns: String,
    /// Use every adapter that has internet, instead of the ones in `chosen`.
    pub automatic: bool,
    pub chosen: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: String::new(),
            key: String::new(),
            route_all: true,
            dns: "1.1.1.1".into(),
            automatic: true,
            chosen: Vec::new(),
        }
    }
}

fn file() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("netbond").join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(file())
            .ok()
            // Notepad and PowerShell like to put an invisible marker first.
            .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = file();
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)
    }

    /// `server` with the default port added when none was typed.
    pub fn server_address(&self) -> String {
        let text = self.server.trim();
        if text.contains(':') {
            text.to_string()
        } else {
            format!("{text}:5151")
        }
    }
}
