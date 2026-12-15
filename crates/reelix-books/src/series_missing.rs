//! Books a series is missing (`GET /bookseries/missing`): books of a series that are in the
//! library's stored metadata but neither held nor monitored. Reads the database only.

use std::collections::{BTreeMap, HashMap, HashSet};

use reelix_api_types::books::{
    AuthorDto, BookDto, SeriesLeftOutDto, SeriesMissingBookDto, SeriesMissingDto, SeriesMissingQuery,
    SeriesMissingSeriesDto,
};
use reelix_core::BookFormat;

use crate::BooksService;
use crate::error::Result;
use crate::metadata::is_future;
use crate::repo::books::BookFilter;
use crate::repo::series::position_sort;
use crate::repo::{authors, clean, series};
use crate::service::{file_for, monitored_for, profile_of};

const BOX_SET_WORDS: [&str; 7] = [
    "box set",
    "boxed set",
    "boxset",
    "omnibus",
    "trilogy",
    "complete series",
    "complete collection",
];

/// A range such as `1-3` or `1–3`, or a title that names a box set.
fn is_box_set(title: &str, position: Option<&str>) -> bool {
    let lower = title.to_lowercase();
    if BOX_SET_WORDS.iter().any(|w| lower.contains(w)) {
        return true;
    }
    position.is_some_and(|p| {
        let p = p.trim().trim_start_matches('#');
        p.char_indices().any(|(i, c)| {
            (c == '-' || c == '–' || c == '—')
                && i > 0
                && p[..i].ends_with(|d: char| d.is_ascii_digit())
                && p[i + c.len_utf8()..].starts_with(|d: char| d.is_ascii_digit())
        })
    })
}

fn held(b: &BookDto) -> bool {
    BookFormat::ALL
        .iter()
        .any(|f| file_for(b, *f).is_some() || monitored_for(b, *f))
}

impl BooksService {
    /// For each series, the books to add: a format counts for a series when one of its books is
    /// held or monitored in that format and the author has a profile for it. Left out (and
    /// counted): unmonitored authors, box sets, books with no position, books not released yet
    /// (only when `include_unreleased` is false) and books whose position another book already holds.
    pub async fn series_missing(&self, q: &SeriesMissingQuery) -> Result<SeriesMissingDto> {
        let all = series::list(&self.db).await?;
        let books: HashMap<i64, BookDto> = self
            .load_books(BookFilter::default())
            .await?
            .into_iter()
            .map(|b| (b.id, b))
            .collect();
        let authors: HashMap<i64, AuthorDto> = authors::load(&self.db, None)
            .await?
            .into_iter()
            .map(|a| (a.id, a))
            .collect();
        let today = self.today();
        let mut out = SeriesMissingDto::default();
        let mut distinct = HashSet::new();
        let mut counted: HashSet<(i64, &'static str)> = HashSet::new();
        for s in all.iter().filter(|s| q.series_id.is_none_or(|id| id == s.id)) {
            let members: Vec<(&BookDto, Option<String>)> = s
                .books
                .iter()
                .filter_map(|(pos, id)| {
                    books
                        .get(id)
                        .map(|b| (b, Some(pos.clone()).filter(|p| !p.is_empty())))
                })
                .collect();
            let formats_in: Vec<BookFormat> = BookFormat::ALL
                .iter()
                .copied()
                .filter(|f| {
                    members
                        .iter()
                        .any(|(b, _)| file_for(b, *f).is_some() || monitored_for(b, *f))
                })
                .collect();
            // Positions already taken by a held book, and by a book listed below.
            let mut taken: HashMap<i64, i64> = HashMap::new();
            for (b, pos) in &members {
                if held(b)
                    && let Some(k) = position_sort(pos.as_deref())
                {
                    taken.insert((k * 100.0) as i64, b.id);
                }
            }
            let mut titles: HashSet<String> = members
                .iter()
                .filter(|(b, _)| held(b))
                .map(|(b, _)| clean(&b.title))
                .collect();
            let mut listed: BTreeMap<(i64, i64), SeriesMissingBookDto> = BTreeMap::new();
            for (b, pos) in &members {
                let formats: Vec<BookFormat> = formats_in
                    .iter()
                    .copied()
                    .filter(|f| !monitored_for(b, *f) && file_for(b, *f).is_none())
                    .collect();
                if formats.is_empty() {
                    continue;
                }
                let Some(a) = authors.get(&b.author_id) else {
                    continue;
                };
                let formats: Vec<BookFormat> = formats
                    .into_iter()
                    .filter(|f| profile_of(a, *f).is_some())
                    .collect();
                if formats.is_empty() {
                    continue;
                }
                let mut left = |kind: &'static str, f: &mut u32| {
                    if counted.insert((b.id, kind)) {
                        *f += 1;
                    }
                };
                let key = position_sort(pos.as_deref());
                if !a.monitored {
                    left("author", &mut out.left_out.author_not_monitored);
                } else if is_box_set(&b.title, pos.as_deref()) {
                    left("box", &mut out.left_out.box_sets);
                } else if key.is_none() {
                    left("pos", &mut out.left_out.no_position);
                } else if !q.include_unreleased && is_future(b.release_date, b.year, today) {
                    left("future", &mut out.left_out.not_released);
                } else {
                    let k = (key.unwrap_or(0.0) * 100.0) as i64;
                    let same_position =
                        taken.get(&k).is_some_and(|id| *id != b.id) || listed.keys().any(|(p, _)| *p == k);
                    let same_title = !titles.insert(clean(&b.title)) && !held(b);
                    if same_position || same_title {
                        left("dup", &mut out.left_out.duplicates);
                    } else {
                        listed.insert(
                            (k, b.id),
                            SeriesMissingBookDto {
                                book_id: b.id,
                                title: b.title.clone(),
                                author_name: b.author_name.clone(),
                                position: pos.clone(),
                                release_date: b.release_date,
                                not_released: is_future(b.release_date, b.year, today),
                                formats,
                            },
                        );
                    }
                }
            }
            if !listed.is_empty() {
                distinct.extend(listed.values().map(|b| b.book_id));
                out.series.push(SeriesMissingSeriesDto {
                    id: s.id,
                    title: s.title.clone(),
                    books: listed.into_values().collect(),
                });
            }
        }
        out.series_count = out.series.len() as u32;
        out.book_count = distinct.len() as u32;
        Ok(out)
    }
}
