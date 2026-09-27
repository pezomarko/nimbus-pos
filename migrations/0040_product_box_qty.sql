-- Supplier box size per article (pieces per carton on the Silky PO form:
-- 36 colour tubes, 60 developers, 24 bleaches, 12 care, 8 fast toners).
-- NULL = unknown. The inventura quick entry offers "+<box>" per article.
ALTER TABLE products ADD COLUMN IF NOT EXISTS box_qty integer;
