-- SQLite dialect for dense vectors via sqlite-vec (exact / brute-force KNN).
-- Formatted per .agents/skills/sql-guidelines where SQLite allows.
-- Apply after 001_core.sql. The sqlite-vec extension MUST be loaded first;
-- silent float-blob fallback is forbidden.
--
-- Width-independent DDL only: the `item_embeddings` vec0 table is generated for
-- the resolved embedding space width at bootstrap (see clio-store::vector_ddl).
--
-- Ceiling: vec0 exact KNN is comfortable for tens–low hundreds of thousands of
-- vectors; ANN is out of scope for this schema revision.

PRAGMA foreign_keys = ON;

-- Lexical retrieval (keyed blind index). content_text holds one keyed term
-- digest per stemmed token of the item's assembled text: space-joined lowercase
-- `k`-prefixed 32-hex-char HMAC-SHA256 truncations, written and replaced by the
-- index path (`clio ops reindex --target lexical` rewrites pre-existing rows).
-- No readable word is stored. Tokenisation is applied before hashing and is the
-- same on the write path and the query path (lowercase, accent folding, Porter
-- stemming); the FTS5 porter tokenizer then applies to the hex digest tokens,
-- identically on both sides.
CREATE VIRTUAL TABLE IF NOT EXISTS items_fts
USING fts5
(
  item_id UNINDEXED,
  bank_id UNINDEXED,
  content_text,
  tokenize = 'porter'
);

-- Correction lineage columns. 001_core.sql declares them for
-- fresh databases; the SQLite convergence hook adds them to pre-existing
-- databases before this file runs. Indexes are created here so they never
-- reference a column a legacy database has not yet been given.
CREATE INDEX IF NOT EXISTS items_superseded_by_id_inx
ON items (superseded_by_id);

CREATE INDEX IF NOT EXISTS items_corrects_item_id_inx
ON items (corrects_item_id);

-- ---------------------------------------------------------------------------
-- Store format gate. Every write of subject content and every erasure inserts
-- into subject_keys first. A release from before the per-bank keys names no
-- store_format there, reads only the shared key, and would seal or erase under
-- the wrong one, so its insert is refused.
-- ---------------------------------------------------------------------------
CREATE TRIGGER IF NOT EXISTS subject_keys_store_format
BEFORE INSERT ON subject_keys
WHEN NEW.store_format IS NULL
BEGIN
  SELECT RAISE(ABORT, 'a newer Clio release wrote this store; upgrade this Clio to use it');
END;

-- ---------------------------------------------------------------------------
-- audit_events immutability: append-only telemetry.
-- UPDATE and DELETE must fail at the database level. The one accepted UPDATE is
-- the rewrite a verified compliance erasure makes: the free-text detail keys
-- become a fixed marker, a detail that is not a JSON object becomes a marker as
-- a whole, and an explicit edge id is cut before one of its separators. Nothing
-- else in the row may change, so no history can be rewritten. The erasure decides
-- where to cut. The cut is compared as bytes, because text functions stop at a
-- NUL. Keep the detail expression equal to the one in
-- clio-store::sqlite_erase_notes.
-- ---------------------------------------------------------------------------
CREATE TRIGGER IF NOT EXISTS audit_events_no_rewrite
BEFORE UPDATE ON audit_events
WHEN COALESCE
(
  NEW.rowid IS OLD.rowid
  AND NEW.id IS OLD.id
  AND NEW.bank_id IS OLD.bank_id
  AND NEW.operation IS OLD.operation
  AND NEW.category IS OLD.category
  AND NEW.epistemic_kind IS OLD.epistemic_kind
  AND NEW.confidence IS OLD.confidence
  AND NEW.admission_score IS OLD.admission_score
  AND NEW.actor IS OLD.actor
  AND NEW.hygiene_action IS OLD.hygiene_action
  AND NEW.created_at IS OLD.created_at
  AND
  (
    NEW.item_id IS OLD.item_id
    OR
    (
      typeof(NEW.item_id) = 'text'
      AND substr(CAST(NEW.item_id AS BLOB), 1, 5) = CAST('expl' || char(31) AS BLOB)
      AND substr(CAST(OLD.item_id AS BLOB), 1, length(CAST(NEW.item_id AS BLOB)) + 1)
        = CAST(NEW.item_id || char(31) AS BLOB)
    )
  )
  AND NEW.detail_json IS CASE
    WHEN NOT json_valid(OLD.detail_json) THEN '{"erased":true}'
    WHEN json_type(OLD.detail_json) <> 'object' THEN '{"erased":true}'
    ELSE json_replace(OLD.detail_json, '$.reason', '[erased]', '$.note', '[erased]',
                      '$.relationship', '[erased]', '$.edge_id', '[erased]') END,
  0
) = 0
BEGIN
  SELECT RAISE(ABORT, 'audit_events is append-only: UPDATE rejected');
END;

-- Earlier databases carry a trigger of this name that also refuses the erasure.
DROP TRIGGER IF EXISTS audit_events_no_update;

CREATE TRIGGER IF NOT EXISTS audit_events_no_delete
BEFORE DELETE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events is append-only: DELETE rejected');
END;
