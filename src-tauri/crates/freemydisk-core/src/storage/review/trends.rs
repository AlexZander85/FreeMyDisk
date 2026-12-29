use super::{CancellationToken, CoreError, Path, PathBuf, Serialize, SpaceReview, SystemTime, DAY};
use freemydisk_platform::StorageVolumeInfo;
use rusqlite::{params, Connection};
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct Trends {
    captured: u64,
    free: u64,
    days_left: Option<f64>,
    windows: Vec<Window>,
}

#[derive(Debug, Serialize)]
struct Window {
    days: u64,
    since: u64,
    used_delta: i64,
    changes: Vec<Change>,
}

#[derive(Debug, Serialize)]
struct Change {
    path: PathBuf,
    bytes: u64,
    delta: Option<i64>,
    growing: bool,
}

type Sizes = BTreeMap<String, u64>;
struct Sample {
    time: u64,
    free: u64,
    sizes: Sizes,
}

fn difference(new: u64, old: u64) -> i64 {
    (i128::from(new) - i128::from(old)).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

fn forecast(now: u64, free: u64, prior: &[Sample]) -> Option<f64> {
    let end = prior
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, s)| now - s.time >= 2 * DAY)?
        .0;
    let first = &prior[end];
    if now - first.time > 14 * DAY
        || prior[0].free <= free
        || prior[..=end]
            .windows(2)
            .any(|pair| pair[0].free >= pair[1].free)
    {
        return None;
    }
    Some((free as f64 / (first.free - free) as f64) * ((now - first.time) as f64 / DAY as f64))
}

fn compare(
    current: &Sample,
    prior: &[Sample],
    paths: &BTreeMap<String, PathBuf>,
    days: u64,
) -> Option<Window> {
    let old = prior.iter().find(|s| current.time - s.time >= days * DAY)?;
    if days > 0 && current.time - old.time > (days + (days / 5).max(1)) * DAY {
        return None;
    }
    let mut changes = Vec::new();
    for (id, bytes) in &current.sizes {
        let delta = old.sizes.get(id).map(|v| difference(*bytes, *v));
        if delta == Some(0) {
            continue;
        }
        let growing = prior
            .first()
            .and_then(|s| s.sizes.get(id))
            .zip(prior.get(1).and_then(|s| s.sizes.get(id)))
            .is_some_and(|(last, earlier)| bytes > last && last > earlier);
        changes.push(Change {
            path: paths[id].clone(),
            bytes: *bytes,
            delta,
            growing,
        });
    }
    changes.sort_by_key(|c| std::cmp::Reverse(c.delta.map_or(c.bytes, i64::unsigned_abs)));
    changes.truncate(100);
    Some(Window {
        days,
        since: old.time,
        used_delta: difference(old.free, current.free),
        changes,
    })
}

impl SpaceReview {
    pub fn track_volume(
        &mut self,
        db: &Path,
        volume: &StorageVolumeInfo,
        cancel: &CancellationToken,
    ) -> Result<(), CoreError> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| CoreError::Validation(e.to_string()))?
            .as_secs();
        self.record_at(db, volume, cancel, now)
    }

    fn record_at(
        &mut self,
        db: &Path,
        volume: &StorageVolumeInfo,
        cancel: &CancellationToken,
        now: u64,
    ) -> Result<(), CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let mount = volume.mount_point.to_ascii_lowercase();
        if volume.is_removable
            || !self.root.to_string_lossy().eq_ignore_ascii_case(&mount)
            || volume.total_bytes == 0
            || volume.available_bytes > volume.total_bytes
        {
            return Ok(());
        }
        if db
            .ancestors()
            .any(freemydisk_platform::is_link_or_reparse_point)
        {
            return Err(CoreError::ReparsePointViolation(db.to_owned()));
        }
        let key = blake3::hash(&serde_json::to_vec(&(
            mount,
            &volume.volume_name,
            &volume.file_system,
            volume.total_bytes,
        ))?);
        let mut conn = Connection::open(db)?;
        conn.busy_timeout(std::time::Duration::from_millis(300))?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS daily(
            volume BLOB NOT NULL, day INTEGER NOT NULL, captured INTEGER NOT NULL,
            free INTEGER NOT NULL, sizes BLOB NOT NULL, PRIMARY KEY(volume,day))",
        )?;
        let mut prior = Vec::new();
        {
            let mut query = tx.prepare("SELECT captured,free,sizes FROM daily WHERE volume=?1 AND day>=?2 ORDER BY day DESC LIMIT 37")?;
            let mut rows = query.query(params![key.as_bytes(), (now / DAY).saturating_sub(36)])?;
            while let Some(row) = rows.next()? {
                let time = row.get(0)?;
                if time > now {
                    return Err(CoreError::Validation(
                        "Drive history timestamp is in the future".into(),
                    ));
                }
                prior.push(Sample {
                    time,
                    free: row.get(1)?,
                    sizes: serde_json::from_slice(&row.get::<_, Vec<u8>>(2)?)?,
                });
            }
        }
        let mut paths = BTreeMap::new();
        let mut sample = Sample {
            time: now,
            free: volume.available_bytes,
            sizes: Sizes::new(),
        };
        for item in self.items.iter().chain(&self.largest) {
            if item.signals.contains(&"partial") {
                continue;
            }
            let id = blake3::hash(item.path.as_os_str().as_encoded_bytes())
                .to_hex()
                .to_string();
            paths.insert(id.clone(), item.path.clone());
            sample.sizes.insert(id, item.bytes);
        }
        let windows = [0, 1, 7, 30]
            .into_iter()
            .filter_map(|days| compare(&sample, &prior, &paths, days))
            .collect();
        tx.execute(
            "DELETE FROM daily WHERE day < ?1",
            [(now / DAY).saturating_sub(36)],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO daily VALUES (?1,?2,?3,?4,?5)",
            params![
                key.as_bytes(),
                now / DAY,
                now,
                sample.free,
                serde_json::to_vec(&sample.sizes)?
            ],
        )?;
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        tx.commit()?;
        self.trends = Some(Trends {
            captured: now,
            free: sample.free,
            days_left: forecast(now, sample.free, &prior),
            windows,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::review::review_space;
    #[test]
    fn forecast_requires_two_decreases_over_at_least_two_days() {
        let sample = |day, free| Sample {
            time: day * DAY,
            free,
            sizes: Sizes::new(),
        };
        assert!(forecast(7 * DAY, 30, &[]).is_none());
        assert!(forecast(7 * DAY, 30, &[sample(4, 45)]).is_none());
        assert!(forecast(7 * DAY, 30, &[sample(5, 40), sample(3, 39)]).is_none());
        assert_eq!(
            forecast(7 * DAY, 30, &[sample(5, 40), sample(3, 50)]),
            Some(6.0)
        );
    }

    #[test]
    fn daily_history_separates_volumes_new_paths_and_real_capacity() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("disk");
        std::fs::create_dir_all(path.join("project")).unwrap();
        let db = home.path().join("trend.sqlite");
        let token = CancellationToken::new();
        let mut v = StorageVolumeInfo {
            mount_point: path.display().to_string(),
            volume_name: "a".into(),
            file_system: "NTFS".into(),
            total_bytes: 1000,
            available_bytes: 600,
            is_removable: false,
        };
        let mut r = review_space(&path, &token, |_, _, _| {}).unwrap();
        for day in [1, 24, 30, 31] {
            v.available_bytes = 610 - day * 10;
            r.largest[0].bytes = day * 100;
            r.record_at(&db, &v, &token, day * DAY).unwrap();
            if day == 1 {
                assert!(r.trends.as_ref().unwrap().windows.is_empty());
            }
        }
        let stats = r.trends.as_ref().unwrap();
        assert_eq!(stats.days_left, Some(30.0));
        assert_eq!(
            stats.windows.iter().map(|w| w.days).collect::<Vec<_>>(),
            [0, 1, 7, 30]
        );
        assert_eq!(stats.windows[1].used_delta, 10);
        assert_eq!(stats.windows[1].changes[0].delta, Some(100));
        assert!(stats.windows[1].changes[0].growing);
        r.largest[0].path = path.join("different");
        v.available_bytes += 2;
        r.record_at(&db, &v, &token, 31 * DAY + 1).unwrap();
        let stats = r.trends.as_ref().unwrap();
        assert_eq!(stats.windows[0].used_delta, -2);
        assert_eq!(stats.windows[0].changes[0].delta, None);
        assert!(stats.days_left.is_none());
        assert!(r.record_at(&db, &v, &token, 25 * DAY).is_err());
        v.volume_name = "b".into();
        r.record_at(&db, &v, &token, 32 * DAY).unwrap();
        assert!(r.trends.as_ref().unwrap().windows.is_empty());
        token.cancel();
        assert!(matches!(
            r.record_at(&db, &v, &token, 33 * DAY),
            Err(CoreError::Cancelled)
        ));
        assert!(!std::fs::read(db)
            .unwrap()
            .windows(9)
            .any(|w| w == b"different"));
    }
}
