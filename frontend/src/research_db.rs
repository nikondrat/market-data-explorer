//! Local SQLite DB for research conclusions and block links (blocks/research.db).
//! See design: workspaces/shared/docs/plans/2026-03-07-research-conclusions-db-design.md

use chrono::Utc;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// Path to research DB file: `{project_root}/blocks/research.db`.
pub fn db_path(project_root: &Path) -> PathBuf {
    project_root.join("blocks").join("research.db")
}

/// Ensure blocks/ exists, open or create DB, run schema if missing. Returns connection.
pub fn ensure_db(project_root: &Path) -> anyhow::Result<Connection> {
    let blocks_dir = project_root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;
    let path = db_path(project_root);
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS blocks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            step_index INTEGER NOT NULL,
            kind TEXT NOT NULL,
            file_basename TEXT NOT NULL,
            created_at_utc TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS block_links (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            from_block_id INTEGER NOT NULL,
            to_block_id INTEGER NOT NULL,
            link_type TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS conclusions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            block_id INTEGER NOT NULL,
            conclusion_text TEXT NOT NULL,
            created_at_utc TEXT NOT NULL,
            edge_found INTEGER,
            does_not_predict_direction INTEGER,
            FOREIGN KEY(block_id) REFERENCES blocks(id)
        );
        "#,
    )?;
    Ok(conn)
}

/// Insert a block row. Returns last_insert_rowid.
pub fn insert_block(
    conn: &Connection,
    step_index: usize,
    kind: &str,
    file_basename: &str,
) -> anyhow::Result<i64> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO blocks (step_index, kind, file_basename, created_at_utc) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![step_index as i64, kind, file_basename, now],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Insert a conclusion for a block.
pub fn insert_conclusion(
    conn: &Connection,
    block_id: i64,
    conclusion_text: &str,
    edge_found: Option<bool>,
    does_not_predict_direction: Option<bool>,
) -> anyhow::Result<()> {
    let now = Utc::now().to_rfc3339();
    let ef = edge_found.map(|b| b as i32);
    let dn = does_not_predict_direction.map(|b| b as i32);
    conn.execute(
        "INSERT INTO conclusions (block_id, conclusion_text, created_at_utc, edge_found, does_not_predict_direction) VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![block_id, conclusion_text, now, ef, dn],
    )?;
    Ok(())
}

/// Link two blocks (e.g. quant_follows_summary).
pub fn link_blocks(
    conn: &Connection,
    from_block_id: i64,
    to_block_id: i64,
    link_type: &str,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO block_links (from_block_id, to_block_id, link_type) VALUES (?1, ?2, ?3)",
        rusqlite::params![from_block_id, to_block_id, link_type],
    )?;
    Ok(())
}

/// Last N conclusion texts (newest first). For prompt context.
pub fn last_conclusions(conn: &Connection, limit: usize) -> anyhow::Result<Vec<String>> {
    let limit = limit as i64;
    let mut stmt = conn.prepare(
        "SELECT c.conclusion_text FROM conclusions c
         JOIN blocks b ON c.block_id = b.id
         ORDER BY b.step_index DESC, c.id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Block id by step_index and kind (e.g. "summary", "quant"). Returns None if not found.
pub fn get_block_id_by_step_and_kind(
    conn: &Connection,
    step_index: usize,
    kind: &str,
) -> anyhow::Result<Option<i64>> {
    let step = step_index as i64;
    let mut stmt = conn.prepare(
        "SELECT id FROM blocks WHERE step_index = ?1 AND kind = ?2 ORDER BY id DESC LIMIT 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![step, kind])?;
    if let Some(row) = rows.next()? {
        Ok(Some(row.get(0)?))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_ensure_db_creates_file_and_tables() {
        let tmp = std::env::temp_dir().join("research_db_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let conn = ensure_db(&tmp).unwrap();
        let path = db_path(&tmp);
        assert!(path.exists(), "research.db should exist");
        let n_blocks: i64 = conn
            .query_row("SELECT COUNT(*) FROM blocks", [], |r| r.get(0))
            .unwrap();
        let n_links: i64 = conn
            .query_row("SELECT COUNT(*) FROM block_links", [], |r| r.get(0))
            .unwrap();
        let n_conclusions: i64 = conn
            .query_row("SELECT COUNT(*) FROM conclusions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n_blocks, 0);
        assert_eq!(n_links, 0);
        assert_eq!(n_conclusions, 0);
        let _ = fs::remove_dir_all(&tmp);
    }
}
