//! Starting a room when the human signs in to the computer. Every system keeps such entries in a place of its own:
//! Windows in the registry, macOS as a launch agent, Linux as a desktop entry.

use anyhow::{Context, Result, bail};
use konklave_core::human;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

pub struct Autostart {
    /// Tells the entries of several rooms apart.
    name: String,
    /// Program and arguments that start the room in the background.
    command: Vec<String>,
    on: bool,
}

impl Autostart {
    pub fn new(room: &str, project: &Path, data_dir: Option<&Path>) -> Result<Self> {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut command = vec![text(&std::env::current_exe()?), "--no-open".to_owned()];
        if let Some(dir) = data_dir {
            command.extend(["--data-dir".to_owned(), text(&std::path::absolute(dir)?)]);
        }
        command.push(text(project));
        let mut entry = Autostart { name: format!("konklave-{room}"), command, on: false };
        entry.on = entry.exists();
        Ok(entry)
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn set(&mut self, on: bool) -> Result<()> {
        if self.command.iter().any(|part| part.contains(['\n', '\r', '"'])) {
            bail!(human!("autostart.bad_path"));
        }
        if cfg!(windows) {
            self.registry(on)?
        } else {
            self.file(on)?
        }
        self.on = self.exists();
        Ok(())
    }

    fn exists(&self) -> bool {
        if cfg!(windows) {
            reg(&["query", RUN_KEY, "/v", &self.name]).is_ok()
        } else {
            self.place().is_some_and(|file| file.is_file())
        }
    }

    fn registry(&self, on: bool) -> Result<()> {
        if on {
            reg(&["add", RUN_KEY, "/v", &self.name, "/t", "REG_SZ", "/d", &windows_line(&self.command), "/f"])
        } else if self.exists() {
            reg(&["delete", RUN_KEY, "/v", &self.name, "/f"])
        } else {
            Ok(())
        }
    }

    fn file(&self, on: bool) -> Result<()> {
        let file = self.place().with_context(|| human!("start.no_home"))?;
        if !on {
            return match fs::remove_file(&file) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        fs::create_dir_all(file.parent().context("no folder")?)?;
        let text = if cfg!(target_os = "macos") {
            // Launch agents start with a short `PATH`, in which the programs of the models are missing.
            launch_agent(&self.label(), &self.command, &std::env::var("PATH").unwrap_or_default())
        } else {
            desktop_entry(&self.command)
        };
        Ok(fs::write(file, text)?)
    }

    fn place(&self) -> Option<PathBuf> {
        let home = std::env::home_dir()?;
        if cfg!(target_os = "macos") {
            return Some(home.join("Library/LaunchAgents").join(format!("{}.plist", self.label())));
        }
        let config = std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty());
        let config = config.map_or_else(|| home.join(".config"), PathBuf::from);
        Some(config.join("autostart").join(format!("{}.desktop", self.name)))
    }

    fn label(&self) -> String {
        format!("swiss.amane.{}", self.name)
    }
}

fn reg(args: &[&str]) -> Result<()> {
    let output = Command::new("reg").args(args).stdin(Stdio::null()).output()?;
    if output.status.success() {
        return Ok(());
    }
    bail!(String::from_utf8_lossy(&output.stderr).trim().to_owned())
}

/// A command line as Windows splits it. A backslash before the closing quote would hide it.
fn windows_line(command: &[String]) -> String {
    let quote = |part: &String| {
        let ending = part.len() - part.trim_end_matches('\\').len();
        format!("\"{part}{}\"", "\\".repeat(ending))
    };
    command.iter().map(quote).collect::<Vec<_>>().join(" ")
}

/// For `~/.config/autostart`. `Exec` is quoted twice: once as an argument, once as a value of the file.
fn desktop_entry(command: &[String]) -> String {
    let quote = |part: &String| {
        let mut text = String::from('"');
        for c in part.chars() {
            match c {
                '\\' | '$' | '`' => text.extend(['\\', c]),
                '%' => text.push_str("%%"),
                _ => text.push(c),
            }
        }
        text + "\""
    };
    let line = command.iter().map(quote).collect::<Vec<_>>().join(" ").replace('\\', r"\\");
    format!("[Desktop Entry]\nType=Application\nName=Konklave\nExec={line}\nTerminal=false\n")
}

/// For `~/Library/LaunchAgents`. The program hands over to a process of its own and ends, which launchd would
/// otherwise take as a reason to end that one too.
fn launch_agent(label: &str, command: &[String], path: &str) -> String {
    let xml = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let parts: String = command.iter().map(|part| format!("    <string>{}</string>\n", xml(part))).collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>{}</string>\n  <key>ProgramArguments</key>\n  \
         <array>\n{parts}  </array>\n  <key>EnvironmentVariables</key>\n  <dict>\n    <key>PATH</key>\n    \
         <string>{}</string>\n  </dict>\n  <key>RunAtLoad</key>\n  <true/>\n  <key>AbandonProcessGroup</key>\n  \
         <true/>\n</dict>\n</plist>\n",
        xml(label),
        xml(path)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn windows_keeps_paths_with_spaces_and_a_backslash_at_the_end() {
        let line = windows_line(&command(&[r"C:\Program Files\konklave.exe", "--no-open", r"D:\"]));
        assert_eq!(line, r#""C:\Program Files\konklave.exe" "--no-open" "D:\\""#);
    }

    #[test]
    fn a_desktop_entry_quotes_what_a_shell_would_expand() {
        let entry = desktop_entry(&command(&["/opt/konklave", "--no-open", "/home/x/50% $HOME"]));
        assert!(entry.contains(r#"Exec="/opt/konklave" "--no-open" "/home/x/50%% \\$HOME""#), "{entry}");
    }

    #[test]
    fn a_launch_agent_names_every_argument() {
        let agent =
            launch_agent("swiss.amane.konklave-x", &command(&["/opt/konklave", "/Users/x/a & b"]), "/usr/bin");
        assert!(agent.contains("<string>/Users/x/a &amp; b</string>"), "{agent}");
        assert!(
            agent.contains("<string>swiss.amane.konklave-x</string>")
                && agent.contains("<string>/usr/bin</string>")
        );
    }
}
