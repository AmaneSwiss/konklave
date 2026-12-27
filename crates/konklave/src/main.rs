//! Konklave: several AI models in one window that see, ask, task and wake each other.

mod appearance;
mod autostart;
mod background;
mod browser;
mod endpoints;
mod hub;
mod icon;
mod imports;
mod indexing;
mod legacy;
mod logs;
mod mcp;
mod phone;
mod remote;
mod rooms;
mod settings;
mod store;
mod tray;
mod trees;
mod update;
mod web;

use anyhow::{Context, Result, bail};
use autostart::Autostart;
use background::Control;
use browser::Browser;
use clap::Parser;
use hub::{HubMessage, Setup};
use konklave_adapters::{Images, find, private_dir, real_path};
use konklave_core::text::set_ui_language;
use konklave_core::{AgentSpec, Choice, EVERYONE, human};
use std::collections::HashMap;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use store::Store;
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot, watch};
use tokio::time::sleep;
use trees::Trees;

/// Opens a room for a project. Without a folder, it is the room that was used last.
///
/// The first start creates the agents claude and codex as co-agents. From then on Konklave remembers
/// agents, roles, history and sessions per project folder.
#[derive(Parser)]
#[command(version = update::version())]
struct Args {
    /// Project folder in which the models work [default: the room used last. If there is none yet, or with --agent,
    /// the current folder]
    project: Option<PathBuf>,
    /// Agent for a new room, can be repeated. Harness is claude, codex, antigravity, opencode, abacus or sim,
    /// EFFORT the reasoning effort, for example codex=codex:gpt-6-luna@low
    #[arg(long = "agent", value_name = "NAME=HARNESS[:MODEL][@EFFORT]", value_parser = parse_agent)]
    agents: Vec<AgentSpec>,
    /// Fixed port instead of a free one
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Use Konklave in the default browser, also from other computers, for example on a server. One port serves all
    /// rooms. Stays that way until --no-web or the switch in the settings. Without a login, everybody who reaches the port
    /// can use Konklave and so run commands here. Set the login in the settings
    #[arg(long, conflicts_with = "no_web")]
    web: bool,
    /// Address for --web: 0.0.0.0 for all of this computer, 127.0.0.1 for this computer alone [default: as set before, at
    /// first 0.0.0.0]
    #[arg(long, value_name = "ADDRESS", requires = "web")]
    listen: Option<IpAddr>,
    /// Port for --web [default: as set before, at first 7480]
    #[arg(long, value_name = "PORT", requires = "web")]
    web_port: Option<u16>,
    /// Use Konklave in its own window again, on this computer alone
    #[arg(long)]
    no_web: bool,
    /// Remove user name and password of the web access, for example after forgetting them
    #[arg(long)]
    no_login: bool,
    /// Folder for the database [default: ~/.local/share/konklave, on Windows %LOCALAPPDATA%\konklave]
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Do not open a window. A later start without this option opens it
    // Entries for the start at sign-in from older versions still say --background.
    #[arg(long, alias = "background", overrides_with = "no_open")]
    no_open: bool,
    /// Stay in the terminal and write messages there, instead of to the log of the operating system
    #[arg(long)]
    no_daemon: bool,
    /// Do not look for a newer release at startup
    #[arg(long)]
    no_update: bool,
    /// Stop the Konklave that runs this project
    #[arg(long)]
    stop: bool,
    /// Set by Konklave itself, for the process that keeps running without a terminal.
    #[arg(long, hide = true)]
    detached: bool,
}

fn parse_agent(text: &str) -> Result<AgentSpec, String> {
    let (name, rest) = text.split_once('=').ok_or("expected NAME=HARNESS[:MODEL][@EFFORT]")?;
    let (rest, effort) = match rest.rsplit_once('@') {
        Some((rest, effort)) => (rest, Some(effort.to_owned())),
        None => (rest, None),
    };
    let (harness, model) = match rest.split_once(':') {
        Some((harness, model)) => (harness, Some(model.to_owned())),
        None => (rest, None),
    };
    Ok(AgentSpec { choice: Choice { model, effort }, ..AgentSpec::new(name, harness) })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let detached = args.detached;
    logs::start(detached);
    let result = run(args).await;
    if detached && let Err(e) = &result {
        // Without a terminal, nobody would see it otherwise.
        tracing::error!("{e:#}");
    }
    result
}

async fn run(args: Args) -> Result<()> {
    set_ui_language(settings::system_language());

    let data_dir = match args.data_dir.clone() {
        // The programs run in the folder of the project and get paths below this one.
        Some(dir) => std::path::absolute(dir)?,
        None => default_data_dir()?,
    };
    private_dir(&data_dir)?;
    let database = data_dir.join("konklave.db");
    let folder = match &args.project {
        Some(folder) => folder.clone(),
        // Models are named for a new room, so the last one is not meant.
        None if !args.agents.is_empty() => ".".into(),
        None => {
            let used = store::used_rooms(&database)?.into_iter().map(PathBuf::from);
            used.into_iter().find(|folder| folder.is_dir()).unwrap_or_else(|| ".".into())
        }
    };
    let project = real_path(&folder).with_context(|| human!("start.no_project", path = folder.display()))?;
    if !project.is_dir() {
        bail!(human!("start.no_folder", path = project.display()));
    }
    // Whatever starts this room anew has to name it: by then, another one may be the last.
    let unnamed = args.project.is_none().then(|| project.clone());
    let room = room_folder(&project);
    let control_file = runtime_base(&data_dir).join("konklave-control").join(format!("{room}.json"));
    let controls = control_file.parent().map(Path::to_path_buf).unwrap_or_default();
    let remote = remote::Remote::new(data_dir.clone(), controls);
    let browser = Browser::new(data_dir.clone(), remote.clone());
    // A process that this one or a restart has started gets the same arguments. The human may have changed the settings
    // since then.
    if !args.detached && !control_file.with_extension("restart.json").exists() {
        set_browser(&args, &browser)?;
    }
    let Some(lock) = lock_room(&data_dir, &project)? else {
        return reach_running(&args, &control_file, &data_dir, &project).await;
    };
    if args.stop {
        say(&human!("start.not_running"));
        return Ok(());
    }
    let store = Store::open(&database, &project.to_string_lossy())?;
    let settings = store.settings()?;
    set_ui_language(settings.ui_language());
    if settings.auto_update
        && !args.no_update
        && let Some(program) = update::install()
    {
        // The new program opens the same room.
        drop((store, lock));
        return update::restart(&program, &[], unnamed.as_deref());
    }
    let room_dir = data_dir.join("rooms").join(&room);
    let trees = Trees::new(project.clone(), room_dir.join("worktrees"));
    legacy::move_room(&data_dir, &room, &room_dir, &store, &trees)?;
    if !args.detached && !args.no_daemon {
        fs::create_dir_all(&room_dir)?;
        let log = room_dir.join("background.log");
        let _ = fs::remove_file(&control_file);
        drop((store, lock));
        let mut process = background::detach(&log, !args.no_open, unnamed.as_deref())?;
        // The process that keeps running writes this file as soon as it listens.
        for _ in 0..80 {
            if control_file.is_file() {
                say(&human!("start.background"));
                say_browser(&browser);
                return Ok(());
            }
            if process.try_wait()?.is_some() {
                break;
            }
            sleep(Duration::from_millis(250)).await;
        }
        bail!(human!("start.background_failed", log = logs::place(&log)));
    }

    let runtime_dir = runtime_dir(&data_dir)?;
    // A Konklave that started this one anew left port and token behind, so that open windows find it again.
    let restart_file = control_file.with_extension("restart.json");
    let resumed = Control::read(&restart_file);
    let _ = fs::remove_file(&restart_file);
    let same = match resumed.as_ref().filter(|_| args.port == 0) {
        Some(resumed) => TcpListener::bind((Ipv4Addr::LOCALHOST, resumed.port)).await.ok(),
        None => None,
    };
    let listener = match same {
        Some(listener) => listener,
        None => {
            let bound = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port)).await;
            bound.with_context(|| human!("start.port_taken"))?
        }
    };
    let port = listener.local_addr()?.port();
    let new_room = store.agents()?.is_empty();
    let autostart = Autostart::new(&room, &project, args.data_dir.as_deref())?;
    let (tray_state, tray_shows) = watch::channel(tray::State { autostart: autostart.on(), install: None });
    let defaults = if args.agents.is_empty() {
        ["claude", "codex"]
            .map(|name| parse_agent(&format!("{name}={name}")))
            .into_iter()
            .collect::<Result<_, _>>()
    } else {
        Ok(args.agents)
    };
    let defaults: Vec<AgentSpec> = defaults.map_err(anyhow::Error::msg)?;
    if new_room {
        let mut relations = store.relations()?;
        let names: Vec<_> = defaults.iter().map(|a| a.name.clone()).collect();
        for name in &names {
            relations.set(name, &[EVERYONE.to_owned()], &[], &names).map_err(anyhow::Error::msg)?;
        }
        store.save_relations(&relations)?;
        store.save_agents(&defaults)?;
        // Two models writing at the same time overwrite each other. The human can allow it.
        store.save_writer(defaults.first().map(|a| a.name.as_str()))?;
    }

    let tokens = Arc::new(RwLock::new(HashMap::new()));
    let images = Images::open(room_dir.join("images"), room_dir.join("shared"))?;
    let hub = hub::start(Setup {
        remote: remote.clone(),
        browser: browser.clone(),
        store,
        images: images.clone(),
        trees,
        cwd: project.clone(),
        data_dir: data_dir.clone(),
        autostart,
        tray: tray_state,
        runtime_dir: runtime_dir.clone(),
        mcp_url: format!("http://127.0.0.1:{port}/mcp"),
        tokens: tokens.clone(),
        defaults,
    })?;
    // Scripts that start Konklave with --no-daemon and --no-open get no symbol. A restart adds that option by itself.
    let symbol = args.detached || !args.no_open || resumed.is_some();
    let ui_token = match resumed {
        Some(resumed) if resumed.port == port => resumed.secret,
        _ => hub::random_token()?,
    };
    let code = hub::random_token()?;
    let control =
        Control { port, secret: hub::random_token()?, project: project.clone(), data_dir: data_dir.clone() };
    control.write(&control_file)?;
    tokio::spawn(remote::run(remote, hub.clone()));
    tokio::spawn(browser::run(browser.clone(), hub.clone()));
    let display = hub.clone();
    tokio::spawn(appearance::follow(move || drop(display.send(HubMessage::Appearance))));
    let quit = Arc::new(Notify::new());
    let app = web::App {
        hub: hub.clone(),
        tokens,
        images,
        project: project.into(),
        ui_token: ui_token.as_str().into(),
        one_time_code: Arc::new(Mutex::new(Some(code.clone()))),
        port,
        control: control.secret.as_str().into(),
        quit: quit.clone(),
        restart: Arc::new(AtomicU8::new(0)),
        windows: Arc::new(AtomicUsize::new(0)),
        browser: browser.clone(),
        room: room.as_str().into(),
    };
    let restart = app.restart.clone();
    let url = format!("http://127.0.0.1:{port}/#token={ui_token}");
    say(&human!("start.running", url = url));
    say(&human!("start.stop_hint"));
    say_browser(&browser);
    tracing::info!("Started for {}", app.project.display());
    if !args.no_open && browser.load().on {
        web::open(&app, false);
    } else if !args.no_open {
        // The command line of the browser is visible to other users, so it only gets a one-time code.
        open_window(&format!("http://127.0.0.1:{port}/#code={code}"));
    }

    if symbol {
        // When the window is closed or the terminal is gone, the symbol is where the human finds Konklave again.
        let (actions, mut asked) = tokio::sync::mpsc::unbounded_channel();
        let name = app.project.file_name().unwrap_or_default().to_string_lossy();
        let texts = tray::Texts {
            open: human!("tray.open"),
            center: human!("tray.center"),
            folder: human!("tray.folder"),
            autostart: human!("tray.autostart"),
            check_update: human!("tray.check_update"),
            restart: human!("tray.restart"),
            quit: human!("tray.quit"),
        };
        let title = format!("Konklave: {name}");
        tray::show(tray::Tray { title, texts, state: tray_shows.clone(), actions });
        let (app, quit) = (app.clone(), quit.clone());
        tokio::spawn(async move {
            use hub::UiCommand;
            use tray::Action;
            while let Some(action) = asked.recv().await {
                let state = tray_shows.borrow().clone();
                let command = match action {
                    Action::Open => web::open(&app, false).then_some(None),
                    // Without a window there is nothing to move. A new one starts in the middle.
                    Action::Center if app.windows.load(Ordering::SeqCst) == 0 => {
                        web::open(&app, true).then_some(None)
                    }
                    Action::Center => Some(Some(UiCommand::CenterWindow)),
                    Action::Folder => open_folder(&app.project).then_some(None),
                    Action::Autostart => Some(Some(UiCommand::SetAutostart { on: !state.autostart })),
                    Action::Update if state.install.is_some() => Some(Some(UiCommand::Restart { update: true })),
                    Action::Update => Some(Some(UiCommand::CheckUpdate { notify: true })),
                    Action::Restart => Some(Some(UiCommand::Restart { update: false })),
                    Action::Quit => {
                        quit.notify_one();
                        Some(None)
                    }
                };
                let done = match command {
                    Some(Some(UiCommand::Restart { update })) => {
                        web::restart(&app, update);
                        Ok(())
                    }
                    Some(Some(command)) => web::ask(&app, command).await,
                    Some(None) => Ok(()),
                    None => Err(human!("start.no_browser")),
                };
                if let Err(reason) = done {
                    tray::notify(&reason);
                }
            }
        });
    }

    // Without a terminal, its end is no reason to stop.
    #[cfg(unix)]
    if args.detached {
        tokio::spawn(async {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut hangup) = signal(SignalKind::hangup()) {
                while hangup.recv().await.is_some() {}
            }
        });
    }
    tokio::select! {
        result = axum::serve(listener, web::router(app)) => result?,
        () = stop_signal() => {}
        () = quit.notified() => {}
    }
    let _ = fs::remove_file(&control_file);
    tray::hide();
    say(&human!("start.stopping"));
    tracing::info!("Stopping");
    let (done, finished) = oneshot::channel();
    if hub.send(HubMessage::Shutdown { done }).is_ok() {
        let _ = finished.await;
    }
    let _ = fs::remove_dir_all(runtime_dir);
    drop(lock);
    let mode = restart.load(Ordering::SeqCst);
    if mode == 0 {
        return Ok(());
    }
    // After an update, Windows knows this program under another name.
    let own = std::env::current_exe()?;
    let program = if mode == web::RESTART_UPDATED { update::install() } else { None };
    Control { port, secret: ui_token, project: PathBuf::new(), data_dir: PathBuf::new() }.write(&restart_file)?;
    let log = room_dir.join("background.log");
    background::relaunch(&program.unwrap_or(own), args.detached.then_some(log.as_path()), unnamed.as_deref())
}

/// Notes what the arguments say about the web access.
fn set_browser(args: &Args, browser: &Browser) -> Result<()> {
    let set = browser.load();
    if args.web {
        let address = args.listen.map_or(set.address, |address| address.to_string());
        browser.set(true, &address, args.web_port.unwrap_or(set.port), &set.names)?;
    } else if args.no_web {
        browser.set(false, &set.address, set.port, &set.names)?;
    }
    if args.no_login {
        browser.set_login("", "")?;
    }
    Ok(())
}

/// Where browsers find Konklave, and what that means without a login.
fn say_browser(browser: &Browser) {
    let access = browser.load();
    if access.on {
        say(&human!("start.browser", urls = access.urls().join("  ")));
    }
    if access.is_open() {
        say(&human!("start.browser_open"));
    }
}

/// Shows a folder in the file manager of the system.
fn open_folder(folder: &Path) -> bool {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let quiet = || Stdio::null();
    Command::new(program).arg(folder).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn().is_ok()
}

/// Like `println!`, but without a crash if the terminal is already closed.
fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

async fn stop_signal() {
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut signal) => drop(signal.recv().await),
            Err(_) => std::future::pending().await,
        }
    };
    // If the user closes the console window, Windows leaves five more seconds.
    #[cfg(windows)]
    let terminate = async {
        match tokio::signal::windows::ctrl_close() {
            Ok(mut signal) => drop(signal.recv().await),
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate => {}
    }
}

fn default_data_dir() -> Result<PathBuf> {
    let variable = if cfg!(windows) { "LOCALAPPDATA" } else { "XDG_DATA_HOME" };
    let base = match std::env::var_os(variable).filter(|d| !d.is_empty()) {
        Some(dir) => dir.into(),
        None => std::env::home_dir().with_context(|| human!("start.no_home"))?.join(".local/share"),
    };
    Ok(base.join("konklave"))
}

/// Another Konklave runs this room. A start without further wishes opens its window again.
async fn reach_running(args: &Args, control_file: &Path, data_dir: &Path, project: &Path) -> Result<()> {
    let taken = || human!("start.room_taken", path = project.display());
    let running = Control::read(control_file);
    if args.stop {
        running.with_context(taken)?.ask("stop").await?;
        // The models get time to end.
        for _ in 0..100 {
            if lock_room(data_dir, project)?.is_some() {
                say(&human!("start.stopped"));
                return Ok(());
            }
            sleep(Duration::from_millis(250)).await;
        }
        bail!(human!("start.no_answer"));
    }
    if args.no_open && !args.no_daemon {
        say(&taken());
        return Ok(());
    }
    match running {
        Some(running) if !args.no_open => {
            running.ask("open").await?;
            say(&human!("start.reopened"));
            Ok(())
        }
        _ => bail!(taken()),
    }
}

/// Folder for files with tokens, in memory if possible.
fn runtime_base(data_dir: &Path) -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| data_dir.join("run"), PathBuf::from)
}

fn runtime_dir(data_dir: &Path) -> Result<PathBuf> {
    let dir = runtime_base(data_dir).join(format!("konklave-{}", std::process::id()));
    private_dir(&dir)?;
    Ok(dir)
}

/// Folder of a room: the name of the project and a checksum of the path (FNV-1a). It has to stay the same
/// across all versions.
fn room_folder(project: &Path) -> String {
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    let name: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect();
    let mix = |sum: u64, byte: u8| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    let sum = project.as_os_str().as_encoded_bytes().iter().copied().fold(0xcbf2_9ce4_8422_2325, mix);
    format!("{name}-{sum:016x}")
}

/// Prevents two Konklaves from running the same room at once. `None`: another one has it.
fn lock_room(data_dir: &Path, project: &Path) -> Result<Option<File>> {
    let key: String = project.to_string_lossy().bytes().map(|b| format!("{b:02x}")).collect();
    // File names are limited to 255 bytes, and the end tells folders apart better than the beginning.
    let key = &key[key.len().saturating_sub(200)..];
    let file = File::create(data_dir.join(format!("{key}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn start(program: &Path, args: &[&str]) -> bool {
    let quiet = || Stdio::null();
    Command::new(program).args(args).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn().is_ok()
}

/// Opens a page in the default browser. A server without a screen has none.
pub fn open_browser(url: &str) -> bool {
    if cfg!(target_os = "macos") {
        return start(Path::new("open"), &[url]);
    }
    if cfg!(windows) {
        return start(Path::new("rundll32"), &["url.dll,FileProtocolHandler", url]);
    }
    let screen = ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|name| std::env::var_os(name).is_some());
    screen && start(Path::new("xdg-open"), &[url])
}

/// Opens the interface as a window of its own, otherwise in the default browser.
pub fn open_window(url: &str) {
    let app = format!("--app={url}");
    let open = |browser: PathBuf| {
        #[cfg(target_os = "linux")]
        if let Err(e) = icon::register(&browser) {
            tracing::info!("The window keeps the icon of the browser: {e}");
        }
        start(&browser, &[&app])
    };
    if !browsers().into_iter().any(open) && !open_browser(url) {
        say(&human!("start.no_browser"));
    }
}

/// Installed browsers that can open a window without an address bar.
fn browsers() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        let apps = ["Google Chrome", "Chromium", "Brave Browser", "Microsoft Edge"];
        let file = |name| PathBuf::from(format!("/Applications/{name}.app/Contents/MacOS/{name}"));
        return apps.into_iter().map(file).filter(|f| f.is_file()).collect();
    }
    if cfg!(windows) {
        let folders =
            ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].into_iter().filter_map(std::env::var_os);
        let apps = [r"Google\Chrome\Application\chrome.exe", r"Microsoft\Edge\Application\msedge.exe"];
        let files = folders.flat_map(|dir| apps.map(|app| Path::new(&dir).join(app)));
        return files.filter(|f| f.is_file()).collect();
    }
    let mut found: Vec<_> =
        ["chromium", "google-chrome", "brave-browser", "microsoft-edge"].into_iter().filter_map(find).collect();
    // GNOME shows every window of a snap with the icon of the snap.
    found.sort_by_key(|file| file.starts_with("/snap"));
    found
}
