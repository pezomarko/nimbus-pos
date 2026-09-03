-- POS grouping: a flat alphabetical grid of 300 services does not work at
-- the till. Groups are brand-level, ordered, colour-coded, and drive the
-- chip row on the Kasa screen plus filters on Proizvodi/Cjenici.
CREATE TABLE product_groups (
    id        bigserial PRIMARY KEY,
    brand_id  bigint NOT NULL REFERENCES brands(id) ON DELETE CASCADE,
    name      text NOT NULL,
    sort_key  int NOT NULL DEFAULT 100,
    color     text NOT NULL DEFAULT 'slate',
    -- what the group mostly holds; only affects the default chip on the till
    kind      text NOT NULL DEFAULT 'service' CHECK (kind IN ('service', 'product')),
    UNIQUE (brand_id, name)
);
ALTER TABLE products ADD COLUMN group_id bigint REFERENCES product_groups(id) ON DELETE SET NULL;
CREATE INDEX idx_products_group ON products (group_id);

-- Seed: one standard set of groups per brand that has products, then a
-- best-effort assignment by name. Anything the rules miss stays ungrouped
-- ("Ostalo" chip) and is fixed by hand under Proizvodi.
DO $$
DECLARE
    b record;
    g_sis bigint; g_fen bigint; g_boj bigint; g_pra bigint; g_tre bigint; g_eks bigint; g_ost bigint;
    g_boje bigint; g_hid bigint; g_nje bigint; g_sty bigint; g_pro bigint;
BEGIN
    FOR b IN SELECT DISTINCT brand_id FROM products WHERE brand_id IS NOT NULL LOOP
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Šišanje', 10, 'blue', 'service') RETURNING id INTO g_sis;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Feniranje i styling', 20, 'violet', 'service') RETURNING id INTO g_fen;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Bojanje', 30, 'pink', 'service') RETURNING id INTO g_boj;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Pramenovi', 40, 'amber', 'service') RETURNING id INTO g_pra;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Tretmani i njega', 50, 'teal', 'service') RETURNING id INTO g_tre;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Ekstenzije, trepavice, obrve', 60, 'indigo', 'service') RETURNING id INTO g_eks;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Ostale usluge', 70, 'slate', 'service') RETURNING id INTO g_ost;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Boje', 80, 'red', 'product') RETURNING id INTO g_boje;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Hidrogeni i blajh', 90, 'orange', 'product') RETURNING id INTO g_hid;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Njega', 100, 'green', 'product') RETURNING id INTO g_nje;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Styling', 110, 'violet', 'product') RETURNING id INTO g_sty;
        INSERT INTO product_groups (brand_id, name, sort_key, color, kind) VALUES (b.brand_id, 'Ostali proizvodi', 120, 'slate', 'product') RETURNING id INTO g_pro;

        -- services: first matching rule wins (order matters); a "- ekstenzije"
        -- suffix is a hair-length price variant, not an extensions service
        UPDATE products SET group_id = CASE
            WHEN n ~ '(ugradnja ekstenzij|podizanje ekstenzij|skidanje ekstenzij|postavljanje ekstenzij|feniranje ekstenzij|ekstenzija|trepavic|obrv|nausnic|depilac|marcela hair|tape|keratin)' THEN g_eks
            WHEN n ~ '(pramen|balayage|balajaz|ombre|airtouch|highlight)' THEN g_pra
            WHEN n ~ '(bojanj|boja |boje|preljev|toniranj|skidanje boj|izrast|nanosenje|glos)' THEN g_boj
            WHEN n ~ '(sisanj|siske|siski|tanjenje|brijanj|brada|masinic|fade)' THEN g_sis
            WHEN n ~ '(tretman|ph-c5|eslabondexx|olaplex|botox|filler|maska|ampul|njega|argan|masaz|pranje|piling|scalp|pakung|paket)' THEN g_tre
            WHEN n ~ '(fen |fen$|frizur|frizer|feniranj|susenj|pegl|figar|pletenic|svecan|vjencan|make up|makeup|sminka|kovrc|styling|uvijanj|punda|rascesl)' THEN g_fen
            ELSE g_ost END
        FROM (SELECT id AS pid, regexp_replace(translate(lower(name), 'šđčćžŠĐČĆŽ', 'sdcczsdccz'), '\s*-\s*ekstenzije\s*$', '') AS n
              FROM products WHERE brand_id = b.brand_id AND is_service) x
        WHERE products.id = x.pid;

        -- retail products
        UPDATE products SET group_id = CASE
            WHEN n ~ '(hidrogen|izbjeljiv|blajh|never yellow prasak|bleach|oxid|oksid|vol\.|initiator)' THEN g_hid
            WHEN n ~ '(shampoo|sampon|mask|conditioner|regenerator|balm|serum|oil|ulje|fluid|phial|ampul|treatment|tretman|cream|krema|lotion|remedy|care|reconstruct|repair|scalp|elixir|milk|butter|step|bath|clean|emulz)' THEN g_nje
            WHEN n ~ '(color|boja|toner|tint|pigment|dressing)' THEN g_boje
            WHEN n ~ '(lak|mousse|pjena|sprej|spray|gel|vosak|wax|web|glaze|volumiz|pasta|paste|puder|iron|thermo|sjaj|matt)' THEN g_sty
            ELSE g_pro END
        FROM (SELECT id AS pid, translate(lower(name), 'šđčćžŠĐČĆŽ', 'sdcczsdccz') AS n FROM products WHERE brand_id = b.brand_id AND NOT is_service) x
        WHERE products.id = x.pid;
    END LOOP;
END $$;
