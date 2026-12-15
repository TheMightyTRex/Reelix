//! Readarr v1 and Lidarr v1 compatible history (`/history`, `/history/since`, `/history/author`,
//! `/history/artist`) and the JSON answer for a compatible route that does not exist.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use reelix_api::{ApiConfig, AppState};
use reelix_core::bus::EventBus;
use reelix_core::{AuthSource, BookFormat, Permissions};
use reelix_db::secrets::SecretBox;
use reelix_db::{Db, NewUser};
use reelix_jobs::JobSystem;
use reelix_library::{DynMetadata, LibraryService};
use reelix_pipeline::store::ContentRef;
use reelix_pipeline::store::history::{self, HistoryEvent, NewHistory};
use reelix_pipeline::{ActivityService, StaticProviders};
use serde_json::Value;
use tower::ServiceExt;

struct TestApp {
    router: Router,
    key: String,
    viewer: String,
    db: Db,
    _dir: tempfile::TempDir,
}

async fn key_for(db: &Db, name: &str, permissions: Permissions) -> String {
    let user = db
        .users()
        .create(NewUser {
            username: name.into(),
            email: None,
            display_name: None,
            password_hash: None,
            auth_source: AuthSource::Local,
            permissions,
        })
        .await
        .unwrap();
    let key = reelix_api::auth::random_token();
    db.api_keys()
        .create(user.id, "test", &key[..8], &reelix_api::auth::sha256_hex(&key))
        .await
        .unwrap();
    key
}

fn random_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    k.copy_from_slice(&reelix_api::auth::random_token().as_bytes()[..32]);
    k
}

async fn app() -> TestApp {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::in_memory().await.unwrap();
    let events = EventBus::default();
    let system = JobSystem::builder(db.clone(), events.clone()).build();
    let config = ApiConfig {
        url_base: String::new(),
        data_dir: dir.path().to_path_buf(),
        database: "sqlite".into(),
        start_time: chrono::Utc::now(),
    };
    let library = Arc::new(LibraryService::new(
        db.clone(),
        events.clone(),
        Arc::new(DynMetadata::unconfigured()),
    ));
    library.set_queue(system.queue());
    let activity = Arc::new(ActivityService::new(
        db.clone(),
        events.clone(),
        library.clone(),
        Arc::new(StaticProviders::default()),
    ));
    activity.set_queue(system.queue());
    let key = key_for(&db, "starboard", Permissions::ROLE_MANAGER).await;
    let viewer = key_for(&db, "viewer", Permissions::ROLE_USER).await;
    let state = AppState::new(
        db.clone(),
        events,
        system.queue(),
        SecretBox::from_key(random_key()),
        config,
    )
    .with_extension(library)
    .with_extension(activity);
    TestApp {
        router: reelix_api::router(state),
        key,
        viewer,
        db,
        _dir: dir,
    }
}

async fn get(app: &TestApp, key: &str, uri: &str) -> (StatusCode, String, Value) {
    let req = Request::builder()
        .uri(uri)
        .header("x-api-key", key)
        .body(Body::empty())
        .unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let ctype = res
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        ctype,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn add(
    db: &Db,
    event: HistoryEvent,
    title: &str,
    content: ContentRef,
    owner: i64,
    days_ago: i64,
) -> i64 {
    let mut h = NewHistory::new(event, title);
    if content.album_id.is_some() {
        h.artist_id = Some(owner);
    } else {
        h.author_id = Some(owner);
    }
    h.content = content;
    h.indexer = Some("Indexer".into());
    h.download_id = Some(format!("dl-{title}"));
    let id = history::insert(db, &h).await.unwrap();
    sqlx::query("UPDATE history SET date = date - ? WHERE id = ?")
        .bind(days_ago * 86_400_000)
        .bind(id)
        .execute(db.pool())
        .await
        .unwrap();
    id
}

async fn seed(app: &TestApp) {
    let db = &app.db;
    add(
        db,
        HistoryEvent::Grabbed,
        "Book.One",
        ContentRef::book(11, BookFormat::Ebook),
        5,
        3,
    )
    .await;
    add(
        db,
        HistoryEvent::Imported,
        "Book.One",
        ContentRef::book(11, BookFormat::Ebook),
        5,
        2,
    )
    .await;
    add(
        db,
        HistoryEvent::DownloadFailed,
        "Book.Two",
        ContentRef::book(12, BookFormat::Audiobook),
        6,
        1,
    )
    .await;
    add(
        db,
        HistoryEvent::Grabbed,
        "Album.One",
        ContentRef::album(21),
        8,
        2,
    )
    .await;
    add(
        db,
        HistoryEvent::Imported,
        "Album.One",
        ContentRef::album(21),
        8,
        1,
    )
    .await;
    // A film row: never part of the book or music history.
    let mut film = NewHistory::new(HistoryEvent::Grabbed, "Film.One");
    film.movie_id = Some(1);
    history::insert(db, &film).await.unwrap();
}

#[tokio::test]
async fn readarr_history_has_the_real_shape_and_filters() {
    let app = app().await;
    seed(&app).await;
    let (s, ctype, v) = get(
        &app,
        &app.key,
        "/readarr/api/v1/history?page=1&pageSize=10&sortKey=date&sortDirection=descending",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(ctype.starts_with("application/json"), "{ctype}");
    for k in [
        "page",
        "pageSize",
        "sortKey",
        "sortDirection",
        "totalRecords",
        "records",
    ] {
        assert!(v.get(k).is_some(), "missing {k}: {v}");
    }
    assert_eq!(v["totalRecords"], 3, "books only: {v}");
    let r = &v["records"][0];
    for k in [
        "id",
        "eventType",
        "date",
        "sourceTitle",
        "downloadId",
        "data",
        "bookId",
        "authorId",
    ] {
        assert!(r.get(k).is_some(), "record misses {k}: {r}");
    }
    assert_eq!(r["eventType"], "downloadFailed", "newest first");
    assert_eq!(r["bookId"], 12);
    assert_eq!(r["authorId"], 6);
    assert!(r.get("book").is_none(), "no embedded book unless asked");

    let (_, _, v) = get(
        &app,
        &app.key,
        "/readarr/api/v1/history?eventType=bookFileImported",
    )
    .await;
    assert_eq!(v["totalRecords"], 1);
    assert_eq!(v["records"][0]["eventType"], "bookFileImported");
    let (_, _, v) = get(
        &app,
        &app.key,
        "/readarr/api/v1/history?eventType=grabbed&pageSize=1&page=1",
    )
    .await;
    assert_eq!(v["totalRecords"], 1);
    let (_, _, v) = get(
        &app,
        &app.key,
        "/readarr/api/v1/history?bookIds=11&includeBook=true",
    )
    .await;
    assert_eq!(v["totalRecords"], 2);
    assert_eq!(v["records"][0]["book"]["id"], 11);
    let (_, _, v) = get(
        &app,
        &app.key,
        "/readarr/api/v1/history?bookIds=11,12&pageSize=2&page=2",
    )
    .await;
    assert_eq!(v["totalRecords"], 3);
    assert_eq!(v["records"].as_array().unwrap().len(), 1);
    let (_, _, v) = get(&app, &app.key, "/readarr/api/v1/history/author?authorId=6").await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    let (s, _, _) = get(&app, &app.key, "/readarr/api/v1/history/author").await;
    assert!(s.is_client_error(), "{s}");
    let (s, _, v) = get(
        &app,
        &app.key,
        "/readarr/api/v1/history/since?date=2000-01-01T00:00:00Z",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 3);
    let day =
        (chrono::Utc::now() - chrono::Duration::hours(36)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let (_, _, v) = get(
        &app,
        &app.key,
        &format!("/readarr/api/v1/history/since?date={day}"),
    )
    .await;
    assert_eq!(v.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn lidarr_history_has_the_real_shape_and_filters() {
    let app = app().await;
    seed(&app).await;
    let (s, ctype, v) = get(
        &app,
        &app.key,
        "/lidarr/api/v1/history?eventType=trackFileImported",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(ctype.starts_with("application/json"), "{ctype}");
    assert_eq!(v["totalRecords"], 1);
    let r = &v["records"][0];
    assert_eq!(r["eventType"], "trackFileImported");
    assert_eq!(r["albumId"], 21);
    assert_eq!(r["artistId"], 8);
    let (_, _, v) = get(
        &app,
        &app.key,
        "/lidarr/api/v1/history?albumIds=21&includeAlbum=true",
    )
    .await;
    assert_eq!(v["totalRecords"], 2);
    assert_eq!(v["records"][0]["album"]["id"], 21);
    let (_, _, v) = get(&app, &app.key, "/lidarr/api/v1/history/artist?artistId=8").await;
    assert_eq!(v.as_array().unwrap().len(), 2);
    let (_, _, v) = get(
        &app,
        &app.key,
        "/lidarr/api/v1/history/since?date=2000-01-01T00:00:00Z",
    )
    .await;
    assert_eq!(v.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn history_needs_manage_library() {
    let app = app().await;
    let (s, _, _) = get(&app, &app.viewer, "/readarr/api/v1/history").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = get(&app, "nope", "/lidarr/api/v1/history").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}
