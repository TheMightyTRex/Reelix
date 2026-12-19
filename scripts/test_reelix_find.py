#!/usr/bin/env python3
"""Tests for reelix_find.py against a small stand-in for the Reelix API (standard library only).

Run with: python3 -I scripts/test_reelix_find.py
"""

from __future__ import annotations

import http.server
import io
import json
import os
import sys
import threading
import unittest
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import reelix_find  # noqa: E402

KEY = "s3cr3t-key-0123456789"

PACK = {
    "guid": "g-pack", "indexer_id": 3, "title": "Cabin Pressure Complete Series", "indexer": "Idx",
    "size": 900 * 1024 * 1024, "accepted": True, "rejections": [], "rank": 2,
    "pack": {"scope": "show", "from": None, "to": None, "count": None, "confidence": "high", "reason": "x"},
    "covers": [1, 2, 3], "already_have": [4], "unmapped": [],
}
SINGLE = {
    "guid": "g-one", "indexer_id": 3, "title": "Cabin Pressure S01E01", "indexer": "Idx", "size": 30_000_000,
    "accepted": False, "rejections": [{"reason": "Everything it holds is already in the library or the queue"}],
    "rank": 1, "pack": {"scope": "single"}, "covers": [], "already_have": [4], "unmapped": [],
}
RAW = {
    "guid": "g-raw", "indexer_id": 5, "title": "Old Harry's Game S01-S07", "indexer": "Other",
    "download_url": "https://indexer.example/get/1", "categories": [3030], "size": 1,
    "pack": {"scope": "range", "from": 1, "to": 7, "count": 7},
}


class Api(http.server.BaseHTTPRequestHandler):
    calls: list = []

    def log_message(self, *a):  # quiet
        pass

    def reply(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_any(self, method):
        u = urllib.parse.urlparse(self.path)
        n = int(self.headers.get("content-length") or 0)
        body = json.loads(self.rfile.read(n)) if n else None
        Api.calls.append((method, u.path, urllib.parse.parse_qs(u.query), body, self.headers.get("x-api-key")))
        if self.headers.get("x-api-key") != KEY:
            return self.reply(401, {"message": "bad key " + str(self.headers.get("x-api-key"))})
        p = u.path
        if p == "/api/v1/radio/shows/7/releases":
            return self.reply(200, [PACK, SINGLE])
        if p == "/api/v1/indexers/search":
            return self.reply(200, {"releases": [RAW], "indexers": [{"name": "Other", "error": None}]})
        if p == "/api/v1/releases/grab":
            return self.reply(200, {"queue_id": 11, "download_client": "qBit", "download_id": "h"})
        if p == "/api/v1/radio/shows":
            return self.reply(200, {"items": [{"id": 7, "title": "Cabin Pressure", "statistics": {"wanted_count": 3}},
                                              {"id": 8, "title": "Done", "statistics": {"wanted_count": 0}}], "total": 2})
        if p == "/api/v1/books/wanted":
            page = int(urllib.parse.parse_qs(u.query).get("page", ["1"])[0])
            items = [{"id": 1, "title": "Mort", "author_name": "Terry Pratchett"}] if page == 1 else []
            return self.reply(200, {"items": items, "total": 1})
        if p == "/api/v1/queue":
            return self.reply(200, {"items": [{"id": 11, "state": "import_pending", "progress": 100,
                                               "title": "Pack", "messages": ["Filed 3 of 4; 1 held"]}]})
        if p == "/api/v1/broken":
            return self.reply(500, {"message": f"upstream said apikey={KEY}"})
        return self.reply(404, {"message": "not found"})

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")


class FindTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Api)
        cls.url = f"http://127.0.0.1:{cls.srv.server_address[1]}"
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()

    def setUp(self):
        Api.calls.clear()

    def run_find(self, *argv, key=KEY, url=None):
        out, err = io.StringIO(), io.StringIO()
        env = {"REELIX_URL": self.url if url is None else url}
        if key is not None:
            env["REELIX_API_KEY"] = key
        code = reelix_find.main(list(argv), out=out, err=err, env=env)
        text = out.getvalue() + err.getvalue()
        self.assertNotIn(KEY, text, "the key must never be printed")
        return code, out.getvalue(), err.getvalue()

    def test_scope_search_is_a_dry_run(self):
        code, out, _ = self.run_find("search", "--show", "7")
        self.assertEqual(code, 0)
        self.assertIn("pack: show", out)
        self.assertIn("covers 3, already have 1", out)
        self.assertIn("Dry run", out)
        self.assertFalse([c for c in Api.calls if c[0] == "POST"])
        self.assertTrue(all(c[4] == KEY for c in Api.calls), "the key goes in the header")
        self.assertFalse([c for c in Api.calls if "apikey" in c[2]], "never in the address")

    def test_a_pack_needs_yes(self):
        code, _, err = self.run_find("search", "--show", "7", "--grab", "1")
        self.assertEqual(code, 1)
        self.assertIn("--yes", err)
        code, out, _ = self.run_find("search", "--show", "7", "--grab", "1", "--yes")
        self.assertEqual(code, 0, out)
        post = [c for c in Api.calls if c[0] == "POST"][0]
        self.assertEqual(post[3], {"guid": "g-pack", "indexer_id": 3, "content_kind": "radio"})

    def test_free_search_grabs_raw_with_its_kind(self):
        code, out, _ = self.run_find("search", "Old Harry's Game", "--kind", "radio", "--grab", "1", "--yes")
        self.assertEqual(code, 0, out)
        get = [c for c in Api.calls if c[1] == "/api/v1/indexers/search"][0]
        self.assertEqual(get[2]["kind"], ["radio"])
        post = [c for c in Api.calls if c[0] == "POST"][0][3]
        self.assertEqual(post["content_kind"], "radio")
        self.assertEqual(post["download_url"], RAW["download_url"])
        self.assertEqual(post["categories"], [3030])

    def test_free_search_needs_a_kind(self):
        code, _, err = self.run_find("search", "anything")
        self.assertEqual(code, 1)
        self.assertIn("--kind", err)

    def test_outstanding_and_status(self):
        code, out, _ = self.run_find("outstanding", "radio")
        self.assertEqual(code, 0)
        self.assertIn("3 episodes wanted in 1 shows", out)
        code, out, _ = self.run_find("outstanding", "audiobooks")
        self.assertIn("Terry Pratchett - Mort", out)
        wanted = [c for c in Api.calls if c[1] == "/api/v1/books/wanted"][0]
        self.assertEqual(wanted[2]["format"], ["audiobook"])
        code, out, _ = self.run_find("status")
        self.assertIn("1 waiting to be attached", out)

    def test_errors_never_show_the_key(self):
        c = reelix_find.Client(self.url, KEY)
        with self.assertRaises(reelix_find.Fail) as e:
            c.call("GET", "/broken")
        self.assertNotIn(KEY, str(e.exception))
        self.assertIn("[key removed]", str(e.exception))
        # A wrong key echoed back by the server is not printed either.
        code, _, err = self.run_find("status", key=KEY + "x")
        self.assertEqual(code, 1)
        self.assertNotIn(KEY, err)

    def test_missing_settings(self):
        code, _, err = self.run_find("status", key=None)
        self.assertEqual(code, 1)
        self.assertIn("REELIX_API_KEY", err)
        code, _, err = self.run_find("status", url="")
        self.assertIn("REELIX_URL", err)


if __name__ == "__main__":
    unittest.main()
