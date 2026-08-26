-- The loyalty card as an entity. Cards are printed in batches (QR →
-- https://studiomarcela.hr/loyalty/<UID>) long before anyone registers them;
-- until now a card existed only as customers.loyalty_card_uid, i.e. after
-- registration. The registry holds every printed UID, so a voucher can be
-- loaded onto a card at the till whether or not it has an owner yet — the
-- person is resolved through the card, and follows registration.

CREATE TABLE loyalty_cards (
    uid        text PRIMARY KEY,                 -- as printed, upper-case
    brand_id   bigint NOT NULL REFERENCES brands(id),
    source     text NOT NULL DEFAULT 'pool' CHECK (source IN ('pool', 'customer', 'manual')),
    note       text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_loyalty_cards_brand ON loyalty_cards (brand_id);

-- Cards already registered on customers (legacy import) join the registry.
INSERT INTO loyalty_cards (uid, brand_id, source)
    SELECT DISTINCT upper(trim(loyalty_card_uid)), brand_id, 'customer'
    FROM customers WHERE loyalty_card_uid IS NOT NULL AND trim(loyalty_card_uid) <> ''
    ON CONFLICT DO NOTHING;

-- A voucher on a card: the card is the carrier, the holder (if registered) the person.
ALTER TABLE vouchers ADD COLUMN card_uid text REFERENCES loyalty_cards(uid);
CREATE INDEX idx_vouchers_card ON vouchers (card_uid) WHERE card_uid IS NOT NULL;
UPDATE vouchers v SET card_uid = upper(trim(c.loyalty_card_uid))
    FROM customers c WHERE c.id = v.holder_customer_id AND c.loyalty_card_uid IS NOT NULL AND trim(c.loyalty_card_uid) <> '';
