//! Connection settings: where the opencode server lives and how to auth.
//!
//! Stored as JSON in the app's config directory with `0600` permissions —
//! the password is the only secret here, and it never reaches the logs.
//! The default path includes the Sailjail organization directory; the legacy
//! unqualified directory is read as a migration fallback.
//! `OPENCODE_SETTINGS_PATH` overrides the location for tests and embeddings.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "settings.json";
const CONFIG_DIR: &str = "org.gobuki/harbour-opencode-companion";
const LEGACY_CONFIG_DIR: &str = "harbour-opencode-companion";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    /// Server base URL, e.g. `http://192.168.0.226:49374`. Empty = not set up.
    #[serde(default)]
    pub server_url: String,
    /// Basic-auth username. The opencode server fixes it to `opencode`.
    #[serde(default = "default_username")]
    pub username: String,
    /// Basic-auth password (the one `opencode serve` prints at startup).
    #[serde(default)]
    pub password: String,
}

fn default_username() -> String {
    "opencode".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server_url: String::new(),
            username: default_username(),
            password: String::new(),
        }
    }
}

impl Settings {
    pub fn is_configured(&self) -> bool {
        !self.server_url.trim().is_empty()
    }

    /// Validate the URL enough to fail early with a clear message: must be
    /// `http://` or `https://` with a host. (Plain `http` on a LAN is the
    /// expected case — the opencode server does not speak TLS itself.)
    pub fn validate(&self) -> Result<(), String> {
        let url = self.server_url.trim();
        if url.is_empty() {
            return Err("server address is empty".into());
        }
        let rest = if let Some(r) = url.strip_prefix("http://") {
            r
        } else if let Some(r) = url.strip_prefix("https://") {
            r
        } else {
            return Err("address must start with http:// or https://".into());
        };
        if rest.is_empty() || !rest.contains('.') && !rest.contains(':') && rest != "localhost" {
            return Err("address needs a host name or IP".into());
        }
        Ok(())
    }

    fn config_path(directory: &str) -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join(directory).join(FILE_NAME)
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("OPENCODE_SETTINGS_PATH") {
            return PathBuf::from(p);
        }
        Self::config_path(CONFIG_DIR)
    }

    fn legacy_path() -> PathBuf {
        if std::env::var_os("OPENCODE_SETTINGS_PATH").is_some() {
            return Self::path();
        }
        Self::config_path(LEGACY_CONFIG_DIR)
    }

    fn read(path: &Path) -> Option<Settings> {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|txt| serde_json::from_str(&txt).ok())
    }

    pub fn load() -> Settings {
        let primary = Self::path();
        if let Some(settings) = Self::read(&primary) {
            return settings;
        }
        let legacy = Self::legacy_path();
        if legacy != primary {
            if let Some(settings) = Self::read(&legacy) {
                return settings;
            }
        }
        Settings::default()
    }

    /// Save with owner-only permissions. The directory is created `0700`.
    pub fn save(&self) -> Result<(), String> {
        let p = Self::path();
        let dir = p.parent().ok_or("no parent directory")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("create config dir: {e}"))?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        let txt = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&p, txt).map_err(|e| format!("write settings: {e}"))?;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn validation_rejects_bad_urls() {
        let mut s = Settings::default();
        assert!(s.validate().is_err());
        s.server_url = "192.168.0.1:4096".into();
        assert!(s.validate().is_err(), "scheme required");
        s.server_url = "http://".into();
        assert!(s.validate().is_err(), "host required");
        s.server_url = "http://192.168.0.226:49374".into();
        assert!(s.validate().is_ok());
        s.server_url = "http://localhost:4096".into();
        assert!(s.validate().is_ok());
    }

    #[test]
    fn roundtrip_through_env_override() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join("oc-settings-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("OPENCODE_SETTINGS_PATH", dir.join("settings.json"));
        let s = Settings {
            server_url: "http://host:1".into(),
            username: "opencode".into(),
            password: "secret".into(),
        };
        s.save().unwrap();
        let loaded = Settings::load();
        assert_eq!(loaded, s);
        // File must be owner-only.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("settings.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "settings file must be 0600");
        }
        std::env::remove_var("OPENCODE_SETTINGS_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sailjail_path_and_legacy_migration() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("OPENCODE_SETTINGS_PATH");
        let base = std::env::temp_dir().join(format!(
            "oc-settings-sailjail-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::env::set_var("XDG_CONFIG_HOME", &base);

        let expected = base.join("org.gobuki/harbour-opencode-companion/settings.json");
        assert_eq!(Settings::path(), expected.clone());

        let legacy = base.join("harbour-opencode-companion/settings.json");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        let original = Settings {
            server_url: "http://legacy-host:1234".into(),
            username: "opencode".into(),
            password: "legacy-secret".into(),
        };
        std::fs::write(&legacy, serde_json::to_string(&original).unwrap()).unwrap();
        assert_eq!(Settings::load(), original.clone());

        let mut migrated = original;
        migrated.password = "new-secret".into();
        migrated.save().unwrap();
        assert!(expected.exists());
        assert_eq!(Settings::load(), migrated);

        std::env::remove_var("XDG_CONFIG_HOME");
        let _ = std::fs::remove_dir_all(&base);
    }
}