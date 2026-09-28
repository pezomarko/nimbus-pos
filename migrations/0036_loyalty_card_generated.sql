-- Cards that were auto-generated for online (e-mail) registrations in the
-- legacy system are not printed pool cards but are real, registered cards:
-- mark them 'generated'. Everything the registry gained from the 0024 import
-- of customers.loyalty_card_uid was such a card. From now on a voucher may be
-- loaded only onto a 'pool' card (registered or not) or a 'generated' card;
-- a UID typed into the customer editor ('customer') or 'manual' is refused.
ALTER TABLE loyalty_cards DROP CONSTRAINT IF EXISTS loyalty_cards_source_check;
ALTER TABLE loyalty_cards ADD CONSTRAINT loyalty_cards_source_check
    CHECK (source IN ('pool', 'generated', 'customer', 'manual'));
UPDATE loyalty_cards SET source = 'generated' WHERE source = 'customer';
