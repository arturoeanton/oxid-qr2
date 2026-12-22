//! What the IDE remembers, in one SQLite file on this computer:
//! `~/.config/oxid-qr2/oxid-qr2.db`.
//!
//! Three tables of JSON documents: `projects` (the user's programs with their
//! forms), `exercises` (the answers) and `settings` (panel layout, view mode,
//! finished lessons…). The
//! server does not interpret them. The page receives everything embedded in
//! its own HTML, so it starts with the right state, and then writes back one
//! document at a time: two tabs never overwrite each other's projects.

use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};
use std::path::Path;

/// Longest key accepted; project names are limited to 40 characters by the IDE.
const MAX_KEY: usize = 100;

fn open(dir: &Path) -> Result<Connection, String> {
    let file = dir.join("oxid-qr2.db");
    let fail = |e: String| format!("could not open {}: {e}", file.display());
    std::fs::create_dir_all(dir).map_err(|e| fail(e.to_string()))?;
    #[cfg(unix)]
    {
        // Private from its first byte, and also if an older version created it.
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Once it exists it is never opened outside SQLite: closing any descriptor of
        // a file drops the locks of this process on it, also those of a write that
        // another thread has halfway, and a second oxid-qr2 would then write on top.
        match std::fs::OpenOptions::new().create_new(true).append(true).mode(0o600).open(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(fail(e.to_string())),
            _ => {}
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).map_err(|e| fail(e.to_string()))?;
    }
    let db = Connection::open(&file).map_err(|e| fail(e.to_string()))?;
    // Another oxid-qr2 on a different port may be using the same file.
    db.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| fail(e.to_string()))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS projects (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS exercises (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL) WITHOUT ROWID;",
    )
    .map_err(|e| fail(e.to_string()))?;
    Ok(db)
}

/// The table names are the only part of a statement that comes from a URL.
fn table(name: &str) -> Result<&'static str, String> {
    match name {
        "projects" => Ok("projects"),
        "settings" => Ok("settings"),
        "exercises" => Ok("exercises"),
        _ => Err(format!("unknown table `{name}`")),
    }
}

/// `{"projects": {name: …}, "settings": {key: …}, "exercises": {id: …}}`, and
/// `"damaged": ["table/key"]` if some entry cannot be read: the others still load.
pub fn load(dir: &Path) -> Result<Value, String> {
    let db = open(dir)?;
    let mut damaged: Vec<String> = Vec::new();
    let mut read = |table: &str| -> Result<Value, String> {
        let mut query = db.prepare(&format!("SELECT key, value FROM {table}")).map_err(|e| e.to_string())?;
        let rows = query.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?;
        let mut all = Map::new();
        for row in rows {
            let (key, text) = row.map_err(|e| e.to_string())?;
            match serde_json::from_str(&text) {
                Ok(value) => drop(all.insert(key, value)),
                Err(_) => damaged.push(format!("{table}/{key}")),
            }
        }
        Ok(all.into())
    };
    let mut out = json!({"projects": read("projects")?, "settings": read("settings")?, "exercises": read("exercises")?});
    if !damaged.is_empty() {
        out["damaged"] = json!(damaged);
    }
    Ok(out)
}

pub fn put(dir: &Path, name: &str, key: &str, value: &Value) -> Result<(), String> {
    let table = table(name)?;
    if key.is_empty() || key.chars().count() > MAX_KEY {
        return Err(format!("the name must have between 1 and {MAX_KEY} characters"));
    }
    let sql = format!("INSERT INTO {table} (key, value, updated_at) VALUES (?1, ?2, datetime('now')) ON CONFLICT (key) DO UPDATE SET value = ?2, updated_at = datetime('now')");
    open(dir)?.execute(&sql, params![key, value.to_string()]).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn delete(dir: &Path, name: &str, key: &str) -> Result<(), String> {
    open(dir)?.execute(&format!("DELETE FROM {} WHERE key = ?1", table(name)?), params![key]).map_err(|e| e.to_string())?;
    Ok(())
}

/// Empties one table: the IDE goes back to its defaults, or to no projects.
pub fn clear(dir: &Path, name: &str) -> Result<(), String> {
    open(dir)?.execute(&format!("DELETE FROM {}", table(name)?), []).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_survive_reopening_and_tables_are_cleared_separately() {
        let dir = std::env::temp_dir().join(format!("oxid-qr2-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bell = json!({"main": "bell.qr2", "files": {"bell.qr2": "h q[0]; // ⟨ψ| \"quoted\"'"}});
        put(&dir, "projects", "bell", &json!({"main": "old"})).unwrap();
        put(&dir, "projects", "bell", &bell).unwrap();
        put(&dir, "projects", "x'; DROP TABLE projects; --", &json!(1)).unwrap();
        put(&dir, "settings", "mode", &json!("lab")).unwrap();
        let all = load(&dir).unwrap();
        assert_eq!(all["projects"]["bell"], bell);
        assert_eq!(all["projects"].as_object().unwrap().len(), 2);
        // A damaged entry is reported and the rest still loads.
        open(&dir).unwrap().execute("INSERT INTO projects VALUES ('torn', '{\"main\": ', '')", []).unwrap();
        let all = load(&dir).unwrap();
        assert_eq!((&all["projects"]["bell"], &all["damaged"]), (&bell, &json!(["projects/torn"])));
        delete(&dir, "projects", "torn").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("oxid-qr2.db")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        clear(&dir, "settings").unwrap();
        delete(&dir, "projects", "x'; DROP TABLE projects; --").unwrap();
        assert_eq!(load(&dir).unwrap(), json!({"projects": {"bell": bell}, "settings": {}, "exercises": {}}));
        assert!(put(&dir, "sqlite_master", "a", &json!(1)).is_err());
        assert!(put(&dir, "projects", "", &json!(1)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
