-- One-off (prod + test), after migration 0030: link Studio Marcela (brand 1)
-- service families to Nimbus Booking `services.id` (booking prod DB, 5.9.2026).
-- Idempotent. Not a migration because booking ids are environment data.
BEGIN;

-- Families seeded by 0030 from the hair-length variants.
UPDATE service_families f SET booking_service_id = m.bid
FROM (VALUES ('ŽENSKO ŠIŠANJE', 8), ('ŠIŠANJE I FEN FRIZURA', 18), ('FEN FRIZURA', 13),
             ('BOJANJE', 28), ('PRELJEV', 37), ('PRAMENOVI', 71)) AS m(n, bid)
WHERE f.brand_id = 1 AND upper(btrim(f.name)) = m.n;

-- Standalone services that ARE booking services: a one-member family (same
-- tile, no popup) so the booking link exists.
WITH m(n, bid) AS (VALUES
    ('MUŠKO ŠIŠANJE', 3), ('MUŠKO ŠIŠANJE MAŠINICOM', 4),
    ('DJEČJE ŠIŠANJE - MUŠKO (DO 10 G.)', 5), ('DJEČJE ŠIŠANJE I FEN FRIZURA - ŽENSKO (DO 10 G.)', 85),
    ('BALAYAGE PRAMENOVI', 36), ('PRELJEV UZ PRAMENOVE', 67),
    ('MAKE UP', 53), ('SVEČANI MAKE UP', 54),
    ('PH-C5 TRETMAN', 48), ('PH-C5 TRETMAN I FRIZURA', 52),
    ('HAIR FILLER TRETMAN', 89), ('HAIR FILLER TRETMAN I FRIZURA', 87),
    ('TOTAL REPAIR TRETMAN', 88), ('TOTAL REPAIR TRETMAN I FRIZURA', 86),
    ('SVEČANA FRIZURA', 38), ('VJENČANA FRIZURA', 39), ('PROBNA VJENCANA FRIZURA', 41)),
ins AS (
    INSERT INTO service_families (brand_id, name, group_id, booking_service_id)
    SELECT DISTINCT ON (upper(btrim(p.name))) 1, btrim(p.name), p.group_id, m.bid
    FROM products p JOIN m ON upper(btrim(p.name)) = m.n
    WHERE p.brand_id = 1 AND p.is_service AND p.deleted_at IS NULL AND p.active
    ORDER BY upper(btrim(p.name)), p.id
    ON CONFLICT (brand_id, name) DO UPDATE SET booking_service_id = EXCLUDED.booking_service_id
    RETURNING id, name
)
UPDATE products p SET family_id = ins.id
FROM ins
WHERE p.brand_id = 1 AND p.is_service AND p.deleted_at IS NULL
  AND upper(btrim(p.name)) = upper(ins.name) AND p.family_id IS NULL;

SELECT f.name, f.booking_service_id, (SELECT count(*) FROM products p WHERE p.family_id = f.id) AS variants
FROM service_families f WHERE f.brand_id = 1 ORDER BY f.booking_service_id NULLS LAST, f.name;
COMMIT;
