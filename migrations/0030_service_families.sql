-- Till: booking-style parent services. A family ("Žensko šišanje") is one
-- tile on the Kasa screen; its members are the sellable price variants
-- (kratka / poluduga / duga / extra duga / ekstenzije …) picked in a popup.
-- Retail products keep their groups (Proizvodi page, web API) but the till
-- shows them under a single "Proizvodi" chip.
CREATE TABLE service_families (
    id                 bigserial PRIMARY KEY,
    brand_id           bigint NOT NULL REFERENCES brands(id) ON DELETE CASCADE,
    name               text NOT NULL,
    group_id           bigint REFERENCES product_groups(id) ON DELETE SET NULL,
    sort_key           int NOT NULL DEFAULT 100,
    -- Nimbus Booking `services.id` this family stands for (informational for
    -- now; appointment → receipt matching later). NULL = not a bookable service.
    booking_service_id bigint,
    UNIQUE (brand_id, name)
);
ALTER TABLE products ADD COLUMN family_id bigint REFERENCES service_families(id) ON DELETE SET NULL;
ALTER TABLE products ADD COLUMN variant_label text NOT NULL DEFAULT '';
CREATE INDEX idx_products_family ON products (family_id);

-- Seed: every service name ending in " - <hair length>" is a variant of the
-- name without that suffix; a family is created only where two or more
-- variants share the prefix. Everything else stays a standalone tile and is
-- fixed by hand under Proizvodi → Osnovne usluge.
WITH x AS (
    SELECT id, brand_id, group_id, name,
           btrim(regexp_replace(name, '\s*-+\s*(kratka|poluduga|duga|extra duga|ekstenzije)\s*$', '', 'i')) AS fam,
           lower(btrim((regexp_match(name, '\s*-+\s*(kratka|poluduga|duga|extra duga|ekstenzije)\s*$', 'i'))[1])) AS var
    FROM products
    WHERE is_service AND deleted_at IS NULL
),
fams AS (
    SELECT brand_id, fam, min(group_id) AS group_id
    FROM x WHERE var IS NOT NULL
    GROUP BY 1, 2
    HAVING count(*) >= 2
),
ins AS (
    INSERT INTO service_families (brand_id, name, group_id)
    SELECT brand_id, fam, group_id FROM fams
    RETURNING id, brand_id, name
)
UPDATE products p
   SET family_id = ins.id, variant_label = x.var
  FROM x JOIN ins ON ins.brand_id = x.brand_id AND ins.name = x.fam
 WHERE p.id = x.id AND x.var IS NOT NULL;
