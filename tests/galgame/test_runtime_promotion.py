import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("promotion", ROOT / "scripts/siglus/promote-runtime.py")
promotion = importlib.util.module_from_spec(spec)
spec.loader.exec_module(promotion)


class RuntimePromotion(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.db = self.root / "revaro.db"
        self.objects = self.root / "objects"
        self.objects.mkdir()
        self.original = self.objects / "original"
        self.original.write_bytes(b"original ZIP")
        data = b"scene-config"
        digest = promotion.sha(data)
        self.resource = self.objects / "galgame-runtime-v1" / promotion.sha(b"game") / digest
        self.resource.parent.mkdir(parents=True)
        self.resource.write_bytes(data)
        resources = []
        for path, offset, length in [("Scene.pck", 0, 5), ("Gameexe.dat", 5, 7)]:
            part = data[offset:offset+length]
            resources.append(dict(path=path, offset=offset, size=length, total=len(data), object=digest, sha256=promotion.sha(part), crc=zlib.crc32(part)))
        source_version = promotion.sha(b"source:original:etag:hash:12")
        self.manifest = dict(format=1, engine="siglus", source_version=source_version, version="v1", resources=resources)
        with sqlite3.connect(self.db) as c:
            c.executescript("""
                CREATE TABLE files(id TEXT PRIMARY KEY,name TEXT,kind TEXT,object_key TEXT,size INTEGER,etag TEXT,content_hash TEXT,mime_type TEXT,status TEXT,deleted_at TEXT,hash_algorithm TEXT,updated_at TEXT);
                CREATE TABLE games(id TEXT PRIMARY KEY,file_id TEXT,name TEXT,entry TEXT,engine TEXT,updated_at TEXT);
                CREATE TABLE shares(file_id TEXT,share_type TEXT,engine TEXT,entry TEXT);
                CREATE TABLE game_runtimes(game_id TEXT PRIMARY KEY,status TEXT,source_version TEXT,manifest TEXT);
                CREATE TABLE game_runtime_objects(game_id TEXT,object_key TEXT);
                CREATE TABLE game_saves(game_id TEXT,revision INTEGER,data TEXT);
                CREATE TABLE object_cleanup(object_key TEXT PRIMARY KEY,reason TEXT,created_at TEXT,updated_at TEXT);
            """)
            c.executescript((ROOT / "crates/revaro-server/migrations/002_file_cleanup.sql").read_text())
            c.execute("INSERT INTO files VALUES('source','game.zip','file','original',12,'etag','hash','application/zip','ready',NULL,'sha256','old')")
            c.execute("INSERT INTO games VALUES('game','source','Real game','Scene.pck','siglus','old')")
            c.execute("INSERT INTO game_runtimes VALUES('game','ready',?,?)", (source_version, json.dumps(self.manifest)))
            c.execute("INSERT INTO game_runtime_objects VALUES('game',?)", (str(self.resource.relative_to(self.objects)),))
            c.execute("INSERT INTO game_saves VALUES('game',9,'private-save')")

    def run_promotion(self, apply=False):
        return promotion.promote(self.db, self.objects, "game", apply)

    def test_verified_promotion_preserves_ids_saves_and_queues_zip_only(self):
        self.assertEqual(self.run_promotion()["status"], "verified")
        self.assertEqual(self.run_promotion(True)["status"], "promoted")
        with sqlite3.connect(self.db) as c:
            name, key, digest = c.execute("SELECT name,object_key,content_hash FROM files WHERE id='source'").fetchone()
            self.assertEqual(name, "game.rvgame")
            data = (self.objects / key).read_bytes()
            self.assertEqual(promotion.sha(data), digest)
            self.assertEqual(json.loads(data)["legacy_save_space"], "revaro-" + promotion.sha(b"source:original"))
            self.assertEqual(c.execute("SELECT file_id FROM games").fetchone()[0], "source")
            self.assertEqual(c.execute("SELECT revision,data FROM game_saves").fetchone(), (9, "private-save"))
            self.assertEqual(c.execute("SELECT object_key FROM object_cleanup").fetchall(), [("original",)])
        self.assertTrue(self.resource.exists())
        self.assertEqual(self.run_promotion(True)["status"], "already_promoted")

    def test_corrupt_object_does_not_replace_or_queue_source(self):
        self.resource.write_bytes(b"broken")
        with self.assertRaisesRegex(ValueError, "Corrupt runtime object"):
            self.run_promotion(True)
        with sqlite3.connect(self.db) as c:
            self.assertEqual(c.execute("SELECT object_key FROM files").fetchone()[0], "original")
            self.assertEqual(c.execute("SELECT count(*) FROM object_cleanup").fetchone()[0], 0)

    def test_share_prevents_retiring_source(self):
        with sqlite3.connect(self.db) as c:
            c.execute("INSERT INTO shares VALUES('source','galgame','siglus','Scene.pck')")
        with self.assertRaisesRegex(ValueError, "another game or share"):
            self.run_promotion(True)

    def test_stale_source_is_refused(self):
        with sqlite3.connect(self.db) as c:
            c.execute("UPDATE files SET etag='replaced'")
        with self.assertRaisesRegex(ValueError, "stale"):
            self.run_promotion(True)

    def test_kirikiri_galgame_share_survives_promotion(self):
        self.manifest["engine"] = "kirikiri2"
        self.manifest["resources"][0]["path"] = "dtcn.xp3"
        with sqlite3.connect(self.db) as c:
            c.execute("UPDATE games SET engine='kirikiri2',entry='dtcn.xp3'")
            c.execute("UPDATE game_runtimes SET manifest=?", (json.dumps(self.manifest),))
            c.execute("INSERT INTO shares VALUES('source','galgame','kirikiri2','dtcn.xp3')")
        self.assertEqual(self.run_promotion(True)["status"], "promoted")
        with sqlite3.connect(self.db) as c:
            self.assertEqual(c.execute("SELECT entry FROM shares").fetchone()[0], "dtcn.xp3")


if __name__ == "__main__":
    unittest.main()
