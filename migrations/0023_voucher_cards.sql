-- Poklon bon on the loyalty card: a voucher can be linked to a person (the
-- card holder), several vouchers can live on one card, and one sale may draw
-- from several of them. The card UID (customers.loyalty_card_uid) becomes a
-- second way to reach the vouchers at the till.

ALTER TABLE vouchers ADD COLUMN holder_customer_id bigint REFERENCES customers(id);
CREATE INDEX idx_vouchers_holder ON vouchers (holder_customer_id) WHERE holder_customer_id IS NOT NULL;

-- Which vouchers paid which invoice (positive on the sale, negative on its storno).
CREATE TABLE invoice_vouchers (
    invoice_id bigint NOT NULL REFERENCES invoices(id) ON DELETE CASCADE,
    voucher_id bigint NOT NULL REFERENCES vouchers(id),
    amount     numeric(12,2) NOT NULL,
    PRIMARY KEY (invoice_id, voucher_id)
);
CREATE INDEX idx_invoice_vouchers_voucher ON invoice_vouchers (voucher_id);
INSERT INTO invoice_vouchers (invoice_id, voucher_id, amount)
    SELECT id, voucher_id, voucher_amount FROM invoices WHERE voucher_id IS NOT NULL AND voucher_amount <> 0;
ALTER TABLE invoices DROP COLUMN voucher_id;
