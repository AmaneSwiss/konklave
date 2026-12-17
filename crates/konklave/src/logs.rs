//! Where messages go: to the terminal, or without one to the log of the operating system. That is the journal on
//! Linux, the unified log on macOS and the event log on Windows. All of it is in English.

use konklave_core::text::in_english;
use std::io::{self, Write};
use std::path::Path;
use tracing::{Level, Metadata};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// The name under which the system lists the messages. macOS takes the one of the program.
#[cfg(not(target_os = "macos"))]
const NAME: &str = "konklave";

/// Longer messages are cut, every system has a limit of its own.
const LONGEST: usize = 30_000;

/// Starts logging. `detached`: this process has no terminal.
pub fn start(detached: bool) {
    let usual = if detached { "warn,konklave=info" } else { "warn" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| usual.into());
    let log = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(!detached);
    if !detached || !system::available() {
        // Without a log of the system, this is the file from `background::detach`.
        return log.with_writer(Log { to_system: false }).init();
    }
    // The system notes time and severity by itself.
    log.without_time().with_level(false).with_writer(Log { to_system: true }).init();
    std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));
}

/// Whether the system keeps the log. Otherwise it needs a file.
pub fn kept_by_system() -> bool {
    system::available()
}

/// Tells the human where to read the messages of a process without a terminal.
pub fn place(file: &Path) -> String {
    if system::available() { system::PLACE.to_owned() } else { file.display().to_string() }
}

struct Log {
    to_system: bool,
}

impl<'a> MakeWriter<'a> for Log {
    type Writer = Entry;

    fn make_writer(&'a self) -> Entry {
        Entry { level: Level::INFO, to_system: self.to_system, text: Vec::new() }
    }

    fn make_writer_for(&'a self, meta: &Metadata<'_>) -> Entry {
        Entry { level: *meta.level(), to_system: self.to_system, text: Vec::new() }
    }
}

/// Collects one message and hands it over as a whole.
struct Entry {
    level: Level,
    to_system: bool,
    text: Vec<u8>,
}

impl Write for Entry {
    fn write(&mut self, part: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(part);
        Ok(part.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let text = in_english(&String::from_utf8_lossy(&self.text));
        if !self.to_system {
            let _ = io::stderr().write_all(text.as_bytes());
            return;
        }
        // A zero byte would end the message early.
        let text = text.trim_end().replace('\0', " ");
        let end = (0..=text.len().min(LONGEST)).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
        let text = &text[..end];
        if !text.is_empty() {
            system::write(self.level, text);
        }
    }
}

/// Severity as a number, the same for the journal and syslog.
#[cfg(unix)]
fn priority(level: Level) -> u8 {
    match level {
        Level::ERROR => 3,
        Level::WARN => 4,
        // macOS only keeps messages in memory below “notice”.
        Level::INFO if cfg!(target_os = "macos") => 5,
        Level::INFO => 6,
        _ => 7,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    use super::{Level, NAME, priority};
    use std::os::unix::net::UnixDatagram;
    use std::path::Path;

    pub const PLACE: &str = "journalctl -t konklave";
    const JOURNAL: &str = "/run/systemd/journal/socket";

    pub fn available() -> bool {
        Path::new(JOURNAL).exists()
    }

    pub fn write(level: Level, text: &str) {
        if let Ok(socket) = UnixDatagram::unbound() {
            let _ = socket.send_to(&entry(level, text), JOURNAL);
        }
    }

    /// The protocol of the journal. The length in front of the message allows line breaks in it.
    pub(super) fn entry(level: Level, text: &str) -> Vec<u8> {
        let mut entry = format!("PRIORITY={}\nSYSLOG_IDENTIFIER={NAME}\nMESSAGE\n", priority(level)).into_bytes();
        entry.extend((text.len() as u64).to_le_bytes());
        entry.extend(text.as_bytes());
        entry.push(b'\n');
        entry
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Level, priority};
    use std::ffi::{CString, c_char, c_int};

    pub const PLACE: &str = r#"log show --last 1h --predicate 'process BEGINSWITH "konklave"'"#;

    unsafe extern "C" {
        fn syslog(priority: c_int, format: *const c_char, ...);
    }

    pub fn available() -> bool {
        true
    }

    /// macOS passes these messages on to its unified log.
    pub fn write(level: Level, text: &str) {
        if let Ok(text) = CString::new(text) {
            // SAFETY: Both texts end with a zero byte and live until the call returns. The format takes one text.
            unsafe { syslog(c_int::from(priority(level)), c"%s".as_ptr(), text.as_ptr()) };
        }
    }
}

#[cfg(windows)]
mod system {
    use super::{Level, NAME};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    pub const PLACE: &str = "eventvwr.msc > Windows > Application > konklave";

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegisterEventSourceW(server: *const u16, source: *const u16) -> isize;
        fn DeregisterEventSource(log: isize) -> i32;
        fn ReportEventW(
            log: isize,
            kind: u16,
            category: u16,
            id: u32,
            user: *mut c_void,
            texts: u16,
            data_size: u32,
            text: *const *const u16,
            data: *mut c_void,
        ) -> i32;
    }

    pub fn available() -> bool {
        true
    }

    /// Only an administrator can register a source. Without that, the event viewer puts a note of its own in front
    /// of the message.
    pub fn write(level: Level, text: &str) {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let kind = match level {
            Level::ERROR => 1,
            Level::WARN => 2,
            _ => 4,
        };
        let (name, text) = (wide(NAME), wide(text));
        // SAFETY: Both texts end with a zero and live until the calls return. The handle is closed once.
        unsafe {
            let log = RegisterEventSourceW(null(), name.as_ptr());
            if log != 0 {
                ReportEventW(log, kind, 0, 1, null_mut(), 1, 0, &text.as_ptr(), null_mut());
                DeregisterEventSource(log);
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_journal_gets_severity_and_line_breaks() {
        let expected = b"PRIORITY=4\nSYSLOG_IDENTIFIER=konklave\nMESSAGE\n\x03\0\0\0\0\0\0\0a\nb\n";
        assert_eq!(system::entry(Level::WARN, "a\nb"), expected);
    }
}
