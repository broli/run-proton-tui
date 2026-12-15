use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const CONFIG_FILE: &str = "rpt.toml";
static DEFAULT_SETTINGS: OnceLock<GameSettings> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WindowMode {
    #[default]
    Fullscreen,
    Borderless,
    Windowed,
}

impl WindowMode {
    pub fn next(self) -> Self {
        match self {
            Self::Fullscreen => Self::Borderless,
            Self::Borderless => Self::Windowed,
            Self::Windowed => Self::Fullscreen,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fullscreen => "Fullscreen",
            Self::Borderless => "Borderless",
            Self::Windowed => "Windowed",
        }
    }

    pub fn gamescope_flag(self) -> &'static str {
        match self {
            Self::Fullscreen => "-f",
            Self::Borderless => "-b",
            Self::Windowed => "",
        }
    }
}

/// Per-executable settings. Defaults to pure Proton + exe with nothing enabled.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GameSettings {
    pub skip_menu: bool,
    pub gamescope: bool,
    pub gamescope_width: u32,
    pub gamescope_height: u32,
    pub gamescope_window: WindowMode,
    pub prime_run: bool,
    pub p_cores: bool,
    pub args: Vec<String>,
    pub dll_overrides: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub pre_hooks: Vec<String>,
    pub post_hooks: Vec<String>,
    pub proton_log: bool,
}

/// Stored at `<game_dir>/rpt.toml`. Prefix defaults to `<game_dir>/proton-prefix/`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub proton_path: String,
    pub last_exe: String,
    pub games: BTreeMap<String, GameSettings>,
}

impl Config {
    pub fn path(game_dir: &Path) -> PathBuf {
        game_dir.join(CONFIG_FILE)
    }

    pub fn load(game_dir: &Path) -> Result<Self, Box<dyn Error>> {
        let p = Self::path(game_dir);
        if !p.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&p)?;
        Ok(toml::from_str(&raw)?)
    }

    pub fn save(&self, game_dir: &Path) -> Result<(), Box<dyn Error>> {
        let p = Self::path(game_dir);
        let body = toml::to_string_pretty(self)?;
        fs::write(&p, body)?;
        Ok(())
    }

    pub fn settings(&self, exe: &str) -> &GameSettings {
        self.games
            .get(exe)
            .unwrap_or_else(|| DEFAULT_SETTINGS.get_or_init(GameSettings::default))
    }

    pub fn settings_mut(&mut self, exe: &str) -> &mut GameSettings {
        self.games.entry(exe.to_string()).or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_pure_baseline() {
        let cfg = Config::default();
        let g = cfg.settings("Game.exe");
        assert!(!g.gamescope);
        assert!(!g.prime_run);
        assert!(!g.p_cores);
        assert!(!g.proton_log);
        assert!(g.dll_overrides.is_empty());
        assert!(g.env.is_empty());
        assert!(g.pre_hooks.is_empty());
        assert!(g.post_hooks.is_empty());
    }

    #[test]
    fn round_trip_toml() {
        let dir = std::env::temp_dir().join(format!("rpt-test-cfg-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let mut cfg = Config {
            proton_path: "/opt/proton/proton".into(),
            last_exe: "Game.exe".into(),
            games: BTreeMap::new(),
        };
        let g = cfg.settings_mut("Game.exe");
        g.skip_menu = true;
        g.dll_overrides.insert("steam_api64".into(), "n,b".into());
        cfg.save(&dir).unwrap();

        let loaded = Config::load(&dir).unwrap();
        assert_eq!(loaded.proton_path, "/opt/proton/proton");
        assert!(loaded.settings("Game.exe").skip_menu);
        assert!(!loaded.settings("Setup.exe").skip_menu);
        assert_eq!(
            loaded.settings("Game.exe").dll_overrides.get("steam_api64").map(String::as_str),
            Some("n,b")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
