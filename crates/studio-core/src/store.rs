//! Project library: every image and the full recipe that made it.

use crate::Result;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Generation {
    pub id: String,
    pub created_at: i64,
    /// "generate", "edit" or "import".
    pub kind: String,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub seed: i64,
    pub steps: u32,
    pub model: String,
    /// The image this one was edited from.
    pub parent_id: Option<String>,
    /// Extra reference image paths (beyond the parent).
    pub references: Vec<String>,
    pub path: String,
    pub thumb: String,
    pub seconds: f64,
    pub snapback: bool,
    pub favorite: bool,
}

pub struct Store {
    conn: Mutex<Connection>,
}

const COLS: &str = "id, created_at, kind, prompt, width, height, seed, steps, model, parent_id, refs, path, thumb, seconds, snapback, favorite";

fn row_to_gen(r: &Row) -> rusqlite::Result<Generation> {
    let refs: String = r.get(10)?;
    Ok(Generation {
        id: r.get(0)?,
        created_at: r.get(1)?,
        kind: r.get(2)?,
        prompt: r.get(3)?,
        width: r.get(4)?,
        height: r.get(5)?,
        seed: r.get(6)?,
        steps: r.get(7)?,
        model: r.get(8)?,
        parent_id: r.get(9)?,
        references: serde_json::from_str(&refs).unwrap_or_default(),
        path: r.get(11)?,
        thumb: r.get(12)?,
        seconds: r.get(13)?,
        snapback: r.get(14)?,
        favorite: r.get(15)?,
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS generations (
               id TEXT PRIMARY KEY,
               created_at INTEGER NOT NULL,
               kind TEXT NOT NULL,
               prompt TEXT NOT NULL,
               width INTEGER NOT NULL,
               height INTEGER NOT NULL,
               seed INTEGER NOT NULL,
               steps INTEGER NOT NULL,
               model TEXT NOT NULL,
               parent_id TEXT,
               refs TEXT NOT NULL DEFAULT '[]',
               path TEXT NOT NULL,
               thumb TEXT NOT NULL DEFAULT '',
               seconds REAL NOT NULL DEFAULT 0,
               snapback INTEGER NOT NULL DEFAULT 0,
               favorite INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS generations_created ON generations(created_at DESC);
             CREATE INDEX IF NOT EXISTS generations_parent ON generations(parent_id);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub fn insert(&self, g: &Generation) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!("INSERT INTO generations ({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)"),
            params![
                g.id,
                g.created_at,
                g.kind,
                g.prompt,
                g.width,
                g.height,
                g.seed,
                g.steps,
                g.model,
                g.parent_id,
                serde_json::to_string(&g.references).unwrap_or_else(|_| "[]".into()),
                g.path,
                g.thumb,
                g.seconds,
                g.snapback,
                g.favorite
            ],
        )?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Option<Generation>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(&format!("SELECT {COLS} FROM generations WHERE id = ?1"), [id], row_to_gen)
            .optional()?)
    }

    pub fn list(&self, limit: u32, offset: u32) -> Result<Vec<Generation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLS} FROM generations ORDER BY created_at DESC, rowid DESC LIMIT ?1 OFFSET ?2"
        ))?;
        let rows = stmt.query_map(params![limit, offset], row_to_gen)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn children(&self, id: &str) -> Result<Vec<Generation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLS} FROM generations WHERE parent_id = ?1 ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([id], row_to_gen)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The edit chain that led to `id`, oldest first, ending with `id` itself.
    pub fn lineage(&self, id: &str) -> Result<Vec<Generation>> {
        let mut chain = Vec::new();
        let mut cursor = Some(id.to_string());
        while let Some(cur) = cursor {
            if chain.len() > 512 {
                break; // defensive: a cycle should be impossible
            }
            match self.get(&cur)? {
                Some(g) => {
                    cursor = g.parent_id.clone();
                    chain.push(g);
                }
                None => break,
            }
        }
        chain.reverse();
        Ok(chain)
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE generations SET favorite = ?2 WHERE id = ?1", params![id, favorite])?;
        Ok(())
    }

    /// Removes the row and detaches children so their history strip still works.
    pub fn delete(&self, id: &str) -> Result<Option<Generation>> {
        let existing = self.get(id)?;
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE generations SET parent_id = NULL WHERE parent_id = ?1", [id])?;
        conn.execute("DELETE FROM generations WHERE id = ?1", [id])?;
        Ok(existing)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}
