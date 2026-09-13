SELECT p.purpose, COALESCE(g.name,'-') AS grp, count(*) FROM products p LEFT JOIN product_groups g ON g.id=p.group_id WHERE p.brand_id=1 AND NOT p.is_service AND p.active AND p.deleted_at IS NULL GROUP BY 1,2 ORDER BY 1,3 DESC;
UPDATE product_groups SET sort_key = CASE name WHEN 'Njega' THEN 80 WHEN 'Styling' THEN 90 WHEN 'Ostali proizvodi' THEN 100 WHEN 'Boje' THEN 110 WHEN 'Hidrogeni i blajh' THEN 120 END
 WHERE brand_id=1 AND kind='product' AND name IN ('Njega','Styling','Ostali proizvodi','Boje','Hidrogeni i blajh');
SELECT id, name, sort_key FROM product_groups WHERE brand_id=1 AND kind='product' ORDER BY sort_key;
