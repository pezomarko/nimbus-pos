-- A card the holder reported lost/stolen (replaced from "Moj profil" on the
-- website) or a 'generated' online card superseded by a printed one. A retired
-- card can no longer be registered, linked, or carry a voucher; its vouchers
-- moved to the replacement card at retirement.
ALTER TABLE loyalty_cards ADD COLUMN retired_at timestamptz;
ALTER TABLE loyalty_cards ADD COLUMN retired_reason text NOT NULL DEFAULT '';
