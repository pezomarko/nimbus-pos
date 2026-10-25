#!/bin/bash
# Deploy the Docker-built release binaries + static/ to a server.
#   deploy/deploy.sh test   → root@167.233.80.170:/opt/nimbus-pos  (systemd nimbus-pos)
#   deploy/deploy.sh prod   → debian@silkycolorshop.click:nimbus-pos (sudo systemctl restart nimbus-pos)
# Build first: see README → Deployment → Build for Debian servers.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  test) HOST=root@167.233.80.170; DIR=/opt/nimbus-pos; RESTART='chown nimbus:nimbus /opt/nimbus-pos/nimbus-pos /opt/nimbus-pos/migrate_legacy; chown -R nimbus:nimbus /opt/nimbus-pos/static; test -d /opt/nimbus-pos/printer-cert && chown -R nimbus:nimbus /opt/nimbus-pos/printer-cert; systemctl restart nimbus-pos';;
  prod) HOST=debian@silkycolorshop.click; DIR=nimbus-pos; RESTART='sudo systemctl restart nimbus-pos';;
  *) echo "usage: $0 test|prod"; exit 1;;
esac
test -x target-deploy/release/nimbus-pos || { echo "no release build in target-deploy/"; exit 1; }
rsync -az target-deploy/release/nimbus-pos target-deploy/release/migrate_legacy "$HOST:$DIR/"
rsync -az --delete static "$HOST:$DIR/"
# Printer certificates are issued by the server itself (src/printer_cert.rs) from
# the CA in $DIR/printer-cert/ (ca.key + ca.pem + password.txt, copied once by hand).
ssh -o BatchMode=yes "$HOST" "$RESTART; sleep 4; systemctl is-active nimbus-pos"
echo "deployed to $1"
