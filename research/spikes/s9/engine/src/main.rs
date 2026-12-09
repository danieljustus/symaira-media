//! Spike S9 (throwaway): librqbit embedded. Limits for ratio and seed time are a policy loop on
//! the torrent's own counters (librqbit has rate limits, not ratio limits); binding uses
//! `SessionOptions::bind_device_name` (IP_BOUND_IF on macOS, SO_BINDTODEVICE on Linux).
//!
//!     s9-engine swarm TORRENT OUT_DIR SEED_SECS [DEVICE] [TIMEOUT_SECS]
//!     s9-engine limits TORRENT SOURCE_DIR WORK_DIR RATIO SEED_SECS UPLOAD_BPS
//!     s9-engine bind DEVICE
//!
//! Prints one JSON report on stdout.

use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use librqbit::{
    AddTorrent, AddTorrentOptions, ListenerMode, ListenerOptions, ManagedTorrent, Session, SessionOptions,
    dht::Id20,
};
use serde_json::{Value, json};

type ManagedTorrentHandle = Arc<ManagedTorrent>;

fn rss_kb() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
}

fn local_opts(port: u16, upload_bps: Option<u32>, device: Option<String>) -> SessionOptions {
    let mut o = SessionOptions {
        dht: None,
        disable_trackers: true,
        disable_local_service_discovery: true,
        bind_device_name: device,
        listen: Some(ListenerOptions {
            mode: ListenerMode::TcpOnly,
            listen_addr: SocketAddr::from(([127, 0, 0, 1], port)),
            enable_upnp_port_forwarding: false,
            ..Default::default()
        }),
        ipv4_only: true,
        ..Default::default()
    };
    o.ratelimits.upload_bps = upload_bps.and_then(NonZeroU32::new);
    o
}

async fn add(session: &Arc<Session>, torrent: &[u8], out: &str, peers: Vec<SocketAddr>) -> anyhow::Result<ManagedTorrentHandle> {
    let resp = session
        .add_torrent(
            AddTorrent::TorrentFileBytes(torrent.to_vec().into()),
            Some(AddTorrentOptions {
                overwrite: true,
                output_folder: Some(out.to_owned()),
                initial_peers: Some(peers),
                ..Default::default()
            }),
        )
        .await?;
    resp.into_handle().ok_or_else(|| anyhow::anyhow!("not added"))
}

/// The policy the product would run: stop seeding at a ratio or after a seed time, whichever
/// comes first. Returns why and when it stopped.
async fn seed_with_limits(session: &Arc<Session>, h: &ManagedTorrentHandle, ratio: f64, seed_secs: u64, max_secs: u64) -> Value {
    let started = Instant::now();
    loop {
        let s = h.stats();
        let r = s.uploaded_bytes as f64 / s.total_bytes.max(1) as f64;
        let t = started.elapsed().as_secs_f64();
        let reason = if r >= ratio { Some("ratio") } else if t >= seed_secs as f64 { Some("seed_time") } else { None };
        if let Some(reason) = reason {
            session.pause(h).await.ok();
            tokio::time::sleep(Duration::from_millis(500)).await;
            let after = h.stats();
            return json!({"stopped_by": reason, "ratio_at_stop": r, "seed_secs_at_stop": t,
                "uploaded_at_stop": s.uploaded_bytes, "uploaded_after_pause": after.uploaded_bytes,
                "state_after": format!("{}", after.state)});
        }
        if t > max_secs as f64 {
            return json!({"stopped_by": "spike_timeout", "ratio": r, "seed_secs": t});
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_finished(h: &ManagedTorrentHandle, timeout: u64, peak: &mut u64) -> (bool, f64) {
    let t0 = Instant::now();
    loop {
        *peak = (*peak).max(rss_kb());
        if h.stats().finished {
            return (true, t0.elapsed().as_secs_f64());
        }
        if t0.elapsed().as_secs() > timeout {
            return (false, t0.elapsed().as_secs_f64());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn swarm(a: &[String]) -> anyhow::Result<Value> {
    let torrent = std::fs::read(&a[2])?;
    let out = PathBuf::from(&a[3]);
    let seed_secs: u64 = a[4].parse()?;
    let device = a.get(5).filter(|d| !d.is_empty() && *d != "-").cloned();
    let timeout: u64 = a.get(6).and_then(|v| v.parse().ok()).unwrap_or(1800);
    std::fs::create_dir_all(&out)?;
    let idle_rss = rss_kb();
    let opts = SessionOptions {
        dht: Some(librqbit::DhtSessionConfig { persistence: None, ..Default::default() }),
        bind_device_name: device.clone(),
        ipv4_only: true,
        disable_local_service_discovery: true,
        listen: Some(ListenerOptions { enable_upnp_port_forwarding: false, ..Default::default() }),
        ..Default::default()
    };
    let session = Session::new_with_opts(out.clone(), opts).await?;
    let session_rss = rss_kb();
    let h = add(&session, &torrent, out.to_str().unwrap(), vec![]).await?;
    let mut peak = 0;
    let (done, secs) = wait_finished(&h, timeout, &mut peak).await;
    let s = h.stats();
    let mut report = json!({"mode": "swarm", "device": device, "finished": done, "seconds": secs,
        "bytes": s.progress_bytes, "total": s.total_bytes, "mb_per_s": s.progress_bytes as f64 / 1e6 / secs.max(0.001),
        "rss_kb": {"idle": idle_rss, "session": session_rss, "peak_download": peak},
        "peers": s.live.as_ref().map(|l| json!(format!("{:?}", l.snapshot.peer_stats)))});
    if done {
        report["seed"] = seed_with_limits(&session, &h, 2.0, seed_secs, seed_secs + 30).await;
        report["rss_kb"]["after_seed"] = json!(rss_kb());
    }
    Ok(report)
}

async fn limits(a: &[String]) -> anyhow::Result<Value> {
    let torrent = std::fs::read(&a[2])?;
    let (src, work) = (a[3].clone(), PathBuf::from(&a[4]));
    let (ratio, seed_secs, upload_bps): (f64, u64, u32) = (a[5].parse()?, a[6].parse()?, a[7].parse()?);
    let _ = std::fs::remove_dir_all(&work);
    let (e_dir, l_dir) = (work.join("engine"), work.join("leecher"));
    std::fs::create_dir_all(&e_dir)?;
    std::fs::create_dir_all(&l_dir)?;
    let (sp, ep, lp) = (17011u16, 17012u16, 17013u16);
    let addr = |p: u16| SocketAddr::from(([127, 0, 0, 1], p));
    // S: original seeder. E: the engine under test (downloads, then seeds with limits). L: a leecher.
    let s = Session::new_with_opts(PathBuf::from(&src), local_opts(sp, None, None)).await?;
    let e = Session::new_with_opts(e_dir.clone(), local_opts(ep, Some(upload_bps), None)).await?;
    let l = Session::new_with_opts(l_dir.clone(), local_opts(lp, None, None)).await?;
    let hs = add(&s, &torrent, &src, vec![]).await?;
    let mut peak = 0;
    let _ = wait_finished(&hs, 60, &mut peak).await;
    let he = add(&e, &torrent, e_dir.to_str().unwrap(), vec![addr(sp)]).await?;
    let (e_done, e_secs) = wait_finished(&he, 300, &mut peak).await;
    // The original seeder leaves, so every byte the leecher gets comes from the engine.
    s.pause(&hs).await?;
    let hl = add(&l, &torrent, l_dir.to_str().unwrap(), vec![addr(ep)]).await?;
    let policy = seed_with_limits(&e, &he, ratio, seed_secs, 600).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let ls = hl.stats();
    Ok(json!({"mode": "limits", "ratio_limit": ratio, "seed_secs_limit": seed_secs, "upload_bps": upload_bps,
        "engine_download": {"finished": e_done, "seconds": e_secs},
        "policy": policy, "leecher": {"progress_bytes": ls.progress_bytes, "total": ls.total_bytes, "finished": ls.finished},
        "rss_kb_peak": peak.max(rss_kb())}))
}

async fn bind(a: &[String]) -> anyhow::Result<Value> {
    let device = a[2].clone();
    let res = Session::new_with_opts(PathBuf::from("/tmp"), local_opts(17021, None, Some(device.clone()))).await;
    Ok(json!({"mode": "bind", "device": device, "session": match res { Ok(_) => "created".to_owned(), Err(e) => format!("error: {e:#}") }}))
}

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let _ = Id20::default();
    let r = match a[1].as_str() {
        "swarm" => swarm(&a).await,
        "limits" => limits(&a).await,
        "bind" => bind(&a).await,
        m => Err(anyhow::anyhow!("unknown mode {m}")),
    };
    match r {
        Ok(v) => println!("{v}"),
        Err(e) => println!("{}", json!({"error": format!("{e:#}")})),
    }
    std::process::exit(0);
}
