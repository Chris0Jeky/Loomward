"""Synthetic SQLite phase A/B for #646. Does not open a user catalogue.

Run one process per sample:
    python crates/loomward-catalog/evidence/endrun_file_phase.py baseline 20000
    python crates/loomward-catalog/evidence/endrun_file_phase.py candidate 20000 --churn
"""

import argparse
import hashlib
import json
import os
import sqlite3
import tempfile
from pathlib import Path
from time import perf_counter

SRC = Path(__file__).resolve().parents[1] / "src"
ROOT = 33825  # exercises all three bytes of the root token
OTHER = 65
KEY = 281474976710656
SCOPED = "bulk_file WHERE dir_id IN (SELECT id FROM bulk_dir WHERE root_id=?1)"
ALONE = "bulk_file WHERE ?1 IS NOT NULL"
NORMAL = """char(1)||replace(replace(f.name,char(1),' '),char(2),' ')||char(2)"""
TOKEN = "char(128+({}>>10&31),128+({}>>5&31),128+({}&31))"
FILE_COLS = "id,dir_id,name,file_id,logical,allocated,attrs,born_run,seen_run"
DIR_COLS = "id,root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run"


def main(variant, rows, churn, abort, work_count=False):
    phases = {}
    callbacks = {}

    def time_it(label, fn):
        observed = work_count and label in ("count", "search_insert")
        ticks = 0

        def step():
            nonlocal ticks
            ticks += 1
            return 0

        if observed:
            db.set_progress_handler(step, 100)
        start = perf_counter()
        try:
            value = fn()
        finally:
            if observed:
                db.set_progress_handler(None, 0)
                callbacks[label] = ticks
        phases[label] = round(perf_counter() - start, 6)
        return value

    with tempfile.TemporaryDirectory(prefix="lw646-") as tmp:
        path = Path(tmp) / "synthetic.db"
        db = sqlite3.connect(path, isolation_level=None)
        sql = db.execute
        assert sql("PRAGMA journal_mode=WAL").fetchone()[0] == "wal"
        db.executescript(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA temp_store=FILE; "
            "PRAGMA main.cache_size=-131072; PRAGMA temp.cache_size=-16384"
        )
        assert sql("PRAGMA temp_store").fetchone()[0] == 1
        db.executescript((SRC / "catalog.sql").read_text())
        # db.rs: same live table definitions and directory indexes with bulk names; no file
        # secondary indexes except the directory FK index.
        for (
            kind,
            name,
            ddl,
        ) in sql("""SELECT type,name,sql FROM sqlite_schema WHERE tbl_name IN ('dir','file')
                AND sql IS NOT NULL AND type IN ('table','index') AND (type='table' OR tbl_name='dir')
                ORDER BY type DESC,tbl_name""").fetchall():
            if kind == "table":
                ddl = ddl.replace(
                    f"CREATE TABLE {name} ", f"CREATE TABLE bulk_{name} ", 1
                )
                ddl = ddl.replace("REFERENCES dir(id)", "REFERENCES bulk_dir(id)")
            else:
                ddl = ddl.replace(name, "bulk_" + name, 1).replace(
                    "ON dir(", "ON bulk_dir(", 1
                )
            sql(ddl)
        sql("CREATE INDEX bulk_file_by_dir ON bulk_file(dir_id)")
        db.executescript((SRC / "search.sql").read_text())
        for root in (ROOT, OTHER):
            sql(
                "INSERT INTO root(id,grant_id,state) VALUES (?,?, 'scanning')",
                (root, root),
            )

        def add_dir(table, d, root, parent):
            sql(
                f"INSERT INTO {table}({DIR_COLS}) VALUES(?,?,?,?,'path_observation','none',0,0,'complete',1,1)",
                (d, root, parent, f"volume-{root}-dir-{d}"),
            )

        n_dirs = max(1, (rows + 999) // 1000)
        sql("BEGIN")
        add_dir("bulk_dir", 1, ROOT, None)
        for i in range(n_dirs):
            add_dir("bulk_dir", i + 2, ROOT, 1)
        if churn:
            add_dir("bulk_dir", n_dirs + 2, OTHER, None)
            sql(
                f"INSERT INTO bulk_file({FILE_COLS}) VALUES(?,?,?,NULL,7,7,0,1,1)",
                (rows + 1, n_dirs + 2, "sentinel staged"),
            )
            add_dir("dir", n_dirs + 3, OTHER, None)
            sql(
                f"INSERT INTO file({FILE_COLS}) VALUES(?,?,?,NULL,9,9,0,1,1)",
                (rows + 2, n_dirs + 3, "sentinel live"),
            )

        def samples():
            for i in range(rows):
                # Most names match #646's 21-byte fixture; include rare boundary/control/Unicode cases.
                prefix = "mix-ß雪\x01\x02" if i % 10007 == 0 else "synthetic-"
                yield (
                    i + 1,
                    i // 1000 + 2,
                    f"{prefix}{i:07d}.dat",
                    (i + 10_000_000).to_bytes(16, "little"),
                    1,
                    1,
                )

        db.executemany(
            f"INSERT INTO bulk_file({FILE_COLS}) VALUES(?,?,?,?,?,?,0,1,1)", samples()
        )
        sql("COMMIT")
        sql("PRAGMA wal_checkpoint(TRUNCATE)")
        alone = not churn
        source = ALONE if alone else SCOPED
        trigger = sql(
            "SELECT sql FROM sqlite_schema WHERE name='search_file_insert'"
        ).fetchone()[0]
        indexes = sql(
            "SELECT name,sql FROM sqlite_schema WHERE tbl_name='file' AND type='index' AND sql IS NOT NULL"
        ).fetchall()
        assert len(indexes) == 4
        count_stmt = "SELECT count(*) FROM " + source
        binds = (ROOT,)
        if variant == "candidate" and alone:
            count_stmt, binds = "SELECT count(*) FROM bulk_file", ()
        ops = [r[1] for r in sql("EXPLAIN " + count_stmt, binds)]
        token = TOKEN.format(*([("d.root_id" if variant == "baseline" else "?1")] * 3))
        join = " JOIN dir d ON d.id=f.dir_id" if variant == "baseline" else ""
        fill = (
            f"INSERT INTO search_name(rowid,name,root) SELECT f.id+{KEY}, {NORMAL}, {token} "
            f"FROM (SELECT id,name,dir_id FROM {source}) f{join} ORDER BY f.id"
        )
        plan = [r[-1] for r in sql("EXPLAIN QUERY PLAN " + fill, (ROOT,))]
        start = perf_counter()
        sql("BEGIN IMMEDIATE")
        sql("DROP TRIGGER search_file_insert")
        sql(
            "INSERT INTO dir SELECT * FROM bulk_dir WHERE root_id=? ORDER BY id",
            (ROOT,),
        )
        assert time_it("count", lambda: sql(count_stmt, binds).fetchone()[0]) == rows
        for name, _ in indexes:
            sql(f'DROP INDEX "{name}"')
        time_it(
            "copy",
            lambda: sql(
                "INSERT INTO file SELECT * FROM " + source + " ORDER BY id", (ROOT,)
            ),
        )
        time_it("search_insert", lambda: sql(fill, (ROOT,)))
        if abort:
            # Unexpected failure inside the still-open transaction, before trigger/index restored.
            try:
                sql("INSERT INTO file SELECT * FROM file LIMIT 1")
            except sqlite3.IntegrityError:
                sql("ROLLBACK")
            else:
                raise AssertionError("expected unique constraint failure")
            assert sql("SELECT count(*) FROM file").fetchone()[0] == int(churn)
            assert sql("SELECT count(*) FROM bulk_file").fetchone()[0] == rows + int(
                churn
            )
            assert (
                sql(
                    "SELECT sql FROM sqlite_schema WHERE name='search_file_insert'"
                ).fetchone()[0]
                == trigger
            )
            assert (
                len(
                    sql(
                        "SELECT sql FROM sqlite_schema WHERE tbl_name='file' AND type='index'"
                    ).fetchall()
                )
                == 4
            )
            sql("INSERT INTO search_name(search_name,rank) VALUES('integrity-check',1)")
            db.close()
            print(
                json.dumps(
                    dict(
                        variant=variant,
                        rows=rows,
                        churn=churn,
                        injected_rollback="pass",
                    )
                )
            )
            return
        sql(trigger)
        time_it("file_indexes", lambda: [sql(ddl) for _, ddl in indexes])

        # Staging teardown equivalent for measured phase (does not recreate empty bulk schema).
        def release():
            if alone:
                sql("DROP TABLE bulk_file")
            sql("DELETE FROM bulk_dir WHERE root_id=?", (ROOT,))

        time_it("release", release)
        time_it("commit", lambda: sql("COMMIT"))

        def checkpoint():
            reclaim = sql("""SELECT freelist_count*page_size>=1048576 AND freelist_count*10>=page_count
                             FROM pragma_freelist_count, pragma_page_size, pragma_page_count""").fetchone()[
                0
            ]
            if reclaim:
                time_it("vacuum_nested", lambda: sql("VACUUM main"))
            assert sql("PRAGMA wal_checkpoint(TRUNCATE)").fetchone() == (0, 0, 0)

        time_it("checkpoint_including_vacuum", checkpoint)
        phases["phase_wall"] = round(perf_counter() - start, 6)
        # Reopen, assert all row counts, compare external content with index including root
        # tokens and sanitized names. Hash ranked-row signatures as additional A/B witnesses.
        db.close()
        db = sqlite3.connect(path, isolation_level=None)
        sql = db.execute
        assert sql("SELECT count(*) FROM file").fetchone()[0] == rows + int(churn)
        assert not sql("PRAGMA foreign_key_check").fetchall()
        assert sql("PRAGMA quick_check").fetchone()[0] == "ok"
        sql("INSERT INTO search_name(search_name,rank) VALUES('integrity-check',1)")
        if churn:
            assert sql("SELECT id,name FROM bulk_file").fetchall() == [
                (rows + 1, "sentinel staged")
            ]
            # Subsequent raw updates and deletes exercise restored triggers, not merely counts.
            sql("UPDATE file SET name='renamed sentinel' WHERE id=?", (rows + 2,))
            assert sql(
                "SELECT rowid FROM search_name WHERE search_name MATCH 'renamed'"
            ).fetchall() == [(rows + 2 + KEY,)]
            sql("DELETE FROM file WHERE id=?", (rows + 2,))
            assert not sql(
                "SELECT rowid FROM search_name WHERE search_name MATCH 'renamed'"
            ).fetchall()
            sql("INSERT INTO search_name(search_name,rank) VALUES('integrity-check',1)")
        digest = hashlib.sha256()
        root_token = "".join(chr(128 + (ROOT >> shift & 31)) for shift in (10, 5, 0))
        # Ranking external-content rows can fetch content by key. Bound that auxiliary
        # check on the million-row fixture; integrity-check above remains exhaustive.
        high = KEY + (32 if rows >= 1_000_000 else rows)
        for term in ("mix", "009", f'root:"{root_token}" AND name:"009"'):
            for row in sql(
                "SELECT rowid,rank FROM search_name WHERE search_name MATCH ? "
                "AND rowid BETWEEN ? AND ? ORDER BY rank,rowid",
                (term, KEY + 1, high),
            ):
                digest.update(repr(row).encode("ascii") + b"\n")
        db.close()
        print(
            json.dumps(
                dict(
                    variant=variant,
                    rows=rows,
                    churn=churn,
                    sqlite=sqlite3.sqlite_version,
                    rank_sample_max_id=high - KEY,
                    count_uses_Count="Count" in ops,
                    fill_plan=plan,
                    progress_callbacks_per_100_ops=callbacks,
                    phases=phases,
                    rank_sha256=digest.hexdigest(),
                    external_content_integrity="ok",
                    snapshot_bytes=os.path.getsize(path),
                )
            )
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("variant", choices=["baseline", "candidate"])
    p.add_argument("rows", type=int)
    p.add_argument("--churn", action="store_true")
    p.add_argument("--abort", action="store_true")
    p.add_argument(
        "--work-count",
        action="store_true",
        help="separate VM-work probe; do not pool these timings",
    )
    args = p.parse_args()
    if not 1 <= args.rows <= 1_000_000:
        p.error("1..1,000,000 synthetic rows per run")
    main(args.variant, args.rows, args.churn, args.abort, args.work_count)
