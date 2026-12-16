//! Readarr v1 and Lidarr v1 compatible lookup (`/author/lookup`, `/artist/lookup`), add
//! (`POST /author`, `POST /artist`) and `/calendar`, against fake Open Library and MusicBrainz
//! providers: the routes Starboard's Search, Add and Upcoming ask for.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use reelix_api::{ApiConfig, AppState};
use reelix_books::testing::{FakeBookMetadata, author, work};
use reelix_books::{BooksDeps, BooksService};
use reelix_core::bus::EventBus;
use reelix_core::{AuthSource, Permissions};
use reelix_db::secrets::SecretBox;
use reelix_db::{Db, NewUser};
use reelix_jobs::JobSystem;
use reelix_library::{DynMetadata, LibraryService};
use reelix_music::provider::*;
use reelix_music::{MusicDeps, MusicService};
use serde_json::{Value, json};
use tower::ServiceExt;

struct TestApp {
    router: Router,
    admin: String,
    manager: String,
    viewer: String,
    ebooks: String,
    audio: String,
    music: String,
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
    reelix_api::auth::random_token().as_bytes()[..32]
        .try_into()
        .unwrap()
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
    let tolkien = author("OL26320A", "J.R.R. Tolkien");
    let meta = FakeBookMetadata::new()
        .with_author(tolkien.clone())
        .with_work(work("OL27448W", "The Hobbit", &tolkien, Some(1937)))
        .with_work(work("OL27479W", "The Silmarillion", &tolkien, Some(1977)));
    let books = Arc::new(BooksService::new(BooksDeps {
        db: db.clone(),
        events: events.clone(),
        http: reqwest::Client::new(),
        library: library.clone(),
        metadata: Arc::new(meta),
    }));
    books.set_queue(system.queue());
    let music = Arc::new(MusicService::new(MusicDeps {
        db: db.clone(),
        events: events.clone(),
        http: reqwest::Client::new(),
        library: library.clone(),
        metadata: Arc::new(FakeMb),
    }));
    music.set_queue(system.queue());
    let admin = key_for(&db, "admin", Permissions::ADMIN).await;
    let manager = key_for(&db, "starboard", Permissions::ROLE_MANAGER).await;
    let viewer = key_for(&db, "viewer", Permissions::ROLE_USER).await;
    let state = AppState::new(
        db,
        events,
        system.queue(),
        SecretBox::from_key(random_key()),
        config,
    )
    .with_extension(library)
    .with_extension(books)
    .with_extension(music);
    let mut app = TestApp {
        router: reelix_api::router(state),
        admin,
        manager,
        viewer,
        ebooks: String::new(),
        audio: String::new(),
        music: String::new(),
        _dir: dir,
    };
    for (kind, path, uri) in [
        ("ebook", "ebooks", "/api/v1/bookrootfolders"),
        ("audiobook", "audiobooks", "/api/v1/bookrootfolders"),
        ("music", "music", "/api/v1/musicrootfolders"),
    ] {
        let p = app._dir.path().join(path);
        std::fs::create_dir_all(&p).unwrap();
        let p = p.to_string_lossy().into_owned();
        let (s, b) = send(
            &app,
            Method::POST,
            uri,
            &app.admin,
            Some(json!({"path": p, "kind": kind})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        match kind {
            "ebook" => app.ebooks = p,
            "audiobook" => app.audio = p,
            _ => app.music = p,
        }
    }
    app
}

async fn send(
    app: &TestApp,
    method: Method,
    uri: &str,
    key: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let b = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-api-key", key);
    let req = match body {
        Some(v) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let res = app.router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    send(app, Method::GET, uri, &app.manager, None).await
}

async fn profile_id(app: &TestApp, kind: &str) -> i64 {
    let (s, p) = send(
        app,
        Method::GET,
        &format!("/api/v1/qualityprofiles?kind={kind}"),
        &app.manager,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    p[0]["id"].as_i64().unwrap()
}

const ARTIST: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";
const OKC: &str = "b1392450-e666-3926-a536-22c65f834433";

struct FakeMb;

fn group() -> ReleaseGroupMetadata {
    ReleaseGroupMetadata {
        id: OKC.into(),
        title: "OK Computer".into(),
        primary_type: Some("Album".into()),
        first_release_date: Some("1997-05-21".into()),
        artist_credit: vec![ArtistCredit {
            artist_id: ARTIST.into(),
            name: "Radiohead".into(),
            join_phrase: String::new(),
        }],
        ..Default::default()
    }
}

fn rel(id: &str, country: &str) -> ReleaseMetadata {
    ReleaseMetadata {
        id: id.into(),
        release_group_id: OKC.into(),
        title: "OK Computer".into(),
        status: Some("Official".into()),
        country: Some(country.into()),
        date: Some("1997-05-21".into()),
        media: vec![MediumMetadata {
            position: 1,
            format: Some("CD".into()),
            title: None,
            tracks: ["Airbag", "Paranoid Android"]
                .iter()
                .enumerate()
                .map(|(i, t)| TrackMetadata {
                    id: format!("{id}-{i}"),
                    recording_id: format!("rec-{i}"),
                    position: i as u32 + 1,
                    number: (i + 1).to_string(),
                    title: (*t).into(),
                    length_ms: Some(200_000),
                    artist_credit: vec![],
                })
                .collect(),
        }],
        ..Default::default()
    }
}

#[async_trait]
impl MusicMetadataProvider for FakeMb {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn search_artists(&self, _q: &str) -> Result<Vec<ArtistSearchHit>, MetaError> {
        Ok(vec![ArtistSearchHit {
            id: ARTIST.into(),
            name: "Radiohead".into(),
            sort_name: "Radiohead".into(),
            score: 100,
            ..Default::default()
        }])
    }
    async fn search_release_groups(
        &self,
        _q: &str,
        _artist: Option<&str>,
    ) -> Result<Vec<ReleaseGroupSearchHit>, MetaError> {
        Ok(vec![])
    }
    async fn artist(&self, mbid: &str) -> Result<ArtistMetadata, MetaError> {
        if mbid != ARTIST {
            return Err(MetaError::NotFound);
        }
        Ok(ArtistMetadata {
            id: ARTIST.into(),
            name: "Radiohead".into(),
            sort_name: "Radiohead".into(),
            release_groups: vec![group()],
            ..Default::default()
        })
    }
    async fn release_group(&self, _mbid: &str) -> Result<ReleaseGroupMetadata, MetaError> {
        Ok(group())
    }
    async fn releases(&self, _group: &str) -> Result<Vec<ReleaseMetadata>, MetaError> {
        Ok(vec![rel("okc-gb", "GB"), rel("okc-us", "US")])
    }
    async fn release(&self, _mbid: &str) -> Result<ReleaseMetadata, MetaError> {
        Err(MetaError::NotFound)
    }
    async fn cover_art(&self, _group: &str) -> Result<Option<CoverArt>, MetaError> {
        Ok(None)
    }
}

#[tokio::test]
async fn readarr_lookup_add_and_calendar() {
    let app = app().await;
    let base = "/readarr/api/v1";

    // Every route needs the Manage library permission.
    for (m, uri, body) in [
        (Method::GET, format!("{base}/author/lookup?term=tolkien"), None),
        (Method::GET, format!("{base}/calendar"), None),
        (
            Method::POST,
            format!("{base}/author"),
            Some(json!({"foreignAuthorId": "OL26320A"})),
        ),
    ] {
        let (s, _) = send(&app, m, &uri, &app.viewer, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
    }
    let (s, v) = get(&app, &format!("{base}/author/lookup?term=")).await;
    assert_eq!((s, v), (StatusCode::OK, json!([])));

    // Lookup: the Readarr record shape, id 0 until added.
    let (s, hits) = get(&app, &format!("{base}/author/lookup?term=tolkien")).await;
    assert_eq!(s, StatusCode::OK, "{hits}");
    assert_eq!(hits[0]["foreignAuthorId"], "OL26320A");
    assert_eq!(hits[0]["authorName"], "J.R.R. Tolkien");
    assert_eq!(hits[0]["id"], 0);
    assert_eq!(hits[0]["monitored"], false);
    // Starboard finds the one item again with readarr:<id>.
    let (_, again) = get(&app, &format!("{base}/author/lookup?term=readarr:OL26320A")).await;
    assert_eq!(again.as_array().unwrap().len(), 1);
    assert_eq!(again[0]["foreignAuthorId"], "OL26320A");

    // Add: bad folder, missing profile, then the real thing.
    let profile = profile_id(&app, "ebook").await;
    let body = |root: &str| {
        let mut b = hits[0].clone();
        b["qualityProfileId"] = json!(profile);
        b["metadataProfileId"] = json!(1);
        b["rootFolderPath"] = json!(root);
        b["monitored"] = json!(true);
        b["addOptions"] = json!({"monitor": "all", "searchForMissingBooks": false});
        b
    };
    let (s, e) = send(
        &app,
        Method::POST,
        &format!("{base}/author"),
        &app.manager,
        Some(body("/nowhere")),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let mut no_profile = body(&app.ebooks);
    no_profile.as_object_mut().unwrap().remove("qualityProfileId");
    let (s, _) = send(
        &app,
        Method::POST,
        &format!("{base}/author"),
        &app.manager,
        Some(no_profile),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, a) = send(
        &app,
        Method::POST,
        &format!("{base}/author"),
        &app.manager,
        Some(body(&app.ebooks)),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert_eq!(a["foreignAuthorId"], "OL26320A");
    assert!(a["id"].as_i64().unwrap() > 0);
    assert_eq!(a["monitored"], true);
    let (s, _) = send(
        &app,
        Method::POST,
        &format!("{base}/author"),
        &app.manager,
        Some(body(&app.ebooks)),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Now it is in the library, so lookup returns the stored record with its id.
    let (_, hits) = get(&app, &format!("{base}/author/lookup?term=tolkien")).await;
    assert_eq!(hits[0]["id"], a["id"]);
    let (_, authors) = get(&app, &format!("{base}/author")).await;
    assert_eq!(authors.as_array().unwrap().len(), 1);

    // Calendar: books released in the window, the author only when asked for in full.
    let (s, cal) = get(&app, &format!("{base}/calendar?start=1937-01-01&end=1937-12-31")).await;
    assert_eq!(s, StatusCode::OK, "{cal}");
    let titles: Vec<&str> = cal
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["The Hobbit"]);
    assert_eq!(cal[0]["releaseDate"], "1937-01-01T00:00:00Z");
    assert_eq!(cal[0]["authorId"], a["id"]);
    assert_eq!(cal[0]["author"]["authorName"], "J.R.R. Tolkien");
    assert!(cal[0]["author"]["titleSlug"].is_null());
    let (_, cal) = get(
        &app,
        &format!("{base}/calendar?start=1937-01-01&end=1977-12-31&includeAuthor=true"),
    )
    .await;
    let titles: Vec<&str> = cal
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["The Hobbit", "The Silmarillion"]);
    assert_eq!(cal[0]["author"]["titleSlug"], "OL26320A");
    // Start and end are both inclusive; nothing outside the window.
    let (_, cal) = get(&app, &format!("{base}/calendar?start=1937-01-02&end=1976-12-31")).await;
    assert_eq!(cal, json!([]));
    let (_, cal) = get(
        &app,
        &format!("{base}/calendar?start=1977-01-01T00:00:00Z&end=1977-01-01T00:00:00Z"),
    )
    .await;
    assert_eq!(cal.as_array().unwrap().len(), 1);
    // The default window is the next week, and holds neither book.
    let (s, cal) = get(&app, &format!("{base}/calendar")).await;
    assert_eq!((s, cal), (StatusCode::OK, json!([])));
}

#[tokio::test]
async fn readarr_add_to_the_audiobook_folder_and_calendar_hides_unmonitored() {
    let app = app().await;
    let base = "/readarr/api/v1";
    let profile = profile_id(&app, "audiobook").await;
    let (s, a) = send(
        &app,
        Method::POST,
        &format!("{base}/author"),
        &app.manager,
        Some(json!({
            "foreignAuthorId": "OL26320A", "qualityProfileId": profile, "rootFolderPath": app.audio,
            "monitored": true, "addOptions": {"monitor": "none"},
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert!(a["path"].as_str().unwrap().starts_with(&app.audio), "{a}");
    // Nothing is monitored, so the calendar leaves the books out unless unmonitored is asked for.
    let window = "start=1937-01-01&end=1977-12-31";
    let (_, cal) = get(&app, &format!("{base}/calendar?{window}")).await;
    assert_eq!(cal, json!([]));
    let (_, cal) = get(&app, &format!("{base}/calendar?{window}&unmonitored=true")).await;
    assert_eq!(cal.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn lidarr_lookup_add_and_calendar() {
    let app = app().await;
    let base = "/lidarr/api/v1";
    for (m, uri, body) in [
        (Method::GET, format!("{base}/artist/lookup?term=radiohead"), None),
        (Method::GET, format!("{base}/calendar"), None),
        (
            Method::POST,
            format!("{base}/artist"),
            Some(json!({"foreignArtistId": ARTIST})),
        ),
    ] {
        let (s, _) = send(&app, m, &uri, &app.viewer, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
    }
    let (s, v) = get(&app, &format!("{base}/artist/lookup?term=")).await;
    assert_eq!((s, v), (StatusCode::OK, json!([])));

    let (s, hits) = get(&app, &format!("{base}/artist/lookup?term=radiohead")).await;
    assert_eq!(s, StatusCode::OK, "{hits}");
    assert_eq!(hits[0]["foreignArtistId"], ARTIST);
    assert_eq!(hits[0]["artistName"], "Radiohead");
    assert_eq!(hits[0]["id"], 0);
    let (_, again) = get(&app, &format!("{base}/artist/lookup?term=lidarr:{ARTIST}")).await;
    assert_eq!(again[0]["foreignArtistId"], ARTIST);

    let profile = profile_id(&app, "music").await;
    let (_, mps) = get(&app, &format!("{base}/metadataprofile")).await;
    let meta = mps[0]["id"].clone();
    let body = |root: &str| {
        let mut b = hits[0].clone();
        b["qualityProfileId"] = json!(profile);
        b["metadataProfileId"] = json!(meta);
        b["rootFolderPath"] = json!(root);
        b["monitored"] = json!(true);
        b["addOptions"] = json!({"monitor": "all", "searchForMissingAlbums": false});
        b
    };
    let (s, e) = send(
        &app,
        Method::POST,
        &format!("{base}/artist"),
        &app.manager,
        Some(body("/nowhere")),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, a) = send(
        &app,
        Method::POST,
        &format!("{base}/artist"),
        &app.manager,
        Some(body(&app.music)),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert_eq!(a["foreignArtistId"], ARTIST);
    assert!(a["id"].as_i64().unwrap() > 0);
    let (s, _) = send(
        &app,
        Method::POST,
        &format!("{base}/artist"),
        &app.manager,
        Some(body(&app.music)),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, hits) = get(&app, &format!("{base}/artist/lookup?term=radiohead")).await;
    assert_eq!(hits[0]["id"], a["id"]);

    // Calendar: albums released in the window, the artist in full only when asked for.
    let (s, cal) = get(&app, &format!("{base}/calendar?start=1997-05-21&end=1997-05-21")).await;
    assert_eq!(s, StatusCode::OK, "{cal}");
    assert_eq!(cal.as_array().unwrap().len(), 1);
    assert_eq!(cal[0]["title"], "OK Computer");
    assert_eq!(cal[0]["releaseDate"], "1997-05-21T00:00:00Z");
    assert_eq!(cal[0]["artistId"], a["id"]);
    assert_eq!(cal[0]["artist"]["artistName"], "Radiohead");
    assert!(cal[0]["artist"]["titleSlug"].is_null());
    let (_, cal) = get(
        &app,
        &format!("{base}/calendar?start=1997-05-01&end=1997-05-31&includeArtist=true"),
    )
    .await;
    assert_eq!(cal[0]["artist"]["foreignArtistId"], ARTIST);
    let (_, cal) = get(&app, &format!("{base}/calendar?start=1997-05-22&end=1997-06-30")).await;
    assert_eq!(cal, json!([]));
    let (_, cal) = get(&app, &format!("{base}/calendar")).await;
    assert_eq!(cal, json!([]));
}
