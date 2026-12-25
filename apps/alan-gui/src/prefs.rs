//! Lightweight GUI preference persistence (`last_project_key`, theme, posture).
//!
//! Preferences are purely UI convenience defaults stored under the user's
//! Application Support / config directory; they never override explicit CLI
//! flags or environment variables and are disabled under `#[cfg(test)]`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub klein: bool,
    pub gap: Option<u8>,
    pub compact: bool,
    pub always_show_controls: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiPrefs {
    pub look: Look,
    pub last_project_key: Option<String>,
    pub theme: Option<String>,
    pub default_mode: Option<String>,
    pub default_posture: Option<String>,
    pub steer_on_return: bool,
    pub reopen_on_launch: bool,
    pub update_policy: Option<String>,
    pub companion_idle_timeout_secs: Option<u64>,
    pub companion_allowlisted_apps: Vec<String>,
    pub workstation_placement: Option<String>,
    pub workstation_name: Option<String>,
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            look: Look::default(),
            last_project_key: None,
            theme: None,
            default_mode: None,
            default_posture: None,
            steer_on_return: false,
            reopen_on_launch: true,
            update_policy: None,
            companion_idle_timeout_secs: None,
            companion_allowlisted_apps: Vec::new(),
            workstation_placement: None,
            workstation_name: None,
        }
    }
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
            look: Look {
                klein: true,
                compact: true,
                gap: Some(8),
                always_show_controls: true,
            },
            last_project_key: Some("proj-123".into()),
            theme: Some("dark".into()),
            default_mode: Some("ephemeral".into()),
            default_posture: Some("smart".into()),
            steer_on_return: true,
            reopen_on_launch: false,
            update_policy: Some("auto_when_idle".into()),
            companion_idle_timeout_secs: Some(900),
            companion_allowlisted_apps: vec!["com.apple.TextEdit".into()],
            workstation_placement: Some("local_vm".into()),
            workstation_name: Some("default".into()),
        };
        save_to_path(&path, &expected);
        assert_eq!(load_from_path(&path), expected);

        // Keys written by earlier builds (`rack_layout`, `style`) are ignored,
        // and missing `reopen_on_launch` defaults to true, `update_policy` to None.
        fs::write(
            &path,
            r#"{"last_project_key":"p","rack_layout":"top","style":"field","theme":"light"}"#,
        )
        .expect("write legacy prefs");
        let legacy = load_from_path(&path);
        assert_eq!(legacy.last_project_key.as_deref(), Some("p"));
        assert_eq!(legacy.theme.as_deref(), Some("light"));
        assert!(!legacy.steer_on_return);
        assert!(legacy.reopen_on_launch);
        assert_eq!(legacy.update_policy, None);

        let _ = fs::remove_dir_all(&dir);
    }
}
