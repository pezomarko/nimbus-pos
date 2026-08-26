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
