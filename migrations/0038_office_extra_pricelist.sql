-- Layered pricelists (21.9.2026): an office may carry a second, "extra" list
-- on top of its base list. The offer is the union of both; where a product is
-- on both, the extra list wins (overlay). This lets every salon share ONE base
-- list ("Cjenik Studio Marcela" = the web prices) while Dubrovnik adds a small
-- extra list with the MODERNI tier and hotel specials — instead of each hotel
-- carrying a full copy of every Zagreb row.
ALTER TABLE offices ADD COLUMN extra_price_list_id bigint REFERENCES price_lists(id);

-- Effective offer per office. Every price lookup joins this instead of
-- price_list_items directly: `LEFT JOIN office_price_items pli ON
-- pli.office_id = o.id AND pli.product_id = p.id`, price = COALESCE(pli.price,
-- p.price), offered = o.price_list_id IS NULL OR pli.product_id IS NOT NULL.
CREATE VIEW office_price_items AS
SELECT o.id AS office_id, x.product_id, x.price
FROM offices o
JOIN LATERAL (
    SELECT DISTINCT ON (pli.product_id) pli.product_id, pli.price
    FROM price_list_items pli
    WHERE pli.price_list_id = o.price_list_id OR pli.price_list_id = o.extra_price_list_id
    ORDER BY pli.product_id, (pli.price_list_id = o.extra_price_list_id) DESC
) x ON true;
