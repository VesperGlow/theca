#!/usr/bin/env python3
import hashlib
import json
import os
import shutil
import uuid
import zipfile
import zlib
from pathlib import Path

SOURCE_DIR = Path("tmp_relief/Re LieF ～给挚爱的你～")
TARGET_ZIP = Path("ReLieF给挚爱的你-Revaro上传.zip")
RVGAME_PATH = Path("ReLieF给挚爱的你-Revaro上传.rvgame")
OUTPUT_OBJECTS_DIR = Path("dist/relief-runtime-objects")

# 稳定的 game_id 与 short_id
GAME_ID = str(uuid.uuid5(uuid.NAMESPACE_DNS, "relief.revaro.galgame.runtime.v1"))
SHORT_ID = "relief"
GAME_NAME = "Re LieF ～给挚爱的你～"
ENGINE = "kirikiri2"
ENTRY = "data.xp3"

EXCLUDE_NAMES = {
    "汉化说明.txt",
    "全CG存档/reliefsu.ksd",
    "全CG存档/注：在游戏未运行情况下将该文件移至游戏根目录下savedata文件夹内即可.txt",
}

def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()

def is_boot_asset(name: str) -> bool:
    lower = name.lower()
    exact = ["data.xp3", "patch.xp3"]
    if lower in exact or any(lower.endswith(x) for x in [".xp3", ".ini", ".cfg", ".tjs", ".ks"]):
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

    # 收集需要打包的文件映射 (archive_path, local_path)
    file_map = []
    for root, _, files in os.walk(SOURCE_DIR):
        for f in files:
            full_path = Path(root) / f
            rel_path = full_path.relative_to(SOURCE_DIR).as_posix()
            if rel_path in EXCLUDE_NAMES or rel_path.startswith("全CG存档"):
                continue
            
            # 将 启动游戏.xp3 映射为标准 Kirikiri 主数据名 data.xp3
            if rel_path == "启动游戏.xp3":
                arc_name = "data.xp3"
            else:
                arc_name = rel_path
            file_map.append((arc_name, full_path))

    file_map.sort(key=lambda x: x[0])
    print(f"Total files to package: {len(file_map)}")

    # 1. 生成纯净发布包 ReLieF给挚爱的你-Revaro上传.zip
    print(f"Creating {TARGET_ZIP}...")
    with zipfile.ZipFile(TARGET_ZIP, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as z:
        for arc_name, local_path in file_map:
            z.write(local_path, arc_name)
    print(f"Created {TARGET_ZIP} (size: {TARGET_ZIP.stat().st_size / 1024 / 1024:.2f} MB)")

    # 2. 读取文件并执行 Boot-Tiering 打包
    entries = []
    for arc_name, local_path in file_map:
        data = local_path.read_bytes()
        entries.append((arc_name, data))

    small_files = []
    large_files = []
    for name, data in entries:
        if len(data) <= 64 * 1024:
            small_files.append((name, data))
        else:
            large_files.append((name, data))

    small_files.sort(key=lambda x: (0 if is_boot_asset(x[0]) else 1, x[0]))

    resources = []

    # 小文件分块（如果存在）
    if small_files:
        boot_block = bytearray()
        boot_pending = []
        for name, data in small_files:
            h = sha256_hex(data)
            c = zlib.crc32(data)
            offset = len(boot_block)
            size = len(data)
            boot_pending.append((name, offset, size, h, c))
            boot_block.extend(data)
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

    # 大文件发布为独立不可变寻址对象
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
        print(f"Large asset: {name} ({size} bytes, sha256={h[:16]}...)")

    resources.sort(key=lambda r: r["path"])

    source_identity = f"{GAME_ID}:{TARGET_ZIP.name}:{len(entries)}"
    source_version = sha256_hex(source_identity.encode())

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

    RVGAME_PATH.write_bytes(manifest_bytes)
    (pool_dir / manifest_hash).write_bytes(manifest_bytes)

    print(f"Manifest written to {RVGAME_PATH} (hash: {manifest_hash}, size: {len(manifest_bytes)} bytes)")
    print(f"All runtime objects placed in {pool_dir}")

if __name__ == "__main__":
    main()
