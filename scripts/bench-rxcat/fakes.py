#!/usr/bin/env python3
"""Stand-ins for the audiobook and radio bench (bench-rxcat): indexers, download clients and a podcast
feed, on one port, standard library only. Nothing here talks to a real indexer or download client.

Paths
  /newznab/api, /torznab/api   Newznab and Torznab feeds: a complete-series radio pack in 8000 (Other),
                               a book series box set in 3030, a video rip in 5030 (TV), a single episode
                               in 3010 and the same show's episode mislabelled in 7020 (Books)
  /flaky/api                   answers 429 (Retry-After 1), then 500, then 503, again and again
  /get/<n>.nzb, /get/<n>.torrent
                               what the Newznab feed links to (an NZB; a tiny torrent)
  /qbit/api/v2/...             qBittorrent: records the category of each add, answers 409 to the same
                               torrent twice
  /sab/api                     SABnzbd: records the category of each add; an unknown category falls back
                               to `*` as the real one does
  /nzbget/jsonrpc              NZBGet: records the category of each append and keeps unknown names
  /feed/<show>                 a podcast feed for the radio show the bench follows
  /_recorded, /_reset          what each stand-in received (JSON), and a reset

Run: python3 fakes.py [--port 18990]     Self-test: python3 -I fakes.py --selftest
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SHOW = "Bench Radio Comedy"
SERIES = [["Alpha", "Bravo", "Charlie", "Delta"], ["Echo", "Foxtrot", "Golf", "Hotel"]]
AUTHOR, SAGA = "Bench Author", "Bench Saga"

# (title, category, size in bytes)
RELEASES = [
    (f"{SHOW} Complete Series 1-2 MP3", 8000, 400 * 1024 * 1024),
    (f"{AUTHOR} - {SAGA} Box Set (Books 1-3) M4B", 3030, 1500 * 1024 * 1024),
    (f"{SHOW} S01E01 720p WEB-DL x264", 5030, 700 * 1024 * 1024),
    (f"{SHOW} S01E02 MP3", 3010, 30 * 1024 * 1024),
    (f"{SHOW} S01E03 MP3", 7020, 30 * 1024 * 1024),
]
SAB_CATEGORIES = ["*", "movies", "tv", "books", "audio"]

LOCK = threading.Lock()
STATE: dict = {}


def reset() -> None:
    with LOCK:
        STATE.clear()
        STATE.update({"indexer": [], "flaky": 0, "qbit": [], "qbit_categories": {}, "sab": [], "nzbget": [], "torrents": {}})


reset()


def info_hash(n: int) -> str:
    return hashlib.sha1(f"bench-rxcat-{n}".encode()).hexdigest()


def caps() -> str:
    cats = "".join(
        f'<category id="{p}" name="{name}">'
        + "".join(f'<subcat id="{s}" name="{sn}"/>' for s, sn in subs)
        + "</category>"
        for p, name, subs in [
            (2000, "Movies", []),
            (3000, "Audio", [(3010, "MP3"), (3030, "Audiobook"), (3050, "Other")]),
            (5000, "TV", [(5030, "SD")]),
            (7000, "Books", [(7020, "EBook")]),
            (8000, "Other", []),
        ]
    )
    return (
        '<?xml version="1.0" encoding="UTF-8"?><caps><limits max="100" default="100"/><searching>'
        '<search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,season,ep"/>'
        '<book-search available="yes" supportedParams="q,author,title"/>'
        '<audio-search available="yes" supportedParams="q,artist,album"/></searching>'
        f"<categories>{cats}</categories></caps>"
    )


def feed(base: str, torznab: bool) -> str:
    ns = "torznab" if torznab else "newznab"
    items = []
    for n, (title, cat, size) in enumerate(RELEASES, 1):
        h = info_hash(n)
        link = f"magnet:?xt=urn:btih:{h}&amp;dn={urllib.parse.quote(title)}" if torznab else f"{base}/get/{n}.nzb"
        attrs = f'<{ns}:attr name="category" value="{cat}"/><{ns}:attr name="size" value="{size}"/>'
        if torznab:
            attrs += f'<{ns}:attr name="seeders" value="{10 * n}"/><{ns}:attr name="infohash" value="{h}"/>'
        items.append(
            f"<item><title>{title}</title><guid>bench-{ns}-{n}</guid><link>{link}</link>"
            f"<pubDate>Mon, 01 Dec 2026 10:00:00 +0000</pubDate><size>{size}</size>"
            f'<enclosure url="{link}" length="{size}" type="application/x-{"bittorrent" if torznab else "nzb"}"/>'
            f"<category>{cat}</category>{attrs}</item>"
        )
    return (
        f'<?xml version="1.0" encoding="UTF-8"?><rss version="2.0" xmlns:{ns}="http://{ns}.com/schemas/2015/feed">'
        f"<channel><title>bench</title>{''.join(items)}</channel></rss>"
    )


def podcast(show: str) -> str:
    items, n = [], 0
    for s, eps in enumerate(SERIES, 1):
        for e, t in enumerate(eps, 1):
            n += 1
            items.append(
                f"<item><guid>{show}-{s}-{e}</guid><title>{t}</title>"
                f"<pubDate>Mon, {n:02d} Jan 2018 10:00:00 +0000</pubDate>"
                f"<itunes:season>{s}</itunes:season><itunes:episode>{e}</itunes:episode></item>"
            )
    return (
        '<?xml version="1.0"?><rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">'
        f"<channel><title>{show}</title><description>bench</description>{''.join(items)}</channel></rss>"
    )


def multipart_fields(body: bytes, ctype: str) -> dict:
    m = re.search(r"boundary=([^;]+)", ctype or "")
    out: dict = {}
    if not m:
        return dict(urllib.parse.parse_qsl(body.decode("utf-8", "replace")))
    for part in body.split(b"--" + m.group(1).strip('"').encode()):
        head, _, value = part.partition(b"\r\n\r\n")
        name = re.search(rb'name="([^"]+)"', head)
        if name:
            out[name.group(1).decode()] = value.rstrip(b"\r\n-")
    return out


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, code: int, body, ctype: str = "application/json", headers: dict | None = None) -> None:
        data = body if isinstance(body, bytes) else (body if isinstance(body, str) else json.dumps(body)).encode()
        self.send_response(code)
        self.send_header("content-type", ctype)
        self.send_header("content-length", str(len(data)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def body(self) -> bytes:
        n = int(self.headers.get("content-length") or 0)
        return self.rfile.read(n) if n else b""

    def do_GET(self):
        self.route("GET", b"")

    def do_POST(self):
        self.route("POST", self.body())

    def route(self, method: str, body: bytes) -> None:
        u = urllib.parse.urlparse(self.path)
        q = dict(urllib.parse.parse_qsl(u.query))
        p = u.path
        base = f"http://{self.headers.get('host', 'localhost')}"
        if p == "/_recorded":
            with LOCK:
                return self.send(200, STATE)
        if p == "/_reset":
            reset()
            return self.send(200, {"ok": True})
        if p in ("/newznab/api", "/torznab/api"):
            if q.get("t") == "caps":
                return self.send(200, caps(), "application/xml")
            with LOCK:
                STATE["indexer"].append({"path": p, "t": q.get("t"), "q": q.get("q"), "cat": q.get("cat")})
            return self.send(200, feed(base, p.startswith("/torznab")), "application/rss+xml")
        if p == "/flaky/api":
            if q.get("t") == "caps":
                return self.send(200, caps(), "application/xml")
            with LOCK:
                STATE["flaky"] += 1
                n = STATE["flaky"]
            code = [429, 500, 503][(n - 1) % 3]
            return self.send(code, {"error": "bench"}, headers={"Retry-After": "1"} if code == 429 else None)
        m = re.fullmatch(r"/get/(\d+)\.(nzb|torrent)", p)
        if m:
            n = int(m.group(1))
            nzb = (
                '<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'
                f'<file poster="bench" date="1" subject="bench {n} yEnc (1/1)"><groups><group>a.b</group></groups>'
                f'<segments><segment bytes="100" number="1">bench-{n}@bench</segment></segments></file></nzb>'
            )
            return self.send(200, nzb, "application/x-nzb")
        if p.startswith("/qbit/api/v2/"):
            return self.qbit(p[len("/qbit/api/v2/"):], q, body)
        if p == "/sab/api":
            return self.sab(q, body)
        if p == "/nzbget/jsonrpc" or p.endswith("/jsonrpc"):
            return self.nzbget(body)
        m = re.fullmatch(r"/feed/(.+)", p)
        if m:
            return self.send(200, podcast(urllib.parse.unquote(m.group(1))), "application/rss+xml")
        return self.send(404, {"error": f"no stand-in for {p}"})

    # ---- qBittorrent
    def qbit(self, path: str, q: dict, body: bytes) -> None:
        form = multipart_fields(body, self.headers.get("content-type", ""))
        if path == "auth/login":
            return self.send(200, "Ok.", "text/plain", {"Set-Cookie": "SID=bench; path=/"})
        if path == "app/version":
            return self.send(200, "v5.0.0", "text/plain")
        if path == "app/webapiVersion":
            return self.send(200, "2.11.0", "text/plain")
        if path == "app/preferences":
            return self.send(200, {"save_path": "/downloads/", "max_ratio_enabled": False, "queueing_enabled": True})
        if path == "torrents/categories":
            with LOCK:
                return self.send(200, STATE["qbit_categories"])
        if path in ("torrents/createCategory", "torrents/editCategory"):
            name = form.get("category", b"")
            name = name.decode() if isinstance(name, bytes) else name
            with LOCK:
                STATE["qbit_categories"][name] = {"name": name, "savePath": ""}
            return self.send(200, "", "text/plain")
        if path == "torrents/add":
            cat = form.get("category", b"")
            cat = cat.decode() if isinstance(cat, bytes) else cat
            urls = form.get("urls", b"")
            urls = urls.decode() if isinstance(urls, bytes) else urls
            m = re.search(r"btih:([0-9a-fA-F]{40})", urls)
            raw = form.get("torrents", b"")
            h = m.group(1).lower() if m else hashlib.sha1(raw if isinstance(raw, bytes) else raw.encode()).hexdigest()
            with LOCK:
                dup = h in STATE["torrents"]
                STATE["qbit"].append({"category": cat, "hash": h, "duplicate": dup})
                if not dup:
                    STATE["torrents"][h] = {"hash": h, "name": f"bench {h[:6]}", "category": cat, "state": "downloading",
                                            "progress": 0.1, "size": 1, "save_path": "/downloads/", "content_path": f"/downloads/{h[:6]}"}
            if dup:
                return self.send(409, "Torrent already exists", "text/plain")
            return self.send(200, "Ok.", "text/plain")
        if path == "torrents/info":
            with LOCK:
                rows = [t for t in STATE["torrents"].values()
                        if not q.get("category") or t["category"] == q["category"]]
                if q.get("hashes"):
                    rows = [t for t in rows if t["hash"] in q["hashes"].split("|")]
            return self.send(200, rows)
        if path == "torrents/setCategory":
            return self.send(200, "", "text/plain")
        return self.send(200, "", "text/plain")

    # ---- SABnzbd
    def sab(self, q: dict, body: bytes) -> None:
        form = multipart_fields(body, self.headers.get("content-type", "")) if body else {}
        mode = q.get("mode") or (form.get("mode", b"").decode() if isinstance(form.get("mode"), bytes) else form.get("mode"))
        if mode == "version":
            return self.send(200, {"version": "4.4.0"})
        if mode == "get_cats":
            return self.send(200, {"categories": SAB_CATEGORIES})
        if mode == "get_config":
            cats = [{"name": c, "dir": "" if c == "*" else c} for c in SAB_CATEGORIES]
            return self.send(200, {"config": {"misc": {"complete_dir": "/downloads/complete"}, "categories": cats}})
        if mode in ("addfile", "addurl", "addlocalfile"):
            cat = q.get("cat") or (form.get("cat", b"").decode() if isinstance(form.get("cat"), bytes) else form.get("cat")) or ""
            with LOCK:
                n = len(STATE["sab"]) + 1
                STATE["sab"].append({"category": cat, "kept": cat if cat in SAB_CATEGORIES else "*"})
            return self.send(200, {"status": True, "nzo_ids": [f"SABnzbd_nzo_bench{n}"]})
        if mode == "queue":
            return self.send(200, {"queue": {"slots": [], "paused": False}})
        if mode == "history":
            return self.send(200, {"history": {"slots": []}})
        if mode == "fullstatus":
            return self.send(200, {"status": {"completedir": "/downloads/complete"}})
        return self.send(200, {"status": True})

    # ---- NZBGet
    def nzbget(self, body: bytes) -> None:
        try:
            req = json.loads(body or b"{}")
        except ValueError:
            req = {}
        method, params = req.get("method"), req.get("params") or []
        result: object = True
        if method == "version":
            result = "24.0"
        elif method == "config":
            result = [{"Name": "MainDir", "Value": "/downloads"}, {"Name": "DestDir", "Value": "/downloads/completed"},
                      {"Name": "AppendCategoryDir", "Value": "yes"}]
        elif method == "append":
            cat = params[2] if len(params) > 2 and isinstance(params[2], str) else ""
            with LOCK:
                STATE["nzbget"].append({"category": cat})
                result = len(STATE["nzbget"])
        elif method in ("listgroups", "history"):
            result = []
        elif method == "status":
            result = {"DownloadPaused": False}
        return self.send(200, {"version": "1.1", "id": req.get("id"), "result": result})


def serve(port: int) -> ThreadingHTTPServer:
    srv = ThreadingHTTPServer(("0.0.0.0", port), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def selftest() -> None:
    import unittest
    import urllib.request

    class T(unittest.TestCase):
        @classmethod
        def setUpClass(cls):
            cls.srv = serve(0)
            cls.base = f"http://127.0.0.1:{cls.srv.server_address[1]}"

        @classmethod
        def tearDownClass(cls):
            cls.srv.shutdown()

        def get(self, path, data=None, headers=None):
            req = urllib.request.Request(self.base + path, data=data, headers=headers or {})
            try:
                with urllib.request.urlopen(req, timeout=5) as r:
                    return r.status, r.read().decode()
            except urllib.error.HTTPError as e:
                return e.code, e.read().decode()

        def test_feeds(self):
            reset()
            code, body = self.get("/newznab/api?t=search&q=x&cat=3010,8000")
            self.assertEqual(code, 200)
            self.assertIn("Complete Series 1-2", body)
            self.assertIn('value="8000"', body)
            self.assertIn("magnet:?xt=urn:btih:", self.get("/torznab/api?t=search&q=x")[1])
            rec = json.loads(self.get("/_recorded")[1])
            self.assertEqual(rec["indexer"][0]["cat"], "3010,8000")

        def test_flaky(self):
            reset()
            self.assertEqual([self.get("/flaky/api?t=search&q=x")[0] for _ in range(3)], [429, 500, 503])

        def test_clients_record_categories(self):
            reset()
            magnet = f"magnet:?xt=urn:btih:{info_hash(1)}"
            form = urllib.parse.urlencode({"urls": magnet, "category": "radio"}).encode()
            ct = {"content-type": "application/x-www-form-urlencoded"}
            self.assertEqual(self.get("/qbit/api/v2/torrents/add", form, ct)[0], 200)
            self.assertEqual(self.get("/qbit/api/v2/torrents/add", form, ct)[0], 409)
            self.assertEqual(json.loads(self.get("/qbit/api/v2/torrents/info?category=radio")[1])[0]["category"], "radio")
            self.get("/sab/api?mode=addurl&cat=audiobooks&name=x&output=json")
            rpc = json.dumps({"method": "append", "params": ["a.nzb", "", "radio", 0]}).encode()
            self.get("/nzbget/jsonrpc", rpc, {"content-type": "application/json"})
            rec = json.loads(self.get("/_recorded")[1])
            self.assertEqual([r["category"] for r in rec["qbit"]], ["radio", "radio"])
            self.assertEqual(rec["qbit"][1]["duplicate"], True)
            self.assertEqual(rec["sab"][0], {"category": "audiobooks", "kept": "*"})
            self.assertEqual(rec["nzbget"][0]["category"], "radio")

        def test_podcast_feed(self):
            body = self.get("/feed/Bench%20Radio%20Comedy")[1]
            self.assertEqual(body.count("<item>"), 8)
            self.assertIn("<itunes:season>2</itunes:season>", body)

    import sys
    r = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    sys.exit(0 if r.wasSuccessful() else 1)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=18990)
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        selftest()
    srv = serve(a.port)
    print(f"bench-rxcat stand-ins on port {a.port}", flush=True)
    threading.Event().wait()
