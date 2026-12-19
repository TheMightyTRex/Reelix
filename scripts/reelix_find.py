#!/usr/bin/env python3
"""reelix_find.py: a thin command-line client for finding audiobooks and radio in Reelix.

It holds no rules of its own: Reelix classifies and ranks the releases (one item or a pack, what
it covers, what is already in the library) and this script prints what the API says.

    outstanding {audiobooks,books,radio}     what is still wanted
    search QUERY --kind audiobook|radio      a free search of the indexers
    search --show ID | --series ID | --book-series ID | --author ID
                                             a whole show, radio series, book series or author
    status                                   the queue, with downloads waiting to be attached

Nothing is grabbed unless --grab N is given (N is the row number printed by search), and a pack is
grabbed only with --yes as well. Every grab says what it is (content_kind), so it goes to the right
download category and is imported on its own when it finishes.

The address comes from REELIX_URL and the API key from REELIX_API_KEY. The key is sent in the
x-api-key header only: it is never printed, logged, written to a file or put on the command line,
and error messages have it removed. Python standard library only.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request

TIMEOUT = 120


class Fail(Exception):
    """An error to print (already free of the key) before exiting with status 1."""


def redact(text: str, key: str | None) -> str:
    """The text with the key (and its URL-encoded form) replaced."""
    if key:
        for k in {key, urllib.parse.quote(key, safe="")}:
            text = text.replace(k, "[key removed]")
    return text


class Client:
    def __init__(self, base: str, key: str):
        self.base = base.rstrip("/")
        self.key = key

    def call(self, method: str, path: str, query: dict | None = None, body: dict | None = None):
        url = f"{self.base}/api/v1{path}"
        if query:
            q = {k: v for k, v in query.items() if v is not None}
            if q:
                url += "?" + urllib.parse.urlencode(q)
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(url, data=data, method=method)
        req.add_header("x-api-key", self.key)
        req.add_header("accept", "application/json")
        if data is not None:
            req.add_header("content-type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=TIMEOUT) as r:
                raw = r.read()
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", "replace")
            try:
                detail = json.loads(detail).get("message", detail)
            except (ValueError, AttributeError):
                pass
            raise Fail(redact(f"{method} {path}: {e.code} {detail}", self.key)) from None
        except (urllib.error.URLError, OSError) as e:
            raise Fail(redact(f"{method} {path}: {e}", self.key)) from None
        return json.loads(raw) if raw else None


def size_text(n) -> str:
    if not n:
        return "?"
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if n < 1024 or unit == "TB":
            return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1024
    return "?"


def pack_text(r: dict) -> str:
    p = r.get("pack") or {}
    scope = p.get("scope", "single")
    if scope == "single":
        return "one item"
    parts = [scope]
    if p.get("from") is not None and p.get("to") is not None:
        parts.append(f"{p['from']}-{p['to']}")
    if p.get("count"):
        parts.append(f"{p['count']} items")
    return "pack: " + " ".join(parts)


def print_releases(rows: list, out) -> None:
    if not rows:
        print("No releases found.", file=out)
        return
    for n, r in enumerate(rows, 1):
        verdict = "ok" if r.get("accepted", True) else "rejected"
        print(f"{n:>3}. {r.get('title', '')}", file=out)
        line = f"     {pack_text(r)}; {size_text(r.get('size'))}; {r.get('indexer', '')}; {verdict}"
        if r.get("covers") is not None and "rank" in r:
            line += f"; covers {len(r.get('covers') or [])}, already have {len(r.get('already_have') or [])}"
        print(line, file=out)
        for why in r.get("rejections") or []:
            print(f"     - {why.get('reason') if isinstance(why, dict) else why}", file=out)
        if r.get("unmapped"):
            print(f"     names what is not listed: {', '.join(r['unmapped'])}", file=out)


def outstanding(c: Client, what: str, out) -> int:
    if what == "radio":
        shows = c.call("GET", "/radio/shows", {"page_size": 0}) or {}
        items = shows.get("items", shows if isinstance(shows, list) else [])
        def wanted(s):
            return (s.get("statistics") or {}).get("wanted_count") or 0

        rows = [s for s in items if wanted(s)]
        for s in sorted(rows, key=lambda s: -wanted(s)):
            print(f"{wanted(s):>5}  {s['title']} (show {s['id']})", file=out)
        print(f"{sum(wanted(s) for s in rows)} episodes wanted in {len(rows)} shows", file=out)
        return 0
    fmt = "audiobook" if what == "audiobooks" else "ebook"
    page, total, shown = 1, None, 0
    while total is None or shown < total:
        r = c.call("GET", "/books/wanted", {"format": fmt, "page": page, "page_size": 200}) or {}
        items = r.get("items", [])
        total = r.get("total", len(items))
        for b in items:
            print(f"  {b.get('author_name', '')} - {b.get('title', '')} (book {b.get('id')})", file=out)
        shown += len(items)
        if not items:
            break
        page += 1
    print(f"{shown} {what} wanted", file=out)
    return 0


def search(c: Client, a, out) -> int:
    scoped = [("show", "/radio/shows/{}/releases", "radio"), ("series", "/radio/series/{}/releases", "radio"),
              ("book_series", "/bookseries/{}/releases", "audiobook"), ("author", "/authors/{}/releases", "audiobook")]
    rows, kind = None, a.kind
    for attr, path, k in scoped:
        target = getattr(a, attr)
        if target is not None:
            rows, kind = c.call("GET", path.format(int(target))) or [], k
            break
    if rows is None:
        if not a.query:
            raise Fail("give a search text, or --show, --series, --book-series or --author")
        if not kind:
            raise Fail("say what to search for with --kind audiobook or --kind radio")
        resp = c.call("GET", "/indexers/search", {"q": a.query, "kind": kind}) or {}
        rows = resp.get("releases", [])
        for i in resp.get("indexers", []):
            if i.get("error"):
                print(f"note: {i.get('name')}: {i['error']}", file=out)
    print_releases(rows, out)
    if a.grab is None:
        print("Dry run: nothing grabbed (add --grab N to grab row N).", file=out)
        return 0
    if not 1 <= a.grab <= len(rows):
        raise Fail(f"--grab must be between 1 and {len(rows)}")
    r = rows[a.grab - 1]
    if (r.get("pack") or {}).get("scope", "single") != "single" and not a.yes:
        raise Fail("that release is a pack: add --yes to grab it")
    body = {"guid": r["guid"], "indexer_id": r["indexer_id"], "content_kind": kind}
    if "rank" not in r:
        # A free search result is not cached by Reelix: send its link (a raw grab).
        body["download_url"] = r.get("magnet_url") or r.get("download_url")
        body["title"] = r.get("title")
        body["categories"] = r.get("categories") or []
    if not r.get("accepted", True):
        body["force"] = True
    g = c.call("POST", "/releases/grab", body=body) or {}
    print(f"Grabbed into {g.get('download_client', '?')} (queue item {g.get('queue_id', '?')}).", file=out)
    return 0


def status(c: Client, out) -> int:
    q = c.call("GET", "/queue", {"page_size": 500}) or {}
    items = q.get("items", [])
    waiting = [i for i in items if i.get("state") == "import_pending"]
    for i in items:
        pct = f"{float(i.get('progress') or 0):.0f}%"
        print(f"{i.get('id'):>6}  {i.get('state', ''):<15} {pct:>5}  {i.get('title', '')}", file=out)
        for m in (i.get("messages") or [])[:3]:
            print(f"        {m}", file=out)
    print(f"{len(items)} in the queue, {len(waiting)} waiting to be attached", file=out)
    return 0


def parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="Find audiobooks and radio with Reelix (dry run unless --grab).")
    sub = p.add_subparsers(dest="cmd", required=True)
    o = sub.add_parser("outstanding", help="what is still wanted")
    o.add_argument("what", choices=["audiobooks", "books", "radio"])
    s = sub.add_parser("search", help="search the indexers, or a whole show, series or author")
    s.add_argument("query", nargs="?")
    s.add_argument("--kind", choices=["audiobook", "radio"])
    s.add_argument("--show", type=int, help="radio show id (the whole show)")
    s.add_argument("--series", type=int, help="radio series id")
    s.add_argument("--book-series", dest="book_series", type=int, help="book series id")
    s.add_argument("--author", type=int, help="author id (audiobooks)")
    s.add_argument("--grab", type=int, metavar="N", help="grab row N of the results")
    s.add_argument("--yes", action="store_true", help="needed to grab a pack")
    sub.add_parser("status", help="the queue")
    return p


def main(argv=None, out=sys.stdout, err=sys.stderr, env=None) -> int:
    env = os.environ if env is None else env
    a = parser().parse_args(argv)
    key = env.get("REELIX_API_KEY", "").strip()
    try:
        base = env.get("REELIX_URL", "").strip()
        if not base:
            raise Fail("set REELIX_URL to Reelix's address, for example http://localhost:7979")
        if not key:
            raise Fail("set REELIX_API_KEY (Reelix, Settings, General, API key)")
        c = Client(base, key)
        if a.cmd == "outstanding":
            return outstanding(c, a.what, out)
        if a.cmd == "search":
            return search(c, a, out)
        return status(c, out)
    except Fail as e:
        print(f"reelix_find: {redact(str(e), key)}", file=err)
        return 1


if __name__ == "__main__":
    sys.exit(main())
