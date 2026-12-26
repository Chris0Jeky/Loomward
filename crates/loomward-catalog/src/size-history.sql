-- What the largest folders held at the end of each whole scan (LW-159, derived). Created at every open and not
-- versioned: an older build ignores it. A folder's name is kept because a folder that is gone has no other row;
-- purging or forgetting a root deletes both tables' rows through the foreign keys.
CREATE TABLE IF NOT EXISTS size_sample (
  run_id INTEGER PRIMARY KEY, root_id INTEGER NOT NULL REFERENCES root(id) ON DELETE CASCADE,
  finished_at_ns INTEGER NOT NULL,
  -- No folder without a row was larger than this when it was taken; zero when every folder has one.
  floor INTEGER NOT NULL CHECK (floor >= 0)) STRICT;
CREATE INDEX IF NOT EXISTS size_sample_by_root ON size_sample(root_id, run_id);
CREATE TABLE IF NOT EXISTS size_folder (
  run_id INTEGER NOT NULL REFERENCES size_sample(run_id) ON DELETE CASCADE,
  dir_id INTEGER NOT NULL, parent_id INTEGER, name TEXT NOT NULL, logical INTEGER NOT NULL,
  complete INTEGER NOT NULL CHECK (complete IN (0,1)),   -- every folder below it was read by this run
  PRIMARY KEY (run_id, dir_id)) STRICT, WITHOUT ROWID;
