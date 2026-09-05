-- Kasa groups = Nimbus Booking service categories, same names, order and
-- colours as booking's overview.html (CATEGORY_COLOR_INDEX / .appointment-block-N):
--   Šišanje i oblikovanje kose (blue)  Bojanje i kemijski procesi (violet)
--   Njega kose i tretmani (teal)       Ekstenzije, trepavice, obrve (indigo — no booking category)
--   Svečane prigode (pink)             Make up (orange)      Ostale usluge (slate)
-- Colour tokens themselves are re-pointed to booking's pastel hexes in app.css.

-- Šišanje + Feniranje i styling → Šišanje i oblikovanje kose
UPDATE product_groups SET name = 'Šišanje i oblikovanje kose', color = 'blue', sort_key = 10 WHERE name = 'Šišanje';
UPDATE products p SET group_id = k.id
  FROM product_groups src JOIN product_groups k ON k.brand_id = src.brand_id AND k.name = 'Šišanje i oblikovanje kose'
 WHERE src.name = 'Feniranje i styling' AND p.group_id = src.id;
UPDATE service_families f SET group_id = k.id
  FROM product_groups src JOIN product_groups k ON k.brand_id = src.brand_id AND k.name = 'Šišanje i oblikovanje kose'
 WHERE src.name = 'Feniranje i styling' AND f.group_id = src.id;
DELETE FROM product_groups WHERE name = 'Feniranje i styling';

UPDATE product_groups SET name = 'Bojanje i kemijski procesi', color = 'violet', sort_key = 20 WHERE name = 'Kemijski procesi';
UPDATE product_groups SET name = 'Njega kose i tretmani', color = 'teal', sort_key = 30 WHERE name = 'Tretmani i njega';
UPDATE product_groups SET color = 'indigo', sort_key = 40 WHERE name = 'Ekstenzije, trepavice, obrve';
UPDATE product_groups SET color = 'pink', sort_key = 50 WHERE name = 'Svečane prigode';
UPDATE product_groups SET color = 'slate', sort_key = 70 WHERE name = 'Ostale usluge';

-- Make up is its own booking category.
INSERT INTO product_groups (brand_id, name, sort_key, color, kind)
SELECT brand_id, 'Make up', 60, 'orange', 'service' FROM product_groups WHERE name = 'Svečane prigode'
ON CONFLICT (brand_id, name) DO NOTHING;
UPDATE products p SET group_id = m.id
  FROM product_groups m
 WHERE m.brand_id = p.brand_id AND m.name = 'Make up' AND p.is_service AND p.deleted_at IS NULL
   AND translate(lower(p.name), 'šđčćž', 'sdccz') ~ '(make ?up|sminka)';
UPDATE service_families f SET group_id = m.id
  FROM product_groups m
 WHERE m.brand_id = f.brand_id AND m.name = 'Make up'
   AND translate(lower(f.name), 'šđčćž', 'sdccz') ~ '(make ?up|sminka)';
