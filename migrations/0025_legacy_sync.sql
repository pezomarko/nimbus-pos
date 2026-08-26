-- Cutover tooling: Nimbus becomes the loyalty source of truth while the
-- legacy wshp tills still write for not-yet-migrated offices.
--
--  * customers.user_uuid — the identity key the website / Nimbus Booking use
--    (wshp customer.user_uuid). Generated on first API contact when missing.
--  * legacy_map — durable legacy-id → nimbus-id links so `migrate_legacy
--    --incremental` is idempotent (the full migration only kept them in RAM).
--  * legacy_sync_runs — audit trail of every sync run (cursor + counts).

ALTER TABLE customers ADD COLUMN user_uuid text;
CREATE UNIQUE INDEX idx_customers_user_uuid ON customers (user_uuid) WHERE user_uuid IS NOT NULL;

CREATE TABLE legacy_map (
    kind        text   NOT NULL,   -- company | office | register | user | customer | product | invoice | discount
    legacy_id   bigint NOT NULL,
    scope       bigint NOT NULL DEFAULT 0,  -- brand id for brand-scoped kinds (product), else 0
    nimbus_id   bigint NOT NULL,
    linked_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, legacy_id, scope)
);
CREATE INDEX idx_legacy_map_nimbus ON legacy_map (kind, nimbus_id);

CREATE TABLE legacy_sync_runs (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    started_at    timestamptz NOT NULL DEFAULT now(),
    finished_at   timestamptz,
    mode          text NOT NULL,          -- full | incremental
    args          text NOT NULL DEFAULT '',
    dry_run       boolean NOT NULL DEFAULT false,
    ok            boolean,
    error         text,
    stats         jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- highest legacy invoice id imported so far (cursor for the next run)
    invoice_cursor bigint NOT NULL DEFAULT 0
);
