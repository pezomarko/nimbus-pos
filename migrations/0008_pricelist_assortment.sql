-- Pricelist = assortment + prices: a product must be ON the list to be offered
-- in offices using that list (offices without a list still offer everything at
-- base prices). An item's price becomes optional — NULL follows the product's
-- base price, so removing an item is now a deliberate "not offered" action
-- instead of the old "cleared price falls back to base".

ALTER TABLE price_list_items ALTER COLUMN price DROP NOT NULL;

-- Preserve today's behavior: every brand product joins every brand pricelist,
-- following base price, so nothing disappears from POS when this deploys.
INSERT INTO price_list_items (price_list_id, product_id, price)
SELECT pl.id, p.id, NULL
FROM price_lists pl
JOIN products p ON p.brand_id = pl.brand_id
ON CONFLICT (price_list_id, product_id) DO NOTHING;
