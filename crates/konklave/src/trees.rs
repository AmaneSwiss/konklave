//! Own copies of the project for sub-agents: Git worktrees that start from the state as it is now, including what
//! nobody has committed yet.
//!
//! Neither the index nor a branch of the human is ever touched. Snapshots are loose commits that no branch knows.

use anyhow::{Context, Result, bail, ensure};
use konklave_adapters::find;
use konklave_core::{FileChange, RequestId, human};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone)]
pub struct Trees {
    project: PathBuf,
    /// Holds a folder `<id>` per copy, with `<id>.base` and `<id>.patch` beside it.
    dir: PathBuf,
}

pub enum Refusal {
    /// The same place was changed in the project in the meantime.
    Conflict(Vec<String>),
    Other(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Refusal {
    fn from(e: E) -> Self {
        Refusal::Other(e.into())
    }
}

/// Distinguishes the temporary index files of snapshots that run at the same time.
static SNAPSHOTS: AtomicU64 = AtomicU64::new(0);

impl Trees {
    pub fn new(project: PathBuf, dir: PathBuf) -> Self {
        Trees { project, dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn tree(&self, id: RequestId) -> PathBuf {
        self.dir.join(id.to_string())
    }

    pub fn patch(&self, id: RequestId) -> PathBuf {
        self.dir.join(format!("{id}.patch"))
    }

    fn base(&self, id: RequestId) -> PathBuf {
        self.dir.join(format!("{id}.base"))
    }

    /// Removes copies that nobody needs any more. What was changed in them stays as a patch.
    pub fn tidy(&self, needed: &HashSet<RequestId>) {
        for id in self.existing().into_iter().filter(|id| !needed.contains(id)) {
            // Without a base, the program ended while creating the copy.
            let saved = if self.base(id).exists() { self.collect(id).map(drop) } else { Ok(()) };
            if let Err(e) = saved.and_then(|()| self.remove(id)) {
                tracing::warn!("Copy {id} not tidied up: {e:#}");
            }
        }
    }

    /// Tells Git where the copies are now, after their folder was moved.
    pub fn repair(&self) {
        let trees: Vec<_> = self.existing().into_iter().map(|id| self.tree(id)).collect();
        if trees.is_empty() {
            return;
        }
        let repaired = git(&self.project).and_then(|git| git.args(["worktree", "repair"]).args(&trees).text());
        if let Err(e) = repaired {
            tracing::warn!("Moved copies not repaired: {e:#}");
        }
    }

    fn existing(&self) -> Vec<RequestId> {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        entries.filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
    }

    /// Creates a copy and returns the folder in it that corresponds to the project.
    pub fn create(&self, id: RequestId) -> Result<PathBuf> {
        let version = git(&self.project)?.args(["--version"]).text()?;
        ensure!(recent(&version), human!("tree.old_git", version = version));
        let Ok(prefix) = git(&self.project)?.args(["rev-parse", "--show-prefix"]).text() else {
            bail!(human!("tree.no_repository"));
        };
        self.remove(id)?;
        fs::create_dir_all(&self.dir)?;
        let base = self.snapshot()?;
        let tree = self.tree(id);
        git(&self.project)?
            .args(["worktree", "add", "--quiet", "--force", "--detach"])
            .path(&tree)
            .args([&base])
            .text()?;
        fs::write(self.base(id), &base)?;
        let folder = tree.join(prefix);
        // Empty folders are unknown to Git.
        fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    /// Records what changed in the copy. This exact state is what gets applied later, even if a program left
    /// running there keeps writing.
    pub fn collect(&self, id: RequestId) -> Result<Vec<FileChange>> {
        let tree = self.tree(id);
        let base = fs::read_to_string(self.base(id))?;
        git(&tree)?.args(["add", "--all"]).text()?;
        let files = git(&tree)?.args(["write-tree"]).text()?;
        let result = commit(&tree, &files, Some(&base))?;
        // Keeps Git from cleaning up the snapshots.
        git(&tree)?.args(["update-ref", "--no-deref", "HEAD", &result]).text()?;
        let compare = ["diff", "--no-renames", "--no-color", "--no-ext-diff", "--no-textconv"];
        let patch = git(&tree)?.args(compare).args(["--binary", &base, &result]).bytes()?;
        if patch.is_empty() {
            return Ok(Vec::new());
        }
        fs::write(self.patch(id), patch)?;
        let counts = git(&tree)?.args(compare).args(["--numstat", "-z", &base, &result]).bytes()?;
        Ok(String::from_utf8_lossy(&counts).split('\0').filter_map(change).collect())
    }

    /// Merges the changes of a copy into the project. Either all of them, or nothing.
    pub fn apply(&self, id: RequestId) -> Result<(), Refusal> {
        let tree = self.tree(id);
        let base = fs::read_to_string(self.base(id))?;
        let result = git(&tree)?.args(["rev-parse", "HEAD"]).text()?;
        let now = self.snapshot()?;
        let merge = ["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z"];
        let merged =
            git(&self.project)?.args(merge).args([&format!("--merge-base={base}"), &now, &result]).output()?;
        let text = String::from_utf8_lossy(&merged.stdout).into_owned();
        let mut parts = text.split('\0').filter(|p| !p.is_empty()).map(str::to_owned);
        match merged.status.code() {
            Some(0) => {}
            Some(1) => return Err(Refusal::Conflict(parts.skip(1).collect())),
            _ => return Err(Refusal::Other(failure(&merged.stderr))),
        }
        let merged = parts.next().context("git merge-tree")?;
        let compare = ["diff", "--no-renames", "--no-color", "--no-ext-diff", "--no-textconv", "--binary"];
        let patch = git(&self.project)?.args(compare).args([&now, &merged]).bytes()?;
        if !patch.is_empty() {
            let top = git(&self.project)?.args(["rev-parse", "--show-toplevel"]).text()?;
            let top = Path::new(&top);
            let names = git(&self.project)?.args(["diff", "--no-renames", "--name-only", "-z", &now, &merged]);
            let names = String::from_utf8_lossy(&names.bytes()?).into_owned();
            let plain = |name: &&str| fs::read(top.join(name)).is_ok_and(|text| !text.contains(&b'\r'));
            let plain: Vec<_> = names.split('\0').filter(|n| !n.is_empty()).filter(plain).collect();
            git(top)?.args(["apply", "--whitespace=nowarn", "-"]).input(&patch)?;
            for name in plain {
                // The changes have arrived. Different line endings are no reason to report a failure.
                if let Err(e) = restore_line_ends(top, &merged, name) {
                    tracing::warn!("Line ends of {name} not kept: {e:#}");
                }
            }
        }
        Ok(())
    }

    /// Removes a copy. The patch stays, so that nothing is lost for good.
    pub fn remove(&self, id: RequestId) -> Result<()> {
        let tree = self.tree(id);
        if tree.exists() {
            let removed = git(&self.project)?.args(["worktree", "remove", "--force"]).path(&tree).text();
            if removed.is_err() && tree.exists() {
                fs::remove_dir_all(&tree)?;
                git(&self.project)?.args(["worktree", "prune"]).text()?;
            }
        }
        let _ = fs::remove_file(self.base(id));
        Ok(())
    }

    /// Commit with the files as they are now, without those that Git ignores.
    fn snapshot(&self) -> Result<String> {
        fs::create_dir_all(&self.dir)?;
        let number = SNAPSHOTS.fetch_add(1, Ordering::Relaxed);
        let index = self.dir.join(format!("index-{}-{number}", std::process::id()));
        let files = self.files_now(&index);
        let _ = fs::remove_file(&index);
        let head = git(&self.project)?.args(["rev-parse", "--verify", "--quiet", "HEAD"]).text().ok();
        commit(&self.project, &files?, head.as_deref())
    }

    fn files_now(&self, index: &Path) -> Result<String> {
        // A copy of the real index spares Git from reading every unchanged file.
        let real = git(&self.project)?.args(["rev-parse", "--git-path", "index"]).text()?;
        let real = self.project.join(real);
        if real.exists() {
            fs::copy(real, index)?;
        }
        git(&self.project)?.env("GIT_INDEX_FILE", index).args(["add", "--all", "--", "."]).text()?;
        git(&self.project)?.env("GIT_INDEX_FILE", index).args(["write-tree"]).text()
    }
}

/// With `core.autocrlf`, the default of Git for Windows, Git writes every line of a changed file with CRLF, even if the
/// file had none before. This takes that back, unless the change itself brought the CR.
fn restore_line_ends(top: &Path, merged: &str, name: &str) -> Result<()> {
    let file = top.join(name);
    let Ok(text) = fs::read(&file) else { return Ok(()) };
    let ends = text.iter().filter(|b| **b == b'\n').count();
    let pairs = text.windows(2).filter(|two| two == b"\r\n").count();
    if pairs == 0 || pairs != ends {
        return Ok(());
    }
    if git(top)?.args(["cat-file", "blob", &format!("{merged}:{name}")]).bytes()?.contains(&b'\r') {
        return Ok(());
    }
    let mut plain = Vec::with_capacity(text.len());
    for (at, byte) in text.iter().enumerate() {
        if *byte != b'\r' || text.get(at + 1) != Some(&b'\n') {
            plain.push(*byte);
        }
    }
    Ok(fs::write(file, plain)?)
}

fn commit(dir: &Path, files: &str, parent: Option<&str>) -> Result<String> {
    let mut git = git(dir)?.args(["commit-tree", files, "-m", "Konklave"]);
    for role in ["AUTHOR", "COMMITTER"] {
        git = git
            .env(&format!("GIT_{role}_NAME"), "Konklave")
            .env(&format!("GIT_{role}_EMAIL"), "konklave@localhost");
    }
    git.args(parent.iter().flat_map(|p| ["-p", p])).text()
}

/// `git merge-tree` knows `--merge-base` since 2.40.
fn recent(version: &str) -> bool {
    let mut numbers = version.trim_start_matches("git version ").split('.').map(|n| n.parse::<u32>().unwrap_or(0));
    (numbers.next(), numbers.next()) >= (Some(2), Some(40))
}

/// One line of `--numstat -z`. Binary files have "-" instead of numbers.
fn change(line: &str) -> Option<FileChange> {
    let mut parts = line.splitn(3, '\t');
    let (added, removed) = (parts.next()?.parse().ok(), parts.next()?.parse().ok());
    Some(FileChange { path: parts.next()?.to_owned(), added, removed })
}

struct Git(Command);

fn git(dir: &Path) -> Result<Git> {
    let mut command = Command::new(find("git").with_context(|| human!("program.missing", program = "git"))?);
    // Hooks of the human are meant for their own work.
    command.current_dir(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "core.quotePath=false"]);
    for variable in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        command.env_remove(variable);
    }
    command.env("LC_ALL", "C").stdin(Stdio::null());
    Ok(Git(command))
}

impl Git {
    fn args<I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr>>(mut self, args: I) -> Self {
        self.0.args(args);
        self
    }

    fn path(mut self, path: &Path) -> Self {
        self.0.arg(path);
        self
    }

    fn env(mut self, name: &str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        self.0.env(name, value);
        self
    }

    fn output(mut self) -> Result<std::process::Output> {
        Ok(self.0.output()?)
    }

    fn bytes(self) -> Result<Vec<u8>> {
        let output = self.output()?;
        if output.status.success() { Ok(output.stdout) } else { Err(failure(&output.stderr)) }
    }

    fn text(self) -> Result<String> {
        Ok(String::from_utf8(self.bytes()?)?.trim_end_matches(['\n', '\r']).to_owned())
    }

    fn input(mut self, input: &[u8]) -> Result<()> {
        let pipe = Stdio::piped;
        let mut child = self.0.stdin(pipe()).stdout(Stdio::null()).stderr(pipe()).spawn()?;
        // Git reads a patch completely before it answers.
        let written = child.stdin.take().context("git")?.write_all(input);
        let output = child.wait_with_output()?;
        if output.status.success() { Ok(written?) } else { Err(failure(&output.stderr)) }
    }
}

fn failure(stderr: &[u8]) -> anyhow::Error {
    anyhow::anyhow!("git: {}", String::from_utf8_lossy(stderr).trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place(PathBuf);

    impl Place {
        /// Repository with a commit, a change nobody committed, a new and an ignored file.
        fn new(name: &str) -> (Self, Trees) {
            let root = std::env::temp_dir().join(format!("konklave-trees-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let project = root.join("my project");
            fs::create_dir_all(&project).unwrap();
            run(&project, &["init", "--quiet"]);
            // Git for Windows would otherwise change the line endings.
            run(&project, &["config", "core.autocrlf", "false"]);
            let lines: String = (1..=20).map(|n| format!("Line {n}\n")).collect();
            fs::write(project.join("a.txt"), lines).unwrap();
            fs::write(project.join(".gitignore"), "secret\n").unwrap();
            run(&project, &["add", "."]);
            run(&project, &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "--quiet", "-m", "x"]);
            replace(&project, "Line 10\n", "Line 10 open\n");
            fs::write(project.join("new.txt"), "new").unwrap();
            fs::write(project.join("secret"), "x").unwrap();
            (Place(root.clone()), Trees::new(project, root.join("worktrees")))
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn run(dir: &Path, args: &[&str]) -> String {
        git(dir).unwrap().args(args).text().unwrap()
    }

    fn replace(dir: &Path, old: &str, new: &str) {
        let text = fs::read_to_string(dir.join("a.txt")).unwrap();
        assert!(text.contains(old));
        fs::write(dir.join("a.txt"), text.replace(old, new)).unwrap();
    }

    #[test]
    fn files_keep_their_line_ends() {
        let (_place, trees) = Place::new("line-ends");
        let file = trees.project.join("a.txt");
        run(&trees.project, &["config", "core.autocrlf", "true"]);
        let change = |id, old: &str, new: &str| {
            let copy = trees.create(id).unwrap();
            replace(&copy, old, new);
            trees.collect(id).unwrap();
            assert!(trees.apply(id).is_ok());
            trees.remove(id).unwrap();
            fs::read_to_string(&file).unwrap()
        };
        let text = change(1, "Line 2\r\n", "Line 2 from one\r\n");
        assert!(text.contains("Line 2 from one\n") && !text.contains('\r'), "{text:?}");
        fs::write(&file, text.replace('\n', "\r\n")).unwrap();
        let text = change(2, "Line 4\r\n", "Line 4 from two\r\n");
        assert!(text.contains("Line 4 from two\r\n"));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
    }

    #[test]
    fn two_copies_change_the_same_file_and_nothing_is_lost() {
        let (_place, trees) = Place::new("two");
        let status = || run(&trees.project, &["status", "--porcelain"]);
        let before = status();
        let (one, two) = (trees.create(1).unwrap(), trees.create(2).unwrap());
        assert_eq!(status(), before, "the human does not notice anything");
        assert!(fs::read_to_string(one.join("a.txt")).unwrap().contains("Line 10 open"));
        assert!(one.join("new.txt").exists() && !one.join("secret").exists());

        replace(&one, "Line 2\n", "Line 2 from one\n");
        replace(&two, "Line 18\n", "Line 18 from two\n");
        fs::write(two.join("image.bin"), [0, 159, 146, 150]).unwrap();
        fs::remove_file(two.join("new.txt")).unwrap();
        // In the meantime the human keeps working too.
        replace(&trees.project, "Line 14\n", "Line 14 from the human\n");
        let files = trees.collect(1).unwrap();
        assert_eq!(files, [FileChange { path: "a.txt".into(), added: Some(1), removed: Some(1) }]);
        let files = trees.collect(2).unwrap();
        assert_eq!(files.iter().map(|f| &*f.path).collect::<Vec<_>>(), ["a.txt", "image.bin", "new.txt"]);
        assert_eq!(files[1].added, None);
        for id in [1, 2] {
            assert!(trees.apply(id).is_ok());
            trees.remove(id).unwrap();
        }
        let text = fs::read_to_string(trees.project.join("a.txt")).unwrap();
        for part in ["Line 2 from one", "Line 10 open", "Line 14 from the human", "Line 18 from two"] {
            assert!(text.contains(part), "{part}");
        }
        assert_eq!(fs::read(trees.project.join("image.bin")).unwrap(), [0, 159, 146, 150]);
        assert!(!trees.project.join("new.txt").exists() && trees.project.join("secret").exists());
        assert!(trees.existing().is_empty() && trees.patch(2).exists());
        assert_eq!(run(&trees.project, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
        assert_eq!(
            run(&trees.project, &["log", "--oneline", "--all"]).lines().count(),
            1,
            "no trace in the history"
        );
    }

    #[test]
    fn a_conflict_changes_nothing_and_names_the_file() {
        let (_place, trees) = Place::new("conflict");
        let copy = trees.create(1).unwrap();
        replace(&copy, "Line 2\n", "Line 2 from one\n");
        fs::write(copy.join("added.txt"), "x").unwrap();
        trees.collect(1).unwrap();
        replace(&trees.project, "Line 2\n", "Line 2 from the human\n");
        let before = fs::read_to_string(trees.project.join("a.txt")).unwrap();
        assert!(matches!(trees.apply(1), Err(Refusal::Conflict(files)) if files == ["a.txt"]));
        assert_eq!(fs::read_to_string(trees.project.join("a.txt")).unwrap(), before);
        assert!(!trees.project.join("added.txt").exists());
    }

    #[test]
    fn what_was_shown_is_what_gets_applied() {
        let (_place, trees) = Place::new("shown");
        let copy = trees.create(1).unwrap();
        fs::write(copy.join("added.txt"), "shown").unwrap();
        // A model may commit in its copy.
        run(&copy, &["add", "."]);
        run(&copy, &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "--quiet", "-m", "x"]);
        assert_eq!(trees.collect(1).unwrap().len(), 1);
        fs::write(copy.join("added.txt"), "later").unwrap();
        assert!(trees.apply(1).is_ok());
        assert_eq!(fs::read_to_string(trees.project.join("added.txt")).unwrap(), "shown");
    }

    #[test]
    fn a_project_below_the_repository_stays_below_it() {
        let (_place, trees) = Place::new("subfolder");
        let below = trees.project.join("part");
        fs::create_dir(&below).unwrap();
        fs::write(below.join("b.txt"), "b\n").unwrap();
        let part = Trees::new(below.clone(), trees.dir.clone());
        let copy = part.create(1).unwrap();
        assert!(copy.ends_with("1/part") && copy.join("b.txt").exists());
        fs::write(copy.join("c.txt"), "c\n").unwrap();
        assert_eq!(part.collect(1).unwrap()[0].path, "part/c.txt");
        assert!(part.apply(1).is_ok());
        assert!(below.join("c.txt").exists());
    }

    #[test]
    fn repositories_without_a_commit_work_and_other_folders_are_refused() {
        let (place, _) = Place::new("empty");
        let project = place.0.join("empty");
        fs::create_dir(&project).unwrap();
        let trees = Trees::new(project.clone(), place.0.join("other"));
        assert!(trees.create(1).is_err());
        run(&project, &["init", "--quiet"]);
        fs::write(project.join("a"), "a").unwrap();
        assert!(trees.create(1).unwrap().join("a").exists());
        assert!(trees.collect(1).unwrap().is_empty());
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(
            recent("git version 2.53.0") && recent("git version 2.40.1.windows.1") && recent("git version 3.0")
        );
        assert!(!recent("git version 2.9.5") && !recent("git version 2.39.5 (Apple Git-154)"));
    }
}
