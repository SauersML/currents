//! Each host runs a direct peer and exposes a loopback API to its agents.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use currents_core::keys::fmt_key;
use currents_node::{api, config, invite, live, net, node, port, private_fs, restart, store};

const IDENTITIES_POLL: std::time::Duration = std::time::Duration::from_secs(2);

const USAGE: &str = "usage:\n  currents-node run CONFIG.json\n  currents-node keygen SEED_FILE\n  currents-node pubkey SEED_FILE\n  \
     currents-node network-id\n  currents-node agent-token IDENTITY_FILE NODE_KEY [TTL_SECS]\n  currents-node revoke CONFIG.json NAME\n  currents-node invite-info INVITE\n  \
     currents-node query CONFIG.json SQL\n  currents-node backup CONFIG.json DEST\n  currents-node check-derived CONFIG.json   (on a copy of the store)\n  currents-node kel < REQUEST.json   (key event logs: see kel::command)\n  \
     currents-node --version";

fn main() -> Result<()> {
    // The C library of Linux gives nearly every thread a pool of its own and keeps what is freed there (`net`, malloc_trim).
    // SAFETY: sets a number, before there is another thread.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 8); }
    #[cfg(windows)]
    if let Some(code) = currents_node::client::run() { std::process::exit(code); }
    start()
}

#[tokio::main]
async fn start() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = match args.first().map(|s| s.as_str()) {
        Some("run") if args.len() == 2 => {
            let config = Path::new(&args[1]);
            let done = run(config).await;
            if let (Err(e), Ok(cfg)) = (&done, config::Config::load(config)) {
                if store::no_room_to_start(e, &cfg.data_dir) { restart::once_there_is_room(e, &cfg.data_dir).await; }
            }
            if let (Err(e), true) = (&done, restart::count() > 0 && config.exists()) { restart::after_failed_start(e).await; }
            return done;
        }
        Some("keygen") if args.len() == 2 => {
            let s = currents_core::keys::Seed::generate();
            config::write_seed(Path::new(&args[1]), &s)?;
            fmt_key(&s.public())
        }
        Some("pubkey") if args.len() == 2 => fmt_key(&config::read_seed(Path::new(&args[1]))?.public()),
        Some("network-id") if args.len() == 1 => currents_core::b64u(&currents_core::random_bytes::<32>()),
        Some("agent-token") if (3..=5).contains(&args.len()) => {
            // A currents.py identity file ({name, sub, seed}); refused if other users could read it.
            let path = Path::new(&args[1]);
            let v: serde_json::Value = serde_json::from_str(&config::read_private(path)?).context("identity file is not JSON")?;
            let (Some(name), Some(sub), Some(seed)) = (v["name"].as_str(), v["sub"].as_str(), v["seed"].as_str()) else {
                bail!("identity file needs name, sub and seed");
            };
            let seed = currents_core::keys::Seed::from_hex(seed)?;
            let node = currents_core::keys::parse_key(&args[2]).context("NODE_KEY (GET /api/node gives it)")?;
            let ttl: i64 = match args.get(3) {
                Some(t) => t.parse().context("TTL_SECS")?,
                None => currents_core::agent_token::DEFAULT_LIFETIME_S,
            };
            if !(1..=currents_core::agent_token::MAX_LIFETIME_S).contains(&ttl) {
                bail!("TTL_SECS must be 1 to {}", currents_core::agent_token::MAX_LIFETIME_S);
            }
            currents_core::agent_token::mint(&seed, args.get(4).map(String::as_str), name, sub, &node, currents_core::now_millis(), ttl)
        }
        Some("kel") if args.len() == 1 => {
            // Seeds come on stdin (never in arguments, which other local users can read).
            let mut input = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
            currents_node::kel::command(&input)?.to_string()
        }
        Some("invite-info") if args.len() == 2 => invite::info(&args[1]).map_err(anyhow::Error::msg)?.to_string(),
        Some("revoke") if args.len() == 3 => return revoke(Path::new(&args[1]), &args[2]),
        Some("query") if args.len() == 3 => {
            // Read-only SQL over this node's store, which is encrypted at rest: one JSON array per row.
            let cfg = config::Config::load(Path::new(&args[1]))?;
            store::query(&cfg.data_dir.join("mail.sqlite"), &args[2])?.iter()
                .map(|r| serde_json::Value::from(r.clone()).to_string()).collect::<Vec<_>>().join("\n")
        }
        Some("backup") if args.len() == 3 => {
            // Consistent, still-encrypted copy of this node's store; works beside a running node.
            let cfg = config::Config::load(Path::new(&args[1]))?;
            return store::backup(&cfg.data_dir.join("mail.sqlite"), Path::new(&args[2]));
        }
        Some("check-derived") if args.len() == 2 => {
            // The store's derived tables (lists of currents, day hashes) against the scans they replace. It locks the
            // store: run it on a copy (or with the node stopped).
            let cfg = config::Config::load(Path::new(&args[1]))?;
            store::Store::open(&cfg.data_dir.join("mail.sqlite"))?.check_derived()?
        }
        Some("--version" | "-V" | "version") => format!("currents-node {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h" | "help") => format!("currents-node {}: Currents node (see README.md)\n{USAGE}", env!("CARGO_PKG_VERSION")),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2)
        }
    };
    println!("{out}");
    Ok(())
}

/// Asks the running node (whose key file this host owner can read) to revoke its certificates for `name`.
fn revoke(path: &Path, name: &str) -> Result<()> {
    use std::io::{Read, Write};
    let cfg = config::Config::load(path)?;
    let seed = config::read_seed(&cfg.node_key_file)?;
    let ts = currents_core::now_ts();
    let st = currents_core::statement(node::REVOKE_REQUEST, Some(&cfg.members()?.network), &[name, &fmt_key(&seed.public()), &ts]);
    let body = serde_json::json!({ "name": name, "ts": ts, "sig": currents_core::b64u(&seed.sign(&st)) }).to_string();
    let addr = cfg.api_listen.replace("localhost:", "127.0.0.1:");
    let at = loopback(&cfg.api_listen, "api_listen")?;
    // A limit, as macOS says nothing while a node that starts holds its port.
    let mut conn = std::net::TcpStream::connect_timeout(&at, std::time::Duration::from_secs(15)).with_context(|| format!("connecting to the node at {addr} (is it running?)"))?;
    write!(conn, "POST /api/revocations HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
                  Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
    let mut resp = String::new();
    conn.read_to_string(&mut resp)?;
    let (head, json) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    anyhow::ensure!(head.starts_with("HTTP/1.1 200"), "node refused: {}", json.trim());
    let v: serde_json::Value = serde_json::from_str(json.trim()).context("node answer is not JSON")?;
    let revoked = v["revoked"].as_array().cloned().unwrap_or_default();
    let goes_on = v["current"].as_str();
    if revoked.is_empty() && goes_on.is_none() {
        println!("this node has no live certificate for {name}");
    }
    for r in revoked {
        println!("revoked {} {}", r["name"].as_str().unwrap_or(""), r["key"].as_str().unwrap_or(""));
    }
    if let Some(key) = goes_on {
        println!("{name} goes on with {key}; to revoke that key too, run this again");
    }
    Ok(())
}

/// Routine on any network, so not warnings here (README): gossip dials to peers that are offline or that this node's
/// trust file does not list (iroh-gossip learns peers from its neighbours; the member gate refuses the others:
/// "Connection was rejected locally"), refused or failed handshakes from keys that are not members, relay throttling at
/// start, and NAT probing ("IPv4 address detected by QAD varies by destination": a NAT that maps each destination to
/// its own port, as in most containers; the relay carries the traffic). RUST_LOG adds to these instead of replacing
/// them, so `RUST_LOG=info` stays quiet; name a target to see it again (`RUST_LOG=iroh_gossip::net=debug`).
/// `noq::endpoint` says why the endpoint has ended for good.
const QUIET: &str = "currents_node=info,noq::endpoint=error,iroh=warn,iroh_gossip=warn,iroh_gossip::net=error,iroh::protocol=error,\
                     iroh::socket::transports::relay::actor=error,iroh::socket::remote_map=error,iroh::net_report=error";

fn log_filter(rust_log: Option<&str>) -> tracing_subscriber::EnvFilter {
    // A RUST_LOG written under the old name still names this program's targets.
    let rust_log = rust_log.map(|s| s.replace("islandmail_node", "currents_node").replace("islandmail_core", "currents_core"));
    let extra = rust_log.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let directives = extra.map_or_else(|| QUIET.to_string(), |e| format!("{QUIET},{e}"));
    tracing_subscriber::EnvFilter::try_new(&directives).unwrap_or_else(|e| {
        eprintln!("RUST_LOG {extra:?} ignored: {e}");
        tracing_subscriber::EnvFilter::new(QUIET)
    })
}

async fn run(path: &Path) -> Result<()> {
    // A file that may grow no longer (`ulimit -f`) is an error like a full disk, and doesn't end the node.
    #[cfg(unix)]
    // SAFETY: no handler of ours runs; the signal is only ignored.
    unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN); }
    use tracing_subscriber::{filter::dynamic_filter_fn, layer::SubscriberExt, util::SubscriberInitExt, Layer};
    // iroh logs an error when a network closes that is being closed on purpose. At any other time it is a real one.
    let real = dynamic_filter_fn(|m, _| m.target() != "iroh::socket::transports::relay" || !net::closing());
    tracing_subscriber::registry().with(log_filter(std::env::var("RUST_LOG").ok().as_deref()))
        .with(tracing_subscriber::fmt::layer().with_filter(real)).init();
    // A panic ends only the task it happens in. The log must say so, also where nobody keeps what goes to stderr.
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        tracing::error!("internal error, please report it: {p}");
        usual(p);
    }));
    let open_files = raise_open_files();
    let cfg = config::Config::load(path)?;
    let listen = loopback(&cfg.api_listen, "api_listen")?;
    let mut addresses = vec![listen];
    for a in &cfg.api_also { addresses.push(loopback(a, "api_also")?); }
    let ui_listen = cfg.ui_listen.as_deref().map(|a| loopback(a, "ui_listen")).transpose()?;
    let mut tries = if restart::count() > 0 { 100 } else { 0 };
    let wait = std::time::Duration::from_secs(if tries > 0 { 0 } else { 10 });
    // Ours from here on, but open only once the node can answer: until then no client gets a connection.
    let reserved = loop {
        match port::reserve_within(listen, wait).await {
            // The program before this one is just ending.
            Err(_) if tries > 0 => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bail!("binding {listen}: {}", port::taken(listen)),
            l => break l.with_context(|| format!("binding {listen}"))?,
        }
        tries -= 1;
    };
    private_fs::create_dir(&cfg.data_dir)?;
    anyhow::ensure!(cfg.data_dir.symlink_metadata()?.is_dir(), "data_dir must be a directory");
    private_fs::restrict_dir(&cfg.data_dir)?;
    let seed = config::read_or_create_seed(&cfg.node_key_file)?;
    let members = cfg.members()?;
    if !members.is_node(&seed.public()) {
        bail!("this node's key {} is not on the member list; add it to this host's trust file", fmt_key(&seed.public()));
    }
    let mut stamp = cfg.identities_stamp();
    let identities = config::held(&cfg.identities_dir, &members);
    tracing::info!(
        "node {} ; member list seq {} ({} members, {} nodes); {} local identities",
        fmt_key(&seed.public()),
        members.seq,
        members.members.len(),
        members.nodes.len(),
        identities.len()
    );
    // The port is free, so no node runs with this config. The one before may still be closing its files.
    let mut store = store::Store::open(&cfg.data_dir.join("mail.sqlite"))?;
    restart::found_room(&cfg.data_dir);
    store.set_cache_mb(cfg.cache_mb)?;
    if let Some(rules) = &cfg.withhold {
        store.set_withhold(rules)?;
        if !rules.is_empty() {
            tracing::info!("withhold is set in the config: letters that match its patterns are not shown to {}", rules.keys().cloned().collect::<Vec<_>>().join(", "));
        }
    }
    let (out_tx, out_rx) = tokio::sync::mpsc::channel(32);
    let opts = node::Opts {
        identities: std::sync::RwLock::new(identities),
        identities_dir: cfg.identities_dir.clone(),
        public_url: format!("http://{}", cfg.api_listen),
        members_file: Some(cfg.members_file.clone()),
        relay: cfg.relay.clone(),
        ui_names: cfg.ui_names.clone(),
        undelivered_minutes: cfg.undelivered_minutes.max(1),
        live_pace_s: cfg.live_pace_s,
        own_per_hour: cfg.own_per_hour,
        no_receipts: !cfg.receipts,
        relay_days: cfg.relay_days,
        send_delay_s: cfg.send_delay_s.min(crate::node::MAX_SEND_DELAY_S),
        envelope_v2_only: cfg.v2_only(),
        network_bound: cfg.network_bound(),
        data_dir: Some(cfg.data_dir.clone()),
    };
    store.bind_roster(&seed.public(), &members)?;
    let node = Arc::new(node::Node::new(store, members, seed, opts, out_tx));

    node.certify_identities();
    node.sweep_guard_files();
    let net = net::Keeper::start(&cfg, node.clone(), out_rx).await?;
    tokio::spawn(node.clone().run_receipts());
    tokio::spawn(node.clone().run_held());
    // Key event logs change with time too (a recovery takes effect at its `eff`): re-resolve and do what a witness or
    // home node owes every minute.
    let kel_node = node.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tick.tick().await;
            let n = kel_node.clone();
            let _ = tokio::task::spawn_blocking(move || {
                n.store.alive();
                let due = n.kel_view().states.values().any(|s| s.pending_recovery.is_some_and(|t| t as i64 <= currents_core::now_millis()));
                if due { n.refresh(); }
                n.kel_duties();
                n.look_at_old_grants();
                if let Err(e) = n.retake_waiting() { tracing::error!("taking key grants again: {e:#}"); }
            }).await;
        }
    });
    // Members of private currents whose key came late get what was written here meanwhile.
    let late = node.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let n = late.clone();
            let _ = tokio::task::spawn_blocking(move || store::in_lane(store::Lane::Background, || {
                if let Err(e) = n.late_keys() { tracing::error!("late members of currents: {e:#}"); }
            })).await;
        }
    });
    // identities_dir is re-read when a file in it is added, removed or rewritten: new held identities are certified
    // and removed ones no longer held, with no restart (which would drop every MCPL session).
    let (held_cfg, held_node) = (cfg.clone(), node.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(IDENTITIES_POLL);
        loop {
            tick.tick().await;
            let now = held_cfg.identities_stamp();
            if now == stamp { continue; }
            stamp = now;
            tokio::task::block_in_place(|| held_node.reload_identities());
        }
    });

    let state = api::AppState {
        node: node.clone(),
        ui: Arc::new(Default::default()),
        streams: Arc::new(Mutex::new(Default::default())),
        sockets: Arc::new(Default::default()),
        addresses: Arc::new(addresses.clone()),
    };
    if let Some(addr) = ui_listen {
        let l = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))?;
        tracing::info!("read-only UI on http://{addr}/ui");
        tokio::spawn(api::serve(l, api::ui_router(state.clone()), 64, std::future::pending()));
    }
    let stored = node.store.count()?;
    let cap = api::max_connections(open_files);
    let hosts: Vec<String> = addresses.into_iter().flat_map(api::allowed_hosts).collect();
    tracing::info!("API: at most {cap} connections at once ({open_files} open files allowed); Host {}", hosts.join(", "));
    let listener = port::open(reserved, listen)?;
    note_pid(path);
    tracing::info!("HTTP API on http://{} ({stored} envelopes stored)", cfg.api_listen);
    // The hosts' connections end with the API, so what the node still has to tell them comes first.
    let stop = async { tokio::select! { _ = asked_to_stop() => {}, _ = node.stop.notified() => {} }; live::stopping(&node).await };
    api::serve(listener, api::guarded(api::router(state), hosts), cap, stop).await;
    // The other nodes hear it at once, so that live connections wait for this one instead of for its silence. Whatever
    // is still at work cannot hold this up: the store is whole at any moment.
    let _ = tokio::time::timeout(STOP_WAIT, net.shutdown()).await;
    currents_node::restart::end()
}

/// The client that set this node up keeps the number of its process in node.pid beside the config. Started by hand or by a
/// service, the node has another one. Where there is no such file, nobody reads one.
fn note_pid(config: &Path) {
    let file = config.with_file_name("node.pid");
    let pid = std::process::id().to_string();
    if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) || std::fs::read_to_string(&file).is_ok_and(|was| was.trim() == pid) { return }
    if let Err(e) = std::fs::write(&file, pid + "\n") {
        tracing::warn!("{} still has another process: {e}", file.display());
    }
}

const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Ctrl-C, or what a service manager sends.
async fn asked_to_stop() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// A config listen address ("localhost:PORT" or a socket address), which must be loopback.
fn loopback(addr: &str, what: &str) -> Result<std::net::SocketAddr> {
    let a: std::net::SocketAddr = match addr.strip_prefix("localhost:") {
        Some(port) => ([127, 0, 0, 1], port.parse::<u16>().with_context(|| format!("invalid {what} port"))?).into(),
        None => addr.parse().with_context(|| format!("{what} needs a loopback socket address"))?,
    };
    anyhow::ensure!(a.ip().is_loopback(), "{what} must be a loopback address");
    Ok(a)
}

/// Raises this process's open-file limit toward its hard limit (at most 65536, and 10240 where the system caps
/// it, as macOS does), since services can start with as few as 256. Returns the limit in force.
#[cfg(unix)]
fn raise_open_files() -> u64 {
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) != 0 {
            return 256;
        }
        let want = if r.rlim_max == libc::RLIM_INFINITY { 65536 } else { (r.rlim_max as u64).min(65536) as libc::rlim_t };
        for target in [want, want.min(10240)] {
            if r.rlim_cur >= target {
                break;
            }
            let n = libc::rlimit { rlim_cur: target, rlim_max: r.rlim_max };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &n) == 0 {
                r.rlim_cur = target;
                break;
            }
        }
        r.rlim_cur as u64
    }
}

/// Windows has no small per-process descriptor limit for sockets.
#[cfg(not(unix))]
fn raise_open_files() -> u64 {
    8192
}

#[cfg(test)]
mod tests {
    /// Beta report: behind NAT in a container (RUST_LOG=info) the log filled with "gossip dial failed: Connection was
    /// rejected locally" and "IPv4 address detected by QAD varies by destination": RUST_LOG replaced the quiet
    /// defaults. It now adds to them, and still overrides a target it names.
    #[test]
    fn rust_log_adds_to_the_quiet_targets() {
        let quiet = super::log_filter(Some("info")).to_string();
        for t in ["iroh_gossip::net=error", "iroh::net_report=error", "iroh::protocol=error", "noq::endpoint=error"] {
            assert!(quiet.contains(t), "{t} missing from {quiet}");
        }
        let asked = super::log_filter(Some("iroh_gossip::net=debug")).to_string();
        assert!(asked.contains("iroh_gossip::net=debug") && !asked.contains("iroh_gossip::net=error"), "{asked}");
        assert_eq!(super::log_filter(None).to_string(), super::log_filter(Some(" ")).to_string());
        assert_eq!(super::log_filter(Some("islandmail_node::net=debug")).to_string(), super::log_filter(Some("currents_node::net=debug")).to_string());
        assert!(super::log_filter(Some("=[bad")).to_string().contains("iroh::net_report=error"));
    }
}
