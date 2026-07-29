# Import data (kept for the production port)

Reviewed data files consumed by the one-off import tools in `src/bin/`.
Both tools are re-runnable, dry-run by default (`--apply` writes), target
`DATABASE_URL` from `.env` (override with `--target`), and default to brand
"Studio Marcela" (`--brand` overrides).

## Product pictures — `product-image-map.csv`

Maps image files to products by SQL `ILIKE` pattern over product names
(portable across DB instances — no ids). One image may serve several
products; rows with an empty pattern document images we deliberately skip
(no matching product, alternate shots, uncertain matches to verify).

```
cargo run --release --bin import_product_images -- \
    --images /home/pezo/NetBeansProjects/studio-marcela-silky/silky-product-images/transparent \
    --images /opt/mgms/Products \
    --apply
```

Directories are searched in order — the fresh transparent set first, the old
`/opt/mgms/Products` share as fallback for products only pictured there.

## Silky color chart — `silky-color-chart.csv`

The authoritative shade list (111 shades), generated from the silky-colorist
app's `shades-catalog.json` + its swatch images. Columns include legacy
`aliases` spellings (0.11 ↔ 011, 11.00 ↔ 11.0, NO YELLOW ↔ Anti-Yellow) so
existing products keep their identity (barcodes, sales history).

```
cargo run --release --bin sync_color_chart -- \
    --swatches /home/pezo/silky-colorist/assets/swatches \
    --apply
```

Effect: every chart shade gets its swatch as the product picture; missing
shades are inserted (modal template of existing colors, incl. pricelist and
office assignment); `Silky Color … 100ml` products not in the chart are
deactivated; chart shades that were inactive are reactivated.

To regenerate the chart CSV after a color-chart update, re-run the generator
documented in the CSV header commit, or ask Claude — source of truth is
`silky-colorist/src/main/resources/shades-catalog.json`.
