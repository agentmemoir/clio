-- Postgres / pgvector dialect (Compose default).
-- Formatted per .agents/skills/sql-guidelines.
-- Applied after 001_core.sql. Width-independent DDL only: `item_embeddings` and
-- its index are generated for the resolved embedding space width at bootstrap
-- (see clio-store::vector_ddl), so one schema serves any configured model width.

CREATE EXTENSION IF NOT EXISTS vector;

-- Optional lexical aid (Postgres). SQLite uses FTS5 in 002_vectors_sqlite.sql.
-- content_tsv holds `to_tsvector('simple', ...)` over keyed term digests:
-- space-joined lowercase `k`-prefixed 32-hex-char HMAC-SHA256 truncations, one
-- per stemmed token of the item's assembled text, so the column carries no
-- readable word. Tokenisation
-- before hashing is the same on the write path and the query path (lowercase,
-- accent folding, Porter stemming); `simple` then tokenises the hex digests
-- identically on both sides. `clio ops reindex --target lexical` rewrites rows
-- written before this form existed.
ALTER TABLE items ADD COLUMN IF NOT EXISTS content_tsv tsvector;

CREATE INDEX IF NOT EXISTS items_content_tsv_inx
ON items
USING gin (content_tsv);

-- Correction lineage columns. 001_core.sql declares them for
-- fresh databases; pre-existing Postgres databases converge here.
ALTER TABLE items ADD COLUMN IF NOT EXISTS corrects_item_id text;
ALTER TABLE items ADD COLUMN IF NOT EXISTS superseded_by_id text;

-- Optional bounded descriptive source `context` carriers. 001_core.sql
-- declares them for fresh databases; pre-existing Postgres databases converge
-- here. Sealed ciphertext columns only: no plaintext context at rest.
ALTER TABLE beliefs ADD COLUMN IF NOT EXISTS context_cipher text;
ALTER TABLE persona_stable_entries ADD COLUMN IF NOT EXISTS context_cipher text;
ALTER TABLE persona_preferences ADD COLUMN IF NOT EXISTS context_cipher text;
-- Effective time of the currently stored sealed context. 001_core.sql
-- declares them for fresh databases; pre-existing Postgres databases converge here.
ALTER TABLE persona_preferences ADD COLUMN IF NOT EXISTS context_as_of text;
ALTER TABLE beliefs ADD COLUMN IF NOT EXISTS context_as_of text;

-- Sealed triple VALUE carrier. 001_core.sql declares it for
-- fresh databases; pre-existing Postgres databases converge here. A table
-- that still carries the legacy plaintext `object` column stays refused on
-- open; restore a converted backup, then retry.
ALTER TABLE triples ADD COLUMN IF NOT EXISTS object_ciphertext text;

-- Distilled-unit reconciliation state. 001_core.sql declares these for fresh
-- databases; pre-existing Postgres databases converge here. The constant
-- integer default is metadata-only on ALTER (no table rewrite); pre-v2 rows
-- read revision 1 and no stale state.
ALTER TABLE distilled_units ADD COLUMN IF NOT EXISTS revision integer NOT NULL DEFAULT 1;
ALTER TABLE distilled_units ADD COLUMN IF NOT EXISTS stale_reason text;
ALTER TABLE distilled_units ADD COLUMN IF NOT EXISTS stale_detail text;
ALTER TABLE distilled_units ADD COLUMN IF NOT EXISTS stale_at text;
-- Per-revision evidence trail (record shape v3). A constant default, which is
-- what `ADD COLUMN` accepts on a populated table; pre-v3 rows read an empty
-- trail and the next revision a wave writes starts one.
ALTER TABLE distilled_units ADD COLUMN IF NOT EXISTS evidence_json text NOT NULL DEFAULT '[]';

-- Owner of a stored sync copy. 001_core.sql declares both columns for fresh
-- databases; pre-existing Postgres databases converge here. An existing row
-- reads NULL, an unknown owner, until a node that can open it records one.
ALTER TABLE sync_mutations ADD COLUMN IF NOT EXISTS copy_owner text;
ALTER TABLE sync_dead_letter ADD COLUMN IF NOT EXISTS copy_owner text;

-- The first close behind the peer's close that ended an edge. 001_core.sql declares the column
-- for fresh databases; pre-existing Postgres databases converge here.
ALTER TABLE triples ADD COLUMN IF NOT EXISTS peer_close text;

-- The assistant and the source memory of a task version. 001_core.sql declares the columns for
-- fresh databases; pre-existing Postgres databases converge here.
ALTER TABLE task_records ADD COLUMN IF NOT EXISTS assistant text;
ALTER TABLE task_records ADD COLUMN IF NOT EXISTS source_memory_id text;

-- The task a memory was written under. 001_core.sql declares the column for fresh databases;
-- pre-existing Postgres databases converge here.
ALTER TABLE items ADD COLUMN IF NOT EXISTS task_id text;

-- Persona-context erasure tombstone. 001_core.sql declares it
-- for fresh databases; the IF NOT EXISTS form converges pre-existing ones.
CREATE TABLE IF NOT EXISTS persona_erase_tombstones
(
  bank_id                                                                                      text PRIMARY KEY,
  erased_at                                                                                    text NOT NULL
);

CREATE INDEX IF NOT EXISTS items_superseded_by_id_inx
ON items (superseded_by_id);

CREATE INDEX IF NOT EXISTS items_corrects_item_id_inx
ON items (corrects_item_id);

-- ---------------------------------------------------------------------------
-- audit_events immutability: append-only telemetry.
-- UPDATE and DELETE must fail at the database level. The one accepted UPDATE is
-- the rewrite a verified compliance erasure makes: the free-text detail keys
-- become a fixed marker, and an explicit edge id is cut before a separator. In
-- the row of an attribute observation the values may become the marker too.
-- Nothing else in the row may change, so no history can be rewritten.
-- ---------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION audit_detail_without_notes(detail text)
RETURNS text
LANGUAGE plpgsql
IMMUTABLE
AS $$
DECLARE
  document jsonb;
  note_key text;
BEGIN
  document := detail::jsonb;
  IF jsonb_typeof(document) <> 'object' THEN
    RETURN '{"erased": true}';
  END IF;
  FOREACH note_key IN ARRAY ARRAY['reason', 'note', 'relationship', 'edge_id']
  LOOP
    document := jsonb_set(document, ARRAY[note_key], '"[erased]"', false);
  END LOOP;
  RETURN document::text;
EXCEPTION WHEN data_exception THEN
  -- jsonb refuses text that is not JSON and an escaped NUL. Neither can keep
  -- its other keys.
  RETURN '{"erased": true}';
END;
$$;

-- The detail of an attribute observation without its values.
CREATE OR REPLACE FUNCTION audit_detail_without_values(detail text)
RETURNS text
LANGUAGE plpgsql
IMMUTABLE
AS $$
DECLARE
  document jsonb := detail::jsonb;
  value_key text;
BEGIN
  FOREACH value_key IN ARRAY ARRAY['observed_value', 'state', 'trend']
  LOOP
    document := jsonb_set(document, ARRAY[value_key], '"[erased]"', false);
  END LOOP;
  RETURN document::text;
END;
$$;

-- The search_path is fixed and the helpers are named through the table's own
-- schema, so the caller's search_path cannot change what this function runs.
CREATE OR REPLACE FUNCTION audit_events_immutable()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  erased record;
BEGIN
  IF TG_OP = 'UPDATE' THEN
    erased := OLD;
    EXECUTE format('SELECT %I.audit_detail_without_notes($1)', TG_TABLE_SCHEMA)
      INTO erased.detail_json USING OLD.detail_json;
    -- An explicit edge id may be cut before any of its separators. The erasure
    -- decides where to cut.
    IF left(NEW.item_id, 5) = 'expl' || chr(31)
      AND left(OLD.item_id, length(NEW.item_id) + 1) = NEW.item_id || chr(31)
    THEN
      erased.item_id := NEW.item_id;
    END IF;
    IF NEW IS NOT DISTINCT FROM erased THEN
      RETURN NEW;
    END IF;
    IF OLD.item_id IS NULL AND OLD.operation IN ('continuous_observe', 'correct') THEN
      EXECUTE format('SELECT %I.audit_detail_without_values($1)', TG_TABLE_SCHEMA)
        INTO erased.detail_json USING erased.detail_json;
      IF NEW IS NOT DISTINCT FROM erased THEN
        RETURN NEW;
      END IF;
    END IF;
  END IF;
  RAISE EXCEPTION 'audit_events is append-only: % rejected', TG_OP;
END;
$$;

DROP TRIGGER IF EXISTS audit_events_no_update ON audit_events;
CREATE TRIGGER audit_events_no_update
BEFORE UPDATE ON audit_events
FOR EACH ROW EXECUTE FUNCTION audit_events_immutable();

DROP TRIGGER IF EXISTS audit_events_no_delete ON audit_events;
CREATE TRIGGER audit_events_no_delete
BEFORE DELETE ON audit_events
FOR EACH ROW EXECUTE FUNCTION audit_events_immutable();
