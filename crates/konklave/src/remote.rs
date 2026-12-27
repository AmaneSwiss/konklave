//! The way in for the app on a phone. Off unless the human switches it on.
//!
//! The web server of a room only listens on 127.0.0.1 and stays that way. This is a door of its own in front of it:
//! encrypted, and only for devices that the human has paired. There is one address and one port for all rooms. Every
//! room is a program of its own, so the first one to find the door unattended takes care of it and passes everything
//! on to the room that is meant. When it ends, another one takes over.
//!
//! Settings and devices are in a file that only the human can read, not in the database. Of the tokens and codes it only
//! holds checksums.

use crate::background::Control;
use crate::hub::{HubMessage, random_token};
use anyhow::{Context, Result, bail};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use konklave_adapters::{MAX_BYTES, write_private};
use konklave_core::human;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, TryLockError};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval, sleep, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::server::TlsStream;
use tokio_tungstenite::tungstenite;

const FILE: &str = "remote.json";
const CERTIFICATE: &str = "remote-cert.pem";
const KEY: &str = "remote-key.pem";
pub const PORT: u16 = 7483;
/// How long a code for pairing works.
const CODE_LASTS: Duration = Duration::from_secs(10 * 60);
/// A phone notices by this that the connection still stands. Messages of its own would keep it awake.
pub const PING: Duration = Duration::from_secs(50);
/// Connections at the same time, those of strangers included.
const CONNECTIONS: usize = 128;
/// What a phone sends besides images is typed text.
pub const LONGEST_MESSAGE: usize = 1 << 20;
const LONGEST_NAME: usize = 60;

/// A phone that may come in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// Chosen by the app, so that pairing it again replaces the old entry.
    pub id: String,
    pub name: String,
    /// Checksum of its token.
    hash: String,
    pub paired_at: u64,
    #[serde(default)]
    pub seen_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pairing {
    /// Checksum of the code.
    hash: String,
    until: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sharing {
    pub on: bool,
    /// Address of this computer to listen on. `0.0.0.0`: all of them.
    pub address: String,
    pub port: u16,
    /// Under which the phone reaches this computer from elsewhere, for example through a VPN. May be empty, and may
    /// name another port.
    pub public: String,
    devices: Vec<Device>,
    pairing: Option<Pairing>,
}

impl Default for Sharing {
    fn default() -> Self {
        Sharing {
            on: false,
            address: "0.0.0.0".into(),
            port: PORT,
            public: String::new(),
            devices: Vec::new(),
            pairing: None,
        }
    }
}

impl Sharing {
    fn device(&self, token: &str) -> Option<&Device> {
        let hash = checksum(token.as_bytes());
        self.devices.iter().find(|d| d.hash == hash)
    }
}

/// Everything about sharing that is on the disk. All rooms use the same files.
#[derive(Clone)]
pub struct Remote {
    dir: PathBuf,
    /// Where the running rooms leave how to reach them.
    controls: PathBuf,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub fn checksum(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// `host`, `host:port` or `[v6]:port`, without anything that would mean something else in a link.
fn is_host(text: &str) -> bool {
    text.len() <= 253 && text.chars().all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c))
}

impl Remote {
    pub fn new(dir: PathBuf, controls: PathBuf) -> Self {
        Remote { dir, controls }
    }

    pub fn load(&self) -> Sharing {
        let Ok(text) = fs::read(self.dir.join(FILE)) else { return Sharing::default() };
        serde_json::from_slice(&text).inspect_err(|e| tracing::warn!("{FILE} unreadable: {e}")).unwrap_or_default()
    }

    /// Changes the settings, one room at a time.
    fn update<T>(&self, change: impl FnOnce(&mut Sharing) -> Result<T>) -> Result<T> {
        let lock = File::create(self.dir.join("remote.lock"))?;
        lock.lock()?;
        let mut sharing = self.load();
        let result = change(&mut sharing)?;
        let new = write_private(&self.dir, &format!("{FILE}.new"), &serde_json::to_string(&sharing)?)?;
        fs::rename(new, self.dir.join(FILE))?;
        Ok(result)
    }

    pub fn set(&self, on: bool, address: &str, port: u16, public: &str) -> Result<()> {
        let (address, public) = (address.trim(), public.trim());
        if address.parse::<IpAddr>().is_err() {
            bail!(human!("remote.bad_address"));
        }
        if port < 1024 {
            bail!(human!("remote.bad_port"));
        }
        if !is_host(public) {
            bail!(human!("remote.bad_public"));
        }
        self.update(|sharing| {
            (sharing.on, sharing.port) = (on, port);
            (sharing.address, sharing.public) = (address.to_owned(), public.to_owned());
            if !on {
                sharing.pairing = None;
            }
            Ok(())
        })
    }

    pub fn forget(&self, id: &str) -> Result<()> {
        self.update(|sharing| {
            sharing.devices.retain(|d| d.id != id);
            Ok(())
        })
    }

    /// A link with a code that lets one device in, and the same as a QR code: one string of `0` and `1` per line.
    pub fn invite(&self) -> Result<Value> {
        let sharing = self.load();
        if !sharing.on {
            bail!(human!("remote.off"));
        }
        let (_, _, fingerprint) = self.certificate()?;
        let code = random_token()?;
        let until = now() + CODE_LASTS.as_millis() as u64;
        self.update(|sharing| {
            sharing.pairing = Some(Pairing { hash: checksum(code.as_bytes()), until });
            Ok(())
        })?;
        let mut link =
            format!("konklave://pair?n={}&p={}&f={fingerprint}&c={code}", encoded(&host_name()), sharing.port);
        for host in hosts(&sharing) {
            link += &format!("&h={}", encoded(&host));
        }
        let code = qrcodegen::QrCode::encode_text(&link, qrcodegen::QrCodeEcc::Low).context("QR code")?;
        let line = |y| (0..code.size()).map(|x| if code.get_module(x, y) { '1' } else { '0' }).collect::<String>();
        let lines: Vec<String> = (0..code.size()).map(line).collect();
        Ok(json!({"type": "pairing", "link": link, "code": lines, "until": until}))
    }

    /// Lets a device in that knows the code, once. Returns its token.
    fn pair(&self, code: &str, id: &str, name: &str) -> Result<Option<String>> {
        let hash = checksum(code.as_bytes());
        // Without writing: strangers may try as often as they like.
        let fits = |s: &Sharing| s.on && s.pairing.as_ref().is_some_and(|p| p.hash == hash && p.until > now());
        if !fits(&self.load()) {
            return Ok(None);
        }
        self.update(|sharing| {
            if !fits(sharing) {
                return Ok(None);
            }
            sharing.pairing = None;
            let token = random_token()?;
            sharing.devices.retain(|d| d.id != id);
            sharing.devices.push(Device {
                id: id.to_owned(),
                name: name.to_owned(),
                hash: checksum(token.as_bytes()),
                paired_at: now(),
                seen_at: now(),
            });
            Ok(Some(token))
        })
    }

    fn seen(&self, id: &str) {
        let noted = self.update(|sharing| {
            sharing.devices.iter_mut().filter(|d| d.id == id).for_each(|d| d.seen_at = now());
            Ok(())
        });
        if let Err(e) = noted {
            tracing::warn!("Device not noted: {e:#}");
        }
    }

    /// The certificate of this computer, its key and its fingerprint. The app knows the fingerprint from the QR code, so
    /// it needs no authority that vouches for it.
    fn certificate(&self) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>, String)> {
        let lock = File::create(self.dir.join("remote-cert.lock"))?;
        lock.lock()?;
        let (file, key) = (self.dir.join(CERTIFICATE), self.dir.join(KEY));
        if !file.is_file() || !key.is_file() {
            let made = rcgen::generate_simple_self_signed(vec!["konklave".to_owned()])?;
            write_private(&self.dir, KEY, &made.signing_key.serialize_pem())?;
            write_private(&self.dir, CERTIFICATE, &made.cert.pem())?;
        }
        let certificate =
            CertificateDer::from_pem_file(&file).map_err(|e| anyhow::anyhow!("{CERTIFICATE}: {e}"))?;
        let key = PrivateKeyDer::from_pem_file(&key).map_err(|e| anyhow::anyhow!("{KEY}: {e}"))?;
        let fingerprint = checksum(&certificate);
        Ok((certificate, key, fingerprint))
    }

    fn acceptor(&self) -> Result<TlsAcceptor> {
        let (certificate, key, _) = self.certificate()?;
        // Deprecated only because it lacks post-quantum algorithms, which Android does not offer either. The other one
        // does not compile with Zig for all targets.
        #[allow(deprecated)]
        let provider = Arc::new(ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    /// The rooms that run right now, by the name of their folder at Konklave.
    pub async fn rooms(&self) -> Vec<(String, Control)> {
        let files = fs::read_dir(&self.controls).into_iter().flatten().flatten();
        let mut rooms = Vec::new();
        for file in files {
            let name = file.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json").filter(|id| !id.ends_with(".restart")) else { continue };
            // Another data folder is another Konklave, with devices of its own.
            let own = |c: &Control| c.data_dir == self.dir && !c.project.as_os_str().is_empty();
            let Some(control) = Control::read(&file.path()).filter(own) else { continue };
            // One that crashed has left its file behind.
            let there = timeout(Duration::from_millis(500), TcpStream::connect(("127.0.0.1", control.port))).await;
            if matches!(there, Ok(Ok(_))) {
                rooms.push((id.to_owned(), control));
            }
        }
        rooms.sort_by(|a, b| a.0.cmp(&b.0));
        rooms
    }

    pub async fn room(&self, id: &str) -> Option<Control> {
        self.rooms().await.into_iter().find(|(known, _)| known == id).map(|(_, control)| control)
    }
}

fn host_name() -> String {
    gethostname::gethostname().to_string_lossy().chars().take(LONGEST_NAME).collect()
}

/// For a value in a link.
fn encoded(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    text.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Addresses of this computer that others can reach, the one it uses itself first.
pub fn addresses() -> Vec<IpAddr> {
    let reachable = |ip: &IpAddr| match ip {
        IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_link_local(),
        IpAddr::V6(ip) => !ip.is_loopback() && (ip.segments()[0] & 0xffc0) != 0xfe80,
    };
    let mut all: Vec<IpAddr> = if_addrs::get_if_addrs().unwrap_or_default().iter().map(|i| i.ip()).collect();
    all.retain(reachable);
    // Sends nothing: only asks which address would be used.
    let probe = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("192.0.2.1:9").and_then(|()| s.local_addr()));
    let first = probe.ok().map(|a| a.ip());
    all.sort_by_key(|ip| (Some(*ip) != first, ip.is_ipv6(), *ip));
    all.dedup();
    all
}

/// Where the phone should look for this computer, the most likely one first.
fn hosts(sharing: &Sharing) -> Vec<String> {
    let listen = sharing.address.parse::<IpAddr>().ok();
    let own = match listen {
        Some(ip) if !ip.is_unspecified() => vec![ip],
        // More would only make the QR code hard to read.
        all => {
            addresses().into_iter().filter(|ip| all.is_some_and(|a| a.is_ipv6()) || ip.is_ipv4()).take(3).collect()
        }
    };
    let written = |ip: IpAddr| if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
    own.into_iter().map(written).chain((!sharing.public.is_empty()).then(|| sharing.public.clone())).collect()
}

// ---- The door ------------------------------------------------------------------------------------

/// This program takes care of the door, for as long as it holds the lock.
struct Gate {
    at: (String, u16),
    tasks: [JoinHandle<()>; 2],
    /// Ends all connections when it is dropped.
    _open: watch::Sender<()>,
}

impl Gate {
    async fn close(self) {
        for task in self.tasks {
            task.abort();
            let _ = task.await;
        }
    }
}

/// Follows the settings: opens the door, closes it, and tells the hub how things are.
pub async fn run(remote: Remote, hub: mpsc::UnboundedSender<HubMessage>) {
    let (settings, seen) = watch::channel(remote.load());
    let (mut gate, mut lock): (Option<Gate>, Option<File>) = (None, None);
    let (mut shown, mut own_error) = (Value::Null, None::<String>);
    let mut ticks = interval(Duration::from_secs(1));
    while !hub.is_closed() {
        ticks.tick().await;
        let sharing = remote.load();
        let wanted = sharing.on.then(|| (sharing.address.clone(), sharing.port));
        settings.send_if_modified(|old| {
            let changed = *old != sharing;
            old.clone_from(&sharing);
            changed
        });
        if gate.as_ref().is_some_and(|gate| Some(&gate.at) != wanted.as_ref())
            && let Some(old) = gate.take()
        {
            old.close().await;
        }
        if wanted.is_none() {
            (lock, own_error) = (None, None);
        }
        if let Some(at) = wanted.filter(|_| gate.is_none()) {
            if lock.is_none() {
                lock = attend(&remote.dir, "remote-door.lock");
            }
            if lock.is_some() {
                let opened = open(&remote, at, seen.clone()).await;
                own_error = opened.as_ref().err().map(|e| format!("{e:#}"));
                gate = opened.ok();
                let status = json!({"error": own_error}).to_string();
                if let Err(e) = write_private(&remote.dir, "remote-status.json", &status) {
                    tracing::warn!("Status of the sharing not saved: {e:#}");
                }
            }
        }
        let error = if lock.is_some() { own_error.clone() } else { error_of_other(&remote.dir) };
        let view = view(&remote, &sharing, error.filter(|_| sharing.on));
        if view != shown {
            shown = view.clone();
            if hub.send(HubMessage::Sharing(view)).is_err() {
                break;
            }
        }
    }
    if let Some(gate) = gate {
        gate.close().await;
    }
}

/// `None`: another room already takes care of the door.
pub fn attend(dir: &Path, lock: &str) -> Option<File> {
    let file = File::create(dir.join(lock)).ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock) => None,
        Err(TryLockError::Error(e)) => {
            tracing::warn!("No lock for the door: {e}");
            None
        }
    }
}

fn error_of_other(dir: &Path) -> Option<String> {
    let status: Value = serde_json::from_slice(&fs::read(dir.join("remote-status.json")).ok()?).ok()?;
    status["error"].as_str().map(str::to_owned)
}

/// What the window shows. No checksums.
fn view(remote: &Remote, sharing: &Sharing, error: Option<String>) -> Value {
    let device = |d: &Device| json!({"id": d.id, "name": d.name, "paired_at": d.paired_at, "seen_at": d.seen_at});
    let fingerprint = sharing.on.then(|| remote.certificate().ok().map(|(_, _, f)| f)).flatten();
    json!({"on": sharing.on, "address": sharing.address, "port": sharing.port, "public": sharing.public,
           "devices": sharing.devices.iter().map(device).collect::<Vec<_>>(), "error": error,
           "fingerprint": fingerprint, "addresses": addresses()})
}

async fn open(remote: &Remote, at: (String, u16), sharing: watch::Receiver<Sharing>) -> Result<Gate> {
    let address: IpAddr = at.0.parse()?;
    let acceptor = remote.acceptor()?;
    let bound = TcpListener::bind(SocketAddr::new(address, at.1)).await;
    let listener = bound.map_err(|e| anyhow::anyhow!(human!("remote.not_listening", reason = e)))?;
    let (_open, closed) = watch::channel(());
    let (tx, incoming) = mpsc::channel(16);
    let door = Door { remote: remote.clone(), sharing, closed };
    let app = Router::new()
        .route("/pair", post(pair))
        .route("/rooms", get(rooms))
        .route("/room/{room}/ws", get(room))
        .route("/room/{room}/image", post(add_image).layer(DefaultBodyLimit::max(MAX_BYTES + 1)))
        .route("/room/{room}/image/{image}", get(image))
        .layer(middleware::from_fn(guard))
        .with_state(door);
    let accepting = tokio::spawn(accept(listener, acceptor, tx));
    let serving = tokio::spawn(async move {
        if let Err(e) = axum::serve(Encrypted { incoming, address: SocketAddr::new(address, 0) }, app).await {
            tracing::error!("Sharing ended: {e}");
        }
    });
    tracing::info!("Shared with paired devices at {address} port {}", at.1);
    Ok(Gate { at, tasks: [accepting, serving], _open })
}

/// Takes connections and encrypts them, each by itself, so that a slow one holds up nobody.
async fn accept(listener: TcpListener, acceptor: TlsAcceptor, ready: mpsc::Sender<Connection>) {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let Ok(place) = places.clone().acquire_owned().await else { return };
        let (stream, from) = match listener.accept().await {
            Ok(connection) => connection,
            Err(e) => {
                tracing::debug!("Connection not accepted: {e}");
                sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (acceptor, ready) = (acceptor.clone(), ready.clone());
        tokio::spawn(async move {
            let _ = stream.set_nodelay(true);
            if let Ok(Ok(stream)) = timeout(Duration::from_secs(10), acceptor.accept(stream)).await {
                let _ = ready.send((Placed { stream, _place: place }, from)).await;
            }
        });
    }
}

type Connection = (Placed, SocketAddr);

/// An encrypted connection that takes one of the places until it ends.
struct Placed {
    stream: TlsStream<TcpStream>,
    _place: tokio::sync::OwnedSemaphorePermit,
}

impl tokio::io::AsyncRead for Placed {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Placed {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

struct Encrypted {
    incoming: mpsc::Receiver<Connection>,
    address: SocketAddr,
}

impl axum::serve::Listener for Encrypted {
    type Io = Placed;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.incoming.recv().await {
            Some(connection) => connection,
            // The door is closing, and this task with it.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.address)
    }
}

// ---- Behind the door -----------------------------------------------------------------------------

#[derive(Clone)]
struct Door {
    remote: Remote,
    sharing: watch::Receiver<Sharing>,
    /// Ends with an error as soon as the door closes.
    closed: watch::Receiver<()>,
}

impl Door {
    fn device(&self, headers: &HeaderMap) -> Option<Device> {
        let token = crate::web::bearer(headers)?;
        self.sharing.borrow().device(token).cloned()
    }

    /// Returns when the device may no longer be connected.
    async fn until_unwanted(&self, device: &Device) {
        let (mut sharing, mut closed) = (self.sharing.clone(), self.closed.clone());
        let gone = |s: &Sharing| !s.on || !s.devices.iter().any(|d| d.id == device.id && d.hash == device.hash);
        tokio::select! {
            _ = sharing.wait_for(gone) => {}
            // Nothing is ever sent.
            _ = closed.changed() => {}
        }
    }
}

/// The app is no website: whatever names one as its origin comes from a browser and has no business here.
async fn guard(request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

#[derive(Deserialize)]
struct Application {
    code: String,
    id: String,
    name: String,
}

async fn pair(State(door): State<Door>, Json(it): Json<Application>) -> Response {
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-';
    if it.id.is_empty() || it.id.len() > 64 || !it.id.chars().all(valid) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let name: String = it.name.chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
    match door.remote.pair(&it.code, &it.id, name.trim()) {
        Ok(Some(token)) => {
            tracing::info!("Paired with “{name}”");
            // The door only learns of it with its next look at the disk, and the app comes back right away.
            let mut sharing = door.sharing.clone();
            let known = sharing.wait_for(|s| s.device(&token).is_some());
            let _ = tokio::time::timeout(Duration::from_secs(5), known).await;
            Json(json!({"token": token, "host": host_name()})).into_response()
        }
        Ok(None) => {
            sleep(Duration::from_secs(1)).await;
            StatusCode::FORBIDDEN.into_response()
        }
        Err(e) => {
            tracing::error!("Not paired: {e:#}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Keeps the app up to date about which rooms run.
async fn rooms(State(door): State<Door>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    let Some(device) = door.device(&headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    door.remote.seen(&device.id);
    upgrade.max_message_size(LONGEST_MESSAGE).on_upgrade(move |mut socket| async move {
        let mut last = None;
        let (mut look, mut ping, mut heard) =
            (interval(Duration::from_secs(2)), interval(PING), Instant::now());
        let unwanted = door.until_unwanted(&device);
        tokio::pin!(unwanted);
        loop {
            tokio::select! {
                () = &mut unwanted => return,
                _ = look.tick() => {
                    let name = |c: &Control| c.project.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let rooms = door.remote.rooms().await;
                    let rooms: Vec<Value> = rooms
                        .iter()
                        .map(|(id, c)| json!({"id": id, "name": name(c), "path": c.project}))
                        .collect();
                    let list = json!({"type": "rooms", "host": host_name(), "version": crate::update::version(),
                                      "rooms": rooms});
                    if last.as_ref() != Some(&list) {
                        if socket.send(Message::Text(list.to_string().into())).await.is_err() {
                            return;
                        }
                        last = Some(list);
                    }
                }
                _ = ping.tick() => {
                    if heard.elapsed() > PING * 3 || socket.send(alive()).await.is_err() {
                        return;
                    }
                }
                message = socket.recv() => match message {
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                    Some(Ok(_)) => heard = Instant::now(),
                },
            }
        }
    })
}

fn alive() -> Message {
    Message::Text(r#"{"type":"ping"}"#.into())
}

/// Connects the app with a room.
async fn room(
    State(door): State<Door>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(device) = door.device(&headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(control) = door.remote.room(&id).await else { return StatusCode::NOT_FOUND.into_response() };
    upgrade.max_message_size(LONGEST_MESSAGE).on_upgrade(move |socket| async move {
        tokio::select! {
            () = door.until_unwanted(&device) => {}
            passed = pass_on(socket, &control, &device) => if let Err(e) = passed {
                tracing::debug!("Connection of “{}” ended: {e:#}", device.name);
            },
        }
    })
}

async fn pass_on(app: WebSocket, control: &Control, device: &Device) -> Result<()> {
    let (room, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/ws", control.port)).await?;
    let (mut to_room, mut from_room) = room.split();
    let (mut to_app, mut from_app) = app.split();
    let hello = json!({"control": control.secret, "device": device.name}).to_string();
    to_room.send(tungstenite::Message::text(hello)).await?;
    let (mut ping, mut heard) = (interval(PING), Instant::now());
    loop {
        tokio::select! {
            message = from_room.next() => match message {
                Some(Ok(tungstenite::Message::Text(text))) => to_app.send(Message::Text(text.as_str().into())).await?,
                Some(Ok(tungstenite::Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
            },
            message = from_app.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    heard = Instant::now();
                    if text.as_str() != r#"{"type":"pong"}"# {
                        to_room.send(tungstenite::Message::text(text.as_str())).await?;
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => heard = Instant::now(),
                Some(Err(e)) => return Err(e.into()),
            },
            _ = ping.tick() => {
                if heard.elapsed() > PING * 3 {
                    return Ok(());
                }
                to_app.send(alive()).await?;
            }
        }
    }
}

async fn image(
    State(door): State<Door>,
    headers: HeaderMap,
    UrlPath((room, image)): UrlPath<(String, String)>,
) -> Response {
    if !image.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    from_room(&door, &headers, &room, "GET", &format!("/image/{image}"), &[]).await
}

async fn add_image(
    State(door): State<Door>,
    headers: HeaderMap,
    UrlPath(room): UrlPath<String>,
    body: Bytes,
) -> Response {
    from_room(&door, &headers, &room, "POST", "/image", &body).await
}

async fn from_room(
    door: &Door,
    headers: &HeaderMap,
    room: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> Response {
    if door.device(headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(control) = door.remote.room(room).await else { return StatusCode::NOT_FOUND.into_response() };
    answer_of(&control, method, path, body).await
}

/// Asks the web server of a room, and passes on what it says.
pub async fn answer_of(control: &Control, method: &str, path: &str, body: &[u8]) -> Response {
    match control.request(method, path, body).await {
        Ok((status, kind, body)) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            (status, [(header::CONTENT_TYPE, kind)], body).into_response()
        }
        Err(e) => {
            tracing::debug!("No answer from the room: {e:#}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str) -> Remote {
        let dir = std::env::temp_dir().join(format!("konklave-remote-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        Remote::new(dir.clone(), dir.join("controls"))
    }

    #[test]
    fn nothing_is_shared_unless_the_human_says_so() {
        let remote = remote("off");
        assert!(!remote.load().on);
        assert!(remote.invite().is_err());
        for (address, port, public) in
            [("nowhere", PORT, ""), ("0.0.0.0", 80, ""), ("0.0.0.0", PORT, "a b&h=evil")]
        {
            assert!(remote.set(true, address, port, public).is_err(), "{address} {port} {public}");
        }
        assert!(!remote.load().on);
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn a_code_lets_one_device_in_once_and_is_stored_nowhere() {
        let remote = remote("pair");
        remote.set(true, "10.0.0.5", 7000, "home.example:8443").unwrap();
        let invitation = remote.invite().unwrap();
        let link = invitation["link"].as_str().unwrap();
        assert!(link.starts_with("konklave://pair?n=") && link.contains("&p=7000&f="), "{link}");
        assert!(link.ends_with("&h=10.0.0.5&h=home.example%3A8443"), "{link}");
        let size = invitation["code"].as_array().unwrap().len();
        assert!(invitation["code"].as_array().unwrap().iter().all(|l| l.as_str().unwrap().len() == size));
        let code = link.split("&c=").nth(1).unwrap().split('&').next().unwrap();

        assert_eq!(remote.pair("wrong", "phone", "Phone").unwrap(), None);
        let token = remote.pair(code, "phone", "Phone").unwrap().unwrap();
        assert_eq!(remote.pair(code, "other", "Other").unwrap(), None, "only once");
        assert_eq!(remote.load().device(&token).unwrap().name, "Phone");
        assert!(remote.load().device("").is_none() && remote.load().device("wrong").is_none());
        let text = fs::read_to_string(remote.dir.join(FILE)).unwrap();
        assert!(!text.contains(&token) && !text.contains(code), "{text}");
        let shown = view(&remote, &remote.load(), None).to_string();
        assert!(shown.contains("Phone") && !shown.contains(&checksum(token.as_bytes())), "{shown}");

        // Pairing again replaces the old token, and a removed device is out.
        let again = remote.invite().unwrap()["link"].as_str().unwrap().to_owned();
        let code = again.split("&c=").nth(1).unwrap().split('&').next().unwrap();
        let second = remote.pair(code, "phone", "Phone").unwrap().unwrap();
        assert!(remote.load().device(&token).is_none() && remote.load().devices.len() == 1);
        remote.forget("phone").unwrap();
        assert!(remote.load().device(&second).is_none());
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn an_old_code_and_one_from_before_switching_off_do_nothing() {
        let remote = remote("late");
        remote.set(true, "0.0.0.0", PORT, "").unwrap();
        let code = |remote: &Remote| {
            let link = remote.invite().unwrap()["link"].as_str().unwrap().to_owned();
            link.split("&c=").nth(1).unwrap().split('&').next().unwrap().to_owned()
        };
        let late = code(&remote);
        remote
            .update(|s| {
                s.pairing.as_mut().unwrap().until = 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(remote.pair(&late, "phone", "Phone").unwrap(), None);
        let off = code(&remote);
        remote.set(false, "0.0.0.0", PORT, "").unwrap();
        remote.set(true, "0.0.0.0", PORT, "").unwrap();
        assert_eq!(remote.pair(&off, "phone", "Phone").unwrap(), None);
        fs::remove_dir_all(&remote.dir).unwrap();
    }

    #[test]
    fn the_certificate_stays_the_same_and_belongs_to_the_human_alone() {
        let remote = remote("cert");
        let first = remote.certificate().unwrap().2;
        assert_eq!((first.len(), &remote.certificate().unwrap().2), (64, &first));
        remote.acceptor().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(remote.dir.join(KEY)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(&remote.dir).unwrap();
    }
}
