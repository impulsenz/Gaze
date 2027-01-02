//! The web layer's tests: some of them read its source, so that a new address can't be forgotten.

use super::*;

/// The web layer's source: web.rs and every file in web/, without `pub(super)` and these tests.
fn source() -> String {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<PathBuf> = std::fs::read_dir(src.join("web")).unwrap().map(|f| f.unwrap().path()).filter(|f| !f.ends_with("tests.rs")).collect();
    files.push(src.join("web.rs"));
    files.iter().map(|f| std::fs::read_to_string(f).unwrap().replace("\r\n", "\n").replace("\npub(super) ", "\n")).collect()
}

#[test]
fn a_camera_that_takes_its_time_is_no_slow_drive() {
    // Testing a camera (each new one), its own settings, moving it, another GAZE, making a video …
    for (method, path) in [
        (Method::POST, "/api/probe"),
        (Method::POST, "/api/camera-find"),
        (Method::GET, "/api/cameras/front/device"),
        (Method::GET, "/api/cameras/front/ptz/presets"),
        (Method::GET, "/api/remotes"),
        (Method::GET, "/snapshot/front"),
        (Method::GET, "/media/front/play/rec/front_2026-12-26_04-52-25Z.mp4"),
        (Method::GET, "/api/export"),
        (Method::GET, "/api/cases/7/export"),
        (Method::GET, "/api/cases/export"),
        (Method::GET, "/api/logs/report"),
        (Method::GET, "/api/update/releases"),
    ] {
        assert!(takes_its_time(&method, path), "{method} {path}");
    }
    // … but what GAZE reads itself should be quick, whatever the camera is called.
    for path in
        ["/api/timeline", "/api/recordings", "/api/status", "/api/cameras", "/api/storage", "/media/device/rec/a.mp4", "/media/export/events/a.jpg", "/api/logs", "/api/cases"]
    {
        assert!(!takes_its_time(&Method::GET, path), "{path}");
    }
}

#[test]
fn statistics_camera_choice() {
    // None (or only commas and spaces): every camera the account may see; else just those named.
    assert_eq!(chosen_cameras(None), None);
    assert_eq!(chosen_cameras(Some("")), None);
    assert_eq!(chosen_cameras(Some(" , ")), None);
    assert_eq!(chosen_cameras(Some("yard")), Some(vec!["yard".to_string()]));
    assert_eq!(chosen_cameras(Some("yard, garage,")), Some(vec!["yard".to_string(), "garage".to_string()]));
}

#[test]
fn status_changes_are_sent_as_small_patches_that_rebuild_the_whole() {
    use serde_json::json;
    // The page applies a patch like this (applyPatch in app.js): objects by key, lists with an id by id.
    fn apply(t: &serde_json::Value, p: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        if let Some(ids) = p.get("~ids").and_then(|x| x.as_array()) {
            let old: Vec<Value> = t.as_array().cloned().unwrap_or_default();
            return Value::Array(
                ids.iter()
                    .map(|id| {
                        let id = id.as_str().unwrap();
                        let set = p["~set"].get(id);
                        match old.iter().find(|o| o["id"] == id) {
                            Some(b) => set.map(|s| apply(b, s)).unwrap_or(b.clone()),
                            None => set.cloned().unwrap_or(Value::Null),
                        }
                    })
                    .collect(),
            );
        }
        match (t, p) {
            (_, Value::Object(po)) => {
                let mut out = if let Value::Object(to) = t { to.clone() } else { Default::default() };
                for (k, v) in po {
                    let cur = out.get(k).cloned().unwrap_or(Value::Null);
                    out.insert(k.clone(), apply(&cur, v));
                }
                Value::Object(out)
            }
            _ => p.clone(),
        }
    }
    let a = json!({"name": "GAZE", "uptime": 1, "cameras": [{"id": "a", "fps": 5, "rec": {"state": "recording"}}, {"id": "b", "fps": 5}], "tags": ["x"], "gone": 1});
    let b =
        json!({"name": "GAZE", "uptime": 2, "cameras": [{"id": "a", "fps": 6, "rec": {"state": "recording"}}, {"id": "b", "fps": 5}, {"id": "c", "fps": 1}], "tags": ["x", "y"]});
    let p = json_patch(&a, &b).expect("something changed");
    // Only what changed is in it: not the name, not camera b.
    assert!(p.get("name").is_none() && p["cameras"]["~set"].get("b").is_none(), "{p}");
    assert_eq!(p["cameras"]["~set"]["a"], json!({"fps": 6}));
    assert_eq!(p["cameras"]["~set"]["c"], json!({"id": "c", "fps": 1}), "a new camera whole");
    let rebuilt = apply(&a, &p);
    // (A key that went away comes back as null.)
    assert_eq!(rebuilt["cameras"], b["cameras"]);
    assert_eq!(rebuilt["tags"], b["tags"]);
    assert_eq!(rebuilt["uptime"], 2);
    assert_eq!(rebuilt["gone"], serde_json::Value::Null);
    assert!(json_patch(&b, &b).is_none(), "nothing changed: nothing sent");
    // A camera going away and the order changing.
    let c = json!({"cameras": [{"id": "c", "fps": 1}, {"id": "a", "fps": 6}]});
    let moved = apply(&b, &json_patch(&b, &json!({"cameras": c["cameras"]})).unwrap());
    let ids: Vec<&str> = moved["cameras"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["c", "a"], "the new order, and b is gone");
    assert_eq!(moved["cameras"][1]["fps"], 6);
}

#[test]
fn camera_ids_are_found_in_every_camera_path() {
    // The sign-in check keeps a restricted account away from other cameras on all these.
    for (p, want) in [
        ("/api/cameras/front/ptz/move", "front"),
        ("/api/scrub/front", "front"),
        ("/api/hls/front/main", "front"),
        ("/api/hls-file/front/rec/x.mp4.m3u8", "front"),
        ("/media/front/rec/x.mp4", "front"),
        ("/live/front/stream.mjpeg", "front"),
        ("/snapshot/front", "front"),
    ] {
        assert_eq!(camera_in_path(p), Some(want), "{p}");
    }
    assert_eq!(camera_in_path("/api/status"), None);
    assert_eq!(camera_in_path("/api/cases/c1/items"), None);
}

/// Every route with a path parameter is either covered by the central
/// camera check (`camera_in_path`) or has been reviewed by a person and is
/// listed here. A new parameterised route fails this test until someone
/// decides which it is (see docs/SECURITY-CHECKLIST.md): that is the point.
#[test]
fn confirming_faces_is_its_own_permission() {
    let (post, get) = (Method::POST, Method::GET);
    assert!(faces_path(&post, "/api/known/abc/learn") && faces_path(&post, "/api/known/none/learn") && faces_path(&post, "/api/known"));
    assert!(!faces_path(&get, "/api/known/abc/learn"), "only teaching");
    assert!(!faces_path(&post, "/api/known/abc/photo") && !faces_path(&post, "/api/known/abc/x/learn"), "not photos or other paths");
    assert!(!faces_path(&post, "/api/known-inbox/dismiss"), "hiding is for every camera: admins");
    // The role rule alone no longer lets operators teach: the permission does.
    assert!(!allowed(crate::users::Role::Operator, &post, "/api/known/abc/learn"));
}

#[test]
fn operators_may_make_a_day_summary_but_viewers_only_watch_it() {
    use crate::users::Role::*;
    let (post, get) = (Method::POST, Method::GET);
    let p = "/api/cameras/front/synopsis";
    assert!(allowed(Admin, &post, p) && allowed(Operator, &post, p));
    assert!(!allowed(Viewer, &post, p));
    assert!(allowed(Viewer, &get, p) && allowed(Viewer, &get, "/api/cameras/front/synopsis/video"));
    // Making several at once (all cameras) is the same: operators yes, viewers no.
    assert!(allowed(Operator, &post, "/api/summaries/make") && !allowed(Viewer, &post, "/api/summaries/make"));
    assert!(allowed(Viewer, &get, "/api/summaries"));
    // Making a camera private stops its recording: not for viewers.
    let p = "/api/cameras/front/private";
    assert!(allowed(Operator, &post, p) && !allowed(Viewer, &post, p));
    // Another camera route is not opened by this.
    assert!(!allowed(Operator, &post, "/api/cameras/front/something"));
}

#[test]
fn parameterised_routes_are_covered_or_reviewed() {
    // Reviewed: the handler checks `visible(&user)` itself, or the route
    // does not carry camera data.
    const REVIEWED: &[&str] = &[
        "/api/archive/{id}",        // handler: visible()
        "/api/archive/{id}/{name}", // handler: visible()
        "/api/auth/tokens/{id}",    // the caller's own token
        "/api/desktop/pic/{name}",  // handler: desktop::picture_for_viewer (listed pictures of the account's cameras only)
        "/api/cases/{id}",          // cases: restricted accounts see only their cameras' items
        "/api/cases/{id}/export",
        "/api/cases/{id}/files/{name}",
        "/api/cases/{id}/items",
        "/api/cases/{id}/items/{item}",
        "/api/export/{id}",            // handler: download_for() = downloads::may_see (owner, visible cameras)
        "/api/downloads/{id}",         // handler: download_for()
        "/api/longlapse/{id}/capture", // handler: longlapse_entry() = camera_denied() on the entry's camera
        "/api/longlapse/{id}/video",
        "/api/longlapse/{id}/pic/{name}",
        "/api/longlapse/{id}/thumb/{name}",
        "/api/longlapse/{id}/videos/{name}",
        "/api/jobs/{id}/cancel", // admin-only
        "/api/known/{id}",       // people and vehicles, not camera data
        "/api/known/{id}/learn",
        "/api/known/{id}/photo",
        "/api/known/{id}/photo/{name}",
        "/api/preview/{token}",                   // admin-only (setup preview)
        "/api/cameras/{id}/package-empty",        // admin-only
        "/api/cameras/{id}/package-empty/{file}", // admin-only
        "/api/states/{id}",                       // writes: admin only (`allowed`)
        "/api/states/{id}/examples",              // handler: state_for() = visible() on the camera
        "/api/states/{id}/check",                 // handler: state_for() = visible() on the camera
        "/api/states/{id}/examples/{thumb}",      // handler: state_for() (read); delete: admin only
        "/api/states/{id}/history",               // handler: state_for() = visible() on the camera
        "/api/states/{id}/picture",               // handler: state_for() = visible() on the camera
        "/api/states/{id}/history/{pic}",         // handler: state_for()
        "/api/states/{id}/recent",                // handler: state_for()
        "/api/states/{id}/recent/{file}",         // handler: state_for()
        "/api/states/{id}/sort",                  // writes: admin only (`allowed`)
        "/api/states/{id}/collect",               // writes: admin only (`allowed`)
        "/api/things/{id}",                       // admin-only
        "/api/things/{id}/teach",                 // admin-only
        "/api/tts/downloads/{id}",                // admin-only
        "/api/users/{name}",                      // admin-only
        "/api/users/{name}/two-step-off",         // admin-only
        "/api/remotes/{id}",                      // admin-only
        "/api/remotes/{id}/camera",               // admin-only
    ];
    let src = source();
    let mut seen = 0;
    for chunk in src.split(".route(").skip(1) {
        let Some(path) = chunk.split('"').nth(1) else { continue };
        if !path.contains('{') || !path.starts_with('/') {
            continue;
        }
        seen += 1;
        let mut sample = String::new();
        let mut rest = path;
        while let Some(a) = rest.find('{') {
            sample.push_str(&rest[..a]);
            sample.push('x');
            rest = &rest[rest.find('}').unwrap() + 1..];
        }
        sample.push_str(rest);
        let covered = camera_in_path(&sample).is_some();
        let reviewed = REVIEWED.contains(&path);
        assert!(covered || reviewed, "route {path} takes a parameter but is neither covered by camera_in_path nor reviewed");
    }
    assert!(seen > 20, "the route scan found only {seen} routes: has the source layout changed?");
}

/// A new way into the account (an API token, the Windows Notifier's
/// token, two-step sign-in on a phone) or a change to the password needs
/// the password again, so a stolen session alone can't keep its access.
#[test]
fn new_ways_into_an_account_need_the_password_again() {
    let src = source();
    let makes = [
        "make_token",
        "users.new_token",
        "users.finish_two_step",
        "users.stop_two_step",
        "notifier::package",
        "users.update",
        "users.new_password",
        "users.create",
        "users.delete",
        "users.set_expiry",
        "import_config_inner",
    ]
    .map(|n| format!("{n}("));
    let mut found = Vec::new();
    for chunk in src.split("\nasync fn ").skip(1) {
        let body = &chunk[..chunk.find("\n}\n").unwrap_or(chunk.len())];
        let name = body.split('(').next().unwrap_or_default();
        // (What `import_config` calls, once it has asked.)
        if name == "import_config_inner" {
            continue;
        }
        if makes.iter().any(|m| body.contains(m.as_str())) {
            assert!(body.contains("password_again("), "{name} makes a way into an account without asking for the password again");
            found.push(name.to_string());
        }
    }
    found.sort();
    let all = [
        "auth_password",
        "import_config",
        "notifier_download",
        "tokens_new",
        "two_step_finish",
        "two_step_off",
        "two_step_off_admin",
        "users_create",
        "users_delete",
        "users_update",
    ];
    assert_eq!(found, all);
}

/// Every route a browser can read, with `{…}` made a sample value.
fn get_routes() -> Vec<(String, String)> {
    let src = source();
    let mut out = Vec::new();
    for chunk in src.split(".route(").skip(1) {
        let Some(path) = chunk.split('"').nth(1).filter(|p| p.starts_with('/')) else { continue };
        // The handlers given for this route (up to the route's closing bracket).
        let mut depth = 1;
        let end = chunk.char_indices().find_map(|(i, c)| {
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            (depth == 0).then_some(i)
        });
        let methods = &chunk[..end.unwrap_or(chunk.len())];
        let reads = methods.match_indices("get(").any(|(i, _)| !methods[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
        if !reads {
            continue;
        }
        let mut sample = String::new();
        let mut rest = path;
        while let Some(a) = rest.find('{') {
            sample.push_str(&rest[..a]);
            sample.push('x');
            rest = &rest[rest.find('}').unwrap() + 1..];
        }
        sample.push_str(rest);
        out.push((path.to_string(), sample));
    }
    out
}

/// Reads are deny-by-default for accounts that aren't administrators:
/// every route that can be read is decided — admin only, or listed in
/// READS (and checked to show a restricted account only its cameras).
#[test]
fn every_read_route_is_admin_only_or_listed() {
    let routes = get_routes();
    assert!(routes.len() > 100, "the route scan found only {} routes: has the source layout changed?", routes.len());
    let open = [
        "/",
        "/app.js",
        "/scene.js",
        "/hls.min.js",
        "/app.css",
        "/icon.png",
        "/favicon.png",
        "/manifest.webmanifest",
        "/sw.js",
        "/icon-192.png",
        "/icon-512.png",
        "/icon-maskable.png",
    ];
    for (path, sample) in &routes {
        let listed = READS.iter().any(|r| route_matches(r, sample));
        let admin = admin_path(sample);
        assert!(open.contains(&path.as_str()) || listed || admin, "GET {path} is neither admin only (admin_path) nor listed in READS: decide which");
        assert!(!(listed && admin), "GET {path} is listed in READS but admin only too");
    }
    // An entry that no route answers is left over.
    for r in READS {
        assert!(routes.iter().any(|(_, s)| route_matches(r, s)), "READS has {r}, which no route answers");
    }
}

#[test]
fn browsers_are_named_as_people_know_them() {
    for (agent, name) in [
        ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0", "Edge 143 on Windows"),
        ("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0", "Firefox 140 on Windows"),
        ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1", "Safari 18 on an iPhone"),
        (
            "Mozilla/5.0 (Linux; Android 14; SM-S911B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/27.0 Chrome/125.0.0.0 Mobile Safari/537.36",
            "Samsung Internet 27 on Android",
        ),
        ("curl/8.5", "a browser"),
        ("", "a browser"),
    ] {
        assert_eq!(browser_name(agent), name);
    }
}

#[test]
fn other_roles_read_only_what_is_listed() {
    use crate::users::Role::*;
    let get = Method::GET;
    for p in [
        "/api/status",
        "/api/recordings",
        "/api/cameras/c1/motion",
        "/api/cameras/c1/synopsis/video",
        "/media/c1/rec/a.mp4",
        "/live/c1/frame.jpg",
        "/api/states/s1/history",
        "/api/auth/tokens",
        "/api/known-inbox",
    ] {
        assert!(allowed(Viewer, &get, p) && allowed(Operator, &get, p), "{p}");
    }
    for p in [
        "/api/settings",
        "/api/users",
        "/api/logs",
        "/api/system",
        "/api/cameras",
        "/api/cameras/c1/device",
        "/api/cameras/c1/log",
        "/api/cameras/c1/anything-new",
        "/api/anything-new",
        "/api/statusx",
        "/api/known-inboxes",
        "/api/cameras//motion",
    ] {
        assert!(!allowed(Viewer, &get, p) && !allowed(Operator, &get, p), "{p}");
        assert!(allowed(Admin, &get, p), "{p}");
    }
    assert!(route_matches("/api/plan/**", "/api/plan") && route_matches("/api/plan/**", "/api/plan/live") && !route_matches("/api/plan/**", "/api/planx"));
}

#[test]
fn a_packed_page_is_gzipped_once_and_answers_not_modified() {
    use std::io::Read;
    let text = "console.log('hello');\n".repeat(200);
    let p = pack(&text);
    assert!(p.gz.len() < p.plain.len() / 5);
    let mut h = HeaderMap::new();
    // A browser that takes gzip gets it, and it unpacks to the same text.
    h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, br"));
    let r = static_text(&h, &p, "text/javascript", "no-cache");
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
    let mut out = String::new();
    flate2::read::GzDecoder::new(&p.gz[..]).read_to_string(&mut out).unwrap();
    assert_eq!(out, text);
    // One that doesn't gets the text as it is.
    let r = static_text(&HeaderMap::new(), &p, "text/javascript", "no-cache");
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
    // One that already has this version gets 304.
    h.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&p.etag).unwrap());
    assert_eq!(static_text(&h, &p, "text/javascript", "no-cache").status(), StatusCode::NOT_MODIFIED);
    // A changed file has another fingerprint.
    assert_ne!(pack("other").etag, p.etag);
}

#[test]
fn a_video_timelapse_uses_the_sub_stream_once_over() {
    let t0 = Local::now() - crate::clock::Duration::hours(2);
    let at = |m: i64| t0 + crate::clock::Duration::minutes(m);
    let seg = |a: i64, b: i64, kind: &'static str, stream: &'static str, name: &str| library::Segment {
        start: at(a),
        end: at(b),
        url: String::new(),
        name: name.into(),
        kind,
        stream,
        archived: false,
    };
    let dir = std::path::Path::new("/cam");
    let segs = vec![
        seg(0, 30, "recording", "main", "m1.mp4"),
        seg(0, 30, "sub", "sub", "s1.mp4"),
        // Overlaps the one before: only its new part.
        seg(20, 60, "recording", "sub", "s2.mp4"),
        seg(10, 12, "clip", "sub", "c.mp4"),
    ];
    let f = timelapse_footage(segs.clone(), dir, at(5), at(50), false);
    let names: Vec<_> = f.iter().map(|(p, ..)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
    assert_eq!(names, ["s1.mp4", "s2.mp4"]);
    // The sub-stream copy lives in the timeline folder.
    assert_eq!(f[0].0, storage::timeline_dir(dir).join("s1.mp4"));
    // From 5 minutes into the first; the second from where the first ended, up to the end asked for.
    assert_eq!((f[0].1, f[0].2), (300.0, 1500.0));
    assert_eq!((f[1].1, f[1].2), (600.0, 1200.0));
    // No sub-stream at all: the main stream.
    let f = timelapse_footage(vec![seg(0, 30, "recording", "main", "m1.mp4")], dir, at(0), at(30), false);
    assert_eq!(f.len(), 1);
    // HD: the main stream only, even with a sub-stream there.
    let f = timelapse_footage(segs, dir, at(5), at(50), true);
    let names: Vec<_> = f.iter().map(|(p, ..)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
    assert_eq!(names, ["m1.mp4"]);
}

fn req(method: &str, origin: Option<&str>, host: &str) -> Request {
    let mut b = axum::http::Request::builder().method(method).uri("/api/settings").header(header::HOST, host);
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    b.body(Body::empty()).unwrap()
}

#[test]
fn other_sites_cannot_make_changes() {
    // GAZE's own page.
    assert!(!foreign_origin(&req("POST", Some("http://192.168.1.5:8080"), "192.168.1.5:8080")));
    assert!(!foreign_origin(&req("POST", Some("https://nvr.home"), "nvr.home:443")));
    assert!(!foreign_origin(&req("POST", Some("http://NVR.home"), "nvr.home")));
    // Another program's page on another port of the same computer.
    assert!(foreign_origin(&req("POST", Some("http://192.168.1.5:3000"), "192.168.1.5:8080")));
    assert!(foreign_origin(&req("POST", Some("http://evil.example"), "192.168.1.5:8080")));
    // HTTP/2: the address is in the request line.
    let h2 = axum::http::Request::builder().method("POST").uri("https://192.168.1.5:8443/api/x").header(header::ORIGIN, "https://192.168.1.5:8443").body(Body::empty()).unwrap();
    assert!(!foreign_origin(&h2));
    assert!(foreign_origin(&req("POST", Some("null"), "192.168.1.5:8080")));
    // Reading is fine; tools without a browser send no Origin.
    assert!(!foreign_origin(&req("GET", Some("http://evil.example"), "192.168.1.5:8080")));
    assert!(!foreign_origin(&req("POST", None, "192.168.1.5:8080")));
}

/// The plain (http) port: this computer is answered there, other devices
/// are sent to the https address, and everyone is answered while https
/// isn't working.
#[test]
fn plain_http_sends_other_devices_to_https() {
    let ip = |s: &str| Some(s.parse::<std::net::IpAddr>().unwrap());
    assert!(plain_http_answers(ip("127.0.0.1"), true), "the watchdog's check");
    assert!(plain_http_answers(ip("::1"), true));
    assert!(plain_http_answers(ip("::ffff:127.0.0.1"), true), "listening on [::]");
    assert!(!plain_http_answers(ip("192.168.1.20"), true));
    assert!(!plain_http_answers(ip("::ffff:192.168.1.20"), true));
    assert!(plain_http_answers(ip("192.168.1.20"), false), "https not working: nobody is locked out");
    let uri = |s: &str| s.parse::<axum::http::Uri>().unwrap();
    let at = |h: &str, port: u16, u: &str| https_location(Some(h), port, &uri(u));
    assert_eq!(at("192.168.1.5:8080", 8443, "/#x").as_deref(), Some("https://192.168.1.5:8443/"));
    assert_eq!(at("gaze-pc:8080", 8443, "/api/alerts?camera=front&n=5").as_deref(), Some("https://gaze-pc:8443/api/alerts?camera=front&n=5"));
    assert_eq!(at("gaze-pc", 443, "/live").as_deref(), Some("https://gaze-pc/live"));
    assert_eq!(at("[fe80::1]:8080", 8443, "/").as_deref(), Some("https://[fe80::1]:8443/"));
    for bad in ["", "evil.com/x", "a@b", "[fe80::1", "[]:80", "x y:80", "[::1]@evil:80", "fe80::1", "gaze:80x", "gaze:"] {
        assert_eq!(at(bad, 8443, "/"), None, "{bad:?}");
    }
    assert_eq!(https_location(None, 8443, &uri("/")), None);
}

/// What is open ends with the access it was opened with, and with nothing else.
#[test]
fn what_is_open_holds_only_as_long_as_its_access() {
    use crate::users::{Role::*, Users};
    let dir = std::env::temp_dir().join(format!("nvr-open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let u = Users::open(&dir);
    u.setup("open-admin", "a good password").unwrap();
    u.create("vera", "another password", Operator, vec!["front".into(), "back".into()]).unwrap();
    let get = Method::GET;
    let session = u.new_session("vera", false);
    let (token_id, token) = u.new_token("vera", "another GAZE").unwrap();
    let ways = || [Way::Session(session.clone()), Way::Token(token.clone())];
    let then = u.session_user(&session).unwrap();
    let holds = |way: &Way, path: &str| still_holds(&u, &dir, way, &get, path, Some(&then));
    let all = ["/live/front/video", "/live/back/audio.mp3", "/live/back/stream.mp4", "/api/cameras/front/talk", "/api/live/ws", "/overview.mjpeg"];
    for w in &ways() {
        assert!(all.iter().all(|p| holds(w, p)));
        assert!(!holds(w, "/live/garage/video"), "never had it");
    }
    // Another camera as well, or one less: a camera's own video goes on while it may be seen. What shows several starts anew.
    u.update("vera", None, Some(vec!["front".into(), "garage".into()]), None, None).unwrap();
    for w in &ways() {
        assert!(holds(w, "/live/front/video") && holds(w, "/live/front/stream.mp4") && holds(w, "/api/cameras/front/talk"));
        assert!(!holds(w, "/live/back/audio.mp3") && !holds(w, "/live/back/stream.mp4"));
        assert!(!holds(w, "/api/live/ws") && !holds(w, "/overview.mjpeg"));
    }
    u.update("vera", None, Some(vec!["front".into(), "back".into()]), None, None).unwrap();
    // A lower role: watching goes on, talking doesn't.
    u.update("vera", Some(Viewer), None, None, None).unwrap();
    assert!(ways().iter().all(|w| holds(w, "/live/front/video") && !holds(w, "/api/cameras/front/talk") && !holds(w, "/api/live/ws")));
    u.update("vera", Some(Operator), None, None, None).unwrap();
    assert!(ways().iter().all(|w| all.iter().all(|p| holds(w, p))));
    // Whether it may name faces, and its own layout, change nothing here.
    u.update("vera", None, None, None, Some(false)).unwrap();
    u.set_layout("vera", "desktop", Default::default()).unwrap();
    assert!(ways().iter().all(|w| all.iter().all(|p| holds(w, p))));
    // Its last day has passed; moved on again, it is let in again.
    u.set_expiry("vera", Some(crate::clock::Utc::now() - crate::clock::Duration::seconds(1))).unwrap();
    assert!(!ways().iter().any(|w| holds(w, "/live/front/video")));
    u.set_expiry("vera", None).unwrap();
    assert!(ways().iter().all(|w| holds(w, "/live/front/video")));
    // Signed out: that sign-in only.
    let second = Way::Session(u.new_session("vera", false));
    u.logout(&session);
    assert!(!holds(&Way::Session(session.clone()), "/live/front/video"));
    assert!(holds(&second, "/live/front/video") && holds(&Way::Token(token.clone()), "/live/front/video"));
    // A new password: every sign-in; its tokens go on (another GAZE may record with one) until they are removed.
    u.update("vera", None, None, Some("a third password"), None).unwrap();
    assert!(!holds(&second, "/live/front/video") && holds(&Way::Token(token.clone()), "/live/front/stream.mp4"));
    u.remove_token("vera", &token_id).unwrap();
    assert!(!holds(&Way::Token(token.clone()), "/live/front/stream.mp4"));
    // Deleted.
    let last = Way::Session(u.new_session("vera", false));
    assert!(holds(&last, "/live/front/video"));
    u.delete("vera").unwrap();
    assert!(!holds(&last, "/live/front/video"));
    // Private links: the overview's key the overview, a camera's its picture; a new key ends them all.
    let (key, front) = (crate::overview::key(&dir, false), crate::overview::camera_key(&dir, "front"));
    let link = |k: &str, path: &str| still_holds(&u, &dir, &Way::Link(k.to_string()), &get, path, None);
    assert!(link(&key, "/overview.mjpeg") && link(&key, "/overview.jpg") && link(&front, "/live/front/stream.mjpeg") && link(&front, "/live/front/frame.jpg"));
    assert!(!link(&key, "/live/front/stream.mjpeg") && !link(&front, "/live/back/stream.mjpeg") && !link(&front, "/overview.mjpeg"));
    assert!(!link(&front, "/live/front/video") && !link(&front, "/live/front/audio.mp3") && !link(&key, "/api/status") && !link("", "/overview.mjpeg"));
    // The key of a camera's stream for other programs crosses the network in the open: it opens nothing else.
    let stream = crate::share::key(&dir, "front");
    assert!(link(&stream, "/live/front/stream.ts") && !link(&stream, "/live/back/stream.ts") && !link(&front, "/live/front/stream.ts"));
    assert!(!link(&stream, "/live/front/stream.mjpeg") && !link(&stream, "/live/front/frame.jpg") && !link(&stream, "/overview.mjpeg"));
    crate::overview::key(&dir, true);
    assert!(!link(&stream, "/live/front/stream.ts"));
    assert!(!link(&key, "/overview.mjpeg") && !link(&front, "/live/front/stream.mjpeg"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every address that goes on until its watcher leaves ends with their access: the moving pictures and the
/// sound in `goes_on`, the WebSockets by asking `Access` themselves. Nothing that ends by itself is cut.
#[test]
fn everything_that_stays_open_watches_its_access() {
    let src = source();
    let route_of = |handler: &str| {
        let at = src.find(&format!("get({handler})")).unwrap_or_else(|| panic!("no route for {handler}"));
        src[..at].rsplit(".route(\"").next().unwrap().split('"').next().unwrap().replace("{i}", "0").replace("{", "").replace("}", "")
    };
    let (mut sockets, mut pictures) = (Vec::new(), Vec::new());
    for chunk in src.split("\nasync fn ").skip(1) {
        let body = &chunk[..chunk.find("\n}\n").unwrap_or(chunk.len())];
        let name = body.split('(').next().unwrap_or_default();
        if body.contains("ws: WebSocketUpgrade") {
            assert!(body.contains("access: Extension<Access>") && (body.contains("access.0.ended()") || body.contains("access.0,")), "{name} doesn't end with its access");
            sockets.push(name);
        } else if body.contains("mjpeg_response(") {
            assert!(goes_on(&route_of(name)), "{name} goes on after its access has ended: add it to goes_on");
            pictures.push(name);
        }
    }
    sockets.sort_unstable();
    pictures.sort_unstable();
    assert_eq!(sockets, ["home_ws", "live_video_ws", "live_ws", "talk_ws"]);
    assert_eq!(pictures, ["live_mjpeg", "overview_mjpeg", "preview_stream"]);
    for (path, on) in [
        (route_of("live_mjpeg"), true),
        (route_of("live_audio"), true),
        (route_of("live_stream_mp4"), true),
        (route_of("live_stream_ts"), true),
        (route_of("live_frame"), false),
        ("/overview.jpg".into(), false),
        ("/api/export".into(), false),
        ("/media/front/rec/front_2026-12-26_04-52-25Z.mp4".into(), false),
        ("/api/cases/7/export".into(), false),
        ("/api/downloads/3/file".into(), false),
        ("/api/hls-file/front/rec/a.mp4".into(), false),
    ] {
        assert_eq!(goes_on(&path), on, "{path}");
    }
}

/// The one camera-access rule: an account limited to some cameras is
/// refused (403) on any other; an unrestricted account and no account
/// (open paths) are not stopped here.
#[test]
fn a_restricted_account_is_refused_on_other_cameras() {
    let user = |cams: &[&str]| -> Viewer {
        let u: crate::users::User = serde_json::from_value(json!({"username": "v", "role": "viewer", "cameras": cams})).unwrap();
        Some(Extension(CurrentUser(Arc::new(u))))
    };
    let restricted = user(&["front"]);
    assert!(camera_denied(&restricted, "front").is_none());
    let denied = camera_denied(&restricted, "garage").expect("other camera refused");
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    // A prefix or a longer name is not the same camera.
    assert!(camera_denied(&restricted, "fron").is_some());
    assert!(camera_denied(&restricted, "front2").is_some());
    assert!(camera_denied(&restricted, "").is_some());
    // No restriction listed: all cameras. Not signed in: decided elsewhere.
    assert!(camera_denied(&user(&[]), "garage").is_none());
    assert!(camera_denied(&None, "garage").is_none());
}

#[test]
fn only_a_proxy_on_this_computer_is_believed_and_its_last_address_counts() {
    let from = |peer: &str, xff: &[&str]| {
        let mut h = HeaderMap::new();
        for v in xff {
            h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        client_ip(format!("{peer}:5000").parse().unwrap(), &h).to_string()
    };
    // No proxy: the connection's own address; the header means nothing.
    assert_eq!(from("203.0.113.9", &["6.6.6.6"]), "203.0.113.9");
    // A proxy on this computer: the address it saw, even if the visitor
    // sent others first (a proxy that adds puts its own at the end).
    assert_eq!(from("127.0.0.1", &["198.51.100.4"]), "198.51.100.4");
    assert_eq!(from("127.0.0.1", &["6.6.6.6, 7.7.7.7, 198.51.100.4"]), "198.51.100.4");
    assert_eq!(from("127.0.0.1", &["6.6.6.6", "198.51.100.4"]), "198.51.100.4");
    // Rubbish falls back to the connection's address.
    assert_eq!(from("127.0.0.1", &["not-an-address"]), "127.0.0.1");
}

#[test]
fn a_segment_in_deep_storage_is_read_from_there() {
    let seg = |kind: &'static str, archived: bool| library::Segment {
        start: Local::now(),
        end: Local::now(),
        url: "media/c/rec/a.mp4".into(),
        name: "a.mp4".into(),
        kind,
        stream: "main",
        archived,
    };
    let local = PathBuf::from("/data/recordings/Front");
    let deep = PathBuf::from("/nas/cameras/Front");
    storage::set_archive(&local, Some(deep.clone()));
    // Footage still on the local disk, and a timeline copy: where they always were.
    assert_eq!(segment_path(&local, &seg("recording", false)), local.join("a.mp4"));
    assert_eq!(segment_path(&local, &seg("sub", false)), storage::timeline_dir(&local).join("a.mp4"));
    // Footage that moved: the deep folder (this was the bug: the local folder was used).
    assert_eq!(segment_path(&local, &seg("recording", true)), deep.join("a.mp4"));
    // A camera with no deep folder registered: nothing to redirect to.
    let other = PathBuf::from("/data/recordings/Other");
    assert_eq!(segment_path(&other, &seg("recording", true)), other.join("a.mp4"));
    storage::set_archive(&local, None);
}

#[test]
fn a_limited_account_sees_only_its_cameras_on_the_plan() {
    use crate::plan::{Link, Plan, PlanCamera};
    let cam = |id: &str| PlanCamera { id: id.into(), x: 0.5, y: 0.5, rotation_deg: 0.0, fov_deg: 90.0, range_m: 15.0, calib: None, size: 1.0 };
    let link = |a: &str, b: &str| Link { a: a.into(), b: b.into(), travel_seconds: None };
    let plan = Plan { cameras: vec![cam("front"), cam("back"), cam("gate")], links: vec![link("front", "back"), link("back", "gate")], ..Default::default() };
    let all = restrict_plan(plan.clone(), None);
    assert_eq!((all.cameras.len(), all.links.len()), (3, 2));
    let two = restrict_plan(plan.clone(), Some(vec!["front".into(), "back".into()]));
    assert_eq!(two.cameras.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["front", "back"]);
    assert_eq!(two.links.len(), 1, "a link to a camera they can't see is dropped");
    let one = restrict_plan(plan.clone(), Some(vec!["gate".into()]));
    assert_eq!((one.cameras.len(), one.links.len()), (1, 0));
    // The settings travel with it (they hold no camera data); the picture is shared.
    assert_eq!(one.tuning, plan.tuning);
}

#[test]
fn viewers_can_load_previews_but_not_settings() {
    use crate::users::Role::*;
    let post = Method::POST;
    assert!(!allowed(Viewer, &post, "/api/settings"));
    // Only an administrator may restart GAZE (recording stops while it does).
    assert!(allowed(Admin, &post, "/api/restart"));
    assert!(!allowed(Operator, &post, "/api/restart"));
    assert!(!allowed(Viewer, &post, "/api/restart"));
    assert!(!allowed(Operator, &Method::GET, "/api/cameras"));
    assert!(!allowed(Operator, &Method::POST, "/api/cameras/a/copy"));
    assert!(!allowed(Viewer, &Method::POST, "/api/cameras/a/copy"));
    // Only administrators delete footage.
    let del = Method::DELETE;
    assert!(!allowed(Operator, &del, "/api/cameras/front/events/ev-1"));
    assert!(!allowed(Operator, &del, "/api/cameras/front/recordings/a.mp4"));
    assert!(allowed(Admin, &del, "/api/cameras/front/events/ev-1"));
    assert!(allowed(Operator, &post, "/api/cameras/front/ptz/stop"));
}

/// Keys for other programs: made by administrators, and one for Home Assistant opens only what it needs.
#[test]
fn a_token_for_home_assistant_is_good_for_nothing_else() {
    use crate::users::{Role::*, Users};
    let (get, post, delete) = (Method::GET, Method::POST, Method::DELETE);
    assert!(allowed(Admin, &post, "/api/auth/tokens") && !allowed(Operator, &post, "/api/auth/tokens") && !allowed(Viewer, &post, "/api/auth/tokens"));
    assert!(allowed(Viewer, &delete, "/api/auth/tokens/x") && allowed(Viewer, &post, "/api/auth/notifier"), "their own ones are theirs to remove");
    assert!(allowed(Admin, &post, "/api/desktop-shortcut") && !allowed(Operator, &post, "/api/desktop-shortcut"));
    assert!(allowed(Admin, &get, "/api/home/ws") && !allowed(Operator, &get, "/api/home/ws") && !allowed(Viewer, &get, "/api/home/ws"));
    let dir = std::env::temp_dir().join(format!("nvr-home-token-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let u = Users::open(&dir);
    u.setup("home-admin", "a good password").unwrap();
    let (_, home) = u.make_token("home-admin", "Home Assistant", true).unwrap();
    let (_, full) = u.make_token("home-admin", "script", false).unwrap();
    let u = Users::open(&dir); // (Kept across a restart.)
    let may = |t: &str, m: &Method, p: &str| {
        let user = u.token_user(t).unwrap();
        still_holds(&u, &dir, &Way::Token(t.to_string()), m, p, Some(&user))
    };
    for p in [
        "/api/home/ws",
        "/api/live/boxes",
        "/api/status",
        "/api/streams",
        "/api/recordings",
        "/overview.jpg",
        "/overview.mjpeg",
        "/live/front/frame.jpg",
        "/media/front/events/a.jpg",
        "/media/front/play/rec/a.mp4",
        "/media/front/alert/a1",
    ] {
        assert!(may(&home, &get, p), "{p}");
    }
    for (m, p) in [
        (&get, "/api/settings"),
        (&get, "/api/users"),
        (&get, "/api/logs"),
        (&post, "/api/auth/tokens"),
        (&delete, "/api/recordings"),
        (&post, "/api/status"),
        (&delete, "/media/front/events/a.jpg"),
        (&get, "/live/front/audio.mp3"),
    ] {
        assert!(!may(&home, m, p) && may(&full, m, p), "{p}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_desktop_shortcut_is_made_here_for_this_computer_only() {
    let own = if_addrs::get_if_addrs().unwrap().into_iter().map(|i| i.ip()).chain(["127.0.0.1".parse().unwrap(), "::ffff:127.0.0.1".parse().unwrap()]);
    assert!(own.into_iter().all(this_computer));
    assert!(!this_computer("203.0.113.9".parse().unwrap()));
}
