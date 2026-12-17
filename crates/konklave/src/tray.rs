//! A symbol in the notification area of Windows and Linux. A Konklave without a terminal is found again there.
//!
//! Windows: a hidden window receives the clicks. Linux: a StatusNotifierItem on the session bus, which KDE, Xfce,
//! Cinnamon and others show, GNOME only with an extension. Where nothing shows such symbols, Konklave runs on
//! without one.

// macOS has no symbol yet, so most of this is unused there.
#![cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

/// What the human asks for at the symbol.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Open,
    /// Brings a window back that slipped off the screen.
    Center,
    Folder,
    /// Switches the start at sign-in on or off.
    Autostart,
    /// Looks for a newer version, or installs the one that was found.
    Update,
    Restart,
    Quit,
}

/// What the menu shows besides its fixed texts.
#[derive(Clone, Default)]
pub struct State {
    pub autostart: bool,
    /// A newer version is there: the text of the entry that installs it.
    pub install: Option<String>,
}

/// Texts of the menu.
pub struct Texts {
    pub open: String,
    pub center: String,
    pub folder: String,
    pub autostart: String,
    pub check_update: String,
    pub restart: String,
    pub quit: String,
}

pub struct Tray {
    /// Shown while the pointer rests on the symbol.
    pub title: String,
    pub texts: Texts,
    pub state: watch::Receiver<State>,
    pub actions: UnboundedSender<Action>,
}

/// A line of the menu. Without an action it separates.
struct Entry {
    label: String,
    action: Option<Action>,
    /// A box that is ticked or not.
    checked: Option<bool>,
}

impl Tray {
    fn entries(&self) -> Vec<Entry> {
        let state = self.state.borrow().clone();
        let entry = |label: &str, action| Entry { label: label.to_owned(), action: Some(action), checked: None };
        let line = || Entry { label: String::new(), action: None, checked: None };
        let texts = &self.texts;
        vec![
            entry(&texts.open, Action::Open),
            entry(&texts.center, Action::Center),
            entry(&texts.folder, Action::Folder),
            line(),
            Entry { checked: Some(state.autostart), ..entry(&texts.autostart, Action::Autostart) },
            entry(state.install.as_deref().unwrap_or(&texts.check_update), Action::Update),
            line(),
            entry(&texts.restart, Action::Restart),
            entry(&texts.quit, Action::Quit),
        ]
    }

    fn ask(&self, action: Action) {
        let _ = self.actions.send(action);
    }
}

#[cfg(any(windows, target_os = "linux"))]
static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Shows the symbol for as long as the program runs. Needs a running tokio runtime.
pub fn show(tray: Tray) {
    #[cfg(any(windows, target_os = "linux"))]
    SHOWN.store(true, std::sync::atomic::Ordering::SeqCst);
    #[cfg(windows)]
    std::thread::spawn(move || windows::run(tray));
    #[cfg(target_os = "linux")]
    tokio::spawn(async move {
        if let Err(e) = linux::run(tray).await {
            tracing::info!("No icon in the notification area: {e}");
        }
    });
    #[cfg(not(any(windows, target_os = "linux")))]
    drop(tray);
}

/// Tells the human something next to the symbol. Does nothing without a symbol.
pub fn notify(text: &str) {
    #[cfg(any(windows, target_os = "linux"))]
    if !SHOWN.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    #[cfg(windows)]
    windows::notify(text);
    // Most desktops bring this program along. Without it, the menu still shows what was found.
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        let mut command = Command::new("notify-send");
        command.args(["--app-name=Konklave", "Konklave", text]);
        let _ = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = text;
}

/// Takes the symbol away. Windows would otherwise keep it until the pointer passes over it.
pub fn hide() {
    #[cfg(windows)]
    windows::hide();
}

/// The symbol: three columns, like the window. `size` pixels wide and high, each as red, green, blue and opacity.
#[cfg(any(windows, target_os = "linux", test))]
fn pixels(size: usize) -> Vec<[u8; 4]> {
    let pixel = |at: usize| {
        // In sixteenths of the size.
        let (x, y) = ((at % size) * 16 / size, (at / size) * 16 / size);
        let column = [1..5, 6..10, 11..15].iter().any(|column| column.contains(&x));
        if column && (2..14).contains(&y) { [214, 122, 72, 255] } else { [0; 4] }
    };
    (0..size * size).map(pixel).collect()
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Action, Tray, pixels};
    use ksni::menu::{CheckmarkItem, StandardItem};
    use ksni::{MenuItem, TrayMethods};

    struct Symbol(Tray);

    impl ksni::Tray for Symbol {
        fn id(&self) -> String {
            "konklave".into()
        }

        fn title(&self) -> String {
            self.0.title.clone()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let icon = |size: usize| {
                let argb = |[red, green, blue, opacity]: [u8; 4]| [opacity, red, green, blue];
                let data = pixels(size).into_iter().flat_map(argb).collect();
                ksni::Icon { width: size as i32, height: size as i32, data }
            };
            vec![icon(22), icon(48)]
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip { title: self.0.title.clone(), ..Default::default() }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.0.ask(Action::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let item = |entry: super::Entry| {
                let Some(action) = entry.action else { return MenuItem::Separator };
                let activate = Box::new(move |symbol: &mut Self| symbol.0.ask(action));
                match entry.checked {
                    Some(checked) => {
                        CheckmarkItem { label: entry.label, checked, activate, ..Default::default() }.into()
                    }
                    None => StandardItem { label: entry.label, activate, ..Default::default() }.into(),
                }
            };
            self.0.entries().into_iter().map(item).collect()
        }
    }

    pub async fn run(tray: Tray) -> Result<(), ksni::Error> {
        let mut state = tray.state.clone();
        // At sign-in, Konklave may run before the desktop shows symbols. Then this one waits for it.
        // Without a name of its own: it would contain the process id, which stays the same when Konklave restarts in a
        // terminal. GNOME then removes the new symbol together with the old one.
        let handle = Symbol(tray).assume_sni_available(true).disable_dbus_name(true).spawn().await?;
        // The desktop keeps a copy of the menu. It has to hear of every change.
        while state.changed().await.is_ok() {
            handle.update(|_| {}).await;
        }
        std::future::pending().await
    }
}

#[cfg(windows)]
mod windows {
    use super::{Action, Tray, pixels};
    use std::ffi::c_void;
    use std::ptr::null;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicIsize, Ordering};

    /// Windows hands out windows, symbols and menus as numbers of the size of a pointer.
    type Handle = isize;
    type Procedure = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;

    #[repr(C)]
    struct WindowClass {
        style: u32,
        procedure: Procedure,
        class_extra: i32,
        window_extra: i32,
        instance: Handle,
        icon: Handle,
        cursor: Handle,
        background: Handle,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Message {
        window: Handle,
        message: u32,
        w: usize,
        l: isize,
        time: u32,
        point: Point,
    }

    #[repr(C)]
    struct IconInfo {
        icon: i32,
        x: u32,
        y: u32,
        mask: Handle,
        color: Handle,
    }

    /// `NOTIFYICONDATAW`.
    #[repr(C)]
    struct NotifyIcon {
        size: u32,
        window: Handle,
        id: u32,
        flags: u32,
        callback: u32,
        icon: Handle,
        tip: [u16; 128],
        state: u32,
        state_mask: u32,
        info: [u16; 256],
        version: u32,
        info_title: [u16; 64],
        info_flags: u32,
        guid: [u32; 4],
        balloon_icon: Handle,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const WindowClass) -> u16;
        fn CreateWindowExW(
            extended: u32,
            class: *const u16,
            name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Handle,
            menu: Handle,
            instance: Handle,
            param: *const c_void,
        ) -> Handle;
        fn DefWindowProcW(window: Handle, message: u32, w: usize, l: isize) -> isize;
        fn GetMessageW(message: *mut Message, window: Handle, first: u32, last: u32) -> i32;
        fn TranslateMessage(message: *const Message) -> i32;
        fn DispatchMessageW(message: *const Message) -> isize;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
        fn CreateIconIndirect(info: *const IconInfo) -> Handle;
        fn CreatePopupMenu() -> Handle;
        fn AppendMenuW(menu: Handle, flags: u32, id: usize, text: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: Handle,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            window: Handle,
            area: *const c_void,
        ) -> i32;
        fn DestroyMenu(menu: Handle) -> i32;
        fn SetForegroundWindow(window: Handle) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *const NotifyIcon) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateBitmap(width: i32, height: i32, planes: u32, bits_per_pixel: u32, bits: *const c_void) -> Handle;
        fn DeleteObject(object: Handle) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Handle;
    }

    /// `WM_APP + 1`: the message by which Windows reports clicks on the symbol.
    const CLICKED: u32 = 0x8001;
    const LEFT_BUTTON_UP: u32 = 0x0202;
    const RIGHT_BUTTON_UP: u32 = 0x0205;
    const ADD: u32 = 0;
    const MODIFY: u32 = 1;
    const DELETE: u32 = 2;
    const SIZE: usize = 32;
    /// Flags of a menu entry.
    const CHECKED: u32 = 0x0008;
    const SEPARATOR: u32 = 0x0800;

    struct Shown {
        tray: Tray,
        icon: Handle,
        /// Windows sends this message when the taskbar starts anew, after a crash of the Explorer or at sign-in.
        taskbar_created: u32,
    }

    static SHOWN: OnceLock<Shown> = OnceLock::new();
    static WINDOW: AtomicIsize = AtomicIsize::new(0);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Copies a text into a field of fixed size and leaves room for the zero at its end.
    fn fill(field: &mut [u16], text: &str) {
        let room = field.len() - 1;
        for (to, from) in field.iter_mut().take(room).zip(text.encode_utf16()) {
            *to = from;
        }
    }

    fn data(window: Handle, shown: &Shown) -> NotifyIcon {
        let mut data = NotifyIcon {
            size: size_of::<NotifyIcon>() as u32,
            window,
            id: 1,
            // Message, symbol and tip are set.
            flags: 1 | 2 | 4,
            callback: CLICKED,
            icon: shown.icon,
            tip: [0; 128],
            state: 0,
            state_mask: 0,
            info: [0; 256],
            version: 0,
            info_title: [0; 64],
            info_flags: 0,
            guid: [0; 4],
            balloon_icon: 0,
        };
        fill(&mut data.tip, &shown.tray.title);
        data
    }

    fn icon() -> Handle {
        let bgra = |[red, green, blue, opacity]: [u8; 4]| [blue, green, red, opacity];
        let color: Vec<u8> = pixels(SIZE).into_iter().flat_map(bgra).collect();
        // The opacity of the colors decides. The mask only has to be there.
        let mask = vec![0u8; SIZE * SIZE / 8];
        let side = SIZE as i32;
        // SAFETY: Both buffers hold as many bytes as the sizes say and live through the calls, which copy them.
        unsafe {
            let color = CreateBitmap(side, side, 1, 32, color.as_ptr().cast());
            let mask = CreateBitmap(side, side, 1, 1, mask.as_ptr().cast());
            let icon = CreateIconIndirect(&IconInfo { icon: 1, x: 0, y: 0, mask, color });
            DeleteObject(color);
            DeleteObject(mask);
            icon
        }
    }

    fn add(window: Handle, shown: &Shown) {
        // SAFETY: The data lives through the call, which copies it.
        if unsafe { Shell_NotifyIconW(ADD, &data(window, shown)) } == 0 {
            // At sign-in the taskbar may not be there yet. It reports when it is.
            tracing::info!("Windows does not accept the icon in the notification area yet");
        }
    }

    fn menu(window: Handle, shown: &Shown) {
        let entries = shown.tray.entries();
        let mut at = Point { x: 0, y: 0 };
        // SAFETY: The texts and the point live through the calls. The menu is destroyed before it is forgotten.
        let chosen = unsafe {
            let menu = CreatePopupMenu();
            for (id, entry) in (1..).zip(&entries) {
                let flags = match (entry.action, entry.checked) {
                    (None, _) => SEPARATOR,
                    (_, Some(true)) => CHECKED,
                    _ => 0,
                };
                AppendMenuW(menu, flags, id, wide(&entry.label).as_ptr());
            }
            GetCursorPos(&mut at);
            // Without this, the menu stays open when the human clicks elsewhere.
            SetForegroundWindow(window);
            // Returns the chosen entry instead of sending it as a message, and takes the right button too.
            let chosen = TrackPopupMenu(menu, 0x0100 | 0x0002, at.x, at.y, 0, window, null());
            DestroyMenu(menu);
            chosen
        };
        let entry = usize::try_from(chosen).ok().and_then(|id| entries.get(id.checked_sub(1)?));
        if let Some(action) = entry.and_then(|entry| entry.action) {
            shown.tray.ask(action);
        }
    }

    unsafe extern "system" fn procedure(window: Handle, message: u32, w: usize, l: isize) -> isize {
        match SHOWN.get() {
            Some(shown) if message == CLICKED => match l as u32 & 0xffff {
                LEFT_BUTTON_UP => shown.tray.ask(Action::Open),
                RIGHT_BUTTON_UP => menu(window, shown),
                _ => {}
            },
            Some(shown) if message == shown.taskbar_created => add(window, shown),
            // SAFETY: Hands on exactly what Windows gave.
            _ => return unsafe { DefWindowProcW(window, message, w, l) },
        }
        0
    }

    /// Runs until the program ends: the window gets its messages only on the thread that made it.
    pub fn run(tray: Tray) {
        let name = wide("KonklaveTray");
        // SAFETY: All pointers point to values that live through the calls. The class and the window stay until the
        // program ends, and so does the procedure.
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = WindowClass {
                style: 0,
                procedure,
                class_extra: 0,
                window_extra: 0,
                instance,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: null(),
                class_name: name.as_ptr(),
            };
            RegisterClassW(&class);
            let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            if SHOWN.set(Shown { tray, icon: icon(), taskbar_created }).is_err() {
                return;
            }
            // Never shown. It has to be a window of the desktop, or it would not hear of a new taskbar.
            let window = CreateWindowExW(0, name.as_ptr(), name.as_ptr(), 0, 0, 0, 0, 0, 0, 0, instance, null());
            let Some(shown) = SHOWN.get().filter(|_| window != 0) else {
                tracing::info!("No icon in the notification area: Windows provides no window");
                return;
            };
            WINDOW.store(window, Ordering::SeqCst);
            add(window, shown);
            let mut message = Message { window: 0, message: 0, w: 0, l: 0, time: 0, point: Point { x: 0, y: 0 } };
            while GetMessageW(&mut message, 0, 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    fn change(message: u32, with: impl FnOnce(&mut NotifyIcon)) {
        let window = WINDOW.load(Ordering::SeqCst);
        if let Some(shown) = SHOWN.get().filter(|_| window != 0) {
            let mut data = data(window, shown);
            with(&mut data);
            // SAFETY: The data lives through the call, which copies it.
            unsafe { Shell_NotifyIconW(message, &data) };
        }
    }

    /// A note that Windows shows next to the symbol and keeps in its list of notifications.
    pub fn notify(text: &str) {
        change(MODIFY, |data| {
            // Also sets the note, with the sign for information.
            data.flags |= 0x10;
            data.info_flags = 1;
            fill(&mut data.info, text);
            fill(&mut data.info_title, "Konklave");
        });
    }

    pub fn hide() {
        change(DELETE, |_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_symbol_has_three_columns_at_every_size() {
        for size in [16, 22, 32, 48] {
            let pixels = pixels(size);
            assert_eq!(pixels.len(), size * size);
            let row = &pixels[size * size / 2..][..size];
            let edges = row.windows(2).filter(|pair| pair[0][3] != pair[1][3]).count();
            assert_eq!(edges, 6, "at {size} pixels");
            assert!(pixels[..size].iter().all(|pixel| pixel[3] == 0), "a margin stays at the top");
        }
    }

    #[test]
    fn the_menu_follows_the_state() {
        let (state, receiver) = watch::channel(State::default());
        let (actions, mut asked) = tokio::sync::mpsc::unbounded_channel();
        let text = |text: &str| text.to_owned();
        let texts = Texts {
            open: text("open"),
            center: text("center"),
            folder: text("folder"),
            autostart: text("autostart"),
            check_update: text("check"),
            restart: text("restart"),
            quit: text("quit"),
        };
        let tray = Tray { title: text("Konklave"), texts, state: receiver, actions };
        let labels = |tray: &Tray| tray.entries().into_iter().map(|entry| entry.label).collect::<Vec<_>>();
        assert_eq!(labels(&tray), ["open", "center", "folder", "", "autostart", "check", "", "restart", "quit"]);
        assert_eq!(tray.entries()[4].checked, Some(false));
        state.send_modify(|state| *state = State { autostart: true, install: Some(text("to 0.9.0")) });
        assert_eq!(tray.entries()[4].checked, Some(true));
        assert_eq!(tray.entries()[5].label, "to 0.9.0");
        assert_eq!(tray.entries()[5].action, Some(Action::Update));
        tray.ask(Action::Restart);
        assert_eq!(asked.try_recv().ok(), Some(Action::Restart));
    }
}
