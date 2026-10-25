-- Server-issued printer certificates (23.10.2026). The Epson ePOS printers
-- are reached by the salon browser over https://<printer-ip>; the
-- certificate on the printer must list that exact IP (subjectAltName) or
-- Chrome falls back to a 7-day "proceed anyway" exception. Until now the
-- bundle was hand-made on Pezo's PC with a fixed IP list, so a printer that
-- changed address silently fell out of it (Sheraton .106→.109, Galleria
-- .1.64→.100.7, Prečko .0.55→.0.108). From now on the server owns the CA and
-- issues a new version whenever the set of ePOS printer addresses changes;
-- each version's IP list is recorded here so the Pisač page can say which
-- printer still carries an outdated certificate.
CREATE TABLE printer_certs (
    version   int PRIMARY KEY,
    ips       text[] NOT NULL,          -- subjectAltName entries (sorted)
    issued_at timestamptz NOT NULL DEFAULT now(),
    not_after timestamptz
);

-- On-site checklist state per register (ePOS mode): which pfx version was
-- imported on the printer and whether our CA is installed on the tablet.
-- Marked by whoever did it on the Pisač page; the diagnosis combines it
-- with the browser print log.
ALTER TABLE registers
    ADD COLUMN printer_cert_version int REFERENCES printer_certs(version),
    ADD COLUMN printer_cert_at      timestamptz,
    ADD COLUMN printer_cert_by      text,
    ADD COLUMN tablet_ca_at         timestamptz,
    ADD COLUMN tablet_ca_by         text;

-- The two hand-made bundles that printers may still carry, so they can be
-- referred to by version: v1 = 21.9.2026, v2 = 6.10.2026.
INSERT INTO printer_certs (version, ips, issued_at, not_after) VALUES
  (1, ARRAY['192.168.0.55','192.168.1.106','192.168.1.64','192.168.31.24'], '2026-09-21 07:32+00', '2036-09-18 07:32+00'),
  (2, ARRAY['192.168.0.55','192.168.1.104','192.168.1.106','192.168.1.109','192.168.1.112','192.168.1.64','192.168.31.24'], '2026-10-06 10:35+00', '2036-10-03 10:35+00');
