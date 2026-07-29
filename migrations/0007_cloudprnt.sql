-- Star CloudPRNT: cloud print queue for printers that poll the server over
-- outbound HTTP(S) — works behind NAT/firewall with no port forwarding, and
-- survives flaky salon connectivity (jobs wait in the queue until fetched).
-- Any register (any office, any device) may target the same printer by MAC.

ALTER TABLE registers DROP CONSTRAINT registers_printer_mode_check;
ALTER TABLE registers ADD CONSTRAINT registers_printer_mode_check
    CHECK (printer_mode IN ('browser', 'network', 'webusb', 'rawbt', 'cloudprnt'));

-- One row per printer that has ever polled us; purely informational
-- (online/offline display), keyed by normalized MAC (12 lowercase hex chars).
CREATE TABLE cloud_printers (
    mac          text PRIMARY KEY,
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    last_status  text NOT NULL DEFAULT ''
);

CREATE TABLE print_jobs (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    printer_mac text NOT NULL,               -- normalized MAC of the target printer
    token       text NOT NULL UNIQUE,        -- unguessable job token (in poll replies & GET/DELETE)
    media_type  text NOT NULL DEFAULT 'application/vnd.star.starprnt',
    label       text NOT NULL DEFAULT '',    -- human description ("Račun 12/P1/1")
    data        bytea NOT NULL,
    status      text NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'printing', 'done', 'failed')),
    result_code text,                        -- printer's DELETE ?code=… (or 'expired')
    created_at  timestamptz NOT NULL DEFAULT now(),
    fetched_at  timestamptz,
    done_at     timestamptz
);
CREATE INDEX idx_print_jobs_pending ON print_jobs (printer_mac, id)
    WHERE status IN ('queued', 'printing');
