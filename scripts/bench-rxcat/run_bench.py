#!/usr/bin/env python3
"""Repeatable bench for audiobook and radio categories and packs (bench-rxcat).

A throwaway Reelix container (bench-rxcat-reelix) and the stand-ins of fakes.py (bench-rxcat-fakes) on
their own Docker network, with no live data and no real indexer or download client. Reelix is the
binary built from this worktree, run in the published Lite image (only the binary is swapped).

    run_bench.py build      builds the Reelix binary (cargo, under the heavy-job wrapper)
    run_bench.py up         starts the network and both containers, sets Reelix up
    run_bench.py run        configures Reelix, runs every check, prints a summary (JSON with --json)
    run_bench.py contract   only the API contract checks (fast; what done-check runs)
    run_bench.py down       stops and removes the containers and the network

Checks: the radio and audiobook categories land per kind in qBittorrent, SABnzbd and NZBGet; a raw
grab with content_kind; free searches classify packs; a show search finds the complete-series pack in
8000 and refuses the video rip in 5000 and the episode filed under Books; grabbing the pack attaches
it to the episodes it covers; the same torrent twice is adopted (409); a failing indexer (429, 5xx)
is reported and not retried at once; memory of the Reelix container before and after.

Environment: BENCH_DIR (default /mnt/pool/build-cache/bench-rxcat), BENCH_TARGET (cargo target folder),
BENCH_IMAGE (default ghcr.io/themightytrex/reelix:lite), BENCH_PORT (default 17710). The test
credentials are random, kept in BENCH_DIR only (mode 600) and never printed.
"""

from __future__ import annotations

import json
import os
import secrets
import subprocess
import sys
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
B = os.environ.get("BENCH_DIR", "/mnt/pool/build-cache/bench-rxcat")
TARGET = os.environ.get("BENCH_TARGET", "/mnt/pool/build-cache/reelix-target-rxhist")
IMAGE = os.environ.get("BENCH_IMAGE", "ghcr.io/themightytrex/reelix:lite")
PORT = int(os.environ.get("BENCH_PORT", "17710"))
NET, REELIX, FAKES, FPORT = "bench-rxcat-net", "bench-rxcat-reelix", "bench-rxcat-fakes", 18990
FAKE = f"http://{FAKES}:{FPORT}"
sys.path.insert(0, HERE)
import fakes  # noqa: E402


def sh(*a, check=False):
    r = subprocess.run(a, capture_output=True, text=True)
    if check and r.returncode != 0:
        raise SystemExit(f"{' '.join(a[:3])}: {r.stderr.strip()[:300]}")
    return r


def url(path: str) -> str:
    return f"http://127.0.0.1:{PORT}/api/v1{path}"


class Api:
    def __init__(self, key: str):
        self.key = key

    def __call__(self, method: str, path: str, body=None, ok=(200, 201, 202, 204)):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(url(path), data=data, method=method,
                                     headers={"x-api-key": self.key, "content-type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                raw, code = r.read(), r.status
        except urllib.error.HTTPError as e:
            raw, code = e.read(), e.code
        val = json.loads(raw) if raw[:1] in (b"{", b"[") else raw.decode()
        if code not in ok:
            raise AssertionError(f"{method} {path}: {code} {str(val)[:300].replace(self.key, '[key]')}")
        return val


def fake(path: str):
    out = sh("docker", "exec", FAKES, "python3", "-c",
             f"import urllib.request;print(urllib.request.urlopen('http://127.0.0.1:{FPORT}{path}').read().decode())")
    return json.loads(out.stdout or "{}")


def memory_mib() -> float:
    r = sh("docker", "stats", "--no-stream", "--format", "{{.MemUsage}}", REELIX)
    v = r.stdout.split("/")[0].strip()
    n = float("".join(c for c in v if c.isdigit() or c == ".") or 0)
    return n / 1024 if v.endswith("KiB") else n * 1024 if v.endswith("GiB") else n


def build() -> None:
    cmd = ["/mnt/pool/build-cache/heavy-run-wt2", "/mnt/pool/Claude/reelix/tools/cargo-capped.sh",
           "cargo build --locked -p reelix-server"]
    env = dict(os.environ, SRC=REPO, TARGET=TARGET, HEAVY_LOCK_HELD="1", JOBS="3")
    raise SystemExit(subprocess.run(cmd, env=env).returncode)


def up() -> None:
    binary = f"{TARGET}/debug/reelix"
    if not os.path.exists(binary):
        raise SystemExit(f"no Reelix binary at {binary}: run `run_bench.py build` first")
    # A fresh configuration folder for each run (older ones stay in the bench folder).
    conf = f"{B}/config-{time.strftime('%Y%m%d-%H%M%S')}"
    os.makedirs(f"{conf}/radio", exist_ok=True)
    cred = f"{B}/test-credentials.json"
    if not os.path.exists(cred):
        with open(cred, "w") as f:
            json.dump({"user": "bench", "pass": secrets.token_urlsafe(18)}, f)
        os.chmod(cred, 0o600)
    sh("docker", "network", "create", "--internal", NET)
    # The Reelix port is published on the loopback only; the network itself has no way out.
    sh("docker", "network", "create", f"{NET}-front")
    sh("docker", "run", "-d", "--name", FAKES, "--network", NET, "--memory", "128m", "--read-only",
       "-v", f"{HERE}/fakes.py:/fakes.py:ro", "python:3.12-slim", "python3", "-I", "/fakes.py", "--port", str(FPORT), check=True)
    sh("docker", "run", "-d", "--name", REELIX, "--network", f"{NET}-front", "-p", f"127.0.0.1:{PORT}:7700",
       "--memory", "512m", "-e", "PUID=1000", "-e", "PGID=1000", "-v", f"{conf}:/config",
       "-v", f"{binary}:/app/reelix:ro", IMAGE, check=True)
    sh("docker", "network", "connect", NET, REELIX, check=True)
    for _ in range(90):
        try:
            urllib.request.urlopen(url("/setup"), timeout=3).read()
            break
        except Exception:
            time.sleep(2)
    c = json.load(open(cred))
    tok_file = f"{conf}/setup-token"
    tok = open(tok_file).read().strip() if os.path.exists(tok_file) else None
    st = json.load(urllib.request.urlopen(url("/setup")))
    if st.get("setup_required", not st.get("complete", False)) or st.get("needs_setup"):
        req = urllib.request.Request(url("/setup"), method="POST", headers={"content-type": "application/json"},
                                     data=json.dumps({"username": c["user"], "password": c["pass"], "setup_token": tok}).encode())
        urllib.request.urlopen(req, timeout=30).read()
    req = urllib.request.Request(url("/auth/login"), method="POST",
                                 headers={"content-type": "application/json", "x-reelix-request": "1"},
                                 data=json.dumps({"username": c["user"], "password": c["pass"]}).encode())
    r = urllib.request.urlopen(req, timeout=30)
    cookie = "; ".join(x.split(";")[0] for x in r.headers.get_all("Set-Cookie") or [])
    req = urllib.request.Request(url("/auth/apikeys"), method="POST",
                                 headers={"content-type": "application/json", "cookie": cookie, "x-reelix-request": "1"},
                                 data=json.dumps({"name": "bench"}).encode())
    k = json.load(urllib.request.urlopen(req, timeout=30))
    with open(f"{B}/api-key", "w") as f:
        f.write(k.get("key") or k.get("api_key") or "")
    os.chmod(f"{B}/api-key", 0o600)
    print("bench up; API key kept in the bench folder (not shown)")


def down() -> None:
    for c in (REELIX, FAKES):
        sh("docker", "rm", "-f", c)
    for n in (NET, f"{NET}-front"):
        sh("docker", "network", "rm", n)
    print("bench down (the bench folder is kept; remove it by hand)")


def configure(api: Api) -> dict:
    api("PUT", "/settings/indexers", dict(api("GET", "/settings/indexers"), allow_private_addresses=True))
    ids = {}
    for impl, name, path in [("newznab", "Bench Newznab", "/newznab"), ("torznab", "Bench Torznab", "/torznab"),
                             ("newznab", "Bench Flaky", "/flaky")]:
        ids[name] = api("POST", "/indexers", {
            "implementation": impl, "name": name, "enabled": True,
            "settings": {"base_url": FAKE + path, "api_path": "/api", "api_key": "bench",
                         "enable_rss": False, "enable_automatic_search": True, "enable_interactive_search": True},
        })["id"]
    cats = {"movie_category": "movies", "tv_category": "tv", "book_category": "books",
            "audiobook_category": "audiobooks", "radio_category": "radio"}
    host = FAKE.split("//")[1].split(":")[0]
    for impl, name, extra in [
        ("qbittorrent", "Bench qBittorrent", {"url_base": "/qbit", "username": "bench", "password": "bench"}),
        ("sabnzbd", "Bench SABnzbd", {"url_base": "/sab", "api_key": "bench"}),
        ("nzbget", "Bench NZBGet", {"url_base": "/nzbget", "username": "bench", "password": "bench"}),
    ]:
        ids[name] = api("POST", "/downloadclients", {
            "implementation": impl, "name": name, "enabled": True, "priority": 1,
            "settings": dict({"host": host, "port": FPORT, "use_ssl": False}, **cats, **extra),
        })["id"]
    if not api("GET", "/radio/rootfolders"):
        api("POST", "/radio/rootfolders", {"path": "/config/radio", "kind": "radio"})
    api("PUT", "/radio/settings", dict(api("GET", "/radio/settings"), library_folder="/config/radio"))
    show = api("POST", "/radio/shows", {"link": f"{FAKE}/feed/{fakes.SHOW.replace(' ', '%20')}",
                                        "follow": "all", "monitored": True})
    ids["show"] = show["id"]
    return ids


def checks(api: Api, ids: dict) -> list:
    results = []

    def check(name, ok, detail=""):
        results.append({"check": name, "ok": bool(ok), "detail": str(detail)[:200]})

    r = api("GET", "/indexers/search?q=Bench%20Radio%20Comedy&kind=radio")
    packs = [x for x in r["releases"] if (x.get("pack") or {}).get("scope") not in (None, "single")]
    check("free radio search classifies packs", packs, [x["title"] for x in packs])
    flaky = [i for i in r["indexers"] if i["name"] == "Bench Flaky"]
    check("a failing indexer is reported", flaky and flaky[0].get("error"), flaky)
    r2 = api("GET", "/indexers/search?q=Bench%20Radio%20Comedy&kind=radio")
    flaky2 = [i for i in r2["indexers"] if i["name"] == "Bench Flaky"]
    check("a failing indexer is not asked again at once", not flaky2 or "back" in str(flaky2[0].get("error", "")).lower()
          or fake("/_recorded")["flaky"] <= 2, flaky2)

    rows = api("GET", f"/radio/shows/{ids['show']}/releases")
    by = {x["title"]: x for x in rows}
    pack = by.get(fakes.RELEASES[0][0], {})
    check("the complete-series pack in 8000 is accepted", pack.get("accepted"), pack.get("rejections"))
    check("the pack covers the wanted episodes", len(pack.get("covers", [])) == 8, pack.get("covers"))
    rip = by.get(fakes.RELEASES[2][0], {})
    check("the video rip is refused", rip and not rip.get("accepted"), rip.get("rejections"))
    books = by.get(fakes.RELEASES[4][0], {})
    check("the episode filed under Books is refused", books and not books.get("accepted"), books.get("rejections"))

    fake("/_reset")
    try:
        g = api("POST", "/releases/grab", {"guid": pack.get("guid"), "indexer_id": pack.get("indexer_id")})
    except AssertionError as e:
        g = {"error": str(e)}
    queue = api("GET", "/queue?page_size=50")["items"]
    rec = fake("/_recorded")
    sent = rec["qbit"] + rec["sab"] + rec["nzbget"]
    check("the pack goes to the radio category", sent and sent[-1]["category"] == "radio", sent or g)
    check("the pack is in the queue", any(q["id"] == g.get("queue_id") for q in queue), g)

    fake("/_reset")
    box = [x for x in api("GET", "/indexers/search?q=Bench%20Saga&kind=audiobook")["releases"]
           if "Box Set" in x["title"]]
    if box and box[0].get("download_url"):
        try:
            api("POST", "/releases/grab", {"guid": box[0]["guid"] + "-raw", "indexer_id": box[0]["indexer_id"],
                                           "download_url": box[0]["download_url"], "title": box[0]["title"],
                                           "content_kind": "audiobook", "download_client_id": ids["Bench SABnzbd"]})
        except AssertionError as e:
            check("a raw audiobook grab is sent", False, e)
        rec = fake("/_recorded")
        check("a raw audiobook grab goes to the audiobook category", rec["sab"] and rec["sab"][-1]["category"] == "audiobooks", rec["sab"])
        check("SABnzbd keeps an unknown category as Default (as the real one)", rec["sab"] and rec["sab"][-1]["kept"] == "*", rec["sab"])
    else:
        check("the box set is listed by the Newznab stand-in", False, box)

    fake("/_reset")
    magnet = f"magnet:?xt=urn:btih:{fakes.info_hash(1)}"
    for _ in range(2):
        api("POST", "/releases/grab", {"guid": "bench-409", "indexer_id": ids["Bench Torznab"], "download_url": magnet,
                                       "title": "Bench 409", "content_kind": "radio",
                                       "download_client_id": ids["Bench qBittorrent"]}, ok=(200, 201, 202, 400, 409, 503))
    rec = fake("/_recorded")
    check("qBittorrent's 409 is adopted, not failed", [r["duplicate"] for r in rec["qbit"]] == [False, True], rec["qbit"])
    return results


def contract(api: Api) -> list:
    results = []

    def check(name, ok, detail=""):
        results.append({"check": name, "ok": bool(ok), "detail": str(detail)[:200]})

    for path in ["/settings/packs", "/downloadclients/categories"]:
        try:
            api("GET", path)
            check(f"GET {path}", True)
        except AssertionError as e:
            check(f"GET {path}", False, e)
    for path, codes in [("/radio/shows/999999/releases", (404,)), ("/radio/series/999999/releases", (404,)),
                        ("/bookseries/999999/releases", (404, 503)), ("/authors/999999/releases", (404, 503)),
                        ("/manualimport/content?queue_id=999999", (404,)),
                        ("/indexers/search?q=x&kind=radio", (200,)), ("/indexers/search?q=x&kind=audiobook", (200,))]:
        try:
            api("GET", path, ok=codes)
            check(f"GET {path}", True)
        except AssertionError as e:
            check(f"GET {path}", False, e)
    try:
        api("POST", "/queue/999999/attach", {"kind": "radio"}, ok=(404,))
        check("POST /queue/{id}/attach", True)
    except AssertionError as e:
        check("POST /queue/{id}/attach", False, e)
    try:
        api("POST", "/command", {"name": "ScanRadioLibrary"}, ok=(202,))
        check("POST /command ScanRadioLibrary", True)
    except AssertionError as e:
        check("POST /command ScanRadioLibrary", False, e)
    return results


def report(results: list, extra: dict, as_json: bool) -> int:
    failed = [r for r in results if not r["ok"]]
    if as_json:
        print(json.dumps({"results": results, **extra}, indent=1))
    else:
        for r in results:
            print(f"{'pass' if r['ok'] else 'FAIL'}  {r['check']}" + ("" if r["ok"] else f"  ({r['detail']})"))
        for k, v in extra.items():
            print(f"{k}: {v}")
        print(f"{len(results) - len(failed)} of {len(results)} checks passed")
    return 1 if failed else 0


def main() -> int:
    what = sys.argv[1] if len(sys.argv) > 1 else "run"
    as_json = "--json" in sys.argv
    if what == "build":
        build()
    if what == "up":
        up()
        return 0
    if what == "down":
        down()
        return 0
    key = open(f"{B}/api-key").read().strip()
    api = Api(key)
    if what == "contract":
        return report(contract(api), {}, as_json)
    before = memory_mib()
    ids = configure(api)
    results = checks(api, ids) + contract(api)
    after = memory_mib()
    return report(results, {"memory_mib_before": round(before, 1), "memory_mib_after": round(after, 1)}, as_json)


if __name__ == "__main__":
    sys.exit(main())
