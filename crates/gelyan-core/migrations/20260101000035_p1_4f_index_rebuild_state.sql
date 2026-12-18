-- ============================================================================
-- P1.4f review fix: a lost store index must stay unavailable while it is rebuilt.
--
-- `document_schema = 0` alone cannot distinguish the pre-P1.4f migration state (an
-- existing index whose old documents may still be searched) from an index the engine
-- lost and that a settings push or a document write recreated empty. The flag is set
-- when the loss is reported or when a settings push creates a new index, and is cleared
-- only by a completed full reindex.
-- ============================================================================

ALTER TABLE search_index_states
    ADD COLUMN rebuild_required BOOLEAN NOT NULL DEFAULT FALSE;

COMMENT ON COLUMN search_index_states.rebuild_required IS
    'TRUE when the store index is known lost/being rebuilt and must not be queried as a catalogue';
