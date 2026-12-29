use super::{Finding, Report, Signal};
use crate::shared::{errors::CoreError, progress::CancellationToken};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

impl Report {
    /// One committed baseline per path, without raw paths, file lists or process names.
    pub fn compare_and_save(
        &mut self,
        db: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        if freemydisk_platform::is_link_or_reparse_point(db) {
            return Err(CoreError::ReparsePointViolation(db.to_owned()));
        }
        let mut conn = Connection::open(db)?;
        conn.busy_timeout(std::time::Duration::from_millis(250))?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS baseline (
          id BLOB PRIMARY KEY, stamp BLOB NOT NULL, bytes INTEGER NOT NULL,
          captured INTEGER NOT NULL, stable INTEGER NOT NULL
        )",
        )?;
        for row in &mut self.items {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            if row.signals.contains(&Signal::Incomplete) || row.signals.contains(&Signal::Linked) {
                continue;
            }
            update(&tx, row, self.captured_at)?;
        }
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        tx.commit()?;
        self.history_saved = true;
        Ok(())
    }
}

fn update(conn: &Connection, row: &mut Finding, now: u64) -> Result<(), CoreError> {
    let id = blake3::hash(row.path.as_os_str().as_encoded_bytes());
    let mut lookup =
        conn.prepare_cached("SELECT stamp,bytes,captured,stable FROM baseline WHERE id=?1")?;
    let prior = lookup
        .query_row([id.as_bytes()], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, u64>(1)?,
                r.get::<_, u64>(2)?,
                r.get::<_, u64>(3)?,
            ))
        })
        .optional()?;
    if let Some((stamp, bytes, last, since)) = prior {
        if last > now {
            row.signal(Signal::FutureTime);
            return Ok(());
        }
        row.previous_bytes = Some(bytes);
        row.previous_at = Some(last);
        if stamp == row.stamp && bytes == row.bytes {
            row.stable_since = since.min(last);
        } else {
            row.signal(Signal::Changed);
        }
    }
    conn.prepare_cached("INSERT OR REPLACE INTO baseline VALUES (?1,?2,?3,?4,?5)")?
        .execute(params![
            id.as_bytes(),
            row.stamp,
            row.bytes,
            now,
            row.stable_since
        ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Kind, DAY};
    use super::*;

    fn sample(time: u64, size: u64, stamp: u8) -> Report {
        let mut r = Report {
            captured_at: time,
            ..Report::default()
        };
        let mut row = Finding::new("main", Path::new("private/logs"), Kind::Logs, time);
        row.bytes = size;
        row.stamp = [stamp; 32];
        r.items.push(row);
        r
    }
    #[test]
    fn growth_stability_partial_and_cancelled_scans() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("stats.db");
        let token = CancellationToken::new();
        let mut first = sample(DAY, 100, 1);
        first.compare_and_save(&db, &token).unwrap();
        assert!(first.items[0].previous_at.is_none());
        let mut second = sample(22 * DAY, 100, 1);
        second.compare_and_save(&db, &token).unwrap();
        assert_eq!(second.items[0].stable_since, DAY);
        let mut changed = sample(23 * DAY, 100, 2);
        changed.compare_and_save(&db, &token).unwrap();
        assert!(changed.items[0].signals.contains(&Signal::Changed));
        assert_eq!(changed.items[0].stable_since, 23 * DAY);
        let mut partial = sample(24 * DAY, 50, 3);
        partial.items[0].signal(Signal::Incomplete);
        partial.compare_and_save(&db, &token).unwrap();
        let stop = CancellationToken::new();
        stop.cancel();
        assert!(matches!(
            sample(25 * DAY, 150, 3).compare_and_save(&db, &stop),
            Err(CoreError::Cancelled)
        ));
        let mut latest = sample(26 * DAY, 200, 4);
        latest.compare_and_save(&db, &token).unwrap();
        assert_eq!(latest.items[0].previous_at, Some(23 * DAY));
        assert_eq!(latest.items[0].previous_bytes, Some(100));
        assert!(!String::from_utf8_lossy(&std::fs::read(db).unwrap()).contains("private/logs"));
    }
}
