//! What differs between Linux, macOS and Windows.

use anyhow::{Context, Result};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Looks for a program. Some vendors install theirs outside of `PATH`, or only inside of their desktop app or their
/// extension for VS Code.
pub fn find(program: &str) -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let own = [".local/bin", ".abacusai/bin", ".opencode/bin"].map(|folder| home.join(folder));
    let places = std::env::split_paths(&path).chain(own);
    // On Windows, npm starts its programs through batch files. The file without extension next to them is for Unix.
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let files = places.flat_map(|dir| endings.iter().map(move |end| dir.join(format!("{program}{end}"))));
    files
        .into_iter()
        .find(|file| file.is_file() && !(program == "opencode" && cli_beside(file).is_some()))
        .or_else(|| in_app(program))
        .or_else(|| in_extension(program, &home.join(".vscode/extensions")))
}

/// The packages of opencode Desktop for Linux install its window as `bin/opencode`, under the name of the CLI. It
/// ignores every argument and opens. The CLI that belongs to it lies in `share`.
fn cli_beside(file: &Path) -> Option<PathBuf> {
    let file = fs::canonicalize(file).ok()?;
    let cli = file.parent()?.parent()?.join("share/opencode/opencode-cli");
    cli.is_file().then_some(cli)
}

/// AbacusAI Desktop for Windows brings the CLI along, without an entry in `PATH`. The one of Antigravity is only in
/// the `PATH` of terminals opened after its installation. opencode Desktop for Linux has its CLI beside it.
fn in_app(program: &str) -> Option<PathBuf> {
    if cfg!(target_os = "linux") && program == "opencode" {
        return ["/usr/bin/opencode", "/usr/local/bin/opencode"]
            .iter()
            .find_map(|file| cli_beside(Path::new(file)));
    }
    if !cfg!(windows) {
        return None;
    }
    let folders = || ["ProgramFiles", "LOCALAPPDATA"].into_iter().filter_map(std::env::var_os);
    if ["agy", "opencode"].contains(&program) {
        // Where their own installers and winget put them.
        let inner = [format!(r"{program}\bin\{program}.exe"), format!(r"Microsoft\WinGet\Links\{program}.exe")];
        let files = folders().flat_map(|folder| inner.clone().map(|inner| Path::new(&folder).join(inner)));
        return files.into_iter().find(|file| file.is_file());
    }
    if program != "abacusai" {
        return None;
    }
    let system = if cfg!(target_arch = "aarch64") { "win32-arm64" } else { "win32-x64" };
    let inner = format!(r"AbacusAI\Desktop\resources\native\cli\{system}\abacusai.exe");
    folders().map(|folder| Path::new(&folder).join(&inner)).find(|file| file.is_file())
}

/// The extensions for VS Code bring the complete program along. The newest one counts.
fn in_extension(program: &str, extensions: &Path) -> Option<PathBuf> {
    let (prefix, inner) = match program {
        "claude" => ("anthropic.claude-code-", "resources/native-binary"),
        // Followed by a folder for the system, for example `windows-x86_64`.
        "codex" => ("openai.chatgpt-", "bin"),
        _ => return None,
    };
    let version = |name: &str| {
        let numbers = name.strip_prefix(prefix)?.split('-').next()?;
        numbers.split('.').map(|n| n.parse::<u64>().ok()).collect::<Option<Vec<_>>>()
    };
    let folders = fs::read_dir(extensions).ok()?.flatten();
    let mut found: Vec<_> = folders.filter_map(|f| Some((version(f.file_name().to_str()?)?, f.path()))).collect();
    found.sort();
    let file = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    found.into_iter().rev().find_map(|(_, folder)| {
        let folder = folder.join(inner);
        let below = fs::read_dir(&folder).ok()?.flatten().map(|f| f.path());
        std::iter::once(folder.clone()).chain(below).map(|dir| dir.join(&file)).find(|file| file.is_file())
    })
}

/// The path found, otherwise the name, so that the error message names the missing program.
pub(crate) fn program(name: &str) -> PathBuf {
    find(name).unwrap_or_else(|| name.into())
}

/// Creates a folder that only the current user can open. On Windows, the permissions of the user profile
/// that contains it apply.
pub fn private_dir(path: &Path) -> Result<()> {
    let mut folder = DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path).with_context(|| format!("folder {} not created", path.display()))
}

/// Creates a file that only the current user can read. Command lines are visible to everyone.
pub fn write_private(dir: &Path, name: &str, content: &str) -> Result<PathBuf> {
    let path = dir.join(name);
    let _ = fs::remove_file(&path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&path)?.write_all(content.as_bytes()).with_context(|| format!("write {name}"))?;
    Ok(path)
}

/// Absolute path the way Claude Code expects it in a permission rule: `/home/x` → `//home/x`,
/// `C:\Users\x` → `//c/Users/x`.
pub(crate) fn rule_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    match path.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => {
            format!("//{}{}", drive.to_lowercase(), rest.replace('\\', "/"))
        }
        _ => format!("/{path}"),
    }
}

/// Absolute path without links. Windows puts `\\?\` in front, which many programs cannot handle.
pub fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let full = fs::canonicalize(path)?;
    let short = full.to_str().and_then(|p| p.strip_prefix(r"\\?\")).filter(|p| p.as_bytes().get(1) == Some(&b':'));
    Ok(short.map(PathBuf::from).unwrap_or(full))
}

/// Language set in the operating system, for example `de_CH.UTF-8` or `zh-Hans-CN`.
pub fn system_locale() -> Option<String> {
    #[cfg(windows)]
    let locale = sys_locale::get_locale();
    #[cfg(target_os = "macos")]
    let locale = {
        // Without Apple's libraries, so that the program can also be built on Linux.
        let asked = std::process::Command::new("defaults").args(["read", "-g", "AppleLanguages"]).output();
        let list = asked.map(|a| String::from_utf8_lossy(&a.stdout).into_owned()).unwrap_or_default();
        let mut words = list.split(['(', ')', ',', '"', ' ', '\n']).filter(|w| !w.is_empty());
        words.next().map(str::to_owned).or_else(from_environment)
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let locale = from_environment();
    locale
}

/// In the order in which other programs read them too.
#[cfg(not(windows))]
fn from_environment() -> Option<String> {
    let names = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"];
    names.iter().filter_map(|name| std::env::var(name).ok()).find(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_extension_brings_the_program() {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().join("target/tests/extensions");
        let _ = fs::remove_dir_all(&root);
        let program = |folder: &str, name: &str| {
            let file = root.join(folder).join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "").unwrap();
            file
        };
        program("anthropic.claude-code-2.1.99-linux-x64/resources/native-binary", "claude");
        let claude = program("anthropic.claude-code-2.1.351-linux-x64/resources/native-binary", "claude");
        // Left over from an update, without a program.
        fs::create_dir_all(root.join("anthropic.claude-code-2.2.0-linux-x64")).unwrap();
        let codex = program("openai.chatgpt-26.1212.1-linux-x64/bin/linux-x86_64", "codex");
        assert_eq!(in_extension("claude", &root), Some(claude));
        assert_eq!(in_extension("codex", &root), Some(codex));
        assert_eq!(in_extension("uvx", &root), None);
    }

    #[test]
    fn rules_name_absolute_paths_like_claude_code() {
        assert_eq!(rule_path(Path::new("/home/x/room")), "//home/x/room");
        assert_eq!(rule_path(Path::new("/home/x/a:b")), "//home/x/a:b");
        assert_eq!(rule_path(Path::new(r"C:\Users\x y\room")), "//c/Users/x y/room");
    }
}
