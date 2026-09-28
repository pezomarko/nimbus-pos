-- Rollback čišćenja cjenika 28. 9. 2026.
BEGIN;
UPDATE products p SET active=b.active, web_visible=b.web_visible, name=b.name, sort_key=b.sort_key, family_id=b.family_id, variant_label=b.variant_label, group_id=b.group_id
  FROM _bak_cjenik_20260928_products b WHERE b.id=p.id;
INSERT INTO price_list_items SELECT * FROM _bak_cjenik_20260928_pli ON CONFLICT DO NOTHING;
UPDATE service_families SET name='FRIZURA SILKY RIXOS' WHERE name='FRIZURA SILKY';
UPDATE service_families SET name='FRIZURA ESLABONDEXX RIXOS' WHERE name='FRIZURA ESLABONDEXX';
UPDATE service_families SET name='FRIZURA ESLABONDEXX EXTRA RIXOS' WHERE name='FRIZURA ESLABONDEXX EXTRA';
COMMIT;
