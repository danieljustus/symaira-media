//! Age ratings (R14, phase 6). Ratings come from Wikidata for the systems spike S5 found
//! reliable (`ratings.json`, a copy of `research/spikes/s5/ratings.json`). A parent can set a
//! manual age per title; it wins over every system. Kids profiles and accounts with an age
//! limit see only titles whose age for the server's country is known and within the limit.

use std::sync::OnceLock;

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth;
use crate::store::{Store, StoreError};

const RATINGS_JSON: &str = include_str!("../ratings.json");

/// Pseudo system for the manual age a parent sets.
pub const MANUAL: &str = "manual";

#[derive(Debug, Deserialize)]
pub struct System {
    pub id: String,
    /// ISO 3166-1 code; `None` for systems without a national authority (never reliable).
    pub country: Option<String>,
    pub property: String,
    pub reliable: bool,
    pub values: Vec<SystemValue>,
}

#[derive(Debug, Deserialize)]
pub struct SystemValue {
    pub qid: String,
    pub label: String,
    pub min_age: u8,
}

#[derive(Deserialize)]
struct File {
    systems: Vec<System>,
}

/// Reliable systems only; the others are documented in S5 but never used.
pub fn systems() -> &'static [System] {
    static SYSTEMS: OnceLock<Vec<System>> = OnceLock::new();
    SYSTEMS.get_or_init(|| {
        let file: File = serde_json::from_str(RATINGS_JSON).expect("ratings.json is valid");
        file.systems
            .into_iter()
            .filter(|s| s.reliable && s.country.is_some())
            .collect()
    })
}

/// One stored rating of a title.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Rating {
    pub system: String,
    pub country: Option<String>,
    /// Wikidata item of the rating, `None` for a manual age.
    pub value: Option<String>,
    pub label: Option<String>,
    pub min_age: u8,
}

/// Ratings of a Wikidata entity, one per reliable system. Deprecated statements are ignored;
/// several values in one system (re-ratings, cuts) resolve to the strictest.
pub fn from_entity(entity: &Value) -> Vec<Rating> {
    from_entity_with(entity, systems())
}

fn from_entity_with(entity: &Value, systems: &[System]) -> Vec<Rating> {
    let mut out = Vec::new();
    for system in systems {
        let statements = entity["claims"][&system.property]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let strictest = statements
            .iter()
            .filter(|s| s["rank"].as_str() != Some("deprecated"))
            .filter_map(|s| s["mainsnak"]["datavalue"]["value"]["id"].as_str())
            .filter_map(|qid| system.values.iter().find(|v| v.qid == qid))
            .max_by_key(|v| v.min_age);
        if let Some(value) = strictest {
            out.push(Rating {
                system: system.id.clone(),
                country: system.country.clone(),
                value: Some(value.qid.clone()),
                label: Some(value.label.clone()),
                min_age: value.min_age,
            });
        }
    }
    out
}

/// SQL condition for titles visible under an age limit. `title` is the title id column. The
/// title's age is the manual age if set, else the strictest rating of the server's country;
/// without either the title stays hidden (NULL is never `<=`).
pub fn age_scope(max_age: Option<u8>, title: &str) -> String {
    let Some(limit) = max_age else {
        return String::new();
    };
    format!(
        " AND COALESCE(
            (SELECT r.min_age FROM title_rating r WHERE r.title_id = {title} AND r.system = '{MANUAL}'),
            (SELECT MAX(r.min_age) FROM title_rating r WHERE r.title_id = {title}
               AND r.country = COALESCE((SELECT value FROM server_setting WHERE key = 'country'), 'DE'))
         ) <= {limit}"
    )
}

impl Store {
    /// Replaces the Wikidata ratings of a title (the manual age stays) and marks it checked.
    pub fn replace_ratings(&self, title_id: i64, ratings: &[Rating]) -> Result<(), StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "DELETE FROM title_rating WHERE title_id = ?1 AND system <> ?2",
            params![title_id, MANUAL],
        )?;
        for r in ratings.iter().filter(|r| r.system != MANUAL) {
            tx.execute(
                "INSERT INTO title_rating (title_id, system, country, value, min_age, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    title_id,
                    r.system,
                    r.country,
                    r.value,
                    r.min_age,
                    auth::now()
                ],
            )?;
        }
        tx.execute(
            "UPDATE title SET ratings_checked = 1 WHERE id = ?1",
            [title_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sets or clears the manual age of a title.
    pub fn set_manual_age(
        &self,
        title_id: i64,
        min_age: Option<u8>,
        by: i64,
    ) -> Result<(), StoreError> {
        match min_age {
            Some(age) => self.conn().execute(
                "INSERT INTO title_rating (title_id, system, min_age, set_by, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (title_id, system) DO UPDATE SET min_age = excluded.min_age,
                    set_by = excluded.set_by, updated_at = excluded.updated_at",
                params![title_id, MANUAL, age, by, auth::now()],
            )?,
            None => self.conn().execute(
                "DELETE FROM title_rating WHERE title_id = ?1 AND system = ?2",
                params![title_id, MANUAL],
            )?,
        };
        Ok(())
    }

    pub fn title_ratings(&self, title_id: i64) -> Result<Vec<Rating>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT system, country, value, min_age FROM title_rating WHERE title_id = ?1
             ORDER BY system = 'manual' DESC, system",
        )?;
        let rows = stmt.query_map([title_id], |r| {
            let system: String = r.get(0)?;
            let value: Option<String> = r.get(2)?;
            let label = value.as_deref().and_then(|qid| {
                systems()
                    .iter()
                    .find(|s| s.id == system)
                    .and_then(|s| s.values.iter().find(|v| v.qid == qid))
                    .map(|v| v.label.clone())
            });
            Ok(Rating {
                system,
                country: r.get(1)?,
                value,
                label,
                min_age: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Titles with a Wikidata id whose ratings were never fetched (imported before phase 6).
    pub fn titles_without_ratings(&self, limit: usize) -> Result<Vec<(i64, String)>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, wikidata_id FROM title WHERE ratings_checked = 0 AND wikidata_id IS NOT NULL
             ORDER BY id LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// The age that applies to a title for `country`: manual first, else the strictest rating.
pub fn title_age(ratings: &[Rating], country: &str) -> Option<u8> {
    ratings
        .iter()
        .find(|r| r.system == MANUAL)
        .map(|r| r.min_age)
        .or_else(|| {
            ratings
                .iter()
                .filter(|r| r.country.as_deref() == Some(country))
                .map(|r| r.min_age)
                .max()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Made-up item ids; the real mapping lives in ratings.json.
    fn test_systems() -> Vec<System> {
        vec![System {
            id: "fsk".into(),
            country: Some("DE".into()),
            property: "P1981".into(),
            reliable: true,
            values: vec![
                SystemValue {
                    qid: "Q9000006".into(),
                    label: "FSK 6".into(),
                    min_age: 6,
                },
                SystemValue {
                    qid: "Q9000012".into(),
                    label: "FSK 12".into(),
                    min_age: 12,
                },
            ],
        }]
    }

    fn statement(qid: &str, rank: &str) -> Value {
        json!({"rank": rank, "mainsnak": {"datavalue": {"value": {"id": qid}}}})
    }

    #[test]
    fn strictest_non_deprecated_value_per_system() {
        let entity = json!({"claims": {"P1981": [
            statement("Q9000006", "normal"),
            statement("Q9000012", "normal"),
            statement("Q99", "normal"),
        ]}});
        let ratings = from_entity_with(&entity, &test_systems());
        assert_eq!(ratings.len(), 1);
        assert_eq!(ratings[0].min_age, 12);
        assert_eq!(ratings[0].label.as_deref(), Some("FSK 12"));

        let deprecated = json!({"claims": {"P1981": [
            statement("Q9000012", "deprecated"),
            statement("Q9000006", "preferred"),
        ]}});
        assert_eq!(from_entity_with(&deprecated, &test_systems())[0].min_age, 6);
        assert!(from_entity_with(&json!({"claims": {}}), &test_systems()).is_empty());
    }

    #[test]
    fn manual_age_wins_and_unknown_stays_unknown() {
        let fsk = Rating {
            system: "fsk".into(),
            country: Some("DE".into()),
            value: Some("Q9000012".into()),
            label: None,
            min_age: 12,
        };
        let manual = Rating {
            system: MANUAL.into(),
            country: None,
            value: None,
            label: None,
            min_age: 6,
        };
        assert_eq!(title_age(std::slice::from_ref(&fsk), "DE"), Some(12));
        assert_eq!(title_age(std::slice::from_ref(&fsk), "AT"), None);
        assert_eq!(title_age(&[fsk, manual], "DE"), Some(6));
        assert_eq!(age_scope(None, "t.id"), "");
    }

    #[test]
    fn bundled_systems_parse_and_map_unambiguously() {
        let fsk = systems()
            .iter()
            .find(|s| s.property == "P1981")
            .expect("FSK is bundled");
        assert_eq!(fsk.country.as_deref(), Some("DE"));
        let age = |qid: &str| fsk.values.iter().find(|v| v.qid == qid).map(|v| v.min_age);
        assert_eq!(age("Q20644796"), Some(12), "FSK 12");
        assert_eq!(age("Q20644798"), Some(18), "FSK 18");
        assert!(systems().iter().all(|s| s.property != "P8652"), "Netflix");
        for system in systems() {
            let mut seen = std::collections::HashSet::new();
            for value in &system.values {
                assert!(value.qid.starts_with('Q'), "{}", value.qid);
                assert!(value.min_age <= 21);
                assert!(
                    seen.insert(&value.qid),
                    "{} twice in {}",
                    value.qid,
                    system.id
                );
            }
        }
    }
}
