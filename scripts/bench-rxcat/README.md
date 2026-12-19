# Bench: audiobook and radio categories and packs (bench-rxcat)

A repeatable bench with throwaway containers only: Reelix built from this worktree (the Lite image
with the binary swapped) and the stand-ins in `fakes.py`, on their own Docker network. No live data,
no real indexer and no real download client. Run builds through the heavy-job wrapper.

```sh
python3 -I scripts/bench-rxcat/fakes.py --selftest      # the stand-ins on their own, in seconds
python3 scripts/bench-rxcat/run_bench.py build          # cargo build of reelix-server (heavy)
python3 scripts/bench-rxcat/run_bench.py up             # network, containers, first-run set-up
python3 scripts/bench-rxcat/run_bench.py run            # configure and run every check
python3 scripts/bench-rxcat/run_bench.py contract --json   # the API contract checks only
python3 scripts/bench-rxcat/run_bench.py down           # remove containers and network
```

`run` prints each check, the memory of the Reelix container before and after (`docker stats`) and
exits with status 1 when a check fails. `contract --json` is the form a done-check step can call.

## What the stand-ins hold

| Stand-in | Holds |
|---|---|
| Newznab and Torznab | a complete-series radio pack in 8000, a book series box set in 3030, a video rip in 5030, a single episode in 3010, the same show's episode filed in 7020 |
| A failing indexer | 429 (Retry-After 1), then 500, then 503 |
| qBittorrent | records each add's category, answers 409 to the same torrent twice |
| SABnzbd | records the category; an unknown one falls back to Default (`*`), as the real one does |
| NZBGet | records the category and keeps unknown names, as the real one does |
| Podcast feed | the followed radio show, two series of four episodes |

## Help pictures to make at release

Made once, just before publishing, with at least three marked-up pictures per tier one topic.

1. Download apps form: the Audiobook and Radio category fields (advanced).
2. A radio show's releases: the complete-series pack with its Pack badge and "covers 8".
3. The same list with a refused video rip and its reason.
4. A book series' releases: a box set covering the books still missing.
5. The queue: a pack held at Import pending with "Filed 3 of 4; 1 held".
6. Content manual import: the held file, its reason and the episode chosen by hand.
7. Settings, packs: confirm, auto or off, and the rest days.
