-- POS grid ordering: most-used first (lowest stock) by default, with a
-- per-office override to plain alphabetical.
ALTER TABLE offices ADD COLUMN pos_sort_alpha boolean NOT NULL DEFAULT false;

-- Services now flow through the normal stock logic with a huge starting
-- stock: every sale decrements it, so (99999999 - stock) = times sold and
-- "lowest stock first" doubles as most-sold-first ordering.
UPDATE office_products op SET stock = 99999999
FROM products p
WHERE p.id = op.product_id AND p.is_service;
