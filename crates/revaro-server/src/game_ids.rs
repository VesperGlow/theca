//! Permanent game links: Snowflake (1 + 41 + 10 + 12 bits), encoded as Base62.
//!
//! Allocation and insertion share an IMMEDIATE SQLite transaction. The durable
//! high-water mark serializes concurrent writers and survives restarts/deletions.
//! During clock rollback we retain the last logical millisecond; sequence
//! exhaustion advances it one millisecond, avoiding both duplicates and a wait
//! for a potentially long clock correction. The 41-bit timestamp never wraps.
use rusqlite::{OptionalExtension, Transaction, params};

/// 2025-01-01T00:00:00Z, in Unix milliseconds.
const EPOCH_MS: u64 = 1_735_689_600_000;
const WORKER_ID: u16 = 0;
const ALPHABET: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

fn invalid(message: &'static str) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(message)))
}

fn next(now_ms: u64, last: Option<u64>, worker: u16) -> rusqlite::Result<u64> {
    if worker > 1023 {
        return Err(invalid("Snowflake worker_id exceeds 10 bits"));
    }
    let mut timestamp = now_ms
        .checked_sub(EPOCH_MS)
        .ok_or_else(|| invalid("clock is before the Snowflake epoch"))?;
    let mut sequence = 0;
    if let Some(last) = last
        && timestamp <= last >> 22
    {
        timestamp = last >> 22;
        sequence = (last & 4095) + 1;
        if sequence == 4096 {
            timestamp += 1;
            sequence = 0;
        }
    }
    if timestamp >= 1 << 41 {
        return Err(invalid("Snowflake timestamp exceeds 41 bits"));
    }
    Ok((timestamp << 22) | (u64::from(worker) << 12) | sequence)
}

fn base62(mut id: u64) -> String {
    let mut buffer = [0; 11];
    let mut start = buffer.len();
    loop {
        start -= 1;
        buffer[start] = ALPHABET[(id % 62) as usize];
        id /= 62;
        if id == 0 {
            break;
        }
    }
    String::from_utf8(buffer[start..].to_vec()).expect("Base62 is ASCII")
}

/// Reject noncanonical, oversized and non-Snowflake URL segments without any
/// JavaScript numeric conversion. Case is significant.
pub(crate) fn valid_short_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 11 || (value.len() > 1 && value.starts_with('0')) {
        return false;
    }
    value
        .bytes()
        .try_fold(0u64, |n, b| {
            let digit = ALPHABET.iter().position(|&c| c == b)? as u64;
            n.checked_mul(62)?
                .checked_add(digit)
                .filter(|&v| v <= i64::MAX as u64)
        })
        .is_some()
}

pub(crate) fn allocate(tx: &Transaction<'_>) -> rusqlite::Result<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| invalid("clock is before Unix epoch"))?
        .as_millis();
    let now = u64::try_from(now).map_err(|_| invalid("clock exceeds u64 milliseconds"))?;
    allocate_at(tx, now)
}

fn allocate_at(tx: &Transaction<'_>, now: u64) -> rusqlite::Result<String> {
    let mut last = tx
        .query_row(
            "SELECT last_id FROM game_snowflake_state WHERE worker_id=?1",
            [WORKER_ID],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map(|v| v as u64);
    loop {
        let id = next(now, last, WORKER_ID)?;
        let encoded = base62(id);
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM games WHERE short_id=?1)",
            [&encoded],
            |r| r.get(0),
        )?;
        last = Some(id);
        if exists {
            continue;
        }
        tx.execute(
            "INSERT INTO game_snowflake_state(worker_id,last_id) VALUES(?1,?2) \
             ON CONFLICT(worker_id) DO UPDATE SET last_id=excluded.last_id",
            params![WORKER_ID, id as i64],
        )?;
        return Ok(encoded);
    }
}

/// Runs in migration 23's transaction; a failed backfill rolls back the schema
/// and every allocation together, so no partially migrated catalog is visible.
pub(crate) fn backfill(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let ids = tx
        .prepare("SELECT id FROM games WHERE short_id IS NULL ORDER BY id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let short_id = allocate(tx)?;
        tx.execute(
            "UPDATE games SET short_id=?1 WHERE id=?2",
            params![short_id, id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_layout_sequence_rollover_and_clock_rollback() {
        let first = next(EPOCH_MS + 100, None, 42).unwrap();
        assert_eq!(first >> 22, 100);
        assert_eq!((first >> 12) & 1023, 42);
        assert_eq!(first & 4095, 0);
        let second = next(EPOCH_MS + 100, Some(first), 42).unwrap();
        assert_eq!(second, first + 1);
        assert_eq!(next(EPOCH_MS + 90, Some(second), 42).unwrap(), second + 1);
        let full = (100 << 22) | (42 << 12) | 4095;
        let rollover = next(EPOCH_MS + 90, Some(full), 42).unwrap();
        assert_eq!(rollover, (101 << 22) | (42 << 12));
        assert!(next(EPOCH_MS - 1, None, 0).is_err());
        assert!(next(EPOCH_MS + (1 << 41), None, 0).is_err());
        assert!(next(EPOCH_MS + (1 << 41) - 1, Some(i64::MAX as u64), 1023).is_err());
        assert!(next(EPOCH_MS, None, 1024).is_err());
    }

    #[test]
    fn base62_alphabet_and_canonical_bounds() {
        for (id, expected) in [
            (0, "0"),
            (9, "9"),
            (10, "a"),
            (35, "z"),
            (36, "A"),
            (61, "Z"),
            (62, "10"),
            (i64::MAX as u64, "aZl8N0y58M7"),
        ] {
            assert_eq!(base62(id), expected);
            assert!(valid_short_id(expected));
        }
        for bad in [
            "",
            "00",
            "01",
            "-1",
            "abc_def",
            "aZl8N0y58M8",
            "ZZZZZZZZZZZ",
            "123456789012",
            "游戏",
        ] {
            assert!(!valid_short_id(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn durable_allocations_serialize_concurrent_writers_and_skip_collisions() {
        let path = std::env::temp_dir().join(format!("revaro-snowflake-{}", crate::ids::new_id()));
        let database = crate::db::Database::open(path.join("revaro.db")).unwrap();
        let now = EPOCH_MS + 100;
        let mut tasks = Vec::new();
        for _ in 0..64 {
            let db = database.clone();
            tasks.push(tokio::spawn(async move {
                db.call(move |c| {
                    let tx =
                        c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    let id = allocate_at(&tx, now)?;
                    tx.commit()?;
                    Ok(id)
                })
                .await
                .unwrap()
            }));
        }
        let mut seen = std::collections::HashSet::new();
        for task in tasks {
            assert!(seen.insert(task.await.unwrap()));
        }
        // Deleting entries cannot reset the sequence. Reopen at an earlier time.
        drop(database);
        let database = crate::db::Database::open(path.join("revaro.db")).unwrap();
        database.call(move |c| {
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            assert_eq!(allocate_at(&tx, now - 1)?, base62((100 << 22) | 64));
            // Simulate an imported short ID ahead of a stale generator state.
            let collision = base62((100 << 22) | 65);
            tx.execute("INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('imported',?1,'Imported','siglus','Scene.pck','now',?2)", params![revaro_core::ids::ROOT_ID,collision])?;
            assert_eq!(allocate_at(&tx, now)?, base62((100 << 22) | 66));
            tx.commit()?;
            // A rolled-back allocation is not published and need not consume an ID.
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let rolled_back = allocate_at(&tx, now)?;
            tx.rollback()?;
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            assert_eq!(allocate_at(&tx, now)?, rolled_back);
            tx.commit()?;
            Ok(())
        }).await.unwrap();
        drop(database);
        std::fs::remove_dir_all(path).unwrap();
    }
}
