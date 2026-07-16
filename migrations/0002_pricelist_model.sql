-- Pricelists become the primary pricing model.
--   * Every office's explicit per-product prices (office_products.price,
--     merged over any already-assigned pricelist) move into a pricelist.
--   * Offices with identical effective price sets share ONE pricelist.
--   * office_products.price is dropped: it is assortment/stock only now.
--   * Price resolution everywhere: office pricelist -> product base price.

DO $$
DECLARE
    grp RECORD;
    new_list bigint;
    list_name text;
BEGIN
    -- Effective price set per office that has any explicit prices:
    -- office override wins over the currently assigned list's item.
    CREATE TEMP TABLE eff ON COMMIT DROP AS
    WITH ov AS (
        SELECT office_id, product_id, price
        FROM office_products WHERE price IS NOT NULL
    ),
    li AS (
        SELECT o.id AS office_id, pli.product_id, pli.price
        FROM offices o
        JOIN price_list_items pli ON pli.price_list_id = o.price_list_id
    )
    SELECT COALESCE(ov.office_id, li.office_id)   AS office_id,
           o.company_id,
           COALESCE(ov.product_id, li.product_id) AS product_id,
           COALESCE(ov.price, li.price)           AS price
    FROM ov
    FULL JOIN li ON li.office_id = ov.office_id AND li.product_id = ov.product_id
    JOIN offices o ON o.id = COALESCE(ov.office_id, li.office_id)
    WHERE COALESCE(ov.office_id, li.office_id) IN
          (SELECT DISTINCT office_id FROM office_products WHERE price IS NOT NULL);

    -- One pricelist per distinct (company, price-set signature);
    -- offices with identical sets share the same list.
    FOR grp IN
        WITH per_office AS (
            SELECT office_id, company_id,
                   md5(string_agg(product_id || ':' || price, ',' ORDER BY product_id)) AS sig
            FROM eff GROUP BY office_id, company_id
        )
        SELECT company_id, sig, array_agg(office_id ORDER BY office_id) AS office_ids
        FROM per_office GROUP BY company_id, sig
    LOOP
        SELECT string_agg(o.name, ' + ' ORDER BY o.id) INTO list_name
        FROM offices o WHERE o.id = ANY (grp.office_ids);

        INSERT INTO price_lists (company_id, name)
        VALUES (grp.company_id, 'Cjenik ' || COALESCE(list_name, 'poslovnice'))
        RETURNING id INTO new_list;

        INSERT INTO price_list_items (price_list_id, product_id, price)
        SELECT DISTINCT ON (product_id) new_list, product_id, price
        FROM eff WHERE office_id = grp.office_ids[1]
        ORDER BY product_id;

        UPDATE offices SET price_list_id = new_list WHERE id = ANY (grp.office_ids);
    END LOOP;

    -- Remove pricelists that ended up unused (superseded by the merge).
    DELETE FROM price_list_items
    WHERE price_list_id IN (SELECT id FROM price_lists
                            WHERE id NOT IN (SELECT price_list_id FROM offices WHERE price_list_id IS NOT NULL));
    DELETE FROM price_lists
    WHERE id NOT IN (SELECT price_list_id FROM offices WHERE price_list_id IS NOT NULL);
END $$;

ALTER TABLE office_products DROP COLUMN price;

-- A pricelist is active while assigned; validity windows would silently
-- flip offices to base prices on expiry — removed as a foot-gun.
ALTER TABLE price_lists DROP COLUMN valid_from;
ALTER TABLE price_lists DROP COLUMN valid_to;
