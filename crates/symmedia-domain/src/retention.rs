//! Cleanup plan (M2a phase 7; R23, R38, ADR 0004). IO-free.
//!
//! A rule picks watched files older than its delay, skips protected ones and stops at its
//! amount limit. Every registered history source must be complete and fresh, otherwise the
//! plan is blocked: it still shows what would go, but nothing may be moved (R38, [I3] pattern 3).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Days after the last "watched" before a file may go.
    pub watched_days: u32,
    /// At most this many files per run.
    pub max_per_run: u32,
    /// History sources must have completed a full fetch within this many hours.
    pub fresh_hours: u32,
}

impl Default for Rule {
    /// Default rule: watched movies after one day, at most 50 per run, history not
    /// older than 48 hours (ADR 0004).
    fn default() -> Self {
        Self {
            watched_days: 1,
            max_per_run: 50,
            fresh_hours: 48,
        }
    }
}

/// One file in a library the rule covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFacts {
    pub file_id: i64,
    pub title_id: i64,
    pub size: i64,
    /// Tagged "behalten" (keep).
    pub keep: bool,
    /// Latest "watched" from this server or any history source since the file is there.
    pub watched_at: Option<i64>,
    /// Someone started it again after that and has not finished.
    pub in_progress: bool,
}

/// A registered history source (Plex, Jellyfin, Emby).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub last_complete_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub file_id: i64,
    pub title_id: i64,
    pub size: i64,
    pub watched_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skip {
    pub file_id: i64,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Why nothing may be moved now; empty when the plan may run.
    pub blocked: Vec<String>,
    /// Oldest watched first, at most `max_per_run`.
    pub selected: Vec<Pick>,
    /// Due but beyond the amount limit; next run.
    pub over_limit: usize,
    /// Watched and due, but protected.
    pub skipped: Vec<Skip>,
    pub bytes: i64,
}

impl Plan {
    pub fn may_run(&self) -> bool {
        self.blocked.is_empty()
    }
}

/// Why a source blocks: never fetched completely, or the last complete fetch is too old.
pub fn source_blocks(rule: &Rule, source: &Source, now: i64) -> Option<String> {
    match source.last_complete_at {
        None => Some(format!("{}: history never fetched completely", source.name)),
        Some(at) if now - at > i64::from(rule.fresh_hours) * 3600 => Some(format!(
            "{}: last complete history is {} h old (limit {} h)",
            source.name,
            (now - at) / 3600,
            rule.fresh_hours
        )),
        Some(_) => None,
    }
}

pub fn plan(rule: &Rule, files: &[FileFacts], sources: &[Source], now: i64) -> Plan {
    let mut out = Plan {
        blocked: sources
            .iter()
            .filter_map(|s| source_blocks(rule, s, now))
            .collect(),
        ..Plan::default()
    };
    let due_before = now - i64::from(rule.watched_days) * 86_400;
    let mut due: Vec<Pick> = Vec::new();
    for f in files {
        let Some(watched_at) = f.watched_at.filter(|at| *at <= due_before) else {
            continue;
        };
        let reason = if f.keep {
            Some("keep")
        } else if f.in_progress {
            Some("in_progress")
        } else {
            None
        };
        match reason {
            Some(r) => out.skipped.push(Skip {
                file_id: f.file_id,
                reason: r.into(),
            }),
            None => due.push(Pick {
                file_id: f.file_id,
                title_id: f.title_id,
                size: f.size,
                watched_at,
            }),
        }
    }
    due.sort_by_key(|p| (p.watched_at, p.file_id));
    let limit = rule.max_per_run as usize;
    out.over_limit = due.len().saturating_sub(limit);
    due.truncate(limit);
    out.bytes = due.iter().map(|p| p.size).sum();
    out.selected = due;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_800_000_000;

    fn file(id: i64, watched_days_ago: Option<i64>) -> FileFacts {
        FileFacts {
            file_id: id,
            title_id: id,
            size: 1000 * id,
            keep: false,
            watched_at: watched_days_ago.map(|d| NOW - d * DAY),
            in_progress: false,
        }
    }

    #[test]
    fn picks_watched_files_oldest_first_and_stops_at_the_limit() {
        let rule = Rule {
            max_per_run: 2,
            ..Rule::default()
        };
        let mut kept = file(5, Some(9));
        kept.keep = true;
        let mut started = file(6, Some(9));
        started.in_progress = true;
        let files = [
            file(1, Some(2)),
            file(2, Some(10)),
            file(3, None),
            file(4, Some(0)),
            kept,
            started,
            file(7, Some(5)),
        ];
        let p = plan(&rule, &files, &[], NOW);
        assert!(p.may_run());
        let ids: Vec<i64> = p.selected.iter().map(|s| s.file_id).collect();
        assert_eq!(ids, vec![2, 7]);
        assert_eq!(p.over_limit, 1, "file 1 waits for the next run");
        assert_eq!(p.bytes, 2000 + 7000);
        let skipped: Vec<(i64, &str)> = p
            .skipped
            .iter()
            .map(|s| (s.file_id, s.reason.as_str()))
            .collect();
        assert_eq!(skipped, vec![(5, "keep"), (6, "in_progress")]);
    }

    #[test]
    fn an_incomplete_or_stale_history_blocks_the_plan() {
        let rule = Rule::default();
        let files = [file(1, Some(3))];
        let fresh = Source {
            name: "Plex".into(),
            last_complete_at: Some(NOW - 47 * 3600),
        };
        assert!(plan(&rule, &files, std::slice::from_ref(&fresh), NOW).may_run());
        let never = Source {
            name: "Jellyfin".into(),
            last_complete_at: None,
        };
        let stale = Source {
            name: "Emby".into(),
            last_complete_at: Some(NOW - 49 * 3600),
        };
        let p = plan(&rule, &files, &[fresh, never, stale], NOW);
        assert!(!p.may_run());
        assert_eq!(
            p.blocked,
            vec![
                "Jellyfin: history never fetched completely".to_owned(),
                "Emby: last complete history is 49 h old (limit 48 h)".to_owned()
            ]
        );
        assert_eq!(p.selected.len(), 1, "the preview still shows what would go");
    }
}
