//! Language servers that the programs of the models start, mostly through their MCP servers, and whether they are
//! still reading the workspace. Every program starts its own, and each one reads the whole workspace anew. Only Linux
//! tells this through `/proc`, elsewhere nothing is found.

use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

/// Programs that read the whole workspace when they start. Servers in Node or Python are known by their script.
const KNOWN: [&str; 8] = [
    "rust-analyzer",
    "gopls",
    "clangd",
    "pyright-langserver",
    "basedpyright-langserver",
    "typescript-language-server",
    "lua-language-server",
    "jdtls",
];
/// How often to look.
pub const LOOK: Duration = Duration::from_secs(2);
/// Below this share of one core over a look, a server is quiet.
const BUSY_SHARE: f64 = 0.2;
/// Looks in a row in which a server has to be quiet before it counts as ready.
const QUIET_LOOKS: u8 = 2;
/// Units of the processor time in `/proc`. Linux reports 100 per second on all common systems.
const TICKS_PER_SECOND: f64 = 100.0;

/// What the window shows. Empty while no server reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Indexing {
    /// Names of the servers that still read, each once.
    pub reading: Vec<String>,
    /// Of all servers that run.
    pub ready: usize,
    pub total: usize,
}

/// A process below Konklave. `started` tells it apart from a later one with the same number.
#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub started: u64,
    /// Processor time used so far.
    pub ticks: u64,
}

struct Server {
    name: String,
    ticks: u64,
    quiet: u8,
    ready: bool,
}

#[derive(Default)]
pub struct Watch {
    servers: HashMap<(u32, u64), Server>,
    /// Which processes are servers. Asked only once per process.
    names: HashMap<(u32, u64), Option<String>>,
}

impl Watch {
    /// Looks at the processes below this one. `seconds`: since the last look.
    pub fn look(&mut self, seconds: f64) -> Indexing {
        #[cfg(target_os = "linux")]
        let found = proc::below(std::process::id());
        #[cfg(not(target_os = "linux"))]
        let found = Vec::new();
        self.update(found, seconds, server_name)
    }

    /// A server reads from its start until it has been quiet for a while. Whatever it does later is ordinary work.
    pub fn update(
        &mut self,
        found: Vec<Process>,
        seconds: f64,
        name_of: impl Fn(u32) -> Option<String>,
    ) -> Indexing {
        let keys: BTreeSet<_> = found.iter().map(|p| (p.pid, p.started)).collect();
        self.names.retain(|key, _| keys.contains(key));
        self.servers.retain(|key, _| keys.contains(key));
        let busy = BUSY_SHARE * seconds * TICKS_PER_SECOND;
        for process in found {
            let key = (process.pid, process.started);
            let Some(name) = self.names.entry(key).or_insert_with(|| name_of(process.pid)).clone() else {
                continue;
            };
            match self.servers.get_mut(&key) {
                Some(server) => {
                    let used = process.ticks.saturating_sub(server.ticks) as f64;
                    server.quiet = if used > busy { 0 } else { server.quiet.saturating_add(1) };
                    server.ready |= server.quiet >= QUIET_LOOKS;
                    server.ticks = process.ticks;
                }
                None => {
                    self.servers.insert(key, Server { name, ticks: process.ticks, quiet: 0, ready: false });
                }
            }
        }
        let reading: BTreeSet<_> = self.servers.values().filter(|s| !s.ready).map(|s| s.name.clone()).collect();
        if reading.is_empty() {
            return Indexing::default();
        }
        let ready = self.servers.values().filter(|s| s.ready).count();
        Indexing { reading: reading.into_iter().collect(), ready, total: self.servers.len() }
    }
}

/// The known server that a process runs, by its program or its script.
fn server_name(pid: u32) -> Option<String> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<_> = line.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
    known(&args.iter().map(|a| a.as_ref()).collect::<Vec<_>>())
}

fn known(args: &[&str]) -> Option<String> {
    // The helper for procedural macros runs beside its server and reads nothing of its own.
    if args.iter().any(|a| a.contains("proc-macro")) {
        return None;
    }
    let file = |arg: &&str| arg.rsplit(['/', '\\']).next().unwrap_or_default().to_owned();
    // Packaged servers carry their platform in the name, like rust-analyzer-x86_64-unknown-linux-gnu.
    args.iter()
        .take(2)
        .map(file)
        .find_map(|name| KNOWN.into_iter().find(|k| name.starts_with(k)).map(str::to_owned))
}

#[cfg(target_os = "linux")]
mod proc {
    use super::Process;
    use std::collections::HashMap;

    /// All processes that descend from `root`.
    pub fn below(root: u32) -> Vec<Process> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        let pids = dir.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok());
        let all: Vec<_> = pids.filter_map(stat).collect();
        let parents: HashMap<u32, u32> = all.iter().map(|(process, parent)| (process.pid, *parent)).collect();
        let descends = |mut pid: u32| {
            // Bounded, in case the table changed while it was read.
            for _ in 0..64 {
                match parents.get(&pid) {
                    Some(&parent) if parent == root => return true,
                    Some(&parent) if parent > 1 => pid = parent,
                    _ => return false,
                }
            }
            false
        };
        all.into_iter().filter(|(process, _)| descends(process.pid)).map(|(process, _)| process).collect()
    }

    /// A process and its parent. The name in brackets may contain anything, so the fields count from its end.
    fn stat(pid: u32) -> Option<(Process, u32)> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let fields: Vec<_> = text.rsplit_once(')')?.1.split_whitespace().collect();
        let number = |at: usize| fields.get(at)?.parse::<u64>().ok();
        let parent = u32::try_from(number(1)?).ok()?;
        Some((Process { pid, started: number(19)?, ticks: number(11)? + number(12)? }, parent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_known_by_their_program_or_script() {
        assert_eq!(known(&["/home/a/.rustup/toolchains/x/bin/rust-analyzer"]).as_deref(), Some("rust-analyzer"));
        assert_eq!(known(&["rust-analyzer-x86_64-unknown-linux-gnu"]).as_deref(), Some("rust-analyzer"));
        assert_eq!(
            known(&["node", "/usr/lib/node_modules/x/typescript-language-server", "--stdio"]).as_deref(),
            Some("typescript-language-server")
        );
        assert_eq!(known(&["rust-analyzer-proc-macro-srv"]), None);
        assert_eq!(known(&["rust-analyzer", "proc-macro"]), None);
        assert_eq!(
            known(&["mcp-language-server", "-workspace", "/p", "-lsp", "rust-analyzer"]),
            None,
            "only starts it"
        );
        assert_eq!(known(&["cargo", "check"]), None);
    }

    #[test]
    fn a_server_reads_until_it_has_been_quiet_for_a_while() {
        let mut watch = Watch::default();
        let name = |pid: u32| (pid < 10).then(|| "rust-analyzer".to_owned());
        let at = |ticks: [u64; 3]| {
            [(1, ticks[0]), (2, ticks[1]), (50, ticks[2])]
                .map(|(pid, ticks)| Process { pid, started: 7, ticks })
                .to_vec()
        };
        let reading = |indexing: &Indexing| (indexing.reading.len(), indexing.ready, indexing.total);
        let first = watch.update(at([0, 0, 0]), 2.0, name);
        assert_eq!(
            (first.reading, first.ready, first.total),
            (vec!["rust-analyzer".to_owned()], 0, 2),
            "each name once"
        );
        assert_eq!(
            reading(&watch.update(at([300, 10, 999]), 2.0, name)),
            (1, 0, 2),
            "a process that is no server"
        );
        assert_eq!(
            reading(&watch.update(at([600, 20, 9999]), 2.0, name)),
            (1, 1, 2),
            "the second one was quiet twice"
        );
        assert_eq!(reading(&watch.update(at([900, 30, 0]), 2.0, name)), (1, 1, 2), "the first one still works");
        assert_eq!(reading(&watch.update(at([910, 30, 0]), 2.0, name)), (1, 1, 2), "quiet once is not enough");
        assert_eq!(watch.update(at([920, 30, 0]), 2.0, name), Indexing::default(), "nothing to show");
        assert_eq!(watch.update(at([2000, 2000, 0]), 2.0, name), Indexing::default(), "later work is no reading");

        let restarted = vec![Process { pid: 1, started: 8, ticks: 0 }];
        assert_eq!(
            reading(&watch.update(restarted, 2.0, name)),
            (1, 0, 1),
            "a new one with the same number reads again"
        );
        assert_eq!(watch.update(Vec::new(), 2.0, name), Indexing::default(), "gone");
    }
}
