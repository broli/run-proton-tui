mod config;
mod discovery;
mod runner;
mod tui;

use clap::Parser;
use config::Config;
use discovery::SystemCaps;
use std::env;
use std::path::{Path, PathBuf};
use std::process;
use tui::TuiOutcome;

#[derive(Parser)]
#[command(
    name = "rpt",
    version,
    about = "Run Proton TUI — launcher for non-Steam Windows games on Linux"
)]
struct Cli {
    /// Path to a Windows .exe (or omit to scan the current folder)
    target: Option<PathBuf>,

    /// Launch directly using remembered settings, skipping the TUI
    #[arg(short, long)]
    run: bool,

    /// Force the TUI menu open even if "Skip Menu Next Time" is enabled
    #[arg(short, long)]
    menu: bool,

    /// Back up saves and reset ./proton-prefix/ before running
    #[arg(short, long)]
    clean: bool,

    /// Use a custom Wine prefix directory instead of ./proton-prefix/
    #[arg(short, long)]
    prefix: Option<PathBuf>,
}

fn main() {
    if let Err(err) = run_app() {
        eprintln!("rpt error: {err}");
        process::exit(1);
    }
}

fn run_app() -> Result<(), String> {
    let cli = Cli::parse();
    let cwd = env::current_dir().map_err(|e| format!("read working directory: {e}"))?;

    let (game_dir, explicit_exe) = resolve_target(&cwd, cli.target.as_deref())?;
    let prefix = match cli.prefix {
        Some(p) if p.is_absolute() => p,
        Some(p) => cwd.join(p),
        None => runner::default_prefix_dir(&game_dir),
    };

    if cli.clean {
        match runner::reset_prefix(&game_dir, &prefix)? {
            Some(backup) => println!("[rpt] prefix reset; saves backed up to {}", backup.display()),
            None => println!("[rpt] prefix reset cleanly"),
        }
    }

    let mut cfg = Config::load(&game_dir)?;
    let caps = SystemCaps::probe();

    let mut exes = discovery::find_exes(&game_dir);
    if let Some(ref e) = explicit_exe {
        if !exes.contains(e) {
            exes.insert(0, e.clone());
        }
    }
    if exes.is_empty() {
        return Err(format!("no .exe files found in {}", game_dir.display()));
    }

    let mut exe = explicit_exe
        .or_else(|| {
            if !cfg.last_exe.is_empty() && game_dir.join(&cfg.last_exe).is_file() {
                Some(cfg.last_exe.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| exes[0].clone());

    let skip_tui = cli.run || (cfg.settings(&exe).skip_menu && !cli.menu);
    if !skip_tui {
        match tui::run(&game_dir, &prefix, &mut cfg, &mut exe, exes, &caps)? {
            TuiOutcome::Launch => {}
            TuiOutcome::Quit => return Ok(()),
        }
    }

    let proton_path = resolve_proton(&cfg, &caps)?;
    cfg.last_exe = exe.clone();
    cfg.save(&game_dir)?;

    let settings = cfg.settings(&exe);
    let code = runner::launch(&game_dir, &prefix, &exe, &proton_path, &settings, &caps)?;
    if code != 0 {
        process::exit(code);
    }
    Ok(())
}

fn resolve_proton(cfg: &Config, caps: &SystemCaps) -> Result<PathBuf, String> {
    if !cfg.proton_path.is_empty() {
        let p = PathBuf::from(&cfg.proton_path);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("configured Proton not found: {}", p.display()));
    }
    caps.protons
        .first()
        .map(|r| r.path.clone())
        .ok_or_else(|| "no Proton installation found (install Proton or GE-Proton in Steam)".into())
}

/// Resolves `(game_dir, optional_relative_exe)` from `cwd` and optional CLI target.
fn resolve_target(cwd: &Path, target: Option<&Path>) -> Result<(PathBuf, Option<String>), String> {
    let Some(t) = target else {
        return Ok((cwd.to_path_buf(), None));
    };

    let joined = if t.is_absolute() {
        t.to_path_buf()
    } else {
        cwd.join(t)
    };

    if joined.is_dir() {
        return Ok((joined, None));
    }
    if !joined.is_file() {
        return Err(format!("target not found: {}", t.display()));
    }

    // Relative target inside cwd keeps cwd as the game root (supports `rpt bin/Game.exe`).
    if !t.is_absolute() {
        if let (Ok(canon_cwd), Ok(canon_exe)) = (std::fs::canonicalize(cwd), std::fs::canonicalize(&joined)) {
            if let Ok(rel) = canon_exe.strip_prefix(&canon_cwd) {
                return Ok((cwd.to_path_buf(), Some(rel.to_string_lossy().into_owned())));
            }
        }
    }

    let parent = joined
        .parent()
        .ok_or_else(|| format!("cannot determine game folder for {}", joined.display()))?;
    let file = joined
        .file_name()
        .ok_or_else(|| format!("invalid executable path: {}", joined.display()))?;
    Ok((parent.to_path_buf(), Some(file.to_string_lossy().into_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn resolves_relative_nested_and_absolute_targets() {
        let root = env::temp_dir().join(format!("rpt-test-main-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sub = root.join("bin");
        fs::create_dir_all(&sub).unwrap();
        let exe = sub.join("Game.exe");
        fs::write(&exe, b"pe").unwrap();

        let (dir1, rel1) = resolve_target(&root, Some(Path::new("bin/Game.exe"))).unwrap();
        assert_eq!(dir1, root);
        assert_eq!(rel1.as_deref(), Some("bin/Game.exe"));

        let (dir2, rel2) = resolve_target(&env::temp_dir(), Some(&exe)).unwrap();
        assert_eq!(dir2, sub);
        assert_eq!(rel2.as_deref(), Some("Game.exe"));

        let _ = fs::remove_dir_all(&root);
    }
}
