//! Lightweight GUI preference persistence (`last_project_key`, layout, style, theme, posture).
//!
//! Preferences are purely UI convenience defaults stored under the user's
//! Application Support / config directory; they never override explicit CLI
//! flags or environment variables and are disabled under `#[cfg(test)]`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiPrefs {
    pub last_project_key: Option<String>,
    pub rack_layout: Option<String>,
    pub style: Option<String>,
    pub theme: Option<String>,
    pub default_posture: Option<String>,
}

pub fn prefs_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    #[cfg(target_os = "macos")]
    {
        Some(
            home.join("Library")
                .join("Application Support")
                .join("systems.thinksmart.alan")
                .join("gui-prefs.json"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(home.join(".config").join("alan").join("gui-prefs.json"))
    }
}

pub fn load_from_path(path: &Path) -> GuiPrefs {
    let Ok(bytes) = fs::read(path) else {
        return GuiPrefs::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub fn save_to_path(path: &Path, prefs: &GuiPrefs) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec_pretty(prefs) else {
        return;
    };
    let tmp = parent.join(format!(".gui-prefs.{}.tmp", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

pub fn load() -> GuiPrefs {
    if cfg!(test) {
        return GuiPrefs::default();
    }
    prefs_path().map(|p| load_from_path(&p)).unwrap_or_default()
}

pub fn save(prefs: &GuiPrefs) {
    if cfg!(test) {
        return;
    }
    if let Some(path) = prefs_path() {
        save_to_path(&path, prefs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_gui_prefs_via_temp_path() {
        let dir = std::env::temp_dir().join(format!("alan-gui-prefs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("gui-prefs.json");

        assert_eq!(load_from_path(&path), GuiPrefs::default());

        let expected = GuiPrefs {
            last_project_key: Some("proj-123".into()),
            rack_layout: Some("side".into()),
            style: Some("field".into()),
            theme: Some("dark".into()),
            default_posture: Some("smart".into()),
        };
        save_to_path(&path, &expected);
        assert_eq!(load_from_path(&path), expected);

        let _ = fs::remove_dir_all(&dir);
    }
}
