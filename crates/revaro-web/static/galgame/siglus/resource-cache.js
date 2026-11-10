// Classic-worker compatible. Only verified, complete resources are stored as 200
// responses. Verified Range segments have separate keys and checkpoints;
// partial data is never published as a game resource. This cache is separate from IndexedDB/cloud saves.
(function () {
    const NAME = 'revaro-siglus-resources-v1';
    const ROOT = '/.revaro-siglus-cache/';
    const LIMIT = 512 * 1024 * 1024;
    const META = new URL(`${ROOT}catalog`, location.origin).href;
    async function digest(value) {
        const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(value));
        return Array.from(new Uint8Array(bytes), value => value.toString(16).padStart(2, '0')).join('');
    }
    async function checksum(bytes) {
        const hash = await crypto.subtle.digest('SHA-256', bytes);
        return Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, '0')).join('');
    }
    class ResourceCache {
        constructor(game, version, limit = LIMIT) {
            this.game = game; this.version = version; this.limit = Number.isSafeInteger(limit) && limit > 0 ? Math.min(limit, LIMIT) : LIMIT;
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
                    for (const [key, item] of Object.entries(catalog)) if (item.limit) delete catalog[key];
                });
            } catch (error) { this.cache = null; console.warn('[Siglus resources] persistent cache unavailable', error.message); }
        }
        async lock(task) {
            const run = async () => {
                const response = await this.cache.match(META);
                let catalog = {};
                try { if (response) catalog = await response.json(); } catch (_) { /* rebuild on miss */ }
                if (!catalog || typeof catalog !== 'object' || Array.isArray(catalog)) catalog = {};
                for (const [key, item] of Object.entries(catalog)) if (!item || !Number.isSafeInteger(item.size) || item.size < 0) delete catalog[key];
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
                const bytes = new Uint8Array(await response.arrayBuffer());
                const sizeHeader = response.headers.get('x-resource-size');
                if (sizeHeader && Number(sizeHeader) !== bytes.length) {
                    console.warn('[Siglus resources] invalid persistent size; evicting', identity);
                    await this.remove(identity); return null;
                }
                return bytes;
            } catch (_) { return null; }
        }
        async remove(identity) {
            await this.ready;
            if (!this.cache) return;
            const key = await this.key(identity);
            try { await this.lock(async catalog => { await this.cache.delete(key); delete catalog[key]; }); } catch (_) { /* optional cache */ }
        }
        async put(identity, bytes, signal, size = bytes.length) {
            if (!(bytes instanceof Uint8Array) || bytes.length !== size) return false;
            const hash = await checksum(bytes);
            const epoch = this.epoch;
            await this.ready;
            if (!this.cache || size > this.limit || signal?.aborted) return false;
            const key = await this.key(identity);
            try {
                return await this.lock(async catalog => {
                    const limit = this.limit;
                    if (epoch !== this.epoch || signal?.aborted) return false;
                    let total = Object.values(catalog).reduce((sum, item) => sum + item.size, 0) - (catalog[key]?.size || 0);
                    // The limit covers this player's cache across all games.
                    for (const [oldKey, item] of Object.entries(catalog).sort((a, b) => a[1].used - b[1].used)) {
                        if (total + size <= limit) break;
                        if (oldKey === key || item.limit) continue;
                        await this.cache.delete(oldKey); delete catalog[oldKey]; total -= item.size;
                    }
                    await this.cache.put(key, new Response(bytes, { headers: { 'content-type': 'application/octet-stream', 'x-resource-size': String(size), 'x-resource-sha256': hash } }));
                    catalog[key] = { game: this.gameKey, size, used: Date.now() };
                    return true;
                });
            } catch (error) { console.warn('[Siglus resources] persistent write bypassed', identity, error.message); return false; }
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
