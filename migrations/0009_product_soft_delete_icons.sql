-- Product lifecycle: active -> inactive (still visible, stock drains) ->
-- soft-deleted once stock hits zero. Deleted products keep their id so old
-- invoices, stock movements and pricelist items stay intact; they are hidden
-- from every list except the "izbrisani" filter and can be restored.
ALTER TABLE products ADD COLUMN deleted_at timestamptz;

-- Curated colored icon (slug into static/icons/*.svg) shown on POS tiles
-- when the product has no photo.
ALTER TABLE products ADD COLUMN icon text NOT NULL DEFAULT '';
