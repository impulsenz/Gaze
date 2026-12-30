//! What goes wrong, for the log: requests that fail or take long, the page's own errors, video that won't play.

use super::*;

/// Faults of the page an account may have written down in an hour.
const FAULTS_AN_HOUR: usize = 40;

/// Faults a browser met go in the log, as text that somebody else wrote: cut, one line, no more than so many.
fn note_page_faults(m: &Manager, user: &str, agent: &str, r: &PlaybackReport) {
    static SENT: std::sync::Mutex<Option<HashMap<String, Vec<Instant>>>> = std::sync::Mutex::new(None);
    let line = |s: &str, max: usize| s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect::<String>();
    let detail = |s: &str| s.lines().take(40).map(|l| line(l, 300)).collect::<Vec<_>>().join("\n");
    if !r.browser.is_empty() && logs::changed(&format!("browser {user} {agent}"), &r.browser) {
        tracing::debug!(detail = detail(&r.browser), "the page is open in {}, by {user}", browser_name(agent));
    }
    let mut sent = SENT.locked();
    let sent = sent.get_or_insert_default().entry(user.to_string()).or_default();
    sent.retain(|t| t.elapsed() < Duration::from_secs(3600));
    for f in r.faults.iter().take(FAULTS_AN_HOUR.saturating_sub(sent.len())) {
        sent.push(Instant::now());
        let camera = m.camera(&f.camera).map(|c| format!("[{}] ", c.cfg.name)).unwrap_or_default();
        let detail = format!("{}\nby {user} in {}", detail(&f.detail), line(agent, 300));
        let what = format!("{camera}the page in {}: {}", browser_name(agent), line(&f.what, 300));
        if f.known { tracing::info!(detail, "{what}") } else { tracing::warn!(detail, "{what}") }
    }
}

/// "Edge 143 on Windows", from what a browser says of itself.
pub(super) fn browser_name(agent: &str) -> String {
    let version = |mark: &str| agent.split_once(mark).map(|(_, v)| v.chars().take_while(char::is_ascii_digit).collect::<String>());
    // (Each calls itself by the names of those before it, too.)
    let which = [
        ("Edg/", "Edge"),
        ("EdgiOS/", "Edge"),
        ("EdgA/", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chrome/", "Chrome"),
        ("Version/", "Safari"),
    ]
    .into_iter()
    .find_map(|(mark, name)| Some(format!("{name} {}", version(mark)?)))
    .unwrap_or("a browser".into());
    let on = [
        ("Windows", "Windows"),
        ("iPhone", "an iPhone"),
        ("iPad", "an iPad"),
        ("Android", "Android"),
        ("CrOS", "a Chromebook"),
        ("Macintosh", "a Mac or iPad"),
        ("Linux", "Linux"),
    ];
    on.into_iter().find(|(mark, _)| agent.contains(mark)).map_or(which.clone(), |(_, on)| format!("{which} on {on}"))
}

#[derive(Deserialize)]
pub(super) struct PlaybackReport {
    #[serde(default)]
    report: Vec<PlaybackCam>,
    /// Faults of the page itself, and live video that can't play here.
    #[serde(default)]
    faults: Vec<PageFault>,
    /// What this browser is and can play (once when the page opens).
    #[serde(default)]
    browser: String,
    /// How long Recordings took to show (a sentence).
    #[serde(default)]
    timing: String,
    #[serde(default)]
    speed: f64,
    #[serde(default)]
    stream: String,
}

#[derive(Deserialize)]
pub(super) struct PlaybackCam {
    camera: String,
    #[serde(default)]
    codecs: String,
    #[serde(default)]
    counts: HashMap<String, u32>,
    /// The recording the browser refused (its address), if any.
    #[serde(default)]
    file: String,
}

#[derive(Deserialize)]
pub(super) struct PageFault {
    what: String,
    /// The calls that led there, the format of the video …
    #[serde(default)]
    detail: String,
    /// The camera it is about, if any.
    #[serde(default)]
    camera: String,
    /// Nothing is wrong: this browser can't do it, and GAZE does it another way.
    #[serde(default)]
    known: bool,
}

/// What went wrong for a browser: the page itself, live video, and playing recordings (stalls, holes in the
/// footage, restarts, per camera), written to the log.
pub(super) async fn playback_report(State(m): App, user: Viewer, headers: HeaderMap, Json(r): Json<PlaybackReport>) -> Response {
    let agent = headers.get(header::USER_AGENT).and_then(|a| a.to_str().ok()).unwrap_or_default();
    note_page_faults(&m, user.as_ref().map_or("someone", |u| u.username.as_str()), agent, &r);
    if !r.timing.is_empty() {
        tracing::info!("{}", r.timing.chars().take(200).collect::<String>());
    }
    for c in r.report.into_iter().take(64) {
        let Some(rt) = m.camera(&c.camera) else { continue };
        let what: Vec<String> = c.counts.iter().take(12).map(|(k, n)| format!("{} ×{n}", k.chars().take(160).collect::<String>())).collect();
        if what.is_empty() {
            continue;
        }
        tracing::warn!(
            "[{}] playing recordings ({} stream, {}×): {}{}",
            rt.cfg.name,
            if r.stream == "main" { "main" } else { "sub" },
            r.speed,
            what.join(", "),
            if c.codecs.is_empty() { String::new() } else { format!(" — format {}", c.codecs.chars().take(60).collect::<String>()) }
        );
        // The recording the browser refused, and the one before it: what's
        // in them (a change from one to the next is the usual cause).
        if let Some(rest) = c.file.split('?').next().and_then(|u| u.strip_prefix(&format!("media/{}/", library::enc(&c.camera))))
            && let Some((kind, name)) = rest.split_once('/')
            && let Ok(path) = media_path(&rt, kind, &percent_decode(name))
        {
            let ffmpeg = m.config().server.ffmpeg_path;
            let (cam, dir) = (rt.cfg.name.clone(), path.parent().map(|p| p.to_path_buf()).unwrap_or_default());
            let fname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            tokio::spawn(async move {
                let d = dir.clone();
                let list = tokio::task::spawn_blocking(move || storage::list(&d)).await.unwrap_or_default();
                // (Newest first: the one before is the next in the list.)
                let prev = list.iter().position(|r| r.name == fname).and_then(|i| list.get(i + 1)).map(|r| dir.join(&r.name));
                let this = ffmpeg::describe(&ffmpeg, &path).await;
                let before = match &prev {
                    Some(p) => {
                        format!("; the one before ({}): {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), ffmpeg::describe(&ffmpeg, p).await)
                    }
                    None => String::new(),
                };
                tracing::warn!("[{cam}] the browser refused {fname}: {this}{before}");
            });
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Requests GAZE takes long to start answering are written to the log (what
/// and how long), to find out what's slow on a particular computer: the
/// disk, a NAS, or GAZE itself. At most one line every 10 s per kind.
pub(super) async fn slow_requests(req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let t = Instant::now();
    let res = next.run(req).await;
    let took = t.elapsed();
    // (What failed is noted with the time it took, `note_failure`.)
    let failed = res.status().is_client_error() || res.status().is_server_error();
    if took > Duration::from_millis(1500) && !failed && !path.ends_with("/video") && !path.contains("/live/") && path != "/api/live/ws" {
        let secs = took.as_secs_f64();
        if !takes_its_time(&method, &path) {
            if now_and_then("slow", &path) {
                tracing::warn!("slow to answer: {path} took {secs:.1} s (a drive or another GAZE may be slow)");
            }
        } else if now_and_then("work", &path) {
            tracing::debug!("{method} {path} took {secs:.1} s");
        }
    }
    res
}

/// It says nothing about the drives when this takes a while: a camera, another GAZE, Windows or the internet is asked,
/// or it is a piece of work that somebody started (Test connection, an export …).
pub(super) fn takes_its_time(method: &Method, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    method != Method::GET
        || matches!(
            parts[..],
            ["snapshot", ..]
                | ["media", _, "play", ..]
                | ["api", "export" | "remotes" | "timelapse-export" | "update", ..]
                | ["api", "cases", .., "export"]
                | ["api", "cameras", _, "device" | "ptz", ..]
                | ["api", "logs", "report"]
        )
}

/// What a request asked for that failed, and why (detail level; a fault of GAZE itself is a warning).
pub(super) fn note_failure(asked: &str, from: Option<std::net::IpAddr>, took: Duration, res: &Response) {
    let code = res.status();
    if !(code.is_client_error() || code.is_server_error()) || !now_and_then(code.as_str(), asked.split(' ').next_back().unwrap_or_default()) {
        return;
    }
    let why = res.extensions().get::<Reason>().map_or(String::new(), |r| format!(": {}", r.0));
    let from = from.map(|ip| format!(" from {ip}")).unwrap_or_default();
    let after = if took > Duration::from_millis(1500) { format!(" after {:.1} s", took.as_secs_f64()) } else { String::new() };
    if code.is_server_error() {
        tracing::warn!("{asked}{from} failed{after} ({}){why}", code.as_u16());
    } else {
        tracing::debug!("{asked}{from} was refused{after} ({}){why}", code.as_u16());
    }
}

/// At most every 10 s for one kind of address ("/media/x/rec", "/api/hls", "/api/timeline" …).
fn now_and_then(what: &str, path: &str) -> bool {
    let parts = path.split('/').filter(|x| !x.is_empty()).enumerate();
    let kind: Vec<&str> = parts.filter(|(i, x)| *i == 0 || (*i == 1 && *x != "media") || (*i == 2 && path.starts_with("/media"))).map(|(_, x)| x).collect();
    static LAST: std::sync::Mutex<Option<HashMap<String, Instant>>> = std::sync::Mutex::new(None);
    let mut last = LAST.locked();
    let last = last.get_or_insert_default();
    if last.len() > 1000 {
        last.retain(|_, t| t.elapsed() < Duration::from_secs(10));
    }
    let key = format!("{what} {}", kind.join("/"));
    if last.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
        return false;
    }
    last.insert(key, Instant::now());
    true
}
