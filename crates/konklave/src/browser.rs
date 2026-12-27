//! Konklave in an ordinary browser, also from other computers. Off unless the human switches it on.
//!
//! Like the way in for the app (see [`crate::remote`]), this is a door in front of the rooms, which go on listening on
//! 127.0.0.1 only: one address and one port for all of them, and the first room that finds it unattended takes care of it.
//! Whoever comes in has the whole window, so models that run commands. With a user name and a password, only those who know
//! both get in. Without, everybody does who reaches the port.
//!
//! Settings are in a file that only the human can read. Of the password and the sessions it only holds checksums.

use crate::background::Control;
use crate::hub::{HubMessage, random_token};
use crate::remote::{LONGEST_MESSAGE, PING, Remote, addresses, attend, checksum};
use anyhow::{Context, Result, bail};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use konklave_adapters::{MAX_BYTES, write_private};
use konklave_core::human;
use ring::pbkdf2;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval, sleep, timeout};
use tokio_tungstenite::tungstenite;

const FILE: &str = "browser.json";
const STATUS: &str = "browser-status.json";
pub const ADDRESS: &str = "0.0.0.0";
pub const PORT: u16 = 7480;
const COOKIE: &str = "konklave";
const SESSION_LASTS: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// More browsers than anybody uses. The oldest session ends then.
const SESSIONS: usize = 50;
/// Every guess has to be this expensive.
const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
const LONGEST_LOGIN: usize = 200;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Login {
    user: String,
    salt: String,
    /// Derived from the password.
    key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Session {
    /// Checksum of its token.
    hash: String,
    until: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Access {
    pub on: bool,
    /// Address of this computer to listen on. `0.0.0.0`: all of them.
    pub address: String,
    pub port: u16,
    /// Further names under which browsers reach this computer, for example through a proxy. Separated by spaces.
    pub names: String,
    login: Option<Login>,
    sessions: Vec<Session>,
}

impl Default for Access {
    fn default() -> Self {
        Access {
            on: false,
            address: ADDRESS.into(),
            port: PORT,
            names: String::new(),
            login: None,
            sessions: Vec::new(),
        }
    }
}

impl Access {
    /// May somebody with this checksum of a token come in?
    fn lets_in(&self, session: Option<&str>) -> bool {
        let known = |hash: &str| self.sessions.iter().any(|s| s.hash == hash && s.until > now());
        self.on && (self.login.is_none() || session.is_some_and(known))
    }

    fn at(&self) -> Option<(String, u16)> {
        self.on.then(|| (self.address.clone(), self.port))
    }

    /// Can other computers reach it, without anybody asking who they are?
    pub fn is_open(&self) -> bool {
        let here = self.address.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        self.on && self.login.is_none() && !here
    }

    /// Where browsers find it, one on this computer first.
    pub fn urls(&self) -> Vec<String> {
        let ip = self.address.parse::<IpAddr>().unwrap_or(Ipv4Addr::LOCALHOST.into());
        let mut all = vec![if ip.is_unspecified() { Ipv4Addr::LOCALHOST.into() } else { ip }];
        if ip.is_unspecified() {
            all.extend(addresses().into_iter().filter(|other| ip.is_ipv6() || other.is_ipv4()));
        }
        all.into_iter().map(|ip| format!("http://{}", SocketAddr::new(ip, self.port))).collect()
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn derived(password: &str, salt: &str) -> String {
    let mut key = [0u8; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, salt.as_bytes(), password.as_bytes(), &mut key);
    // A checksum of it, so that comparing says nothing about the key itself.
    checksum(&key)
}

/// The part of `host:port` before the port.
fn name_of(host: &str) -> &str {
    match host.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        Some((v6, _)) => v6,
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    }
}

/// Is this a name of this computer? A foreign website can point a name of its own to any address, and the browser would
/// then take it for the same site. A bare address cannot be bent like that.
fn is_ours(name: &str, own: &str, names: &str) -> bool {
    let is = |other: &str| other.eq_ignore_ascii_case(name);
    let short = own.split('.').next().unwrap_or(own);
    let at_home = ["local", "lan", "home.arpa", "internal"].iter().any(|end| is(&format!("{short}.{end}")));
    let own = !own.is_empty() && (is(own) || is(short) || at_home);
    name.parse::<IpAddr>().is_ok() || is("localhost") || own || is_listed(name, names)
}

fn is_listed(name: &str, names: &str) -> bool {
    names.split_whitespace().any(|listed| name_of(listed).eq_ignore_ascii_case(name))
}

/// Everything about this door that is on the disk. All rooms use the same files.
#[derive(Clone)]
pub struct Browser {
    dir: PathBuf,
    /// Knows the running rooms.
    rooms: Remote,
}

impl Browser {
    pub fn new(dir: PathBuf, rooms: Remote) -> Self {
        Browser { dir, rooms }
    }

    pub fn load(&self) -> Access {
        let Ok(text) = fs::read(self.dir.join(FILE)) else { return Access::default() };
        serde_json::from_slice(&text).unwrap_or_else(|e| {
            // The default is off. Nobody gets in because a login could not be read.
            tracing::warn!("{FILE} unreadable: {e}");
            Access::default()
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut Access) -> Result<T>) -> Result<T> {
        let lock = File::create(self.dir.join("browser.lock"))?;
        lock.lock()?;
        let mut access = self.load();
        let result = change(&mut access)?;
        let new = write_private(&self.dir, &format!("{FILE}.new"), &serde_json::to_string(&access)?)?;
        fs::rename(new, self.dir.join(FILE))?;
        Ok(result)
    }

    pub fn set(&self, on: bool, address: &str, port: u16, names: &str) -> Result<()> {
        let (address, names) = (address.trim(), names.split_whitespace().collect::<Vec<_>>().join(" "));
        if address.parse::<IpAddr>().is_err() {
            bail!(human!("remote.bad_address"));
        }
        if port < 1024 {
            bail!(human!("remote.bad_port"));
        }
        if names.len() > 1000 || !names.chars().all(|c| c.is_ascii_alphanumeric() || " .-_:[]".contains(c)) {
            bail!(human!("browser.bad_names"));
        }
        self.update(|access| {
            (access.on, access.address, access.port, access.names) = (on, address.to_owned(), port, names);
            Ok(())
        })
    }

    /// Who may come in. Both empty: everybody. An empty password next to a user name keeps the one that is set. Ends all
    /// sessions.
    pub fn set_login(&self, user: &str, password: &str) -> Result<()> {
        let user = user.trim();
        if user.chars().count() > LONGEST_LOGIN || password.chars().count() > LONGEST_LOGIN {
            bail!(human!("browser.login_long", max = LONGEST_LOGIN));
        }
        let new = match (user.is_empty(), password.is_empty()) {
            (true, false) => bail!(human!("browser.login_half")),
            (false, false) => {
                let salt = random_token()?;
                Some(Login { user: user.to_owned(), key: derived(password, &salt), salt })
            }
            _ => None,
        };
        self.update(|access| {
            access.login = match (new, access.login.take()) {
                (None, Some(old)) if !user.is_empty() => Some(Login { user: user.to_owned(), ..old }),
                (None, None) if !user.is_empty() => bail!(human!("browser.login_half")),
                (new, _) => new,
            };
            access.sessions.clear();
            Ok(())
        })
    }

    /// The token of a new session, if name and password are right. Takes a while on purpose.
    fn sign_in(&self, user: &str, password: &str) -> Result<Option<String>> {
        let Some(login) = self.load().login else { return Ok(None) };
        // Always the whole work, so that the time does not tell whether the name was right.
        let right = derived(password, &login.salt) == login.key;
        if !right || user.trim() != login.user {
            return Ok(None);
        }
        let token = random_token()?;
        let session =
            Session { hash: checksum(token.as_bytes()), until: now() + SESSION_LASTS.as_millis() as u64 };
        self.update(|access| {
            if access.login.as_ref() != Some(&login) {
                return Ok(None);
            }
            access.sessions.retain(|s| s.until > now());
            access.sessions.push(session);
            let old = access.sessions.len().saturating_sub(SESSIONS);
            access.sessions.drain(..old);
            Ok(Some(token))
        })
    }

    fn sign_out(&self, hash: &str) -> Result<()> {
        self.update(|access| {
            access.sessions.retain(|s| s.hash != hash);
            Ok(())
        })
    }

    /// The address of a room for a browser on this computer. `None`: the human uses the window.
    pub fn url_of(&self, room: &str) -> Option<String> {
        let access = self.load();
        access.on.then(|| format!("{}/r/{}/", access.urls()[0], encoded(room)))
    }

    /// Waits until the door is open. False if that does not work out.
    pub async fn is_there(&self) -> bool {
        for _ in 0..60 {
            let Some((address, port)) = self.load().at() else { return false };
            let status = self.status();
            if status["address"] == address.as_str() && status["port"] == port {
                if status["error"].is_string() {
                    return false;
                }
                let ip = address.parse::<IpAddr>().unwrap_or(Ipv4Addr::LOCALHOST.into());
                let ip = if ip.is_unspecified() { Ipv4Addr::LOCALHOST.into() } else { ip };
                if matches!(timeout(Duration::from_secs(1), TcpStream::connect((ip, port))).await, Ok(Ok(_))) {
                    return true;
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
        false
    }

    fn status(&self) -> Value {
        let text = fs::read(self.dir.join(STATUS)).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }
}

/// Names of rooms may contain letters of any language.
fn encoded(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    text.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

// ---- The door ------------------------------------------------------------------------------------

struct Gate {
    at: (String, u16),
    task: JoinHandle<()>,
    /// Ends all connections when it is dropped.
    _open: watch::Sender<()>,
}

impl Gate {
    async fn close(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// Follows the settings: opens the door, closes it, and tells the hub how things are.
pub async fn run(browser: Browser, hub: mpsc::UnboundedSender<HubMessage>) {
    let (settings, seen) = watch::channel(browser.load());
    let (mut gate, mut lock): (Option<Gate>, Option<File>) = (None, None);
    let mut shown = Value::Null;
    let mut ticks = interval(Duration::from_millis(500));
    while !hub.is_closed() {
        ticks.tick().await;
        let access = browser.load();
        let wanted = access.at();
        settings.send_if_modified(|old| {
            let changed = *old != access;
            old.clone_from(&access);
            changed
        });
        if gate.as_ref().is_some_and(|gate| Some(&gate.at) != wanted.as_ref())
            && let Some(old) = gate.take()
        {
            old.close().await;
        }
        if wanted.is_none() {
            lock = None;
        }
        if let Some(at) = wanted.clone().filter(|_| gate.is_none()) {
            if lock.is_none() {
                lock = attend(&browser.dir, "browser-door.lock");
            }
            if lock.is_some() {
                let opened = open(&browser, at.clone(), seen.clone(), hub.clone()).await;
                let error = opened.as_ref().err().map(|e| format!("{e:#}"));
                gate = opened.ok();
                let status = json!({"address": at.0, "port": at.1, "error": error});
                if status != browser.status()
                    && let Err(e) = write_private(&browser.dir, STATUS, &status.to_string())
                {
                    tracing::warn!("Status of the web access not saved: {e:#}");
                }
            }
        }
        let error = wanted.and_then(|_| browser.status()["error"].as_str().map(str::to_owned));
        let view = view(&access, error);
        if view != shown {
            shown = view.clone();
            if hub.send(HubMessage::Browser(view)).is_err() {
                break;
            }
        }
    }
    if let Some(gate) = gate {
        gate.close().await;
    }
}

/// What the window shows. Neither password nor checksums.
fn view(access: &Access, error: Option<String>) -> Value {
    json!({"on": access.on, "address": access.address, "port": access.port, "names": access.names,
           "user": access.login.as_ref().map(|login| &login.user), "error": error, "open": access.is_open(),
           "addresses": addresses(), "urls": if access.on { access.urls() } else { Vec::new() }})
}

async fn open(
    browser: &Browser,
    at: (String, u16),
    access: watch::Receiver<Access>,
    hub: mpsc::UnboundedSender<HubMessage>,
) -> Result<Gate> {
    let address: IpAddr = at.0.parse()?;
    let bound = TcpListener::bind(SocketAddr::new(address, at.1)).await;
    let listener = bound.map_err(|e| anyhow::anyhow!(human!("remote.not_listening", reason = e)))?;
    let (_open, closed) = watch::channel(());
    let own_name = gethostname::gethostname().to_string_lossy().into_owned().into();
    let door =
        Door { hub, browser: browser.clone(), access, closed, own_name, guesses: Arc::new(Semaphore::new(4)) };
    let inside = Router::new()
        .route("/", get(newest_room))
        .route("/r/{room}/", get(page))
        .route("/r/{room}/session", get(session))
        .route("/r/{room}/ws", get(room))
        .route("/r/{room}/image", post(add_image).layer(DefaultBodyLimit::max(MAX_BYTES + 1)))
        .route("/r/{room}/image/{image}", get(image))
        .layer(middleware::from_fn_with_state(door.clone(), signed_in));
    let app = Router::new()
        .route("/login", get(login_page).post(sign_in).layer(DefaultBodyLimit::max(8 * 1024)))
        .route("/logout", post(sign_out))
        .merge(crate::web::assets())
        .merge(inside)
        .layer(middleware::from_fn_with_state(door.clone(), guard))
        .with_state(door);
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("Web access ended: {e}");
        }
    });
    tracing::info!("Open for browsers at {address} port {}", at.1);
    Ok(Gate { at, task, _open })
}

#[derive(Clone)]
struct Door {
    /// Of the room that takes care of the door. The settings are the same in all of them.
    hub: mpsc::UnboundedSender<HubMessage>,
    browser: Browser,
    access: watch::Receiver<Access>,
    /// Ends with an error as soon as the door closes.
    closed: watch::Receiver<()>,
    own_name: Arc<str>,
    /// How many may be tried at the same time.
    guesses: Arc<Semaphore>,
}

impl Door {
    fn lets_in(&self, headers: &HeaderMap) -> bool {
        self.access.borrow().lets_in(session_of(headers).as_deref())
    }

    /// Returns when this browser may no longer be connected.
    async fn until_unwanted(&self, session: Option<String>) {
        let (mut access, mut closed) = (self.access.clone(), self.closed.clone());
        tokio::select! {
            _ = access.wait_for(|access| !access.lets_in(session.as_deref())) => {}
            // Nothing is ever sent.
            _ = closed.changed() => {}
        }
    }

    async fn room(&self, id: &str) -> Option<Control> {
        self.browser.rooms.room(id).await
    }
}

/// Checksum of the token in the cookie.
fn session_of(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok());
    let mut pairs = cookies.flat_map(|line| line.split(';')).filter_map(|pair| pair.trim().split_once('='));
    pairs.find(|(name, _)| *name == COOKIE).map(|(_, token)| checksum(token.as_bytes()))
}

/// Rejects what a foreign website sends through the browser, also with names that it has pointed to this computer.
async fn guard(State(door): State<Door>, request: Request, next: Next) -> Response {
    // A connection may outlive the door it came through.
    if door.closed.has_changed().is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let headers = request.headers();
    let text = |name| headers.get(name).map(|v: &HeaderValue| v.to_str().unwrap_or("invalid"));
    let host = text(header::HOST).unwrap_or_default();
    let names = door.access.borrow().names.clone();
    if !is_ours(name_of(host), &door.own_name, &names) {
        return (StatusCode::FORBIDDEN, human!("browser.unknown_name", name = name_of(host))).into_response();
    }
    let from_here = |origin: &str| {
        let origin = origin.split_once("://").map_or("", |(_, rest)| rest);
        origin.eq_ignore_ascii_case(host) || is_listed(name_of(origin), &names)
    };
    if !text(header::ORIGIN).is_none_or(from_here) {
        return StatusCode::FORBIDDEN.into_response();
    }
    crate::web::with_headers(next.run(request).await)
}

/// Everything behind this needs a session, if there is a login.
async fn signed_in(State(door): State<Door>, request: Request, next: Next) -> Response {
    if door.lets_in(request.headers()) {
        return next.run(request).await;
    }
    // Only pages lead to the login. Everything else is asked for by a page that is already there.
    let path = request.uri().path();
    if path.ends_with('/') {
        return Redirect::to(&format!("/login?next={}", encoded(path))).into_response();
    }
    StatusCode::UNAUTHORIZED.into_response()
}

async fn login_page(State(door): State<Door>, headers: HeaderMap) -> Response {
    if door.lets_in(&headers) {
        return Redirect::to("/").into_response();
    }
    crate::web::dressed(&door.hub, include_str!("../ui/login.html")).await
}

#[derive(Deserialize)]
struct Attempt {
    user: String,
    password: String,
}

async fn sign_in(State(door): State<Door>, Json(it): Json<Attempt>) -> Response {
    let Ok(_place) = door.guesses.acquire().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if it.password.chars().count() > LONGEST_LOGIN {
        return StatusCode::FORBIDDEN.into_response();
    }
    let browser = door.browser.clone();
    let token = tokio::task::spawn_blocking(move || browser.sign_in(&it.user, &it.password)).await;
    match token.map_err(anyhow::Error::from).flatten() {
        Ok(Some(token)) => {
            // The door only learns of it with its next look at the disk, and the browser goes on right away.
            let (mut access, hash) = (door.access.clone(), checksum(token.as_bytes()));
            let known = access.wait_for(|access| access.lets_in(Some(&hash)));
            let _ = timeout(Duration::from_secs(5), known).await;
            (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie(&token, SESSION_LASTS))]).into_response()
        }
        Ok(None) => {
            // Keeps its place, so that guessing gets no faster with more connections.
            sleep(Duration::from_secs(1)).await;
            StatusCode::FORBIDDEN.into_response()
        }
        Err(e) => {
            tracing::error!("Not signed in: {e:#}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn cookie(token: &str, lasts: Duration) -> String {
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}", lasts.as_secs())
}

async fn sign_out(State(door): State<Door>, headers: HeaderMap) -> Response {
    if let Some(hash) = session_of(&headers)
        && let Err(e) = door.browser.sign_out(&hash)
    {
        tracing::error!("Not signed out: {e:#}");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie("", Duration::ZERO))]).into_response()
}

/// Leads to the room that was used last and runs.
async fn newest_room(State(door): State<Door>) -> Response {
    let running = door.browser.rooms.rooms().await;
    let used = crate::store::used_rooms(&door.browser.dir.join("konklave.db")).unwrap_or_default();
    let place = |control: &Control| used.iter().position(|path| control.project.as_path() == Path::new(path));
    let newest = running.iter().min_by_key(|(_, control)| place(control).unwrap_or(usize::MAX));
    match newest {
        Some((id, _)) => Redirect::to(&format!("/r/{}/", encoded(id))).into_response(),
        None => (StatusCode::NOT_FOUND, human!("browser.no_room")).into_response(),
    }
}

/// The page of the room itself, which carries its language and colors.
async fn page(State(door): State<Door>, UrlPath(id): UrlPath<String>) -> Response {
    if door.room(&id).await.is_none() {
        return (StatusCode::NOT_FOUND, human!("browser.no_room")).into_response();
    }
    from_room(&door, &id, "GET", "/", &[]).await
}

/// Tells a page that lost its connection whether it still has a session.
async fn session() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn room(
    State(door): State<Door>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(control) = door.room(&id).await else { return StatusCode::NOT_FOUND.into_response() };
    let session = session_of(&headers);
    upgrade.max_message_size(LONGEST_MESSAGE).on_upgrade(move |socket| async move {
        tokio::select! {
            () = door.until_unwanted(session) => {}
            passed = pass_on(socket, &control) => if let Err(e) = passed {
                tracing::debug!("Connection of a browser ended: {e:#}");
            },
        }
    })
}

async fn pass_on(browser: WebSocket, control: &Control) -> Result<()> {
    let (room, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/ws", control.port)).await?;
    let (mut to_room, mut from_room) = room.split();
    let (mut to_browser, mut from_browser) = browser.split();
    // The page introduces itself as in the window. Here the session has already spoken for it.
    timeout(Duration::from_secs(10), from_browser.next()).await?.context("no greeting")??;
    to_room.send(tungstenite::Message::text(json!({"window": control.secret}).to_string())).await?;
    let (mut ping, mut heard) = (interval(PING), Instant::now());
    loop {
        tokio::select! {
            message = from_room.next() => match message {
                Some(Ok(tungstenite::Message::Text(text))) => {
                    to_browser.send(Message::Text(text.as_str().into())).await?;
                }
                Some(Ok(tungstenite::Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
            },
            message = from_browser.next() => match message {
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(message)) => {
                    heard = Instant::now();
                    if let Message::Text(text) = message {
                        to_room.send(tungstenite::Message::text(text.as_str())).await?;
                    }
                }
                Some(Err(e)) => return Err(e.into()),
            },
            // Browsers answer by themselves. It also keeps the connection open through a proxy.
            _ = ping.tick() => {
                if heard.elapsed() > PING * 3 {
                    return Ok(());
                }
                to_browser.send(Message::Ping(Bytes::new())).await?;
            }
        }
    }
}

async fn image(State(door): State<Door>, UrlPath((room, image)): UrlPath<(String, String)>) -> Response {
    if !image.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    from_room(&door, &room, "GET", &format!("/image/{image}"), &[]).await
}

async fn add_image(State(door): State<Door>, UrlPath(room): UrlPath<String>, body: Bytes) -> Response {
    from_room(&door, &room, "POST", "/image", &body).await
}

async fn from_room(door: &Door, room: &str, method: &str, path: &str, body: &[u8]) -> Response {
    let Some(control) = door.room(room).await else { return StatusCode::NOT_FOUND.into_response() };
    crate::remote::answer_of(&control, method, path, body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser(name: &str) -> Browser {
        let dir = std::env::temp_dir().join(format!("konklave-browser-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        Browser::new(dir.clone(), Remote::new(dir.clone(), dir.join("controls")))
    }

    #[test]
    fn off_at_first_and_then_for_all_addresses() {
        let browser = browser("off");
        let access = browser.load();
        assert!(!access.on && !access.lets_in(None) && browser.url_of("x").is_none());
        assert_eq!((&*access.address, access.port), ("0.0.0.0", PORT));
        for (address, port, names) in [("nowhere", PORT, ""), (ADDRESS, 80, ""), (ADDRESS, PORT, "a/b")] {
            assert!(browser.set(true, address, port, names).is_err(), "{address} {port} {names}");
        }
        browser.set(true, ADDRESS, PORT, "").unwrap();
        assert!(browser.load().is_open() && browser.load().lets_in(None));
        assert_eq!(browser.url_of("ä-1").unwrap(), "http://127.0.0.1:7480/r/%C3%A4-1/");
        browser.set(true, "127.0.0.1", PORT, "").unwrap();
        assert!(!browser.load().is_open());
        // Damaged settings close the door instead of opening it for everybody.
        fs::write(browser.dir.join(FILE), "{").unwrap();
        assert!(!browser.load().lets_in(None));
        fs::remove_dir_all(&browser.dir).unwrap();
    }

    #[test]
    fn only_the_right_name_and_password_make_a_session() {
        let browser = browser("login");
        browser.set(true, ADDRESS, PORT, "").unwrap();
        assert!(browser.set_login("", "secret").is_err() && browser.set_login("ann", "").is_err());
        browser.set_login(" ann ", "secret").unwrap();
        assert!(!browser.load().lets_in(None) && !browser.load().is_open());
        assert!(browser.sign_in("ann", "wrong").unwrap().is_none());
        assert!(browser.sign_in("bob", "secret").unwrap().is_none());
        let token = browser.sign_in("ann", "secret").unwrap().unwrap();
        let hash = checksum(token.as_bytes());
        assert!(browser.load().lets_in(Some(&hash)) && !browser.load().lets_in(Some("x")));
        let text = fs::read_to_string(browser.dir.join(FILE)).unwrap();
        assert!(!text.contains("secret") && !text.contains(&token), "{text}");
        assert!(!view(&browser.load(), None).to_string().contains(&hash));

        // Another name keeps the password, and every change ends the sessions.
        browser.set_login("eve", "").unwrap();
        assert!(!browser.load().lets_in(Some(&hash)));
        let token = browser.sign_in("eve", "secret").unwrap().unwrap();
        browser.sign_out(&checksum(token.as_bytes())).unwrap();
        assert!(!browser.load().lets_in(Some(&checksum(token.as_bytes()))));
        // Without both, nobody is asked any more.
        browser.set_login("", "").unwrap();
        assert!(browser.load().lets_in(None) && browser.sign_in("", "").unwrap().is_none());
        fs::remove_dir_all(&browser.dir).unwrap();
    }

    #[test]
    fn a_name_that_somebody_else_could_own_is_refused() {
        let names = "konklave.example.org:443 other";
        for ours in ["127.0.0.1", "192.168.1.5", "::1", "localhost", "desk", "DESK.local", "konklave.example.org"]
        {
            assert!(is_ours(ours, "desk", names), "{ours}");
        }
        for foreign in ["", "evil.example", "desk.evil.example", "127.0.0.1.evil.example", "example.org"] {
            assert!(!is_ours(foreign, "desk", names), "{foreign}");
        }
        assert_eq!((name_of("[::1]:7480"), name_of("desk:7480"), name_of("desk")), ("::1", "desk", "desk"));
    }
}
