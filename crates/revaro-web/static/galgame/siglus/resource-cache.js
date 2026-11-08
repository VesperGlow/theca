// Classic-worker compatible. Only verified, complete resources are stored as 200
// responses. Range bounds and ZIP identity are part of the key; partial bodies
// are never published. This cache is separate from IndexedDB/cloud saves.
(function () {
    const NAME = 'revaro-siglus-resources-v1';
    const ROOT = '/.revaro-siglus-cache/';
    const LIMIT = 512 * 1024 * 1024;
    const META = new URL(`${ROOT}catalog`, location.origin).href;
    async function digest(value) {
        const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(value));
        return Array.from(new Uint8Array(bytes), value => value.toString(16).padStart(2, '0')).join('');
    }
    class ResourceCache {
        constructor(game, version, limit = LIMIT) {
            this.game = game; this.version = version; this.limit = limit;
            this.touches = new Map(); this.epoch = 0; this.pending = Promise.resolve();
            this.ready = this.open();
        }
        async open() {
            try {
                this.gameKey = await digest(this.game);
                this.prefix = new URL(`${ROOT}${this.gameKey}/${await digest(this.version)}/`, location.origin).href;
                this.cache = await caches.open(NAME);
                await this.lock(async catalog => {
                    const keys = new Set((await this.cache.keys()).map(request => request.url));
                    for (const key of keys) if (key !== META && !catalog[key]) await this.cache.delete(key);
                    for (const key of Object.keys(catalog)) if (!catalog[key].limit && !keys.has(key)) delete catalog[key];
                    for (const [key, item] of Object.entries(catalog)) {
                        if (item.game === this.gameKey && !key.startsWith(this.prefix)) {
                            await this.cache.delete(key); delete catalog[key];
                        }
                    }
                    this.limit = catalog[this.prefix + 'policy']?.limit || this.limit;
                });
            } catch (_) { this.cache = null; }
        }
        async lock(task) {
            const run = async () => {
                const response = await this.cache.match(META);
                let catalog = {};
                try { if (response) catalog = await response.json(); } catch (_) { /* rebuild on miss */ }
                const result = await task(catalog);
                await this.cache.put(META, new Response(JSON.stringify(catalog)));
                return result;
            };
            // Serialise across tabs as well as callers. Unsupported/denied storage
            // always leaves network and the existing synchronous fallback usable.
            const next = () => navigator.locks ? navigator.locks.request(NAME, run) : run();
            const promise = this.pending.then(next, next);
            this.pending = promise.catch(() => {});
            return promise;
        }
        async key(identity) { await this.ready; return this.prefix + await digest(identity); }
        async get(identity) {
            await this.ready;
            if (!this.cache) return null;
            try {
                const key = await this.key(identity);
                const response = await this.cache.match(key);
                if (!response) return null;
                // Touch asynchronously: disk housekeeping cannot delay the bytes.
                const now = Date.now();
                if (now - (this.touches.get(key) || 0) > 30000) {
                    this.touches.set(key, now);
                    if (this.touches.size > 1024) this.touches.delete(this.touches.keys().next().value);
                    void this.lock(async catalog => { if (catalog[key]) catalog[key].used = now; }).catch(() => {});
                }
                return new Uint8Array(await response.arrayBuffer());
            } catch (_) { return null; }
        }
        async has(identity, size) {
            await this.ready;
            if (!this.cache) return false;
            try { const response = await this.cache.match(await this.key(identity)); return response?.headers.get('x-resource-size') === String(size); }
            catch (_) { return false; }
        }
        async setLimit(limit) {
            await this.ready;
            if (!this.cache || !Number.isSafeInteger(limit) || limit < LIMIT) return;
            this.limit = limit;
            await this.lock(async catalog => { catalog[this.prefix + 'policy'] = { game: this.gameKey, size: 0, used: Date.now(), limit }; });
        }
        async remove(identity) {
            await this.ready;
            if (!this.cache) return;
            const key = await this.key(identity);
            try { await this.lock(async catalog => { await this.cache.delete(key); delete catalog[key]; }); } catch (_) { /* optional cache */ }
        }
        async put(identity, bytes, signal, size = bytes.length) {
            const epoch = this.epoch;
            await this.ready;
            if (!this.cache || size > this.limit || signal?.aborted) return false;
            const key = await this.key(identity);
            try {
                return await this.lock(async catalog => {
                    const limit = Math.max(this.limit, ...Object.values(catalog).map(item => item.limit || 0));
                    if (epoch !== this.epoch || signal?.aborted) return false;
                    let total = Object.values(catalog).reduce((sum, item) => sum + item.size, 0) - (catalog[key]?.size || 0);
                    // The limit covers this player's cache across all games.
                    for (const [oldKey, item] of Object.entries(catalog).sort((a, b) => a[1].used - b[1].used)) {
                        if (total + size <= limit) break;
                        if (oldKey === key || item.limit) continue;
                        await this.cache.delete(oldKey); delete catalog[oldKey]; total -= item.size;
                    }
                    await this.cache.put(key, new Response(bytes, { headers: { 'content-type': 'application/octet-stream', 'x-resource-size': String(size) } }));
                    catalog[key] = { game: this.gameKey, size, used: Date.now() };
                    return true;
                });
            } catch (_) { try { await bytes.cancel?.(); } catch (_) { /* stream already consumed */ } return false; }
        }
        async clear() {
            this.epoch++;
            await this.ready;
            if (!this.cache) return;
            await this.lock(async catalog => {
                for (const [key, item] of Object.entries(catalog)) {
                    if (item.game === this.gameKey) { await this.cache.delete(key); delete catalog[key]; }
                }
            });
        }
        async stats() {
            await this.ready;
            if (!this.cache) return { available: false, bytes: 0, limit: this.limit };
            let bytes = 0, count = 0;
            try { await this.lock(async catalog => {
                for (const [key, item] of Object.entries(catalog)) if (key.startsWith(this.prefix) && !item.limit) { bytes += item.size; count++; }
            }); } catch (_) { return { available: false, bytes: 0, limit: this.limit }; }
            return { available: true, bytes, count, limit: this.limit };
        }
    }
    globalThis.SiglusResourceCache = ResourceCache;
})();
