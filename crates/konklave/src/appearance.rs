//! Light or dark, as the operating system has it.
//!
//! The browser is no reliable source. On Linux, Chromium takes this from the GTK theme by default, and a light theme
//! hides from it that the human prefers dark. On every system, a browser that is set to light or dark itself reports
//! that instead. So Konklave asks the system.

use crate::settings::Mode;
use std::sync::atomic::{AtomicU8, Ordering};

/// The preference with the numbers of the portal on Linux.
const UNKNOWN: u8 = 0;
const DARK: u8 = 1;
const LIGHT: u8 = 2;

static PREFERRED: AtomicU8 = AtomicU8::new(UNKNOWN);

/// What the system prefers. [`Mode::System`]: it does not say, so the browser decides.
pub fn system_mode() -> Mode {
    mode(PREFERRED.load(Ordering::Relaxed))
}

fn mode(preferred: u8) -> Mode {
    match preferred {
        DARK => Mode::Dark,
        LIGHT => Mode::Light,
        _ => Mode::System,
    }
}

/// Follows the system for as long as Konklave runs, and calls `changed` after every change.
pub async fn follow(changed: impl Fn() + Send + 'static) {
    let tell = move |preferred| {
        if PREFERRED.swap(preferred, Ordering::Relaxed) != preferred {
            changed();
        }
    };
    #[cfg(target_os = "linux")]
    if let Err(e) = async { linux::follow(&zbus::Connection::session().await?, tell).await }.await {
        tracing::info!("The desktop does not tell whether it is light or dark: {e}");
    }
    #[cfg(target_os = "macos")]
    macos::follow(tell).await;
    #[cfg(windows)]
    std::thread::spawn(move || windows::follow(windows::PLACE, tell));
}

#[cfg(target_os = "linux")]
mod linux {
    use super::UNKNOWN;
    use futures_util::StreamExt;
    use zbus::zvariant::{OwnedValue, Value};

    const NAMESPACE: &str = "org.freedesktop.appearance";
    const KEY: &str = "color-scheme";

    #[zbus::proxy(
        interface = "org.freedesktop.portal.Settings",
        default_service = "org.freedesktop.portal.Desktop",
        default_path = "/org/freedesktop/portal/desktop",
        gen_blocking = false
    )]
    trait Portal {
        fn read(&self, namespace: &str, key: &str) -> zbus::Result<OwnedValue>;

        #[zbus(signal)]
        fn setting_changed(&self, namespace: &str, key: &str, value: Value<'_>) -> zbus::Result<()>;
    }

    pub async fn follow(bus: &zbus::Connection, tell: impl Fn(u8)) -> zbus::Result<()> {
        let portal = PortalProxy::new(bus).await?;
        // Listens before it asks, so that no change gets lost in between.
        let mut changes = portal.receive_setting_changed().await?;
        match portal.read(NAMESPACE, KEY).await {
            Ok(value) => tell(number(&value)),
            Err(e) => tracing::info!("The desktop has no preference for light or dark: {e}"),
        }
        while let Some(change) = changes.next().await {
            let change = change.args()?;
            if change.namespace == NAMESPACE && change.key == KEY {
                tell(number(&change.value));
            }
        }
        Ok(())
    }

    /// The portal wraps its answer in one more value than its message about a change.
    fn number(value: &Value<'_>) -> u8 {
        match value {
            Value::Value(inner) => number(inner),
            Value::U32(number) => u8::try_from(*number).unwrap_or(UNKNOWN),
            _ => UNKNOWN,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::{DARK, LIGHT, mode};
        use super::*;
        use crate::settings::Mode;
        use std::time::Duration;
        use tokio::net::UnixStream;
        use tokio::sync::mpsc::unbounded_channel;
        use tokio::time::timeout;
        use zbus::connection::Builder;
        use zbus::object_server::SignalEmitter;

        struct Desktop;

        #[zbus::interface(name = "org.freedesktop.portal.Settings")]
        impl Desktop {
            fn read(&self, namespace: &str, key: &str) -> OwnedValue {
                assert_eq!((namespace, key), (NAMESPACE, KEY));
                OwnedValue::try_from(Value::new(Value::U32(DARK.into()))).unwrap()
            }

            #[zbus(signal)]
            async fn setting_changed(
                emitter: &SignalEmitter<'_>,
                namespace: &str,
                key: &str,
                value: Value<'_>,
            ) -> zbus::Result<()>;
        }

        #[tokio::test]
        async fn the_preference_is_read_and_followed() {
            let (here, there) = UnixStream::pair().unwrap();
            let path = "/org/freedesktop/portal/desktop";
            let desktop = Builder::unix_stream(there)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .serve_at(path, Desktop)
                .unwrap()
                .build();
            let (desktop, bus) = tokio::try_join!(desktop, Builder::unix_stream(here).p2p().build()).unwrap();
            let (told, mut seen) = unbounded_channel();
            tokio::spawn(async move { follow(&bus, |number| told.send(mode(number)).unwrap()).await });
            let mut next = async || timeout(Duration::from_secs(5), seen.recv()).await.unwrap().unwrap();

            assert_eq!(next().await, Mode::Dark);
            let emitter = SignalEmitter::new(&desktop, path).unwrap();
            for (key, number) in [("accent-color", 1), (KEY, LIGHT), (KEY, UNKNOWN)] {
                Desktop::setting_changed(&emitter, NAMESPACE, key, Value::U32(number.into())).await.unwrap();
            }
            assert_eq!(next().await, Mode::Light, "other settings do not count");
            assert_eq!(next().await, Mode::System);
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{DARK, LIGHT, UNKNOWN};
    use std::time::Duration;
    use tokio::process::Command;

    /// Without Apple's libraries, so that the program can also be built on Linux. Asking starts a program, so it only
    /// happens when the file with the settings has changed.
    pub async fn follow(tell: impl Fn(u8)) {
        let file = std::env::home_dir().unwrap_or_default().join("Library/Preferences/.GlobalPreferences.plist");
        let mut asked_at = None;
        loop {
            let changed_at = std::fs::metadata(&file).and_then(|file| file.modified()).ok();
            if asked_at != Some(changed_at) {
                asked_at = Some(changed_at);
                tell(ask().await);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// The setting only exists while the system is dark.
    pub async fn ask() -> u8 {
        match Command::new("defaults").args(["read", "-g", "AppleInterfaceStyle"]).output().await {
            Ok(answer) if answer.stdout.trim_ascii() == b"Dark" => DARK,
            Ok(_) => LIGHT,
            Err(_) => UNKNOWN,
        }
    }

    #[cfg(test)]
    mod tests {
        #[tokio::test]
        async fn the_system_tells_its_preference() {
            assert_ne!(super::ask().await, super::UNKNOWN);
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::{DARK, LIGHT, UNKNOWN};
    use std::ptr::{null, null_mut};

    /// Where Windows keeps the choice for apps, below the settings of the user.
    pub const PLACE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const NAME: &str = "AppsUseLightTheme";
    const CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const KEY_READ: u32 = 0x2_0019;
    const LAST_SET: u32 = 4;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(key: isize, place: *const u16, options: u32, access: u32, opened: *mut isize) -> i32;
        fn RegQueryValueExW(
            key: isize,
            name: *const u16,
            reserved: *const u32,
            kind: *mut u32,
            data: *mut u32,
            size: *mut u32,
        ) -> i32;
        fn RegNotifyChangeKeyValue(key: isize, below: i32, filter: u32, event: isize, detached: i32) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Waits in a thread of its own: Windows only returns once something has changed.
    pub fn follow(place: &str, tell: impl Fn(u8)) {
        let mut key = 0;
        // SAFETY: the text ends with zero, and `key` outlives the call.
        if unsafe { RegOpenKeyExW(CURRENT_USER, wide(place).as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            return;
        }
        loop {
            tell(read(key));
            // SAFETY: the key is open.
            if unsafe { RegNotifyChangeKeyValue(key, 0, LAST_SET, 0, 0) } != 0 {
                break;
            }
        }
        // SAFETY: nobody uses the key after this.
        unsafe { RegCloseKey(key) };
    }

    fn read(key: isize) -> u8 {
        let (mut light, mut size) = (0, 4);
        // SAFETY: the name ends with zero, and `light` has room for the four bytes that `size` allows.
        let failed =
            unsafe { RegQueryValueExW(key, wide(NAME).as_ptr(), null(), null_mut(), &mut light, &mut size) };
        match (failed, light) {
            (0, 0) => DARK,
            (0, _) => LIGHT,
            _ => UNKNOWN,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::Command;
        use std::sync::mpsc::channel;
        use std::time::Duration;

        #[test]
        fn the_preference_is_read_and_followed() {
            let place = format!(r"Software\Konklave-Test-{}", std::process::id());
            let reg = |args: &[&str]| assert!(Command::new("reg").args(args).output().unwrap().status.success());
            let key = format!(r"HKCU\{place}");
            let set = |light: &str| reg(&["add", &key, "/v", NAME, "/t", "REG_DWORD", "/d", light, "/f"]);
            set("0");
            let (told, seen) = channel();
            let watched = place.clone();
            std::thread::spawn(move || {
                follow(&watched, |preferred| {
                    // Deleting the key is a change too, when nobody listens any more.
                    let _ = told.send(preferred);
                });
            });
            let next = || seen.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(next(), DARK);
            // The thread needs a moment until it waits.
            std::thread::sleep(Duration::from_millis(500));
            set("1");
            assert_eq!(next(), LIGHT);
            reg(&["delete", &key, "/f"]);
        }
    }
}
