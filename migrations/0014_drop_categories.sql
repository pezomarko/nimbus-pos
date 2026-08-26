-- Categories were never used operationally (no filtering, no reporting) and
-- only added a column of noise to the products table — removed entirely.
ALTER TABLE products DROP COLUMN IF EXISTS category_id;
DROP TABLE IF EXISTS categories;
