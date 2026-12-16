//! Readarr v1 and Lidarr v1 history: `/history`, `/history/since` and `/history/author` or
//! `/history/artist`, from Reelix's own history table, in the record shape the real apps return.

use axum::Json;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Extension, Router};
use chrono::{DateTime, Utc};
use reelix_api_types::pipeline::{HistoryDto, HistoryQuery};
use serde_json::{Value, json};

use super::{App, PageQuery, Reply, activity, authorize, history_record, ok, paged};
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The most ids one request may ask about, and the most rows read for one `since` answer.
const MAX_IDS: usize = 50;
const SINCE_PAGE: u32 = 500;
const SINCE_PAGES: u32 = 10;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/history", get(history))
        .route("/history/since", get(since))
        .route("/history/author", get(owner_history))
        .route("/history/artist", get(owner_history))
}

type Params = Vec<(String, String)>;

fn first<'a>(p: &'a Params, key: &str) -> Option<&'a str> {
    p.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn flag(p: &Params, key: &str) -> bool {
    first(p, key).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// Every id given as `name`, `name` repeated, `names` or `names=1,2`.
fn ids(p: &Params, single: &str, plural: &str) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for (k, v) in p {
        if k.eq_ignore_ascii_case(single)
            || k.eq_ignore_ascii_case(plural)
            || k.eq_ignore_ascii_case(&format!("{plural}[]"))
        {
            out.extend(v.split(',').filter_map(|s| s.trim().parse::<i64>().ok()));
        }
    }
    out.sort_unstable();
    out.dedup();
    out.truncate(MAX_IDS);
    out
}

/// An `eventType` filter: the real apps' numbers and names, or the Reelix names.
fn event_filter(app: App, raw: Option<&str>) -> Option<String> {
    let e = raw?.trim().to_ascii_lowercase();
    let by_number = match e.as_str() {
        "1" => "grabbed",
        "3" | "8" => "imported",
        "4" => "download_failed",
        "5" => "file_deleted",
        "6" => "renamed",
        "7" => "import_failed",
        "10" => "ignored",
        _ => "",
    };
    if !by_number.is_empty() {
        return Some(by_number.to_owned());
    }
    let by_name = match e.as_str() {
        "downloadimported" | "downloadfolderimported" => "imported",
        "bookfilerenamed" | "trackfilerenamed" => "renamed",
        "bookimportincomplete" | "albumimportincomplete" => "import_failed",
        _ => "",
    };
    if !by_name.is_empty() {
        return Some(by_name.to_owned());
    }
    let _ = app;
    super::history_event_from_arr(&e).or_else(|| {
        [
            "grabbed",
            "imported",
            "download_failed",
            "import_failed",
            "file_deleted",
            "renamed",
            "ignored",
        ]
        .contains(&e.as_str())
        .then_some(e)
    })
}

fn record(app: App, h: &HistoryDto, p: &Params) -> Value {
    let mut v = history_record(app, h);
    let m = v.as_object_mut().expect("object");
    // The details Reelix keeps for the event, without hiding the ones every record has.
    if let (Some(extra), Some(data)) = (
        h.data.as_object(),
        m.get_mut("data").and_then(Value::as_object_mut),
    ) {
        for (k, val) in extra {
            data.entry(k.clone()).or_insert_with(|| val.clone());
        }
    }
    let media = h.media.as_ref();
    let content = h.content_id;
    m.insert(
        if app == App::Readarr { "bookId" } else { "albumId" }.into(),
        json!(content),
    );
    let name = media.and_then(|r| r.subtitle.clone());
    match app {
        App::Readarr => {
            m.insert("authorId".into(), json!(h.owner_id));
            if flag(p, "includeBook") {
                m.insert(
                    "book".into(),
                    json!({"id": content, "title": media.map(|r| r.title.clone()).unwrap_or_default(),
                           "authorId": h.owner_id, "author": {"id": h.owner_id, "authorName": name}}),
                );
            }
            if flag(p, "includeAuthor") {
                m.insert("author".into(), json!({"id": h.owner_id, "authorName": name}));
            }
        }
        _ => {
            m.insert("artistId".into(), json!(h.owner_id));
            m.insert("trackId".into(), json!(0));
            if flag(p, "includeAlbum") {
                m.insert(
                    "album".into(),
                    json!({"id": content, "title": media.map(|r| r.title.clone()).unwrap_or_default(),
                           "artistId": h.owner_id, "artist": {"id": h.owner_id, "artistName": name}}),
                );
            }
            if flag(p, "includeArtist") {
                m.insert("artist".into(), json!({"id": h.owner_id, "artistName": name}));
            }
        }
    }
    v
}

fn only(app: App) -> &'static str {
    if app == App::Readarr { "book" } else { "album" }
}

/// One query, or one per id asked about, merged newest first.
async fn gather(
    state: &AppState,
    app: App,
    p: &Params,
    page: Option<u32>,
    size: Option<u32>,
    owner: Option<&str>,
) -> ApiResult<(u64, Vec<HistoryDto>)> {
    let event_type = event_filter(app, first(p, "eventType"));
    let (single, plural, owner_single) = if app == App::Readarr {
        ("bookId", "bookIds", "authorId")
    } else {
        ("albumId", "albumIds", "artistId")
    };
    let content_ids = ids(p, single, plural);
    let owner_ids = ids(p, owner.unwrap_or(owner_single), "");
    let base = |content: Option<i64>, owner_id: Option<i64>, page, page_size| {
        let mut q = HistoryQuery {
            page,
            page_size,
            event_type: event_type.clone(),
            only: Some(only(app).into()),
            ..Default::default()
        };
        if app == App::Readarr {
            q.book_id = content;
            q.author_id = owner_id;
        } else {
            q.album_id = content;
            q.artist_id = owner_id;
        }
        q
    };
    let svc = activity(state)?;
    if content_ids.len() <= 1 && owner_ids.len() <= 1 {
        let r = svc
            .history(&base(
                content_ids.first().copied(),
                owner_ids.first().copied(),
                page,
                size,
            ))
            .await?;
        return Ok((r.total, r.items));
    }
    // Several ids: read each one's rows (newest 500) and page the merge here.
    let mut all: Vec<HistoryDto> = Vec::new();
    let pairs: Vec<(Option<i64>, Option<i64>)> = if content_ids.len() > 1 {
        content_ids
            .iter()
            .map(|c| (Some(*c), owner_ids.first().copied()))
            .collect()
    } else {
        owner_ids
            .iter()
            .map(|o| (content_ids.first().copied(), Some(*o)))
            .collect()
    };
    for (c, o) in pairs {
        all.extend(svc.history(&base(c, o, Some(1), Some(500))).await?.items);
    }
    all.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    all.dedup_by_key(|h| h.id);
    let total = all.len() as u64;
    let size = size.unwrap_or(10).clamp(1, 500) as usize;
    let skip = (page.unwrap_or(1).max(1) as usize - 1) * size;
    Ok((total, all.into_iter().skip(skip).take(size).collect()))
}

fn num(p: &Params, key: &str) -> Option<u32> {
    first(p, key).and_then(|v| v.parse().ok())
}

async fn history(
    State(state): State<AppState>,
    user: CurrentUser,
    Extension(app): Extension<App>,
    Query(p): Query<Params>,
) -> Reply {
    authorize(&user)?;
    let (page, size) = (num(&p, "page"), num(&p, "pageSize"));
    let (total, items) = gather(&state, app, &p, page, size, None).await?;
    let q = PageQuery {
        page,
        page_size: Some(size.unwrap_or(10).clamp(1, 500)),
        sort_key: Some("date".into()),
        sort_direction: Some(first(&p, "sortDirection").unwrap_or("descending").to_owned()),
        ..Default::default()
    };
    ok(paged(
        &q,
        total,
        items.iter().map(|h| record(app, h, &p)).collect(),
    ))
}

/// `/history/author?authorId=` and `/history/artist?artistId=`: a plain list for one owner.
async fn owner_history(
    State(state): State<AppState>,
    user: CurrentUser,
    Extension(app): Extension<App>,
    Query(p): Query<Params>,
) -> Reply {
    authorize(&user)?;
    let key = if app == App::Readarr {
        "authorId"
    } else {
        "artistId"
    };
    if ids(&p, key, "").is_empty() {
        return Err(ApiError::validation(format!("{key} is required")));
    }
    let (_, items) = gather(&state, app, &p, Some(1), Some(500), Some(key)).await?;
    ok(Value::Array(items.iter().map(|h| record(app, h, &p)).collect()))
}

/// `/history/since?date=`: the rows dated at or after `date`, newest first.
async fn since(
    State(state): State<AppState>,
    user: CurrentUser,
    Extension(app): Extension<App>,
    Query(p): Query<Params>,
) -> Reply {
    authorize(&user)?;
    let date: DateTime<Utc> = first(&p, "date")
        .ok_or_else(|| ApiError::validation("date is required"))?
        .parse()
        .map_err(|_| ApiError::validation("date must be a date and time, such as 2026-01-31T00:00:00Z"))?;
    let mut out: Vec<Value> = Vec::new();
    for page in 1..=SINCE_PAGES {
        let (_, items) = gather(&state, app, &p, Some(page), Some(SINCE_PAGE), None).await?;
        let full = items.len() as u32 == SINCE_PAGE;
        let mut reached = false;
        for h in &items {
            if h.date < date {
                reached = true;
                break;
            }
            out.push(record(app, h, &p));
        }
        if reached || !full {
            break;
        }
    }
    Ok(Json(Value::Array(out)))
}
