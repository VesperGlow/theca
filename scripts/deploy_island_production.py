#!/usr/bin/env python3
"""Deploy ISLAND Galgame runtime objects and Scheme A cloud directory to production database."""
import json
import sqlite3
import sys
import uuid
from datetime import datetime, timezone
from pathlib import Path

DB_PATH = Path("/home/synerq/revaro/data/revaro.db")
ROOT_GALGAME_DIR_ID = "2059af65-22a4-44d2-8733-7c6169744d99"  # Files table root Galgame directory

def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")

def mime_for_path(path: str) -> str:
    lower = path.lower()
    if lower.endswith(".otf"):
        return "font/otf"
    if lower.endswith(".ttf"):
        return "font/ttf"
    if lower.endswith(".ico") or lower.endswith(".cur"):
        return "image/vnd.microsoft.icon"
    if lower.endswith(".xml"):
        return "text/xml"
    if lower.endswith(".txt"):
        return "text/plain; charset=utf-8"
    if lower.endswith(".json") or lower.endswith(".rvgame"):
        return "application/vnd.revaro.game+json"
    return "application/octet-stream"

def deploy(manifest_path: Path):
    manifest = json.loads(manifest_path.read_text())
    manifest_bytes = manifest_path.read_bytes()
    
    game_id = "9217d92e-95d4-5dae-a28b-6d0a4cc5d8e0"
    game_name = "ISLAND"
    game_folder_name = "ISLAND-Revaro上传"
    rvgame_name = "ISLAND-Revaro上传.rvgame"
    engine = manifest["engine"]
    entry = "scene.int"
    short_id = "island"
    
    import hashlib
    game_hash = hashlib.sha256(game_id.encode()).hexdigest()
    prefix = f"galgame-runtime-v1/{game_hash}/"
    manifest_hash = hashlib.sha256(manifest_bytes).hexdigest()
    manifest_key = prefix + manifest_hash
    
    with sqlite3.connect(DB_PATH) as con:
        con.execute("PRAGMA foreign_keys=ON")
        cur = con.cursor()
        
        now = now_iso()
        
        # 1. 检查或创建专属展示文件夹 ISLAND-Revaro上传
        existing_folder = cur.execute(
            "SELECT id FROM files WHERE parent_id=? AND name=? AND deleted_at IS NULL",
            (ROOT_GALGAME_DIR_ID, game_folder_name)
        ).fetchone()
        
        if existing_folder:
            game_dir_id = existing_folder[0]
            print(f"Existing game folder found: {game_dir_id}")
        else:
            game_dir_id = str(uuid.uuid4())
            cur.execute("""
                INSERT INTO files(id, parent_id, name, kind, object_key, size, mime_type, etag, status, created_at, updated_at)
                VALUES(?, ?, ?, 'directory', NULL, 0, NULL, NULL, 'ready', ?, ?)
            """, (game_dir_id, ROOT_GALGAME_DIR_ID, game_folder_name, now, now))
            print(f"Created game folder: {game_dir_id}")
            
        # 2. 检查或创建子目录 (config, cursor, font)
        subdirs = {}
        for r in manifest["resources"]:
            parts = r["path"].split("/")
            if len(parts) > 1:
                dirname = parts[0]
                if dirname not in subdirs:
                    existing_sub = cur.execute(
                        "SELECT id FROM files WHERE parent_id=? AND name=? AND deleted_at IS NULL",
                        (game_dir_id, dirname)
                    ).fetchone()
                    if existing_sub:
                        subdirs[dirname] = existing_sub[0]
                    else:
                        sub_id = str(uuid.uuid4())
                        cur.execute("""
                            INSERT INTO files(id, parent_id, name, kind, object_key, size, mime_type, etag, status, created_at, updated_at)
                            VALUES(?, ?, ?, 'directory', NULL, 0, NULL, NULL, 'ready', ?, ?)
                        """, (sub_id, game_dir_id, dirname, now, now))
                        subdirs[dirname] = sub_id
                        print(f"Created sub-directory {dirname}: {sub_id}")
                        
        # 3. 注册 .rvgame 文件
        existing_rvgame = cur.execute(
            "SELECT id FROM files WHERE parent_id=? AND name=? AND deleted_at IS NULL",
            (game_dir_id, rvgame_name)
        ).fetchone()
        
        rvgame_file_id = existing_rvgame[0] if existing_rvgame else str(uuid.uuid4())
        etag = f"{len(manifest_bytes):x}-0"
        
        if existing_rvgame:
            cur.execute("""
                UPDATE files SET object_key=?, size=?, mime_type=?, etag=?, content_hash=?, hash_algorithm='sha256', updated_at=?
                WHERE id=?
            """, (manifest_key, len(manifest_bytes), "application/vnd.revaro.game+json", etag, manifest_hash, now, rvgame_file_id))
        else:
            cur.execute("""
                INSERT INTO files(id, parent_id, name, kind, object_key, size, mime_type, etag, status, created_at, updated_at, content_hash, hash_algorithm)
                VALUES(?, ?, ?, 'file', ?, ?, 'application/vnd.revaro.game+json', ?, 'ready', ?, ?, ?, 'sha256')
            """, (rvgame_file_id, game_dir_id, rvgame_name, manifest_key, len(manifest_bytes), etag, now, now, manifest_hash))
        print(f"Registered .rvgame: {rvgame_file_id}")
        
        # 4. 注册每个游戏资源文件
        runtime_keys = {manifest_key}
        for r in manifest["resources"]:
            relpath = r["path"]
            parts = relpath.split("/")
            if len(parts) > 1:
                parent_id = subdirs[parts[0]]
                filename = parts[1]
            else:
                parent_id = game_dir_id
                filename = parts[0]
                
            object_key = prefix + r["sha256"]
            runtime_keys.add(object_key)
            if r["object"] != r["sha256"]:
                runtime_keys.add(prefix + r["object"])
                
            f_size = r["size"]
            f_mime = mime_for_path(relpath)
            f_etag = f"{f_size:x}-0"
            f_hash = r["sha256"]
            
            existing_f = cur.execute(
                "SELECT id FROM files WHERE parent_id=? AND name=? AND deleted_at IS NULL",
                (parent_id, filename)
            ).fetchone()
            
            if existing_f:
                cur.execute("""
                    UPDATE files SET object_key=?, size=?, mime_type=?, etag=?, content_hash=?, hash_algorithm='sha256', updated_at=?
                    WHERE id=?
                """, (object_key, f_size, f_mime, f_etag, f_hash, now, existing_f[0]))
            else:
                cur.execute("""
                    INSERT INTO files(id, parent_id, name, kind, object_key, size, mime_type, etag, status, created_at, updated_at, content_hash, hash_algorithm)
                    VALUES(?, ?, ?, 'file', ?, ?, ?, ?, 'ready', ?, ?, ?, 'sha256')
                """, (str(uuid.uuid4()), parent_id, filename, object_key, f_size, f_mime, f_etag, now, now, f_hash))
                
        print(f"Registered {len(manifest['resources'])} resource files in files table.")
        
        # 5. 注册 games 表
        existing_game = cur.execute("SELECT id FROM games WHERE id=?", (game_id,)).fetchone()
        if existing_game:
            cur.execute("""
                UPDATE games SET file_id=?, name=?, engine=?, entry=?, updated_at=?, short_id=?
                WHERE id=?
            """, (rvgame_file_id, game_name, engine, entry, now, short_id, game_id))
            print(f"Updated games row for {game_id}")
        else:
            cur.execute("""
                INSERT INTO games(id, file_id, name, engine, entry, updated_at, short_id)
                VALUES(?, ?, ?, ?, ?, ?, ?)
            """, (game_id, rvgame_file_id, game_name, engine, entry, now, short_id))
            print(f"Inserted games row for {game_id}")
            
        # 6. 注册 game_runtimes 表
        manifest_text = json.dumps(manifest, ensure_ascii=False, separators=(',', ':'))
        cur.execute("""
            INSERT INTO game_runtimes(game_id, source_version, status, completed, total, manifest, updated_at)
            VALUES(?, ?, 'ready', ?, ?, ?, ?)
            ON CONFLICT(game_id) DO UPDATE SET
                source_version=excluded.source_version,
                status='ready',
                completed=excluded.completed,
                total=excluded.total,
                error=NULL,
                manifest=excluded.manifest,
                updated_at=excluded.updated_at
        """, (game_id, manifest["source_version"], len(manifest["resources"]), len(manifest["resources"]), manifest_text, now))
        print("Updated game_runtimes row.")
        
        # 7. 注册 game_runtime_objects 表
        for key in runtime_keys:
            cur.execute("""
                INSERT OR IGNORE INTO game_runtime_objects(game_id, object_key)
                VALUES(?, ?)
            """, (game_id, key))
        print(f"Registered {len(runtime_keys)} runtime objects.")
        
        con.commit()
    print("Database deployment successfully completed!")

if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("Usage: deploy_island_production.py <manifest_path>")
        sys.exit(1)
    deploy(Path(sys.argv[1]))
