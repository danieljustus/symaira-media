//! Acquisition rules (M2a phase 3; R04, R21, R37, D29): device profiles, quality profiles, stored
//! release decisions and the blocklist. The decision itself is IO-free in
//! `symmedia_domain::decision`; this module resolves the rules for a wish and keeps the record.
//! Rule changes are operator actions in the web session (D34); agents propose them in phase 9.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::books::{self, BookFormat, BookTarget};
use symmedia_domain::decision::{
    self, Candidate, Existing, QualityProfile, Rules, Target, Verdict,
};
use symmedia_domain::release::{Source, VideoCodec};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::nzb::split_password;
use crate::server::AppState;
use crate::store::{Store, StoreError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceProfile {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub video_codecs: Vec<VideoCodec>,
    pub audio_codecs: Vec<String>,
    pub hdr: bool,
    pub max_height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedQualityProfile {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    #[serde(flatten)]
    pub profile: QualityProfile,
}

/// Where a candidate came from; the link has `{apikey}` in place of the key.
#[derive(Clone, Debug, Default)]
pub struct ReleaseMeta {
    pub indexer_id: Option<i64>,
    /// Direct book source (D93); `guid` then holds `id/hash` of the book.
    pub eapi_source_id: Option<i64>,
    pub protocol: Option<String>,
    pub guid: Option<String>,
    pub link: Option<String>,
}

pub struct DecisionRow<'a> {
    pub verdict: &'a Verdict,
    pub chosen: bool,
    pub meta: ReleaseMeta,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredDecision {
    pub id: i64,
    pub wanted_id: Option<i64>,
    pub run_id: String,
    pub indexer: String,
    pub name: String,
    pub size_mb: Option<i64>,
    pub outcome: String,
    pub rules: Value,
    pub preferences: Value,
    pub to_verify: Value,
    pub score: i64,
    pub created_at: i64,
    pub indexer_id: Option<i64>,
    pub protocol: Option<String>,
    pub season: Option<i64>,
    pub episodes: Value,
    pub grabbed_at: Option<i64>,
    /// Who grabbed a rejected release by hand and which rules it overrode (issue #100).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_rules: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlockEntry {
    pub id: i64,
    pub name: String,
    pub wanted_id: Option<i64>,
    pub reason: String,
    pub created_by: Option<String>,
    pub created_at: i64,
    pub until: Option<i64>,
}

const HEIGHTS: [u32; 7] = [480, 576, 720, 1080, 1440, 2160, 4320];

fn json_list<T: serde::de::DeserializeOwned>(s: String) -> rusqlite::Result<Vec<T>> {
    serde_json::from_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn device_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceProfile> {
    Ok(DeviceProfile {
        id: r.get(0)?,
        name: r.get(1)?,
        video_codecs: json_list(r.get(2)?)?,
        audio_codecs: json_list(r.get(3)?)?,
        hdr: r.get(4)?,
        max_height: r.get(5)?,
    })
}

const QUALITY_COLUMNS: &str = "id, name, min_height, max_height, preferred_height,
    upgrade_until_height, forbidden_sources, allow_poor_dubs, prefer_hevc, min_size_mb, max_size_mb,
    replace_existing";

fn quality_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<NamedQualityProfile> {
    Ok(NamedQualityProfile {
        id: r.get(0)?,
        name: r.get(1)?,
        profile: QualityProfile {
            min_height: r.get(2)?,
            max_height: r.get(3)?,
            preferred_height: r.get(4)?,
            upgrade_until_height: r.get(5)?,
            forbidden_sources: json_list(r.get(6)?)?,
            allow_poor_dubs: r.get(7)?,
            prefer_hevc: r.get(8)?,
            min_size_mb: r.get(9)?,
            max_size_mb: r.get(10)?,
            replace_existing: r.get(11)?,
        },
    })
}

/// The lowercased name, so the same release from another indexer stays blocked, also when only
/// one of them lists its password.
pub fn release_key(name: &str) -> String {
    split_password(name.trim()).0.to_lowercase()
}

impl Store {
    pub fn device_profiles(&self) -> Result<Vec<DeviceProfile>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, name, video_codecs, audio_codecs, hdr, max_height
             FROM device_profile ORDER BY id",
        )?;
        let rows = stmt.query_map([], device_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Inserts (id 0) or updates; `Err(())` when the name is taken or the id is unknown.
    pub fn save_device_profile(&self, p: &DeviceProfile) -> Result<Result<i64, ()>, StoreError> {
        let codecs = serde_json::to_string(&p.video_codecs)?;
        let audio = serde_json::to_string(&p.audio_codecs)?;
        let result = if p.id == 0 {
            self.conn()
                .execute(
                    "INSERT INTO device_profile (name, video_codecs, audio_codecs, hdr, max_height, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![p.name, codecs, audio, p.hdr, p.max_height, auth::now()],
                )
                .map(|_| self.conn().last_insert_rowid())
        } else {
            self.conn()
                .execute(
                    "UPDATE device_profile SET name = ?2, video_codecs = ?3, audio_codecs = ?4,
                     hdr = ?5, max_height = ?6 WHERE id = ?1",
                    params![p.id, p.name, codecs, audio, p.hdr, p.max_height],
                )
                .map(|n| if n == 1 { p.id } else { 0 })
        };
        match result {
            Ok(0) => Ok(Err(())),
            Ok(id) => Ok(Ok(id)),
            Err(e) if crate::invitations::is_unique_violation(&e) => Ok(Err(())),
            Err(e) => Err(e.into()),
        }
    }

    /// The last profile cannot go: the codec rule needs at least one.
    pub fn delete_device_profile(&self, id: i64) -> Result<Option<bool>, StoreError> {
        let count: i64 = self
            .conn()
            .query_row("SELECT COUNT(*) FROM device_profile", [], |r| r.get(0))?;
        let exists: bool = self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM device_profile WHERE id = ?1)",
            [id],
            |r| r.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        if count <= 1 {
            return Ok(Some(false));
        }
        self.conn()
            .execute("DELETE FROM device_profile WHERE id = ?1", [id])?;
        Ok(Some(true))
    }

    pub fn quality_profiles(&self) -> Result<Vec<NamedQualityProfile>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {QUALITY_COLUMNS} FROM quality_profile ORDER BY id"
        ))?;
        let rows = stmt.query_map([], quality_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_quality_profile(
        &self,
        p: &NamedQualityProfile,
    ) -> Result<Result<i64, ()>, StoreError> {
        let q = &p.profile;
        let sources = serde_json::to_string(&q.forbidden_sources)?;
        let result = if p.id == 0 {
            self.conn()
                .execute(
                    "INSERT INTO quality_profile (name, min_height, max_height, preferred_height,
                     upgrade_until_height, forbidden_sources, allow_poor_dubs, prefer_hevc,
                     min_size_mb, max_size_mb, created_at, replace_existing)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        p.name,
                        q.min_height,
                        q.max_height,
                        q.preferred_height,
                        q.upgrade_until_height,
                        sources,
                        q.allow_poor_dubs,
                        q.prefer_hevc,
                        q.min_size_mb,
                        q.max_size_mb,
                        auth::now(),
                        q.replace_existing
                    ],
                )
                .map(|_| self.conn().last_insert_rowid())
        } else {
            self.conn()
                .execute(
                    "UPDATE quality_profile SET name = ?2, min_height = ?3, max_height = ?4,
                     preferred_height = ?5, upgrade_until_height = ?6, forbidden_sources = ?7,
                     allow_poor_dubs = ?8, prefer_hevc = ?9, min_size_mb = ?10, max_size_mb = ?11,
                     replace_existing = ?12 WHERE id = ?1",
                    params![
                        p.id,
                        p.name,
                        q.min_height,
                        q.max_height,
                        q.preferred_height,
                        q.upgrade_until_height,
                        sources,
                        q.allow_poor_dubs,
                        q.prefer_hevc,
                        q.min_size_mb,
                        q.max_size_mb,
                        q.replace_existing
                    ],
                )
                .map(|n| if n == 1 { p.id } else { 0 })
        };
        match result {
            Ok(0) => Ok(Err(())),
            Ok(id) => Ok(Ok(id)),
            Err(e) if crate::invitations::is_unique_violation(&e) => Ok(Err(())),
            Err(e) => Err(e.into()),
        }
    }

    /// The profile each library uses: its own, else the first one.
    pub fn library_quality(&self, library: i64) -> Result<Option<i64>, StoreError> {
        let sql = "SELECT id FROM quality_profile
             ORDER BY id = (SELECT quality_profile_id FROM library WHERE id = ?1) DESC, id LIMIT 1";
        Ok(self
            .conn()
            .query_row(sql, [library], |r| r.get(0))
            .optional()?)
    }

    /// `false` when there is no such profile, or it says nothing about this kind of library.
    pub fn set_library_quality(&self, library: i64, profile: i64) -> Result<bool, StoreError> {
        let changed = self.conn().execute(
            "UPDATE library SET quality_profile_id = ?2
             WHERE id = ?1 AND kind IN ('movie', 'series')
               AND EXISTS (SELECT 1 FROM quality_profile WHERE id = ?2)",
            params![library, profile],
        )?;
        Ok(changed == 1)
    }

    /// Rules for a library kind: the first library of that kind gives the languages and its
    /// quality profile (else the first profile); every device profile feeds the codec rule.
    /// `None` when no library of that kind exists yet.
    pub fn rules_for(
        &self,
        kind: &str,
        library_id: Option<i64>,
    ) -> Result<Option<(i64, Rules)>, StoreError> {
        let library = self
            .conn()
            .query_row(
                "SELECT id, required_languages, preferred_languages, quality_profile_id
                 FROM library WHERE kind = ?1 AND (?2 IS NULL OR id = ?2) ORDER BY id LIMIT 1",
                params![kind, library_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        json_list::<String>(r.get(1)?)?,
                        json_list::<String>(r.get(2)?)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((library, required, preferred, profile_id)) = library else {
            return Ok(None);
        };
        let profile = self
            .conn()
            .query_row(
                &format!(
                    "SELECT {QUALITY_COLUMNS} FROM quality_profile
                     ORDER BY (id = ?1) DESC, id LIMIT 1"
                ),
                [profile_id],
                quality_from_row,
            )
            .optional()?
            .map(|p| p.profile)
            .unwrap_or_default();
        let devices = self.device_profiles()?;
        let codecs = decision::allowed_codecs(devices.iter().map(|d| d.video_codecs.as_slice()));
        Ok(Some((
            library,
            Rules {
                profile,
                required_languages: required,
                preferred_languages: preferred,
                codecs,
            },
        )))
    }

    /// What a wish searches for: its kind and name. Alternative names come with the indexer
    /// search by id (phase 4), which skips the title check.
    pub fn target_for_wanted(
        &self,
        wanted_id: i64,
    ) -> Result<Option<(String, Target)>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT kind, name, year, original_language FROM wanted WHERE id = ?1",
                [wanted_id],
                |r| {
                    let kind: String = r.get(0)?;
                    let series = kind == "series";
                    Ok((
                        kind,
                        Target {
                            names: vec![r.get(1)?],
                            year: r.get(2)?,
                            series,
                            season: None,
                            episode: None,
                            season_episodes: Default::default(),
                            unattended: false,
                            held_languages: Vec::new(),
                            original_language: r.get(3)?,
                        },
                    ))
                },
            )
            .optional()?)
    }

    pub fn blocked_reason(&self, name: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT reason FROM blocklist WHERE release_key = ?1
                 AND (until IS NULL OR until > ?2)",
                params![release_key(name), auth::now()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Adds or refreshes an entry; returns its id.
    pub fn block_release(
        &self,
        name: &str,
        wanted_id: Option<i64>,
        reason: &str,
        by: Option<i64>,
        until: Option<i64>,
    ) -> Result<i64, StoreError> {
        Ok(self.conn().query_row(
            "INSERT INTO blocklist (release_key, name, wanted_id, reason, created_by, created_at, until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (release_key) DO UPDATE SET reason = excluded.reason,
                 wanted_id = COALESCE(excluded.wanted_id, wanted_id), created_by = excluded.created_by,
                 created_at = excluded.created_at, until = excluded.until
             RETURNING id",
            params![release_key(name), name.trim(), wanted_id, reason, by, auth::now(), until],
            |r| r.get(0),
        )?)
    }

    pub fn unblock(&self, id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .execute("DELETE FROM blocklist WHERE id = ?1", [id])?
            == 1)
    }

    pub fn blocklist(&self) -> Result<Vec<BlockEntry>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT b.id, b.name, b.wanted_id, b.reason, a.name, b.created_at, b.until
             FROM blocklist b LEFT JOIN account a ON a.id = b.created_by
             ORDER BY b.created_at DESC, b.id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(BlockEntry {
                id: r.get(0)?,
                name: r.get(1)?,
                wanted_id: r.get(2)?,
                reason: r.get(3)?,
                created_by: r.get(4)?,
                created_at: r.get(5)?,
                until: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Stores one decision run with the reasons of every verdict (R21).
    pub fn record_decisions(
        &self,
        wanted_id: Option<i64>,
        run_id: &str,
        rows: &[DecisionRow<'_>],
    ) -> Result<(), StoreError> {
        let now = auth::now();
        for row in rows {
            let v = row.verdict;
            let outcome = match (v.accepted(), row.chosen) {
                (true, true) => "chosen",
                (true, false) => "accepted",
                _ => "rejected",
            };
            let m = &row.meta;
            self.conn().execute(
                "INSERT INTO release_decision (wanted_id, run_id, indexer, name, size_mb, outcome,
                 rules, preferences, to_verify, score, created_at, indexer_id, protocol, guid, link,
                 season, episodes, eapi_source_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                         ?18)",
                params![
                    wanted_id,
                    run_id,
                    v.candidate.indexer,
                    v.candidate.name,
                    v.candidate.size_mb.map(|s| s as i64),
                    outcome,
                    serde_json::to_string(&v.rejections)?,
                    serde_json::to_string(&v.preferences)?,
                    serde_json::to_string(&v.to_verify)?,
                    v.score,
                    now,
                    m.indexer_id,
                    m.protocol,
                    m.guid,
                    m.link,
                    v.release.season,
                    (!v.release.episodes.is_empty())
                        .then(|| serde_json::to_string(&v.release.episodes))
                        .transpose()?,
                    m.eapi_source_id
                ],
            )?;
        }
        Ok(())
    }

    pub fn decisions(&self, wanted_id: i64) -> Result<Vec<StoredDecision>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT d.id, d.wanted_id, d.run_id, d.indexer, d.name, d.size_mb, d.outcome, d.rules,
                    d.preferences, d.to_verify, d.score, d.created_at, d.indexer_id, d.protocol,
                    d.season, d.episodes, d.grabbed_at, a.name, d.override_rules
             FROM release_decision d LEFT JOIN account a ON a.id = d.override_by
             WHERE d.wanted_id = ?1
             ORDER BY d.created_at DESC, d.id",
        )?;
        let parse = |s: String| serde_json::from_str::<Value>(&s).unwrap_or(Value::Null);
        let rows = stmt.query_map([wanted_id], |r| {
            Ok(StoredDecision {
                id: r.get(0)?,
                wanted_id: r.get(1)?,
                run_id: r.get(2)?,
                indexer: r.get(3)?,
                name: split_password(&r.get::<_, String>(4)?).0,
                size_mb: r.get(5)?,
                outcome: r.get(6)?,
                rules: parse(r.get(7)?),
                preferences: parse(r.get(8)?),
                to_verify: parse(r.get(9)?),
                score: r.get(10)?,
                created_at: r.get(11)?,
                indexer_id: r.get(12)?,
                protocol: r.get(13)?,
                season: r.get(14)?,
                episodes: r.get::<_, Option<String>>(15)?.map_or(Value::Null, parse),
                grabbed_at: r.get(16)?,
                override_by: r.get(17)?,
                override_rules: r.get::<_, Option<String>>(18)?.map(parse),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Why nothing fits an open wish whose last search found releases and accepted none.
    pub fn nothing_fits(&self, wanted_id: i64) -> Result<Option<NothingFits>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT d.rules FROM release_decision d JOIN wanted w ON w.id = d.wanted_id
             WHERE w.id = ?1 AND w.state = 'monitored'
               AND w.last_search_candidates > 0 AND w.last_search_accepted = 0
               AND d.run_id = (SELECT run_id FROM release_decision
                               WHERE wanted_id = ?1 AND run_id LIKE 'search-%'
                               ORDER BY id DESC LIMIT 1)",
        )?;
        let rows = stmt.query_map([wanted_id], |r| r.get::<_, String>(0))?;
        let mut releases = Vec::new();
        for rules in rows {
            let rules: String = rules?;
            releases.push(serde_json::from_str(&rules)?);
        }
        Ok(why_nothing_fits(&releases))
    }
}

/// Why the last search of a wish took nothing although it found the title (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NothingFits {
    pub rule: String,
    /// The languages that are missing, with `language_missing`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// Rules that say a release is another title, not that it does not fit.
const OTHER_TITLE: [&str; 3] = ["title_mismatch", "year_mismatch", "episode_mismatch"];

/// The reason in `releases`, the rejections of each. The language only when every release was
/// rejected for it, because people read it as "there is none in that language"; else the most
/// frequent other rule.
fn why_nothing_fits(releases: &[Vec<symmedia_domain::decision::Finding>]) -> Option<NothingFits> {
    let of_title: Vec<_> = releases
        .iter()
        .filter(|r| !r.iter().any(|f| OTHER_TITLE.contains(&f.rule.as_str())))
        .collect();
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut missing: Vec<String> = Vec::new();
    for finding in of_title.iter().flat_map(|r| r.iter()) {
        *counts.entry(&finding.rule).or_default() += 1;
        if finding.rule == "language_missing" {
            let codes = finding.values.get("missing").into_iter();
            for code in codes.flat_map(|m| m.split(',')) {
                if !code.is_empty() && !missing.iter().any(|m| m == code) {
                    missing.push(code.to_owned());
                }
            }
        }
    }
    if counts.remove("language_missing") == Some(of_title.len()) && !missing.is_empty() {
        return Some(NothingFits {
            rule: "language_missing".into(),
            missing,
        });
    }
    let (rule, _) = counts.into_iter().rev().max_by_key(|(_, n)| *n)?;
    Some(NothingFits {
        rule: rule.to_owned(),
        missing: Vec::new(),
    })
}

/// Evaluates candidates for a wish against the stored rules and blocklist.
pub fn decide(
    s: &Store,
    kind: &str,
    library_id: Option<i64>,
    target: &Target,
    existing: Option<Existing>,
    candidates: Vec<Candidate>,
) -> Result<Option<(Rules, Vec<Verdict>)>, StoreError> {
    let Some((_, rules)) = s.rules_for(kind, library_id)? else {
        return Ok(None);
    };
    let verdicts = decide_with_rules(s, &rules, target, existing, candidates)?;
    Ok(Some((rules, verdicts)))
}

pub(crate) fn decide_with_rules(
    s: &Store,
    rules: &Rules,
    target: &Target,
    existing: Option<Existing>,
    candidates: Vec<Candidate>,
) -> Result<Vec<Verdict>, StoreError> {
    let mut blocked = std::collections::HashMap::new();
    for c in &candidates {
        if let Some(reason) = s.blocked_reason(&c.name)? {
            blocked.insert(c.name.clone(), reason);
        }
    }
    Ok(decision::choose(
        rules,
        target,
        existing,
        candidates,
        |name| blocked.get(name).cloned(),
    ))
}

pub(crate) fn requested_quality(rules: &mut Rules, height: Option<u32>) {
    if let Some(height) = height {
        rules.profile.min_height = height;
        rules.profile.max_height = height;
        rules.profile.preferred_height = height;
    }
}

/// What a book wish searches for, with the languages of its library.
pub fn book_target(
    wish: &crate::indexers::Wish,
    format: BookFormat,
    required_languages: Vec<String>,
    preferred_languages: Vec<String>,
) -> BookTarget {
    BookTarget {
        title: wish.name.clone(),
        authors: wish.authors.clone(),
        format,
        required_languages,
        preferred_languages,
    }
}

/// Evaluates candidates for a book wish: languages from the first library of the format's kind
/// (`book` for E-Books, `audiobook`); quality profiles and codecs do not apply. `None` without
/// such a library.
pub fn decide_book(
    s: &Store,
    format: BookFormat,
    wish: &crate::indexers::Wish,
    candidates: Vec<Candidate>,
) -> Result<Option<Vec<Verdict>>, StoreError> {
    let kind = match format {
        BookFormat::Ebook => "book",
        BookFormat::Audiobook => "audiobook",
    };
    let Some((_, rules)) = s.rules_for(kind, None)? else {
        return Ok(None);
    };
    let mut blocked = std::collections::HashMap::new();
    for c in &candidates {
        if let Some(reason) = s.blocked_reason(&c.name)? {
            blocked.insert(c.name.clone(), reason);
        }
    }
    let target = book_target(
        wish,
        format,
        rules.required_languages,
        rules.preferred_languages,
    );
    let verdicts = books::choose(&target, candidates, |name| blocked.get(name).cloned());
    Ok(Some(verdicts))
}

// HTTP --------------------------------------------------------------------------------------

fn validate_quality(p: &QualityProfile) -> Result<(), ApiError> {
    for h in [
        p.min_height,
        p.max_height,
        p.preferred_height,
        p.upgrade_until_height,
    ] {
        if !HEIGHTS.contains(&h) {
            return Err(ApiError::invalid(format!(
                "heights must be one of {HEIGHTS:?}"
            )));
        }
    }
    if !(p.min_height <= p.preferred_height && p.preferred_height <= p.max_height) {
        return Err(ApiError::invalid(
            "min_height <= preferred_height <= max_height is required",
        ));
    }
    if p.upgrade_until_height < p.min_height || p.upgrade_until_height > p.max_height {
        return Err(ApiError::invalid(
            "upgrade_until_height must lie between min_height and max_height",
        ));
    }
    if let (Some(min), Some(max)) = (p.min_size_mb, p.max_size_mb)
        && min > max
    {
        return Err(ApiError::invalid("min_size_mb must not exceed max_size_mb"));
    }
    Ok(())
}

fn validate_device(p: &DeviceProfile) -> Result<(), ApiError> {
    if p.video_codecs.is_empty() {
        return Err(ApiError::invalid(
            "a device profile needs at least one video codec",
        ));
    }
    if p.audio_codecs.len() > 20
        || p.audio_codecs.iter().any(|c| {
            c.is_empty()
                || c.len() > 16
                || !c
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
    {
        return Err(ApiError::invalid("audio codecs are short lowercase names"));
    }
    if !HEIGHTS.contains(&p.max_height) {
        return Err(ApiError::invalid(format!(
            "max_height must be one of {HEIGHTS:?}"
        )));
    }
    Ok(())
}

fn taken() -> ApiError {
    ApiError::conflict("name_taken", "this name is already in use")
}

pub(crate) async fn list_device_profiles(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let profiles = state
        .with_store(|s| s.device_profiles())?
        .map_err(ApiError::internal)?;
    let codecs = decision::allowed_codecs(profiles.iter().map(|d| d.video_codecs.as_slice()));
    Ok(api::ok(json!({
        "device_profiles": profiles,
        "allowed_codecs": codecs,
        "excluded_codecs": decision::EXCLUDED_CODECS,
    })))
}

async fn save_device(
    state: AppState,
    mut body: DeviceProfile,
    id: i64,
) -> Result<Response, ApiError> {
    body.name = api::clean_name(&body.name, 80)?;
    validate_device(&body)?;
    body.id = id;
    let saved = state
        .with_store(|s| s.save_device_profile(&body))?
        .map_err(ApiError::internal)?;
    match saved {
        Ok(id) => {
            body.id = id;
            Ok((
                StatusCode::CREATED,
                api::ok(json!({ "device_profile": body })),
            )
                .into_response())
        }
        Err(()) if id != 0 => Err(ApiError::not_found()),
        Err(()) => Err(taken()),
    }
}

pub(crate) async fn create_device_profile(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<DeviceProfile>,
) -> Result<Response, ApiError> {
    save_device(state, body, 0).await
}

pub(crate) async fn update_device_profile(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<DeviceProfile>,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    let exists = state
        .with_store(|s| s.device_profiles())?
        .map_err(ApiError::internal)?
        .iter()
        .any(|p| p.id == id);
    if !exists {
        return Err(ApiError::not_found());
    }
    let mut response = save_device(state, body, id).await?;
    *response.status_mut() = StatusCode::OK;
    Ok(response)
}

pub(crate) async fn delete_device_profile(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    match state
        .with_store(|s| s.delete_device_profile(id))?
        .map_err(ApiError::internal)?
    {
        None => Err(ApiError::not_found()),
        Some(false) => Err(ApiError::conflict(
            "last_device_profile",
            "the codec rule needs at least one device profile",
        )),
        Some(true) => Ok(StatusCode::NO_CONTENT),
    }
}

pub(crate) async fn list_quality_profiles(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let profiles = state
        .with_store(|s| s.quality_profiles())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({
        "quality_profiles": profiles,
        "heights": HEIGHTS,
        "sources": Source::ALL,
    })))
}

async fn save_quality(
    state: AppState,
    mut body: NamedQualityProfile,
    id: i64,
) -> Result<NamedQualityProfile, ApiError> {
    body.name = api::clean_name(&body.name, 80)?;
    validate_quality(&body.profile)?;
    body.id = id;
    match state
        .with_store(|s| s.save_quality_profile(&body))?
        .map_err(ApiError::internal)?
    {
        Ok(id) => {
            body.id = id;
            // The switch starts the job that replaces films; without it this does nothing.
            crate::upgrades::enqueue(&state, 60);
            Ok(body)
        }
        Err(()) => Err(taken()),
    }
}

pub(crate) async fn create_quality_profile(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<NamedQualityProfile>,
) -> Result<Response, ApiError> {
    let saved = save_quality(state, body, 0).await?;
    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "quality_profile": saved })),
    )
        .into_response())
}

pub(crate) async fn update_quality_profile(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<NamedQualityProfile>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let exists = state
        .with_store(|s| s.quality_profiles())?
        .map_err(ApiError::internal)?
        .iter()
        .any(|p| p.id == id);
    if !exists {
        return Err(ApiError::not_found());
    }
    let saved = save_quality(state, body, id).await?;
    Ok(api::ok(json!({ "quality_profile": saved })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LibraryQuality {
    quality_profile_id: i64,
}

pub(crate) async fn set_library_quality(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<LibraryQuality>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    let set = state.with_store(|s| -> Result<bool, StoreError> {
        Ok(s.library(id, &caller.effective.libraries)?.is_some()
            && s.set_library_quality(id, body.quality_profile_id)?)
    })?;
    if !set.map_err(ApiError::internal)? {
        return Err(ApiError::not_found());
    }
    // The profile may be one that replaces films.
    crate::upgrades::enqueue(&state, 60);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct Preview {
    /// Rules and target from a wish ...
    wanted_id: Option<i64>,
    /// ... or given directly.
    kind: Option<String>,
    target: Option<Target>,
    library_id: Option<i64>,
    existing: Option<Existing>,
    #[serde(default)]
    candidates: Vec<Candidate>,
    /// Plain release names, one candidate each.
    #[serde(default)]
    names: Vec<String>,
}

fn verdict_json(v: &Verdict, chosen: bool) -> Value {
    json!({
        "name": v.candidate.name,
        "indexer": v.candidate.indexer,
        "size_mb": v.candidate.size_mb,
        "outcome": if chosen { "chosen" } else if v.accepted() { "accepted" } else { "rejected" },
        "rejections": v.rejections,
        "preferences": v.preferences,
        "score": v.score,
        "to_verify": v.to_verify,
        "release": v.release,
    })
}

/// `POST /api/v1/decisions/preview`: what the decision would do with these names; nothing is
/// stored. The operator's tool for checking rules against real release names.
pub(crate) async fn preview(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<Preview>,
) -> Result<Json<Value>, ApiError> {
    let mut candidates = body.candidates;
    candidates.extend(
        body.names
            .iter()
            .map(|n| n.trim())
            .filter(|n| !n.is_empty())
            .map(|n| Candidate {
                name: n.to_owned(),
                indexer: "preview".into(),
                size_mb: None,
                id_match: false,
                default_language: None,
            }),
    );
    if candidates.is_empty() || candidates.len() > 200 {
        return Err(ApiError::invalid("give 1 to 200 release names"));
    }
    if candidates.iter().any(|c| c.name.chars().count() > 300) {
        return Err(ApiError::invalid(
            "release names have at most 300 characters",
        ));
    }
    let value = state.with_store(|s| -> Result<Value, ApiError> {
        let (kind, target) = match (body.wanted_id, body.kind, body.target) {
            (Some(id), _, _) => s
                .target_for_wanted(id)
                .map_err(ApiError::internal)?
                .ok_or_else(ApiError::not_found)?,
            (None, Some(kind), Some(target)) if kind == "movie" || kind == "series" => {
                (kind, target)
            }
            _ => {
                return Err(ApiError::invalid(
                    "give wanted_id, or kind (movie, series) and target",
                ));
            }
        };
        let (rules, verdicts) = decide(
            s,
            &kind,
            body.library_id,
            &target,
            body.existing,
            candidates,
        )
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("no_library", "there is no library of this kind yet"))?;
        let chosen = verdicts.iter().position(Verdict::accepted);
        Ok(json!({
            "rules": rules,
            "target": target,
            "verdicts": verdicts.iter().enumerate()
                .map(|(i, v)| verdict_json(v, Some(i) == chosen)).collect::<Vec<_>>(),
        }))
    })??;
    Ok(api::ok(value))
}

#[derive(Deserialize)]
pub(crate) struct DecisionQuery {
    wanted: i64,
}

pub(crate) async fn list_decisions(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<DecisionQuery>,
) -> Result<Json<Value>, ApiError> {
    let decisions = state
        .with_store(|s| {
            let libraries = &caller.effective.libraries;
            if !crate::commands::wish_in_scope(s, libraries, Some(q.wanted))? {
                return Ok(Vec::new());
            }
            s.decisions(q.wanted)
        })?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "decisions": decisions })))
}

pub(crate) async fn list_blocklist(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let entries = state
        .with_store(|s| s.blocklist())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "blocklist": entries })))
}

#[derive(Deserialize)]
pub(crate) struct NewBlock {
    name: String,
    reason: String,
    wanted_id: Option<i64>,
}

pub(crate) async fn add_block(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<NewBlock>,
) -> Result<Response, ApiError> {
    let name = body.name.trim();
    let reason = body.reason.trim();
    if name.is_empty() || name.chars().count() > 300 {
        return Err(ApiError::invalid("name must have 1 to 300 characters"));
    }
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(ApiError::invalid("reason must have 1 to 500 characters"));
    }
    let id = state
        .with_store(|s| {
            s.block_release(name, body.wanted_id, reason, Some(caller.account.id), None)
        })?
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, api::ok(json!({ "id": id }))).into_response())
}

pub(crate) async fn remove_block(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    if state
        .with_store(|s| s.unblock(id))?
        .map_err(ApiError::internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::testing::*;

    /// Phase 3 over the API: the seeded profiles give the default rules, the preview explains each
    /// verdict, a device profile that adds AV1 does not lift the hard exclusion, the blocklist
    /// rejects, and members without the acquisition right see nothing.
    #[tokio::test]
    async fn rules_and_decisions_over_the_api() {
        let dir = tempfile::tempdir().unwrap();
        let films = dir.path().join("Filme");
        std::fs::create_dir_all(&films).unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data).unwrap();
        let app = crate::server::router(AppState::new(store));
        let owner = owner_token(&app).await;
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Filme", "kind": "movie", "path": films, "required_languages": ["ger"], "preferred_languages": ["ger", "eng"]}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let (_, devices) = send(
            &app,
            request("GET", "/api/v1/device-profiles", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(devices["allowed_codecs"], json!(["h264", "hevc"]));
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/device-profiles",
                Some(&owner),
                json!({"name": "Fernseher", "video_codecs": ["h264", "av1", "vvc"], "audio_codecs": ["aac"], "hdr": false, "max_height": 2160}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, devices) = send(
            &app,
            request("GET", "/api/v1/device-profiles", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(
            devices["allowed_codecs"],
            json!(["h264", "hevc"]),
            "AV1 and VVC stay out"
        );

        let names = [
            "Ein.guter.Anwalt.2026.GERMAN.DL.720p.WEB.h264-SAUERKRAUT",
            "Ein.guter.Anwalt.2026.GERMAN.DL.1080p.WEB.h264-SAUERKRAUT",
            "Ein.guter.Anwalt.2026.GERMAN.DL.2160p.WEB.AV1-X",
            "Ein.guter.Anwalt.2026.1080p.WEB.h264-ENG",
        ];
        let preview = |extra: Value| {
            let app = app.clone();
            let owner = owner.clone();
            let mut body = json!({"kind": "movie", "target": {"names": ["Ein guter Anwalt"], "year": 2026}, "names": names});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            async move {
                send(
                    &app,
                    request("POST", "/api/v1/decisions/preview", Some(&owner), body),
                )
                .await
            }
        };
        let (status, body) = preview(json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let v = body["verdicts"].as_array().unwrap();
        assert_eq!(v[0]["name"], names[1]);
        assert_eq!(v[0]["outcome"], "chosen");
        assert_eq!(v[1]["outcome"], "accepted");
        let rejected: Vec<(&str, &str)> = v[2..]
            .iter()
            .map(|x| {
                (
                    x["name"].as_str().unwrap(),
                    x["rejections"][0]["rule"].as_str().unwrap(),
                )
            })
            .collect();
        assert!(rejected.contains(&(names[2], "codec_excluded")));
        assert!(rejected.contains(&(names[3], "language_missing")));

        // Stricter profile: only 2160p; then every name above is too small or excluded.
        let (_, profiles) = send(
            &app,
            request("GET", "/api/v1/quality-profiles", Some(&owner), Value::Null),
        )
        .await;
        let mut standard = profiles["quality_profiles"][0].clone();
        standard["min_height"] = json!(2160);
        standard["preferred_height"] = json!(2160);
        standard["upgrade_until_height"] = json!(2160);
        let (status, body) = send(
            &app,
            request(
                "PUT",
                "/api/v1/quality-profiles/1",
                Some(&owner),
                standard.clone(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, body) = preview(json!({})).await;
        assert!(
            body["verdicts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["outcome"] == "rejected")
        );
        standard["min_height"] = json!(4320);
        let (status, _) = send(
            &app,
            request(
                "PUT",
                "/api/v1/quality-profiles/1",
                Some(&owner),
                standard.clone(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "min above preferred");
        standard["min_height"] = json!(720);
        standard["preferred_height"] = json!(1080);
        standard["upgrade_until_height"] = json!(1080);
        send(
            &app,
            request("PUT", "/api/v1/quality-profiles/1", Some(&owner), standard),
        )
        .await;

        // Blocklist: the chosen release is blocked, the 720p one moves up.
        let (status, _) = send(
            &app,
            request("POST", "/api/v1/blocklist", Some(&owner), json!({"name": names[1].to_uppercase(), "reason": "import: keine deutsche Tonspur"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, body) = preview(json!({})).await;
        assert_eq!(body["verdicts"][0]["name"], names[0]);
        let blocked = body["verdicts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == names[1])
            .unwrap();
        assert_eq!(
            blocked["rejections"][0]["values"]["reason"],
            "import: keine deutsche Tonspur"
        );
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/blocklist", Some(&owner), Value::Null),
        )
        .await;
        let id = list["blocklist"][0]["id"].as_i64().unwrap();
        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/blocklist/{id}"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // Upgrade: a 720p file is in the library; 1080p is an upgrade, 720p is not.
        let (_, body) = preview(json!({"existing": {"height": 720, "source": "web"}})).await;
        assert_eq!(body["verdicts"][0]["name"], names[1]);
        let same = body["verdicts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == names[0])
            .unwrap();
        assert_eq!(same["rejections"][0]["rule"], "not_an_upgrade");

        // Without a series library there is nothing to decide against.
        let (status, body) = send(
            &app,
            request("POST", "/api/v1/decisions/preview", Some(&owner), json!({"kind": "series", "target": {"names": ["X"], "series": true}, "names": ["X.S01E01.German.720p.WEB.h264-Y"]})),
        )
        .await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (StatusCode::CONFLICT, Some("no_library"))
        );
    }
}
