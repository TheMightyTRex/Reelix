# Download categories for audiobooks and radio

Each download client has a category (a label in qBittorrent, Transmission, Deluge and rTorrent, a category in SABnzbd and NZBGet) for each kind of download. The client, not Reelix, decides which folder a category saves to, so a separate category is how audiobooks and radio get their own folders.

## The settings

Open Settings, Download clients, pick a client and choose **Show advanced**. Every field is optional.

| Setting | What it is for | When it is empty |
|---|---|---|
| Movie category and TV category | Films and series | Reelix's default names |
| `book_category` (Book category) | Ebooks | The movie category |
| `audiobook_category` (Audiobook category) | Audiobooks | The book category, then the movie category |
| `radio_category` (Radio category) | Radio episodes | The book category, then the movie category |
| `music_category` (Music category) | Music | The movie category |

Empty means what Reelix did before these two settings existed, so nothing changes until you fill them in and nothing needs to be migrated. An existing client keeps sending audiobooks and radio to its Book category.

Reelix only recognises a download as its own when the download sits in one of the categories above. When you set an audiobook or radio category, Reelix adds it to the list it watches; downloads already sitting in the Book category still finish and import.

### Watch-folder clients

The torrent and Usenet watch-folder clients have no categories. They have folders instead: **Audiobook watch folder** (`audiobook_folder`) and **Radio watch folder** (`radio_folder`) beside the Book and Music watch folders. Empty means the Book watch folder. Items found in them report the category `audiobooks` and `radio`.

### Soulseek

Soulseek (slskd) has no category. Reelix keeps track of which book or episode a download is for, so nothing is needed.

## Which category a grab uses

A grab for a book, an audiobook or a radio episode uses the category for its kind. A grab with no library item behind it (a raw grab from the indexer search page or from another program) used to go to the movie category. It can now say what it is:

- `content_kind` on `POST /api/v1/releases/grab`: `ebook`, `audiobook`, `radio` or `music`. `movie` and `series` are refused.
- Without it, Reelix works the kind out from `categories` (the indexer categories of the release, as listed in the search result) only when that is safe: category 3030 means audiobook, and any 7xxx category means ebook. 3000, 8000 and anything mixed give no answer, so the grab goes to the movie category as before.

Both fields are only used for a release that is not in the cached search results.

## Recommended folders

Put the categories' save paths under one mounted downloads volume, for example `/downloads/audiobooks`, `/downloads/radio` and `/downloads/books`. A remote path mapping belongs to a client host, so one mapping then covers every category.

## What happens when a category does not exist in the client

- qBittorrent: Reelix creates the category when it adds the torrent.
- SABnzbd and NZBGet: create the category in the client and set its folder there. A client that does not know the name may file the download in its default folder.

## Reading the categories over the API

`GET /api/v1/downloadclients/categories` needs the Manage library right (the admin-only `GET /api/v1/downloadclients` is unchanged) and returns no secrets, only category names:

```json
[
  {
    "id": 1,
    "name": "SABnzbd",
    "protocol": "usenet",
    "categories": { "movie": "movies", "tv": "tv", "book": "books", "audiobook": "audiobooks", "music": "", "radio": "radio" },
    "effective":  { "movie": "movies", "tv": "tv", "book": "books", "audiobook": "audiobooks", "music": "movies", "radio": "radio" }
  }
]
```

`categories` is what is set on the client (empty = unset). `effective` is what a grab of that kind sends after the fallbacks (empty = no category, the client's default). Only enabled clients are listed, by priority. A watch-folder client has empty `categories`, and its `effective` names are `books`, `audiobooks`, `radio` or `music` when the matching folder is set.

## A torrent that is already in qBittorrent

If qBittorrent answers that a torrent is already added (HTTP 409, or "Fails." on older versions), Reelix looks the torrent up by its hash. When it is there, Reelix moves it to the right category if that differs and tracks it, instead of failing the grab. When it is not there, the error is reported as before.
