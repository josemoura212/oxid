-- Links with a chosen name, on a domain the account owns.
--
-- Additive for the API version already running: the new columns are nullable, and
-- the constraint its `ON CONFLICT` names keeps that name and its meaning for rows
-- without a domain. Rolling the image back does not need this undone while there are
-- no named links: with one, the older version can hand out its internal code, which
-- answers 404 here.
--
-- A revert has to keep this file. The migration Job refuses a database holding a
-- migration it does not know, and the deploy stops there.

CREATE TABLE domains (
    id BIGSERIAL PRIMARY KEY,
    -- Lowercase ASCII, punycode for international names: the form a Host header is
    -- compared in.
    host TEXT NOT NULL CHECK (host = lower(host)),
    owner_id BIGINT NOT NULL REFERENCES users (id),
    -- What the owner publishes in a TXT record to prove control of the domain.
    verification_token TEXT NOT NULL,
    -- Names the domain's own site already answers. A link under one of them would
    -- be created and never reached.
    reserved_names TEXT[] NOT NULL DEFAULT '{}',
    -- NULL until the TXT record is seen. Only verified domains answer requests.
    verified_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT domains_owner_host_key UNIQUE (owner_id, host)
);

-- Unique among verified domains only. A plain UNIQUE on `host` would let an
-- account claim a domain it does not control and lock the real owner out.
CREATE UNIQUE INDEX domains_verified_host_key ON domains (host)
    WHERE verified_at IS NOT NULL;

ALTER TABLE short_codes
    ADD COLUMN domain_id BIGINT REFERENCES domains (id),
    ADD COLUMN alias TEXT,
    -- NULL until the destination changes. Clicks are counted per name, so this is
    -- what tells where a count stops being about a single page.
    ADD COLUMN url_changed_at TIMESTAMPTZ,
    ADD CONSTRAINT short_codes_alias_with_domain
        CHECK ((domain_id IS NULL) = (alias IS NULL));

-- Same name, two more columns. A generated code is still one per (owner, url):
-- both are NULL there, and NULLS NOT DISTINCT treats them as equal.
ALTER TABLE short_codes
    DROP CONSTRAINT short_codes_owner_url_key,
    ADD CONSTRAINT short_codes_owner_url_key
        UNIQUE NULLS NOT DISTINCT (owner_id, url_id, domain_id, alias);

-- One destination per name on each domain. The predicate is on `domain_id` and not
-- on `alias` so the foreign key check can use the index too: otherwise removing a
-- domain scans every shortcode.
CREATE UNIQUE INDEX short_codes_domain_alias_key ON short_codes (domain_id, alias)
    WHERE domain_id IS NOT NULL;
