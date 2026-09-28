-- Browser-side printing (Epson ePOS) leaves no trace on the server: the
-- tablet fetches the ESC/POS bytes and posts them to the printer on the salon
-- LAN, so a "printer stopped printing" report could only be diagnosed on the
-- tablet itself. Since 21.9.2026 static/js/print.js reports every attempt
-- and every certificate probe here (POST /printer/log); the Pisač page shows
-- the last rows per register and prod can be read with psql.
CREATE TABLE print_log (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    register_id bigint NOT NULL REFERENCES registers(id),
    user_id     bigint NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    kind        text NOT NULL DEFAULT 'print',  -- 'print' | 'probe'
    target      text NOT NULL DEFAULT '',       -- escpos path printed, or what triggered the probe
    printer     text NOT NULL DEFAULT '',       -- printer base URL as the browser used it
    ok          boolean NOT NULL,
    stage       text NOT NULL DEFAULT '',       -- ok | server | tls | unreachable | timeout | printer | response
    error       text NOT NULL DEFAULT '',
    ms          integer NOT NULL DEFAULT 0,
    browser     text NOT NULL DEFAULT '',       -- "Chrome (aplikacija)", "Samsung Internet (kartica)"…
    client      jsonb NOT NULL DEFAULT '{}'::jsonb
);
CREATE INDEX idx_print_log_register ON print_log (register_id, id DESC);
