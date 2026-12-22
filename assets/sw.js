// Service Worker for We Hodl BTC PWA
// Strategy: cache static assets (app shell), network-first for API/pages

// BUMP THIS on every deploy that ships client asset changes (JS/CSS/WASM). Changing
// sw.js bytes is the ONLY thing that makes the browser see the worker as updated ->
// fires the "Update available" banner (app.rs) -> Refresh reloads into fresh assets,
// and activate() purges the old cache. Without a bump, a deploy that changes /js but
// not sw.js is invisible to the update flow (files are network-first so they still
// refresh on a manual reload, but returning users get no prompt).
var CACHE_NAME = 'wehodlbtc-v32';
// Small assets to pre-cache on install (large files like WASM cache on first use)
// Only precache truly static assets. JS files that change on deploy
// (stats.js, lightbox.js) are cached on first use instead.
var PRECACHE_ASSETS = [
    '/pkg/we_hodl_btc.css',
    '/js/wasm-fallback.js',
    '/favicon.svg',
    '/favicon-96x96.png'
];

// Install: pre-cache static assets
self.addEventListener('install', function(event) {
    event.waitUntil(
        caches.open(CACHE_NAME).then(function(cache) {
            return cache.addAll(PRECACHE_ASSETS).catch(function() {
                // Non-fatal: some assets may not exist yet during dev
                console.warn('SW: some assets failed to pre-cache');
            });
        })
    );
    // Don't skipWaiting() here — let the page detect the update
    // and show a banner. The page sends a 'SKIP_WAITING' message
    // when the user clicks "Update".
});

// Listen for skip-waiting message from the page
self.addEventListener('message', function(event) {
    if (event.data === 'SKIP_WAITING') {
        self.skipWaiting();
    }
});

// Activate: clean up old caches and claim clients inside waitUntil
self.addEventListener('activate', function(event) {
    event.waitUntil(
        caches.keys().then(function(names) {
            return Promise.all(
                names.filter(function(n) { return n !== CACHE_NAME; })
                     .map(function(n) { return caches.delete(n); })
            );
        }).then(function() {
            return self.clients.claim();
        })
    );
});

// Fetch: cache-first for static assets, network-first for everything else
self.addEventListener('fetch', function(event) {
    var url = new URL(event.request.url);

    // Skip non-GET requests
    if (event.request.method !== 'GET') return;

    // Only handle same-origin requests (skip extensions, analytics, CDNs)
    if (url.origin !== self.location.origin) return;

    // Skip API calls and machine-readable discovery files (always fetch fresh)
    if (
        url.pathname.startsWith('/api/') ||
        url.pathname.endsWith('.txt') ||
        url.pathname.endsWith('.xml')
    ) return;

    // WASM/JS/CSS in /pkg/ and unhashed app scripts in /js/ (excluding immutable
    // /js/vendor/): strict network-first with NO 4s timeout fallback to cache, so
    // a slow mobile link never serves mixed old+new ESM modules across deploys (F7).
    var isAppScript = url.pathname.startsWith('/js/') && !url.pathname.startsWith('/js/vendor/');
    if (url.pathname.startsWith('/pkg/') || isAppScript) {
        event.respondWith(
            fetch(event.request).then(function(response) {
                if (response.ok) {
                    var clone = response.clone();
                    caches.open(CACHE_NAME).then(function(cache) {
                        cache.put(event.request, clone);
                    });
                }
                return response;
            }).catch(function() {
                return caches.match(event.request);
            })
        );
        return;
    }

    // Other static assets: cache-first (images, fonts, vendored immutable libs)
    if (PRECACHE_ASSETS.indexOf(url.pathname) !== -1 || url.pathname.startsWith('/js/vendor/')) {
        event.respondWith(
            caches.match(event.request).then(function(cached) {
                return cached || fetch(event.request).then(function(response) {
                    if (response.ok) {
                        var clone = response.clone();
                        caches.open(CACHE_NAME).then(function(cache) {
                            cache.put(event.request, clone);
                        });
                    }
                    return response;
                });
            })
        );
        return;
    }

    // Everything else (HTML pages): network-first with 4s timeout fallback to cache.
    // Cache under the canonical pathname (no query string) so arbitrary ?range= /
    // ?from=&to= / ?tx= variants never bloat Cache Storage with duplicate shells.
    var cacheKey = url.search ? new Request(url.origin + url.pathname) : event.request;
    var networkWithTimeout = new Promise(function(resolve, reject) {
        var timer = setTimeout(function() { reject(new Error('timeout')); }, 4000);
        fetch(event.request).then(function(response) {
            clearTimeout(timer);
            // Cache successful responses for offline use
            if (response.ok) {
                var clone = response.clone();
                caches.open(CACHE_NAME).then(function(cache) {
                    cache.put(cacheKey, clone);
                });
            }
            // Always pass through server responses (including 404s with styled pages)
            resolve(response);
        }).catch(function(err) {
            clearTimeout(timer);
            reject(err);
        });
    });
    event.respondWith(
        networkWithTimeout.catch(function() {
            // ignoreSearch: any cached variant of this path (e.g. /observatory)
            // serves as the offline fallback for query-string variants
            // (?range=10y, ?from=...&to=...), so users see the styled shell
            // and disconnected indicator instead of bare "Offline" text.
            return caches.match(event.request, { ignoreSearch: true }).then(function(cached) {
                return cached || new Response('Offline', { status: 503, headers: { 'Content-Type': 'text/plain' } });
            });
        })
    );
});
