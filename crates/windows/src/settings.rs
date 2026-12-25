//! `settings.json` in `C:\ProgramData\Cody Worker`, written by `setup.ps1`: where the page is, the token it knows
//! this PC by and the machine's name. Only the system and administrators may read it.

use std::path::Path;

use serde::Deserialize;

pub const MACHINE: &str = "Cody Worker";

#[derive(Clone, Deserialize)]
pub struct Settings {
    /// The page, such as `https://workers.example.net`.
    pub url: String,
    pub token: String,
    #[serde(default = "machine")]
    pub vm: String,
}

fn machine() -> String {
    MACHINE.into()
}

impl Settings {
    pub fn read(path: &Path) -> Result<Settings, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
        // Windows PowerShell writes UTF-8 with a mark before it.
        let settings: Settings = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{} is not the settings: {e}", path.display()))?;
        settings.check()?;
        Ok(settings)
    }

    fn check(&self) -> Result<(), String> {
        if !url_ok(&self.url) {
            return Err(format!("the page's address has to begin with https://, not {:?}", self.url));
        }
        if self.token.is_empty() || !self.token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("the token is missing or has odd characters".into());
        }
        Ok(())
    }
}

/// Only https, but to this PC itself (the rehearsal's stand-in for the page).
pub fn url_ok(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| {
        url.strip_prefix("http://").filter(|rest| {
            let host = rest.split(['/', '?']).next().unwrap_or("");
            host == "127.0.0.1" || host.starts_with("127.0.0.1:")
        })
    });
    rest.is_some_and(|rest| !rest.is_empty() && !rest.contains(['@', ' ', '#', '?']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_leaves_the_pc() {
        assert!(url_ok("https://workers.example.net") && url_ok("http://127.0.0.1:8090"));
        for bad in [
            "http://workers.example.net",
            "http://127.0.0.1.example.net",
            "https://",
            "file:///c:/x",
            "https://a@b",
            "http://127.0.0.1@evil",
        ] {
            assert!(!url_ok(bad), "{bad}");
        }
    }
}
