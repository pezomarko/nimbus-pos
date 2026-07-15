/* Nimbus POS service worker.
 * Static assets: cache-first (immutable, versioned by CACHE name).
 * Navigations/HTMX: network-first with offline fallback page.
 * POST (sales, fiscalization) is never intercepted — the server is the
 * source of truth; offline queueing of fiscal receipts is illegal anyway
 * without a working clock+ZKI, so we surface offline state instead.
 */
const CACHE = 'nimbus-v1';
const STATIC_ASSETS = [
  '/static/css/app.css',
  '/static/js/htmx.min.js',
  '/static/js/app.js',
  '/static/icons/icon-192.png',
  '/static/icons/icon-512.png',
  '/offline'
];

self.addEventListener('install', (e) => {
  e.waitUntil(caches.open(CACHE).then((c) => c.addAll(STATIC_ASSETS)).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (e) => {
  e.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim())
  );
});

self.addEventListener('fetch', (e) => {
  const req = e.request;
  if (req.method !== 'GET') return;

  const url = new URL(req.url);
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

  e.respondWith(
    fetch(req).catch(() =>
      caches.match(req).then((hit) => hit || caches.match('/offline'))
    )
  );
});
