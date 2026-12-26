-- Where each junction and symbolic link points, as written in it when a scan listed it (derived). Created at every
-- open and not versioned: an older build ignores it, and forgetting a root deletes its rows through the foreign key.
-- A row speaks only for the link that stands under this name now with this change time: another target changes it.
CREATE TABLE IF NOT EXISTS link_target (
  root_id INTEGER NOT NULL REFERENCES root(id) ON DELETE CASCADE,
  dir_id INTEGER NOT NULL, name TEXT NOT NULL, changed_ft INTEGER,
  target TEXT NOT NULL CHECK (length(target) BETWEEN 1 AND 32767), run INTEGER NOT NULL,
  PRIMARY KEY (root_id, dir_id, name)) STRICT, WITHOUT ROWID;
