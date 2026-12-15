use crate::config::GameSettings;
use crate::discovery::SystemCaps;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_sig(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

pub fn default_prefix_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("proton-prefix")
}

pub fn ensure_prefix(prefix: &Path) -> Result<(), String> {
    fs::create_dir_all(prefix.join("pfx"))
        .map_err(|e| format!("create prefix {}: {e}", prefix.display()))
}

/// Backs up standard Windows user save directories inside `prefix` before wiping it.
pub fn reset_prefix(game_dir: &Path, prefix: &Path) -> Result<Option<PathBuf>, String> {
    let users_dir = prefix.join("pfx/drive_c/users");
    let mut backup_root: Option<PathBuf> = None;

    if users_dir.is_dir() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let candidate_backup = game_dir.join("prefix-backups").join(stamp.to_string());
        let mut copied = 0usize;

        if let Ok(users) = fs::read_dir(&users_dir) {
            for user in users.flatten() {
                let u_path = user.path();
                if !u_path.is_dir() || user.file_name() == "Public" {
                    continue;
                }
                for rel in [
                    "Saved Games",
                    "Documents",
                    "AppData/Local",
                    "AppData/Roaming",
                    "Pictures",
                ] {
                    let src = u_path.join(rel);
                    if src.is_dir() {
                        let dst = candidate_backup.join(user.file_name()).join(rel);
                        copied += copy_dir_all(&src, &dst)
                            .map_err(|e| format!("backup {} failed: {e}", src.display()))?;
                    }
                }
            }
        }

        if copied > 0 {
            backup_root = Some(candidate_backup);
        } else {
            let _ = fs::remove_dir_all(&candidate_backup);
        }
    }

    if prefix.exists() {
        fs::remove_dir_all(prefix)
            .map_err(|e| format!("remove prefix {}: {e}", prefix.display()))?;
    }
    ensure_prefix(prefix)?;
    Ok(backup_root)
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<usize, std::io::Error> {
    let mut count = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            count += copy_dir_all(&entry.path(), &target)?;
        } else if ty.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &target)?;
            count += 1;
        }
    }
    Ok(count)
}

pub fn format_dll_overrides(overrides: &BTreeMap<String, String>) -> String {
    overrides
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn run_hooks(
    game_dir: &Path,
    prefix: &Path,
    exe_rel: &str,
    proton_path: &Path,
    scripts: &[String],
    phase: &str,
) -> Result<(), String> {
    for raw in scripts {
        let script = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            game_dir.join(raw)
        };
        if !script.is_file() {
            return Err(format!("{phase} hook not found: {}", script.display()));
        }

        println!("[rpt] running {phase} hook: {}", script.display());
        let status = Command::new("bash")
            .arg(&script)
            .current_dir(game_dir)
            .env("RPT_GAME_DIR", game_dir)
            .env("RPT_PREFIX_DIR", prefix)
            .env("RPT_EXE", exe_rel)
            .env("RPT_PROTON", proton_path)
            .env("RPT_PHASE", phase)
            .status()
            .map_err(|e| format!("run {phase} hook {}: {e}", script.display()))?;

        if !status.success() {
            return Err(format!(
                "{phase} hook {} exited with {}",
                script.display(),
                status
            ));
        }
    }
    Ok(())
}

fn run_wineserver(proton_path: &Path, prefix: &Path, arg: &str) {
    let Some(proton_dir) = proton_path.parent() else {
        return;
    };
    for rel in ["files/bin/wineserver", "dist/bin/wineserver"] {
        let ws = proton_dir.join(rel);
        if ws.is_file() {
            let _ = Command::new(ws)
                .arg(arg)
                .env("WINEPREFIX", prefix.join("pfx"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            return;
        }
    }
}

pub fn launch(
    game_dir: &Path,
    prefix: &Path,
    exe_rel: &str,
    proton_path: &Path,
    settings: &GameSettings,
    caps: &SystemCaps,
) -> Result<i32, String> {
    ensure_prefix(prefix)?;

    run_hooks(
        game_dir,
        prefix,
        exe_rel,
        proton_path,
        &settings.pre_hooks,
        "pre",
    )?;

    let exe_abs = game_dir.join(exe_rel);
    if !exe_abs.is_file() {
        return Err(format!("executable not found: {}", exe_abs.display()));
    }
    let exe_dir = exe_abs.parent().unwrap_or(game_dir);

    let mut inner_cmd: Vec<String> = Vec::new();
    if settings.p_cores {
        if let Some(mask) = &caps.p_cores_mask {
            inner_cmd.extend(["taskset".into(), "-c".into(), mask.clone()]);
        }
    }
    if settings.prime_run && caps.has_prime_run {
        inner_cmd.push("prime-run".into());
    }
    inner_cmd.push(proton_path.to_string_lossy().into_owned());
    inner_cmd.push("waitforexitandrun".into());
    inner_cmd.push(exe_abs.to_string_lossy().into_owned());
    inner_cmd.extend(settings.args.iter().cloned());

    let mut cmd = if settings.gamescope && caps.has_gamescope {
        let mut c = Command::new("gamescope");
        let win_flag = settings.gamescope_window.gamescope_flag();
        if !win_flag.is_empty() {
            c.arg(win_flag);
        }
        if settings.gamescope_width > 0 && settings.gamescope_height > 0 {
            c.args([
                "-W",
                &settings.gamescope_width.to_string(),
                "-H",
                &settings.gamescope_height.to_string(),
            ]);
        }
        c.arg("--").args(&inner_cmd);
        c
    } else {
        let mut c = Command::new(&inner_cmd[0]);
        c.args(&inner_cmd[1..]);
        c
    };

    let steam_client_path = env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".steam/root"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| game_dir.to_path_buf());

    cmd.current_dir(exe_dir)
        .env("STEAM_COMPAT_DATA_PATH", prefix)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", steam_client_path)
        .env("STEAM_COMPAT_APP_ID", "0")
        .env("SteamAppId", "0")
        .env("SteamGameId", "0")
        .env("UMU_USE_STEAM", "0");

    if !settings.dll_overrides.is_empty() {
        cmd.env(
            "WINEDLLOVERRIDES",
            format_dll_overrides(&settings.dll_overrides),
        );
    }
    if settings.proton_log {
        let log_dir = game_dir.join(".logs");
        fs::create_dir_all(&log_dir)
            .map_err(|e| format!("create log dir {}: {e}", log_dir.display()))?;
        cmd.env("PROTON_LOG", "1")
            .env("PROTON_LOG_DIR", log_dir);
    }
    for (k, v) in &settings.env {
        cmd.env(k, v);
    }

    println!("[rpt] launching {} with {}", exe_rel, proton_path.display());

    INTERRUPTED.store(false, Ordering::Relaxed);
    let (prev_int, prev_term) = unsafe {
        (
            libc::signal(libc::SIGINT, handle_sig as *const () as libc::sighandler_t),
            libc::signal(libc::SIGTERM, handle_sig as *const () as libc::sighandler_t),
        )
    };

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch proton: {e}"))?;

    // Poll with try_wait because glibc signal() sets SA_RESTART, which would keep wait() blocked.
    let mut was_interrupted = false;
    let exit_code = loop {
        if INTERRUPTED.load(Ordering::Relaxed) {
            eprintln!("\n[rpt] interrupted — stopping prefix and running post-hooks...");
            was_interrupted = true;
            let _ = child.kill();
            let _ = child.wait();
            break 130;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                unsafe {
                    libc::signal(libc::SIGINT, prev_int);
                    libc::signal(libc::SIGTERM, prev_term);
                }
                return Err(format!("wait failed: {e}"));
            }
        }
    };

    unsafe {
        libc::signal(libc::SIGINT, prev_int);
        libc::signal(libc::SIGTERM, prev_term);
    }

    if was_interrupted {
        run_wineserver(proton_path, prefix, "-k");
    }

    // Always run post-hooks so shims/mounts are cleaned even on crash or Ctrl-C.
    let post_result = run_hooks(
        game_dir,
        prefix,
        exe_rel,
        proton_path,
        &settings.post_hooks,
        "post",
    );
    run_wineserver(proton_path, prefix, "-w");

    post_result?;
    Ok(exit_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dll_overrides_sorted() {
        let mut map = BTreeMap::new();
        map.insert("steam_api64".into(), "n,b".into());
        map.insert("d3d11".into(), "n".into());
        assert_eq!(format_dll_overrides(&map), "d3d11=n;steam_api64=n,b");
    }

    #[test]
    fn reset_prefix_backs_up_saves() {
        let dir = env::temp_dir().join(format!("rpt-test-pfx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let save_file = dir.join("proton-prefix/pfx/drive_c/users/steamuser/Saved Games/save.dat");
        fs::create_dir_all(save_file.parent().unwrap()).unwrap();
        fs::write(&save_file, b"hero").unwrap();

        let backup = reset_prefix(&dir, &default_prefix_dir(&dir))
            .unwrap()
            .expect("expected backup dir");
        assert!(backup.join("steamuser/Saved Games/save.dat").is_file());
        assert!(dir.join("proton-prefix/pfx").is_dir());
        assert!(!save_file.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
