//! The parts of a title page every kind shares, like in the apps (D121): picture, genres, one
//! line of facts, Play and the trailer on top; critics, cast and information below.

use maud::{Html, html};

use super::pages::{poster_size, sized};
use super::{Ctx, duration, icon};
use crate::catalog::{TitleDetail, TitleFile};
use crate::metadata::facts::{CastMember, Facts};
use crate::probe::StreamKind;

/// Where "Play" on top leads: the file and what the button says.
pub(super) struct Play {
    pub file: i64,
    pub label: String,
}

/// Wikidata names genres in lower case where the language has no label of its own.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn score_source(source: &str) -> &str {
    match source {
        "rotten_tomatoes" => "Rotten Tomatoes",
        "metacritic" => "Metacritic",
        "imdb" => "IMDb",
        "tvmaze" => "TVmaze",
        other => other,
    }
}

/// "4K", "HD" or nothing, from the file's video stream.
fn quality(file: &TitleFile) -> Option<&'static str> {
    let height = file
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video)?
        .height?;
    match height {
        2000.. => Some("4K"),
        720.. => Some("HD"),
        _ => None,
    }
}

/// `files` are the title's files, the one "Play" starts first.
pub(super) fn head(
    ctx: &Ctx,
    title: &TitleDetail,
    facts: &Facts,
    files: &[&TitleFile],
    age: Option<u8>,
    play: Option<Play>,
) -> Html {
    let t = ctx.t;
    let summary = &title.summary;
    let book = summary.kind == "book";
    let line: Vec<String> = [
        files
            .first()
            .filter(|_| summary.kind == "movie")
            .and_then(|f| f.duration)
            .map(duration),
        age.map(|a| format!("{} {a}", t.from_age)),
        files.first().and_then(|f| quality(f)).map(str::to_owned),
    ]
    .into_iter()
    .flatten()
    .chain(
        facts
            .scores
            .iter()
            .map(|s| format!("{} {}", score_source(&s.source), s.value)),
    )
    .collect();
    // A book has no trailer; every other title gets the video somebody names, else the search.
    let trailer = (!book).then(|| {
        facts
            .trailer
            .as_ref()
            .map(|v| v.youtube_id.clone())
            .or_else(|| {
                let qid = title.wikidata_id.as_deref()?;
                crate::trailer::known(&ctx.state, summary.kind == "series", qid)
            })
            .map_or_else(
                || crate::trailer::search_url(&summary.name, summary.year),
                |id| crate::trailer::watch_url(&id),
            )
    });
    let genres: Vec<String> = facts
        .genres
        .iter()
        .take(4)
        .map(|g| capitalized(g))
        .collect();
    html! {
        section.title-head.has-backdrop[summary.backdrop.is_some()] {
            @if let Some(backdrop) = &summary.backdrop {
                img.title-backdrop src=(sized(backdrop, 1920)) alt="" width="1280" height="720" decoding="async";
            }
            @if let Some(poster) = &summary.poster {
                @let (w, h) = poster_size(summary.poster_aspect);
                img.title-poster src=(sized(poster, 640)) alt="" width=(w) height=(h) decoding="async";
            }
            div.title-info {
                @if !genres.is_empty() { p.title-genres { (genres.join(" · ")) } }
                @if !line.is_empty() { p.card-meta { (line.join(" · ")) } }
                @if play.is_some() || trailer.is_some() {
                    div.actions {
                        @if let Some(play) = &play {
                            a.btn.primary href=(format!("/watch/{}", play.file)) { (icon("play")) (play.label) }
                        }
                        @if let Some(url) = &trailer {
                            a.btn.secondary href=(url) target="_blank" rel="noopener noreferrer" title=(t.opens_youtube) {
                                (icon("video")) (t.trailer)
                            }
                        }
                    }
                }
                @if let Some(text) = &title.overview { p.overview { (text) } }
            }
        }
    }
}

/// What critics say, cast and crew, and the facts by name; nothing for a title nobody knows more
/// about.
pub(super) fn facts(ctx: &Ctx, title: &TitleDetail, facts: &Facts, seasons: usize) -> Html {
    let t = ctx.t;
    let summary = &title.summary;
    let member = |m: &CastMember, role: Option<&str>| {
        html! {
            li.person {
                span.portrait {
                    (icon("user"))
                    // Over the symbol: app.js takes a portrait away that does not load.
                    @if let Some(photo) = &m.photo { img data-optional src=(photo) alt="" loading="lazy" decoding="async"; }
                }
                span.card-title { (m.name) }
                @if let Some(role) = role { span.card-meta { (role) } }
            }
        }
    };
    // Facts cached before people carried their id name the directors only.
    let directed: Vec<CastMember> = if facts.directed_by.is_empty() {
        let named = |name: &String| CastMember {
            name: name.clone(),
            role: None,
            photo: None,
            qid: None,
        };
        facts.directors.iter().map(named).collect()
    } else {
        facts.directed_by.clone()
    };
    let list = |names: &[String]| (!names.is_empty()).then(|| names.join(", "));
    let genres: Vec<String> = facts.genres.iter().map(|g| capitalized(g)).collect();
    let rows: Vec<(&str, String)> = [
        (t.info_released, summary.year.map(|y| y.to_string())),
        (t.info_seasons, (seasons > 0).then(|| seasons.to_string())),
        (t.info_genres, list(&genres)),
        (t.info_director, list(&facts.directors)),
        (t.info_studio, list(&facts.studios)),
        (t.info_countries, list(&facts.countries)),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name, value?)))
    .collect();
    html! {
        @if let Some(reception) = &facts.reception {
            section.card #critics {
                h2.card-heading { (t.critics_heading) }
                p.overview lang=(reception.language) { (reception.text) }
                p.caption { a href=(reception.url) target="_blank" rel="noopener noreferrer" { (t.from_wikipedia) } }
            }
        }
        @if !facts.cast.is_empty() || !directed.is_empty() {
            section.card #cast {
                h2.card-heading { (t.cast_heading) }
                // Scrolls sideways, so the keyboard needs a way in.
                ul.shelf.people tabindex="0" aria-label=(t.cast_heading) {
                    @for m in &facts.cast { (member(m, m.role.as_deref())) }
                    @for m in &directed { (member(m, Some(t.info_director))) }
                }
            }
        }
        // The year alone is in the heading already.
        @if rows.len() > 1 {
            section.card #facts {
                h2.card-heading { (t.info_heading) }
                dl.facts {
                    @for (name, value) in &rows { dt { (name) } dd { (value) } }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::capitalized;
    use crate::server::router;
    use crate::server::testing::*;

    #[test]
    fn genres_start_with_a_capital() {
        assert_eq!(capitalized("young adult fiction"), "Young adult fiction");
        assert_eq!(capitalized("äh"), "Äh");
        assert_eq!(capitalized(""), "");
    }

    /// The page shows what the server knows at once: picture, genres, scores, people, Play and
    /// the trailer; a title without any of it stays a plain page with one Play button.
    #[tokio::test]
    async fn the_title_page_shows_picture_and_facts() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let page = async |uri: &str| -> String {
            let response = send_raw(&app, request("GET", uri, Some(&owner), json!(null))).await;
            let bytes = http_body_util::BodyExt::collect(response.into_body())
                .await
                .unwrap()
                .to_bytes();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let facts = json!({
            "version": crate::metadata::facts::FACTS_VERSION, "genres": ["science fiction", "drama"],
            "scores": [{"source": "rotten_tomatoes", "value": "72%"}],
            "cast": [{"name": "Ada", "role": "Captain", "photo": "/api/v1/people/Q5/photo", "qid": "Q5"}],
            "directors": ["Bo"], "studios": ["Studio X"], "countries": ["France"],
            "trailer": {"youtube_id": "abcdefghijk", "url": "https://www.youtube.com/watch?v=abcdefghijk"},
            "reception": {"text": "Critics liked it.", "url": "https://en.wikipedia.org/wiki/A", "language": "en"}
        });
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '/f', 0);
                     INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at) VALUES
                       (1, 'movie', 'Known', 2016, 'Q1', 0, 0), (2, 'movie', 'Plain & <b>', NULL, NULL, 0, 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, duration, scanned_at, title_id)
                       VALUES (11, 1, 'a.mkv', 1, 0, 6960, 0, 1), (12, 1, 'b.mkv', 1, 0, NULL, 0, 2),
                              (13, 1, 'a2.mkv', 1, 0, 6960, 0, 1);
                     INSERT INTO artwork (title_id, kind, source, path, mime, version, aspect, fetched_at) VALUES
                       (1, 'poster', 'embedded', 'p', 'image/jpeg', 'v1', 0.667, 0),
                       (1, 'backdrop', 'embedded', 'b', 'image/jpeg', 'v2', 1.78, 0);
                     INSERT INTO title_facts (title_id, facts, fetched_at, refresh_at) VALUES (1, '{}', 0, 4102444800);",
                    facts.to_string().replace('\'', "''")
                ))
            })
            .unwrap()
            .unwrap();

        let html = page("/titles/1").await;
        for part in [
            "artwork/backdrop?v=v2&amp;w=1920",
            "artwork/poster?v=v1&amp;w=640",
            "Science fiction · Drama",
            "1:56:00 · Rotten Tomatoes 72%",
            "href=\"/watch/11\"",
            "https://www.youtube.com/watch?v=abcdefghijk",
            "Critics liked it.",
            "/api/v1/people/Q5/photo",
            "Captain",
            "Studio X",
            "France",
        ] {
            assert!(html.contains(part), "{part}: {html}");
        }
        // One main action; two versions keep their own buttons.
        assert_eq!(html.matches("btn primary").count(), 1, "{html}");
        assert_eq!(html.matches("href=\"/watch/").count(), 3, "{html}");

        let html = page("/titles/2").await;
        assert!(!html.contains("title-backdrop") && !html.contains("id=\"facts\""));
        assert!(
            html.contains("results?search_query=Plain%20%26%20%3Cb%3E%20Trailer"),
            "{html}"
        );
        assert_eq!(html.matches("href=\"/watch/12\"").count(), 1, "{html}");
    }
}
