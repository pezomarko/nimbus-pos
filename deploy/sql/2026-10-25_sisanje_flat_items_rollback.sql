-- Rollback of 2026-10-25_sisanje_flat_items.sql: soft-delete the four flat items (receipts keep their lines).
UPDATE products SET active = false, deleted_at = now()
WHERE deleted_at IS NULL AND name IN ('ŽENSKO ŠIŠANJE - na suho','ŽENSKO ŠIŠANJE - bez frizure','ŠIŠANJE I FEN FRIZURA - sve duljine','FEN FRIZURA - sve duljine');
