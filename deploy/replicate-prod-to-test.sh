#!/usr/bin/env bash
# Replace the TEST nimbus-pos database with a fresh copy of PROD, then re-apply the
# test-only bits (safety flags, web-shop seed, Valera test product).
#
#   deploy/replicate-prod-to-test.sh                 # live pg_dump of prod
#   PROD_DUMP=/path/on/prod.dump deploy/replicate-prod-to-test.sh   # restore an existing -Fc dump
#
# Prod is never written. The previous test DB is kept as a -Fc backup under
# /root/db-backups on the test box. Data flows prod -> test only.
set -euo pipefail
PROD="${POS_PROD_SSH:-debian@silkycolorshop.click}"
TEST="${POS_TEST_SSH:-root@167.233.80.170}"
TEST_URL="${POS_TEST_URL:-https://pos.test.nimbus-development.hr}"
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
STAMP=$(date +%Y%m%d_%H%M%S)
DUMP="$(mktemp -t nimbus-pos-prod-XXXXXX.dump)"
trap 'rm -f "$DUMP"' EXIT

echo "== 1/4 pg_dump prod =="
if [ -n "${PROD_DUMP:-}" ]; then
  echo "   using existing dump $PROD:$PROD_DUMP"
  ssh "$PROD" cat "$PROD_DUMP" > "$DUMP"
else
  ssh "$PROD" 'set -a; . /home/debian/nimbus-pos/.env; set +a; pg_dump -Fc --no-owner --no-privileges "$DATABASE_URL"' > "$DUMP"
fi
echo "   dump: $(du -h "$DUMP" | cut -f1)"

echo "== 2/4 upload to test =="
ssh "$TEST" 'rm -rf /tmp/pos-replica && mkdir -p /tmp/pos-replica /root/db-backups'
scp -q "$DUMP" "$TEST:/tmp/pos-replica/prod.dump"
scp -q "$DIR/sql/webshop_images.sql" "$DIR/sql/webshop_seed.sql" "$DIR/sql/webshop_assortment.sql" "$DIR/sql/webshop_test_valera.sql" "$TEST:/tmp/pos-replica/"

echo "== 3/4 restore on test =="
ssh "$TEST" STAMP="$STAMP" bash -s <<'REMOTE'
set -euo pipefail
set -a; . /opt/nimbus-pos/.env; set +a
echo "   backing up current test DB -> /root/db-backups/nimbus_pos-test-$STAMP.dump"
pg_dump -Fc --no-owner --no-privileges "$DATABASE_URL" > "/root/db-backups/nimbus_pos-test-$STAMP.dump"
ls -t /root/db-backups/nimbus_pos-test-*.dump | tail -n +6 | xargs -r rm -f   # keep last 5
systemctl stop nimbus-pos || true
sudo -u postgres psql -qtAc "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname='nimbus_pos' AND pid<>pg_backend_pid()" >/dev/null || true
sudo -u postgres dropdb --if-exists nimbus_pos
sudo -u postgres createdb -O nimbus nimbus_pos
echo "   restoring ..."
pg_restore -d "$DATABASE_URL" --no-owner --no-privileges -j 2 /tmp/pos-replica/prod.dump 2>&1 \
  | grep -vE "already exists|NOTICE|^$" | head -20 || true
echo "   test safety: fiscalisation disabled, FINA certs removed, e-invoice auto off"
psql -q "$DATABASE_URL" <<'SQL'
UPDATE companies SET fiscal_env = 'disabled', fiscal_cert_p12 = NULL, fiscal_cert_pass = NULL, fiscal_cert_not_after = NULL, einvoice_auto = false;
SQL
systemctl start nimbus-pos
for i in $(seq 1 30); do
  code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8084/ || true)
  [ "$code" = "200" ] || [ "$code" = "303" ] || [ "$code" = "302" ] && break
  sleep 2
done
echo "   nimbus-pos up (HTTP $code), migrations: $(psql -tAc 'select max(version) from _sqlx_migrations' "$DATABASE_URL")"
echo "   applying webshop_images.sql + webshop_seed.sql + webshop_assortment.sql + webshop_test_valera.sql"
psql -q -v ON_ERROR_STOP=1 "$DATABASE_URL" -f /tmp/pos-replica/webshop_images.sql
psql -q -v ON_ERROR_STOP=1 "$DATABASE_URL" -f /tmp/pos-replica/webshop_seed.sql
psql -q -v ON_ERROR_STOP=1 "$DATABASE_URL" -f /tmp/pos-replica/webshop_assortment.sql
psql -q -v ON_ERROR_STOP=1 "$DATABASE_URL" -f /tmp/pos-replica/webshop_test_valera.sql
psql -tA "$DATABASE_URL" -c "select 'shop products: '||count(*) from products where shop_visible and deleted_at is null" \
  -c "select 'online voucher issuer: '||coalesce(voucher_online_issuer_company_id::text,'NONE') from brands where id=1" \
  -c "select 'customers: '||count(*) from customers" -c "select 'invoices: '||count(*) from invoices"
rm -rf /tmp/pos-replica
REMOTE

echo "== 4/4 smoke =="
curl -s -o /dev/null -w "   $TEST_URL -> HTTP %{http_code}\n" "$TEST_URL/"
echo "done. Previous test DB: /root/db-backups/nimbus_pos-test-$STAMP.dump on $TEST"
