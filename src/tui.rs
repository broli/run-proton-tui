use crate::config::{Config, GameSettings};
use crate::discovery::{find_exes, find_hooks, SystemCaps};
use crate::runner;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use ratatui::Terminal;
use std::io;
use std::path::Path;

pub enum TuiOutcome {
    Launch,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    Basic,
    Advanced,
    PickExe,
    PickProton,
    DllOverrides,
    EnvVars,
    HooksPre,
    HooksPost,
    ConfirmReset,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputKind {
    Dll,
    Env,
    Args,
    HookPath { post: bool },
}

struct InputPrompt {
    kind: InputKind,
    label: &'static str,
    buffer: String,
}

struct App<'a> {
    game_dir: &'a Path,
    prefix: &'a Path,
    cfg: &'a mut Config,
    exe: &'a mut String,
    exes: Vec<String>,
    caps: &'a SystemCaps,
    screen: Screen,
    cursor: usize,
    status: String,
    prompt: Option<InputPrompt>,
}

const RESOLUTIONS: [(u32, u32, &str); 5] = [
    (0, 0, "Auto (Native)"),
    (1280, 720, "1280x720 (720p)"),
    (1920, 1080, "1920x1080 (1080p)"),
    (2560, 1440, "2560x1440 (1440p)"),
    (3840, 2160, "3840x2160 (4K)"),
];

pub fn run(
    game_dir: &Path,
    prefix: &Path,
    cfg: &mut Config,
    exe: &mut String,
    exes: Vec<String>,
    caps: &SystemCaps,
) -> Result<TuiOutcome, String> {
    enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| format!("enter alt screen: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("init terminal: {e}"))?;

    let mut app = App {
        game_dir,
        prefix,
        cfg,
        exe,
        exes,
        caps,
        screen: Screen::Main,
        cursor: 0,
        status: String::new(),
        prompt: None,
    };

    let result = event_loop(&mut terminal, &mut app);

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    result
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App<'_>,
) -> Result<TuiOutcome, String> {
    loop {
        terminal
            .draw(|f| draw(f, app))
            .map_err(|e| format!("draw ui: {e}"))?;

        let Event::Key(key) = event::read().map_err(|e| format!("read key: {e}"))? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'))
        {
            return Ok(TuiOutcome::Quit);
        }

        if app.prompt.is_some() {
            handle_prompt_key(app, key.code);
            continue;
        }

        match key.code {
            KeyCode::Char('q') => return Ok(TuiOutcome::Quit),
            KeyCode::Esc | KeyCode::Backspace => {
                if app.screen == Screen::Main {
                    return Ok(TuiOutcome::Quit);
                }
                app.back();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = app.item_count();
                if len > 0 {
                    app.cursor = if app.cursor == 0 { len - 1 } else { app.cursor - 1 };
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = app.item_count();
                if len > 0 {
                    app.cursor = (app.cursor + 1) % len;
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(outcome) = handle_select(app) {
                    return Ok(outcome);
                }
            }
            KeyCode::Char('a') => handle_add(app),
            KeyCode::Char('d') | KeyCode::Delete => handle_delete(app),
            KeyCode::Char('1') if app.screen == Screen::DllOverrides => {
                app.add_dll_preset("steam_api64", "n,b");
            }
            KeyCode::Char('2') if app.screen == Screen::DllOverrides => {
                app.add_dll_preset("steam_api", "n,b");
            }
            KeyCode::Char('3') if app.screen == Screen::DllOverrides => {
                app.add_dll_preset("d3d11", "n,b");
            }
            _ => {}
        }
    }
}

impl<'a> App<'a> {
    fn current_settings(&self) -> GameSettings {
        self.cfg.settings(self.exe)
    }

    fn save(&mut self) {
        if let Err(e) = self.cfg.save(self.game_dir) {
            self.status = format!("Save error: {e}");
        }
    }

    fn set_screen(&mut self, screen: Screen) {
        self.screen = screen;
        self.cursor = 0;
    }

    fn back(&mut self) {
        let next = match self.screen {
            Screen::Main => Screen::Main,
            Screen::Basic | Screen::Advanced | Screen::PickExe | Screen::PickProton => Screen::Main,
            Screen::DllOverrides
            | Screen::EnvVars
            | Screen::HooksPre
            | Screen::HooksPost
            | Screen::ConfirmReset => Screen::Advanced,
        };
        self.set_screen(next);
    }

    fn proton_label(&self) -> String {
        if self.cfg.proton_path.is_empty() {
            return self
                .caps
                .protons
                .first()
                .map(|p| format!("{} (Auto)", p.name))
                .unwrap_or_else(|| "None found".into());
        }
        Path::new(&self.cfg.proton_path)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.cfg.proton_path.clone())
    }

    fn add_dll_preset(&mut self, dll: &str, mode: &str) {
        self.cfg
            .settings_mut(self.exe)
            .dll_overrides
            .insert(dll.into(), mode.into());
        self.save();
        self.status = format!("Added {dll}={mode}");
    }

    fn item_count(&self) -> usize {
        let g = self.current_settings();
        match self.screen {
            Screen::Main => 6,
            Screen::Basic => 5,
            Screen::Advanced => 7,
            Screen::PickExe => self.exes.len(),
            Screen::PickProton => self.caps.protons.len(),
            Screen::DllOverrides => g.dll_overrides.len(),
            Screen::EnvVars => g.env.len(),
            Screen::HooksPre => hook_candidates(self.game_dir, &g.pre_hooks).len(),
            Screen::HooksPost => hook_candidates(self.game_dir, &g.post_hooks).len(),
            Screen::ConfirmReset => 2,
        }
    }
}

fn hook_candidates(game_dir: &Path, configured: &[String]) -> Vec<String> {
    let mut all = find_hooks(game_dir);
    for h in configured {
        if !all.contains(h) {
            all.push(h.clone());
        }
    }
    all
}

fn handle_prompt_key(app: &mut App<'_>, code: KeyCode) {
    let Some(mut prompt) = app.prompt.take() else {
        return;
    };
    match code {
        KeyCode::Esc => {
            app.status = "Cancelled".into();
        }
        KeyCode::Enter => {
            let val = prompt.buffer.trim().to_string();
            match prompt.kind {
                InputKind::Dll => {
                    if let Some((k, v)) = val.split_once('=') {
                        app.cfg
                            .settings_mut(app.exe)
                            .dll_overrides
                            .insert(k.trim().into(), v.trim().into());
                        app.save();
                        app.status = format!("Set DLL override {k}={v}");
                    } else if !val.is_empty() {
                        app.cfg
                            .settings_mut(app.exe)
                            .dll_overrides
                            .insert(val.clone(), "n,b".into());
                        app.save();
                        app.status = format!("Set DLL override {val}=n,b");
                    }
                }
                InputKind::Env => {
                    if let Some((k, v)) = val.split_once('=') {
                        app.cfg
                            .settings_mut(app.exe)
                            .env
                            .insert(k.trim().into(), v.trim().into());
                        app.save();
                        app.status = format!("Set env {k}");
                    } else if !val.is_empty() {
                        app.status = "Format must be KEY=VALUE".into();
                    }
                }
                InputKind::Args => {
                    app.cfg.settings_mut(app.exe).args =
                        val.split_whitespace().map(str::to_string).collect();
                    app.save();
                    app.status = "Updated launch arguments".into();
                }
                InputKind::HookPath { post } => {
                    if !val.is_empty() {
                        let g = app.cfg.settings_mut(app.exe);
                        let list = if post { &mut g.post_hooks } else { &mut g.pre_hooks };
                        if !list.contains(&val) {
                            list.push(val.clone());
                        }
                        app.save();
                        app.status = format!("Added hook {val}");
                    }
                }
            }
        }
        KeyCode::Backspace => {
            prompt.buffer.pop();
            app.prompt = Some(prompt);
        }
        KeyCode::Char(c) => {
            prompt.buffer.push(c);
            app.prompt = Some(prompt);
        }
        _ => {
            app.prompt = Some(prompt);
        }
    }
}

fn handle_add(app: &mut App<'_>) {
    match app.screen {
        Screen::DllOverrides => {
            app.prompt = Some(InputPrompt {
                kind: InputKind::Dll,
                label: "DLL override (e.g. steam_api64=n,b):",
                buffer: String::new(),
            });
        }
        Screen::EnvVars => {
            app.prompt = Some(InputPrompt {
                kind: InputKind::Env,
                label: "Env var (KEY=VALUE):",
                buffer: String::new(),
            });
        }
        Screen::HooksPre => {
            app.prompt = Some(InputPrompt {
                kind: InputKind::HookPath { post: false },
                label: "Pre-launch script path:",
                buffer: String::new(),
            });
        }
        Screen::HooksPost => {
            app.prompt = Some(InputPrompt {
                kind: InputKind::HookPath { post: true },
                label: "Post-exit script path:",
                buffer: String::new(),
            });
        }
        _ => {}
    }
}

fn handle_delete(app: &mut App<'_>) {
    match app.screen {
        Screen::DllOverrides => {
            let key = app
                .cfg
                .settings(app.exe)
                .dll_overrides
                .keys()
                .nth(app.cursor)
                .cloned();
            if let Some(k) = key {
                app.cfg.settings_mut(app.exe).dll_overrides.remove(&k);
                app.save();
                app.cursor = app.cursor.min(app.item_count().saturating_sub(1));
                app.status = format!("Removed {k}");
            }
        }
        Screen::EnvVars => {
            let key = app
                .cfg
                .settings(app.exe)
                .env
                .keys()
                .nth(app.cursor)
                .cloned();
            if let Some(k) = key {
                app.cfg.settings_mut(app.exe).env.remove(&k);
                app.save();
                app.cursor = app.cursor.min(app.item_count().saturating_sub(1));
                app.status = format!("Removed {k}");
            }
        }
        _ => {}
    }
}

fn handle_select(app: &mut App<'_>) -> Option<TuiOutcome> {
    match app.screen {
        Screen::Main => match app.cursor {
            0 => return Some(TuiOutcome::Launch),
            1 => {
                let mut refreshed = find_exes(app.game_dir);
                if !refreshed.contains(app.exe) {
                    refreshed.insert(0, app.exe.clone());
                }
                app.exes = refreshed;
                app.set_screen(Screen::PickExe);
            }
            2 => app.set_screen(Screen::PickProton),
            3 => {
                let g = app.cfg.settings_mut(app.exe);
                g.skip_menu = !g.skip_menu;
                app.save();
            }
            4 => app.set_screen(Screen::Basic),
            5 => app.set_screen(Screen::Advanced),
            _ => {}
        },
        Screen::Basic => match app.cursor {
            0 => {
                if app.caps.has_gamescope {
                    let g = app.cfg.settings_mut(app.exe);
                    g.gamescope = !g.gamescope;
                    app.save();
                } else {
                    app.status = "gamescope is not installed on this system".into();
                }
            }
            1 => {
                let g = app.cfg.settings_mut(app.exe);
                g.gamescope_window = g.gamescope_window.next();
                app.save();
            }
            2 => {
                let g = app.cfg.settings_mut(app.exe);
                let idx = RESOLUTIONS
                    .iter()
                    .position(|(w, h, _)| *w == g.gamescope_width && *h == g.gamescope_height)
                    .unwrap_or(0);
                let (w, h, _) = RESOLUTIONS[(idx + 1) % RESOLUTIONS.len()];
                g.gamescope_width = w;
                g.gamescope_height = h;
                app.save();
            }
            3 => {
                if app.caps.has_prime_run {
                    let g = app.cfg.settings_mut(app.exe);
                    g.prime_run = !g.prime_run;
                    app.save();
                } else {
                    app.status = "prime-run is not installed on this system".into();
                }
            }
            4 => {
                if app.caps.p_cores_mask.is_some() {
                    let g = app.cfg.settings_mut(app.exe);
                    g.p_cores = !g.p_cores;
                    app.save();
                } else {
                    app.status = "No asymmetric P/E CPU cores detected".into();
                }
            }
            _ => {}
        },
        Screen::Advanced => match app.cursor {
            0 => app.set_screen(Screen::DllOverrides),
            1 => app.set_screen(Screen::EnvVars),
            2 => {
                let current = app.current_settings().args.join(" ");
                app.prompt = Some(InputPrompt {
                    kind: InputKind::Args,
                    label: "Launch arguments (space-separated):",
                    buffer: current,
                });
            }
            3 => app.set_screen(Screen::HooksPre),
            4 => app.set_screen(Screen::HooksPost),
            5 => {
                let g = app.cfg.settings_mut(app.exe);
                g.proton_log = !g.proton_log;
                app.save();
            }
            6 => app.set_screen(Screen::ConfirmReset),
            _ => {}
        },
        Screen::PickExe => {
            if let Some(chosen) = app.exes.get(app.cursor) {
                *app.exe = chosen.clone();
                app.cfg.last_exe = chosen.clone();
                app.save();
                app.set_screen(Screen::Main);
            }
        }
        Screen::PickProton => {
            if let Some(runner) = app.caps.protons.get(app.cursor) {
                app.cfg.proton_path = runner.path.to_string_lossy().into_owned();
                app.save();
                app.set_screen(Screen::Main);
            }
        }
        Screen::HooksPre | Screen::HooksPost => {
            let post = app.screen == Screen::HooksPost;
            let configured = {
                let g = app.current_settings();
                if post { g.post_hooks } else { g.pre_hooks }
            };
            let all = hook_candidates(app.game_dir, &configured);
            if let Some(script) = all.get(app.cursor) {
                let g = app.cfg.settings_mut(app.exe);
                let list = if post { &mut g.post_hooks } else { &mut g.pre_hooks };
                if let Some(pos) = list.iter().position(|x| x == script) {
                    list.remove(pos);
                } else {
                    list.push(script.clone());
                }
                app.save();
            }
        }
        Screen::ConfirmReset => {
            if app.cursor == 0 {
                match runner::reset_prefix(app.game_dir, app.prefix) {
                    Ok(Some(backup)) => {
                        app.status = format!("Prefix reset. Saves backed up to {}", backup.display());
                    }
                    Ok(None) => {
                        app.status = "Prefix reset cleanly.".into();
                    }
                    Err(e) => {
                        app.status = format!("Reset failed: {e}");
                    }
                }
            }
            app.set_screen(Screen::Advanced);
        }
        Screen::DllOverrides | Screen::EnvVars => handle_add(app),
    }
    None
}

fn draw(f: &mut ratatui::Frame<'_>, app: &App<'_>) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(3),
        ])
        .split(f.area());

    let prefix_label = if app.prefix == runner::default_prefix_dir(app.game_dir) {
        "./proton-prefix".to_string()
    } else {
        app.prefix.display().to_string()
    };
    let title = format!(
        " rpt v{}  |  Folder: {}  |  Prefix: {} ",
        env!("CARGO_PKG_VERSION"),
        app.game_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| app.game_dir.display().to_string()),
        prefix_label,
    );
    let header = Paragraph::new(title).block(Block::default().borders(Borders::ALL));
    f.render_widget(header, chunks[0]);

    let (section_title, rows) = build_rows(app);
    let list_items: Vec<ListItem> = rows.into_iter().map(ListItem::new).collect();
    let list = List::new(list_items)
        .block(Block::default().title(section_title).borders(Borders::ALL))
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol(" > ");

    let mut state = ListState::default();
    if !list.is_empty() {
        state.select(Some(app.cursor.min(list.len() - 1)));
    }
    f.render_stateful_widget(list, chunks[1], &mut state);

    let footer_text = if let Some(p) = &app.prompt {
        format!(" {} {}_  (Enter save, Esc cancel)", p.label, p.buffer)
    } else if !app.status.is_empty() {
        format!(" {}  |  {}", app.status, footer_hint(app.screen))
    } else {
        format!(" {}", footer_hint(app.screen))
    };
    let footer = Paragraph::new(footer_text).block(Block::default().borders(Borders::ALL));
    f.render_widget(footer, chunks[2]);
}

fn footer_hint(screen: Screen) -> &'static str {
    match screen {
        Screen::Main => "[Up/Down] Move  [Enter] Select / Launch  [q] Quit",
        Screen::DllOverrides => "[a] Add  [d] Delete  [1] steam_api64  [2] steam_api  [3] d3d11  [Esc] Back",
        Screen::EnvVars => "[a] Add  [d] Delete  [Esc] Back",
        Screen::HooksPre | Screen::HooksPost => "[Enter] Toggle  [a] Add script path  [Esc] Back",
        _ => "[Up/Down] Move  [Enter] Toggle / Select  [Esc] Back",
    }
}

fn build_rows(app: &App<'_>) -> (&'static str, Vec<String>) {
    let g = app.current_settings();
    match app.screen {
        Screen::Main => (
            " Main Menu (Defaults to Proton + Exe only) ",
            vec![
                format!("Play Game ({})", app.exe),
                format!("Game File: {}", app.exe),
                format!("Proton Version: {}", app.proton_label()),
                format!("Skip Menu Next Time (this exe): {}", on_off(g.skip_menu)),
                "Display, GPU & CPU (Simple Tweaks) ->".into(),
                "Under the Hood (Mods, Env, Hooks, Prefix) ->".into(),
            ],
        ),
        Screen::Basic => {
            let res_label = RESOLUTIONS
                .iter()
                .find(|(w, h, _)| *w == g.gamescope_width && *h == g.gamescope_height)
                .map(|(_, _, l)| *l)
                .unwrap_or("Custom");
            let gs_state = if !app.caps.has_gamescope {
                "Not installed"
            } else {
                on_off(g.gamescope)
            };
            let gpu_state = if !app.caps.has_prime_run {
                "Not installed"
            } else {
                on_off(g.prime_run)
            };
            let cpu_state = match &app.caps.p_cores_mask {
                Some(mask) => format!("{} (Cores {})", on_off(g.p_cores), mask),
                None => "Uniform CPU".into(),
            };
            (
                " Simple Tweaks (Display, GPU & CPU) ",
                vec![
                    format!("Isolated Window (Gamescope): {gs_state}"),
                    format!("Window Mode: {}", g.gamescope_window.label()),
                    format!("Window Size: {res_label}"),
                    format!("Use Dedicated GPU (prime-run): {gpu_state}"),
                    format!("Use Fast CPU Cores Only: {cpu_state}"),
                ],
            )
        }
        Screen::Advanced => (
            " Under the Hood ",
            vec![
                format!("DLL Overrides (Mods / Steam Emu): {} set ->", g.dll_overrides.len()),
                format!("Environment Variables: {} set ->", g.env.len()),
                format!(
                    "Launch Arguments: {}",
                    if g.args.is_empty() {
                        "(none)".into()
                    } else {
                        g.args.join(" ")
                    }
                ),
                format!("Pre-Launch Hooks: {} enabled ->", g.pre_hooks.len()),
                format!("Post-Exit Hooks: {} enabled ->", g.post_hooks.len()),
                format!("Debug Log (PROTON_LOG=1): {}", on_off(g.proton_log)),
                "Reset Windows Prefix (Saves Backed Up) ->".into(),
            ],
        ),
        Screen::PickExe => (" Pick Game Executable ", app.exes.to_vec()),
        Screen::PickProton => (
            " Pick Proton Version ",
            app.caps
                .protons
                .iter()
                .map(|p| format!("{} ({})", p.name, p.path.display()))
                .collect(),
        ),
        Screen::DllOverrides => (
            " DLL Overrides (Press 1/2/3 for Steam Emu / DXVK presets, or [a] to add) ",
            g.dll_overrides
                .iter()
                .map(|(k, v)| format!("{k} = {v}"))
                .collect(),
        ),
        Screen::EnvVars => (
            " Environment Variables ",
            g.env.iter().map(|(k, v)| format!("{k}={v}")).collect(),
        ),
        Screen::HooksPre => {
            let rows = hook_candidates(app.game_dir, &g.pre_hooks)
                .into_iter()
                .map(|h| {
                    let mark = if g.pre_hooks.contains(&h) { "[x]" } else { "[ ]" };
                    format!("{mark} {h}")
                })
                .collect();
            (" Pre-Launch Hooks ", rows)
        }
        Screen::HooksPost => {
            let rows = hook_candidates(app.game_dir, &g.post_hooks)
                .into_iter()
                .map(|h| {
                    let mark = if g.post_hooks.contains(&h) { "[x]" } else { "[ ]" };
                    format!("{mark} {h}")
                })
                .collect();
            (" Post-Exit Hooks ", rows)
        }
        Screen::ConfirmReset => (
            " Reset ./proton-prefix/ ? (Saves & Documents are backed up first) ",
            vec![
                "Yes, back up saves and reset prefix".into(),
                "No, cancel".into(),
            ],
        ),
    }
}

fn on_off(v: bool) -> &'static str {
    if v {
        "ON"
    } else {
        "OFF"
    }
}
