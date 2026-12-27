//! The fixed episode selection recorded at request time (not a rolling series subscription).

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use symmedia_domain::release::Release;

use crate::store::{Store, StoreError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesScope {
    pub season: u32,
    pub episode: Option<u32>,
    pub episodes: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) library_id: Option<i64>,
}

impl SeriesScope {
    pub(crate) fn matches(&self, release: &Release, missing: &[u32]) -> bool {
        !missing.is_empty()
            && release.season == Some(self.season)
            && match &release.episodes[..] {
                [] => self.episode.is_none(),
                [number] => missing.contains(number),
                // One media file is currently assigned to one episode in the catalog.
                _ => false,
            }
    }

    pub(crate) fn label(&self) -> String {
        match self.episode {
            Some(episode) => format!("S{:02}E{episode:02}", self.season),
            None => format!("S{:02}", self.season),
        }
    }

    pub(crate) fn missing(
        &self,
        store: &Store,
        tvmaze: Option<i64>,
    ) -> Result<Vec<u32>, StoreError> {
        let library = match self.library_id {
            Some(id) => Some(id),
            None => store.first_series_library(&symmedia_domain::permissions::Libraries::All)?,
        };
        let mut stmt = store.conn().prepare(
            "SELECT DISTINCT e.number FROM episode e JOIN title t ON t.id = e.title_id
             JOIN media_file f ON f.episode_id = e.id WHERE t.tvmaze_id = ?1 AND e.season = ?2
             AND f.library_id = ?3 AND f.stream_download_id IS NULL",
        )?;
        let present = stmt
            .query_map(params![tvmaze, self.season, library], |r| {
                r.get::<_, u32>(0)
            })?
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        Ok(self
            .episodes
            .iter()
            .copied()
            .filter(|e| !present.contains(e))
            .collect())
    }
}

pub(crate) fn json_column<T: serde::de::DeserializeOwned>(
    r: &rusqlite::Row<'_>,
    col: usize,
) -> rusqlite::Result<Option<T>> {
    r.get::<_, Option<String>>(col)?
        .map(|s| {
            serde_json::from_str(&s).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    col,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        })
        .transpose()
}

impl Store {
    pub(crate) fn first_series_library(
        &self,
        libraries: &symmedia_domain::permissions::Libraries,
    ) -> Result<Option<i64>, StoreError> {
        Ok(self
            .list_libraries(libraries)?
            .into_iter()
            .filter(|l| l.kind == crate::library::LibraryKind::Series)
            .map(|l| l.id)
            .min())
    }

    pub(crate) fn scoped_wish(&self, wanted_id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT scope IS NOT NULL OR replacement IS NOT NULL FROM wanted WHERE id = ?1",
                [wanted_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }
}
