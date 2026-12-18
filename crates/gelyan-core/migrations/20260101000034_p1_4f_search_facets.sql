-- Migration 34 — Sprint P1.4f: storefront search and faceted navigation
-- (docs/specs/storefront-search-and-facets.md §2, §7).
--
--   - `attribute_definitions.is_filterable_in_search` (search page filter, defaults to the
--     category flag for existing rows) and `facet_position` (ascending order in the panel).
--   - Both filter flags are limited to `select`, `multiselect` and `boolean` attributes, and
--     never to an attribute whose code is a reserved storefront URL parameter (`q`, `prix`, `tri`,
--     `page`, `stock`, `categorie`): the storefront mirrors filters as `?<attribute code>=...`.
--   - `search_synonyms` and `search_stop_words`: merchant vocabulary per store, pushed to the
--     store's Meilisearch index settings by `configure_index`.
--   - At most one pending `search.reindex_store` job per store (partial unique index), so many
--     settings changes in a row enqueue a single full reindex.
--   - `search_index_states`: what each store index really holds (the filterable fields its
--     settings last applied, the filter fields every document carries, and the document schema
--     of its last full reindex). Listings only ask the engine for fields it can filter, and
--     category pages use the SQL fallback until the first P1.4f reindex of their store has
--     finished.
--   - One search index per store: two store codes can no longer map to the same index name.
--   - Full reindexes run on their own `search_reindex` queue, so a long rebuild never delays
--     mail, payment or product-update jobs on the `default` queue.
--
-- Existing data: the migration first clears both filter flags on attributes of another type,
-- or with a reserved code, and lists them in a NOTICE, so the new CHECK never fails on an
-- existing database. It depends on no table created by P1.4e, P1.4g or P1.4h.

-- ============================================================================
-- 0. Codes an attribute filter can never use
-- ============================================================================
-- The storefront mirrors a filter as `?<attribute code>=...` and the API as `f.<code>`, so a
-- filter code must not be a French listing parameter (`q`, `prix`, `tri`, `page`, `stock`,
-- `categorie`), a built-in facet code of the API (`price`, `category`, `in_stock`), or a
-- campaign / click-id parameter (`utm_*`, `gclid`, `fbclid`, `msclkid`, `mc_cid`, `mc_eid`).
-- Mirrored by `listing::is_reserved_filter_code` and the storefront `isMarketingParam`.
CREATE FUNCTION search_filter_code_is_reserved(code TEXT) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp AS $$
    SELECT code IN ('q', 'prix', 'tri', 'page', 'stock', 'categorie',
                    'price', 'category', 'in_stock',
                    'gclid', 'fbclid', 'msclkid', 'mc_cid', 'mc_eid')
        OR starts_with(code, 'utm_');
$$;

-- ============================================================================
-- 1. Clear filter flags the new CHECK would refuse, with a notice per attribute
-- ============================================================================
DO $$
DECLARE
    cleared RECORD;
BEGIN
    FOR cleared IN
        UPDATE attribute_definitions
        SET is_filterable = FALSE
        WHERE is_filterable
          AND (data_type NOT IN ('select', 'multiselect', 'boolean')
               OR search_filter_code_is_reserved(code))
        RETURNING code, data_type
    LOOP
        RAISE NOTICE 'P1.4f: attribute "%" (%) is no longer a filter: only select, multiselect and boolean attributes with a non-reserved code can be filters',
            cleared.code, cleared.data_type;
    END LOOP;
END $$;

-- ============================================================================
-- 2. Filter settings on attribute definitions
-- ============================================================================
ALTER TABLE attribute_definitions
    ADD COLUMN is_filterable_in_search BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN facet_position INT NOT NULL DEFAULT 0
        CONSTRAINT chk_attribute_definitions_facet_position
        CHECK (facet_position BETWEEN 0 AND 10000);

-- The search page filter defaults to the category flag (spec §2).
UPDATE attribute_definitions SET is_filterable_in_search = is_filterable;

-- Start the panel order from the existing attribute order.
UPDATE attribute_definitions
SET facet_position = LEAST(GREATEST(sort_order, 0), 10000);

ALTER TABLE attribute_definitions
    ADD CONSTRAINT chk_attribute_definitions_filter_types
    CHECK (
        NOT (is_filterable OR is_filterable_in_search)
        OR data_type IN ('select', 'multiselect', 'boolean')
    ),
    ADD CONSTRAINT chk_attribute_definitions_filter_reserved_codes
    CHECK (
        NOT (is_filterable OR is_filterable_in_search)
        OR NOT search_filter_code_is_reserved(code)
    );

-- ============================================================================
-- 3. Merchant vocabulary per store
-- ============================================================================
CREATE TABLE search_synonyms (
    id             UUID PRIMARY KEY DEFAULT uuidv7(),
    store_id       UUID NOT NULL REFERENCES stores(id) ON DELETE CASCADE,
    -- A group (`one_way_source IS NULL`): every term is a synonym of the others.
    -- One-way (`one_way_source` set): searching the source also finds every term.
    terms          TEXT[] NOT NULL,
    one_way_source TEXT NULL,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT chk_search_synonyms_terms_count
        CHECK (cardinality(terms) BETWEEN 1 AND 20),
    CONSTRAINT chk_search_synonyms_group_size
        CHECK (one_way_source IS NOT NULL OR cardinality(terms) >= 2),
    CONSTRAINT chk_search_synonyms_one_way_source
        CHECK (
            one_way_source IS NULL
            OR (one_way_source = lower(btrim(one_way_source))
                AND char_length(one_way_source) BETWEEN 1 AND 64
                AND one_way_source !~ '[[:cntrl:]]'
                AND one_way_source NOT IN ('.', '..')
                AND NOT (one_way_source = ANY (terms)))
        )
);

-- Each term is non-empty, trimmed, lower-cased, at most 64 characters, and not repeated.
CREATE FUNCTION search_terms_are_valid(terms TEXT[]) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp AS $$
    SELECT NOT EXISTS (
        SELECT 1 FROM unnest(terms) AS t(term)
        WHERE term IS NULL
           OR term <> lower(btrim(term))
           OR char_length(term) NOT BETWEEN 1 AND 64
           OR term ~ '[[:cntrl:]]'
           -- Resolved away in a URL path segment: such a term could never be deleted.
           OR term IN ('.', '..')
    )
    AND (SELECT count(DISTINCT term) FROM unnest(terms) AS t(term)) = cardinality(terms);
$$;

ALTER TABLE search_synonyms
    ADD CONSTRAINT chk_search_synonyms_terms_valid CHECK (search_terms_are_valid(terms));

CREATE INDEX idx_search_synonyms_store ON search_synonyms (store_id, created_at);

-- A one-way source is defined once per store; a group is not repeated with the same terms
-- (the application stores the terms of a group sorted, so equal groups have equal arrays).
CREATE UNIQUE INDEX uq_search_synonyms_one_way_source
    ON search_synonyms (store_id, one_way_source)
    WHERE one_way_source IS NOT NULL;
-- Keyed by a digest of the terms: a group of 20 terms of 64 characters can exceed the B-tree
-- key size. Terms never hold control characters, so the U+001F separator is unambiguous.
CREATE FUNCTION search_terms_key(terms TEXT[]) RETURNS TEXT
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp AS $$
    SELECT md5(array_to_string(terms, chr(31)));
$$;
CREATE UNIQUE INDEX uq_search_synonyms_group_terms
    ON search_synonyms (store_id, search_terms_key(terms))
    WHERE one_way_source IS NULL;

CREATE TABLE search_stop_words (
    store_id   UUID NOT NULL REFERENCES stores(id) ON DELETE CASCADE,
    word       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (store_id, word),
    CONSTRAINT chk_search_stop_words_word
        CHECK (word = lower(btrim(word)) AND char_length(word) BETWEEN 1 AND 64
               AND word !~ '[[:cntrl:]]' AND word NOT IN ('.', '..'))
);

REVOKE ALL ON FUNCTION search_terms_are_valid(TEXT[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION search_terms_key(TEXT[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION search_filter_code_is_reserved(TEXT) FROM PUBLIC;

-- ============================================================================
-- 4. One pending full reindex per store
-- ============================================================================
CREATE UNIQUE INDEX uq_async_jobs_pending_search_reindex_store
    ON async_jobs ((payload->>'store_id'))
    WHERE job_type = 'search.reindex_store' AND status = 'pending';

-- ============================================================================
-- 4b. Applied state of each store index
-- ============================================================================
CREATE TABLE search_index_states (
    store_id              UUID PRIMARY KEY REFERENCES stores(id) ON DELETE CASCADE,
    -- Fields the index settings last applied as filterable (engine field names).
    filterable_attributes TEXT[] NOT NULL DEFAULT '{}',
    settings_applied_at   TIMESTAMPTZ,
    -- Filter fields every document carries: those of the settings the last completed full
    -- reindex started from, minus any field dropped from the settings since. A field the
    -- merchant just turned into a filter is only used once a full reindex filled it.
    populated_attributes  TEXT[] NOT NULL DEFAULT '{}',
    -- Schema version of the documents written by the last completed full reindex
    -- (0 = documents from before P1.4f, without `visible_in_*` / `category_path_ids`).
    document_schema       SMALLINT NOT NULL DEFAULT 0,
    documents_indexed_at  TIMESTAMPTZ,
    CONSTRAINT chk_search_index_states_document_schema CHECK (document_schema >= 0)
);

-- ============================================================================
-- 4c. Lease extension for long jobs
-- ============================================================================
-- A full store reindex can outlast the worker's visibility timeout. While it runs, the worker
-- pushes this deadline forward; a processing job is only reclaimed once both its lease and
-- this extension have expired. Cleared on every claim.
ALTER TABLE async_jobs ADD COLUMN lease_extended_until TIMESTAMPTZ NULL;

-- ============================================================================
-- 4d. One search index per store
-- ============================================================================
-- The engine index of a store is `gelyan_products_<suffix>`, the code lower-cased with every
-- character outside `[A-Za-z0-9_-]` replaced by `_` (`MeilisearchEngine::index_name`). Two
-- codes with the same suffix (`DEFAULT_FR` and `default_fr`) would share one index.
CREATE FUNCTION search_index_suffix(code TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp AS $$
    SELECT lower(regexp_replace(code, '[^A-Za-z0-9_-]', '_', 'g'));
$$;
REVOKE ALL ON FUNCTION search_index_suffix(TEXT) FROM PUBLIC;

DO $$
DECLARE
    clash TEXT;
BEGIN
    SELECT string_agg(codes, '; ') INTO clash
    FROM (
        SELECT string_agg(code, ', ' ORDER BY code) AS codes
        FROM stores
        GROUP BY search_index_suffix(code)
        HAVING count(*) > 1
    ) AS dup;
    IF clash IS NOT NULL THEN
        RAISE EXCEPTION 'P1.4f: these store codes would share one search index, rename all but one of each group first: %', clash;
    END IF;
END $$;

CREATE UNIQUE INDEX uq_stores_search_index_suffix ON stores (search_index_suffix(code));

-- ============================================================================
-- 5. Least privilege for the runtime login
-- ============================================================================
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON search_synonyms, search_stop_words TO gelyan_app;
        REVOKE TRUNCATE, REFERENCES, TRIGGER ON search_synonyms, search_stop_words FROM gelyan_app;
        GRANT EXECUTE ON FUNCTION search_terms_are_valid(TEXT[]) TO gelyan_app;
        GRANT EXECUTE ON FUNCTION search_terms_key(TEXT[]) TO gelyan_app;
        GRANT EXECUTE ON FUNCTION search_filter_code_is_reserved(TEXT) TO gelyan_app;
        GRANT EXECUTE ON FUNCTION search_index_suffix(TEXT) TO gelyan_app;
        GRANT SELECT, INSERT, UPDATE ON search_index_states TO gelyan_app;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER ON search_index_states FROM gelyan_app;
    END IF;
END $$;

-- ============================================================================
-- 6. Rebuild every active store index with the new fields (`visible_in_*`, `f_<code>`,
--    `category_path_ids`, sortable fields) once the worker starts.
-- ============================================================================
INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
SELECT 'search_reindex', 'search.reindex_store', jsonb_build_object('store_id', s.id), 5
FROM stores s
JOIN channels c ON c.id = s.channel_id
WHERE s.is_active = TRUE AND c.is_active = TRUE
ON CONFLICT ((payload->>'store_id'))
    WHERE job_type = 'search.reindex_store' AND status = 'pending'
DO NOTHING;
