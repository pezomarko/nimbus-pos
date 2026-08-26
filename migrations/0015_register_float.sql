-- Standing drawer float (polog): stays in the register across days. Offices
-- default to the automatic daily cycle — the drawer is assumed emptied back to
-- the float at close, so no daily "knjiženje" is needed; the manual journal
-- remains available per office via register_manual.
ALTER TABLE registers ADD COLUMN float_amount numeric(12,2) NOT NULL DEFAULT 0;
ALTER TABLE offices ADD COLUMN register_manual boolean NOT NULL DEFAULT false;

-- Seed each register's float from its most recently booked polog.
UPDATE registers r SET float_amount = COALESCE(
    (SELECT m.amount FROM register_movements m
     WHERE m.register_id = r.id AND m.kind = 'opening_float'
     ORDER BY m.id DESC LIMIT 1), 0);
