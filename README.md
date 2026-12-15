# rpt (Run Proton TUI) — v2 (`0.1.0-alpha`)

Lightweight Linux launcher for non-Steam Windows games (including Steam-emulator setups).

## How It Works
1. Point `rpt` at an `.exe` or run it inside a game folder:
   ```bash
   rpt /path/to/game/Game.exe
   # or
   cd /path/to/game && rpt Game.exe
   ```
2. Creates an isolated Windows prefix inside `./proton-prefix/` (never touches Steam or `~/.wine`).
3. Opens a progressive ELI5 TUI defaulting to **Proton + exe only**:
   - **Main Menu**: Play, pick `.exe`, pick Proton, toggle `Skip Menu Next Time`
   - **Simple Tweaks**: Gamescope window isolation, resolution, `prime-run`, fast CPU cores
   - **Under the Hood**: DLL overrides (Steam emulators / mods), env vars, launch args, pre/post hooks, `PROTON_LOG=1`, safe prefix reset (backs up saves first)
4. Runs `pre_hooks`, launches Proton, waits for exit, runs `post_hooks`, and flushes `wineserver`.
5. Remembers settings in `./rpt.toml` per executable. Use `rpt --run` to skip the menu, or `rpt --menu` to reopen it.

## Build
```bash
cargo build --release
```
