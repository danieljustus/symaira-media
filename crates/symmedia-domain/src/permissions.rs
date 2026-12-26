//! Accounts' permission sets, templates and effective rights (ADR 0011, 02b Abschnitt 3).

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Closed permission catalogue. Names are part of the API contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    Play,
    PlayTranscode,
    Remote,
    Discover,
    RequestMovie,
    RequestSeries,
    RequestAutoMovie,
    RequestAutoSeries,
    RequestBook,
    RequestAutoBook,
    RequestUhd,
    Approve,
    LibraryEdit,
    LibraryDelete,
    AcquisitionManage,
    UsersManage,
    ServerManage,
    ProfilesManage,
}

impl Permission {
    pub const ALL: [Permission; 18] = [
        Self::Play,
        Self::PlayTranscode,
        Self::Remote,
        Self::Discover,
        Self::RequestMovie,
        Self::RequestSeries,
        Self::RequestAutoMovie,
        Self::RequestAutoSeries,
        Self::RequestBook,
        Self::RequestAutoBook,
        Self::RequestUhd,
        Self::Approve,
        Self::LibraryEdit,
        Self::LibraryDelete,
        Self::AcquisitionManage,
        Self::UsersManage,
        Self::ServerManage,
        Self::ProfilesManage,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::PlayTranscode => "play.transcode",
            Self::Remote => "remote",
            Self::Discover => "discover",
            Self::RequestMovie => "request.movie",
            Self::RequestSeries => "request.series",
            Self::RequestAutoMovie => "request.auto.movie",
            Self::RequestAutoSeries => "request.auto.series",
            Self::RequestBook => "request.book",
            Self::RequestAutoBook => "request.auto.book",
            Self::RequestUhd => "request.uhd",
            Self::Approve => "approve",
            Self::LibraryEdit => "library.edit",
            Self::LibraryDelete => "library.delete",
            Self::AcquisitionManage => "acquisition.manage",
            Self::UsersManage => "users.manage",
            Self::ServerManage => "server.manage",
            Self::ProfilesManage => "profiles.manage",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// Management rights: require a second factor once remote access is on (D50).
    pub fn is_management(self) -> bool {
        matches!(
            self,
            Self::LibraryEdit
                | Self::LibraryDelete
                | Self::AcquisitionManage
                | Self::UsersManage
                | Self::ServerManage
        )
    }

    /// Rights a child profile never has, whatever its account allows.
    fn denied_to_children(self) -> bool {
        self.is_management()
            || matches!(
                self,
                Self::RequestMovie
                    | Self::RequestSeries
                    | Self::RequestAutoMovie
                    | Self::RequestAutoSeries
                    | Self::RequestBook
                    | Self::RequestAutoBook
                    | Self::RequestUhd
                    | Self::Approve
                    | Self::ProfilesManage
            )
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl Serialize for Permission {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Permission {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::parse(&name)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown permission `{name}`")))
    }
}

/// Which libraries an account may see. Titles outside never appear in any answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode", content = "ids")]
pub enum Libraries {
    #[default]
    All,
    Only(BTreeSet<i64>),
}

impl Libraries {
    pub fn allows(&self, library_id: i64) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.contains(&library_id),
        }
    }

    pub fn is_subset_of(&self, other: &Libraries) -> bool {
        match (self, other) {
            (_, Self::All) => true,
            (Self::All, Self::Only(_)) => false,
            (Self::Only(mine), Self::Only(theirs)) => mine.is_subset(theirs),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Movie,
    Series,
    /// A work in one format (E-Book or audiobook, Stufe 2).
    Book,
}

impl RequestKind {
    /// The right to request titles of this kind.
    pub fn right(self) -> Permission {
        match self {
            Self::Movie => Permission::RequestMovie,
            Self::Series => Permission::RequestSeries,
            Self::Book => Permission::RequestBook,
        }
    }
}

/// At most `count` requests of `kind` within a rolling window of `period_days`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    pub kind: RequestKind,
    pub count: u32,
    pub period_days: u32,
}

impl Quota {
    /// Whether it never allows more than `limit`, however the requests are spread. Over no days at
    /// all it is no quota: every request has left the window a second later.
    fn is_within(&self, limit: &Quota) -> bool {
        if self.period_days == 0 {
            return false;
        }
        let windows = limit.period_days.div_ceil(self.period_days).max(1);
        self.count.saturating_mul(windows) <= limit.count
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSet {
    pub rights: BTreeSet<Permission>,
    #[serde(default)]
    pub libraries: Libraries,
    /// Highest permitted age rating in years; `None` = no limit. Mapping from rating systems happens elsewhere (S5).
    #[serde(default)]
    pub max_age: Option<u8>,
    #[serde(default)]
    pub streams_max: Option<u32>,
    #[serde(default)]
    pub bitrate_remote_max_kbps: Option<u32>,
    #[serde(default)]
    pub quotas: Vec<Quota>,
}

impl PermissionSet {
    pub fn has(&self, permission: Permission) -> bool {
        self.rights.contains(&permission)
    }

    pub fn requires_second_factor(&self, remote_access_enabled: bool) -> bool {
        remote_access_enabled && self.rights.iter().any(|p| p.is_management())
    }

    /// Whether age, streams, bitrate and requests are limited at least as much as in `other`.
    fn is_limited_like(&self, other: &PermissionSet) -> bool {
        fn within<T: PartialOrd>(own: Option<T>, limit: Option<T>) -> bool {
            limit.is_none_or(|limit| own.is_some_and(|own| own <= limit))
        }
        within(self.max_age, other.max_age)
            && within(self.streams_max, other.streams_max)
            && within(self.bitrate_remote_max_kbps, other.bitrate_remote_max_kbps)
            && other.quotas.iter().all(|limit| {
                !self.has(limit.kind.right())
                    || self
                        .quotas
                        .iter()
                        .any(|own| own.kind == limit.kind && own.is_within(limit))
            })
    }
}

/// Named presets; a set derived from a template can be edited freely afterwards (D47).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Template {
    WatchOnly,
    WatchAndRequest,
    Family,
    CoAdmin,
    Owner,
}

impl Template {
    pub const ALL: [Template; 5] = [
        Self::WatchOnly,
        Self::WatchAndRequest,
        Self::Family,
        Self::CoAdmin,
        Self::Owner,
    ];

    /// The template with these rights, if any; limits do not matter.
    pub fn of(set: &PermissionSet) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.permission_set().rights == set.rights)
    }

    pub fn permission_set(self) -> PermissionSet {
        use Permission::*;
        let rights: &[Permission] = match self {
            Self::WatchOnly => &[Play, Remote],
            Self::WatchAndRequest => &[
                Play,
                Remote,
                Discover,
                RequestMovie,
                RequestSeries,
                RequestBook,
            ],
            Self::Family => &FAMILY,
            Self::CoAdmin => &[
                Play,
                PlayTranscode,
                Remote,
                Discover,
                RequestMovie,
                RequestSeries,
                RequestAutoMovie,
                RequestAutoSeries,
                RequestBook,
                RequestAutoBook,
                Approve,
                ProfilesManage,
                LibraryEdit,
                LibraryDelete,
                AcquisitionManage,
                UsersManage,
            ],
            Self::Owner => &Permission::ALL,
        };
        let (streams_max, quotas) = match self {
            Self::WatchOnly => (Some(2), vec![]),
            Self::WatchAndRequest => (
                Some(2),
                vec![
                    Quota {
                        kind: RequestKind::Movie,
                        count: 5,
                        period_days: 7,
                    },
                    Quota {
                        kind: RequestKind::Series,
                        count: 2,
                        period_days: 7,
                    },
                    Quota {
                        kind: RequestKind::Book,
                        count: 5,
                        period_days: 7,
                    },
                ],
            ),
            _ => (None, vec![]),
        };
        PermissionSet {
            rights: rights.iter().copied().collect(),
            streams_max,
            quotas,
            ..PermissionSet::default()
        }
    }
}

const FAMILY: [Permission; 12] = [
    Permission::Play,
    Permission::PlayTranscode,
    Permission::Remote,
    Permission::Discover,
    Permission::RequestMovie,
    Permission::RequestSeries,
    Permission::RequestAutoMovie,
    Permission::RequestAutoSeries,
    Permission::RequestBook,
    Permission::RequestAutoBook,
    Permission::Approve,
    Permission::ProfilesManage,
];

/// Restrictions a profile adds below its account; never widens anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRestriction {
    pub is_child: bool,
    pub max_age: Option<u8>,
}

/// Server-wide rules that override every account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerPolicy {
    pub remote_access_enabled: bool,
}

/// Effective rights = account ∩ profile ∩ server rules (ADR 0011).
pub fn effective(
    account: &PermissionSet,
    profile: &ProfileRestriction,
    server: &ServerPolicy,
) -> PermissionSet {
    let mut set = account.clone();
    if profile.is_child {
        set.rights.retain(|p| !p.denied_to_children());
        set.quotas.clear();
    }
    if !server.remote_access_enabled {
        set.rights.remove(&Permission::Remote);
    }
    set.max_age = match (account.max_age, profile.max_age) {
        (Some(a), Some(p)) => Some(a.min(p)),
        (a, p) => a.or(p),
    };
    set
}

#[derive(Debug, PartialEq, Eq)]
pub enum GrantError {
    OwnerImmutable,
    MissingUsersManage,
    ExceedsOwnRights(Vec<Permission>),
    ExceedsOwnLibraries,
    ExceedsOwnLimits,
}

/// A granter may only hand out what it has itself, within its own limits; the owner is never
/// changed by others.
pub fn can_grant(
    granter: &PermissionSet,
    target_is_owner: bool,
    requested: &PermissionSet,
) -> Result<(), GrantError> {
    if target_is_owner {
        return Err(GrantError::OwnerImmutable);
    }
    if !granter.has(Permission::UsersManage) {
        return Err(GrantError::MissingUsersManage);
    }
    let excess: Vec<Permission> = requested
        .rights
        .difference(&granter.rights)
        .copied()
        .collect();
    if !excess.is_empty() {
        return Err(GrantError::ExceedsOwnRights(excess));
    }
    if !requested.libraries.is_subset_of(&granter.libraries) {
        return Err(GrantError::ExceedsOwnLibraries);
    }
    if !requested.is_limited_like(granter) {
        return Err(GrantError::ExceedsOwnLimits);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Permission::*;

    fn set(rights: &[Permission]) -> PermissionSet {
        PermissionSet {
            rights: rights.iter().copied().collect(),
            ..PermissionSet::default()
        }
    }

    #[test]
    fn names_round_trip_and_are_unique() {
        let names: BTreeSet<&str> = Permission::ALL.iter().map(|p| p.name()).collect();
        assert_eq!(names.len(), Permission::ALL.len());
        for p in Permission::ALL {
            assert_eq!(Permission::parse(p.name()), Some(p));
            let json = serde_json::to_string(&p).unwrap();
            assert_eq!(serde_json::from_str::<Permission>(&json).unwrap(), p);
        }
        assert!(serde_json::from_str::<Permission>("\"root\"").is_err());
    }

    #[test]
    fn templates_match_the_plan() {
        assert_eq!(
            Template::WatchOnly.permission_set().rights,
            set(&[Play, Remote]).rights
        );
        let request = Template::WatchAndRequest.permission_set();
        assert!(request.has(RequestMovie) && request.has(RequestSeries) && request.has(Discover));
        assert!(request.has(RequestBook) && !request.has(RequestAutoBook));
        assert!(!request.has(RequestAutoMovie) && !request.has(Approve));
        assert_eq!(request.quotas.len(), 3);
        let co_admin = Template::CoAdmin.permission_set();
        assert!(co_admin.has(UsersManage) && !co_admin.has(ServerManage));
        assert!(FAMILY.iter().all(|p| co_admin.has(*p)));
        assert_eq!(
            Template::Owner.permission_set().rights.len(),
            Permission::ALL.len()
        );
    }

    #[test]
    fn child_profile_loses_requests_approval_and_management() {
        let account = Template::CoAdmin.permission_set();
        let child = ProfileRestriction {
            is_child: true,
            max_age: Some(6),
        };
        let eff = effective(
            &account,
            &child,
            &ServerPolicy {
                remote_access_enabled: true,
            },
        );
        assert_eq!(
            eff.rights,
            set(&[Play, PlayTranscode, Remote, Discover]).rights
        );
        assert_eq!(eff.max_age, Some(6));
    }

    #[test]
    fn profile_age_never_exceeds_account_age() {
        let mut account = Template::Family.permission_set();
        account.max_age = Some(12);
        let profile = ProfileRestriction {
            is_child: false,
            max_age: Some(16),
        };
        assert_eq!(
            effective(&account, &profile, &ServerPolicy::default()).max_age,
            Some(12)
        );
    }

    #[test]
    fn remote_right_requires_server_remote_access() {
        let account = Template::WatchOnly.permission_set();
        let profile = ProfileRestriction::default();
        assert!(!effective(&account, &profile, &ServerPolicy::default()).has(Remote));
        let on = ServerPolicy {
            remote_access_enabled: true,
        };
        assert!(effective(&account, &profile, &on).has(Remote));
    }

    #[test]
    fn grant_rules() {
        let co_admin = Template::CoAdmin.permission_set();
        assert_eq!(
            can_grant(&co_admin, true, &Template::WatchOnly.permission_set()),
            Err(GrantError::OwnerImmutable)
        );
        assert_eq!(
            can_grant(
                &Template::Family.permission_set(),
                false,
                &Template::WatchOnly.permission_set()
            ),
            Err(GrantError::MissingUsersManage)
        );
        assert_eq!(
            can_grant(&co_admin, false, &Template::Owner.permission_set()),
            Err(GrantError::ExceedsOwnRights(vec![RequestUhd, ServerManage]))
        );
        let mut narrow = co_admin.clone();
        narrow.libraries = Libraries::Only([1].into());
        assert_eq!(
            can_grant(&narrow, false, &Template::WatchOnly.permission_set()),
            Err(GrantError::ExceedsOwnLibraries)
        );
        assert_eq!(
            can_grant(&co_admin, false, &Template::Family.permission_set()),
            Ok(())
        );
    }

    /// Who is limited cannot hand out more than that, one limit at a time.
    #[test]
    fn nobody_grants_beyond_the_own_limits() {
        let weekly = |count, period_days| Quota {
            kind: RequestKind::Movie,
            count,
            period_days,
        };
        let open = Template::CoAdmin.permission_set();
        let family = Template::Family.permission_set();
        type Limit<'a> = &'a dyn Fn(&mut PermissionSet);
        let cases: [(Limit, Limit, Limit); 7] = [
            (&|s| s.max_age = Some(12), &|s| s.max_age = Some(12), &|s| {
                s.max_age = Some(16)
            }),
            (
                &|s| s.streams_max = Some(2),
                &|s| s.streams_max = Some(1),
                &|s| s.streams_max = Some(3),
            ),
            (
                &|s| s.bitrate_remote_max_kbps = Some(4000),
                &|s| s.bitrate_remote_max_kbps = Some(4000),
                &|s| s.bitrate_remote_max_kbps = Some(8000),
            ),
            (
                &|s| s.quotas = vec![weekly(7, 7)],
                &|s| s.quotas = vec![weekly(5, 7)],
                &|s| s.quotas = vec![weekly(8, 7)],
            ),
            // One a day is seven a week; two a day is more.
            (
                &|s| s.quotas = vec![weekly(7, 7)],
                &|s| s.quotas = vec![weekly(1, 1)],
                &|s| s.quotas = vec![weekly(2, 1)],
            ),
            // Seven a month are seven a week at most; over no days at all it is no quota.
            (
                &|s| s.quotas = vec![weekly(7, 7)],
                &|s| s.quotas = vec![weekly(7, 30)],
                &|s| s.quotas = vec![weekly(1, 0)],
            ),
            // Who may not request at all needs no quota.
            (
                &|s| s.quotas = vec![weekly(7, 7)],
                &|s| *s = Template::WatchOnly.permission_set(),
                &|s| s.quotas.clear(),
            ),
        ];
        for (n, (own, inside, outside)) in cases.into_iter().enumerate() {
            let (mut granter, mut less, mut more) = (open.clone(), family.clone(), family.clone());
            own(&mut granter);
            inside(&mut less);
            outside(&mut more);
            assert_eq!(can_grant(&granter, false, &less), Ok(()), "case {n}");
            for set in [&more, &family] {
                let refused = Err(GrantError::ExceedsOwnLimits);
                assert_eq!(can_grant(&granter, false, set), refused, "case {n}");
            }
        }
    }

    #[test]
    fn second_factor_only_for_management_with_remote_access() {
        let co_admin = Template::CoAdmin.permission_set();
        assert!(co_admin.requires_second_factor(true));
        assert!(!co_admin.requires_second_factor(false));
        assert!(
            !Template::Family
                .permission_set()
                .requires_second_factor(true)
        );
    }

    #[test]
    fn libraries_serialize_with_mode() {
        let only = Libraries::Only([2, 3].into());
        assert_eq!(
            serde_json::to_value(&only).unwrap(),
            serde_json::json!({"mode": "only", "ids": [2, 3]})
        );
        assert_eq!(
            serde_json::to_value(Libraries::All).unwrap(),
            serde_json::json!({"mode": "all"})
        );
    }
}
