/* Nimbus POS service worker.
 * Static assets: cache-first (immutable, versioned by CACHE name).
 * Product images: cache-first (URLs carry a ?v= cache-buster, safe to keep).
 * Navigations/HTMX: network-first with offline fallback page.
 * POST (sales, fiscalization) is never intercepted — the server is the
 * source of truth; offline queueing of fiscal receipts is illegal anyway
 * without a working clock+ZKI, so we surface offline state instead.
 */
// Bump CACHE and the ?v= on the four assets here AND in templates/base.html together.
const CACHE = 'nimbus-v69';
const IMG_CACHE = 'nimbus-img-v1';
const STATIC_ASSETS = [
  '/static/css/app.css?v=68',
  '/static/js/htmx.min.js?v=68',
  '/static/js/app.js?v=68',
  '/static/js/print.js?v=68',
  '/static/icons/icon-192.png',
  '/static/icons/icon-512.png',
  '/offline'
];

self.addEventListener('install', (e) => {
  // cache: 'reload' — /static/ carries no Cache-Control, so a plain addAll could
  // re-install a heuristically cached app.js/print.js into the new cache.
  e.waitUntil(caches.open(CACHE).then((c) => c.addAll(STATIC_ASSETS.map((u) => new Request(u, { cache: 'reload' })))).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (e) => {
  e.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE && k !== IMG_CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim())
  );
});

self.addEventListener('fetch', (e) => {
  const req = e.request;
  if (req.method !== 'GET') return;

  const url = new URL(req.url);
  // Cross-origin (the Epson ePOS printer on the salon LAN, CDNs): never
  // intercept — the offline fallback below would turn a failed printer
  // probe into a fake success (print.js nimbusEposProbe).
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith('/static/')) {
    e.respondWith(
      caches.match(req).then((hit) => hit || fetch(req).then((res) => {
        const copy = res.clone();
        caches.open(CACHE).then((c) => c.put(req, copy));
        return res;
      }))
    );
    return;
  }

  // Product pictures: versioned URLs, so cache-first is always correct.
  if (/^\/products\/\d+\/image$/.test(url.pathname)) {
    e.respondWith(
      caches.match(req).then((hit) => hit || fetch(req).then((res) => {
        if (res.ok) {
          const copy = res.clone();
          caches.open(IMG_CACHE).then((c) => c.put(req, copy));
        }
        return res;
      }))
    );
    return;
  }

  e.respondWith(
    fetch(req).catch(() =>
      caches.match(req).then((hit) => hit || caches.match('/offline'))
    )
  );
});
