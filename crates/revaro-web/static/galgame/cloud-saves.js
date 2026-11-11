// Engine-neutral private save sync and reset coordination. Engines retain
// their IndexedDB/VLFS bridges; generation checks keep deleted progress from
// returning through pending writes, another tab or an offline device.
(function (global) {
    'use strict';
    if (global.RevaroCloudSaves) return;
    function bytes(value) { return value instanceof Uint8Array ? value : new Uint8Array(value || []); }
    function pathKey(path) { return String(path).replace(/^\/+/, ''); }
    const prepared = new Map();
    let activeMeta;
    let restarting = false;
    const generationKey = space => `revaro-save-generation:${space}`;
    const resetKey = space => `revaro-save-reset:${space}`;
    const protectedPath = path => /(^|\/)(key\.toml|globalpreference\.xml)$/i.test(String(path));
    const databases = space => [`krkr2-space-${space}`, `${space}-v2-original`, `${space}-v2-chinese`, `bgi-space-${space}`];
    const locked = (gameId, action) => global.navigator?.locks
        ? navigator.locks.request(`revaro-saves:${gameId}`, action) : action();

    async function checkedFetch(url, init) {
        const response = await fetch(url, Object.assign({ credentials: 'same-origin', cache: 'no-store' }, init));
        if (!response.ok) {
            let message;
            try { message = (await response.json()).error?.message; } catch (_) { /* proxy error */ }
            throw Object.assign(new Error(message || `存档操作失败（HTTP ${response.status}）`), { status: response.status });
        }
        return response.json();
    }
    // Only the three exact private databases are visited. Source archives and
    // share namespaces are never removed, including during legacy migration.
    function editDatabase(name, edit, existingOnly = false) {
        return new Promise((resolve, reject) => {
            const request = indexedDB.open(name, 1);
            let absent = false;
            request.onupgradeneeded = () => {
                if (existingOnly) { absent = true; request.transaction.abort(); }
                else request.result.createObjectStore('files');
            };
            request.onerror = () => absent ? resolve([]) : reject(request.error);
            request.onsuccess = () => {
                const db = request.result;
                db.onversionchange = () => db.close();
                const transaction = db.transaction('files', 'readwrite');
                const result = [];
                const cursor = transaction.objectStore('files').openCursor();
                cursor.onsuccess = () => {
                    if (!cursor.result) return;
                    edit(cursor.result, result);
                    cursor.result.continue();
                };
                transaction.oncomplete = () => { db.close(); resolve(result); };
                transaction.onerror = transaction.onabort = () => { db.close(); reject(transaction.error || new Error('浏览器存档操作失败')); };
            };
        });
    }
    async function clearLocal(space) {
        for (const name of databases(space)) await editDatabase(name, cursor => {
            if (!protectedPath(cursor.key)) cursor.delete();
        }, true);
        let spaces;
        try { spaces = JSON.parse(localStorage.getItem('krkr2-spaces') || '[]'); } catch (_) { /* retain an unreadable legacy registry */ }
        if (Array.isArray(spaces) && spaces.includes(space)) localStorage.setItem('krkr2-spaces', JSON.stringify(spaces.filter(value => value !== space)));
        if (localStorage.getItem('krkr2-last-space') === space) localStorage.removeItem('krkr2-last-space');
    }
    async function migrateLocal(meta) {
        if (!meta.legacy_save_space || meta.legacy_save_space === meta.save_space) return;
        const oldNames = databases(meta.legacy_save_space), newNames = databases(meta.save_space);
        for (let i = 0; i < oldNames.length; i++) {
            const rows = await editDatabase(oldNames[i], (cursor, result) => result.push([cursor.key, cursor.value]), true);
            if (!rows.length) continue;
            await new Promise((resolve, reject) => {
                const request = indexedDB.open(newNames[i], 1);
                request.onupgradeneeded = () => request.result.createObjectStore('files');
                request.onerror = () => reject(request.error);
                request.onsuccess = () => {
                    const db = request.result, tx = db.transaction('files', 'readwrite'), store = tx.objectStore('files');
                    // add() retains any copy already saved in the private space.
                    for (const [key, value] of rows) {
                        const add = store.add(value, key);
                        add.onerror = event => { if (add.error?.name === 'ConstraintError') { event.preventDefault(); event.stopPropagation(); } };
                    }
                    tx.oncomplete = () => { db.close(); resolve(); };
                    tx.onerror = tx.onabort = () => { db.close(); reject(tx.error); };
                };
            });
        }
    }
    async function prepare(meta) {
        if (!meta.cloud_saves || !meta.save_api) return;
        activeMeta = meta;
        return locked(meta.game_id, async () => {
            const remote = await checkedFetch(meta.save_api);
            const generation = Number(remote.generation || 0);
            const previous = localStorage.getItem(generationKey(meta.save_space));
            if (generation > 0 && previous !== String(generation)) await clearLocal(meta.save_space);
            if (generation === 0 && previous === null) await migrateLocal(meta);
            localStorage.setItem(generationKey(meta.save_space), String(generation));
            prepared.set(meta.save_space, generation);
        });
    }
    function restart() {
        if (restarting) return;
        restarting = true;
        global.__revaroCloud?.dispose();
        // Navigation replaces the VM, its MEMFS/VLFS overlays, timers and audio.
        location.replace(location.href);
    }
    async function reset(gameId) {
        return locked(gameId, async () => {
            const result = await checkedFetch(`/api/library/games/${encodeURIComponent(gameId)}/saves`, { method: 'DELETE' });
            if (result.game_id !== gameId || !/^revaro-private-[a-f0-9]{64}$/.test(result.save_space)) throw Error('游戏存档范围不匹配');
            try {
                // Signal first so running engines stop writing before local cleanup.
                localStorage.setItem(resetKey(result.save_space), String(result.generation));
                await clearLocal(result.save_space);
                // Only prepare() acknowledges the new generation, after the
                // old VM has gone. The next launch clears once more before use.
            } catch (error) {
                throw new Error(`云端进度已重置，浏览器存档清理失败，请重试：${error.message || error}`);
            }
        });
    }
    addEventListener('storage', event => {
        if (activeMeta && event.key === resetKey(activeMeta.save_space)
            && Number(event.newValue) > (prepared.get(activeMeta.save_space) || 0)) restart();
    });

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
            this.generation = prepared.get(this.meta.save_space) || 0;
            this.controller = new AbortController();
            this.onReset = options.onReset;
            this.resetting = false;
            this.generationTimer = this.disabled ? 0 : setInterval(() => this.checkGeneration(), 15000);
        }
        async checkGeneration() {
            try {
                const response = await this.request(this.api);
                if (response?.ok && Number((await response.json()).generation || 0) !== this.generation) restart();
            } catch (_) { /* The next poll or write retries when connectivity returns. */ }
        }
        async request(url, init) {
            if (this.disabled || !this.isCurrent()) return null;
            init = Object.assign({}, init);
            init.headers = Object.assign({}, init.headers, { 'X-Save-Generation': String(this.generation) });
            const response = await fetch(url, Object.assign({ credentials: 'same-origin', cache: 'no-store', signal: this.controller.signal }, init));
            if (response.status === 401 || response.status === 403) { this.disabled = true; return null; }
            if (response.status === 409) {
                const detail = await response.clone().json().catch(() => ({}));
                if (detail.error?.code === 'save_reset') { restart(); return null; }
            }
            if (this.disabled || !this.isCurrent()) return null;
            return response;
        }
        isCurrent() {
            if (this.resetting) return false;
            if (this.api && Number(localStorage.getItem(resetKey(this.meta.save_space)) || 0) > this.generation) {
                restart();
                return false;
            }
            return true;
        }
        dispose() {
            this.disabled = true;
            this.resetting = true;
            this.controller.abort();
            clearTimeout(this.retryTimer);
            clearInterval(this.generationTimer);
            for (const timer of this.timers.values()) clearTimeout(timer);
            this.timers.clear(); this.pending.clear(); this.entries.clear(); this.localSnapshot.clear();
            this.onReset?.();
        }
        async restore() {
            if (this.disabled) return;
            const local = await this.listLocal();
            if (this.disabled) return;
            for (const item of local || []) if (!protectedPath(item.path)) this.localSnapshot.set(pathKey(item.path), bytes(item.data));
            let response;
            try { response = await this.request(this.api); } catch (_) { this.scheduleRetry(); return; }
            if (!response || !response.ok) { this.scheduleRetry(); return; }
            let remote;
            try { remote = await response.json(); } catch (_) { this.scheduleRetry(); return; }
            if (Number(remote.generation || 0) !== this.generation) { restart(); return; }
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
            if (this.disabled || this.syncing || protectedPath(path) || !this.isCurrent()) return;
            path = pathKey(path); data = bytes(data).slice();
            this.pending.set(path, data);
            clearTimeout(this.timers.get(path));
            this.timers.set(path, setTimeout(() => { this.timers.delete(path); this.flushPath(path); }, 900));
        }
        queueDelete(path) {
            if (this.disabled || this.syncing || protectedPath(path) || !this.isCurrent()) return;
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
            } catch (_) { if (!this.disabled) { this.pending.set(path, data); this.scheduleRetry(); } }
        }
        async upload(path, data, base) {
            const response = await this.request(`${this.api}/${encodePath(path)}`, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream', 'X-Save-Revision': String(base) }, body: data });
            if (this.disabled) return false;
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
        prepare, reset,
    };
    addEventListener('online', () => global.__revaroCloud?.scheduleRetry());
    addEventListener('visibilitychange', () => { if (document.visibilityState === 'hidden') global.__revaroCloud?.flush(); });
    addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') global.__revaroCloud?.checkGeneration(); });
    addEventListener('pagehide', () => { global.__revaroCloud?.flush(); });
})(window);
