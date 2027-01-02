//! Keeping the token index (`search-token.sql`) equal to the tables: the writer calls
//! `drain_tokens` inside every transaction that may have changed a name.
use super::analyze::append_analysed;
use super::FILE_KEY;
use crate::Result;
use rusqlite::{params_from_iter, types::ToSqlOutput, types::ValueRef, Connection};
use std::sync::OnceLock;

/// Rows handled per round: bounds the memory a 1M-row first scan needs.
const ROUND: i64 = 20_000;
const INSERT_BATCH: usize = 128;

fn insert_batch_sql(count: usize) -> String {
    let mut sql = String::with_capacity(48 + count * 6);
    sql.push_str("INSERT INTO search_token(rowid,name) VALUES ");
    for i in 0..count {
        if i > 0 {
            sql.push(',');
        }
        sql.push_str("(?,?)");
    }
    sql
}

fn insert_token_batch(
    conn: &Connection,
    entries: &mut Vec<(i64, usize, usize)>,
    buf: &mut String,
) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let values = entries.iter().flat_map(|&(key, start, end)| {
        [
            ToSqlOutput::Borrowed(ValueRef::Integer(key)),
            ToSqlOutput::Borrowed(ValueRef::Text(&buf.as_bytes()[start..end])),
        ]
    });
    if entries.len() == INSERT_BATCH {
        static SQL_128: OnceLock<String> = OnceLock::new();
        let sql = SQL_128.get_or_init(|| insert_batch_sql(INSERT_BATCH));
        conn.prepare_cached(sql)?
            .execute(params_from_iter(values))?;
    } else {
        let sql = insert_batch_sql(entries.len());
        conn.prepare(&sql)?.execute(params_from_iter(values))?;
    }
    entries.clear();
    buf.clear();
    Ok(())
}

/// Whether this store has the token index (it is created only on request, see `CatalogOptions`).
pub(crate) fn enabled(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='search_dirty')")?
        .query_row([], |r| r.get(0))?)
}

/// Whether the open-time backfill (`search_backfill`, #520) still has keys to index.
pub(crate) fn backfilling(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='search_backfill')")?
        .query_row([], |r| r.get(0))?)
}

/// Queue every existing row for the background backfill (#520): opening a store with the option
/// on must not index a whole catalogue inside the open transaction. A no-op on an empty store.
pub(crate) fn start_backfill(conn: &Connection) -> Result<()> {
    conn.execute_batch(&format!(
        "CREATE TABLE search_backfill(key INTEGER PRIMARY KEY) STRICT;
         INSERT INTO search_backfill SELECT id FROM dir WHERE parent_id IS NOT NULL ORDER BY id;
         INSERT INTO search_backfill SELECT id+{FILE_KEY} FROM file ORDER BY id;"
    ))?;
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM search_backfill)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        conn.execute_batch("DROP TABLE search_backfill")?;
    }
    Ok(())
}

/// One bounded backfill round in the caller's transaction: index up to `ROUND` waiting keys under
/// their current names, and drop the table once it is empty. Whether keys remain.
pub(crate) fn backfill_round(conn: &Connection) -> Result<bool> {
    if !backfilling(conn)? {
        return Ok(false);
    }
    let rows: Vec<(i64, Option<String>)> = {
        let mut select = conn.prepare_cached(&format!(
            "SELECT b.key,coalesce(f.name,d.name) FROM search_backfill b
             LEFT JOIN file f ON b.key>={FILE_KEY} AND f.id=b.key-{FILE_KEY}
             LEFT JOIN dir d ON b.key<{FILE_KEY} AND d.id=b.key AND d.parent_id IS NOT NULL
             ORDER BY b.key LIMIT {ROUND}"
        ))?;
        let found = select
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        found
    };
    let Some(&(last, _)) = rows.last() else {
        conn.execute_batch("DROP TABLE search_backfill")?;
        return Ok(false);
    };
    let mut buf = String::with_capacity(INSERT_BATCH * 48);
    let mut batch = Vec::with_capacity(INSERT_BATCH);
    for (key, name) in &rows {
        if let Some(name) = name {
            let start = buf.len();
            append_analysed(name, &mut buf);
            batch.push((*key, start, buf.len()));
            if batch.len() == INSERT_BATCH {
                insert_token_batch(conn, &mut batch, &mut buf)?;
            }
        }
    }
    insert_token_batch(conn, &mut batch, &mut buf)?;
    conn.execute("DELETE FROM search_backfill WHERE key<=?1", [last])?;
    if rows.len() < ROUND as usize {
        conn.execute_batch("DROP TABLE search_backfill")?;
        return Ok(false);
    }
    Ok(true)
}

/// Apply every queued key: drop its old entry (unless the key was new), then index the row's
/// current name if the row still exists. A key still waiting for the backfill has no entry yet:
/// it is indexed here as new and leaves the backfill. Idempotent; a no-op on an empty queue and
/// on a store without the token index.
pub(crate) fn drain_tokens(conn: &Connection) -> Result<()> {
    if !enabled(conn)? || !pending(conn)? {
        return Ok(());
    }
    let (backfill, fresh) = if backfilling(conn)? {
        (
            "LEFT JOIN search_backfill b ON b.key=s.key",
            "s.fresh OR b.key IS NOT NULL",
        )
    } else {
        ("", "s.fresh")
    };
    loop {
        let rows: Vec<(i64, bool, Option<String>)> = {
            let mut select = conn.prepare_cached(&format!(
                "SELECT s.key,{fresh},coalesce(f.name,d.name) FROM search_dirty s {backfill}
                 LEFT JOIN file f ON s.key>={FILE_KEY} AND f.id=s.key-{FILE_KEY}
                 LEFT JOIN dir d ON s.key<{FILE_KEY} AND d.id=s.key AND d.parent_id IS NOT NULL
                 ORDER BY s.key LIMIT {ROUND}"
            ))?;
            let found = select
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            found
        };
        let Some(&(last, _, _)) = rows.last() else {
            return Ok(());
        };
        let mut delete = conn.prepare_cached("DELETE FROM search_token WHERE rowid=?1")?;
        let mut buf = String::with_capacity(INSERT_BATCH * 48);
        let mut batch = Vec::with_capacity(INSERT_BATCH);
        for chunk in rows.chunks(INSERT_BATCH) {
            for (key, fresh, _) in chunk {
                if !fresh {
                    delete.execute([key])?;
                }
            }
            for (key, _, name) in chunk {
                if let Some(name) = name {
                    let start = buf.len();
                    append_analysed(name, &mut buf);
                    batch.push((*key, start, buf.len()));
                }
            }
            insert_token_batch(conn, &mut batch, &mut buf)?;
        }
        if !backfill.is_empty() {
            conn.execute(
                "DELETE FROM search_backfill WHERE key IN (SELECT key FROM search_dirty WHERE key<=?1)",
                [last],
            )?;
        }
        conn.execute("DELETE FROM search_dirty WHERE key<=?1", [last])?;
    }
}

/// The insert triggers a first-scan swap holds off (#520): its rows are new keys, indexed in one
/// pass by `index_new` instead of being queued and read back by `drain_tokens`.
const INSERT_TRIGGERS: &str = "('search_tok_file_insert','search_tok_dir_insert')";

/// Drop the token insert triggers for the rest of this transaction, returning their definitions
/// for `restore_insert_triggers`. Empty on a store without the token index.
pub(crate) fn suspend_insert_triggers(conn: &Connection) -> Result<Vec<String>> {
    if !enabled(conn)? {
        return Ok(Vec::new());
    }
    let ddl = conn
        .prepare(&format!(
            "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name IN {INSERT_TRIGGERS}"
        ))?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if ddl.len() != 2 {
        return Err(crate::Error::Invalid("token insert triggers missing"));
    }
    conn.execute_batch("DROP TRIGGER search_tok_file_insert; DROP TRIGGER search_tok_dir_insert;")?;
    Ok(ddl)
}

/// Recreate what `suspend_insert_triggers` dropped, byte for byte.
pub(crate) fn restore_insert_triggers(conn: &Connection, ddl: &[String]) -> Result<()> {
    for sql in ddl {
        conn.execute_batch(sql)?;
    }
    Ok(())
}

/// Index rows that are new to the token index in one pass: `select` yields (key, name) for keys
/// with no entry and no queued change, so this is what `drain_tokens` would do for them as fresh keys.
pub(crate) fn index_new(conn: &Connection, select: &str, root: i64) -> Result<()> {
    let mut rows = conn.prepare(select)?;
    let mut rows = if rows.parameter_count() == 0 {
        rows.query([])?
    } else {
        rows.query([root])?
    };
    let mut buf = String::with_capacity(INSERT_BATCH * 48);
    let mut batch = Vec::with_capacity(INSERT_BATCH);
    while let Some(row) = rows.next()? {
        let key: i64 = row.get(0)?;
        let name = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
        let start = buf.len();
        append_analysed(name, &mut buf);
        batch.push((key, start, buf.len()));
        if batch.len() == INSERT_BATCH {
            insert_token_batch(conn, &mut batch, &mut buf)?;
        }
    }
    insert_token_batch(conn, &mut batch, &mut buf)?;
    Ok(())
}

/// Whether changes are waiting in the queue (a reader's honesty check).
pub(crate) fn pending(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM search_dirty)")?
        .query_row([], |r| r.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("../catalog.sql")).unwrap();
        conn.execute_batch(include_str!("../search.sql")).unwrap();
        conn.execute_batch(include_str!("../search-token.sql"))
            .unwrap();
        conn.execute_batch(
            "INSERT INTO root(id,grant_id,state) VALUES(1,1,'complete');
             INSERT INTO dir(id,root_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run)
             VALUES(1,1,'root','path_observation','none',0,0,'complete',0,0);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn batched_index_new_handles_boundary_sizes_and_unicode() {
        for count in [0usize, 1, 127, 128, 129, 260] {
            let conn = test_conn();
            let ddl = suspend_insert_triggers(&conn).unwrap();
            let mut insert = conn
                .prepare("INSERT INTO file(id,dir_id,name,logical,attrs,born_run,seen_run) VALUES(?1,1,?2,10,0,1,1)")
                .unwrap();
            for i in 1..=count {
                let name = if i % 10 == 0 {
                    format!("İstanbulReport{i:04}.PDF")
                } else {
                    format!("AnnualItem{i:04}.txt")
                };
                insert.execute(rusqlite::params![i as i64, name]).unwrap();
            }
            drop(insert);
            index_new(
                &conn,
                &format!("SELECT id+{FILE_KEY},name FROM file ORDER BY id"),
                1,
            )
            .unwrap();
            restore_insert_triggers(&conn, &ddl).unwrap();
            let indexed: i64 = conn
                .query_row("SELECT count(*) FROM search_token", [], |r| r.get(0))
                .unwrap();
            assert_eq!(indexed, count as i64, "count={count}");
            if count >= 1 {
                let first: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM search_token WHERE search_token MATCH 'item AND 0001'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(first, 1, "count={count}");
            }
            if count >= 129 {
                let uni: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM search_token WHERE search_token MATCH 'istanbul AND 0120'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(uni, 1, "count={count}");
                let boundary: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM search_token WHERE search_token MATCH '0129'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(boundary, 1, "count={count}");
            }
        }
    }

    #[test]
    fn drain_tokens_batches_inserts_renames_and_deletes_consistently() {
        let conn = test_conn();
        for i in 1..=140i64 {
            conn.execute(
                "INSERT INTO file(id,dir_id,name,logical,attrs,born_run,seen_run) VALUES(?1,1,?2,10,0,1,1)",
                rusqlite::params![i, format!("AlphaToken{i:03}.rs")],
            )
            .unwrap();
        }
        assert!(pending(&conn).unwrap());
        drain_tokens(&conn).unwrap();
        assert!(!pending(&conn).unwrap());
        // No-op when clean.
        drain_tokens(&conn).unwrap();
        let all: i64 = conn
            .query_row(
                "SELECT count(*) FROM search_token WHERE search_token MATCH 'alpha'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(all, 140);

        // Mix renames and deletes across the 128-row batch boundary.
        conn.execute("UPDATE file SET name='RenamedBeacon005.rs' WHERE id=5", [])
            .unwrap();
        conn.execute(
            "UPDATE file SET name='RenamedBeacon130.rs' WHERE id=130",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM file WHERE id IN (10,135)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO file(id,dir_id,name,logical,attrs,born_run,seen_run) VALUES(141,1,'FreshBeacon141.rs',10,0,1,1)",
            [],
        )
        .unwrap();
        drain_tokens(&conn).unwrap();
        assert!(!pending(&conn).unwrap());
        let alpha_after: i64 = conn
            .query_row(
                "SELECT count(*) FROM search_token WHERE search_token MATCH 'alpha'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alpha_after, 136);
        let beacon: i64 = conn
            .query_row(
                "SELECT count(*) FROM search_token WHERE search_token MATCH 'beacon'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(beacon, 3);
        let deleted: i64 = conn
            .query_row(
                "SELECT count(*) FROM search_token WHERE search_token MATCH '0010 OR 0135'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(deleted, 0);
    }
}
