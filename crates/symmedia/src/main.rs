use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::json;
use symmedia::api::SCHEMA_VERSION;
use symmedia::backup;
use symmedia::playback::{self, Transcoding};
use symmedia::secrets::KeySource;
use symmedia::server::{self, AppState};
use symmedia::store::Store;
use symmedia::tools;

#[derive(Parser)]
#[command(name = "symmedia", version, about = "Symaira Media server and CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the version handshake.
    Version {
        #[arg(long)]
        json: bool,
    },
    /// Run the media server.
    Serve {
        /// Directory for the database and server state.
        #[arg(long, env = "SYMMEDIA_DATA_DIR")]
        data_dir: PathBuf,
        /// Listen address.
        #[arg(long, env = "SYMMEDIA_BIND", default_value = "127.0.0.1:8484")]
        bind: SocketAddr,
        /// ffprobe binary used for the file inventory.
        #[arg(long, env = "SYMMEDIA_FFPROBE", default_value = "ffprobe")]
        ffprobe: PathBuf,
        /// ffmpeg binary used for HLS segments (LGPL build, D40).
        #[arg(long, env = "SYMMEDIA_FFMPEG", default_value = "ffmpeg")]
        ffmpeg: PathBuf,
        /// Concurrent video transcodes; default from the host class measured in spike S2.
        #[arg(long, env = "SYMMEDIA_MAX_VIDEO_TRANSCODES")]
        max_video_transcodes: Option<usize>,
        /// Key file of the secret store (hex, mode 600, created if missing); default
        /// `<data-dir>/secret.key`. Keep it out of backups (ADR 0009).
        #[arg(long, env = "SYMMEDIA_SECRET_KEY_FILE")]
        secret_key_file: Option<PathBuf>,
        /// Do not announce the server via Bonjour (`_symmedia._tcp`) in the local network.
        #[arg(long, env = "SYMMEDIA_NO_MDNS")]
        no_mdns: bool,
        /// `off` switches the Bonjour announcement off, like --no-mdns.
        #[arg(long, env = "SYMMEDIA_ANNOUNCE")]
        announce: Option<String>,
        /// Address to announce instead of the interfaces' own, for a server with several
        /// networks; it must belong to the subnet of an interface the server sees.
        #[arg(long, env = "SYMMEDIA_ANNOUNCE_IP")]
        announce_ip: Option<String>,
        /// Shut down when the process that started the server ends, also after a crash or a
        /// force quit (the macOS server app sets this, ADR 0008).
        #[arg(long)]
        exit_with_parent: bool,
        /// Media folder the setup creates with subfolders for movies, series, books and
        /// audiobooks (D76); default `~/Symaira Media`, in the Docker image `/media`.
        #[arg(long, env = "SYMMEDIA_MEDIA_ROOT")]
        media_root: Option<PathBuf>,
    },
    /// Write a backup archive (database snapshot, secrets stay encrypted, key not included).
    /// Works while the server runs. Prints the archive info as JSON.
    Backup {
        #[arg(long, env = "SYMMEDIA_DATA_DIR")]
        data_dir: PathBuf,
        /// Archive path; default `<data-dir>/backups/backup-<unix time>.db`.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, env = "SYMMEDIA_SECRET_KEY_FILE")]
        secret_key_file: Option<PathBuf>,
    },
    /// Restore a backup archive into the data directory. The server must be stopped; the
    /// previous database is kept under `<data-dir>/backups/`. Prints a report as JSON.
    Restore {
        #[arg(long, env = "SYMMEDIA_DATA_DIR")]
        data_dir: PathBuf,
        /// Key file matching the archive (the key is never inside the archive).
        #[arg(long, env = "SYMMEDIA_SECRET_KEY_FILE")]
        secret_key_file: Option<PathBuf>,
        archive: PathBuf,
    },
    /// Search titles (agent tool library_search). Needs SYMMEDIA_AGENT_KEY; prints JSON.
    Search {
        query: Option<String>,
        #[arg(long, value_parser = ["movie", "series", "book"])]
        kind: Option<String>,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// One title with episodes and files (agent tool title_get).
    Title {
        id: i64,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Files waiting for a confirmed match (agent tool files_unmatched).
    Unmatched {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Propose a match for a file; a person approves it in the web (agent tool propose_match).
    ProposeMatch {
        #[arg(long)]
        file: i64,
        #[arg(long, conflicts_with = "tvmaze")]
        wikidata: Option<String>,
        #[arg(long)]
        tvmaze: Option<i64>,
        #[arg(long)]
        reason: String,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// State of a proposal (agent tool proposal_status).
    Proposal {
        id: i64,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Download queue with states and reasons (agent tool queue_status).
    Queue {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Why releases of a wish were chosen or rejected (agent tool decision_explain).
    Decisions {
        wanted: i64,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Languages, profiles, codecs, cleanup rules, switches (agent tool rules_get).
    Rules {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Indexers with limits, counts and pauses (agent tool indexers_status).
    Indexers {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Everything that failed or waits for a person (agent tool errors_list).
    Errors {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Open journal entries (agent tool journal_open).
    Journal {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// What a cleanup rule would trash now (agent tool retention_preview).
    CleanupPreview {
        rule: i64,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Propose a wish; a person approves it under Anfragen (agent tool propose_wanted).
    ProposeWanted {
        #[arg(long, conflicts_with = "series", required_unless_present = "series")]
        movie: Option<String>,
        #[arg(long)]
        series: Option<i64>,
        #[arg(long)]
        reason: String,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Propose running a cleanup rule (agent tool propose_cleanup).
    ProposeCleanup {
        #[arg(long)]
        rule: i64,
        #[arg(long)]
        reason: String,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// Propose repeating a wish's search or a dead job (agent tool propose_retry).
    ProposeRetry {
        #[arg(long, conflicts_with = "job", required_unless_present = "job")]
        wanted: Option<i64>,
        #[arg(long)]
        job: Option<i64>,
        #[arg(long)]
        reason: String,
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
    /// MCP server on stdin/stdout with the same tools.
    Mcp {
        #[arg(long, env = "SYMMEDIA_URL")]
        url: Option<String>,
    },
}

fn main() -> ExitCode {
    symaira_core_log::init_default("symmedia");
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Version { json } => version(json),
        Command::Serve {
            data_dir,
            bind,
            ffprobe,
            ffmpeg,
            max_video_transcodes,
            secret_key_file,
            no_mdns,
            announce,
            announce_ip,
            exit_with_parent,
            media_root,
        } => serve(
            data_dir,
            bind,
            ffprobe,
            ffmpeg,
            max_video_transcodes,
            secret_key_file,
            symmedia::discovery::AnnounceSettings::new(
                no_mdns,
                announce.as_deref(),
                announce_ip.as_deref(),
            ),
            exit_with_parent,
            media_root,
        ),
        Command::Backup {
            data_dir,
            out,
            secret_key_file,
        } => backup(data_dir, out, secret_key_file),
        Command::Restore {
            data_dir,
            secret_key_file,
            archive,
        } => restore(data_dir, archive, secret_key_file),
        Command::Search { query, kind, url } => tool(
            url,
            "library_search",
            json!({ "query": query, "kind": kind }),
        ),
        Command::Title { id, url } => tool(url, "title_get", json!({ "id": id })),
        Command::Unmatched { url } => tool(url, "files_unmatched", json!({})),
        Command::ProposeMatch {
            file,
            wikidata,
            tvmaze,
            reason,
            url,
        } => tool(
            url,
            "propose_match",
            json!({ "file_id": file, "wikidata_id": wikidata, "tvmaze_id": tvmaze, "reason": reason }),
        ),
        Command::Proposal { id, url } => tool(url, "proposal_status", json!({ "id": id })),
        Command::Queue { url } => tool(url, "queue_status", json!({})),
        Command::Decisions { wanted, url } => {
            tool(url, "decision_explain", json!({ "wanted_id": wanted }))
        }
        Command::Rules { url } => tool(url, "rules_get", json!({})),
        Command::Indexers { url } => tool(url, "indexers_status", json!({})),
        Command::Errors { url } => tool(url, "errors_list", json!({})),
        Command::Journal { url } => tool(url, "journal_open", json!({})),
        Command::CleanupPreview { rule, url } => {
            tool(url, "retention_preview", json!({ "rule_id": rule }))
        }
        Command::ProposeWanted {
            movie,
            series,
            reason,
            url,
        } => tool(
            url,
            "propose_wanted",
            json!({ "kind": if movie.is_some() { "movie" } else { "series" },
                    "wikidata_id": movie, "tvmaze_id": series, "reason": reason }),
        ),
        Command::ProposeCleanup { rule, reason, url } => tool(
            url,
            "propose_cleanup",
            json!({ "rule_id": rule, "reason": reason }),
        ),
        Command::ProposeRetry {
            wanted,
            job,
            reason,
            url,
        } => tool(
            url,
            "propose_retry",
            json!({ "wanted_id": wanted, "job_id": job, "reason": reason }),
        ),
        Command::Mcp { url } => tools::Client::from_env(url).and_then(|client| {
            tools::mcp_server(client)
                .serve_stdio()
                .map_err(|e| e.to_string())
        }),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("symmedia: {message}");
            ExitCode::FAILURE
        }
    }
}

fn version(json: bool) -> Result<(), String> {
    let info = symaira_core_version::new("symmedia", env!("CARGO_PKG_VERSION"), SCHEMA_VERSION);
    if json {
        info.write(std::io::stdout()).map_err(|e| e.to_string())
    } else {
        println!("symmedia {}", info.version);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn serve(
    data_dir: PathBuf,
    bind: SocketAddr,
    ffprobe: PathBuf,
    ffmpeg: PathBuf,
    max_video_transcodes: Option<usize>,
    secret_key_file: Option<PathBuf>,
    announcing: symmedia::discovery::AnnounceSettings,
    exit_with_parent: bool,
    media_root: Option<PathBuf>,
) -> Result<(), String> {
    let media_root = media_root
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Symaira Media")))
        .unwrap_or_else(|| data_dir.join("media"));
    let _lock = backup::lock_data_dir(&data_dir).map_err(|e| e.to_string())?;
    let key = key_source(&data_dir, secret_key_file);
    let store = Store::open_with_key(&data_dir, &key).map_err(|e| format!("open store: {e}"))?;
    if !store
        .secrets_readable()
        .map_err(|e| format!("open store: {e}"))?
    {
        return Err("the secret key does not open the stored secrets; restore the matching key file (see docs on backups)".into());
    }
    // Jobs leased by a previous run (crash or restart) run again; the data-dir lock rules out a
    // second live server.
    let released = store
        .release_leases()
        .map_err(|e| format!("open store: {e}"))?;
    if released > 0 {
        let _ = symaira_core_log::default_logger()
            .info(format!("resuming {released} interrupted job(s)"));
    }
    if let Some(outdated) = playback::outdated_ffmpeg(&ffmpeg) {
        let _ = symaira_core_log::default_logger().warn(outdated);
    }
    let encoder = playback::detect_encoder(&ffmpeg);
    let tonemap = playback::detect_tonemap(&ffmpeg);
    if !tonemap {
        let _ = symaira_core_log::default_logger().warn(
            "ffmpeg has no zscale/tonemap: HDR files converted for SDR screens will look pale",
        );
    }
    let transcoding = Transcoding {
        tonemap,
        max_video: max_video_transcodes
            .unwrap_or_else(|| playback::default_video_transcodes(encoder.as_deref())),
        encoder,
        ffmpeg,
        ..Transcoding::default()
    };
    let _ = symaira_core_log::default_logger().info(format!(
        "video encoder: {}, max video transcodes: {}",
        transcoding.encoder.as_deref().unwrap_or("none"),
        transcoding.max_video
    ));
    let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let result = runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(bind)
            .await
            .map_err(|e| format!("bind {bind}: {e}"))?;
        let _ = symaira_core_log::default_logger().info(format!("listening on http://{bind}"));
        // Kept until the server stops; dropping it sends the Bonjour goodbye.
        let _announcement = announce(&store, bind, &announcing);
        server::serve(
            listener,
            AppState::new(store)
                .with_ffprobe(ffprobe)
                .with_transcoding(transcoding)
                .with_media_root(media_root)
                .with_data_dir(data_dir),
            shutdown_signal(exit_with_parent),
        )
        .await
        .map_err(|e| e.to_string())
    });
    // A scan or an extraction on a blocking thread must not hold the process after a stop.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    result
}

/// Bonjour announcement for the apps (R44). A failure only costs discovery, never the server.
fn announce(
    store: &Store,
    bind: SocketAddr,
    settings: &symmedia::discovery::AnnounceSettings,
) -> Option<symmedia::discovery::Announcement> {
    let log = symaira_core_log::default_logger();
    if settings.off {
        let _ = log.info("bonjour: off (--no-mdns or SYMMEDIA_ANNOUNCE=off)");
        return None;
    }
    if let Some(rejected) = &settings.rejected_ip {
        let _ = log.warn(format!(
            "bonjour: SYMMEDIA_ANNOUNCE_IP {rejected:?} is not an address apps can reach; announcing the interface addresses"
        ));
    }
    let identity = store
        .server_name()
        .and_then(|name| Ok((name, store.server_id()?)));
    let result = identity.map_err(|e| e.to_string()).and_then(|(name, id)| {
        symmedia::discovery::Announcement::start(&name, &id, bind, settings.ip)
    });
    match result {
        Ok(Some(announcement)) => {
            let _ = log.info(format!(
                "bonjour: announcing {} on port {}",
                symmedia::discovery::SERVICE_TYPE,
                bind.port()
            ));
            if symmedia::discovery::Surroundings::read().hidden_from_lan() {
                let _ = log.warn(
                    "bonjour: running in a container network, apps in the LAN will not find this server; use host networking or enter the address",
                );
            }
            Some(announcement)
        }
        Ok(None) => {
            let _ = log.info("bonjour: off, the server listens on loopback only");
            None
        }
        Err(e) => {
            let _ = log.warn(format!("bonjour: not announced: {e}"));
            None
        }
    }
}

/// `--secret-key-file`, else `SYMMEDIA_SECRET_KEY` (hex), else `<data-dir>/secret.key`.
fn key_source(data_dir: &std::path::Path, secret_key_file: Option<PathBuf>) -> KeySource {
    match (secret_key_file, std::env::var("SYMMEDIA_SECRET_KEY")) {
        (Some(path), _) => KeySource::File(path),
        (None, Ok(hex)) => KeySource::Hex(hex),
        (None, Err(_)) => KeySource::default_for(data_dir),
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn backup(
    data_dir: PathBuf,
    out: Option<PathBuf>,
    secret_key_file: Option<PathBuf>,
) -> Result<(), String> {
    if !data_dir.join(symmedia::store::DATABASE_FILE).exists() {
        return Err(format!("no database in {}", data_dir.display()));
    }
    let store = Store::open_with_key(&data_dir, &key_source(&data_dir, secret_key_file))
        .map_err(|e| format!("open store: {e}"))?;
    let out = out.unwrap_or_else(|| {
        data_dir
            .join(backup::BACKUP_DIR)
            .join(format!("backup-{}.db", symmedia::auth::now()))
    });
    let info = store.backup_to(&out).map_err(|e| e.to_string())?;
    print_json(&serde_json::json!({ "archive": out, "backup": info }))
}

fn restore(
    data_dir: PathBuf,
    archive: PathBuf,
    secret_key_file: Option<PathBuf>,
) -> Result<(), String> {
    let key = key_source(&data_dir, secret_key_file);
    let report = backup::restore(&archive, &data_dir, &key).map_err(|e| e.to_string())?;
    print_json(&report)
}

/// Runs one agent tool and prints the server's JSON; `null` arguments are dropped.
fn tool(url: Option<String>, name: &str, mut args: serde_json::Value) -> Result<(), String> {
    if let Some(map) = args.as_object_mut() {
        map.retain(|_, v| !v.is_null());
    }
    let client = tools::Client::from_env(url)?;
    let value = client.call(name, &args).map_err(|f| f.to_string())?;
    print_json(&value)
}

async fn shutdown_signal(exit_with_parent: bool) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    // The parent's end shows as a new parent id (launchd or init adopts the orphan).
    #[cfg(unix)]
    let orphaned = async {
        if !exit_with_parent {
            return std::future::pending::<()>().await;
        }
        let parent = std::os::unix::process::parent_id();
        while std::os::unix::process::parent_id() == parent {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let _ =
            symaira_core_log::default_logger().info("the starting process ended, shutting down");
    };
    #[cfg(not(unix))]
    let orphaned = std::future::pending::<()>();
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
        () = orphaned => {},
    }
}
