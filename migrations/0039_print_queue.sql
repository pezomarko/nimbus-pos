-- Remote slips for the salons. The Epson TM-T20IV cannot poll a server
-- (no Server Direct Print), so the server queues a job per office and the
-- salon tablet — signed in, on the LAN with the printer — pulls it
-- (GET /printer/queue), prints it through the register's own printer path
-- (ePOS from the browser, or the server for network/CloudPRNT registers)
-- and acknowledges. First use: the "Rezervacija web narudžbe" slip printed
-- the moment studiomarcela.hr/shop registers a paid pickup order, so the
-- salon packs the goods before the customer arrives.
CREATE TABLE print_queue (
    id               bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    office_id        bigint NOT NULL REFERENCES offices(id),
    kind             text   NOT NULL,                 -- 'web_order' | 'web_order_cancel'
    ref_id           bigint NOT NULL,                 -- web_orders.id
    label            text   NOT NULL DEFAULT '',      -- shown in the banner / Pisač log
    created_at       timestamptz NOT NULL DEFAULT now(),
    claimed_at       timestamptz,                     -- a tablet is printing it right now
    claimed_register bigint REFERENCES registers(id),
    attempts         int    NOT NULL DEFAULT 0,       -- automatic attempts; ≥ 5 = manual only
    last_error       text   NOT NULL DEFAULT '',
    printed_at       timestamptz,
    printed_register bigint REFERENCES registers(id),
    printed_by       bigint,                          -- user id (NULL = server-side delivery)
    printed_how      text   NOT NULL DEFAULT ''       -- 'epos' | 'server' | 'manual' | 'dismissed' | 'cancelled'
);
CREATE INDEX idx_print_queue_open ON print_queue (office_id, id) WHERE printed_at IS NULL;
CREATE INDEX idx_print_queue_ref ON print_queue (kind, ref_id);
