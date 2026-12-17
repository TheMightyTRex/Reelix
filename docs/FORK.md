# This fork

This repository, TheMightyTRex/Reelix, is a fork of [demonzoned/Reelix](https://github.com/demonzoned/Reelix). It keeps upstream's code and adds fixes that are waiting in upstream pull requests. The fork is where Reelix Lite, the fork's Docker images and the parts that [Starboard](https://github.com/TheMightyTRex/starboard) needs are kept. A general fix goes to upstream as its own pull request. The Reelix screens keep upstream's design.

## Which Reelix to run

| | Where it is | What it is |
|---|---|---|
| Upstream release | `ghcr.io/demonzoned/reelix:latest`, and the release archives, installers and `install.sh` that the README describes | Upstream's own build. In-app update checks read upstream's releases |
| Full image from this fork | `ghcr.io/themightytrex/reelix:full` | Upstream's Dockerfile with this fork's fixes, including YouTube and Spotify downloads |
| Reelix Lite | `ghcr.io/themightytrex/reelix:lite` | A slimmer build for small servers, from the `fork/lite` branch. It has no direct downloads (YouTube and Spotify) and no `/api/docs` page. `docs/LITE.md` on the `fork/lite` branch says what differs and how it stays current |

The fork's images also have fixed tags that are never moved: `lite-0.8.7-trex.1` is the first fork build of Lite for Reelix 0.8.7, and `full-0.8.7-trex.1` is the same for the full image. The Lite workflow (`.github/workflows/lite.yml`) publishes them, and only when the owner starts it by hand.

## How Starboard uses Reelix

Starboard sets Reelix up for you over its API: the admin account, a key for Starboard, the library folders and the download apps. Its Basics install uses Reelix Lite. Its Full install and Everything installs use the full image. Settings, Your install in Starboard switches between them and keeps Reelix's settings folder. No Radarr, Sonarr or other \*arr apps are installed for a new setup.

## What the fork adds

Every change since upstream 0.8.7 is under Unreleased in [CHANGELOG.md](../CHANGELOG.md), for example subtitles, the Bazarr hub, books and audiobook details, the metadata languages, the stalled-download flag, AudioBookBay, books a series is missing, separate audiobook and radio download categories, the Readarr and Lidarr lookup, history and calendar routes, and the fixes for small servers. A fix that upstream takes is dropped from the fork when the fork next merges upstream.
