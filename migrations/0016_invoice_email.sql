-- Slanje računa e-mailom (A4 PDF u privitku): zadnji uspješni primatelj i
-- vrijeme, plus zadnja greška SMTP releja (npr. pun sandučić).
ALTER TABLE invoices
    ADD COLUMN email_to      text,
    ADD COLUMN email_sent_at timestamptz,
    ADD COLUMN email_error   text;
