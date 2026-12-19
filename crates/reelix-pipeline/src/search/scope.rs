//! Searching a whole series, show or collection of audiobooks or radio (fork issue #95).
//!
//! - **Scopes**: a radio show or one of its series, a book series or an author's books. One
//!   to three queries per scope (`{show}`, `{show} complete`; `{show} Series 2`,
//!   `{show} complete series`; `{author} {series}`; `{author}`), radio in the radio categories
//!   plus Audio and Other ([`query::radio_query`]), audiobooks in the audiobook categories.
//!   Results are cached for 30 minutes per query; indexers in back-off are skipped by the
//!   provider layer.
//! - **Every release** is classified ([`reelix_parser::classify_pack`]) and mapped to the
//!   scope's items: `covers` (wanted items it holds), `already_have` (items in the library or
//!   in the queue, including a queued pack's items) and `unmapped` (numbers the scope does not
//!   list). Releases that name another show or author, video, blocklisted releases and
//!   releases that hold nothing missing are rejected with the reason. The best first: packs
//!   that may be preferred (complete, or three items or more), then coverage, then an exact
//!   scope, then seeders ([`reelix_parser::pack_rank`]).
//! - **Grabbing** a listed release sends it in the right category and attaches it to the items
//!   it covers, so the pack import (`ActivityService::import_pack`) files it.
//! - **Automatic searches** (`pack_search` jobs and the scheduled radio search) go pack first:
//!   one scope query, then single-item searches for what no pack covered. `search.packs`
//!   decides whether a pack is grabbed on its own ([`PackMode`]); a show whose scheduled
//!   episode searches found nothing rests for `cooldown_days`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use reelix_api_types::books::BookSearchRequest;
use reelix_api_types::content::ContentSearchKind;
use reelix_api_types::pipeline::{
    GrabRequest, PackMode, PackSearchRequest, PackSettings, RejectionDto, ReleaseDto, ScopeKind,
};
use reelix_api_types::radio::{RadioEpisodeStatus, RadioSearchRequest};
use reelix_core::{BookFormat, ContentKind};
use reelix_import::matching::normalize_title;
use reelix_indexers::{RadioScope, ReleaseInfo, SearchQuery};
use reelix_parser::{
    PackCoverage, PackInfo, PackKind, PackScope, classify_pack, pack_rank, parse_book, parse_radio,
};
use reelix_radio::WantedEpisode;

use super::{Cached, PackGrab, Result, SearchError, SearchService, SearchSummary, lock, mapping, query};
use crate::store::{ContentRef, FormatRef, GrabbedRelease, blocklist, tracked};

/// `search.packs` ([`PackSettings`]).
pub const PACK_SETTINGS_KEY: &str = "search.packs";
/// Show id → time (ms) until which scheduled episode searches leave the show out.
const COOLDOWN_KEY: &str = "search.packs.cooldown";
/// Shows whose packs are grabbed on their own after one was grabbed by hand.
const ALLOWED_KEY: &str = "search.packs.allowed_shows";
/// How long scope query results are reused.
const SCOPE_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
/// A scheduled radio search tries a pack first only for shows missing this many episodes.
const PACK_FIRST_MIN_WANTED: usize = 3;

/// Books of a scope: `(series position, book id)`.
type Members = Vec<(Option<u32>, i64)>;

/// One item of a scope.
#[derive(Debug, Clone)]
struct Item {
    id: i64,
    /// Radio series number or book series position.
    group: Option<u32>,
    wanted: bool,
    have: bool,
    queued: bool,
    radio: Option<WantedEpisode>,
}

impl Item {
    fn missing(&self) -> bool {
        self.wanted && !self.have && !self.queued
    }
}

/// A show, series or author with its items and queries.
struct Scope {
    kind: ContentKind,
    wanted_scope: PackScope,
    /// Show title, or series title for books.
    name: String,
    author: Option<String>,
    show_id: Option<i64>,
    items: Vec<Item>,
    queries: Vec<SearchQuery>,
    /// Books of the scope (single-book matching).
    books: Vec<reelix_api_types::books::BookDto>,
}

/// A judged release.
struct Judged {
    info: ReleaseInfo,
    pack: PackInfo,
    covers: Vec<i64>,
    already_have: Vec<i64>,
    unmapped: Vec<String>,
    rejections: Vec<String>,
    coverage: PackCoverage,
    video: bool,
}

/// A release of a scope search with its coverage (for automatic grabs).
pub struct ScopeRelease {
    pub release: ReleaseDto,
    pub coverage: PackCoverage,
}

fn leading_number(s: &str) -> Option<u32> {
    let digits: String = s.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl SearchService {
    /// The `search.packs` settings.
    pub async fn pack_settings(&self) -> Result<PackSettings> {
        Ok(self
            .db
            .settings()
            .get::<PackSettings>(PACK_SETTINGS_KEY)
            .await?
            .unwrap_or_default())
    }

    pub async fn set_pack_settings(&self, s: PackSettings) -> Result<PackSettings> {
        if s.cooldown_days > PackSettings::MAX_COOLDOWN_DAYS {
            return Err(SearchError::Validation(format!(
                "cooldown_days must be at most {}",
                PackSettings::MAX_COOLDOWN_DAYS
            )));
        }
        self.db.settings().set(PACK_SETTINGS_KEY, &s).await?;
        Ok(s)
    }

    async fn allowed_shows(&self) -> Result<HashSet<i64>> {
        Ok(self
            .db
            .settings()
            .get::<HashSet<i64>>(ALLOWED_KEY)
            .await?
            .unwrap_or_default())
    }

    /// Remembers that a pack of this show was grabbed by hand.
    pub(crate) async fn allow_packs_for_show(&self, show_id: i64) -> Result<()> {
        let mut set = self.allowed_shows().await?;
        if set.insert(show_id) {
            self.db.settings().set(ALLOWED_KEY, &set).await?;
        }
        Ok(())
    }

    async fn cooldowns(&self) -> Result<HashMap<i64, i64>> {
        Ok(self
            .db
            .settings()
            .get::<HashMap<i64, i64>>(COOLDOWN_KEY)
            .await?
            .unwrap_or_default())
    }

    /// Ids of books and radio episodes already in the queue (single items and packs).
    async fn queued_items(&self) -> Result<(HashSet<i64>, HashSet<i64>)> {
        let (mut radio, mut books) = (HashSet::new(), HashSet::new());
        for t in tracked::active(&self.db).await? {
            if let Some(id) = t.content.radio_episode_id {
                radio.insert(id);
            }
            if let Some((id, BookFormat::Audiobook)) = t.content.book_ref() {
                books.insert(id);
            }
            match t.content_kind {
                Some(ContentKind::Radio) => radio.extend(&t.content_ids),
                Some(ContentKind::Audiobook) => books.extend(&t.content_ids),
                _ => {}
            }
        }
        Ok((radio, books))
    }

    /// The items and queries of a scope.
    async fn scope(&self, kind: ScopeKind, id: i64) -> Result<Scope> {
        let (queued_radio, queued_books) = self.queued_items().await?;
        match kind {
            ScopeKind::RadioShow | ScopeKind::RadioSeries => {
                let radio = self.radio_svc()?;
                let (show_id, series) = match kind {
                    ScopeKind::RadioSeries => {
                        let s = radio.get_series(id).await.map_err(radio_err)?;
                        (s.show_id, Some(s))
                    }
                    _ => (id, None),
                };
                let show = radio.get_show(show_id).await.map_err(radio_err)?;
                let all = radio.show_episodes(show_id).await.map_err(radio_err)?;
                let items = all
                    .episodes
                    .into_iter()
                    .filter(|e| series.as_ref().is_none_or(|s| e.series_id == s.id))
                    .map(|e| {
                        let w = WantedEpisode::of(&show, e.clone());
                        Item {
                            id: e.id,
                            group: Some(w.series_number),
                            wanted: e.status == RadioEpisodeStatus::Wanted,
                            have: e.file_id.is_some() || e.filed_path.is_some(),
                            queued: queued_radio.contains(&e.id),
                            radio: Some(w),
                        }
                    })
                    .collect();
                let title = show.title.trim().to_owned();
                let terms = match &series {
                    Some(s) => match s.number {
                        Some(n) => vec![format!("{title} Series {n}"), format!("{title} complete series")],
                        None => vec![format!(
                            "{title} {}",
                            s.title.clone().unwrap_or_else(|| "complete series".into())
                        )],
                    },
                    None => vec![title.clone(), format!("{title} complete")],
                };
                Ok(Scope {
                    kind: ContentKind::Radio,
                    wanted_scope: if series.is_some() {
                        PackScope::Series
                    } else {
                        PackScope::Show
                    },
                    name: title,
                    author: None,
                    show_id: Some(show_id),
                    items,
                    queries: terms
                        .into_iter()
                        .map(|t| query::radio_query(t, RadioScope::Show))
                        .collect(),
                    books: Vec::new(),
                })
            }
            ScopeKind::BookSeries | ScopeKind::Author => {
                let books = self.books_svc()?;
                let all = books
                    .search_api()
                    .books_for_matching()
                    .await
                    .map_err(|e| SearchError::Unavailable(e.to_string()))?;
                let (name, author, members): (String, Option<String>, Members) = match kind {
                    ScopeKind::BookSeries => {
                        let s = books
                            .book_series()
                            .await
                            .map_err(|e| SearchError::Unavailable(e.to_string()))?
                            .into_iter()
                            .find(|s| s.id == id)
                            .ok_or_else(|| SearchError::NotFound(format!("book series {id} not found")))?;
                        let mut count: HashMap<&str, usize> = HashMap::new();
                        for (_, b) in &s.books {
                            if let Some(b) = all.iter().find(|x| x.id == *b) {
                                *count.entry(b.author_name.as_str()).or_default() += 1;
                            }
                        }
                        let author = count
                            .into_iter()
                            .max_by_key(|(_, n)| *n)
                            .map(|(a, _)| a.to_owned());
                        let members = s.books.iter().map(|(p, b)| (leading_number(p), *b)).collect();
                        (s.title, author, members)
                    }
                    _ => {
                        let a = books
                            .get_author(id)
                            .await
                            .map_err(|_| SearchError::NotFound(format!("author {id} not found")))?;
                        let members = all
                            .iter()
                            .filter(|b| b.author_id == id)
                            .map(|b| (None, b.id))
                            .collect();
                        (a.name.clone(), Some(a.name), members)
                    }
                };
                let by_id: HashMap<i64, &reelix_api_types::books::BookDto> =
                    all.iter().map(|b| (b.id, b)).collect();
                let mut items = Vec::new();
                let mut scope_books = Vec::new();
                for (group, bid) in members {
                    let Some(b) = by_id.get(&bid) else { continue };
                    items.push(Item {
                        id: bid,
                        group,
                        wanted: b.monitored_audiobook,
                        have: b.audiobook_file.is_some(),
                        queued: queued_books.contains(&bid),
                        radio: None,
                    });
                    scope_books.push((*b).clone());
                }
                let mut q = match kind {
                    ScopeKind::BookSeries => {
                        SearchQuery::book(author.clone().unwrap_or_default(), name.clone())
                    }
                    _ => SearchQuery::book(name.clone(), String::new()),
                };
                q.book_format = Some(BookFormat::Audiobook);
                Ok(Scope {
                    kind: ContentKind::Audiobook,
                    wanted_scope: match kind {
                        ScopeKind::BookSeries => PackScope::Series,
                        _ => PackScope::Collection,
                    },
                    name,
                    author,
                    show_id: None,
                    items,
                    queries: vec![q],
                    books: scope_books,
                })
            }
        }
    }

    /// Indexer results for the scope's queries, reused for 30 minutes per query.
    async fn scope_results(&self, s: &Scope, interactive: bool) -> Vec<ReleaseInfo> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for q in &s.queries {
            let key = serde_json::to_string(q).unwrap_or_default();
            let hit = {
                let mut cache = lock(&self.scope_cache);
                cache.retain(|_, (at, _)| at.elapsed() < SCOPE_CACHE_TTL);
                cache.get(&key).map(|(_, r)| r.clone())
            };
            let found = match hit {
                Some(r) => r,
                None => {
                    let r = self.query_all(std::slice::from_ref(q), interactive).await;
                    lock(&self.scope_cache).insert(key, (Instant::now(), r.clone()));
                    r
                }
            };
            for i in found {
                if seen.insert((i.indexer_id, i.guid.clone())) {
                    out.push(i);
                }
            }
        }
        out
    }

    /// Judges one release against a scope.
    async fn judge(&self, s: &Scope, info: ReleaseInfo, blocked: &[blocklist::BlocklistEntry]) -> Judged {
        let mut rejections = Vec::new();
        let kind = if s.kind == ContentKind::Radio {
            PackKind::Radio
        } else {
            PackKind::Audiobook
        };
        let pack = classify_pack(&info.title, info.size, kind);
        let video = mapping::reject_video(&info).is_err();
        if let Err(e) = mapping::reject_video(&info) {
            rejections.push(e);
        }
        if let Some(k) = mapping::release_kind(&info)
            .filter(|k| matches!(k, ContentKind::Movie | ContentKind::Series | ContentKind::Ebook))
        {
            rejections.push(format!("Release is in the {} category", k.as_str()));
        }
        let raw = normalize_title(&info.title);
        let mut single: Vec<i64> = Vec::new();
        if s.kind == ContentKind::Radio {
            let p = parse_radio(&info.title);
            if !names_show(&s.name, &info.title) {
                rejections.push(format!("Wrong show: {:?} is not {}", p.show, s.name));
            }
            if pack.scope == PackScope::Single {
                single = s
                    .items
                    .iter()
                    .filter(|i| {
                        i.radio
                            .as_ref()
                            .is_some_and(|w| reelix_radio::search::episode_matches(w, &p).is_ok())
                    })
                    .map(|i| i.id)
                    .collect();
            }
        } else {
            let names = [s.author.as_deref(), Some(s.name.as_str())];
            let named = names
                .into_iter()
                .flatten()
                .map(normalize_title)
                .filter(|n| !n.is_empty())
                .any(|n| raw.contains(&n));
            if !named {
                rejections.push(format!("Release does not name {}", s.name));
            }
            if pack.scope == PackScope::Single
                && let Ok(books) = self.books_svc()
                && let Ok(Some((id, _))) = books
                    .search_api()
                    .match_release_in(&s.books, &parse_book(&info.title, Some(BookFormat::Audiobook)))
                    .await
            {
                single.push(id);
            }
        }
        if blocklist::is_blocked(blocked, &info.title, info.info_hash.as_deref()) {
            rejections.push("Release is blocklisted".into());
        }
        let years = pack.from.is_some_and(|f| f >= 1900);
        let mut unmapped = Vec::new();
        let named: Vec<&Item> = match pack.scope {
            PackScope::Single => s.items.iter().filter(|i| single.contains(&i.id)).collect(),
            PackScope::Range | PackScope::Series if pack.from.is_some() && !years => {
                let groups: HashSet<u32> = s.items.iter().filter_map(|i| i.group).collect();
                if let (Some(a), Some(b)) = (pack.from, pack.to)
                    && b - a < 50
                {
                    let label = if s.kind == ContentKind::Radio {
                        "Series"
                    } else {
                        "Book"
                    };
                    unmapped.extend(
                        (a..=b)
                            .filter(|n| !groups.contains(n))
                            .map(|n| format!("{label} {n}")),
                    );
                }
                s.items
                    .iter()
                    .filter(|i| i.group.is_some_and(|g| pack.includes(g)))
                    .collect()
            }
            PackScope::Series if s.wanted_scope != PackScope::Series && s.kind == ContentKind::Radio => {
                unmapped.push("a series it does not number".into());
                Vec::new()
            }
            _ => s.items.iter().collect(),
        };
        let covers: Vec<i64> = named.iter().filter(|i| i.missing()).map(|i| i.id).collect();
        let already_have: Vec<i64> = named
            .iter()
            .filter(|i| i.have || i.queued)
            .map(|i| i.id)
            .collect();
        if covers.is_empty() {
            rejections.push(if already_have.is_empty() {
                "Holds nothing that is missing".into()
            } else {
                "Everything it holds is already in the library or the queue".into()
            });
        }
        let coverage = PackCoverage {
            wanted: s.items.iter().filter(|i| i.missing()).count() as u32,
            covers: covers.len() as u32,
            already_have: already_have.len() as u32,
        };
        Judged {
            info,
            pack,
            covers,
            already_have,
            unmapped,
            rejections,
            coverage,
            video,
        }
    }

    /// A show's, series' or author's releases, best first, cached for a grab.
    pub async fn scope_search(
        &self,
        kind: ScopeKind,
        id: i64,
        interactive: bool,
    ) -> Result<Vec<ScopeRelease>> {
        let s = self.scope(kind, id).await?;
        let infos = self.scope_results(&s, interactive).await;
        let (blocked, _) = blocklist::list(&self.db, 0, 10_000).await?;
        let mut judged = Vec::with_capacity(infos.len());
        for info in infos {
            judged.push(self.judge(&s, info, &blocked).await);
        }
        let key = |j: &Judged| {
            pack_rank(
                &j.pack,
                &j.coverage,
                s.wanted_scope,
                0,
                j.video,
                j.info.seeders.unwrap_or(0),
            )
        };
        judged.sort_by_key(|j| std::cmp::Reverse((j.rejections.is_empty(), key(j))));
        let n = judged.len() as u32;
        let now = chrono::Utc::now();
        let at = Instant::now();
        let mut out = Vec::with_capacity(judged.len());
        let mut cache = lock(&self.cache);
        cache.retain(|_, c| at.duration_since(c.at) < self.opts.cache_ttl);
        for (i, j) in judged.into_iter().enumerate() {
            let snapshot = snapshot_info(&j.info, s.kind);
            cache.insert(
                (j.info.indexer_id, j.info.guid.clone()),
                Cached {
                    release: snapshot.clone(),
                    movie_id: None,
                    episode_ids: Vec::new(),
                    content: ContentRef::default(),
                    rejections: j.rejections.clone(),
                    at,
                    pack: Some(PackGrab {
                        kind: s.kind,
                        ids: j.covers.clone(),
                        show_id: s.show_id,
                    }),
                },
            );
            out.push(ScopeRelease {
                coverage: j.coverage,
                release: release_row(&j, &snapshot, n - i as u32, now),
            });
        }
        Ok(out)
    }

    /// `GET /radio/shows/{id}/releases` and the other scope lists: the rows of
    /// [`Self::scope_search`].
    pub async fn scope_releases(&self, kind: ScopeKind, id: i64) -> Result<Vec<ReleaseDto>> {
        Ok(self
            .scope_search(kind, id, true)
            .await?
            .into_iter()
            .map(|r| r.release)
            .collect())
    }

    /// Pack first for one scope: grabs the best pack when `search.packs` allows it (auto, or a
    /// show allowed after a hand grab), it covers every missing item and its words are sure.
    /// Returns the item ids now covered.
    async fn pack_first(
        &self,
        kind: ScopeKind,
        id: i64,
        settings: &PackSettings,
        interactive: bool,
        sum: &mut SearchSummary,
    ) -> Result<Vec<i64>> {
        if settings.mode == PackMode::Off {
            return Ok(Vec::new());
        }
        sum.searched += 1;
        let found = self.scope_search(kind, id, interactive).await?;
        let Some(best) = found
            .into_iter()
            .find(|r| r.release.accepted && r.coverage.may_be_preferred())
        else {
            return Ok(Vec::new());
        };
        let show = match kind {
            ScopeKind::RadioShow => Some(id),
            ScopeKind::RadioSeries => self.radio_svc()?.get_series(id).await.ok().map(|s| s.show_id),
            _ => None,
        };
        let allowed = settings.mode == PackMode::Auto
            || match show {
                Some(s) => self.allowed_shows().await?.contains(&s),
                None => false,
            };
        let sure = best
            .release
            .pack
            .as_ref()
            .is_some_and(|p| p.confidence == reelix_parser::PackConfidence::High);
        if !(allowed && sure && best.coverage.is_full()) {
            tracing::info!(title = %best.release.title, covers = best.coverage.covers, "pack found, waiting for an OK (search.packs)");
            sum.pending += 1;
            return Ok(Vec::new());
        }
        let r = &best.release;
        self.grab_request(&GrabRequest {
            guid: r.guid.clone(),
            indexer_id: r.indexer_id,
            force: false,
            movie_id: None,
            episode_ids: None,
            download_client_id: None,
            download_url: None,
            title: None,
            content_kind: None,
            categories: Vec::new(),
        })
        .await?;
        sum.grabbed += 1;
        Ok(r.covers.clone())
    }

    /// Executes a `pack_search` job: pack first, then single-item searches for the missing items
    /// no pack covered.
    pub async fn run_pack_search(
        &self,
        req: &PackSearchRequest,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<SearchSummary> {
        let settings = self.pack_settings().await?;
        let mut sum = SearchSummary::default();
        let covered = self
            .pack_first(req.kind, req.id, &settings, false, &mut sum)
            .await?;
        let s = self.scope(req.kind, req.id).await?;
        let rest: Vec<i64> = s
            .items
            .iter()
            .filter(|i| i.missing() && !covered.contains(&i.id))
            .map(|i| i.id)
            .collect();
        if rest.is_empty() || stop() {
            return Ok(sum);
        }
        let more = match s.kind {
            ContentKind::Radio => {
                self.run_radio_search(
                    &RadioSearchRequest {
                        kind: ContentSearchKind::Item,
                        ids: rest,
                    },
                    stop,
                )
                .await?
            }
            _ => {
                self.run_book_search(
                    &BookSearchRequest {
                        kind: ContentSearchKind::Item,
                        ids: rest,
                        format: Some(BookFormat::Audiobook),
                    },
                    stop,
                )
                .await?
            }
        };
        sum.searched += more.searched;
        sum.grabbed += more.grabbed;
        sum.pending += more.pending;
        tracing::info!(kind = ?req.kind, id = req.id, searched = sum.searched, grabbed = sum.grabbed, pending = sum.pending, "pack search finished");
        Ok(sum)
    }

    /// Scheduled radio search, pack first per show: shows missing three or more episodes get one
    /// show query first; a show whose episode searches found nothing rests for the cool-down.
    /// Returns the targets left for the per-episode searches.
    pub(crate) async fn radio_pack_first(
        &self,
        targets: Vec<reelix_radio::RadioTarget>,
        scheduled: bool,
        sum: &mut SearchSummary,
    ) -> Result<Vec<Vec<reelix_radio::RadioTarget>>> {
        let settings = self.pack_settings().await?;
        let mut by_show: Vec<(i64, Vec<reelix_radio::RadioTarget>)> = Vec::new();
        for t in targets {
            let show = t.episode.show_id;
            match by_show.iter_mut().find(|(s, _)| *s == show) {
                Some((_, v)) => v.push(t),
                None => by_show.push((show, vec![t])),
            }
        }
        let cooldowns = if scheduled {
            self.cooldowns().await?
        } else {
            HashMap::new()
        };
        let now = now_ms();
        let mut out = Vec::new();
        for (show, mut group) in by_show {
            if cooldowns.get(&show).is_some_and(|until| *until > now) {
                tracing::debug!(
                    show,
                    "radio show resting after an empty search (search.packs cool-down)"
                );
                continue;
            }
            if settings.mode != PackMode::Off && group.len() >= PACK_FIRST_MIN_WANTED {
                match self
                    .pack_first(ScopeKind::RadioShow, show, &settings, false, sum)
                    .await
                {
                    Ok(covered) => group.retain(|t| !covered.contains(&t.episode_id())),
                    Err(e) => tracing::warn!(show, error = %e, "pack search failed"),
                }
            }
            if !group.is_empty() {
                out.push(group);
            }
        }
        Ok(out)
    }

    /// Starts the cool-down of a show whose scheduled episode searches found nothing.
    pub(crate) async fn rest_show(&self, show_id: i64) -> Result<()> {
        let days = self.pack_settings().await?.cooldown_days;
        if days == 0 {
            return Ok(());
        }
        let mut map = self.cooldowns().await?;
        let now = now_ms();
        map.retain(|_, until| *until > now);
        map.insert(show_id, now + i64::from(days) * 86_400_000);
        self.db.settings().set(COOLDOWN_KEY, &map).await?;
        Ok(())
    }
}

/// Whether a release names the show: the parsed show matches, or the name starts with the
/// show's title (a pack name says more after the show: `Show Complete Series 1-2`).
fn names_show(show: &str, title: &str) -> bool {
    if reelix_radio::search::show_matches(show, &parse_radio(title)) {
        return true;
    }
    let want = normalize_title(show);
    want.len() >= 4 && normalize_title(title).starts_with(&want)
}

fn radio_err(e: reelix_radio::RadioError) -> SearchError {
    match e {
        reelix_radio::RadioError::NotFound(m) => SearchError::NotFound(m),
        other => SearchError::Unavailable(other.to_string()),
    }
}

/// What a grab of a scope release sends and remembers.
fn snapshot_info(i: &ReleaseInfo, kind: ContentKind) -> GrabbedRelease {
    let (quality, group) = if kind == ContentKind::Radio {
        let p = parse_radio(&i.title);
        (p.quality, p.release_group)
    } else {
        let p = parse_book(&i.title, Some(BookFormat::Audiobook));
        (p.quality, p.release_group)
    };
    GrabbedRelease {
        guid: i.guid.clone(),
        title: i.title.clone(),
        indexer_id: Some(i.indexer_id),
        indexer: i.indexer.clone(),
        protocol: i.protocol,
        size: i.size,
        publish_date: i.publish_date,
        download_url: i.download_url.clone(),
        magnet_url: i.magnet_url.clone(),
        info_url: i.info_url.clone(),
        info_hash: i.info_hash.clone(),
        seeders: i.seeders,
        quality,
        languages: Vec::new(),
        release_group: group,
        custom_formats: Vec::<FormatRef>::new(),
        format_score: 0,
        indexer_flags: i
            .indexer_flags
            .iter()
            .filter_map(|f| serde_json::to_value(f).ok()?.as_str().map(String::from))
            .collect(),
        seed_ratio: i.minimum_ratio,
        seed_time_minutes: i.minimum_seed_time.map(|s| s.div_ceil(60) as u32),
        soulseek: i.soulseek.clone(),
    }
}

fn release_row(j: &Judged, g: &GrabbedRelease, rank: u32, now: chrono::DateTime<chrono::Utc>) -> ReleaseDto {
    let i = &j.info;
    ReleaseDto {
        guid: i.guid.clone(),
        title: i.title.clone(),
        indexer_id: i.indexer_id,
        indexer: i.indexer.clone(),
        protocol: i.protocol,
        size: i.size,
        publish_date: i.publish_date,
        age_minutes: i.publish_date.map(|p| (now - p).num_minutes()),
        seeders: i.seeders,
        peers: i.peers,
        quality: g.quality,
        languages: Vec::new(),
        release_group: g.release_group.clone(),
        custom_formats: Vec::new(),
        format_score: 0,
        indexer_flags: g.indexer_flags.clone(),
        info_url: i.info_url.clone(),
        accepted: j.rejections.is_empty(),
        rejections: j
            .rejections
            .iter()
            .map(|r| RejectionDto {
                reason: r.clone(),
                kind: "permanent".into(),
                spec: "pack".into(),
            })
            .collect(),
        rank,
        movie_id: None,
        series_id: None,
        episodes: Vec::new(),
        full_season: false,
        book_id: None,
        book_format: None,
        album_id: None,
        soulseek: i.soulseek.clone(),
        pack: Some(j.pack.clone()),
        covers: j.covers.clone(),
        already_have: j.already_have.clone(),
        unmapped: j.unmapped.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_name_their_show_first() {
        assert!(names_show("The News Quiz", "The.News.Quiz.S20E03.MP3"));
        assert!(names_show(
            "Cabin Pressure",
            "Cabin Pressure Complete Series 1-4 MP3"
        ));
        assert!(names_show("Cabin Pressure", "Cabin.Pressure.Series.2.MP3"));
        assert!(!names_show("Cabin Pressure", "The Now Show S01E01"));
        assert!(!names_show("Cabin Pressure", "Pressure Cabin S01E01"));
    }

    #[test]
    fn leading_numbers() {
        assert_eq!(leading_number("3"), Some(3));
        assert_eq!(leading_number("12.5"), Some(12));
        assert_eq!(leading_number(" 2 "), Some(2));
        assert_eq!(leading_number("one"), None);
    }
}
