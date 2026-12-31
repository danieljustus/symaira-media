//! "Erwerb" management page (M2a phase 3; R04, R21, R37): check release names against the
//! rules, edit quality and device profiles, keep the blocklist. The check is a GET form and
//! renders on the server: it stores nothing and needs no script.

use std::collections::HashSet;

use axum::extract::Query;
use axum::response::Response;
use maud::{Html, html};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::decision::{Candidate, Finding, QualityProfile, Target, Verdict};
use symmedia_domain::permissions::Libraries;
use symmedia_domain::release::{Source, VideoCodec};

use super::pages::{api_form, field};
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::downloads::{Client, Download};
use crate::indexers::Indexer;
use crate::library::LibraryKind;
use crate::rules::{BlockEntry, DeviceProfile, NamedQualityProfile, StoredDecision};
use crate::store::{Store, StoreError};

pub struct AcqTexts {
    pub nav: &'static str,
    pub subtitle: &'static str,
    pub check_heading: &'static str,
    pub check_hint: &'static str,
    pub title: &'static str,
    pub year: &'static str,
    pub season: &'static str,
    pub episode: &'static str,
    pub names: &'static str,
    pub check: &'static str,
    pub no_library: &'static str,
    pub col_release: &'static str,
    pub col_outcome: &'static str,
    pub col_reasons: &'static str,
    pub chosen: &'static str,
    pub accepted: &'static str,
    pub rejected: &'static str,
    pub points: &'static str,
    pub verify: &'static str,
    pub quality_heading: &'static str,
    pub quality_per_library: &'static str,
    pub add_quality: &'static str,
    pub presets: &'static str,
    pub preset_cinema: &'static str,
    pub preset_standard: &'static str,
    pub preset_saving: &'static str,
    pub preset_filled: &'static str,
    pub replace_existing: &'static str,
    pub replace_existing_hint: &'static str,
    pub raising_quality: &'static str,
    pub min_height: &'static str,
    pub max_height: &'static str,
    pub preferred_height: &'static str,
    pub upgrade_until: &'static str,
    pub forbidden_sources: &'static str,
    pub forbidden_hint: &'static str,
    pub allow_poor_dubs: &'static str,
    pub prefer_hevc: &'static str,
    pub min_size: &'static str,
    pub max_size: &'static str,
    pub save: &'static str,
    pub device_heading: &'static str,
    pub device_hint: &'static str,
    pub video_codecs: &'static str,
    pub audio_codecs: &'static str,
    pub hdr: &'static str,
    pub max_resolution: &'static str,
    pub add_device: &'static str,
    pub delete_device: &'static str,
    pub delete_device_confirm: &'static str,
    pub allowed: &'static str,
    pub excluded: &'static str,
    pub blocklist_heading: &'static str,
    pub blocklist_hint: &'static str,
    pub blocklist_none: &'static str,
    pub reason: &'static str,
    pub block: &'static str,
    pub unblock: &'static str,
    pub indexers_heading: &'static str,
    pub indexers_hint: &'static str,
    pub indexers_none: &'static str,
    pub protocol: &'static str,
    pub url: &'static str,
    pub api_key: &'static str,
    pub api_key_keep: &'static str,
    pub daily_limit: &'static str,
    pub grab_limit: &'static str,
    pub limit_hint: &'static str,
    pub priority: &'static str,
    pub enabled: &'static str,
    pub status: &'static str,
    pub status_ok: &'static str,
    pub status_new: &'static str,
    pub paused_until: &'static str,
    pub today: &'static str,
    pub queries: &'static str,
    pub grabs: &'static str,
    pub test: &'static str,
    pub resume: &'static str,
    pub edit: &'static str,
    pub add_indexer: &'static str,
    pub delete_indexer: &'static str,
    pub delete_indexer_confirm: &'static str,
    pub sources_heading: &'static str,
    pub sources_hint: &'static str,
    pub sources_none: &'static str,
    pub source_label: &'static str,
    pub source_user: &'static str,
    pub source_add: &'static str,
    pub source_delete: &'static str,
    pub source_delete_confirm: &'static str,
    pub source_pause: &'static str,
    pub source_activate: &'static str,
    pub quota: &'static str,
    pub password_keep: &'static str,
    pub decisions_heading: &'static str,
    pub decisions_none: &'static str,
    pub search_now: &'static str,
    pub run: &'static str,
    pub queue_heading: &'static str,
    pub queue_none: &'static str,
    pub clients_heading: &'static str,
    pub clients_hint: &'static str,
    pub clients_none: &'static str,
    pub client_kind: &'static str,
    pub username: &'static str,
    pub secret: &'static str,
    pub secret_hint: &'static str,
    pub category: &'static str,
    pub path_map: &'static str,
    pub path_map_hint: &'static str,
    pub add_client: &'static str,
    pub delete_client_confirm: &'static str,
    pub torrent_enabled: &'static str,
    pub torrent_hint: &'static str,
    pub cancel: &'static str,
    pub pause_download: &'static str,
    pub download_queued: &'static str,
    pub download_paused: &'static str,
    pub download_importing: &'static str,
    pub resume_download: &'static str,
    pub shadow_mode: &'static str,
    pub shadow_hint: &'static str,
    pub shadow_on: &'static str,
    pub cancel_confirm: &'static str,
    pub grab: &'static str,
    pub grab_override: &'static str,
    pub override_confirm: &'static str,
    pub overridden_by: &'static str,
    pub default_language: &'static str,
    pub default_language_hint: &'static str,
    pub default_language_none: &'static str,
    pub streaming: &'static str,
    pub streaming_hint: &'static str,
    pub streaming_off: &'static str,
    pub owner_only: &'static str,
    pub owner_only_hint: &'static str,
    pub states: &'static [(&'static str, &'static str)],
    /// Rule ids from the decision with a readable label.
    pub rules: &'static [(&'static str, &'static str)],
    pub sources: [(Source, &'static str); 10],
    /// Labels for the values a rule compared, and for some values themselves.
    pub value_keys: &'static [(&'static str, &'static str)],
    pub value_words: &'static [(&'static str, &'static str)],
}

impl AcqTexts {
    pub(super) fn rule(&self, id: &str) -> String {
        self.rules
            .iter()
            .find(|(r, _)| *r == id)
            .map_or_else(|| id.to_owned(), |(_, l)| (*l).to_owned())
    }

    fn key(&self, k: &str) -> String {
        self.value_keys
            .iter()
            .find(|(x, _)| *x == k)
            .map_or_else(|| k.to_owned(), |(_, l)| (*l).to_owned())
    }

    fn word(&self, v: &str) -> String {
        if let Some(s) = Source::parse(v) {
            return self.source(s).to_owned();
        }
        self.value_words
            .iter()
            .find(|(x, _)| *x == v)
            .map_or_else(|| v.to_owned(), |(_, l)| (*l).to_owned())
    }

    fn source(&self, s: Source) -> &'static str {
        self.sources
            .iter()
            .find(|(x, _)| *x == s)
            .map_or("", |(_, l)| l)
    }
}

pub const DE: AcqTexts = AcqTexts {
    nav: "Erwerb",
    subtitle: "Regeln, nach denen Releases gewählt oder abgelehnt werden.",
    check_heading: "Entscheidung prüfen",
    check_hint: "Release-Namen zeilenweise einfügen. Es wird nichts geladen und nichts gespeichert.",
    title: "Titel",
    year: "Jahr",
    season: "Staffel",
    episode: "Folge",
    names: "Release-Namen",
    check: "Prüfen",
    no_library: "Lege zuerst eine Bibliothek dieser Art an; ihre Sprachen gehören zu den Regeln.",
    col_release: "Release",
    col_outcome: "Ergebnis",
    col_reasons: "Gründe",
    chosen: "gewählt",
    accepted: "möglich",
    rejected: "abgelehnt",
    points: "Punkte",
    verify: "Beim Import geprüft",
    quality_heading: "Qualitätsprofile",
    quality_per_library: "Welches Profil gilt wo",
    add_quality: "Qualitätsprofil anlegen",
    presets: "Vorlagen",
    preset_cinema: "Kino (4K, HDR)",
    preset_standard: "Standard (1080p)",
    preset_saving: "Sparsam",
    preset_filled: "Ausgefüllt, noch nicht gespeichert.",
    replace_existing: "Vorhandene Filme nach und nach ersetzen, wenn es eine bessere Fassung gibt",
    replace_existing_hint: "Höchstens ein Film auf einmal, nur mit genug freiem Platz über der Reserve und wenn kein Indexer pausiert; die alte Datei kommt in den Papierkorb.",
    raising_quality: "Qualität anheben",
    min_height: "Mindestens",
    max_height: "Höchstens",
    preferred_height: "Bevorzugt",
    upgrade_until: "Verbessern bis",
    forbidden_sources: "Ausgeschlossene Quellen",
    forbidden_hint: "Kino-Mitschnitte und Vorabversionen sind immer ausgeschlossen.",
    allow_poor_dubs: "Schlechte Synchronisation (LD, MD) erlauben",
    prefer_hevc: "HEVC bevorzugen (kleinere Dateien)",
    min_size: "Mindestgröße in MB",
    max_size: "Höchstgröße in MB",
    save: "Speichern",
    device_heading: "Geräteprofile",
    device_hint: "Was die Geräte im Haushalt selbst abspielen. Daraus folgt die Codec-Regel; AV1 und VVC bleiben immer ausgeschlossen.",
    video_codecs: "Videocodecs",
    audio_codecs: "Audiocodecs",
    hdr: "HDR",
    max_resolution: "Höchste Auflösung",
    add_device: "Geräteprofil anlegen",
    delete_device: "Löschen",
    delete_device_confirm: "Geräteprofil löschen? Die Codec-Regel richtet sich dann nach den übrigen Profilen.",
    allowed: "Erlaubt",
    excluded: "immer ausgeschlossen",
    blocklist_heading: "Sperrliste",
    blocklist_hint: "Gesperrte Releases werden nie gewählt, auch nicht von einem anderen Indexer.",
    blocklist_none: "Keine gesperrten Releases.",
    reason: "Grund",
    block: "Sperren",
    unblock: "Entsperren",
    indexers_heading: "Indexer",
    indexers_hint: "Newznab- und Torznab-Indexer, die du selbst eingerichtet hast. Der API-Schlüssel liegt verschlüsselt im Geheimnisspeicher und wird nie angezeigt.",
    indexers_none: "Noch kein Indexer eingerichtet.",
    protocol: "Art",
    url: "Adresse",
    api_key: "API-Schlüssel",
    api_key_keep: "leer lassen: unverändert",
    daily_limit: "Abfragen pro Tag",
    grab_limit: "Downloads pro Tag",
    limit_hint: "leer: ohne Grenze; Zählung ab 0 Uhr UTC",
    priority: "Reihenfolge",
    enabled: "Aktiv",
    status: "Zustand",
    status_ok: "bereit",
    status_new: "noch nicht abgefragt",
    paused_until: "pausiert bis",
    today: "Heute",
    queries: "Abfragen",
    grabs: "Downloads",
    test: "Verbindung prüfen",
    resume: "Pause beenden",
    edit: "Bearbeiten",
    add_indexer: "Indexer hinzufügen",
    delete_indexer: "Entfernen",
    delete_indexer_confirm: "Indexer entfernen? Sein API-Schlüssel wird gelöscht.",
    sources_heading: "Direktquellen",
    sources_hint: "Quellen für Buchwünsche, die du selbst einträgst: Adresse und eigenes Konto. Der Server bringt keine mit, nennt keinen Dienst und schaltet nichts von allein ein. Das Passwort liegt verschlüsselt im Geheimnisspeicher und wird nie angezeigt; eine Quelle gilt nur für E-Books und pausiert sich selbst, wenn ihr Tageskontingent erschöpft ist.",
    sources_none: "Noch keine Direktquelle eingerichtet.",
    source_label: "Bezeichnung",
    source_user: "E-Mail",
    source_add: "Direktquelle hinzufügen",
    source_delete: "Entfernen",
    source_delete_confirm: "Direktquelle entfernen? Adresse und Konto werden gelöscht.",
    source_pause: "Pausieren",
    source_activate: "Aktivieren",
    quota: "Kontingent",
    password_keep: "leer lassen: unverändert",
    decisions_heading: "Entscheidungen",
    decisions_none: "Für diesen Wunsch gibt es noch keine Entscheidungen.",
    search_now: "Jetzt suchen",
    run: "Lauf",
    queue_heading: "Warteschlange",
    queue_none: "Nichts in der Warteschlange.",
    clients_heading: "Download-Wege",
    clients_hint: "SABnzbd, NZBGet oder qBittorrent, die du selbst betreibst. Passwort und API-Schlüssel liegen verschlüsselt im Geheimnisspeicher.",
    clients_none: "Noch kein Download-Weg eingerichtet.",
    client_kind: "Programm",
    username: "Benutzer",
    secret: "API-Schlüssel oder Passwort",
    secret_hint: "leer lassen: unverändert",
    category: "Kategorie",
    path_map: "Pfad im Client → Pfad hier",
    path_map_hint: "nötig, wenn der Client in einem Container andere Pfade sieht, z. B. /downloads → /srv/downloads",
    add_client: "Download-Weg hinzufügen",
    delete_client_confirm: "Download-Weg entfernen? Laufende Downloads bleiben im Programm.",
    torrent_enabled: "Torrent erlauben",
    torrent_hint: "Aus, bis du es einschaltest. Torrents teilen Daten mit anderen; prüfe, was das in deinem Land bedeutet.",
    cancel: "Stoppen",
    pause_download: "Pausieren",
    download_queued: "In der Warteschlange, startet nach den Downloads davor",
    download_paused: "Pausiert",
    download_importing: "Wird importiert",
    resume_download: "Fortsetzen",
    shadow_mode: "Schattenbetrieb",
    shadow_hint: "Sucht und entscheidet, übergibt aber nichts an Download-Wege. Für den Parallelbetrieb neben dem alten System; zum Umschalten den Haken entfernen.",
    shadow_on: "Schattenbetrieb: Entscheidungen laufen, Downloads nicht.",
    cancel_confirm: "Download stoppen? Die Anfrage wird nicht automatisch neu gestartet.",
    grab: "Herunterladen",
    grab_override: "Trotzdem holen",
    override_confirm: "Diese Veröffentlichung trotz der abgelehnten Regeln herunterladen? Die Entscheidung hält fest, wer die Regeln übergangen hat.",
    overridden_by: "von Hand geholt von",
    default_language: "Sprache ohne Sprachkürzel",
    default_language_hint: "Für Indexer mit nur einer Sprache: Veröffentlichungen ohne Sprachangabe im Namen gelten als diese Sprache.",
    default_language_none: "keine, Originalsprache vermuten",
    streaming: "Spielt schon beim Laden",
    streaming_hint: "Ausschalten, wenn der Indexer das Streamen verbietet: Was von dort kommt, spielt dann erst nach dem Laden, und „Jetzt schauen“ lässt es aus.",
    streaming_off: "spielt erst nach dem Laden",
    owner_only: "Nur für Wünsche des Besitzers",
    owner_only_hint: "Einschalten, wenn der Indexer es verbietet, für andere Personen zu laden: Wünsche anderer Konten lassen ihn aus, auch wenn du sie freigibst.",
    states: &[
        ("queued", "wartet"),
        ("downloading", "lädt"),
        ("completed", "fertig"),
        ("failed", "fehlgeschlagen"),
        ("cancelled", "abgebrochen"),
        ("imported", "übernommen"),
        ("rejected", "abgelehnt"),
    ],
    rules: &[
        ("blocklisted", "gesperrt"),
        ("title_mismatch", "anderer Titel"),
        ("year_mismatch", "anderes Jahr"),
        ("episode_mismatch", "andere Folge"),
        ("source_forbidden", "Quelle ausgeschlossen"),
        ("disc_image", "Disc-Abbild, keine abspielbare Datei"),
        ("stereo_3d", "3D-Fassung"),
        ("codec_excluded", "Codec ausgeschlossen"),
        ("codec_unsupported", "Codec spielt kein Gerät ab"),
        ("language_missing", "Pflichtsprache fehlt"),
        ("poor_dub", "schlechte Synchronisation"),
        ("resolution_too_low", "Auflösung zu niedrig"),
        ("resolution_too_high", "Auflösung zu hoch"),
        ("size_too_small", "zu klein"),
        ("size_too_large", "zu groß"),
        ("upgrade_limit_reached", "vorhandene Datei gut genug"),
        ("not_an_upgrade", "keine Verbesserung"),
        ("resolution", "Auflösung"),
        ("source", "Quelle"),
        ("codec", "Codec"),
        ("codec_unknown", "Codec unbekannt"),
        ("preferred_languages", "Wunschsprachen"),
        ("dual_language", "zweisprachig"),
        ("languages_unknown", "Sprachen unbekannt"),
        ("fixed_release", "korrigiertes Release"),
        ("upscaled", "hochgerechnet, nicht echt aufgelöst"),
        ("uhd_too_small", "zu klein für echtes 4K"),
        ("data_rate", "Datenrate"),
        ("hdr", "HDR"),
        ("hdr10_plus", "HDR10+"),
        ("dolby_vision", "Dolby Vision"),
        (
            "dolby_vision_only",
            "Dolby Vision ohne HDR10-Basis: falsche Farben ohne HDR",
        ),
        (
            "av1_converted",
            "Video-Codec AV1: muss für die meisten Geräte umgewandelt werden",
        ),
        ("size", "Größe je Folge"),
        ("audio", "Ton"),
        ("atmos", "Dolby Atmos"),
        ("surround", "Raumklang"),
        ("languages", "Sprachen"),
        ("no_video_file", "keine Videodatei gefunden"),
        ("no_book_file", "keine Buchdatei gefunden"),
        ("no_audio", "keine Tonspur"),
        ("drm_protected", "kopiergeschützt"),
        ("unreadable", "Datei nicht lesbar"),
        ("length", "andere Länge"),
        ("incomplete", "das Ende fehlt"),
        ("several_videos", "mehrere Bildspuren"),
        ("language_lost", "eine Sprache der vorhandenen Datei fehlt"),
        ("original_changed", "die vorhandene Datei hat sich geändert"),
    ],
    sources: [
        (Source::Cam, "Kino-Mitschnitt"),
        (Source::Telesync, "Telesync"),
        (Source::Telecine, "Telecine"),
        (Source::Screener, "Screener"),
        (Source::Dvd, "DVD"),
        (Source::Tv, "Fernsehen"),
        (Source::WebRip, "Web-Mitschnitt"),
        (Source::Web, "Web"),
        (Source::BluRay, "Blu-ray"),
        (Source::Remux, "Remux"),
    ],
    value_keys: &[
        ("height", "Auflösung"),
        ("preferred", "bevorzugt"),
        ("min", "mindestens"),
        ("max", "höchstens"),
        ("source", "Quelle"),
        ("codec", "Codec"),
        ("allowed", "erlaubt"),
        ("missing", "fehlt"),
        ("release", "im Release"),
        ("expected", "erwartet"),
        ("evidence", "Angabe"),
        ("reason", "Grund"),
        ("languages", "Sprachen"),
        ("dub", "Art"),
        ("existing", "vorhanden"),
        ("file", "neue Datei"),
        ("until", "bis"),
        ("size_mb", "Größe MB"),
        ("min_mb", "mindestens MB"),
        ("good_mb", "gut ab MB"),
        ("counts_as", "zählt als"),
        ("audio", "Ton"),
        ("channels", "Kanäle"),
        ("max_mb", "höchstens MB"),
    ],
    value_words: &[
        ("assumed", "vermutet, kein Sprachkürzel im Namen"),
        ("indexer", "vom Indexer festgelegt"),
        ("episode_title", "aus dem deutschen Episodentitel"),
        ("german_title_dl", "deutscher Titel mit DL"),
        ("tagged", "im Namen genannt"),
        ("line", "Line Dub"),
        ("aac", "AAC/MP3"),
        ("ac3", "Dolby Digital"),
        ("dts", "DTS"),
        ("eac3", "Dolby Digital Plus"),
        ("dts_hd", "DTS-HD"),
        ("lossless", "verlustfrei"),
        ("mic", "Mic Dub"),
        ("series", "Serie"),
        ("movie", "Film"),
        ("ger", "Deutsch"),
        ("eng", "Englisch"),
        ("fre", "Französisch"),
        ("dut", "Niederländisch"),
        ("pol", "Polnisch"),
        ("cze", "Tschechisch"),
        ("ita", "Italienisch"),
        ("spa", "Spanisch"),
    ],
};

pub const EN: AcqTexts = AcqTexts {
    nav: "Acquisition",
    subtitle: "Rules that choose or reject releases.",
    check_heading: "Check a decision",
    check_hint: "Paste release names, one per line. Nothing is downloaded or stored.",
    title: "Title",
    year: "Year",
    season: "Season",
    episode: "Episode",
    names: "Release names",
    check: "Check",
    no_library: "Add a library of this kind first; its languages are part of the rules.",
    col_release: "Release",
    col_outcome: "Result",
    col_reasons: "Reasons",
    chosen: "chosen",
    accepted: "possible",
    rejected: "rejected",
    points: "points",
    verify: "Checked on import",
    quality_heading: "Quality profiles",
    quality_per_library: "Which profile applies where",
    add_quality: "Add quality profile",
    presets: "Presets",
    preset_cinema: "Cinema (4K, HDR)",
    preset_standard: "Standard (1080p)",
    preset_saving: "Economy",
    preset_filled: "Filled in, not saved yet.",
    replace_existing: "Replace films you already have, one by one, when a better version exists",
    replace_existing_hint: "One film at a time, only with enough free space above the reserve and while no indexer is paused; the old file goes to the trash.",
    raising_quality: "Raising quality",
    min_height: "At least",
    max_height: "At most",
    preferred_height: "Preferred",
    upgrade_until: "Upgrade until",
    forbidden_sources: "Excluded sources",
    forbidden_hint: "Cinema recordings and pre-releases are always excluded.",
    allow_poor_dubs: "Allow poor dubs (LD, MD)",
    prefer_hevc: "Prefer HEVC (smaller files)",
    min_size: "Minimum size in MB",
    max_size: "Maximum size in MB",
    save: "Save",
    device_heading: "Device profiles",
    device_hint: "What the household's devices play themselves. The codec rule follows from it; AV1 and VVC always stay excluded.",
    video_codecs: "Video codecs",
    audio_codecs: "Audio codecs",
    hdr: "HDR",
    max_resolution: "Highest resolution",
    add_device: "Add device profile",
    delete_device: "Delete",
    delete_device_confirm: "Delete this device profile? The codec rule then follows the other profiles.",
    allowed: "Allowed",
    excluded: "always excluded",
    blocklist_heading: "Blocklist",
    blocklist_hint: "Blocked releases are never chosen, not even from another indexer.",
    blocklist_none: "No blocked releases.",
    reason: "Reason",
    block: "Block",
    unblock: "Unblock",
    indexers_heading: "Indexers",
    indexers_hint: "Newznab and Torznab indexers you set up yourself. The API key is kept encrypted in the secret store and never shown.",
    indexers_none: "No indexer set up yet.",
    protocol: "Kind",
    url: "Address",
    api_key: "API key",
    api_key_keep: "leave empty to keep",
    daily_limit: "Queries per day",
    grab_limit: "Downloads per day",
    limit_hint: "empty: no limit; counted from 00:00 UTC",
    priority: "Order",
    enabled: "Active",
    status: "State",
    status_ok: "ready",
    status_new: "not queried yet",
    paused_until: "paused until",
    today: "Today",
    queries: "queries",
    grabs: "downloads",
    test: "Test connection",
    resume: "End pause",
    edit: "Edit",
    add_indexer: "Add indexer",
    delete_indexer: "Remove",
    delete_indexer_confirm: "Remove this indexer? Its API key is deleted.",
    sources_heading: "Direct sources",
    sources_hint: "Book sources you add yourself: an address and your own account. The server ships none, names no service and switches nothing on by itself. The password is kept encrypted in the secret store and never shown; a source only serves E-books and pauses itself once its daily allowance is used up.",
    sources_none: "No direct source set up yet.",
    source_label: "Label",
    source_user: "E-mail",
    source_add: "Add direct source",
    source_delete: "Remove",
    source_delete_confirm: "Remove this direct source? Address and account are deleted.",
    source_pause: "Pause",
    source_activate: "Activate",
    quota: "Quota",
    password_keep: "leave empty to keep",
    decisions_heading: "Decisions",
    decisions_none: "There are no decisions for this wish yet.",
    search_now: "Search now",
    run: "Run",
    queue_heading: "Queue",
    queue_none: "Nothing in the queue.",
    clients_heading: "Download ways",
    clients_hint: "SABnzbd, NZBGet or qBittorrent you run yourself. Passwords and API keys are kept encrypted in the secret store.",
    clients_none: "No download way set up yet.",
    client_kind: "Program",
    username: "User",
    secret: "API key or password",
    secret_hint: "leave empty to keep",
    category: "Category",
    path_map: "Path in the client → path here",
    path_map_hint: "needed when the client runs in a container and sees other paths, e.g. /downloads → /srv/downloads",
    add_client: "Add download way",
    delete_client_confirm: "Remove this download way? Running downloads stay in the program.",
    torrent_enabled: "Allow torrent",
    torrent_hint: "Off until you turn it on. Torrents share data with others; check what that means where you live.",
    cancel: "Stop",
    pause_download: "Pause",
    download_queued: "Queued, starts after the downloads ahead of it",
    download_paused: "Paused",
    download_importing: "Importing",
    resume_download: "Resume",
    shadow_mode: "Shadow mode",
    shadow_hint: "Searches and decides but hands nothing to download ways. For running next to the old system; uncheck to switch over.",
    shadow_on: "Shadow mode: decisions run, downloads do not.",
    cancel_confirm: "Stop this download? The request will not restart automatically.",
    grab: "Download",
    grab_override: "Grab anyway",
    override_confirm: "Download this release although the rules rejected it? The decision records who overrode the rules.",
    overridden_by: "grabbed by hand by",
    default_language: "Language without a tag",
    default_language_hint: "For indexers with one language: releases without a language in the name count as this language.",
    default_language_none: "none, assume the original language",
    streaming: "Plays while it downloads",
    streaming_hint: "Turn it off when the indexer forbids streaming: what comes from there then plays once it is downloaded, and “Watch Now” leaves it out.",
    streaming_off: "plays once downloaded",
    owner_only: "Only for the owner's wishes",
    owner_only_hint: "Turn it on when the indexer forbids fetching for other people: wishes of other accounts leave it out, even when you approve them.",
    states: &[
        ("queued", "waiting"),
        ("downloading", "downloading"),
        ("completed", "finished"),
        ("failed", "failed"),
        ("cancelled", "cancelled"),
        ("imported", "imported"),
        ("rejected", "rejected"),
    ],
    rules: &[
        ("blocklisted", "blocked"),
        ("title_mismatch", "other title"),
        ("year_mismatch", "other year"),
        ("episode_mismatch", "other episode"),
        ("source_forbidden", "source excluded"),
        ("disc_image", "disc image, not a playable file"),
        ("stereo_3d", "3D version"),
        ("codec_excluded", "codec excluded"),
        ("codec_unsupported", "no device plays this codec"),
        ("language_missing", "required language missing"),
        ("poor_dub", "poor dub"),
        ("resolution_too_low", "resolution too low"),
        ("resolution_too_high", "resolution too high"),
        ("size_too_small", "too small"),
        ("size_too_large", "too large"),
        ("upgrade_limit_reached", "existing file good enough"),
        ("not_an_upgrade", "not an upgrade"),
        ("resolution", "resolution"),
        ("source", "source"),
        ("codec", "codec"),
        ("codec_unknown", "codec unknown"),
        ("preferred_languages", "preferred languages"),
        ("dual_language", "dual language"),
        ("languages_unknown", "languages unknown"),
        ("fixed_release", "fixed release"),
        ("upscaled", "upscaled, not native resolution"),
        ("uhd_too_small", "too small for real 4K"),
        ("data_rate", "data rate"),
        ("hdr", "HDR"),
        ("hdr10_plus", "HDR10+"),
        ("dolby_vision", "Dolby Vision"),
        (
            "dolby_vision_only",
            "Dolby Vision without HDR10 base: wrong colours without HDR",
        ),
        (
            "av1_converted",
            "video codec AV1: must be converted for most devices",
        ),
        ("size", "size per episode"),
        ("audio", "sound"),
        ("atmos", "Dolby Atmos"),
        ("surround", "surround"),
        ("languages", "languages"),
        ("no_video_file", "no video file found"),
        ("no_book_file", "no book file found"),
        ("no_audio", "no audio track"),
        ("drm_protected", "copy protected"),
        ("unreadable", "file unreadable"),
        ("length", "different length"),
        ("incomplete", "the end is missing"),
        ("several_videos", "several video tracks"),
        (
            "language_lost",
            "a language of the existing file is missing",
        ),
        ("original_changed", "the existing file has changed"),
    ],
    sources: [
        (Source::Cam, "Cinema recording"),
        (Source::Telesync, "Telesync"),
        (Source::Telecine, "Telecine"),
        (Source::Screener, "Screener"),
        (Source::Dvd, "DVD"),
        (Source::Tv, "TV"),
        (Source::WebRip, "Web recording"),
        (Source::Web, "Web"),
        (Source::BluRay, "Blu-ray"),
        (Source::Remux, "Remux"),
    ],
    value_keys: &[
        ("height", "resolution"),
        ("preferred", "preferred"),
        ("min", "at least"),
        ("max", "at most"),
        ("source", "source"),
        ("codec", "codec"),
        ("allowed", "allowed"),
        ("missing", "missing"),
        ("release", "in release"),
        ("expected", "expected"),
        ("evidence", "evidence"),
        ("reason", "reason"),
        ("languages", "languages"),
        ("dub", "kind"),
        ("existing", "existing"),
        ("file", "new file"),
        ("until", "until"),
        ("size_mb", "size MB"),
        ("min_mb", "at least MB"),
        ("good_mb", "good from MB"),
        ("counts_as", "counts as"),
        ("audio", "sound"),
        ("channels", "channels"),
        ("max_mb", "at most MB"),
    ],
    value_words: &[
        ("assumed", "assumed, no language tag in the name"),
        ("indexer", "set by the indexer"),
        ("episode_title", "from the German episode title"),
        ("german_title_dl", "German title with DL"),
        ("tagged", "named in the release"),
        ("line", "line dub"),
        ("aac", "AAC/MP3"),
        ("ac3", "Dolby Digital"),
        ("dts", "DTS"),
        ("eac3", "Dolby Digital Plus"),
        ("dts_hd", "DTS-HD"),
        ("lossless", "lossless"),
        ("mic", "mic dub"),
        ("series", "series"),
        ("movie", "movie"),
        ("ger", "German"),
        ("eng", "English"),
        ("fre", "French"),
        ("dut", "Dutch"),
        ("pol", "Polish"),
        ("cze", "Czech"),
        ("ita", "Italian"),
        ("spa", "Spanish"),
    ],
};

const HEIGHTS: [u32; 7] = [480, 576, 720, 1080, 1440, 2160, 4320];
const VIDEO_CODECS: [VideoCodec; 4] = [
    VideoCodec::H264,
    VideoCodec::Hevc,
    VideoCodec::Av1,
    VideoCodec::Vvc,
];

#[derive(Deserialize, Default)]
pub(crate) struct CheckQuery {
    wanted: Option<i64>,
    kind: Option<String>,
    title: Option<String>,
    year: Option<String>,
    season: Option<String>,
    episode: Option<String>,
    names: Option<String>,
}

fn number<T: std::str::FromStr>(s: &Option<String>) -> Option<T> {
    s.as_deref().map(str::trim).and_then(|s| s.parse().ok())
}

fn height_select(name: &str, selected: u32) -> Html {
    html! {
        select name=(name) data-type="int" {
            @for h in HEIGHTS {
                option value=(h) selected[h == selected] { (h) "p" }
            }
        }
    }
}

fn finding_text(a: &AcqTexts, f: &Finding) -> String {
    const HEIGHT_KEYS: [&str; 7] = [
        "height",
        "preferred",
        "min",
        "max",
        "existing",
        "until",
        "counts_as",
    ];
    let values: Vec<String> = f
        .values
        .iter()
        .filter(|(k, _)| k.as_str() != "expected" || f.rule != "title_mismatch")
        .map(|(k, v)| {
            let shown = if HEIGHT_KEYS.contains(&k.as_str()) && v.parse::<u32>().is_ok() {
                format!("{v}p")
            } else if k == "codec" || k == "allowed" {
                v.to_uppercase().replace(',', ", ")
            } else {
                v.split(',')
                    .map(|w| a.word(w))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let label = a.key(k);
            // "Auflösung (1080p; bevorzugt 1080p)", not "Auflösung (Auflösung 1080p; ...)".
            if a.rule(&f.rule).to_lowercase() == label.to_lowercase() {
                shown
            } else {
                format!("{label} {shown}")
            }
        })
        .collect();
    let mut s = a.rule(&f.rule);
    if !values.is_empty() {
        s.push_str(&format!(" ({})", values.join("; ")));
    }
    if let Some(p) = f.points {
        s.push_str(&format!(" {p:+}"));
    }
    s
}

/// A release name that wraps only after its dots.
pub(super) fn release_name(name: &str) -> Html {
    let parts: Vec<&str> = name.split('.').collect();
    html! {
        code.release-name {
            @for (i, part) in parts.iter().enumerate() {
                (part) @if i + 1 < parts.len() { "." wbr; }
            }
        }
    }
}

fn verdict_row(a: &AcqTexts, v: &Verdict, chosen: bool) -> Html {
    let (label, tone) = match (chosen, v.accepted()) {
        (true, _) => (a.chosen, "positive"),
        (false, true) => (a.accepted, "neutral"),
        _ => (a.rejected, "critical"),
    };
    html! {
        tr data-outcome=(if chosen { "chosen" } else if v.accepted() { "accepted" } else { "rejected" }) {
            td { (release_name(&v.candidate.name)) }
            td { span.badge class=(format!("tone-{tone}")) { (label) } }
            td {
                @if v.accepted() {
                    span.caption { (v.score) " " (a.points) ": " }
                    (v.preferences.iter().map(|f| finding_text(a, f)).collect::<Vec<_>>().join(" · "))
                    @if !v.to_verify.is_empty() {
                        p.caption { (a.verify) ": " (v.to_verify.iter().map(|r| a.rule(r)).collect::<Vec<_>>().join(", ")) }
                    }
                } @else {
                    ul.plain.reasons {
                        @for f in &v.rejections { li { (finding_text(a, f)) } }
                    }
                }
            }
        }
    }
}

fn check_section(ctx: &Ctx, q: &CheckQuery) -> Result<Html, PageError> {
    let a = ctx.t.acq;
    let kind = match q.kind.as_deref() {
        Some("series") => "series",
        _ => "movie",
    };
    let names: Vec<String> = q
        .names
        .as_deref()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(200)
        .map(|l| l.chars().take(300).collect())
        .collect();
    let title = q.title.as_deref().map(str::trim).unwrap_or("");
    let result = if names.is_empty() || title.is_empty() {
        None
    } else {
        let target = Target {
            names: vec![title.to_owned()],
            year: number(&q.year),
            series: kind == "series",
            season: number(&q.season),
            episode: number(&q.episode),
            season_episodes: Default::default(),
            unattended: false,
            held_languages: Vec::new(),
            original_language: None,
        };
        let candidates = names
            .iter()
            .map(|n| Candidate {
                name: n.clone(),
                indexer: "preview".into(),
                size_mb: None,
                id_match: false,
                default_language: None,
            })
            .collect();
        Some(ctx.store(|s| crate::rules::decide(s, kind, None, &target, None, candidates))?)
    };
    let radio = |value: &str, label: &str| {
        html! {
            label {
                input type="radio" name="kind" value=(value) checked[kind == value];
                span { (label) }
            }
        }
    };
    Ok(html! {
        details.card open[q.title.is_some()] {
            summary { h2.card-heading #check-heading { (a.check_heading) } }
            p.caption { (a.check_hint) }
            form.stack method="get" action="/manage/acquisition#check-heading" {
                div.segmented role="radiogroup" aria-label=(ctx.t.kind) {
                    (radio("movie", ctx.t.filter_movies))
                    (radio("series", ctx.t.filter_series))
                }
                div.row {
                    (field(a.title, None, html! { input type="text" name="title" value=(title) maxlength="200" required; }))
                    (field(a.year, None, html! { input type="number" name="year" value=[q.year.as_deref()] min="1900" max="2100"; }))
                    (field(a.season, None, html! { input type="number" name="season" value=[q.season.as_deref()] min="0" max="999"; }))
                    (field(a.episode, None, html! { input type="number" name="episode" value=[q.episode.as_deref()] min="0" max="9999"; }))
                }
                (field(a.names, None, html! {
                    textarea name="names" rows="6" spellcheck="false" { (names.join("\n")) }
                }))
                button.btn.primary type="submit" { (icon("search")) (a.check) }
            }
            @match &result {
                Some(None) => { div.card.notice.tone-critical role="alert" { (icon("warning")) p { (a.no_library) } } }
                Some(Some((_, verdicts))) => {
                    @let chosen = verdicts.iter().position(Verdict::accepted);
                    table.list #check-result {
                        thead { tr { th { (a.col_release) } th { (a.col_outcome) } th { (a.col_reasons) } } }
                        tbody {
                            @for (i, v) in verdicts.iter().enumerate() { (verdict_row(a, v, Some(i) == chosen)) }
                        }
                    }
                }
                None => {}
            }
        }
    })
}

/// The quality presets of the editor: the fields each one fills. Nothing is saved until the
/// form is; fields a preset does not name stay as they are.
fn quality_presets(a: &AcqTexts) -> [(&'static str, Value); 3] {
    let fill = |min: u32, preferred: u32, max: u32, prefer_hevc: bool, max_size_mb: Value| {
        json!({
            "min_height": min,
            "preferred_height": preferred,
            "max_height": max,
            "upgrade_until_height": preferred,
            "prefer_hevc": prefer_hevc,
            "min_size_mb": "",
            "max_size_mb": max_size_mb,
        })
    };
    let d = QualityProfile::default();
    let mut standard = fill(
        d.min_height,
        d.preferred_height,
        d.max_height,
        d.prefer_hevc,
        json!(""),
    );
    // "Standard" is what a new server has, exclusions included.
    standard["forbidden_sources"] = json!(d.forbidden_sources);
    standard["allow_poor_dubs"] = json!(d.allow_poor_dubs);
    [
        (
            // From 720p on: a title that exists in nothing better still comes, and is replaced
            // once something better does.
            a.preset_cinema,
            fill(720, 2160, 2160, false, json!(40 * 1024)),
        ),
        (a.preset_standard, standard),
        (
            a.preset_saving,
            fill(720, 1080, 1080, true, json!(6 * 1024)),
        ),
    ]
}

/// The form of a profile; without a number it adds one.
fn quality_form(ctx: &Ctx, p: &NamedQualityProfile) -> Html {
    let a = ctx.t.acq;
    let q = &p.profile;
    let api = "/api/v1/quality-profiles";
    let (api, method, next) = match p.id {
        0 => (api.to_owned(), "POST", "reload"),
        id => (format!("{api}/{id}"), "PUT", "saved"),
    };
    api_form(
        &api,
        method,
        next,
        html! {
            (field(ctx.t.name, None, html! { input type="text" name="name" value=(p.name) maxlength="80" required; }))
            div.row role="group" aria-label=(a.presets) {
                span.caption { (a.presets) }
                @for (label, values) in quality_presets(a) {
                    button.btn.secondary.small type="button" data-preset=(values.to_string())
                        data-filled=(a.preset_filled) { (label) }
                }
            }
            p.caption.preset-status role="status" aria-live="polite" {}
            div.row {
                (field(a.min_height, None, height_select("min_height", q.min_height)))
                (field(a.preferred_height, None, height_select("preferred_height", q.preferred_height)))
                (field(a.max_height, None, height_select("max_height", q.max_height)))
                (field(a.upgrade_until, None, height_select("upgrade_until_height", q.upgrade_until_height)))
            }
            fieldset.checks {
                legend { (a.forbidden_sources) }
                @for s in Source::ALL.into_iter().filter(|s| !s.is_pre_release()) {
                    label.check {
                        input type="checkbox" name="forbidden_sources" data-type="set" value=(s.as_str())
                            checked[q.forbidden_sources.contains(&s)];
                        span { (a.source(s)) }
                    }
                }
                p.field-hint { (a.forbidden_hint) }
            }
            label.check { input type="checkbox" name="allow_poor_dubs" checked[q.allow_poor_dubs]; span { (a.allow_poor_dubs) } }
            label.check { input type="checkbox" name="prefer_hevc" checked[q.prefer_hevc]; span { (a.prefer_hevc) } }
            label.check { input type="checkbox" name="replace_existing" checked[q.replace_existing]; span { (a.replace_existing) } }
            p.field-hint { (a.replace_existing_hint) }
            div.row {
                (field(a.min_size, None, html! { input type="number" name="min_size_mb" data-type="int" min="0" value=[q.min_size_mb]; }))
                (field(a.max_size, None, html! { input type="number" name="max_size_mb" data-type="int" min="0" value=[q.max_size_mb]; }))
            }
            button.btn.primary type="submit" { (icon("confirm")) (a.save) }
        },
    )
}

/// The profiles, and once there are several which library uses which: films and episodes differ
/// in what a good size is.
fn quality_section(ctx: &Ctx, profiles: &[NamedQualityProfile]) -> Result<Html, PageError> {
    let a = ctx.t.acq;
    let scope = ctx.caller()?.effective.libraries.clone();
    let libraries = ctx.store(|s| {
        let mut used = Vec::new();
        for library in s.list_libraries(&scope)? {
            if matches!(library.kind, LibraryKind::Movie | LibraryKind::Series) {
                let profile = s.library_quality(library.id)?;
                used.push((library, profile));
            }
        }
        Ok(used)
    })?;
    let new = NamedQualityProfile {
        id: 0,
        name: String::new(),
        profile: QualityProfile::default(),
    };
    Ok(html! {
        @for p in profiles { (quality_form(ctx, p)) }
        @if profiles.len() > 1 && !libraries.is_empty() {
            h3.section-label { (a.quality_per_library) }
            @for (library, used) in &libraries {
                (api_form(
                    &format!("/api/v1/libraries/{}/quality-profile", library.id),
                    "PUT",
                    "saved",
                    html! {
                        (field(&library.name, None, html! {
                            select name="quality_profile_id" data-type="int" {
                                @for p in profiles {
                                    option value=(p.id) selected[*used == Some(p.id)] { (p.name) }
                                }
                            }
                        }))
                        button.btn.secondary type="submit" { (a.save) }
                    },
                ))
            }
        }
        details {
            summary { (a.add_quality) }
            (quality_form(ctx, &new))
        }
    })
}

pub(crate) fn device_section(ctx: &Ctx, devices: &[DeviceProfile]) -> Html {
    let a = ctx.t.acq;
    let allowed = symmedia_domain::decision::allowed_codecs(
        devices.iter().map(|d| d.video_codecs.as_slice()),
    );
    let codec_list = |codecs: &[VideoCodec]| {
        codecs
            .iter()
            .map(|c| c.as_str().to_uppercase())
            .collect::<Vec<_>>()
            .join(", ")
    };
    html! {
        details.card {
            summary { h2.card-heading #device-heading { (a.device_heading) } }
            p.caption { (a.device_hint) }
            p #allowed-codecs {
                strong { (a.allowed) ": " }
                (codec_list(&allowed.iter().copied().collect::<Vec<_>>()))
                " · AV1, VVC: " (a.excluded)
            }
            table.list {
                thead { tr { th { (ctx.t.name) } th { (a.video_codecs) } th { (a.audio_codecs) } th { (a.max_resolution) } th {} } }
                tbody {
                    @for d in devices {
                        tr {
                            td { (d.name) }
                            td { (codec_list(&d.video_codecs)) }
                            td { (d.audio_codecs.join(", ")) }
                            td { (d.max_height) "p" @if d.hdr { " · HDR" } }
                            td {
                                @if devices.len() > 1 {
                                    form data-api=(format!("/api/v1/device-profiles/{}", d.id)) data-method="DELETE"
                                        data-next="reload" data-confirm=(a.delete_device_confirm) {
                                        button.btn.secondary type="submit" { (icon("delete")) (a.delete_device) }
                                        p.form-status role="status" aria-live="polite" {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            details {
                summary { (a.add_device) }
                (api_form("/api/v1/device-profiles", "POST", "reload", html! {
                    (field(ctx.t.name, None, html! { input type="text" name="name" maxlength="80" required; }))
                    fieldset.checks {
                        legend { (a.video_codecs) }
                        @for c in VIDEO_CODECS {
                            label.check {
                                input type="checkbox" name="video_codecs" data-type="set" value=(c.as_str())
                                    checked[matches!(c, VideoCodec::H264 | VideoCodec::Hevc)];
                                span { (c.as_str().to_uppercase()) }
                            }
                        }
                    }
                    (field(a.audio_codecs, None, html! { input type="text" name="audio_codecs" data-type="list" value="aac, ac3, eac3"; }))
                    div.row {
                        (field(a.max_resolution, None, height_select("max_height", 2160)))
                        label.check { input type="checkbox" name="hdr"; span { (a.hdr) } }
                    }
                    button.btn.primary type="submit" { (icon("confirm")) (a.add_device) }
                }))
            }
        }
    }
}

/// A stored block reason in words: `import rejected: rule (values); rule` names the rules, the
/// raw text with file lists stays behind "Details".
fn block_reason(ctx: &Ctx, reason: &str) -> String {
    let de = ctx.lang == super::Lang::De;
    let a = ctx.t.acq;
    let rules = |rest: &str| {
        rest.split("; ")
            .map(|part| a.rule(part.split(" (").next().unwrap_or(part).trim()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(rest) = reason.strip_prefix("import rejected: ") {
        format!(
            "{}: {}",
            if de {
                "Import abgelehnt"
            } else {
                "Import rejected"
            },
            rules(rest)
        )
    } else if let Some(rest) = reason.strip_prefix("download failed: ") {
        // ponytail: only the engine's most common failure is worded; others keep its text.
        let rest = if de && rest.starts_with("encrypted archive") {
            "verschlüsseltes Archiv, Passwort fehlt"
        } else {
            rest
        };
        format!(
            "{}: {rest}",
            if de {
                "Download fehlgeschlagen"
            } else {
                "Download failed"
            }
        )
    } else {
        reason.to_owned()
    }
}

fn blocklist_row(ctx: &Ctx, e: &BlockEntry) -> Html {
    let a = ctx.t.acq;
    let short = block_reason(ctx, &e.reason);
    html! {
        tr {
            td {
                (release_name(&e.name))
                p.caption {
                    time data-ts=(e.created_at) {}
                    @if let Some(by) = &e.created_by { " · " (by) }
                }
            }
            td.reason {
                (short)
                @if e.reason.contains(" (") && e.reason.starts_with("import rejected: ") {
                    details { summary { "Details" } p.caption.code { (e.reason) } }
                }
            }
            td {
                form data-api=(format!("/api/v1/blocklist/{}", e.id)) data-method="DELETE" data-next="reload" {
                    button.btn.secondary.small type="submit" { (icon("close")) (a.unblock) }
                    p.form-status role="status" aria-live="polite" {}
                }
            }
        }
    }
}

fn blocklist_section(ctx: &Ctx, entries: &[BlockEntry]) -> Html {
    let a = ctx.t.acq;
    let de = ctx.lang == super::Lang::De;
    // The newest entries matter; hundreds of old ones would make the page endless.
    const SHOWN: usize = 15;
    html! {
        details.card {
            summary { h2.card-heading #blocklist-heading { (a.blocklist_heading) " · " (entries.len()) } }
            p.caption { (a.blocklist_hint) }
            @if entries.is_empty() {
                p.caption #blocklist-empty { (a.blocklist_none) }
            } @else {
                table.list #blocklist {
                    thead { tr { th { (a.col_release) } th { (a.reason) } th {} } }
                    tbody {
                        @for e in entries.iter().take(SHOWN) { (blocklist_row(ctx, e)) }
                    }
                }
                @if entries.len() > SHOWN {
                    details {
                        summary { (if de { "Ältere anzeigen" } else { "Show older" }) " · " (entries.len() - SHOWN) }
                        table.list {
                            tbody {
                                @for e in entries.iter().skip(SHOWN) { (blocklist_row(ctx, e)) }
                            }
                        }
                    }
                }
            }
            details {
                summary { (a.block) }
                (api_form("/api/v1/blocklist", "POST", "reload", html! {
                    div.row {
                        (field(a.col_release, None, html! { input type="text" name="name" maxlength="300" required spellcheck="false"; }))
                        (field(a.reason, None, html! { input type="text" name="reason" maxlength="500" required; }))
                    }
                    button.btn.secondary type="submit" { (icon("lock")) (a.block) }
                }))
            }
        }
    }
}

fn indexer_fields(ctx: &Ctx, ix: Option<&Indexer>) -> Html {
    let a = ctx.t.acq;
    let protocol = ix.map_or("newznab", |i| i.protocol.as_str());
    html! {
        div.row {
            (field(ctx.t.name, None, html! { input type="text" name="name" value=[ix.map(|i| i.name.as_str())] maxlength="80" required; }))
            (field(a.protocol, None, html! {
                select name="protocol" {
                    option value="newznab" selected[protocol == "newznab"] { "Newznab (Usenet)" }
                    option value="torznab" selected[protocol == "torznab"] { "Torznab (Torrent)" }
                }
            }))
        }
        div.row {
            (field(a.url, None, html! { input type="text" name="url" value=[ix.map(|i| i.url.as_str())] placeholder="https://indexer.example" maxlength="500" required spellcheck="false"; }))
            (field(a.api_key, ix.map(|_| a.api_key_keep), html! {
                @if ix.is_some() {
                    input type="password" name="api_key" autocomplete="off" maxlength="500";
                } @else {
                    input type="password" name="api_key" autocomplete="off" maxlength="500" required;
                }
            }))
        }
        div.row {
            (field(a.daily_limit, Some(a.limit_hint), html! { input type="number" name="daily_limit" data-type="int" min="1" value=[ix.and_then(|i| i.daily_limit)]; }))
            (field(a.grab_limit, Some(a.limit_hint), html! { input type="number" name="grab_limit" data-type="int" min="1" value=[ix.and_then(|i| i.grab_limit)]; }))
            (field(a.priority, None, html! { input type="number" name="priority" data-type="int" value=(ix.map_or(25, |i| i.priority)); }))
        }
        (field(a.default_language, Some(a.default_language_hint), html! {
            @let current = ix.and_then(|i| i.default_language.as_deref());
            select name="default_language" {
                option value="" selected[current.is_none()] { (a.default_language_none) }
                @for code in ["ger", "eng", "fre", "spa", "ita", "jpn"] {
                    option value=(code) selected[current == Some(code)] { (super::pages::language_name(ctx.lang, code)) }
                }
                @if let Some(other) = current.filter(|c| !["ger", "eng", "fre", "spa", "ita", "jpn"].contains(c)) {
                    option value=(other) selected { (other) }
                }
            }
        }))
        label.check { input type="checkbox" name="streaming" checked[ix.is_none_or(|i| i.streaming)]; span { (a.streaming) } }
        p.caption { (a.streaming_hint) }
        label.check { input type="checkbox" name="owner_only" checked[ix.is_some_and(|i| i.owner_only)]; span { (a.owner_only) } }
        p.caption { (a.owner_only_hint) }
        label.check { input type="checkbox" name="enabled" checked[ix.is_none_or(|i| i.enabled)]; span { (a.enabled) } }
    }
}

fn indexer_status(ctx: &Ctx, ix: &Indexer, now: i64) -> Html {
    let a = ctx.t.acq;
    html! {
        @if let Some(until) = ix.paused_until.filter(|&u| u > now) {
            span.badge.tone-warning { (a.paused_until) " " time data-ts=(until) {} }
            @if let Some(r) = &ix.pause_reason { p.caption { (r) } }
        } @else if let Some(e) = &ix.last_error {
            span.badge.tone-critical { (icon("warning")) (e) }
        } @else if ix.last_ok_at.is_some() {
            span.badge.tone-positive { (a.status_ok) }
        } @else {
            span.badge { (a.status_new) }
        }
    }
}

fn indexers_section(ctx: &Ctx, indexers: &[Indexer]) -> Html {
    let a = ctx.t.acq;
    let now = crate::auth::now();
    let usage = |used: u32, limit: Option<u32>| match limit {
        Some(l) => format!("{used}/{l}"),
        None => used.to_string(),
    };
    html! {
        details.card {
            summary { h2.card-heading #indexers-heading { (a.indexers_heading) " · " (indexers.len()) } }
            p.caption { (a.indexers_hint) }
            @if indexers.is_empty() {
                p.caption { (a.indexers_none) }
            } @else {
                table.list #indexers {
                    thead { tr { th { (ctx.t.name) } th { (a.status) } th { (a.today) } th {} } }
                    tbody {
                        @for ix in indexers {
                            tr data-indexer=(ix.name) {
                                td {
                                    strong { (ix.name) }
                                    p.caption { (ix.protocol.as_str()) " · " span.code { (ix.url) } @if !ix.streaming { " · " (a.streaming_off) } @if ix.owner_only { " · " (a.owner_only) } @if !ix.enabled { " · " (ctx.t.acq.enabled) ": –" } }
                                }
                                td { (indexer_status(ctx, ix, now)) }
                                td.usage {
                                    (usage(ix.queries_today, ix.daily_limit)) " " (a.queries)
                                    br;
                                    (usage(ix.grabs_today, ix.grab_limit)) " " (a.grabs)
                                }
                                td {
                                    div.actions {
                                        (api_form(&format!("/api/v1/indexers/{}/test", ix.id), "POST", "reload", html! {
                                            button.btn.small type="submit" { (icon("refresh")) (a.test) }
                                        }))
                                        @if ix.paused_until.is_some_and(|u| u > now) {
                                            (api_form(&format!("/api/v1/indexers/{}/resume", ix.id), "POST", "reload", html! {
                                                button.btn.small type="submit" { (icon("play")) (a.resume) }
                                            }))
                                        }
                                        form data-api=(format!("/api/v1/indexers/{}", ix.id)) data-method="DELETE"
                                            data-next="reload" data-confirm=(a.delete_indexer_confirm) {
                                            button.btn.small type="submit" { (icon("delete")) (a.delete_indexer) }
                                            p.form-status role="status" aria-live="polite" {}
                                        }
                                    }
                                    details {
                                        summary { (a.edit) }
                                        (api_form(&format!("/api/v1/indexers/{}", ix.id), "PUT", "reload", html! {
                                            (indexer_fields(ctx, Some(ix)))
                                            button.btn.primary type="submit" { (icon("confirm")) (a.save) }
                                        }))
                                    }
                                }
                            }
                        }
                    }
                }
            }
            details #add-indexer {
                summary { (a.add_indexer) }
                (api_form("/api/v1/indexers", "POST", "reload", html! {
                    (indexer_fields(ctx, None))
                    button.btn.primary type="submit" { (icon("confirm")) (a.add_indexer) }
                }))
            }
        }
    }
}

/// Direct book sources (D93): only in the advanced view, never on by itself. The password field
/// is write-only; the list names no service.
fn sources_section(ctx: &Ctx, sources: &[crate::eapi::Source]) -> Html {
    let a = ctx.t.acq;
    let now = crate::auth::now();
    html! {
        details.card {
            summary { h2.card-heading #sources-heading { (a.sources_heading) " · " (sources.len()) } }
            p.caption { (a.sources_hint) }
            @if sources.is_empty() {
                p.caption { (a.sources_none) }
            } @else {
                table.list #sources {
                    thead { tr { th { (a.source_label) } th { (a.status) } th { (a.quota) } th {} } }
                    tbody {
                        @for s in sources {
                            tr data-source=(s.label) {
                                td {
                                    strong { (s.label) }
                                    p.caption {
                                        (s.username) " · " span.code { (s.domain) }
                                        @if !s.enabled { " · " (a.enabled) ": –" }
                                    }
                                }
                                td { (source_status(ctx, s, now)) }
                                td.usage {
                                    (quota_text(s))
                                    @if let Some(at) = s.quota_at {
                                        br;
                                        time data-ts=(at) {}
                                    }
                                }
                                td {
                                    div.actions {
                                        (api_form(&format!("/api/v1/eapi-sources/{}/test", s.id), "POST", "reload", html! {
                                            button.btn.small type="submit" { (icon("refresh")) (a.test) }
                                        }))
                                        // One click switches the source on or off; the form carries
                                        // the identity fields a PATCH needs.
                                        (api_form(&format!("/api/v1/eapi-sources/{}", s.id), "PATCH", "reload", html! {
                                            input type="hidden" name="label" value=(s.label);
                                            input type="hidden" name="domain" value=(s.domain);
                                            input type="hidden" name="username" value=(s.username);
                                            input type="hidden" name="enabled" data-type="bool" value=(if s.enabled { "false" } else { "true" });
                                            button.btn.small type="submit" {
                                                @if s.enabled { (icon("pause")) (a.source_pause) }
                                                @else { (icon("play")) (a.source_activate) }
                                            }
                                        }))
                                        form data-api=(format!("/api/v1/eapi-sources/{}", s.id)) data-method="DELETE"
                                            data-next="reload" data-confirm=(a.source_delete_confirm) {
                                            button.btn.small type="submit" { (icon("delete")) (a.source_delete) }
                                            p.form-status role="status" aria-live="polite" {}
                                        }
                                    }
                                    details {
                                        summary { (a.edit) }
                                        (api_form(&format!("/api/v1/eapi-sources/{}", s.id), "PATCH", "reload", html! {
                                            (source_fields(ctx, Some(s)))
                                            button.btn.primary type="submit" { (icon("confirm")) (a.save) }
                                        }))
                                    }
                                }
                            }
                        }
                    }
                }
            }
            details #add-source {
                summary { (a.source_add) }
                (api_form("/api/v1/eapi-sources", "POST", "reload", html! {
                    (source_fields(ctx, None))
                    button.btn.primary type="submit" { (icon("confirm")) (a.source_add) }
                }))
            }
        }
    }
}

fn source_fields(ctx: &Ctx, source: Option<&crate::eapi::Source>) -> Html {
    let a = ctx.t.acq;
    html! {
        div.row {
            (field(a.source_label, None, html! { input type="text" name="label" value=[source.map(|s| s.label.as_str())] maxlength="80" required; }))
            (field(a.url, None, html! { input type="text" name="domain" value=[source.map(|s| s.domain.as_str())] placeholder="https://source.example" maxlength="500" required spellcheck="false"; }))
        }
        div.row {
            (field(a.source_user, None, html! { input type="text" name="username" value=[source.map(|s| s.username.as_str())] maxlength="200" required spellcheck="false" autocomplete="username"; }))
            (field(ctx.t.password, source.map(|_| a.password_keep), html! {
                @if source.is_some() {
                    input type="password" name="password" autocomplete="new-password" maxlength="500";
                } @else {
                    input type="password" name="password" autocomplete="new-password" maxlength="500" required;
                }
            }))
        }
        label.check { input type="checkbox" name="enabled" checked[source.is_none_or(|s| s.enabled)]; span { (a.enabled) } }
    }
}

fn quota_text(source: &crate::eapi::Source) -> String {
    match (source.quota_used, source.quota_limit) {
        (Some(used), Some(limit)) => format!("{used}/{limit}"),
        (Some(used), None) => used.to_string(),
        _ => "–".to_owned(),
    }
}

fn source_status(ctx: &Ctx, source: &crate::eapi::Source, now: i64) -> Html {
    let a = ctx.t.acq;
    html! {
        @if !source.enabled {
            span.badge { (a.enabled) ": –" }
        } @else if let Some(until) = source.paused_until.filter(|&u| u > now) {
            span.badge.tone-warning { (a.paused_until) " " time data-ts=(until) {} }
            @if let Some(r) = &source.pause_reason { p.caption { (r) } }
        } @else if let Some(e) = &source.last_error {
            span.badge.tone-critical { (icon("warning")) (e) }
        } @else if source.last_ok_at.is_some() {
            span.badge.tone-positive { (a.status_ok) }
        } @else {
            span.badge { (a.status_new) }
        }
    }
}

fn decisions_section(ctx: &Ctx, wanted: i64, decisions: &[StoredDecision]) -> Html {
    let a = ctx.t.acq;
    let mut runs: Vec<(&str, i64, Vec<&StoredDecision>)> = Vec::new();
    for d in decisions {
        match runs.iter_mut().find(|(r, _, _)| *r == d.run_id) {
            Some((_, _, list)) => list.push(d),
            None => runs.push((&d.run_id, d.created_at, vec![d])),
        }
    }
    let finding = |v: &serde_json::Value| -> Vec<String> {
        serde_json::from_value::<Vec<Finding>>(v.clone())
            .unwrap_or_default()
            .iter()
            .map(|f| finding_text(a, f))
            .collect()
    };
    html! {
        section.card aria-labelledby="decisions-heading" {
            h2.card-heading #decisions-heading { (a.decisions_heading) }
            (api_form(&format!("/api/v1/wanted/{wanted}/search"), "POST", "reload", html! {
                button.btn.secondary type="submit" { (icon("search")) (a.search_now) }
            }))
            @if runs.is_empty() { p.caption { (a.decisions_none) } }
            @for (run, at, rows) in runs.iter().take(3) {
                h3.section-label { (a.run) " " time data-ts=(at) {} @if ctx.advanced() { " · " span.code { (run) } } }
                table.list.decision-run {
                    thead { tr { th { (a.col_release) } th { (a.col_outcome) } th { (a.col_reasons) } } }
                    tbody {
                        @for d in rows {
                            tr data-outcome=(d.outcome) {
                                td {
                                    (release_name(&d.name))
                                    p.caption {
                                        (d.indexer) @if d.grabbed_at.is_some() { " · ✓" }
                                        @if let Some(by) = &d.override_by { " · " (a.overridden_by) " " (by) }
                                    }
                                    @if d.outcome != "rejected" && d.grabbed_at.is_none() {
                                        (api_form(&format!("/api/v1/decisions/{}/grab", d.id), "POST", "reload", html! {
                                            button.btn.small type="submit" { (icon("play")) (a.grab) }
                                        }))
                                    } @else if d.grabbed_at.is_none() && d.wanted_id.is_some() {
                                        // Rules can be wrong (issue #100): a person grabs it anyway, recorded.
                                        form data-api=(format!("/api/v1/decisions/{}/override", d.id)) data-method="POST" data-next="reload" data-confirm=(a.override_confirm) {
                                            button.btn.small type="submit" { (icon("play")) (a.grab_override) }
                                            p.form-status role="status" aria-live="polite" {}
                                        }
                                    }
                                }
                                td {
                                    @let (label, tone) = match d.outcome.as_str() {
                                        "chosen" => (a.chosen, "positive"),
                                        "accepted" => (a.accepted, "neutral"),
                                        _ => (a.rejected, "critical"),
                                    };
                                    span.badge class=(format!("tone-{tone}")) { (label) }
                                }
                                td {
                                    @if d.outcome == "rejected" {
                                        ul.plain.reasons { @for f in finding(&d.rules) { li { (f) } } }
                                    } @else {
                                        span.caption { (d.score) " " (a.points) ": " }
                                        (finding(&d.preferences).join(" · "))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn state_label(a: &AcqTexts, state: &str) -> &'static str {
    a.states
        .iter()
        .find(|(s, _)| *s == state)
        .map_or("", |(_, l)| l)
}

pub(super) fn download_controls(ctx: &Ctx, id: i64, paused: bool) -> Html {
    let a = ctx.t.acq;
    let endpoint = format!("/api/v1/queue/{id}");
    html! {
        (api_form(&endpoint, "PATCH", "reload", html! {
            input type="hidden" name="paused" data-type="bool" value=((!paused).to_string());
            button.btn.small type="submit" { (icon(if paused { "play" } else { "pause" })) (if paused { a.resume_download } else { a.pause_download }) }
        }))
        form data-api=(&endpoint) data-method="DELETE" data-next="reload" data-confirm=(a.cancel_confirm) {
            button.btn.small type="submit" { (icon("close")) (a.cancel) }
            p.form-status role="status" aria-live="polite" {}
        }
    }
}

/// Rows of the queue; more only when more downloads than this are active.
const QUEUE_ROWS: usize = 30;

/// The queue (#74): every active download first, so what the heading counts can be paused and
/// cancelled, then the newest of the others.
fn queue(s: &Store, libraries: &Libraries) -> Result<Vec<Download>, StoreError> {
    const ACTIVE: [&str; 2] = ["queued", "downloading"];
    let mut rows = s.downloads_for(libraries, &ACTIVE)?;
    let room = QUEUE_ROWS.saturating_sub(rows.len());
    let others = s
        .downloads_for(libraries, &[])?
        .into_iter()
        .filter(|d| !ACTIVE.contains(&d.state.as_str()));
    rows.extend(others.take(room));
    Ok(rows)
}

fn queue_section(ctx: &Ctx, downloads: &[Download], raising: &HashSet<i64>) -> Html {
    let a = ctx.t.acq;
    html! {
        section.card #download-queue data-live-section aria-labelledby="queue-heading" {
            h2.card-heading #queue-heading { (a.queue_heading) " · " (downloads.iter().filter(|d| matches!(d.state.as_str(), "queued" | "downloading")).count()) }
            @if downloads.is_empty() {
                p.caption { (a.queue_none) }
            } @else {
                table.list #queue {
                    thead { tr { th { (a.col_release) } th { (a.status) } th {} } }
                    tbody {
                        @for d in downloads {
                            tr data-state=(d.state) {
                                td {
                                    (release_name(&d.name))
                                    @if d.wanted_id.is_some_and(|w| raising.contains(&w)) {
                                        " " span.badge { (a.raising_quality) }
                                    }
                                    p.caption {
                                        (d.client_name.as_deref().unwrap_or("–")) " · " time data-ts=(d.created_at) {}
                                        @if ctx.advanced() && let Some(path) = d.imported_path.as_ref().or(d.local_path.as_ref()) { br; span.code { (path) } }
                                    }
                                }
                                td {
                                    @let tone = match d.state.as_str() {
                                        "completed" | "imported" => "positive",
                                        "failed" | "rejected" => "critical",
                                        _ => "neutral",
                                    };
                                    span.badge class=(format!("tone-{tone}")) {
                                        @if d.paused { (a.download_paused) }
                                        @else if d.state == "completed" { (a.download_importing) }
                                        @else { (state_label(a, &d.state)) }
                                    }
                                    @if matches!(d.state.as_str(), "queued" | "downloading") {
                                        progress value=(format!("{:.3}", d.progress)) max="1" aria-label=(a.status) {}
                                        p.caption {
                                            (format!("{:.0} %", d.progress * 100.0))
                                            @if let Some(seconds) = d.eta_seconds.filter(|_| !d.paused && d.updated_at >= crate::auth::now() - 30) {
                                                " · " (super::wishes::eta(seconds))
                                            }
                                        }
                                    }
                                    @if let Some(e) = &d.error { p.caption.tone-critical[d.state != "downloading"] { (e) } }
                                }
                                td {
                                    @if matches!(d.state.as_str(), "queued" | "downloading") {
                                        (download_controls(ctx, d.id, d.paused))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn client_fields(ctx: &Ctx, c: Option<&Client>) -> Html {
    let a = ctx.t.acq;
    let kind = c.map_or("sabnzbd", |c| c.kind.as_str());
    let map = c.and_then(|c| c.path_map.first());
    html! {
        div.row {
            (field(ctx.t.name, None, html! { input type="text" name="name" value=[c.map(|c| c.name.as_str())] maxlength="80" required; }))
            (field(a.client_kind, None, html! {
                select name="kind" {
                    option value="sabnzbd" selected[kind == "sabnzbd"] { "SABnzbd" }
                    option value="nzbget" selected[kind == "nzbget"] { "NZBGet" }
                    option value="qbittorrent" selected[kind == "qbittorrent"] { "qBittorrent" }
                }
            }))
        }
        div.row {
            (field(a.url, None, html! { input type="text" name="url" value=[c.map(|c| c.url.as_str())] placeholder="http://127.0.0.1:8080" maxlength="500" required spellcheck="false"; }))
            (field(a.username, None, html! { input type="text" name="username" value=[c.and_then(|c| c.username.as_deref())] maxlength="100" autocomplete="off"; }))
            (field(a.secret, c.map(|_| a.secret_hint), html! { input type="password" name="secret" maxlength="500" autocomplete="off"; }))
        }
        div.row {
            (field(a.category, None, html! { input type="text" name="category" value=(c.map_or("symmedia", |c| c.category.as_str())) maxlength="64"; }))
            (field(a.path_map, Some(a.path_map_hint), html! {
                div.inline-field {
                    input type="text" name="map_remote" data-skip value=[map.map(|m| m.remote.as_str())] placeholder="/downloads" spellcheck="false";
                    span { "→" }
                    input type="text" name="map_local" data-skip value=[map.map(|m| m.local.as_str())] placeholder="/srv/downloads" spellcheck="false";
                }
                input type="hidden" name="path_map" data-type="json" data-path-map value=(serde_json::to_string(&c.map(|c| c.path_map.clone()).unwrap_or_default()).unwrap_or_else(|_| "[]".into()));
            }))
        }
        label.check { input type="checkbox" name="enabled" checked[c.is_none_or(|c| c.enabled)]; span { (a.enabled) } }
    }
}

fn clients_section(ctx: &Ctx, clients: &[Client], torrent_on: bool, shadow: bool) -> Html {
    let a = ctx.t.acq;
    html! {
        details.card {
            summary { h2.card-heading #clients-heading { (a.clients_heading) " · " (clients.len()) } }
            p.caption { (a.clients_hint) }
            (api_form("/api/v1/acquisition/settings", "PUT", "reload", html! {
                label.check {
                    input type="checkbox" name="torrent_enabled" checked[torrent_on];
                    span { (a.torrent_enabled) }
                }
                p.field-hint { (a.torrent_hint) }
                label.check {
                    input type="checkbox" name="shadow_mode" checked[shadow];
                    span { (a.shadow_mode) }
                }
                p.field-hint { (a.shadow_hint) }
                button.btn.small type="submit" { (icon("confirm")) (a.save) }
            }))
            @if clients.iter().all(|c| c.kind.builtin()) {
                p.caption { (a.clients_none) }
            } @else {
                table.list #clients {
                    thead { tr { th { (ctx.t.name) } th { (a.status) } th {} } }
                    tbody {
                        @for c in clients.iter().filter(|c| !c.kind.builtin()) {
                            tr data-client=(c.name) {
                                td { strong { (c.name) } p.caption { (c.kind.as_str()) " · " span.code { (c.url) } } }
                                td {
                                    @if let Some(e) = &c.last_error { span.badge.tone-critical { (icon("warning")) (e) } }
                                    @else if c.last_ok_at.is_some() { span.badge.tone-positive { (a.status_ok) } }
                                    @else { span.badge { (a.status_new) } }
                                    @if !c.enabled { p.caption { (a.enabled) ": –" } }
                                }
                                td {
                                    div.actions {
                                        (api_form(&format!("/api/v1/download-clients/{}/test", c.id), "POST", "reload", html! {
                                            button.btn.small type="submit" { (icon("refresh")) (a.test) }
                                        }))
                                        form data-api=(format!("/api/v1/download-clients/{}", c.id)) data-method="DELETE"
                                            data-next="reload" data-confirm=(a.delete_client_confirm) {
                                            button.btn.small type="submit" { (icon("delete")) (a.delete_indexer) }
                                            p.form-status role="status" aria-live="polite" {}
                                        }
                                    }
                                    details {
                                        summary { (a.edit) }
                                        (api_form(&format!("/api/v1/download-clients/{}", c.id), "PUT", "reload", html! {
                                            (client_fields(ctx, Some(c)))
                                            button.btn.primary type="submit" { (icon("confirm")) (a.save) }
                                        }))
                                    }
                                }
                            }
                        }
                    }
                }
            }
            details #add-client {
                summary { (a.add_client) }
                (api_form("/api/v1/download-clients", "POST", "reload", html! {
                    (client_fields(ctx, None))
                    button.btn.primary type="submit" { (icon("confirm")) (a.add_client) }
                }))
            }
        }
    }
}

pub(crate) async fn page(ctx: Ctx, Query(q): Query<CheckQuery>) -> Result<Response, PageError> {
    let a = ctx.t.acq;
    let (profiles, devices, blocklist, indexers) = ctx.store(|s| {
        Ok((
            s.quality_profiles()?,
            s.device_profiles()?,
            s.blocklist()?,
            s.indexers()?,
        ))
    })?;
    let libraries = &ctx.caller()?.effective.libraries;
    let (downloads, clients, torrent_on, shadow, servers) = ctx.store(|s| {
        Ok((
            queue(s, libraries)?,
            s.download_clients()?,
            s.torrent_enabled()?,
            s.shadow_mode()?,
            s.usenet_servers()?,
        ))
    })?;
    // Direct sources exist only in the advanced view (D76); basic users never load them.
    let sources = if ctx.advanced() {
        ctx.store(|s| s.eapi_sources())?
    } else {
        Vec::new()
    };
    let decisions = match q.wanted {
        Some(id) => ctx.store(|s| {
            if !crate::commands::wish_in_scope(s, libraries, Some(id))? {
                return Ok(None);
            }
            let name: Option<String> = s
                .conn()
                .query_row("SELECT name FROM wanted WHERE id = ?1", [id], |r| r.get(0))
                .ok();
            Ok(match name {
                Some(n) => Some((n, s.decisions(id)?)),
                None => None,
            })
        })?,
        None => None,
    };
    // A wish's decisions are their own short page, reached from "Anfragen" (no detour through
    // the whole acquisition setup).
    if let (Some(id), Some((name, list))) = (q.wanted, &decisions) {
        let de = ctx.lang == super::Lang::De;
        let content = html! {
            p { a.btn.secondary.small href="/requests" { (icon("back")) (if de { "Zurück zu den Anfragen" } else { "Back to requests" }) } }
            (decisions_section(&ctx, id, list))
        };
        return Ok(shell(
            &ctx,
            Head {
                title: name,
                subtitle: Some(if de {
                    "Was der Server gefunden hat und warum er es genommen oder abgelehnt hat."
                } else {
                    "What the server found and why it took or declined it."
                }),
                nav: Nav::Requests,
                scripts: &[],
            },
            content,
        ));
    }
    let check = check_section(&ctx, &q)?;
    let raising: HashSet<i64> = ctx.store(|s| {
        let mut stmt = s
            .conn()
            .prepare("SELECT id FROM wanted WHERE quality_rule = 1")?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        Ok(ids.collect::<Result<_, _>>()?)
    })?;
    let quality = ctx.store(|s| s.default_download_height())?;
    let de = ctx.lang == super::Lang::De;
    let content = html! {
        (queue_section(&ctx, &downloads, &raising))
        (indexers_section(&ctx, &indexers))
        @if ctx.advanced() {
            (sources_section(&ctx, &sources))
        }
        @if shadow {
            div.notice role="status" { (icon("info")) strong { (a.shadow_on) } }
        }
        (clients_section(&ctx, &clients, torrent_on, shadow))
        (super::engines::section(&ctx, &clients, &servers, torrent_on))
        (check)
        details.card {
            summary { h2.card-heading #quality-heading { (a.quality_heading) } }
            (api_form("/api/v1/acquisition/settings", "PUT", "reload", html! {
                (field(if de { "Standard-Downloadqualität" } else { "Default download quality" }, None, html! {
                    select name="default_quality_height" data-type="int" {
                        option value="0" selected[quality.is_none()] { (if de { "Bibliotheksprofil" } else { "Library profile" }) }
                        (super::wishes::quality_choices(quality))
                    }
                }))
                button.btn.primary type="submit" { (a.save) }
            }))
            (quality_section(&ctx, &profiles)?)
        }
        (device_section(&ctx, &devices))
        (blocklist_section(&ctx, &blocklist))
    };
    Ok(shell(
        &ctx,
        Head {
            title: a.nav,
            subtitle: Some(a.subtitle),
            nav: Nav::Acquisition,
            scripts: &[],
        },
        content,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::server::router;
    use crate::server::testing::*;

    /// #74: every download the heading counts is in the list, however many newer ones there are;
    /// the others follow, newest first, up to 30 rows.
    #[tokio::test]
    async fn active_downloads_lead_the_queue() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let add = |name: &str, download_state: &str, paused: bool, at: i64| -> i64 {
            state
                .with_store(|s| {
                    s.conn().execute(
                        "INSERT INTO download (client_ref, name, protocol, state, paused, created_at, updated_at)
                         VALUES (?1, ?1, 'usenet', ?2, ?3, ?4, ?4)",
                        rusqlite::params![name, download_state, paused, at],
                    )?;
                    Ok::<_, rusqlite::Error>(s.conn().last_insert_rowid())
                })
                .unwrap()
                .unwrap()
        };
        let slow = add("Slow", "downloading", false, 1);
        let held = add("Held", "queued", true, 2);
        for i in 0..40 {
            add(&format!("Done-{i:02}"), "imported", false, 100 + i);
        }
        let queue = async || {
            let (status, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
            assert_eq!(status, StatusCode::OK);
            let from = html.find(r#"id="download-queue""#).unwrap();
            html[from..from + html[from..].find("</section>").unwrap()].to_owned()
        };
        let list = queue().await;
        assert!(list.contains("Queue · 2"), "{list}");
        // Both counted downloads lead the list, each with its two buttons.
        let at = |name: &str| {
            list.find(&format!(">{name}<"))
                .unwrap_or_else(|| panic!("{name}"))
        };
        assert!(
            at("Held") < at("Slow") && at("Slow") < at("Done-39"),
            "{list}"
        );
        assert!(at("Done-39") < at("Done-38"), "{list}");
        for id in [slow, held] {
            let endpoint = format!(r#"data-api="/api/v1/queue/{id}""#);
            assert_eq!(list.matches(&endpoint).count(), 2, "{list}");
        }
        assert_eq!(list.matches("<tr data-state").count(), 30);
        assert!(
            list.contains(">Done-12<") && !list.contains(">Done-11<"),
            "{list}"
        );

        // More than 30 active ones: the page grows to hold all of them and nothing else.
        for i in 0..35 {
            add(&format!("Busy-{i:02}"), "downloading", false, 3 + i);
        }
        let list = queue().await;
        assert!(list.contains("Queue · 37"), "{list}");
        assert_eq!(list.matches("<tr data-state").count(), 37);
        assert!(
            list.contains(">Slow<") && !list.contains(">Done-39<"),
            "{list}"
        );
    }

    /// The presets fill the form of a profile; what they fill in is what the server accepts,
    /// and only "Speichern" sends it.
    #[tokio::test(flavor = "multi_thread")]
    async fn quality_presets_are_buttons_that_fill_a_saveable_profile() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (status, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        for label in ["Cinema (4K, HDR)", "Standard (1080p)", "Economy"] {
            assert!(html.contains(label), "{label}");
        }
        assert!(html.contains("type=\"button\" data-preset="), "{html}");
        let presets = super::quality_presets(&super::DE);
        let mut saved = Vec::new();
        for (_, values) in presets {
            let mut body = json!({ "name": "Standard" });
            // app.js leaves empty number fields out of what it sends.
            for (field, value) in values.as_object().unwrap() {
                if value != "" {
                    body[field] = value.clone();
                }
            }
            for field in ["forbidden_sources", "allow_poor_dubs"] {
                if body.get(field).is_none() {
                    body[field] = if field == "forbidden_sources" {
                        json!([])
                    } else {
                        json!(false)
                    };
                }
            }
            let uri = "/api/v1/quality-profiles/1";
            let (status, answer) = send(&app, request("PUT", uri, Some(&owner), body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let p = &answer["quality_profile"];
            saved.push((
                p["min_height"].clone(),
                p["preferred_height"].clone(),
                p["max_height"].clone(),
                p["upgrade_until_height"].clone(),
                p["prefer_hevc"].clone(),
                p["max_size_mb"].clone(),
            ));
        }
        assert_eq!(
            saved,
            [
                (
                    json!(720),
                    json!(2160),
                    json!(2160),
                    json!(2160),
                    json!(false),
                    json!(40960)
                ),
                (
                    json!(720),
                    json!(1080),
                    json!(2160),
                    json!(1080),
                    json!(false),
                    Value::Null
                ),
                (
                    json!(720),
                    json!(1080),
                    json!(1080),
                    json!(1080),
                    json!(true),
                    json!(6144)
                ),
            ]
        );
        // The switch to replace films starts the job that does it.
        let jobs = || -> i64 {
            state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT COUNT(*) FROM job WHERE kind = 'quality_upgrade'",
                        [],
                        |r| r.get(0),
                    )
                })
                .unwrap()
                .unwrap()
        };
        assert_eq!(jobs(), 0);
        let mut body = json!({
            "name": "Standard", "min_height": 720, "preferred_height": 1080, "max_height": 2160,
            "upgrade_until_height": 1080, "forbidden_sources": [], "allow_poor_dubs": false,
            "prefer_hevc": false,
        });
        body["replace_existing"] = json!(true);
        let uri = "/api/v1/quality-profiles/1";
        let (status, answer) = send(&app, request("PUT", uri, Some(&owner), body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["quality_profile"]["replace_existing"], true);
        assert_eq!(jobs(), 1);
        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert!(html.contains("name=\"replace_existing\" checked"), "{html}");
    }

    /// With a second profile each film and series library picks one, and the rules follow it.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_library_picks_its_quality_profile() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let mut ids = Vec::new();
        for kind in ["movie", "series", "book"] {
            let folder = media.path().join(kind);
            std::fs::create_dir(&folder).unwrap();
            let body = json!({"name": kind, "kind": kind, "path": folder});
            let made = request("POST", "/api/v1/libraries", Some(&owner), body);
            ids.push(send(&app, made).await.1["id"].as_i64().unwrap());
        }
        let picker = "/quality-profile\"";
        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert!(!html.contains(picker), "one profile, nothing to pick");

        let cinema = json!({
            "name": "Kino", "min_height": 720, "preferred_height": 2160, "max_height": 2160,
            "upgrade_until_height": 2160, "forbidden_sources": [], "allow_poor_dubs": false,
            "prefer_hevc": false, "max_size_mb": 40960,
        });
        let add = request("POST", "/api/v1/quality-profiles", Some(&owner), cinema);
        let (status, answer) = send(&app, add).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        let cinema = &answer["quality_profile"]["id"];
        let pick = async |library: i64, profile: &Value| {
            let uri = format!("/api/v1/libraries/{library}/quality-profile");
            let body = json!({ "quality_profile_id": profile });
            send(&app, request("PUT", &uri, Some(&owner), body)).await.0
        };
        assert_eq!(pick(ids[0], cinema).await, StatusCode::NO_CONTENT);
        assert_eq!(pick(ids[0], &json!(99)).await, StatusCode::NOT_FOUND);
        assert_eq!(pick(ids[2], cinema).await, StatusCode::NOT_FOUND, "books");
        let limit = |kind| {
            let rules = state.with_store(|s| s.rules_for(kind, None)).unwrap();
            rules.unwrap().unwrap().1.profile.max_size_mb
        };
        assert_eq!((limit("movie"), limit("series")), (Some(40960), None));
        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert_eq!(html.matches(picker).count(), 2, "{html}");
        let chosen = format!("value=\"{cinema}\" selected>Kino");
        assert_eq!(html.matches(&chosen).count(), 1, "{html}");
    }

    /// The blocklist names the rule in words and keeps hundreds of old entries folded away, so
    /// the setup page stays short (UI review: a 45,000 px blocklist).
    #[tokio::test(flavor = "multi_thread")]
    async fn blocklist_reads_in_words_and_folds_old_entries() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                for i in 0..20 {
                    s.conn().execute(
                        "INSERT INTO blocklist (release_key, name, reason, created_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        rusqlite::params![
                            format!("k{i}"),
                            format!("Film.{i}.2020.German.DL.1080p.WEB.h264-X"),
                            "import rejected: no_video_file (files a1b2c3 (12 bytes), path /x)",
                            1_700_000_000 - i,
                        ],
                    )?;
                }
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap()
            .unwrap();
        let (status, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains("Import abgelehnt: keine Videodatei gefunden")
                || html.contains("Import rejected: no video file found"),
            "{html}"
        );
        assert!(html.contains("Ältere anzeigen") || html.contains("Show older"));
    }

    /// Phase 3: the "Direktquellen" section exists only in the advanced view, is managed through
    /// the page's API (create, pause, delete) and never shows the password.
    #[tokio::test(flavor = "multi_thread")]
    async fn direct_sources_section_is_advanced_and_keeps_the_password() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let call = |method: &'static str, uri: String, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, &uri, Some(&owner), body)).await }
        };
        let adv = |on: bool| {
            state
                .with_store(|s| {
                    s.conn()
                        .execute("UPDATE account SET advanced_ui = ?1", [i64::from(on)])
                })
                .unwrap()
                .unwrap()
        };

        // The test client sends no Accept-Language, so a page may come in either language.
        let german = |html: &str| html.contains("Direktquellen");
        let english = |html: &str| html.contains("Direct sources");

        // Basic view: no section at all (D76).
        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert!(
            !german(&html) && !english(&html),
            "the section must stay behind the advanced view"
        );

        adv(true);
        let (status, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(german(&html) || english(&html));
        assert!(
            html.contains("Noch keine Direktquelle")
                || html.contains("No direct source set up yet"),
            "the empty state is named"
        );

        let body = json!({
            "label": "Meine Quelle", "domain": "http://127.0.0.1:1",
            "username": "leser@test.local", "password": "geheim-123", "enabled": true
        });
        let (status, created) = call("POST", "/api/v1/eapi-sources".into(), body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let source = &created["source"];
        let id = source["id"].as_i64().unwrap();
        assert_eq!(source["has_password"], true);
        assert!(!created.to_string().contains("geheim"), "{created}");

        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert!(
            html.contains("Meine Quelle") && html.contains("http://127.0.0.1:1"),
            "the row names label and address"
        );
        assert!(html.contains("Kontingent") || html.contains("Quota"));
        assert!(!html.contains("geheim-123"));

        // The check button: port 1 on loopback refuses, the answer stays a JSON report.
        let (status, check) = call(
            "POST",
            format!("/api/v1/eapi-sources/{id}/test"),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{check}");
        assert_eq!(check["ok"], false, "{check}");

        // Pausing through the page's PATCH keeps the stored password.
        let (status, paused) = call(
            "PATCH",
            format!("/api/v1/eapi-sources/{id}"),
            json!({"label": "Meine Quelle", "domain": "http://127.0.0.1:1",
                   "username": "leser@test.local", "enabled": false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{paused}");
        assert_eq!(paused["source"]["enabled"], false, "{paused}");
        assert_eq!(paused["source"]["has_password"], true);
        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert!(
            html.contains("Aktiv: –") || html.contains("Active: –"),
            "a paused source shows as inactive"
        );

        let (status, taken) = call("POST", "/api/v1/eapi-sources".into(), body).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(taken["error"]["code"], "label_taken", "{taken}");

        let (status, _) = call("DELETE", format!("/api/v1/eapi-sources/{id}"), Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(
            state
                .with_store(|s| s.eapi_password(id))
                .unwrap()
                .unwrap()
                .is_none()
        );

        adv(false);
        let (_, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert!(!german(&html) && !english(&html));
    }
}
