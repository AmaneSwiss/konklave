//! SQLite store: history, agents and relations per room.

use crate::settings::Settings;
use anyhow::Result;
use konklave_core::{AgentSpec, McpServer, Millis, Pending, Record, Relations};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS rooms (
    path TEXT PRIMARY KEY, relations TEXT NOT NULL DEFAULT '{}', writer TEXT
);
CREATE TABLE IF NOT EXISTS agents (
    room TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL, spec TEXT NOT NULL,
    session_id TEXT, PRIMARY KEY (room, name)
);
CREATE TABLE IF NOT EXISTS records (
    room TEXT NOT NULL, seq INTEGER NOT NULL, agent TEXT NOT NULL, turn INTEGER NOT NULL,
    at INTEGER NOT NULL, entry TEXT NOT NULL, PRIMARY KEY (room, seq)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS chats (harness TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (harness, id));
CREATE TABLE IF NOT EXISTS hidden (harness TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (harness, id));
CREATE TABLE IF NOT EXISTS titles (kind TEXT NOT NULL, id TEXT NOT NULL, title TEXT NOT NULL, PRIMARY KEY (kind, id));
CREATE TABLE IF NOT EXISTS orders (id INTEGER PRIMARY KEY, room TEXT NOT NULL, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY CHECK (id = 1), value TEXT NOT NULL);
";

/// Columns that do not exist yet in older files.
const ADDED: [(&str, &str, &str); 3] = [
    ("rooms", "servers", "TEXT NOT NULL DEFAULT '[]'"),
    ("rooms", "pending", "TEXT NOT NULL DEFAULT '{}'"),
    ("rooms", "used_at", "INTEGER NOT NULL DEFAULT 0"),
];

pub struct Store {
    db: Connection,
    room: String,
}

/// A room as the list of all rooms shows it.
#[derive(Debug, Serialize)]
pub struct RoomInfo {
    pub path: String,
    pub columns: Vec<Column>,
}

/// The dialog with one agent. It stays when the agent leaves the room.
#[derive(Debug, Default, Serialize)]
pub struct Column {
    pub agent: String,
    /// Missing if the agent has left.
    pub harness: Option<String>,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub entries: u64,
    pub updated_at: Millis,
    /// Given by the human.
    pub title: Option<String>,
    /// At work for this agent, without a column of its own.
    pub helps: Option<String>,
}

/// A stored agent and the session of its harness.
pub struct SavedAgent {
    pub spec: AgentSpec,
    pub session_id: Option<String>,
}

/// Folders of the rooms that a human has used, the last one first.
pub fn used_rooms(file: &Path) -> Result<Vec<String>> {
    // Rooms from before this was noted have only their entries to go by.
    let sql = "SELECT path, coalesce((SELECT max(at) FROM records WHERE room = path), 0) AS entry FROM rooms
               WHERE used_at > 0 OR entry > 0 ORDER BY used_at DESC, entry DESC";
    let db = connect(file)?;
    let mut query = db.prepare(sql)?;
    let rooms = query.query_map([], |r| r.get(0))?;
    Ok(rooms.collect::<Result<_, _>>()?)
}

fn connect(file: &Path) -> Result<Connection> {
    let db = Connection::open(file)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch(SCHEMA)?;
    for (table, column, kind) in ADDED {
        let sql = "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2";
        if db.query_row(sql, [table, column], |r| r.get::<_, i64>(0))? == 0 {
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    Ok(db)
}

impl Store {
    pub fn open(file: &Path, room: &str) -> Result<Self> {
        let db = connect(file)?;
        db.execute("INSERT OR IGNORE INTO rooms (path) VALUES (?1)", [room])?;
        Ok(Store { db, room: room.to_owned() })
    }

    pub fn relations(&self) -> Result<Relations> {
        let text: Option<String> = self
            .db
            .query_row("SELECT relations FROM rooms WHERE path = ?1", [&self.room], |r| r.get(0))
            .optional()?;
        Ok(text.filter(|t| t != "{}").map(|t| serde_json::from_str(&t)).transpose()?.unwrap_or_default())
    }

    pub fn save_relations(&self, relations: &Relations) -> Result<()> {
        let text = serde_json::to_string(relations)?;
        self.db.execute("UPDATE rooms SET relations = ?2 WHERE path = ?1", params![self.room, text])?;
        Ok(())
    }

    /// The human has this room in front of them.
    pub fn save_used(&self, now: Millis) -> Result<()> {
        self.db.execute("UPDATE rooms SET used_at = ?2 WHERE path = ?1", params![self.room, now])?;
        Ok(())
    }

    pub fn writer(&self) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT writer FROM rooms WHERE path = ?1", [&self.room], |r| r.get(0))?)
    }

    pub fn save_writer(&self, writer: Option<&str>) -> Result<()> {
        self.db.execute("UPDATE rooms SET writer = ?2 WHERE path = ?1", params![self.room, writer])?;
        Ok(())
    }

    pub fn servers(&self) -> Result<Vec<McpServer>> {
        let sql = "SELECT servers FROM rooms WHERE path = ?1";
        Ok(serde_json::from_str(&self.db.query_row(sql, [&self.room], |r| r.get::<_, String>(0))?)?)
    }

    pub fn save_servers(&self, servers: &[McpServer]) -> Result<()> {
        let text = serde_json::to_string(servers)?;
        self.db.execute("UPDATE rooms SET servers = ?2 WHERE path = ?1", params![self.room, text])?;
        Ok(())
    }

    /// Open requests, messages and triggers from the last run.
    pub fn pending(&self) -> Result<Pending> {
        let sql = "SELECT pending FROM rooms WHERE path = ?1";
        let text: String = self.db.query_row(sql, [&self.room], |r| r.get(0))?;
        // Losing open requests is better than a room that no longer opens.
        let unreadable = |e: &serde_json::Error| tracing::warn!("Open requests unreadable: {e}");
        Ok(serde_json::from_str(&text).inspect_err(unreadable).unwrap_or_default())
    }

    pub fn save_pending(&self, text: &str) -> Result<()> {
        self.db.execute("UPDATE rooms SET pending = ?2 WHERE path = ?1", params![self.room, text])?;
        Ok(())
    }

    /// Adjusts the paths in what is still open, after a folder was moved.
    pub fn move_paths(&self, from: &Path, to: &Path) -> Result<()> {
        // The way JSON writes them, without the quotation marks: a path can be anywhere in a text.
        let written = |path: &Path| {
            let text = serde_json::to_string(&path.to_string_lossy())?;
            anyhow::Ok(text[1..text.len() - 1].to_owned())
        };
        let sql = "UPDATE rooms SET pending = replace(pending, ?2, ?3) WHERE path = ?1";
        self.db.execute(sql, params![self.room, written(from)?, written(to)?])?;
        Ok(())
    }

    pub fn settings(&self) -> Result<Settings> {
        let sql = "SELECT value FROM settings WHERE id = 1";
        let text: Option<String> = self.db.query_row(sql, [], |r| r.get(0)).optional()?;
        // A newer version could know values that this one does not. No start should fail because of that.
        let read = |text: String| {
            serde_json::from_str(&text).inspect_err(|e| tracing::warn!("Settings unreadable: {e}")).ok()
        };
        Ok(text.and_then(read).unwrap_or_default())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let text = serde_json::to_string(settings)?;
        self.db.execute("INSERT OR REPLACE INTO settings (id, value) VALUES (1, ?1)", [text])?;
        Ok(())
    }

    pub fn agents(&self) -> Result<Vec<SavedAgent>> {
        let sql = "SELECT spec, session_id FROM agents WHERE room = ?1 ORDER BY position";
        let mut query = self.db.prepare(sql)?;
        let rows = query.query_map([&self.room], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        rows.map(|row| {
            let (spec, session_id) = row?;
            Ok(SavedAgent { spec: serde_json::from_str(&spec)?, session_id })
        })
        .collect()
    }

    /// Brings the stored agents in line with the room. Sessions are kept.
    pub fn save_agents(&self, specs: &[AgentSpec]) -> Result<()> {
        for (position, spec) in specs.iter().enumerate() {
            self.db.execute(
                "INSERT INTO agents (room, name, position, spec) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (room, name) DO UPDATE SET position = ?3, spec = ?4",
                params![self.room, spec.name, position, serde_json::to_string(spec)?],
            )?;
        }
        let keep = serde_json::to_string(&specs.iter().map(|s| &s.name).collect::<Vec<_>>())?;
        self.db.execute(
            "DELETE FROM agents WHERE room = ?1 AND name NOT IN (SELECT value FROM json_each(?2))",
            params![self.room, keep],
        )?;
        Ok(())
    }

    pub fn save_session(&self, agent: &str, session_id: Option<&str>) -> Result<()> {
        self.db.execute(
            "UPDATE agents SET session_id = ?3 WHERE room = ?1 AND name = ?2",
            params![self.room, agent, session_id],
        )?;
        Ok(())
    }

    /// Remembers that Konklave started this chat of a program.
    pub fn save_chat(&self, harness: &str, id: &str) -> Result<()> {
        self.db.execute("INSERT OR IGNORE INTO chats (harness, id) VALUES (?1, ?2)", [harness, id])?;
        Ok(())
    }

    /// Ids of the chats that Konklave started.
    pub fn own_chats(&self, harness: &str) -> Result<HashSet<String>> {
        let mut query = self.db.prepare("SELECT id FROM chats WHERE harness = ?1")?;
        let rows = query.query_map([harness], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Remembers that the human removed this chat. VS Code goes on listing it.
    pub fn hide_chat(&self, harness: &str, id: &str) -> Result<()> {
        self.db.execute("INSERT OR IGNORE INTO hidden (harness, id) VALUES (?1, ?2)", [harness, id])?;
        Ok(())
    }

    /// Program and id of the chats that the human removed.
    pub fn hidden_chats(&self) -> Result<HashSet<(String, String)>> {
        let mut query = self.db.prepare("SELECT harness, id FROM hidden")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn records(&self) -> Result<Vec<Record>> {
        self.records_in(&self.room)
    }

    pub fn records_in(&self, room: &str) -> Result<Vec<Record>> {
        let sql = "SELECT seq, agent, turn, at, entry FROM records WHERE room = ?1 ORDER BY seq";
        let mut query = self.db.prepare(sql)?;
        let rows = query
            .query_map([room], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?)))?;
        rows.map(|row| {
            let (seq, agent, turn, at, entry) = row?;
            Ok(Record { seq, agent, turn, at, entry: serde_json::from_str(&entry)? })
        })
        .collect()
    }

    pub fn save_record(&self, record: &Record) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO records (room, seq, agent, turn, at, entry)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.room,
                record.seq,
                record.agent,
                record.turn,
                record.at,
                serde_json::to_string(&record.entry)?
            ],
        )?;
        Ok(())
    }

    /// All rooms with the dialogs in them.
    pub fn rooms(&self) -> Result<Vec<RoomInfo>> {
        let mut rooms: BTreeMap<String, BTreeMap<String, Column>> = BTreeMap::new();
        for row in self.db.prepare("SELECT path FROM rooms")?.query_map([], |r| r.get(0))? {
            rooms.insert(row?, BTreeMap::new());
        }
        let sql = "SELECT room, agent, count(*), max(at) FROM records GROUP BY room, agent";
        let mut query = self.db.prepare(sql)?;
        let rows = query.query_map([], |r| {
            let column =
                Column { agent: r.get(1)?, entries: r.get(2)?, updated_at: r.get(3)?, ..Column::default() };
            Ok((r.get::<_, String>(0)?, column))
        })?;
        for row in rows {
            let (room, column) = row?;
            rooms.entry(room).or_default().insert(column.agent.clone(), column);
        }
        let mut query = self.db.prepare("SELECT room, name, spec, session_id FROM agents")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?)))?;
        for row in rows {
            let (room, agent, spec, session_id): (String, String, _, _) = row?;
            let spec: AgentSpec = serde_json::from_str(&spec)?;
            let column = rooms.entry(room).or_default().entry(agent.clone()).or_default();
            (column.agent, column.session_id) = (agent, session_id);
            (column.harness, column.model, column.helps) = (Some(spec.harness), spec.choice.model, spec.helps);
        }
        let mut titles = self.titles(COLUMN)?;
        let room = |(path, columns): (String, BTreeMap<String, Column>)| {
            let mut columns: Vec<_> = columns.into_values().collect();
            for column in &mut columns {
                column.title = titles.remove(&column_id(&path, &column.agent));
            }
            columns.sort_by_key(|column| std::cmp::Reverse(column.updated_at));
            RoomInfo { path, columns }
        };
        Ok(rooms.into_iter().map(room).collect())
    }

    /// Forgets the whole room. Afterwards this store is of no use any more.
    pub fn remove_room(self) -> Result<()> {
        let all = self.db.unchecked_transaction()?;
        for (table, column) in [("records", "room"), ("agents", "room"), ("orders", "room"), ("rooms", "path")] {
            all.execute(&format!("DELETE FROM {table} WHERE {column} = ?1"), [&self.room])?;
        }
        all.execute(
            "DELETE FROM titles WHERE kind = ?1 AND substr(id, 1, length(?2)) = ?2",
            [COLUMN, &column_id(&self.room, "")],
        )?;
        Ok(all.commit()?)
    }

    /// Forgets the dialog with one agent.
    pub fn remove_records(&self, agent: &str) -> Result<()> {
        self.db.execute("DELETE FROM records WHERE room = ?1 AND agent = ?2", [&self.room, agent])?;
        self.save_title(COLUMN, &column_id(&self.room, agent), "")
    }

    /// Forgets the dialogs of this room and the sessions of its agents, and keeps `pending` and `agents` of what was
    /// there. All of it or nothing: half a room would continue conversations that nobody sees any more.
    pub fn clear(&self, pending: &Pending, agents: &[AgentSpec]) -> Result<()> {
        let all = self.db.unchecked_transaction()?;
        all.execute("UPDATE agents SET session_id = NULL WHERE room = ?1", [&self.room])?;
        self.save_agents(agents)?;
        self.save_pending(&serde_json::to_string(pending)?)?;
        all.execute("DELETE FROM records WHERE room = ?1", [&self.room])?;
        all.execute(
            "DELETE FROM titles WHERE kind = ?1 AND substr(id, 1, length(?2)) = ?2",
            [COLUMN, &column_id(&self.room, "")],
        )?;
        Ok(all.commit()?)
    }

    /// Titles that the human gave, by id. `kind`: a program, or [`COLUMN`].
    pub fn titles(&self, kind: &str) -> Result<HashMap<String, String>> {
        let mut query = self.db.prepare("SELECT id, title FROM titles WHERE kind = ?1")?;
        let rows = query.query_map([kind], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Without a title, the original one applies again.
    pub fn save_title(&self, kind: &str, id: &str, title: &str) -> Result<()> {
        if title.is_empty() {
            self.db.execute("DELETE FROM titles WHERE kind = ?1 AND id = ?2", [kind, id])?;
        } else {
            let sql = "INSERT OR REPLACE INTO titles (kind, id, title) VALUES (?1, ?2, ?3)";
            self.db.execute(sql, [kind, id, title])?;
        }
        Ok(())
    }

    /// Leaves something to do for the Konklave that runs `room`.
    pub fn save_order(&self, room: &str, order: &str) -> Result<()> {
        self.db.execute("INSERT INTO orders (room, value) VALUES (?1, ?2)", [room, order])?;
        Ok(())
    }

    /// What others have left for this room. Every order comes only once, even if it fails.
    pub fn take_orders(&self) -> Result<Vec<String>> {
        let mut query = self.db.prepare("DELETE FROM orders WHERE room = ?1 RETURNING id, value")?;
        let rows = query.query_map([&self.room], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)))?;
        let mut orders = rows.collect::<Result<Vec<_>, _>>()?;
        orders.sort();
        Ok(orders.into_iter().map(|(_, order)| order).collect())
    }
}

/// Kind of the titles that belong to the dialogs in rooms.
pub const COLUMN: &str = "room";

/// Names the dialog with an agent across all rooms. No name of an agent contains a line break.
pub fn column_id(room: &str, agent: &str) -> String {
    format!("{room}\n{agent}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use konklave_core::Entry;

    #[test]
    fn the_room_used_last_comes_first() {
        let file = std::env::temp_dir().join(format!("konklave-used-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert!(used_rooms(&file).unwrap().is_empty());
        let room = |name: &str| Store::open(&file, name).unwrap();
        let entry =
            |seq, at| Record { seq, agent: "a".into(), turn: 1, at, entry: Entry::Message { text: "x".into() } };
        room("/only-started");
        room("/old").save_record(&entry(1, 10)).unwrap();
        room("/newer").save_record(&entry(1, 20)).unwrap();
        assert_eq!(used_rooms(&file).unwrap(), ["/newer", "/old"], "from before it was noted");
        room("/first").save_used(5).unwrap();
        room("/second").save_used(6).unwrap();
        assert_eq!(used_rooms(&file).unwrap(), ["/second", "/first", "/newer", "/old"]);
        room("/first").save_used(7).unwrap();
        assert_eq!(used_rooms(&file).unwrap()[0], "/first");
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", file.display()));
        }
    }
}
