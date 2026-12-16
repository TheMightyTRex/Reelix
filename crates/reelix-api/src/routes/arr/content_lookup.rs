//! Readarr v1 and Lidarr v1 lookup, add and calendar: `GET /author/lookup`, `POST /author`,
//! `GET /artist/lookup`, `POST /artist` and `GET /calendar`, mapped onto Reelix's own books and
//! music services, in the record shape the real apps return. Lookup and add need the Manage
//! library permission, as the native routes do.

use std::collections::{BTreeSet, HashMap};

use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, NaiveDate, Utc};
use reelix_api_types::books::{
    AddAuthorRequest, AuthorDto, AuthorMonitor, BookDto, BookListQuery, NewBookMonitor,
};
use reelix_api_types::music::{
    AddArtistRequest, AlbumDto, AlbumListQuery, ArtistDto, ArtistMonitor, NewAlbumMonitor,
};
use reelix_core::ContentKind;
use serde::Deserialize;
use serde_json::{Value, json};

use super::content::{album_json, artist_json, author_json, book_json, books, music};
use super::radarr::parse_day;
use super::{Reply, authorize, created, images, ok, root_folder_id};
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub(super) fn readarr_routes() -> Router<AppState> {
    Router::new()
        .route("/author/lookup", get(author_lookup))
        .route("/author", post(add_author))
        .route("/calendar", get(book_calendar))
}

pub(super) fn lidarr_routes() -> Router<AppState> {
    Router::new()
        .route("/artist/lookup", get(artist_lookup))
        .route("/artist", post(add_artist))
        .route("/calendar", get(album_calendar))
}

const NEVER: &str = "0001-01-01T00:00:00Z";

#[derive(Debug, Default, Deserialize)]
struct TermQuery {
    term: Option<String>,
}

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------- lookup

/// Starboard and other clients ask for one author again with `readarr:<id>` (or `readarrid:`),
/// which the books service knows as `olid:`.
fn author_term(term: &str) -> String {
    let t = term.trim();
    for prefix in ["readarr:", "readarrid:", "author:"] {
        if let Some(id) = t.strip_prefix(prefix) {
            return format!("olid:{}", id.trim());
        }
    }
    t.to_owned()
}

fn author_lookup_json(l: &reelix_api_types::books::AuthorLookupDto) -> Value {
    json!({
        "id": 0,
        "authorName": l.name,
        "sortName": l.name.to_lowercase(),
        "foreignAuthorId": l.openlibrary_id,
        "titleSlug": l.openlibrary_id,
        "overview": "",
        "disambiguation": l.top_work.clone().unwrap_or_default(),
        "images": images(&l.image, &None, &None),
        "remotePoster": l.image,
        "links": [],
        "monitored": false,
        "status": "continuing",
        "path": "",
        "qualityProfileId": 0,
        "metadataProfileId": 0,
        "tags": [],
        "added": NEVER,
        "statistics": {
            "bookCount": l.work_count,
            "bookFileCount": 0,
            "totalBookCount": l.work_count,
            "sizeOnDisk": 0,
            "percentOfBooks": 0.0,
        },
    })
}

async fn author_lookup(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(q): Query<TermQuery>,
) -> Reply {
    authorize(&user)?;
    let term = q.term.unwrap_or_default();
    if term.trim().is_empty() {
        return ok(json!([]));
    }
    let svc = books(&state)?;
    let mut out = Vec::new();
    for hit in svc.lookup_authors(&author_term(&term)).await? {
        // Already in the library: the real record, with its id, as Readarr does.
        match hit.author_id {
            Some(id) => out.push(author_json(&svc.get_author(id).await?)),
            None => out.push(author_lookup_json(&hit)),
        }
    }
    ok(Value::Array(out))
}

fn artist_lookup_json(l: &reelix_api_types::music::ArtistLookupDto) -> Value {
    json!({
        "id": 0,
        "artistName": l.name,
        "sortName": l.sort_name,
        "foreignArtistId": l.musicbrainz_id,
        "mbId": l.musicbrainz_id,
        "titleSlug": l.musicbrainz_id,
        "overview": "",
        "disambiguation": l.disambiguation.clone().unwrap_or_default(),
        "artistType": l.artist_type.clone().unwrap_or_default(),
        "images": images(&l.image, &None, &None),
        "remotePoster": l.image,
        "links": [],
        "genres": [],
        "monitored": false,
        "status": "continuing",
        "path": "",
        "qualityProfileId": 0,
        "metadataProfileId": 0,
        "tags": [],
        "added": NEVER,
        "statistics": {
            "albumCount": 0,
            "trackFileCount": 0,
            "trackCount": 0,
            "totalTrackCount": 0,
            "sizeOnDisk": 0,
            "percentOfTracks": 0.0,
        },
    })
}

async fn artist_lookup(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(q): Query<TermQuery>,
) -> Reply {
    authorize(&user)?;
    let term = q.term.unwrap_or_default();
    if term.trim().is_empty() {
        return ok(json!([]));
    }
    let svc = music(&state)?;
    let mut out = Vec::new();
    // `lidarr:<mbid>` and `mbid:<mbid>` are understood by the music service itself.
    for hit in svc.lookup_artists(term.trim()).await? {
        match hit.artist_id {
            Some(id) => out.push(artist_json(&svc.get_artist(id).await?)),
            None => out.push(artist_lookup_json(&hit)),
        }
    }
    ok(Value::Array(out))
}

// ---------------------------------------------------------------- add

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddOptions {
    monitor: Option<String>,
    #[serde(default)]
    search_for_missing_books: bool,
    #[serde(default)]
    search_for_missing_albums: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAuthorBody {
    foreign_author_id: String,
    quality_profile_id: Option<i64>,
    root_folder_path: Option<String>,
    #[serde(default = "yes")]
    monitored: bool,
    monitor_new_items: Option<String>,
    #[serde(default)]
    tags: Vec<i64>,
    #[serde(default)]
    add_options: AddOptions,
}

fn author_monitor(raw: Option<&str>) -> AuthorMonitor {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("future") => AuthorMonitor::Future,
        Some("missing") => AuthorMonitor::Missing,
        Some("existing") => AuthorMonitor::Existing,
        Some("none") => AuthorMonitor::None,
        _ => AuthorMonitor::All,
    }
}

async fn add_author(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(b): Json<AddAuthorBody>,
) -> ApiResult<Response> {
    authorize(&user)?;
    let id = b.foreign_author_id.trim();
    if id.is_empty() {
        return Err(ApiError::validation("foreignAuthorId is required"));
    }
    let profile = b
        .quality_profile_id
        .ok_or_else(|| ApiError::validation("qualityProfileId is required"))?;
    let path = b
        .root_folder_path
        .as_deref()
        .map(|p| p.trim().trim_end_matches(['/', '\\']))
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiError::validation("rootFolderPath is required"))?;
    let svc = books(&state)?;
    let root = svc
        .root_folders()
        .await?
        .into_iter()
        .find(|r| r.path.trim_end_matches(['/', '\\']) == path)
        .ok_or_else(|| ApiError::validation(format!("no root folder {path:?} in Reelix")))?;
    // The one compatible profile and folder go to the format the folder belongs to.
    let audio = root.kind == ContentKind::Audiobook;
    let monitor = if b.monitored {
        author_monitor(b.add_options.monitor.as_deref())
    } else {
        AuthorMonitor::None
    };
    let author = svc
        .add_author(AddAuthorRequest {
            openlibrary_id: id.to_owned(),
            quality_profile_id: (!audio).then_some(profile),
            root_folder_id: (!audio).then_some(root.id),
            audio_quality_profile_id: audio.then_some(profile),
            audio_root_folder_id: audio.then_some(root.id),
            monitored: b.monitored,
            monitor,
            monitor_new_items: if b.monitor_new_items.as_deref() == Some("none") {
                NewBookMonitor::None
            } else {
                NewBookMonitor::All
            },
            selected_work_ids: vec![],
            tags: b.tags,
            search_on_add: b.add_options.search_for_missing_books,
        })
        .await?;
    created(author_json(&author))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddArtistBody {
    foreign_artist_id: String,
    quality_profile_id: Option<i64>,
    metadata_profile_id: Option<i64>,
    root_folder_path: Option<String>,
    #[serde(default = "yes")]
    monitored: bool,
    monitor_new_items: Option<String>,
    #[serde(default)]
    tags: Vec<i64>,
    #[serde(default)]
    add_options: AddOptions,
}

fn artist_monitor(raw: Option<&str>) -> ArtistMonitor {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("future") => ArtistMonitor::Future,
        Some("missing") => ArtistMonitor::Missing,
        Some("existing") => ArtistMonitor::Existing,
        Some("first" | "firstalbum") => ArtistMonitor::First,
        Some("latest" | "latestalbum") => ArtistMonitor::Latest,
        Some("none") => ArtistMonitor::None,
        _ => ArtistMonitor::All,
    }
}

async fn add_artist(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(b): Json<AddArtistBody>,
) -> ApiResult<Response> {
    authorize(&user)?;
    let id = b.foreign_artist_id.trim();
    if id.is_empty() {
        return Err(ApiError::validation("foreignArtistId is required"));
    }
    let profile = b
        .quality_profile_id
        .ok_or_else(|| ApiError::validation("qualityProfileId is required"))?;
    let path = b
        .root_folder_path
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| ApiError::validation("rootFolderPath is required"))?;
    let root = root_folder_id(&state, super::App::Lidarr, path).await?;
    let svc = music(&state)?;
    let metadata = match b.metadata_profile_id.filter(|m| *m > 0) {
        Some(m) => m,
        None => svc
            .metadata_profiles()
            .await?
            .first()
            .map(|p| p.id)
            .ok_or_else(|| ApiError::validation("metadataProfileId is required"))?,
    };
    let monitor = if b.monitored {
        artist_monitor(b.add_options.monitor.as_deref())
    } else {
        ArtistMonitor::None
    };
    let artist = svc
        .add_artist(AddArtistRequest {
            musicbrainz_id: id.to_owned(),
            quality_profile_id: profile,
            metadata_profile_id: metadata,
            root_folder_id: root,
            monitored: b.monitored,
            monitor,
            monitor_new_items: match b.monitor_new_items.as_deref() {
                Some("none") => NewAlbumMonitor::None,
                Some("new") => NewAlbumMonitor::New,
                _ => NewAlbumMonitor::All,
            },
            selected_release_group_ids: vec![],
            tags: b.tags,
            search_on_add: b.add_options.search_for_missing_albums,
        })
        .await?;
    created(artist_json(&artist))
}

// ---------------------------------------------------------------- calendar

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarParams {
    start: Option<String>,
    end: Option<String>,
    #[serde(default)]
    unmonitored: bool,
    #[serde(default)]
    include_author: bool,
    #[serde(default)]
    include_artist: bool,
}

/// `start` to `end` inclusive; like the real apps, today and the next seven days when absent.
fn window(p: &CalendarParams) -> (NaiveDate, NaiveDate) {
    let today = Utc::now().date_naive();
    let start = parse_day(&p.start).unwrap_or(today);
    let end = parse_day(&p.end).unwrap_or(start.max(today) + Duration::days(7));
    (start, end)
}

async fn book_calendar(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(p): Query<CalendarParams>,
) -> Reply {
    authorize(&user)?;
    let (start, end) = window(&p);
    let svc = books(&state)?;
    let mut due: Vec<BookDto> = svc
        .list_books(&BookListQuery::default())
        .await?
        .items
        .into_iter()
        .filter(|b| b.release_date.is_some_and(|d| d >= start && d <= end))
        .filter(|b| p.unmonitored || b.monitored_ebook || b.monitored_audiobook)
        .collect();
    due.sort_by(|a, b| (a.release_date, &a.title).cmp(&(b.release_date, &b.title)));
    let mut authors: HashMap<i64, AuthorDto> = HashMap::new();
    if p.include_author {
        for id in due.iter().map(|d| d.author_id).collect::<BTreeSet<_>>() {
            if let Ok(found) = svc.get_author(id).await {
                authors.insert(id, found);
            }
        }
    }
    let mut out = Vec::new();
    for b in &due {
        let mut v = book_json(b);
        if let Some(a) = authors.get(&b.author_id) {
            v["author"] = author_json(a);
        }
        out.push(v);
    }
    ok(Value::Array(out))
}

async fn album_calendar(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(p): Query<CalendarParams>,
) -> Reply {
    authorize(&user)?;
    let (start, end) = window(&p);
    let svc = music(&state)?;
    let mut due: Vec<AlbumDto> = svc
        .list_albums(&AlbumListQuery::default())
        .await?
        .items
        .into_iter()
        .filter(|a| a.release_date.is_some_and(|d| d >= start && d <= end))
        .filter(|a| p.unmonitored || a.monitored)
        .collect();
    due.sort_by(|a, b| (a.release_date, &a.title).cmp(&(b.release_date, &b.title)));
    let mut artists: HashMap<i64, ArtistDto> = HashMap::new();
    if p.include_artist {
        for id in due.iter().map(|d| d.artist_id).collect::<BTreeSet<_>>() {
            if let Ok(found) = svc.get_artist(id).await {
                artists.insert(id, found);
            }
        }
    }
    let mut out = Vec::new();
    for a in &due {
        let mut v = album_json(a);
        if let Some(x) = artists.get(&a.artist_id) {
            v["artist"] = artist_json(x);
        }
        out.push(v);
    }
    ok(Value::Array(out))
}
