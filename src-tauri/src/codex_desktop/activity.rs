//! Read the desktop's own active-turn marker. An isolated CLI sees a different
//! app-server. No marker only allows the normal quit request, never a forced exit.
use super::ExitError;
use rusqlite::{Connection, OpenFlags, config::DbConfig};
use std::{fs::File, io::ErrorKind, path::Path, time::Duration};

fn unavailable() -> ExitError {
    ExitError::Unavailable("无法确认 Codex 的任务状态。请从系统托盘手动退出 Codex 后重试。".into())
}

pub(super) fn check(home: &Path, started_ms: i64) -> Result<(), ExitError> {
    if started_ms <= 0 {
        return Err(unavailable());
    }
    let directory = home.join("sqlite");
    // SQLite may open the journal and WAL sidecars itself. Check them as well as
    // the database and its ancestors, even when the main file has no links.
    for name in [
        "codex.db",
        "codex.db-wal",
        "codex.db-shm",
        "codex.db-journal",
    ] {
        let path = directory.join(name);
        crate::recovery::checked_path(&path).map_err(|_| unavailable())?;
        match File::open(&path) {
            Ok(file) => crate::auth_file::check_links(&file).map_err(|_| unavailable())?,
            Err(e) if e.kind() == ErrorKind::NotFound && name != "codex.db" => {}
            Err(_) => return Err(unavailable()),
        }
    }
    match active(&directory.join("codex.db"), started_ms) {
        Ok(true) => Err(ExitError::Busy),
        Ok(false) => Ok(()),
        Err(_) => Err(unavailable()),
    }
}

fn active(path: &Path, started_ms: i64) -> rusqlite::Result<bool> {
    // Do not use immutable=1: recent starts and completions may only be in WAL.
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(150))?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM active_chat_turns WHERE observed_at_ms >= ?1)",
        [started_ms],
        |row| row.get(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Connection) {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("sqlite");
        fs::create_dir(&directory).unwrap();
        let writer = Connection::open(directory.join("codex.db")).unwrap();
        writer
            .execute_batch("CREATE TABLE active_chat_turns(observed_at_ms INTEGER NOT NULL)")
            .unwrap();
        (home, writer)
    }

    #[test]
    fn ignores_previous_launch_and_includes_start_boundary() {
        let (home, writer) = fixture();
        assert_eq!(check(home.path(), 100), Ok(()));
        writer
            .execute("INSERT INTO active_chat_turns VALUES (99)", [])
            .unwrap();
        assert_eq!(check(home.path(), 100), Ok(()));
        writer
            .execute("INSERT INTO active_chat_turns VALUES (100)", [])
            .unwrap();
        assert_eq!(check(home.path(), 100), Err(ExitError::Busy));
    }

    #[test]
    fn reads_committed_starts_and_completions_from_wal() {
        let (home, writer) = fixture();
        writer
            .execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             INSERT INTO active_chat_turns VALUES (201);",
            )
            .unwrap();
        assert!(home.path().join("sqlite/codex.db-wal").exists());
        assert_eq!(check(home.path(), 200), Err(ExitError::Busy));
        writer
            .execute_batch("BEGIN; DELETE FROM active_chat_turns;")
            .unwrap();
        assert_eq!(check(home.path(), 200), Err(ExitError::Busy));
        writer.execute_batch("COMMIT;").unwrap();
        assert_eq!(check(home.path(), 200), Ok(()));
    }

    #[test]
    fn missing_database_is_unknown_and_never_created() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("sqlite");
        fs::create_dir(&directory).unwrap();
        assert!(matches!(
            check(home.path(), 100),
            Err(ExitError::Unavailable(_))
        ));
        assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
    }

    #[test]
    fn rejects_missing_schema_and_locked_database() {
        let (home, writer) = fixture();
        writer.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        assert!(matches!(
            check(home.path(), 100),
            Err(ExitError::Unavailable(_))
        ));
        writer
            .execute_batch("ROLLBACK; DROP TABLE active_chat_turns;")
            .unwrap();
        assert!(matches!(
            check(home.path(), 100),
            Err(ExitError::Unavailable(_))
        ));
    }

    #[test]
    fn refuses_linked_database_or_sidecar() {
        let (home, writer) = fixture();
        drop(writer);
        let directory = home.path().join("sqlite");
        let outside = home.path().join("other.db");
        fs::write(&outside, []).unwrap();
        let wal = directory.join("codex.db-wal");
        fs::hard_link(&outside, &wal).unwrap();
        assert!(matches!(
            check(home.path(), 100),
            Err(ExitError::Unavailable(_))
        ));
        fs::remove_file(wal).unwrap();
        fs::hard_link(directory.join("codex.db"), home.path().join("linked.db")).unwrap();
        assert!(matches!(
            check(home.path(), 100),
            Err(ExitError::Unavailable(_))
        ));
    }

    #[test]
    #[ignore = "read-only check, requires an active desktop turn"]
    fn detects_active_desktop_turn() {
        let mut home = std::path::PathBuf::from(crate::runtime::codex_home().unwrap());
        if !home.join("sqlite/codex.db").is_file() {
            home =
                std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap()).join(".codex");
        }
        let processes = super::super::discover_processes().unwrap();
        let started_ms = super::super::primary(&processes)
            .unwrap()
            .identity
            .started_ms()
            .unwrap();
        assert_eq!(check(&home, started_ms), Err(ExitError::Busy));
    }
}
