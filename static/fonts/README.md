# DocSans

Glyph subset of **Liberation Sans** (© Red Hat / Ascender, SIL Open Font
License 1.1), renamed because the OFL reserves the "Liberation" name for
unmodified builds. Regenerate with fontTools from the upstream TTFs:

```
pyftsubset LiberationSans-<Style>.ttf \
  --unicodes=0020-007E,00A0-00FF,0100-017F,2013-2014,2018-201E,2022,2026,20AC,2212 \
  --no-hinting --legacy-kern
```

(then rename "Liberation" → "Doc" in the name table). Coverage: Basic Latin,
Latin-1, Latin Extended-A (Croatian diacritics), €, dashes, quotes, − (U+2212,
used for discounts). genpdf embeds all four styles into every generated PDF —
keep the subset tight.

License: https://openfontlicense.org — the OFL 1.1 permits subsetting and
redistribution under a changed name.

# BrandSerif / BrandSans (gift voucher PDF, 28.9.2026)

Glyph subsets of **Cormorant Garamond** (Regular = 400, Bold = 600, Italic = 400 Italic,
BoldItalic = 500 Italic) and **Montserrat** (Regular = 400, Bold = 600, Italic = 400
Italic, BoldItalic = 400 Italic again — Montserrat's bold italic is not shipped), both
SIL OFL 1.1, renamed per the license. Same unicode range as DocSans plus U+00B7 (·).
Source TTFs: Google Fonts (kept in `~/.fonts/studio-marcela-kreativa/` on Pezo's PC).
Regenerate with fontTools:

```
pyftsubset CormorantGaramond-400.ttf \
  --unicodes=0020-007E,00A0-00FF,0100-017F,2013-2014,2018-201E,2022,2026,20AC,2212,00B7 \
  --no-hinting --legacy-kern --output-file=BrandSerif-Regular.ttf
```

then set name IDs 1/2/4/6/16/17 to the Brand family/style. Used only by
`pdf::render_gift_card` (the poklon bon card); every other PDF stays on DocSans.
