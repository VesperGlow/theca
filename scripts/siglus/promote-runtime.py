#!/usr/bin/env python3
"""Replace selected ZIP sources with verified runtime manifests, preserving IDs.

Dry run by default. --apply changes metadata atomically; the existing object
cleanup worker reclaims the retired ZIP after references have been rechecked.
Run with access to the application's data and object directories.
"""
import argparse
from collections import defaultdict
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import zlib

MIME = "application/vnd.revaro.game+json"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def object_path(root, key):
    parts = key.split("/")
    if any(part in ("", ".", "..") for part in parts):
        raise ValueError("Invalid object key")
    path = root
    for part in parts:
        path = path / part
        if path.is_symlink():
            raise ValueError("Symlink in object path")
    return path


def promote(db_path, root, game_id, apply=False):
    with sqlite3.connect(db_path, timeout=30) as c:
        c.row_factory = sqlite3.Row
        c.execute("PRAGMA foreign_keys=ON")
        row = c.execute("""SELECT g.name AS game_name,g.entry,g.engine,g.file_id,
            f.name,f.kind,f.object_key,f.size,f.etag,f.content_hash,f.mime_type,
            r.status,r.source_version,r.manifest
            FROM games g JOIN files f ON f.id=g.file_id
            JOIN game_runtimes r ON r.game_id=g.id
            WHERE g.id=? AND f.deleted_at IS NULL AND f.status='ready'""", (game_id,)).fetchone()
        if not row:
            raise ValueError("Game or ready runtime not found")
        if row["mime_type"] == MIME:
            return {"name": row["game_name"], "status": "already_promoted"}
        if row["engine"] not in ("siglus", "kirikiri2", "bgi", "catsystem2") or row["kind"] != "file" or not row["name"].lower().endswith(".zip") or row["status"] != "ready":
            raise ValueError("Only ready Siglus/KiriKiri/BGI/CatSystem2 ZIPs can be promoted")
        def shares_compatible():
            shares = c.execute("SELECT share_type,engine,entry FROM shares WHERE file_id=?", (row["file_id"],)).fetchall()
            return not shares or (row["engine"] in ("kirikiri2", "bgi", "catsystem2") and all(
                share["share_type"] == "galgame" and share["engine"] == row["engine"]
                and share["entry"].lower() == row["entry"].lower() for share in shares))
        # Preserve other users of the source rather than silently breaking them.
        if c.execute("SELECT count(*) FROM games WHERE file_id=?", (row["file_id"],)).fetchone()[0] != 1 or not shares_compatible():
            raise ValueError("Source has another game or share; cannot retire it")
        identity = ":".join(str(row[k] or "") for k in ("file_id", "object_key", "etag", "content_hash", "size"))
        manifest = json.loads(row["manifest"])
        if manifest["format"] != 1 or manifest["engine"] != row["engine"] or manifest["source_version"] != sha(identity.encode()):
            raise ValueError("Runtime source identity is stale")
        if len(manifest["resources"]) > 65536:
            raise ValueError("Too many runtime resources")
        groups = defaultdict(list)
        names = set()
        for r in manifest["resources"]:
            name = r["path"]
            if len(name.encode()) > 2048 or name.lower() in names or any(p in ("", ".", "..") for p in name.split("/")) or any(ch in name for ch in ("\\", ":", "\0")):
                raise ValueError("Invalid resource path")
            names.add(name.lower())
            digest = r["object"]
            if len(digest) != 64 or any(ch not in "0123456789abcdef" for ch in digest):
                raise ValueError("Invalid object digest")
            groups[digest].append(r)
        if row["entry"].lower() not in names or (row["engine"] == "siglus" and not {"gameexe.dat", "gameexe.chs"} & names) or (row["engine"] == "bgi" and "system.arc" not in names) or (row["engine"] == "catsystem2" and not {"scene.int", "kcs.int", "fes.int"} & names):
            raise ValueError("Required startup resources missing")
        prefix = "galgame-runtime-v1/" + sha(game_id.encode()) + "/"
        registered = {r[0] for r in c.execute("SELECT object_key FROM game_runtime_objects WHERE game_id=?", (game_id,))}
        total = 0
        for digest, resources in groups.items():
            key = prefix + digest
            if key not in registered:
                raise ValueError("Unregistered runtime object")
            path = object_path(root, key)
            if path.stat().st_size > 4 << 30:
                raise ValueError("Runtime object exceeds memory limit")
            data = path.read_bytes()
            if sha(data) != digest:
                raise ValueError("Corrupt runtime object: " + key)
            for r in resources:
                end = r["offset"] + r["size"]
                if r["total"] != len(data) or r["offset"] < 0 or r["size"] < 0 or end > len(data):
                    raise ValueError("Invalid resource range: " + r["path"])
                part = memoryview(data)[r["offset"]:end]
                if sha(part) != r["sha256"] or zlib.crc32(part) != r["crc"]:
                    raise ValueError("Corrupt resource: " + r["path"])
            total += len(data)
        manifest["legacy_save_space"] = "revaro-" + sha((row["file_id"] + ":" + row["object_key"]).encode())
        data = json.dumps(manifest, ensure_ascii=False, separators=(",", ":")).encode()
        if len(data) > 32 << 20:
            raise ValueError("Runtime manifest exceeds size limit")
        digest = sha(data)
        key = prefix + digest
        name = str(Path(row["name"]).with_suffix(".rvgame"))
        result = {"name": row["game_name"], "source": name, "resources": len(names), "objects": len(groups), "runtime_bytes": total, "retired_bytes": row["size"], "retired_key": row["object_key"], "status": "verified"}
        if not apply:
            return result
        path = object_path(root, key)
        owner = object_path(root, row["object_key"]).stat()
        fd, temporary = tempfile.mkstemp(prefix=".upload-promote-", dir=path.parent)
        try:
            with os.fdopen(fd, "wb") as out:
                out.write(data)
                out.flush()
                os.fsync(out.fileno())
                if (os.geteuid(), os.getegid()) != (owner.st_uid, owner.st_gid):
                    os.fchown(out.fileno(), owner.st_uid, owner.st_gid)
            os.replace(temporary, path)
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            if os.path.exists(temporary):
                os.unlink(temporary)
        now = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
        st = path.stat()
        etag = f"{st.st_size:x}-{st.st_mtime_ns:x}"
        c.execute("BEGIN IMMEDIATE")
        live = c.execute("SELECT object_key,etag,content_hash,size FROM files WHERE id=? AND deleted_at IS NULL AND status='ready'", (row["file_id"],)).fetchone()
        runtime = c.execute("SELECT status,manifest FROM game_runtimes WHERE game_id=?", (game_id,)).fetchone()
        if tuple(live or ()) != tuple(row[k] for k in ("object_key", "etag", "content_hash", "size")) or tuple(runtime or ()) != ("ready", row["manifest"]):
            raise ValueError("Source changed during verification")
        if c.execute("SELECT count(*) FROM games WHERE file_id=?", (row["file_id"],)).fetchone()[0] != 1 or not shares_compatible():
            raise ValueError("Source references changed during verification")
        c.execute("UPDATE files SET name=?,object_key=?,size=?,mime_type=?,etag=?,content_hash=?,hash_algorithm='sha256',updated_at=? WHERE id=?", (name, key, len(data), MIME, etag, digest, now, row["file_id"]))
        c.execute("UPDATE games SET updated_at=? WHERE id=?", (now, game_id))
        c.commit()
        result["status"] = "promoted"
        return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--database", required=True, type=Path)
    p.add_argument("--objects", required=True, type=Path)
    p.add_argument("--game-id", action="append", required=True)
    p.add_argument("--apply", action="store_true")
    args = p.parse_args()
    for game_id in args.game_id:
        print(json.dumps(promote(args.database, args.objects, game_id, args.apply), ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
