//! The other rooms. Each one is run by a Konklave of its own, or by none. Whoever wants to change a room that is not
//! their own has to hold its lock, or asks the Konklave that runs it.

use crate::autostart::Autostart;
use crate::background::Control;
use crate::store::Store;
use crate::trees::Trees;
use crate::{default_data_dir, lock_room, room_folder, runtime_base};
use anyhow::{Context, Result, bail};
use konklave_core::human;
use std::collections::HashSet;
use std::fs;
use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[derive(Clone)]
pub struct Rooms {
    data_dir: PathBuf,
}

impl Rooms {
    pub fn new(data_dir: PathBuf) -> Self {
        Rooms { data_dir }
    }

    /// Contains the folders of all rooms.
    pub fn folders(&self) -> PathBuf {
        self.data_dir.join("rooms")
    }

    fn control(&self, room: &Path) -> PathBuf {
        runtime_base(&self.data_dir).join("konklave-control").join(format!("{}.json", room_folder(room)))
    }

    /// Does a Konklave run this room right now?
    pub fn runs(&self, room: &Path) -> bool {
        // After a crash, the file is still there but nobody answers.
        Control::read(&self.control(room)).is_some_and(|control| {
            let address = (Ipv4Addr::LOCALHOST, control.port).into();
            TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_ok()
        })
    }

    /// Opens a room, or brings its window to the front if it is open already. `agents`: programs of the first models,
    /// if the room is new.
    pub async fn open(&self, room: &Path, agents: &[String], window: bool) -> Result<()> {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("--no-update");
        if default_data_dir().ok().as_ref() != Some(&self.data_dir) {
            command.arg("--data-dir").arg(&self.data_dir);
        }
        if !window {
            command.arg("--no-open");
        }
        for harness in agents {
            command.arg(format!("--agent={harness}={harness}"));
        }
        command.arg("--").arg(room).stdin(Stdio::null());
        let output = tokio::time::timeout(Duration::from_secs(60), command.output());
        let output = output.await.with_context(|| human!("start.no_answer"))??;
        if !output.status.success() {
            bail!("{}", String::from_utf8_lossy(&output.stderr).trim().trim_start_matches("Error: "));
        }
        Ok(())
    }

    /// Removes everything that Konklave keeps of a room. The project and the chats of the programs stay, except those
    /// that Antigravity keeps in the folder of the room.
    pub async fn remove(&self, room: &Path) -> Result<()> {
        let lock = match lock_room(&self.data_dir, room)? {
            Some(lock) => lock,
            None => {
                let control = Control::read(&self.control(room));
                control.with_context(|| human!("start.room_taken", path = room.display()))?.ask("stop").await?;
                self.wait_for_lock(room).await?
            }
        };
        let this = self.clone();
        let room = room.to_owned();
        tokio::task::spawn_blocking(move || this.remove_files(&room)).await??;
        drop(lock);
        Ok(())
    }

    async fn wait_for_lock(&self, room: &Path) -> Result<fs::File> {
        // The models get time to end.
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Some(lock) = lock_room(&self.data_dir, room)? {
                return Ok(lock);
            }
        }
        bail!(human!("start.no_answer"))
    }

    /// Only call this while holding the lock of the room.
    fn remove_files(&self, room: &Path) -> Result<()> {
        let name = room_folder(room);
        let folder = self.folders().join(&name);
        // Git has to forget the copies of the project, otherwise it would keep naming them.
        Trees::new(room.to_owned(), folder.join("worktrees")).tidy(&HashSet::new());
        let mut autostart = Autostart::new(&name, room, None)?;
        if autostart.on() {
            autostart.set(false)?;
        }
        for folder in [folder, self.data_dir.join("raeume").join(&name)] {
            match fs::remove_dir_all(&folder) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        // The room goes last. If something fails before, it stays in the list and can be tried again.
        Store::open(&self.data_dir.join("konklave.db"), &room.to_string_lossy())?.remove_room()
    }

    /// Removes the dialog of an agent from a room that nobody runs, and the agent with it.
    pub fn remove_column(&self, room: &Path, agent: &str) -> Result<()> {
        let Some(lock) = lock_room(&self.data_dir, room)? else { bail!(human!("room.running")) };
        let store = Store::open(&self.data_dir.join("konklave.db"), &room.to_string_lossy())?;
        let left: Vec<_> = store.agents()?.into_iter().map(|a| a.spec).filter(|a| a.name != agent).collect();
        let mut relations = store.relations()?;
        relations.remove(agent);
        store.save_relations(&relations)?;
        if store.writer()?.as_deref() == Some(agent) {
            // Not to everyone: the permission should never widen unnoticed.
            store.save_writer(left.first().map(|a| a.name.as_str()))?;
        }
        store.save_agents(&left)?;
        store.remove_records(agent)?;
        drop(lock);
        Ok(())
    }
}

/// The folder that a human typed, with `~` for their own one.
pub fn typed_folder(text: &str) -> Result<PathBuf> {
    let text = text.trim();
    let home = || std::env::home_dir().with_context(|| human!("start.no_home"));
    let path = match text.strip_prefix('~') {
        Some("") => home()?,
        Some(rest) if rest.starts_with(['/', '\\']) => home()?.join(&rest[1..]),
        _ => PathBuf::from(text),
    };
    if !path.is_absolute() {
        bail!(human!("room.no_path"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use konklave_core::{AgentSpec, EVERYONE, Entry, Record};

    #[test]
    fn a_folder_is_absolute_or_below_the_home_folder() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(typed_folder(" ~ ").unwrap(), home);
        assert_eq!(typed_folder("~/a b").unwrap(), home.join("a b"));
        assert_eq!(typed_folder(&home.to_string_lossy()).unwrap(), home);
        for bad in ["", "a/b", "~other/x", "."] {
            assert!(typed_folder(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_room_goes_completely_and_the_others_stay() {
        let data = std::env::temp_dir().join(format!("konklave-rooms-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let (one, two) = (data.join("one"), data.join("two"));
        let rooms = Rooms::new(data.clone());
        for room in [&one, &two] {
            fs::create_dir_all(room).unwrap();
            fs::create_dir_all(rooms.folders().join(room_folder(room)).join("shared")).unwrap();
            let store = Store::open(&data.join("konklave.db"), &room.to_string_lossy()).unwrap();
            store.save_agents(&[AgentSpec::new("a", "sim"), AgentSpec::new("b", "sim")]).unwrap();
            store.save_writer(Some("a")).unwrap();
            let mut relations = store.relations().unwrap();
            relations.set("a", &[EVERYONE.to_owned()], &[], &["a".into(), "b".into()]).unwrap();
            store.save_relations(&relations).unwrap();
            for (seq, agent) in [(1, "a"), (2, "b")] {
                let entry = Entry::Message { text: "x".into() };
                store.save_record(&Record { seq, agent: agent.into(), turn: 1, at: seq, entry }).unwrap();
            }
        }
        let held = lock_room(&data, &two).unwrap().unwrap();
        assert!(rooms.remove_column(&two, "a").is_err(), "somebody runs it");
        drop(held);
        rooms.remove_column(&two, "a").unwrap();
        let store = Store::open(&data.join("konklave.db"), &two.to_string_lossy()).unwrap();
        assert_eq!(store.writer().unwrap().as_deref(), Some("b"));
        assert_eq!(store.records().unwrap().len(), 1);
        assert!(store.relations().unwrap().co.is_empty());

        rooms.remove(&one).await.unwrap();
        let left: Vec<_> = store.rooms().unwrap().into_iter().map(|room| room.path).collect();
        assert_eq!(left, [two.to_string_lossy()]);
        assert!(!rooms.folders().join(room_folder(&one)).exists() && one.is_dir(), "the project stays");
        assert!(rooms.folders().join(room_folder(&two)).exists());
        let _ = fs::remove_dir_all(&data);
    }
}
