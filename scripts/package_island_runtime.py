#!/usr/bin/env python3
import hashlib
import json
import os
import shutil
import uuid
import zipfile
import zlib
from pathlib import Path

ZIP_PATH = Path("ISLAND-Revaro上传.zip")
RVGAME_PATH = Path("ISLAND-Revaro上传.rvgame")
OUTPUT_OBJECTS_DIR = Path("dist/island-runtime-objects")

# 稳定的 game_id
GAME_ID = str(uuid.uuid5(uuid.NAMESPACE_DNS, "island.revaro.galgame.runtime.v1"))
SHORT_ID = "island"
GAME_NAME = "ISLAND"
ENGINE = "catsystem2"
ENTRY = "scene.int"

def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()

def is_boot_asset(name: str) -> bool:
    lower = name.lower()
    exact = ["config.int", "direct.dat", "fes.int", "kcs.int", "kx2.int", "scene.int"]
    if lower in exact or any(lower.endswith(x) for x in [".xml", ".txt", ".cur", ".ico", ".otf"]):
        return True
    return False

def main():
    if OUTPUT_OBJECTS_DIR.exists():
        shutil.rmtree(OUTPUT_OBJECTS_DIR)
    
    game_hash = sha256_hex(GAME_ID.encode())
    pool_dir = OUTPUT_OBJECTS_DIR / "galgame-runtime-v1" / game_hash
    pool_dir.mkdir(parents=True, exist_ok=True)
    
    print(f"Game ID: {GAME_ID}")
    print(f"Game Hash: {game_hash}")
    
    with zipfile.ZipFile(ZIP_PATH, "r") as z:
        entries = []
        for name in z.namelist():
            data = z.read(name)
            entries.append((name, data))
            
    # 分离小文件(<= 64KB)与大文件(> 64KB)
    small_files = []
    large_files = []
    for name, data in entries:
        if len(data) <= 64 * 1024:
            small_files.append((name, data))
        else:
            large_files.append((name, data))
            
    # 引导资产排序: 优先级高的必备资产排在前面
    small_files.sort(key=lambda x: (0 if is_boot_asset(x[0]) else 1, x[0]))
    
    resources = []
    
    # 1. 小文件合块 (Block 0)
    boot_block = bytearray()
    boot_pending = []
    for name, data in small_files:
        h = sha256_hex(data)
        c = zlib.crc32(data)
        offset = len(boot_block)
        size = len(data)
        boot_pending.append((name, offset, size, h, c))
        boot_block.extend(data)
        
        # 规范要求：小文件提取出的独立哈希对象需同步写入挂载盘并注册到 game_runtime_objects，供网盘单文件直链下载与流式读取
        (pool_dir / h).write_bytes(data)
        
    block0_hash = sha256_hex(bytes(boot_block))
    (pool_dir / block0_hash).write_bytes(boot_block)
    block0_total = len(boot_block)
    print(f"Block 0: {block0_hash} ({block0_total} bytes, {len(boot_pending)} small files)")
    
    for name, offset, size, h, c in boot_pending:
        resources.append({
            "path": name,
            "size": size,
            "sha256": h,
            "crc": c,
            "object": block0_hash,
            "offset": offset,
            "total": block0_total
        })
        
    # 2. 大文件发布为独立哈希对象
    for name, data in large_files:
        h = sha256_hex(data)
        c = zlib.crc32(data)
        size = len(data)
        (pool_dir / h).write_bytes(data)
        resources.append({
            "path": name,
            "size": size,
            "sha256": h,
            "crc": c,
            "object": h,
            "offset": 0,
            "total": size
        })
        
    resources.sort(key=lambda r: r["path"])
    
    # 计算 source_version 与 version
    source_identity = f"{GAME_ID}:{ZIP_PATH.name}:{len(entries)}"
    source_version = sha256_hex(source_identity.encode())
    
    # 按照 Rust 的序列化格式: (FORMAT, &expected, &engine, &writer.resources)
    version_payload = json.dumps([1, source_version, ENGINE, resources], separators=(',', ':'), ensure_ascii=False).encode('utf-8')
    manifest_version = sha256_hex(version_payload)
    
    manifest = {
        "format": 1,
        "engine": ENGINE,
        "source_version": source_version,
        "version": manifest_version,
        "resources": resources,
        "legacy_save_space": f"revaro-{game_hash[:16]}"
    }
    
    manifest_bytes = json.dumps(manifest, separators=(',', ':'), ensure_ascii=False).encode('utf-8')
    manifest_hash = sha256_hex(manifest_bytes)
    
    # 写入 .rvgame 权威索引文件
    RVGAME_PATH.write_bytes(manifest_bytes)
    (pool_dir / manifest_hash).write_bytes(manifest_bytes)
    print(f"Manifest written to {RVGAME_PATH} (hash: {manifest_hash}, size: {len(manifest_bytes)} bytes)")
    print(f"All runtime objects placed in {pool_dir}")

if __name__ == "__main__":
    main()
