#!/bin/bash
# kasa.nimbus-development.hr → this POS (second hostname of pos2.silkycolorshop.click), 23.10.2026.
#
# Why: the booking app (nimbus-development.hr) frames the till in kasa.html. The POS session cookie is
# SameSite=Lax, so the frame only gets it when the POS is SAME-SITE with the booking app — hence a
# nimbus-development.hr hostname. DNS A record (Hetzner Cloud DNS zone nimbus-development.hr → 128.140.10.139)
# was created 23.10.2026. Run ON the POS box as debian with sudo (asks for the password):
#
#   scp deploy/kasa-hostname.sh debian@silkycolorshop.click:/tmp/ && ssh -t debian@silkycolorshop.click sudo bash /tmp/kasa-hostname.sh
#
# Idempotent. Rollback: remove the hostname from server_name in /etc/nginx/sites-available/nimbus-pos,
# `certbot delete --cert-name kasa.nimbus-development.hr`, nginx -t && systemctl reload nginx.
set -euo pipefail
HOST=kasa.nimbus-development.hr
CONF=/etc/nginx/sites-available/nimbus-pos
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }

if ! getent hosts "$HOST" | grep -q 128.140.10.139; then
    echo "DNS for $HOST does not point here yet:"; getent hosts "$HOST" || true; exit 1
fi

if ! grep -q "server_name pos2.silkycolorshop.click $HOST;" "$CONF"; then
    mkdir -p /etc/nginx/backups
    cp "$CONF" "/etc/nginx/backups/nimbus-pos.bak-kasa-$(date +%F)"
    # both server blocks (443 + the 80→443 redirect) carry the same server_name line
    sed -i "s/server_name pos2.silkycolorshop.click;/server_name pos2.silkycolorshop.click $HOST;/" "$CONF"
    # the certbot redirect block only matches $host = pos2…; add the new host
    if ! grep -q "if (\$host = $HOST)" "$CONF"; then
        sed -i "s|    if (\$host = pos2.silkycolorshop.click) {|    if (\$host = $HOST) {\n        return 301 https://\$host\$request_uri;\n    }\n    if (\$host = pos2.silkycolorshop.click) {|" "$CONF"
    fi
    nginx -t && systemctl reload nginx
fi

if ! openssl x509 -in /etc/letsencrypt/live/pos2.silkycolorshop.click/fullchain.pem -noout -text | grep -q "DNS:$HOST"; then
    # ONE certificate for both names (expand the pos2 cert). A separate cert for the new name
    # must NOT be installed with --nginx: the installer would swap the ssl_certificate lines of
    # the shared server block and pos2 would then be served with a kasa-only certificate.
    certbot --nginx --expand --cert-name pos2.silkycolorshop.click \
        -d pos2.silkycolorshop.click -d "$HOST" --non-interactive --agree-tos --no-redirect
fi
nginx -t && systemctl reload nginx
echo "== check"
curl -sS -o /dev/null -w "https://$HOST/login → %{http_code}\n" "https://$HOST/login"
echo "Done. Booking prod kasa.html frames https://$HOST/pos."
