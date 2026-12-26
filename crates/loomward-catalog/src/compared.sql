-- What a byte-by-byte comparison settled (derived; no names, no paths). Created at every open and not versioned: an
-- older build ignores it, and purging or forgetting a root deletes its rows through the foreign key.
-- A row speaks only while the file still has this size and these times. Two rows of one round were read against each
-- other: same part, equal bytes; different part, different bytes. Rows of different rounds say nothing about each other.
CREATE TABLE IF NOT EXISTS compared (
  root_id INTEGER NOT NULL REFERENCES root(id) ON DELETE CASCADE,
  file_id BLOB NOT NULL CHECK (length(file_id) = 16),
  size INTEGER NOT NULL CHECK (size > 0), modified_ft INTEGER NOT NULL, changed_ft INTEGER NOT NULL,
  round INTEGER NOT NULL, part INTEGER, refusal TEXT CHECK (length(refusal) <= 64), at_ns INTEGER NOT NULL,
  CHECK ((part IS NULL) <> (refusal IS NULL)),
  PRIMARY KEY (root_id, file_id)) STRICT, WITHOUT ROWID;
-- What earlier rounds said of the same content, the last few of them: a later round that a file missed, because its
-- disk was away, would otherwise make it forgotten that the two were found to differ.
CREATE TABLE IF NOT EXISTS compared_before (
  root_id INTEGER NOT NULL REFERENCES root(id) ON DELETE CASCADE,
  file_id BLOB NOT NULL CHECK (length(file_id) = 16),
  size INTEGER NOT NULL, modified_ft INTEGER NOT NULL, changed_ft INTEGER NOT NULL,
  round INTEGER NOT NULL, part INTEGER NOT NULL,
  PRIMARY KEY (root_id, file_id, round)) STRICT, WITHOUT ROWID;
