// Small engine-neutral adapter for private Galgame saves.  Engines keep their
// existing IndexedDB/VLFS implementation; this layer only mirrors complete
// save files to the authenticated save API advertised by the private manifest.
(function (global) {
    'use strict';
    function bytes(value) { return value instanceof Uint8Array ? value : new Uint8Array(value || []); }
    function pathKey(path) { return String(path).replace(/^\/+/, ''); }

    class CloudSaves {
        constructor(options) {
            this.meta = options.meta || {};
            this.api = this.meta.cloud_saves && this.meta.save_api;
            this.listLocal = options.listLocal;
            this.writeLocal = options.writeLocal;
            this.removeLocal = options.removeLocal;
            this.entries = new Map();
            this.pending = new Map();
            this.timers = new Map();
            this.retryTimer = 0;
            this.disabled = !this.api;
            this.syncing = false;
            this.localSnapshot = new Map();
        }
        async request(url, init) {
            const response = await fetch(url, Object.assign({ credentials: 'same-origin', cache: 'no-store' }, init || {}));
            if (response.status === 401 || response.status === 403) { this.disabled = true; return null; }
            return response;
        }
        async restore() {
            if (this.disabled) return;
            const local = await this.listLocal();
            for (const item of local || []) this.localSnapshot.set(pathKey(item.path), bytes(item.data));
            let response;
            try { response = await this.request(this.api); } catch (_) { this.scheduleRetry(); return; }
            if (!response || !response.ok) { this.scheduleRetry(); return; }
            let remote;
            try { remote = await response.json(); } catch (_) { this.scheduleRetry(); return; }
            const remoteFiles = Array.isArray(remote.files) ? remote.files : [];
            this.entries = new Map(remoteFiles.map(file => [pathKey(file.path), file]));
            this.syncing = true;
            try {
                if (!remoteFiles.length) {
                    // First enablement: promote the browser copy without ever
                    // deleting it locally until the server acknowledges it.
                    for (const [path, data] of this.localSnapshot) await this.upload(path, data, 0);
                } else {
                    for (const file of remoteFiles) {
                        const path = pathKey(file.path), localData = this.localSnapshot.get(path);
                        if (localData && file.content_hash && !(await hashMatches(localData, file.content_hash))) {
                            await this.writeLocal(`__revaro_conflicts/${Date.now()}-${path}`, localData);
                        }
                        const save = await this.request(`${this.api}/${encodePath(path)}`);
                        if (save && save.ok) await this.writeLocal(path, new Uint8Array(await save.arrayBuffer()));
                    }
                    // Files created offline on this device still need to be
                    // promoted; the server has no row to conflict with.
                    for (const [path, data] of this.localSnapshot) if (!this.entries.has(path)) await this.upload(path, data, 0);
                }
            } catch (_) {
                this.scheduleRetry();
            } finally { this.syncing = false; }
        }
        queueWrite(path, data) {
            if (this.disabled || this.syncing) return;
            path = pathKey(path); data = bytes(data).slice();
            this.pending.set(path, data);
            clearTimeout(this.timers.get(path));
            this.timers.set(path, setTimeout(() => { this.timers.delete(path); this.flushPath(path); }, 900));
        }
        queueDelete(path) {
            if (this.disabled || this.syncing) return;
            path = pathKey(path);
            this.pending.set(path, null);
            clearTimeout(this.timers.get(path));
            this.timers.set(path, setTimeout(() => { this.timers.delete(path); this.flushPath(path); }, 900));
        }
        async flushPath(path) {
            if (this.disabled || !this.pending.has(path)) return;
            const data = this.pending.get(path); this.pending.delete(path);
            const entry = this.entries.get(path), base = entry ? Number(entry.revision) : 0;
            try {
                const response = data === null
                    ? await this.request(`${this.api}/${encodePath(path)}`, { method: 'DELETE', headers: { 'X-Save-Revision': String(base) } })
                    : await this.request(`${this.api}/${encodePath(path)}`, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream', 'X-Save-Revision': String(base) }, body: data });
                if (!response) return;
                if (data === null && response.status === 404) {
                    this.entries.delete(path);
                    if (this.removeLocal) await this.removeLocal(path);
                    return;
                }
                if (response.status === 409) {
                    // Keep the browser bytes. The server has stored a conflict
                    // copy, so neither device loses progress.
                    return;
                }
                if (!response.ok) throw Error(`save sync HTTP ${response.status}`);
                if (data === null) {
                    this.entries.delete(path);
                    if (this.removeLocal) await this.removeLocal(path);
                }
                else {
                    const saved = await response.json();
                    this.entries.set(path, saved);
                }
            } catch (_) { this.pending.set(path, data); this.scheduleRetry(); }
        }
        async upload(path, data, base) {
            const response = await this.request(`${this.api}/${encodePath(path)}`, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream', 'X-Save-Revision': String(base) }, body: data });
            if (!response || !response.ok) { this.pending.set(path, bytes(data).slice()); this.scheduleRetry(); return false; }
            this.entries.set(path, await response.json()); return true;
        }
        async flush() {
            for (const path of Array.from(this.pending.keys())) await this.flushPath(path);
        }
        scheduleRetry() {
            if (this.retryTimer || this.disabled) return;
            this.retryTimer = setTimeout(() => {
                this.retryTimer = 0;
                const action = this.pending.size ? this.flush() : this.restore();
                action.catch(() => this.scheduleRetry());
            }, 5000);
        }
    }
    function encodePath(path) { return path.split('/').map(encodeURIComponent).join('/'); }
    async function hashMatches(data, expected) {
        if (!global.crypto?.subtle || !/^[0-9a-f]{64}$/i.test(String(expected))) return false;
        const digest = await crypto.subtle.digest('SHA-256', bytes(data));
        return Array.from(new Uint8Array(digest), value => value.toString(16).padStart(2, '0')).join('') === String(expected).toLowerCase();
    }
    global.RevaroCloudSaves = {
        create: options => new CloudSaves(options),
    };
    addEventListener('online', () => global.__revaroCloud?.scheduleRetry());
    addEventListener('visibilitychange', () => { if (document.visibilityState === 'hidden') global.__revaroCloud?.flush(); });
    addEventListener('pagehide', () => { global.__revaroCloud?.flush(); });
})(window);
