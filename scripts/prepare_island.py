#!/usr/bin/env python3
import hashlib
import json
import os
import shutil
import tempfile
import uuid
import zipfile
import zlib
from pathlib import Path

SOURCE_ZIP = Path("ISLAND.zip")
TARGET_ZIP = Path("ISLAND-Revaro上传.zip")
TARGET_RVGAME = Path("ISLAND-Revaro上传.rvgame")

EXCLUDE_EXACT = {
    'autorun.inf', 'readme.txt', 'ISLAND.exe', '启动游戏.exe',
    'SmartSteamEmu.dll', 'SmartSteamEmu64.dll', 'SmartSteamEmu.ini', 'SmartSteamEmu.txt',
    'steam_api.dll', 'steam_api.ini', 'cs2confx.dll'
}

def is_excluded(filename: str) -> bool:
    if filename.endswith('/'):
        return True
    if filename in EXCLUDE_EXACT:
        return True
    if filename.startswith('SmartSteamEmu/') or filename.startswith('dsfilter/'):
        return True
    return False

def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()

def is_boot_asset(name: str) -> bool:
    lower = name.lower()
    exact = ["config.int", "direct.dat", "fes.int", "kcs.int", "kx2.int", "scene.int"]
    if lower in exact or any(lower.endswith(x) for x in [".xml", ".txt", ".cur", ".ico", ".otf"]):
        return True
    return False

def main():
    print(f"Reading {SOURCE_ZIP}...")
    with zipfile.ZipFile(SOURCE_ZIP, "r") as src:
        infos = [info for info in src.infolist() if not is_excluded(info.filename)]
        print(f"Filtered {len(infos)} valid game resource entries.")
        
        # 1. 产生 ISLAND-Revaro上传.zip
        print(f"Creating {TARGET_ZIP}...")
        with zipfile.ZipFile(TARGET_ZIP, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as dst:
            for info in infos:
                data = src.read(info.filename)
                # zip 内部统一使用 unix 格式路径
                arcname = info.filename.replace("\\", "/")
                dst.writestr(arcname, data)
        print(f"Created {TARGET_ZIP} (size: {TARGET_ZIP.stat().st_size / 1024 / 1024:.2f} MB)")

if __name__ == "__main__":
    main()
