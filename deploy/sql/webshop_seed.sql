-- Web shop seed (11.9.2026): which retail products the shop offers, the
-- one-line benefit shown under the name, the display order inside "Njega",
-- and the online voucher issuer. Idempotent — safe to re-run per environment.
-- Apply: psql "$DATABASE_URL" -f deploy/sql/webshop_seed.sql

-- Online (web shop) vouchers are issued by STUDIO MARCELA d.o.o.
UPDATE brands b SET voucher_online_issuer_company_id = c.id
  FROM companies c WHERE b.id = 1 AND c.brand_id = 1 AND c.oib = '47523637355' AND b.voucher_online_issuer_company_id IS NULL;

-- Offer every active retail product of the Njega / Styling groups that has a photo.
UPDATE products p SET shop_visible = true
  FROM product_groups g
 WHERE p.group_id = g.id AND p.brand_id = 1 AND g.name IN ('Njega', 'Styling')
   AND NOT p.is_service AND p.active AND p.deleted_at IS NULL AND p.purpose IN ('retail', 'both')
   AND EXISTS (SELECT 1 FROM product_images pi WHERE pi.product_id = p.id)
   AND p.name NOT IN ('Zaštitno ulje 150ml');   -- Protective Oil = salon-only (skin protection before colouring)
-- Salon-only rows must never be offered online, even if they got a photo.
UPDATE products SET shop_visible = false WHERE brand_id = 1 AND name IN ('Zaštitno ulje 150ml') AND shop_visible;

-- Benefit line + order by Silky line (hair loss → volume → oily scalp → hydration → repair → blonde → serums/oils).
WITH m(pat, blurb, sk) AS (VALUES
  ('%trivix%',            'Protiv ispadanja kose',               10),
  ('%x-trim%',            'Za volumen i tanku kosu',             20),
  ('%sebo therapy%',      'Za masno vlasište',                   30),
  ('%hydro herb%',        'Dubinska hidratacija',                40),
  ('%intensive mask%',    'Intenzivna obnova',                   50),
  ('%restitutive%',       'Obnova oštećene kose',                51),
  ('%restructing%',       'Losion za obnovu — bez ispiranja',    52),
  ('%hydro herb shampoo%','Šampon za svakodnevno pranje',        41),
  ('%trilogy%',           'Dvofazni sprej za obojenu kosu',      54),
  ('%anti yellow%',       'Neutralizacija žutila — plava kosa',  60),
  ('%anti orange%',       'Neutralizacija narančastih tonova',   61),
  ('%color care%',        'Za obojenu kosu',                     62),
  ('%obojenu kosu%',      'Za obojenu kosu',                     63),
  ('%actival%',           'Aktivacija vlasišta',                 70),
  ('%nutrix%',            'Hranjivi fluid za vrhove',            71),
  ('%crystal serum%',     'Sjaj bez opterećenja',                72),
  ('%argan oil%',         'Arganovo ulje za sjaj i mekoću',      73),
  ('%conditioning bath%', 'Šampon bez sulfata za oštećenu kosu', 49),
  ('%sprej i maska%',     'Paket: maska + sprej za obojenu kosu', 64),
  ('%hi gloss wax%',      'Vosak za visoki sjaj',                10),
  ('%matt paste%',        'Mat pasta za teksturu',               20),
  ('%silky web%',         'Vlaknasta pasta za definiciju',       30),
  ('%lak za kosu%',       'Lak za kosu — jako učvršćivanje',     40)
)
UPDATE products p SET shop_blurb = m.blurb, sort_key = m.sk
  FROM m WHERE p.brand_id = 1 AND NOT p.is_service AND lower(p.name) LIKE m.pat AND p.shop_blurb = '';

-- 12.9.2026: corrected wording for rows the first seed had already filled (Conditioning
-- Bath is the sulfate-free Treat Shampoo, Trilogy Treatment is the Very Color Bi-Phase spray).
UPDATE products SET shop_blurb = 'Šampon bez sulfata za oštećenu kosu', sort_key = 49 WHERE brand_id = 1 AND lower(name) LIKE '%conditioning bath%';
UPDATE products SET shop_blurb = 'Dvofazni sprej za obojenu kosu', sort_key = 54 WHERE brand_id = 1 AND lower(name) LIKE '%trilogy%';
UPDATE products SET shop_blurb = 'Losion za obnovu — bez ispiranja', sort_key = 52 WHERE brand_id = 1 AND lower(name) LIKE '%restructing%';
UPDATE products SET shop_blurb = 'Paket: maska + sprej za obojenu kosu', sort_key = 64 WHERE brand_id = 1 AND lower(name) LIKE '%sprej i maska%';
UPDATE products SET shop_blurb = 'Šampon za svakodnevno pranje', sort_key = 41 WHERE brand_id = 1 AND lower(name) LIKE '%hydro herb shampoo%';
