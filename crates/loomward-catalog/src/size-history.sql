-- What the largest folders held at the end of each whole scan (LW-159, derived). Created at every open and not
-- versioned: an older build ignores it. A folder's name is kept because a folder that is gone has no other row;
-- purging or forgetting a root deletes both tables' rows through the foreign keys.
CREATE TABLE IF NOT EXISTS size_sample (
  run_id INTEGER PRIMARY KEY, root_id INTEGER NOT NULL REFERENCES root(id) ON DELETE CASCADE,
  finished_at_ns INTEGER NOT NULL,
  -- No folder without a row was larger than this when it was taken; zero when every folder has one.
  floor INTEGER NOT NULL CHECK (floor >= 0),
  -- Every folder directly inside one kept for its size has a row too if it was not read whole, or if something in it, or
  -- it itself, was left out.
  gaps_kept INTEGER NOT NULL CHECK (gaps_kept IN (0,1)),
  left_out_kept INTEGER NOT NULL CHECK (left_out_kept IN (0,1))) STRICT;
CREATE INDEX IF NOT EXISTS size_sample_by_root ON size_sample(root_id, run_id);
CREATE TABLE IF NOT EXISTS size_folder (
  run_id INTEGER NOT NULL REFERENCES size_sample(run_id) ON DELETE CASCADE,
  dir_id INTEGER NOT NULL, parent_id INTEGER, name TEXT NOT NULL, born_run INTEGER NOT NULL,
  logical INTEGER NOT NULL, allocated INTEGER,           -- everything below it; NULL allocated = unknown
  own_logical INTEGER NOT NULL,                          -- the files directly in it
  listed INTEGER NOT NULL CHECK (listed IN (0,1)),       -- its own listing was read whole by this run
  coverage INTEGER NOT NULL CHECK (coverage IN (0,1,2)), -- 1: so was every one below it; 2: left out, never read
  left_out INTEGER NOT NULL,                             -- 0: nothing in it was; else the same as long as the same was
  beside INTEGER NOT NULL CHECK (beside IN (0,1)),       -- kept for that or a gap, and not for its size
  PRIMARY KEY (run_id, dir_id)) STRICT, WITHOUT ROWID;
