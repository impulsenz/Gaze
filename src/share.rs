//! Live video for other programs on the network, such as Home Assistant (Settings → Smart home → Live video streams):
//! each camera as an RTSP stream.
//!
//! The way of the video: camera → GAZE's one connection to it (`relay.rs`) → `/live/{id}/stream.ts`, which answers only
//! this computer → a go2rtc of its own (`go2rtc::Job`), which speaks RTSP, on this computer only → the port opened here.
//! So a viewer costs the camera no further connection and nothing is converted; a camera that is off or private sends
//! nothing; and recording doesn't notice whether any of this runs. (GAZE opens the port itself, not go2rtc: Windows'
//! firewall then goes by what it allows GAZE.)
//!
//! An address holds the camera's own key, `rtsp://<this computer>:8554/<camera>/<key>`, and `…/sub` for the sub-stream: it
//! opens that camera's video and nothing else. The keys come from the overview's (`overview.rs`), so that "New link" in
//! Settings → Smart home replaces these too. RTSP isn't encrypted: it is for the home network.
//!
//! And an address alone is not enough: unless `share.anyone` is ticked, the port lets in only the computer whose Home
//! Assistant asks GAZE for the addresses with its API token, every few seconds (`signed_in`), for as long as that token
//! is good (`may_watch`).

use crate::manager::Manager;
use crate::sync::MutexExt;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const RTSP_PORT: u16 = 18555;
const API_PORT: u16 = 11985;
/// Connections at a time: far more than a home needs, and an end to a program that opens ever more.
const MOST: usize = 100;

/// How long a computer may watch after Home Assistant there last asked for the addresses (every 15 s): time enough for it to
/// start again.
const SIGNED_IN: Duration = Duration::from_secs(300);
/// Where Home Assistant is: when it last asked, and its API token.
static HOMES: Mutex<Option<HashMap<IpAddr, (Instant, String)>>> = Mutex::new(None);

static HEALTHY: AtomicBool = AtomicBool::new(false);
static STATUS: Mutex<String> = Mutex::new(String::new());
/// Why the port on the network couldn't be opened.
static NO_PORT: Mutex<Option<String>> = Mutex::new(None);

static JOB: crate::go2rtc::Job = crate::go2rtc::Job {
    what: "streams",
    file: "go2rtc-streams.yaml",
    rtsp_port: RTSP_PORT,
    api_port: API_PORT,
    wanted: |c| c.share.port != 0 && c.cameras.iter().any(|c| c.enabled),
    yaml,
    healthy: &HEALTHY,
    status: &STATUS,
    meanwhile: "other programs get no video meanwhile; recording isn't affected",
    secret_names: true,
};

/// The key in the addresses of a camera's streams. (Another one than its private link's: this one crosses the network in
/// the open.)
pub fn key(data_dir: &std::path::Path, camera: &str) -> String {
    crate::overview::camera_key(data_dir, &format!("rtsp|{camera}"))
}

/// What follows `rtsp://<this computer>:<port>/` for a camera's stream.
pub fn path(data_dir: &std::path::Path, camera: &str, sub: bool) -> String {
    format!("{camera}/{}{}", key(data_dir, camera), if sub { "/sub" } else { "" })
}

/// (Whether it works just now, and what to say about it.)
pub fn status() -> (bool, String) {
    match NO_PORT.locked().clone() {
        Some(why) => (false, why),
        None => (HEALTHY.load(Ordering::Relaxed), STATUS.locked().clone()),
    }
}

/// Somebody at this address asked for the streams' addresses with an API token (which was good for that).
pub fn signed_in(ip: IpAddr, token: &str) {
    let mut homes = HOMES.locked();
    let homes = homes.get_or_insert_with(HashMap::new);
    homes.retain(|_, (at, _)| at.elapsed() < SIGNED_IN);
    homes.insert(ip.to_canonical(), (Instant::now(), token.to_string()));
}

/// Whether a computer may watch now. (An API token that was removed, or whose account ended, counts no more.)
fn may_watch(mgr: &Manager, ip: IpAddr) -> bool {
    if mgr.config().share.anyone {
        return true;
    }
    let token = HOMES.locked().as_ref().and_then(|h| h.get(&ip.to_canonical())).filter(|(at, _)| at.elapsed() < SIGNED_IN).map(|(_, t)| t.clone());
    token.and_then(|t| mgr.users.token_user(&t)).is_some_and(|u| u.role == crate::users::Role::Admin)
}

fn yaml(m: &Manager) -> String {
    let cfg = m.config();
    let mut out = format!(
        "# Written by GAZE: changes here are replaced.\napi:\n  listen: \"127.0.0.1:{API_PORT}\"\nrtsp:\n  listen: \"127.0.0.1:{RTSP_PORT}\"\n\
         webrtc:\n  listen: \"\"\nrtmp:\n  listen: \"\"\nsrtp:\n  listen: \"\"\nlog:\n  level: info\n  output: stderr\n  format: text\nstreams:\n"
    );
    let port = crate::launch::own_port(&cfg.server.listen);
    for c in cfg.cameras.iter().filter(|c| c.enabled) {
        for sub in [false, true].into_iter().take(1 + usize::from(c.has_sub())) {
            let q = if sub { "sub" } else { "main" };
            out += &format!("  \"{}\": \"http://127.0.0.1:{port}/live/{}/stream.ts?q={q}&k={}\"\n", path(&m.data_dir, &c.id, sub), c.id, key(&m.data_dir, &c.id));
        }
    }
    out
}

/// For the life of GAZE.
pub async fn run(mgr: Arc<Manager>) {
    tokio::join!(crate::go2rtc::keep(mgr.clone(), &JOB), door(mgr));
}

/// The port on the network: what connects to it is passed on to go2rtc.
async fn door(mgr: Arc<Manager>) {
    loop {
        let want = mgr.config().share;
        if want.port != 0 {
            match TcpListener::bind(("0.0.0.0", want.port)).await {
                Ok(l) => {
                    *NO_PORT.locked() = None;
                    info!("live video streams: other programs can connect at port {}", want.port);
                    let open = CancellationToken::new();
                    let _ends = open.clone().drop_guard();
                    let changed = async {
                        while mgr.config().share == want {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    };
                    tokio::select! {
                        () = changed => info!("live video streams: port {} closed", want.port),
                        () = let_in(&mgr, l, open) => {}
                    }
                    continue;
                }
                Err(e) => {
                    let why = format!("port {} can't be used ({e}): another program has it. Choose another one", want.port);
                    if NO_PORT.locked().replace(why.clone()).as_ref() != Some(&why) {
                        warn!("live video streams: {why}");
                    }
                }
            }
        } else {
            *NO_PORT.locked() = None;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

async fn let_in(mgr: &Arc<Manager>, l: TcpListener, open: CancellationToken) {
    let places = Arc::new(tokio::sync::Semaphore::new(MOST));
    loop {
        let (mut from, addr) = match l.accept().await {
            Ok(c) => c,
            Err(e) => {
                debug!("live video streams: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        if !may_watch(mgr, addr.ip()) {
            debug!("live video streams: {addr} turned away: only Home Assistant may watch, where it is signed in to GAZE");
            continue;
        }
        let Ok(place) = places.clone().try_acquire_owned() else {
            debug!("live video streams: {addr} turned away, {MOST} connections are open");
            continue;
        };
        let (open, mgr) = (open.clone(), mgr.clone());
        tokio::spawn(async move {
            let _place = place;
            let Ok(mut to) = TcpStream::connect(("127.0.0.1", RTSP_PORT)).await else { return };
            let _ = (from.set_nodelay(true), to.set_nodelay(true));
            debug!("live video streams: {addr} connected");
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut from, &mut to) => {}
                () = open.cancelled() => {}
                () = async {
                    while may_watch(&mgr, addr.ip()) {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                } => debug!("live video streams: {addr}: Home Assistant there is no longer signed in"),
            }
            debug!("live video streams: {addr} gone");
        });
    }
}
