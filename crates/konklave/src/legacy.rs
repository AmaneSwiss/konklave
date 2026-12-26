//! Takes over what older versions left behind. The folders of a room once had German names.

use crate::store::Store;
use crate::trees::Trees;
use anyhow::{Context, Result};
use konklave_adapters::private_dir;
use std::fs;
use std::path::Path;

/// Old folders and what they are called now.
const FOLDERS: [(&str, &str); 3] = [("bilder", "images"), ("austausch", "shared"), ("baeume", "worktrees")];

/// Moves the folder of one room from `raeume` to `new`. The other rooms stay where they are until they are opened
/// themselves, because an older Konklave could still be running them.
///
/// Only call this while holding the lock of the room. Whatever is interrupted continues with the next start.
pub fn move_room(data_dir: &Path, room: &str, new: &Path, store: &Store, trees: &Trees) -> Result<()> {
    let rooms = data_dir.join("raeume");
    let old = rooms.join(room);
    if !old.is_dir() {
        return Ok(());
    }
    private_dir(new)?;
    for (from, to) in FOLDERS {
        let (from, to) = (old.join(from), new.join(to));
        // First the paths in open tasks: if the program ends in between, the next start still moves the folder.
        store.move_paths(&from, &to)?;
        move_folder(&from, &to).with_context(|| format!("{} → {}", from.display(), to.display()))?;
    }
    // Nobody needs the old log badly enough to keep a room closed.
    let _ = fs::rename(old.join("hintergrund.log"), new.join("background.log"));
    trees.repair();
    // Both only disappear if they are empty.
    let _ = fs::remove_dir(old);
    let _ = fs::remove_dir(rooms);
    Ok(())
}

/// If both exist, an older version was in use again in the meantime. Nothing is overwritten.
fn move_folder(from: &Path, to: &Path) -> Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    if !to.exists() {
        return Ok(fs::rename(from, to)?);
    }
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if !target.exists() {
            fs::rename(entry.path(), target)?;
        }
    }
    let _ = fs::remove_dir(from);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    struct Place(PathBuf);

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_old_room_moves_with_its_open_copies() {
        let place = Place(std::env::temp_dir().join(format!("konklave-legacy-{}", std::process::id())));
        let _ = fs::remove_dir_all(&place.0);
        let data = &place.0;
        // Joined one by one, like the program does: Windows would keep a slash inside a text as it is.
        let (rooms, project) = (data.join("raeume"), data.join("project"));
        let (old, new) = (rooms.join("a"), data.join("rooms").join("a"));
        for folder in ["bilder", "austausch"] {
            fs::create_dir_all(old.join(folder)).unwrap();
        }
        fs::create_dir_all(rooms.join("b")).unwrap();
        fs::write(old.join("bilder/bild-1.png"), "old").unwrap();
        fs::write(old.join("hintergrund.log"), "log").unwrap();
        // An image that is already in the new place is not overwritten.
        fs::create_dir_all(new.join("images")).unwrap();
        fs::write(old.join("bilder/same.png"), "old").unwrap();
        fs::write(new.join("images/same.png"), "new").unwrap();

        fs::create_dir(&project).unwrap();
        let init = Command::new("git").args(["init", "--quiet"]).current_dir(&project).status().unwrap();
        assert!(init.success());
        fs::write(project.join("a.txt"), "a\n").unwrap();
        let copy = Trees::new(project.clone(), old.join("baeume")).create(1).unwrap();
        let store = Store::open(&data.join("konklave.db"), "room").unwrap();
        store.save_pending(&serde_json::json!({ "paused": [copy] }).to_string()).unwrap();

        let trees = Trees::new(project, new.join("worktrees"));
        for _ in 0..2 {
            move_room(data, "a", &new, &store, &trees).unwrap();
        }
        assert_eq!(fs::read_to_string(new.join("images/bild-1.png")).unwrap(), "old");
        assert_eq!(fs::read_to_string(new.join("images/same.png")).unwrap(), "new");
        assert_eq!(fs::read_to_string(new.join("background.log")).unwrap(), "log");
        assert!(new.join("shared").is_dir());
        assert!(old.join("bilder/same.png").exists() && !old.join("baeume").exists());
        assert!(rooms.join("b").is_dir(), "other rooms stay");

        // With a separator at the end, like `create` returns it.
        let copy = new.join("worktrees").join("1").join("");
        let pending = serde_json::to_value(store.pending().unwrap()).unwrap();
        assert_eq!(pending["paused"], serde_json::json!([copy]));
        fs::write(copy.join("a.txt"), "b\n").unwrap();
        assert_eq!(trees.collect(1).unwrap().len(), 1);
        assert!(trees.apply(1).is_ok());
        trees.remove(1).unwrap();
        assert!(!copy.exists());
    }
}
