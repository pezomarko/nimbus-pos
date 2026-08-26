---
name: verify
description: Build, run and drive nimbus-pos locally to verify changes end-to-end
---

# Verifying nimbus-pos

## Launch
1. `sudo systemctl start postgresql` (service is normally inactive).
2. `cargo run --bin nimbus-pos` → listens on http://127.0.0.1:8080. If port 8080
   is busy an older instance is running: `pkill -f nimbus-pos` first.
3. Dev DB: `postgres://pezo@localhost/nimbus_pos` (migrated legacy data, real-ish).
   Migrations run automatically at startup.

## Getting a session
Dev users have unknown passwords (argon2). Create a throwaway user with a known
hash — the crate has no lib target, so use a throwaway example that borrows the
`argon2` dependency:

```bash
mkdir -p examples && cat > examples/genhash.rs <<'EOF'
use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
use argon2::Argon2;
fn main() {
    let salt = SaltString::generate(&mut OsRng);
    println!("{}", Argon2::default().hash_password(b"test1234", &salt).unwrap());
}
EOF
cargo run --quiet --example genhash   # then rm examples/genhash.rs; rmdir examples
```

Insert a user (`role` owner for full access, brand_id 1 has offices/registers),
then log in with curl and a cookie jar:

```bash
curl -s -c cookies.txt -d "username=verify-test&password=test1234" http://127.0.0.1:8080/login
# expect 303 → /pos
```

## Driving
- POS cart is stateless: POST `/pos/cart` with `cart` (JSON round-trip), `op`
  (add/inc/dec/remove/clear/add_custom/recalc) and op-specific fields; response
  is the cart partial — grep `name="cart" value=` and `class="sum"`.
- Checkout: POST `/pos/checkout` with `cart` + `payment=cash|card|transfer`.
- Fiscalization fires only when the company has a cert AND fiscal_env is not
  'disabled'. In the dev DB companies 1 (Studio Marcela) and 4 (Nimbus) carry
  the demo cert and company 4 is on 'test' — checkout as a brand-4 user DOES
  hit cistest. Use a 'disabled' company for CIS-free checkout tests.

## Cleanup
Delete test invoices (`invoice_items` cascade), `office_products` row before
`products` row (no cascade), and the throwaway users. `invoice_counters` staying
incremented is fine in dev.
