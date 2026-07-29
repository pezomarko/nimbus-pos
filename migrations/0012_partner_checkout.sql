-- Platform partners (GoCierge model): the partner sells the service to the end
-- customer in its own name; the salon's supply goes to the partner. A partner
-- is a brand customer flagged here — POS offers a checkout path per partner
-- that mints a B2B invoice (no CIS receipt) and sends the eRačun immediately.
ALTER TABLE customers ADD COLUMN is_partner boolean NOT NULL DEFAULT false;

-- Partner's booking/order number for the sale; emitted as UBL BuyerReference
-- (BT-10) on the eRačun so the invoice ties back to the platform booking.
ALTER TABLE invoices ADD COLUMN buyer_ref text;
