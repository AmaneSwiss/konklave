//! Replaces the program with a newer release when it starts.
//!
//! It makes no difference who built the program: the version in `Cargo.toml` counts. Only builds for development, without
//! `--release`, have no number and are never replaced. Whatever goes wrong here, Konklave starts with the version it has.

use crate::say;
use anyhow::{Context, Result, bail, ensure};
use konklave_adapters::real_path;
use konklave_core::human;
use sha2::{Digest, Sha256};
use std::env::consts::{ARCH, EXE_SUFFIX, OS};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The version of this program, for example `0.1.0`. The workflow names the tag of the release, the test other ones.
const RELEASE: Option<&str> = match option_env!("KONKLAVE_VERSION") {
    Some(tag) if !tag.is_empty() => Some(tag),
    _ if cfg!(debug_assertions) => None,
    _ => Some(env!("CARGO_PKG_VERSION")),
};
/// Fixed at build time, so that nothing at runtime can redirect the download. Only the test sets another one.
const RELEASES: &str = match option_env!("KONKLAVE_RELEASES") {
    Some(url) => url,
    None => "https://github.com/AmaneSwiss/konklave/releases",
};

pub fn version() -> &'static str {
    RELEASE.unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// The three numbers of a tag such as `0.1.0`, in the order in which versions compare.
fn number(tag: &str) -> Option<[u64; 3]> {
    let digits = |part: &&str| part.bytes().all(|b| b.is_ascii_digit());
    let parts: Option<Vec<_>> = tag.split('.').map(|part| Some(part).filter(digits)?.parse().ok()).collect();
    parts?.try_into().ok()
}

/// What a look at the releases tells.
pub enum Check {
    Current,
    /// The tag of a newer release.
    Newer(String),
    /// This program was built for development and stays as it is. The tag of the newest release.
    Unnumbered(String),
}

/// Looks for a newer release without installing it.
pub fn check() -> Result<Check> {
    let tag = latest()?;
    Ok(match RELEASE.and_then(number) {
        None => Check::Unnumbered(tag),
        Some(own) if number(&tag).is_some_and(|newest| newest > own) => Check::Newer(tag),
        Some(_) => Check::Current,
    })
}

/// Installs a newer release, if there is one. Returns the program to continue with.
pub fn install() -> Option<PathBuf> {
    let own = number(RELEASE?)?;
    let program = std::env::current_exe().and_then(|p| real_path(&p)).ok()?;
    // Windows cannot delete a running program, so the last update left this behind.
    let _ = fs::remove_file(beside(&program, "old"));
    let tag = match latest() {
        Ok(tag) => tag,
        Err(e) => {
            // Being offline is nothing special.
            tracing::info!("Newest version not looked up: {e:#}");
            return None;
        }
    };
    if number(&tag)? <= own {
        return None;
    }
    say(&human!("update.loading", tag = tag));
    let new = beside(&program, &format!("new-{}", std::process::id()));
    match replace(&program, &new, &tag) {
        Ok(()) => {
            say(&human!("update.done", tag = tag));
            Some(program)
        }
        Err(e) => {
            let _ = fs::remove_file(new);
            say(&human!("update.failed", error = format!("{e:#}")));
            None
        }
    }
}

/// Hands over to the new program, with the same arguments and `more`. `folder`: of the room, if the arguments do not
/// name it.
pub fn restart(program: &Path, more: &[&str], folder: Option<&Path>) -> Result<()> {
    let added = [&["--no-update"], more].concat();
    let mut command = Command::new(program);
    command
        .args(&added)
        .args(folder)
        .args(std::env::args_os().skip(1).filter(|arg| !added.iter().any(|flag| arg == flag)));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    // Windows cannot replace a running process. This one stays, so that the terminal keeps waiting.
    #[cfg(not(unix))]
    {
        // Ctrl+C reaches both. From here on only the new program answers it.
        #[cfg(windows)]
        let _ignored = tokio::signal::windows::ctrl_c()?;
        std::process::exit(command.status()?.code().unwrap_or(1))
    }
}

/// `konklave.exe` → `konklave.old.exe`, in the same folder. That way a rename is enough.
fn beside(program: &Path, kind: &str) -> PathBuf {
    program.with_file_name(format!("konklave.{kind}{EXE_SUFFIX}"))
}

/// Uses `curl`, like the installation scripts. Every supported system has it, with its own certificates and proxy.
fn curl(args: &[&str]) -> Result<Vec<u8>> {
    // Without this, a redirect could lead to an unprotected address.
    let protocol = if RELEASES.starts_with("https:") { "=https" } else { "=http" };
    let output = Command::new("curl")
        .args(["-fsS", "--proto", protocol, "--connect-timeout", "3"])
        .args(args)
        .output()
        .context("curl")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

/// GitHub redirects "latest" to the page of the newest release. Asking its API would be limited per address.
fn latest() -> Result<String> {
    let nowhere = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let page = curl(&["--max-time", "5", "-o", nowhere, "-w", "%{redirect_url}", &format!("{RELEASES}/latest")])?;
    let page = String::from_utf8(page)?;
    let tag = page.rsplit_once("/releases/tag/").map(|(_, tag)| tag.trim().to_owned());
    tag.filter(|tag| number(tag).is_some()).with_context(|| format!("unexpected answer “{page}”"))
}

fn replace(program: &Path, new: &Path, tag: &str) -> Result<()> {
    // Fails before the download if the folder belongs to somebody else.
    fs::write(new, []).with_context(|| new.display().to_string())?;
    let os = if OS == "macos" { "darwin" } else { OS };
    let arch = match ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let file = format!("konklave-{os}-{arch}{EXE_SUFFIX}");
    // Aborts when almost nothing arrives any more, so that the start never hangs.
    let load = |file: &str| {
        let url = format!("{RELEASES}/download/{tag}/{file}");
        curl(&["-L", "--retry", "2", "--speed-limit", "5000", "--speed-time", "15", &url])
    };
    let sums = String::from_utf8(load("SHA256SUMS")?)?;
    let bytes = load(&file)?;
    ensure!(expected(&sums, &file) == Some(&*checksum(&bytes)), human!("update.checksum"));

    fs::write(new, &bytes)?;
    fs::set_permissions(new, fs::metadata(program)?.permissions())?;
    let trial = Command::new(new).arg("--version").output()?;
    let named = String::from_utf8_lossy(&trial.stdout).trim() == format!("konklave {tag}");
    ensure!(trial.status.success() && named, human!("update.no_start"));
    swap(program, new)
}

fn checksum(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Looks up a file in the output of `sha256sum`.
fn expected<'a>(sums: &'a str, file: &str) -> Option<&'a str> {
    sums.lines().filter_map(|line| line.split_once("  ")).find(|(_, name)| *name == file).map(|(sum, _)| sum)
}

fn swap(program: &Path, new: &Path) -> Result<()> {
    if cfg!(windows) {
        // A running program cannot be overwritten there, but it can be renamed.
        let old = beside(program, "old");
        fs::rename(program, &old)?;
        if let Err(e) = fs::rename(new, program) {
            fs::rename(&old, program)?;
            return Err(e.into());
        }
        return Ok(());
    }
    Ok(fs::rename(new, program)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_releases_have_a_number() {
        assert_eq!(number("0.1.0"), Some([0, 1, 0]));
        assert!(number("0.9.12") < number("0.10.0") && number("0.10.0") < number("1.0.0"));
        for other in ["", "v0.1.0", "0.1", "0.1.0.1", "0..1", "0.+1.0", "0.1.0-rc1", "0.1.0/../x"] {
            assert_eq!(number(other), None, "{other}");
        }
    }

    #[test]
    fn a_checksum_belongs_to_exactly_one_file() {
        let sum = checksum(b"abc");
        assert_eq!(sum, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let sums = format!("{sum}  konklave-windows-amd64.exe\n{}  konklave-linux-amd64\n", "0".repeat(64));
        assert_eq!(expected(&sums, "konklave-windows-amd64.exe"), Some(&*sum));
        assert_eq!(expected(&sums, "konklave-windows-amd64"), None);
    }
}
