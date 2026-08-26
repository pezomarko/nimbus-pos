# FINA demo fiscal certificate (TEST only)

`fina-demo.p12` — FINA **demo** certificate for fiscalization against the CIS
TEST service (`cistest.apis-it.hr:8449`). Never valid for production.

- Subject: `NIMBUS DEVELOPMENT HR69870660591`, CN=FISKAL 1
- Issuer: Fina Demo CA 2020
- Valid until: 2030-06-10
- Password: `Kupify1` (also in `password.txt`; demo credential, safe to commit)
- Re-encrypted to modern PKCS12 (AES) — FINA ships legacy RC2/3DES encoding
  that OpenSSL 3 (and therefore the cert upload) refuses to open.

Setup for a test box:

1. Admin → Tvrtke → upload `fina-demo.p12` with the password as the company
   certificate, and set the company's fiscal environment to **test**.
2. Start the server with `FISCAL_CA_PEM=data/fiscal-demo/fina-demo-ca.pem`
   so the CIS TEST TLS chain is trusted (`fina-demo-ca.pem` is extracted from
   the .p12).

Note: CIS validates that the OIB in the request matches the certificate
(`69870660591`), so full JIR assignment only works for a company with that
OIB; other companies still get a ZKI + QR and the request error is recorded
in `invoices.fiscal_error`.
