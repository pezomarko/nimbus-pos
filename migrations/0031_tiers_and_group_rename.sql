-- Kasa grouping, round 2 (Pezo, 5.9.2026):
--  * "Kemijski procesi" = Bojanje + Pramenovi (one chip, like Booking's category)
--  * "Svečane prigode" = svečane/vjenčane frizure + make up, out of Feniranje i styling
--  * Hotel salons (Rixos/Sheraton) sell KLASIČNO/MODERNO tiers of the same
--    service: merge both tiers into the base family, variant label =
--    'klasično · kratka' (tier · length) so the popup shows tier sections.

-- ---- groups ---------------------------------------------------------------
UPDATE product_groups SET name = 'Kemijski procesi' WHERE name = 'Bojanje';
UPDATE products p SET group_id = k.id
  FROM product_groups pr JOIN product_groups k ON k.brand_id = pr.brand_id AND k.name = 'Kemijski procesi'
 WHERE pr.name = 'Pramenovi' AND p.group_id = pr.id;
UPDATE service_families f SET group_id = k.id
  FROM product_groups pr JOIN product_groups k ON k.brand_id = pr.brand_id AND k.name = 'Kemijski procesi'
 WHERE pr.name = 'Pramenovi' AND f.group_id = pr.id;
DELETE FROM product_groups WHERE name = 'Pramenovi';

INSERT INTO product_groups (brand_id, name, sort_key, color, kind)
SELECT brand_id, 'Svečane prigode', 25, 'amber', 'service' FROM product_groups WHERE name = 'Feniranje i styling'
ON CONFLICT (brand_id, name) DO NOTHING;
UPDATE products p SET group_id = s.id
  FROM product_groups s
 WHERE s.brand_id = p.brand_id AND s.name = 'Svečane prigode' AND p.is_service AND p.deleted_at IS NULL
   AND translate(lower(p.name), 'šđčćž', 'sdccz') ~ '(svecan|vjencan|make ?up|sminka|hollywood)';
UPDATE service_families f SET group_id = s.id
  FROM product_groups s
 WHERE s.brand_id = f.brand_id AND s.name = 'Svečane prigode'
   AND translate(lower(f.name), 'šđčćž', 'sdccz') ~ '(svecan|vjencan|make ?up|sminka|hollywood)';

-- ---- tiers → one family -----------------------------------------------------
CREATE TEMP TABLE tier_y AS
SELECT x.id, x.brand_id, x.group_id,
       CASE WHEN lower(x.tier_raw) LIKE 'k%' THEN 'klasično' ELSE 'moderno' END AS tier,
       btrim(regexp_replace(x.rest, '\s*-+\s*(kratka|poluduga|duga|extra duga|ekstenzije)\s*$', '', 'i'), ' ' || chr(160)) AS fam,
       lower(btrim((regexp_match(x.rest, '\s*-+\s*(kratka|poluduga|duga|extra duga|ekstenzije)\s*$', 'i'))[1])) AS len
FROM (
    SELECT p.id, p.brand_id, p.group_id,
           (regexp_match(p.name, '^\s*(klasi[čc]n[aoie]|modern[aoie])\s+', 'i'))[1] AS tier_raw,
           regexp_replace(p.name, '^\s*(klasi[čc]n[aoie]|modern[aoie])\s+', '', 'i') AS rest
    FROM products p WHERE p.is_service AND p.deleted_at IS NULL
) x
WHERE x.tier_raw IS NOT NULL;

INSERT INTO service_families (brand_id, name, group_id)
SELECT DISTINCT ON (y.brand_id, upper(y.fam)) y.brand_id, y.fam, y.group_id
FROM tier_y y
WHERE NOT EXISTS (SELECT 1 FROM service_families f WHERE f.brand_id = y.brand_id AND upper(btrim(f.name)) = upper(y.fam))
ORDER BY y.brand_id, upper(y.fam), y.id;

UPDATE products p
   SET family_id = f.id, variant_label = y.tier || COALESCE(' · ' || y.len, '')
  FROM tier_y y JOIN service_families f ON f.brand_id = y.brand_id AND upper(btrim(f.name)) = upper(y.fam)
 WHERE p.id = y.id;

-- Plain (untiered) services with the same name as a family join it (label
-- empty = "standard" in the popup); e.g. plain SVEČANA FRIZURA next to the
-- tiered ones.
UPDATE products p SET family_id = f.id
  FROM service_families f
 WHERE f.brand_id = p.brand_id AND p.family_id IS NULL AND p.is_service AND p.deleted_at IS NULL
   AND upper(btrim(p.name, ' ' || chr(160))) = upper(btrim(f.name));

-- Old per-tier families are now empty.
DELETE FROM service_families f
 WHERE NOT EXISTS (SELECT 1 FROM products p WHERE p.family_id = f.id)
   AND f.name ~* '^\s*(klasi[čc]n|modern)';
DROP TABLE tier_y;
