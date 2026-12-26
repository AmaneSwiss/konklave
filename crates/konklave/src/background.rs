//! Running without a terminal, and reaching a Konklave that already runs a room.

use crate::logs;
use anyhow::{Context, Result, bail};
use konklave_adapters::private_dir;
use konklave_core::human;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// How a later start reaches the Konklave that runs a room. Lies in a folder that only the human can read.
#[derive(Serialize, Deserialize)]
pub struct Control {
    pub port: u16,
    pub secret: String,
    /// Of the room. Empty in files of older versions, like the next one.
    #[serde(default)]
    pub project: PathBuf,
    #[serde(default)]
    pub data_dir: PathBuf,
}

impl Control {
    pub fn write(&self, file: &Path) -> Result<()> {
        private_dir(file.parent().context("no folder")?)?;
        Ok(fs::write(file, serde_json::to_string(self)?)?)
    }

    pub fn read(file: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(file).ok()?).ok()
    }

    /// Asks the running Konklave to `open` its window or to `stop`.
    pub async fn ask(&self, action: &str) -> Result<()> {
        match self.request("POST", &format!("/control/{action}"), &[]).await {
            Ok((204, ..)) => Ok(()),
            _ => bail!(human!("start.no_answer")),
        }
    }

    /// Asks its web server for something. Returns status, content type and body.
    pub async fn request(&self, method: &str, path: &str, body: &[u8]) -> Result<(u16, String, Vec<u8>)> {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            self.secret,
            body.len()
        );
        let talk = async {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?;
            stream.write_all(head.as_bytes()).await?;
            stream.write_all(body).await?;
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).await?;
            anyhow::Ok(answer)
        };
        let answer = timeout(Duration::from_secs(10), talk).await??;
        let end = answer.windows(4).position(|w| w == b"\r\n\r\n").context("no answer")?;
        let head = String::from_utf8_lossy(&answer[..end]);
        let status = head.split(' ').nth(1).and_then(|code| code.parse().ok()).context("no status")?;
        let field = |line: &str| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-type").then(|| value.trim().to_owned())
        };
        let kind = head.lines().find_map(field).unwrap_or_default();
        Ok((status, kind, answer[end + 4..].to_vec()))
    }
}

/// Starts this program once more, with the same arguments, but without a terminal. `log` receives its
/// messages if the system keeps none. `folder`: of the room, if the arguments do not name it.
pub fn detach(log: &Path, window: bool, folder: Option<&Path>) -> Result<Child> {
    let own = ["--background", "--no-daemon", "--detached", "--no-update", "--no-open"];
    let mut command = Command::new(std::env::current_exe()?);
    // In front, because after a "--" they would be folders.
    command.args(["--detached", "--no-update"]);
    if !window {
        command.arg("--no-open");
    }
    command.args(folder);
    command.args(std::env::args_os().skip(1).filter(|arg| !own.iter().any(|flag| arg == flag)));
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(messages(log)?);
    apart(&mut command);
    Ok(command.spawn()?)
}

/// Starts the program anew, after this one has let go of the room. `log`: this one runs without a terminal, and
/// so will the new one. Open windows find the new one by themselves, so it opens none. `folder`: as with [`detach`].
pub fn relaunch(program: &Path, log: Option<&Path>, folder: Option<&Path>) -> Result<()> {
    let Some(log) = log else { return crate::update::restart(program, &["--no-open"], folder) };
    let mut command = Command::new(program);
    command.arg("--no-open").args(folder).args(std::env::args_os().skip(1).filter(|arg| arg != "--no-open"));
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(messages(log)?);
    apart(&mut command);
    command.spawn()?;
    Ok(())
}

fn messages(file: &Path) -> Result<Stdio> {
    if logs::kept_by_system() {
        return Ok(Stdio::null());
    }
    Ok(fs::OpenOptions::new().create(true).append(true).open(file)?.into())
}

/// Keeps a new process apart from the terminal of this one.
fn apart(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A console without a window, which the models inherit, and a group of its own: Ctrl+C in the terminal of
        // the human does not reach it.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        keep_output();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

/// Windows hands every inheritable handle to a new process, not only the three it is told to use. A script that
/// reads our output would then wait for the process in the background instead of for us.
#[cfg(windows)]
fn keep_output() {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::raw::HANDLE;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: HANDLE, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    let handles =
        [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()];
    for handle in handles {
        // SAFETY: Only changes a flag of a handle of this process. An invalid handle is reported as an error.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}
