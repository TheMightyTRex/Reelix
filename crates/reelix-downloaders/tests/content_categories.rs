//! Book/music categories: settings, schema fields and `category_for_kind` for every client.

use reelix_core::ContentKind;
use reelix_downloaders::*;
use serde_json::{Value, json};

fn base(implementation: &str, tmp: &std::path::Path) -> Value {
    match implementation {
        "sabnzbd" => json!({ "api_key": "k" }),
        "torrent_blackhole" | "usenet_blackhole" => {
            json!({ "drop_folder": tmp, "watch_folder": tmp })
        }
        _ => json!({}),
    }
}

fn with(mut v: Value, extra: Value) -> Value {
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    v
}

/// (implementation, default movie category, default TV category)
const CATEGORY_CLIENTS: [(&str, &str, &str); 6] = [
    ("sabnzbd", "movies", "tv"),
    ("nzbget", "movies", "tv"),
    ("qbittorrent", "movies-reelix", "tv-reelix"),
    ("transmission", "movies-reelix", "tv-reelix"),
    ("deluge", "movies-reelix", "tv-reelix"),
    ("rtorrent", "movies-reelix", "tv-reelix"),
];

#[test]
fn schemas_expose_book_and_music_categories() {
    for (imp, _, _) in CATEGORY_CLIENTS {
        let schema = schema(imp).unwrap();
        for name in ["book_category", "music_category"] {
            let f = schema
                .fields
                .iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("{imp}: no {name}"));
            assert_eq!(f.default, Some(json!("")), "{imp}");
            assert!(f.advanced, "{imp}");
            assert!(
                f.help
                    .as_deref()
                    .unwrap()
                    .contains("Empty = use the movie category"),
                "{imp}"
            );
        }
    }
    for imp in ["torrent_blackhole", "usenet_blackhole"] {
        let schema = schema(imp).unwrap();
        for name in ["book_folder", "music_folder", "audiobook_folder", "radio_folder"] {
            let f = schema.fields.iter().find(|f| f.name == name).unwrap();
            assert!(f.advanced, "{imp} {name}");
        }
    }
}

#[test]
fn schemas_expose_audiobook_and_radio_categories_empty_by_default() {
    for (imp, _, _) in CATEGORY_CLIENTS {
        let schema = schema(imp).unwrap();
        for name in ["audiobook_category", "radio_category"] {
            let f = schema
                .fields
                .iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("{imp}: no {name}"));
            assert_eq!(f.default, Some(json!("")), "{imp} {name}");
            assert!(f.advanced, "{imp} {name}");
            assert!(
                f.help.as_deref().unwrap().starts_with("Audiobooks.")
                    || f.help.as_deref().unwrap().starts_with("Radio")
            );
        }
    }
}

#[test]
fn category_for_kind_uses_the_audiobook_and_radio_categories() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = BuildContext::default();
    for (imp, movie, _) in CATEGORY_CLIENTS {
        let settings = with(
            base(imp, tmp.path()),
            json!({
                "book_category": "books-r", "audiobook_category": " audiobooks ",
                "radio_category": "radio", "music_category": "music-r"
            }),
        );
        let c = build(imp, &settings, &ctx).unwrap();
        let k = |kind| c.category_for_kind(kind);
        assert_eq!(k(ContentKind::Ebook).as_deref(), Some("books-r"), "{imp}");
        assert_eq!(k(ContentKind::Audiobook).as_deref(), Some("audiobooks"), "{imp}");
        assert_eq!(k(ContentKind::Radio).as_deref(), Some("radio"), "{imp}");
        assert_eq!(k(ContentKind::Music).as_deref(), Some("music-r"), "{imp}");
        assert_eq!(k(ContentKind::Movie).as_deref(), Some(movie), "{imp}");
        // Only one of the two set: the other keeps following the book category.
        let settings = with(
            base(imp, tmp.path()),
            json!({ "book_category": "books-r", "radio_category": "radio" }),
        );
        let c = build(imp, &settings, &ctx).unwrap();
        assert_eq!(
            c.category_for_kind(ContentKind::Audiobook).as_deref(),
            Some("books-r"),
            "{imp}"
        );
        assert_eq!(
            c.category_for_kind(ContentKind::Radio).as_deref(),
            Some("radio"),
            "{imp}"
        );
    }
}

#[test]
fn settings_saved_before_the_new_keys_still_build_and_behave_as_before() {
    // An old provider row: no audiobook_category or radio_category at all.
    let tmp = tempfile::tempdir().unwrap();
    let ctx = BuildContext::default();
    for (imp, movie, tv) in CATEGORY_CLIENTS {
        let old = with(
            base(imp, tmp.path()),
            json!({ "movie_category": movie, "tv_category": tv, "book_category": "books-old", "music_category": "" }),
        );
        let c = build(imp, &old, &ctx).unwrap_or_else(|e| panic!("{imp}: {e}"));
        assert_eq!(
            c.category_for_kind(ContentKind::Audiobook).as_deref(),
            Some("books-old"),
            "{imp}"
        );
        assert_eq!(
            c.category_for_kind(ContentKind::Radio).as_deref(),
            Some("books-old"),
            "{imp}"
        );
    }
}

#[test]
fn blackhole_has_audiobook_and_radio_watch_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = BuildContext::default();
    let (books, audio, radio) = (tmp.path().join("b"), tmp.path().join("a"), tmp.path().join("r"));
    // Own folders: each kind reports its own category.
    let s = with(
        base("usenet_blackhole", tmp.path()),
        json!({ "book_folder": books, "audiobook_folder": audio, "radio_folder": radio }),
    );
    let c = build("usenet_blackhole", &s, &ctx).unwrap();
    assert_eq!(
        c.category_for_kind(ContentKind::Ebook).as_deref(),
        Some(blackhole::BOOK_CATEGORY)
    );
    assert_eq!(
        c.category_for_kind(ContentKind::Audiobook).as_deref(),
        Some(blackhole::AUDIOBOOK_CATEGORY)
    );
    assert_eq!(
        c.category_for_kind(ContentKind::Radio).as_deref(),
        Some(blackhole::RADIO_CATEGORY)
    );
    // Empty = today's behaviour: audiobooks and radio follow the book folder.
    let s = with(
        base("usenet_blackhole", tmp.path()),
        json!({ "book_folder": books, "audiobook_folder": "", "radio_folder": "" }),
    );
    let c = build("usenet_blackhole", &s, &ctx).unwrap();
    assert_eq!(
        c.category_for_kind(ContentKind::Audiobook).as_deref(),
        Some(blackhole::BOOK_CATEGORY)
    );
    assert_eq!(
        c.category_for_kind(ContentKind::Radio).as_deref(),
        Some(blackhole::BOOK_CATEGORY)
    );
    // No folders at all: no category.
    let c = build("usenet_blackhole", &base("usenet_blackhole", tmp.path()), &ctx).unwrap();
    assert_eq!(c.category_for_kind(ContentKind::Audiobook), None);
    assert_eq!(c.category_for_kind(ContentKind::Radio), None);
}
