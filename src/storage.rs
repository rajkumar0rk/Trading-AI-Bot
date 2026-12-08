use rusqlite::Connection;
use std::{error::Error, fs, path::Path, time::Duration};

pub fn initialize(path: &Path) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(path)?;
    let mut conn = Connection::open(path.join("trading-ai.sqlite3"))?;
    conn.busy_timeout(Duration::from_secs(3))?;
    migrate(&mut conn)?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match version {
        0 => {
            tx.execute_batch(
                "CREATE TABLE app_metadata (
                    key TEXT PRIMARY KEY NOT NULL,
                    value TEXT NOT NULL
                );
                INSERT INTO app_metadata (key, value) VALUES ('foundation', 'm1');
                PRAGMA user_version = 1;",
            )?;
        }
        1 => {
            let _: String = tx.query_row(
                "SELECT value FROM app_metadata WHERE key = 'foundation'",
                [],
                |row| row.get(0),
            )?;
        }
        _ => return Err(rusqlite::Error::InvalidQuery),
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        migrate(&mut conn).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 1);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM app_metadata", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn rejects_unknown_schema() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        assert!(migrate(&mut conn).is_err());
    }
}
