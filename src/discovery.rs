use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ProtonRunner {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct SystemCaps {
    pub has_gamescope: bool,
    pub has_prime_run: bool,
    pub p_cores_mask: Option<String>,
    pub protons: Vec<ProtonRunner>,
}

impl SystemCaps {
    pub fn probe() -> Self {
        Self {
            has_gamescope: has_command("gamescope"),
            has_prime_run: has_command("prime-run"),
            p_cores_mask: detect_p_cores(),
            protons: find_protons(),
        }
    }
}

pub fn has_command(name: &str) -> bool {
    let Some(paths) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(name);
        candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    })
}

/// Finds `.exe` files under `game_dir`, skipping prefix and backup folders.
pub fn find_exes(game_dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk_exes(game_dir, game_dir, 0, &mut found);
    found.sort_by_key(|a| (a.matches('/').count(), a.to_lowercase()));
    found
}

fn walk_exes(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if matches!(
                name_str.as_ref(),
                "proton-prefix" | "prefix-backups" | ".git" | "hooks" | ".logs"
            ) {
                continue;
            }
            walk_exes(root, &path, depth + 1, out);
        } else if name_str.to_ascii_lowercase().ends_with(".exe") {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
}

/// Finds `.sh` scripts in `<game_dir>/hooks/`.
pub fn find_hooks(game_dir: &Path) -> Vec<String> {
    let hooks_dir = game_dir.join("hooks");
    let Ok(entries) = fs::read_dir(&hooks_dir) else {
        return Vec::new();
    };
    let mut scripts: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("sh") {
                Some(format!("hooks/{}", e.file_name().to_string_lossy()))
            } else {
                None
            }
        })
        .collect();
    scripts.sort();
    scripts
}

pub fn find_protons() -> Vec<ProtonRunner> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let mut search_roots = Vec::new();

    if let Some(h) = &home {
        search_roots.push(h.join(".steam/root/compatibilitytools.d"));
        search_roots.push(h.join(".local/share/Steam/compatibilitytools.d"));
        search_roots.push(h.join(".steam/root/steamapps/common"));
        search_roots.push(h.join(".local/share/Steam/steamapps/common"));
    }
    search_roots.push(PathBuf::from("/usr/share/steam/compatibilitytools.d"));

    let mut seen = BTreeSet::new();
    let mut runners = Vec::new();

    for root in search_roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let proton_bin = dir.join("proton");
            if !proton_bin.is_file() {
                continue;
            }
            let canonical = fs::canonicalize(&proton_bin).unwrap_or_else(|_| proton_bin.clone());
            if seen.insert(canonical.clone()) {
                runners.push(ProtonRunner {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: proton_bin,
                });
            }
        }
    }

    runners.sort_by(|a, b| b.name.cmp(&a.name));
    runners
}

/// Returns a `taskset` CPU list (e.g. `"0-11"`) if the CPU has asymmetric cores, else `None`.
pub fn detect_p_cores() -> Option<String> {
    let entries = fs::read_dir("/sys/devices/system/cpu").ok()?;

    let mut intel_cores: Vec<(u32, bool)> = Vec::new();
    let mut capacities: Vec<(u32, u32)> = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let Some(cpu_id) = name_str.strip_prefix("cpu").and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };

        let cpu_dir = entry.path();
        if let Ok(raw) = fs::read_to_string(cpu_dir.join("topology/core_type")) {
            let kind = raw.trim();
            intel_cores.push((cpu_id, kind.eq_ignore_ascii_case("Core")));
            continue;
        }
        if let Ok(raw) = fs::read_to_string(cpu_dir.join("cpu_capacity")) {
            if let Ok(cap) = raw.trim().parse::<u32>() {
                capacities.push((cpu_id, cap));
            }
        }
    }

    let mut p_ids: Vec<u32> = if !intel_cores.is_empty() {
        let has_p = intel_cores.iter().any(|(_, is_p)| *is_p);
        let has_e = intel_cores.iter().any(|(_, is_p)| !*is_p);
        if !has_p || !has_e {
            return None;
        }
        intel_cores
            .into_iter()
            .filter_map(|(id, is_p)| is_p.then_some(id))
            .collect()
    } else if !capacities.is_empty() {
        let max_cap = capacities.iter().map(|(_, c)| *c).max()?;
        let min_cap = capacities.iter().map(|(_, c)| *c).min()?;
        if max_cap == min_cap {
            return None;
        }
        capacities
            .into_iter()
            .filter_map(|(id, c)| (c == max_cap).then_some(id))
            .collect()
    } else {
        return None;
    };

    p_ids.sort_unstable();
    Some(format_cpu_list(&p_ids))
}

fn format_cpu_list(ids: &[u32]) -> String {
    let Some((&first, rest)) = ids.split_first() else {
        return String::new();
    };
    let mut ranges = Vec::new();
    let push_range = |out: &mut Vec<String>, s: u32, p: u32| {
        out.push(if s == p { s.to_string() } else { format!("{s}-{p}") });
    };

    let (mut start, mut prev) = (first, first);
    for &id in rest {
        if id == prev + 1 {
            prev = id;
        } else {
            push_range(&mut ranges, start, prev);
            start = id;
            prev = id;
        }
    }
    push_range(&mut ranges, start, prev);
    ranges.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_cpu_ranges() {
        assert_eq!(format_cpu_list(&[]), "");
        assert_eq!(format_cpu_list(&[0, 1, 2, 3, 8, 9]), "0-3,8-9");
        assert_eq!(format_cpu_list(&[0, 2, 4]), "0,2,4");
    }
}
