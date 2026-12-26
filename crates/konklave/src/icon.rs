//! The symbol of Konklave: models around the human. It is the same as in the app for Android, and drawn here once for
//! the window and the notification area.

/// Where a dot is in a square of 72, how large, and its color.
const DOTS: [(f32, f32, f32, [u8; 3]); 7] = [
    (36.0, 16.0, 5.6, [0xf0, 0x93, 0x6b]),
    (53.32, 26.0, 5.6, [0x5c, 0xc7, 0xba]),
    (53.32, 46.0, 5.6, [0xa3, 0xab, 0xff]),
    (36.0, 56.0, 5.6, [0xe5, 0x8f, 0xce]),
    (18.68, 46.0, 5.6, [0xbc, 0xcb, 0x5c]),
    (18.68, 26.0, 5.6, [0x7f, 0xbd, 0xf0]),
    (36.0, 36.0, 7.0, [0xe4, 0xe7, 0xe4]),
];
const GROUND: [u8; 3] = [0x1d, 0x21, 0x24];
const SIDE: f32 = 72.0;
const CORNER: f32 = 16.0;

pub fn svg() -> String {
    let color = |[red, green, blue]: [u8; 3]| format!("#{red:02x}{green:02x}{blue:02x}");
    let dot = |(x, y, r, fill)| format!(r#"<circle cx="{x}" cy="{y}" r="{r}" fill="{}"/>"#, color(fill));
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{SIDE}" height="{SIDE}" viewBox="0 0 {SIDE} {SIDE}"><rect width="{SIDE}" height="{SIDE}" rx="{CORNER}" fill="{}"/>{}</svg>"#,
        color(GROUND),
        DOTS.map(dot).concat()
    )
}

/// For the notification area, `size` pixels wide and high, each as red, green, blue and opacity. There is little room
/// there, so the dots fill more of the square.
#[cfg(any(windows, target_os = "linux", test))]
pub fn pixels(size: usize) -> Vec<[u8; 4]> {
    const ZOOM: f32 = 1.25;
    /// So many points per pixel and direction decide how much of it is covered.
    const FINE: usize = 4;
    let (middle, half) = (SIDE / 2.0, SIDE / 2.0 - CORNER);
    let at = |x: f32, y: f32| {
        // Outside of the rounded corners there is nothing.
        let out = |value: f32| ((value - middle).abs() - half).max(0.0);
        if out(x).hypot(out(y)) > CORNER {
            return None;
        }
        let (x, y) = (middle + (x - middle) / ZOOM, middle + (y - middle) / ZOOM);
        let dot = DOTS.iter().find(|(cx, cy, r, _)| (x - cx).hypot(y - cy) <= *r);
        Some(dot.map_or(GROUND, |(.., color)| *color))
    };
    let step = SIDE / (size * FINE) as f32;
    let pixel = |i: usize| {
        let (left, top) = (i % size * FINE, i / size * FINE);
        let points = (0..FINE * FINE).filter_map(|p| {
            at((left + p % FINE) as f32 * step + step / 2.0, (top + p / FINE) as f32 * step + step / 2.0)
        });
        let (mut sum, mut hits) = ([0u32; 3], 0u32);
        for color in points {
            (0..3).for_each(|c| sum[c] += u32::from(color[c]));
            hits += 1;
        }
        let [red, green, blue] = sum.map(|all| (all / hits.max(1)) as u8);
        [red, green, blue, (hits * 255 / (FINE * FINE) as u32) as u8]
    };
    (0..size * size).map(pixel).collect()
}

/// GNOME and others on Wayland take the symbol of a window from the entry of its program, not from the page.
/// `browser`: the program that opens the window. It names a window after itself, the address and its profile.
#[cfg(target_os = "linux")]
pub fn register(browser: &std::path::Path) -> std::io::Result<()> {
    use std::path::PathBuf;
    let home = || Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share"));
    let Some(data) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(home) else { return Ok(()) };
    let image = data.join("icons/hicolor/scalable/apps/konklave.svg");
    let program = std::env::current_exe()?;
    let entry = entry(&program.to_string_lossy(), &image.to_string_lossy(), &browser.to_string_lossy());
    for (path, text) in [(image, svg()), (data.join("applications/konklave.desktop"), entry)] {
        // The desktop reads all entries again when one changes.
        if std::fs::read_to_string(&path).is_ok_and(|now| now == text) {
            continue;
        }
        path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
        std::fs::write(path, text)?;
    }
    Ok(())
}

/// Not in the list of programs: it only belongs to the window.
#[cfg(target_os = "linux")]
fn entry(program: &str, image: &str, browser: &str) -> String {
    let family =
        ["brave", "msedge"].into_iter().find(|name| browser.replace("microsoft-edge", "msedge").contains(name));
    let program = program.replace('\\', r"\\\\").replace('"', r#"\\""#).replace('$', r"\\$").replace('`', r"\\`");
    format!(
        "[Desktop Entry]\nType=Application\nName=Konklave\nExec=\"{}\"\nIcon={image}\nNoDisplay=true\nStartupWMClass={}-127.0.0.1__-Default\n",
        program.replace('%', "%%"),
        family.unwrap_or("chrome")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_symbol_has_the_human_in_the_middle_and_clear_corners() {
        for size in [22, 32, 48] {
            let pixels = pixels(size);
            assert_eq!(pixels.len(), size * size);
            assert_eq!(pixels[0][3], 0);
            assert_eq!(pixels[size / 2 * size + size / 2], [0xe4, 0xe7, 0xe4, 255]);
            assert_eq!(pixels[size / 2], [GROUND[0], GROUND[1], GROUND[2], 255], "the edge above is ground");
        }
        assert_eq!(svg().matches("<circle").count(), 7);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_entry_fits_the_window_of_each_browser() {
        let class = |browser| entry("/opt/k", "/i.svg", browser).lines().last().unwrap().to_owned();
        assert_eq!(class("/usr/bin/google-chrome"), "StartupWMClass=chrome-127.0.0.1__-Default");
        assert_eq!(class("/usr/bin/microsoft-edge"), "StartupWMClass=msedge-127.0.0.1__-Default");
        assert_eq!(class("/usr/bin/brave-browser"), "StartupWMClass=brave-127.0.0.1__-Default");
        assert!(entry("/opt/a \"b\" 5%", "/i.svg", "").contains(r#"Exec="/opt/a \\"b\\" 5%%""#));
    }
}
