//! Export and import of the whole setup: settings, accounts, people, what was taught and, if wanted, the Evidence
//! Locker.

use super::*;

/// What the Evidence Locker holds, for the backup page (admin only: /api/config/).
pub(super) async fn locker_size() -> Response {
    let (cases, items, bytes) = tokio::task::spawn_blocking(crate::cases::stats).await.unwrap_or_default();
    Json(json!({ "cases": cases, "items": items, "bytes": bytes })).into_response()
}

/// A file that is deleted once it has been sent (or the connection ends).
struct TempDownload {
    stream: Option<tokio_util::io::ReaderStream<tokio::fs::File>>,
    path: PathBuf,
}

impl futures_util::Stream for TempDownload {
    type Item = std::io::Result<Bytes>;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        match self.stream.as_mut() {
            Some(s) => std::pin::Pin::new(s).poll_next(cx),
            None => std::task::Poll::Ready(None),
        }
    }
}

impl Drop for TempDownload {
    fn drop(&mut self) {
        self.stream = None; // closed first (Windows can't delete an open file)
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Send a file made for this download, then delete it.
pub(super) async fn send_made(path: PathBuf, name: String) -> Response {
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => return bad(e.into()),
    };
    let len = file.metadata().await.map_or(0, |x| x.len());
    let body = Body::from_stream(TempDownload { stream: Some(tokio_util::io::ReaderStream::new(file)), path });
    (
        [
            (header::CONTENT_TYPE, if name.ends_with(".zip") { "application/zip" } else { "application/octet-stream" }.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CONTENT_LENGTH, len.to_string()),
        ],
        body,
    )
        .into_response()
}

#[derive(Deserialize)]
pub(super) struct ExportCfgQuery {
    /// The password of the account asking (admin): a backup holds the
    /// whole setup, and is locked with it.
    #[serde(default)]
    password: String,
    #[serde(default)]
    passwords: bool,
    /// What goes in (all by default).
    #[serde(default = "yes")]
    settings: bool,
    #[serde(default = "yes")]
    users: bool,
    /// People & vehicles: names, plates, photos and everything GAZE has
    /// learned about them (faceprints, corrections).
    #[serde(default = "yes")]
    people: bool,
    /// What GAZE has learned along the way: which alerts have been viewed.
    #[serde(default = "yes")]
    learned: bool,
    /// Learned states (garage door open / shut…) with their example pictures.
    #[serde(default = "yes")]
    states: bool,
    /// The Evidence Locker: every case with its notes, videos and pictures.
    /// Off by default (it can be many gigabytes).
    #[serde(default)]
    locker: bool,
}

/// Backup format (manifest.json in the .zip). Version 1 (before 0.6.89)
/// had no manifest. Every version reads every older backup; an older GAZE
/// reading a newer backup ignores the settings it doesn't know. Since
/// 1.0.73 the .zip is inside a file locked with a password (`locked.rs`).
const BACKUP_FORMAT: u32 = 2;

/// Download the whole setup as one backup file: settings, cameras
/// and profiles (settings.toml), users with their layouts (users.json), and
/// people & vehicles with their photos (known.json, known/). Without
/// `passwords`, every password, key and token is left out. The file is a
/// .zip locked with the password of the account asking: nobody can open it
/// without. It is locked as it is written, never on the drive unlocked.
pub(super) async fn export_config(State(m): App, user: Viewer, ConnectInfo(addr): ConnectInfo<SocketAddr>, Json(q): Json<ExportCfgQuery>) -> Response {
    // The administrator's own password again (a signed-in browser left
    // open isn't enough to take the whole setup away).
    let name = who(&user).0;
    if !name.is_empty() {
        let (m2, pw, from) = (m.clone(), q.password.clone(), addr.ip().to_string());
        let ok = check_password_blocking(move || m2.users.check(&name, &pw, &from)).await;
        if !matches!(ok, Some(Ok(_))) {
            return err(StatusCode::FORBIDDEN, "that password isn't right — enter your own (administrator) password to export");
        }
    }
    if q.password.is_empty() {
        return err(StatusCode::BAD_REQUEST, "enter a password: the backup is locked with it");
    }
    let mut cfg = m.config();
    if !q.passwords {
        cfg.remove_secrets();
    }
    // Written to a file (the Evidence Locker can be many gigabytes), then sent.
    let tmp = m.data_dir.join("tmp").join(format!("backup-{}.gaze", Local::now().format("%Y%m%d%H%M%S%3f")));
    let (m2, tmp2) = (m.clone(), tmp.clone());
    let res = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let _ = std::fs::create_dir_all(tmp2.parent().unwrap_or(std::path::Path::new(".")));
        let mut z = zip::ZipWriter::new_stream(crate::locked::Locker::new(std::io::BufWriter::new(std::fs::File::create(&tmp2)?), &q.password)?);
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut parts = Vec::new();
        if q.settings {
            z.start_file("settings.toml", opt)?;
            z.write_all(cfg.to_toml()?.as_bytes())?;
            parts.push("settings");
        }
        if q.users {
            z.start_file("users.json", opt)?;
            z.write_all(&m2.users.export(q.passwords))?;
            parts.push("users");
        }
        if q.people {
            let (known, photos) = m2.known.export();
            z.start_file("known.json", opt)?;
            z.write_all(&known)?;
            // Photos are JPEGs already: stored as they are.
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
            for (name, b) in photos {
                z.start_file(name, stored)?;
                z.write_all(&b)?;
            }
            parts.push("people");
        }
        if q.states {
            let (states, pictures) = m2.states.export();
            z.start_file("states.json", opt)?;
            z.write_all(&states)?;
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, b) in pictures {
                z.start_file(name, stored)?;
                z.write_all(&b)?;
            }
            let (things, pictures) = m2.things.export();
            z.start_file("things.json", opt)?;
            z.write_all(&things)?;
            for (name, b) in pictures {
                z.start_file(name, stored)?;
                z.write_all(&b)?;
            }
            parts.push("states");
        }
        if q.learned {
            // Which alerts were looked at.
            if let Ok(b) = std::fs::read(m2.data_dir.join("alerts-seen.json")) {
                z.start_file("data/alerts-seen.json", opt)?;
                z.write_all(&b)?;
            }
            parts.push("learned");
        }
        if q.locker {
            // Videos and pictures are compressed already: stored as they are.
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
            let (cases, files, _) = crate::cases::backup_files();
            z.start_file("locker/cases.json", opt)?;
            z.write_all(&serde_json::to_vec_pretty(&cases)?)?;
            for (name, path) in files {
                z.start_file(name, stored)?;
                std::io::copy(&mut std::fs::File::open(path)?, &mut z)?;
            }
            parts.push("locker");
        }
        z.start_file("manifest.json", opt)?;
        z.write_all(
            serde_json::to_string_pretty(&json!({
                "gaze_backup": BACKUP_FORMAT,
                "gaze_version": env!("CARGO_PKG_VERSION"),
                "made": Local::now().to_rfc3339(),
                "contains": parts,
                "passwords": q.passwords,
            }))?
            .as_bytes(),
        )?;
        z.finish()?.into_inner().finish()?;
        anyhow::Ok(())
    })
    .await;
    let res = match res {
        Ok(r) => r,
        Err(e) => Err(anyhow::anyhow!("{e}")),
    };
    match res {
        Ok(()) => send_made(tmp, format!("gaze-backup-{}.gaze", Local::now().format("%Y-%m-%d"))).await,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            bad(e)
        }
    }
}

pub(super) fn yes() -> bool {
    true
}

#[derive(Deserialize)]
pub(super) struct ImportQuery {
    #[serde(default = "yes")]
    keep_login: bool,
}

/// A password sent in a header (as base64 of UTF-8).
fn header_password(headers: &HeaderMap, name: &str) -> Option<String> {
    let b = base64::engine::general_purpose::STANDARD.decode(headers.get(name)?).ok()?;
    String::from_utf8(b).ok()
}

#[derive(Deserialize)]
pub(super) struct ImportCheck {
    /// The first bytes of the file (base64; `locked::HEAD` of them say enough).
    head: String,
    password: String,
}

/// Before a backup is sent (it can be many gigabytes): is it locked, and is this its password? (Admin only: /api/config/.)
pub(super) async fn import_check(Json(q): Json<ImportCheck>) -> Response {
    let head = base64::engine::general_purpose::STANDARD.decode(&q.head).unwrap_or_default();
    if !crate::locked::is_locked(&head) {
        return Json(json!({ "locked": false, "opens": true })).into_response();
    }
    match check_password_blocking(move || crate::locked::opens(&head, &q.password)).await {
        Some(Ok(opens)) => Json(json!({ "locked": true, "opens": opens })).into_response(),
        Some(Err(e)) => bad(e),
        None => bad(anyhow::anyhow!("the password couldn't be checked")),
    }
}

/// Restore a backup: the locked file from Export, the .zip of a GAZE before 1.0.73, or an older settings-only .toml.
/// A locked one needs the password it was made with: in a header of its own, else the administrator's is tried.
/// Passwords the backup left out are kept from the settings in use. It can bring accounts along, so it needs the
/// administrator's password too (in a header, as base64 of UTF-8: the body is the file).
pub(super) async fn import_config(State(m): App, Query(q): Query<ImportQuery>, admin: Admin, body: Body) -> Response {
    let given = header_password(&admin.headers, "x-gaze-password").unwrap_or_default();
    if let Err(res) = admin.password_again(&m, &given).await {
        // (Taken to its end: a browser still sending doesn't show the answer.)
        let mut rest = body.into_data_stream();
        while let Some(Ok(_)) = futures_util::StreamExt::next(&mut rest).await {}
        return res;
    }
    // The upload goes to a file first (a backup with an Evidence Locker can be
    // many gigabytes), and is read from there.
    let tmp = m.data_dir.join("tmp").join(format!("import-{}.zip", Local::now().format("%Y%m%d%H%M%S%3f")));
    let unlock = header_password(&admin.headers, "x-gaze-file-password").unwrap_or(given);
    let me = q.keep_login.then(|| admin.name.clone());
    let res = import_config_inner(&m, q, me, body, &tmp, unlock).await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(unlocked(&tmp));
    match res {
        Ok((n, restart, what)) => Json(json!({ "ok": true, "cameras": n, "restart_required": restart, "message": format!("Imported {what}.") })).into_response(),
        Err(e) => bad(e),
    }
}

/// Where a locked upload is unlocked to.
fn unlocked(tmp: &std::path::Path) -> PathBuf {
    tmp.with_extension("unlocked.zip")
}

/// The upload itself, or, when it is locked, what is in it (unlocked beside it, in GAZE's own data folder; the
/// upload is deleted, so that a big one isn't there twice for long).
fn unlock_upload(tmp: &std::path::Path, password: &str) -> anyhow::Result<PathBuf> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(tmp)?.take(crate::locked::HEAD as u64).read_to_end(&mut head)?;
    if !crate::locked::is_locked(&head) {
        return Ok(tmp.to_path_buf());
    }
    let to = unlocked(tmp);
    crate::locked::unlock(std::io::BufReader::new(std::fs::File::open(tmp)?), password, std::io::BufWriter::new(std::fs::File::create(&to)?))?;
    std::fs::remove_file(tmp)?;
    Ok(to)
}

/// Put the Evidence Locker of a backup (`locker/…`) back: cases already here
/// are left as they are (evidence is never overwritten). Returns what was
/// added and skipped.
fn import_locker(zip_path: &std::path::Path) -> anyhow::Result<Option<(usize, usize)>> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip_path)?)?;
    let cases: Vec<crate::cases::Case> = {
        let Ok(f) = z.by_name("locker/cases.json") else { return Ok(None) };
        let mut b = Vec::new();
        f.take(64 * 1024 * 1024).read_to_end(&mut b)?;
        serde_json::from_slice(&b)?
    };
    let (mut added, mut skipped) = (0, 0);
    for c in cases {
        let id = c.id.clone();
        let wanted: Vec<String> = c.items.iter().flat_map(|i| [i.video.clone(), i.picture.clone()]).flatten().collect();
        let Some(dir) = crate::cases::import_case(c)? else {
            skipped += 1;
            continue;
        };
        for name in wanted {
            // Only the files the case's items name, never a path.
            if !crate::cases::plain_file_name(&name) {
                continue;
            }
            if let Ok(mut f) = z.by_name(&format!("locker/{id}/{name}")) {
                std::io::copy(&mut f, &mut std::fs::File::create(dir.join(&name))?)?;
            }
        }
        added += 1;
    }
    Ok(Some((added, skipped)))
}

/// `me`: the account that signs in as before ("Keep this NVR's login").
async fn import_config_inner(m: &Arc<Manager>, q: ImportQuery, me: Option<String>, body: Body, tmp: &std::path::Path, password: String) -> anyhow::Result<(usize, bool, String)> {
    save_upload(body, tmp, u64::MAX).await?;
    let up = tmp.to_path_buf();
    let tmp = check_password_blocking(move || unlock_upload(&up, &password)).await.ok_or_else(|| anyhow::anyhow!("the backup couldn't be opened"))??;

    async {
        // Every file in the backup except the locker's (at most 500 MB unpacked).
        let tp = tmp.clone();
        let (is_zip, files, plain) = tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut head = [0u8; 2];
            let n = std::fs::File::open(&tp)?.read(&mut head)?;
            let is_zip = n == 2 && &head == b"PK";
            let mut files: HashMap<String, Vec<u8>> = HashMap::new();
            let mut plain = Vec::new();
            if is_zip {
                let mut z = zip::ZipArchive::new(std::fs::File::open(&tp)?)?;
                let mut total = 0u64;
                for i in 0..z.len() {
                    let f = z.by_index(i)?;
                    if !f.is_file() {
                        continue;
                    }
                    let name = f.name()?.to_string();
                    if name.starts_with("locker/") {
                        continue;
                    }
                    let mut b = Vec::new();
                    f.take(500 * 1024 * 1024 - total).read_to_end(&mut b)?;
                    total += b.len() as u64;
                    anyhow::ensure!(total < 500 * 1024 * 1024, "the backup is too big");
                    files.insert(name, b);
                }
            } else {
                std::fs::File::open(&tp)?.take(64 * 1024 * 1024).read_to_end(&mut plain)?;
            }
            anyhow::Ok((is_zip, files, plain))
        })
        .await??;
        let body = plain;
        let read = |name: &str| files.get(name).cloned();
        let manifest: Option<serde_json::Value> = read("manifest.json").and_then(|b| serde_json::from_slice(&b).ok());
        let text = match read("settings.toml") {
            Some(b) => Some(String::from_utf8(b)?),
            None if manifest.is_some() => None,
            None if is_zip => anyhow::bail!("this .zip isn't a GAZE backup (no settings.toml in it)"),
            None => Some(String::from_utf8(body.clone()).map_err(|_| anyhow::anyhow!("choose the backup file made by Export (.gaze, or .zip or .toml from an older GAZE)"))?),
        };
        let users = read("users.json");
        let known = read("known.json");
        let states = read("states.json");
        let mut parts = Vec::new();
        let (mut n, mut restart) = (0, false);
        if let Some(text) = text {
            // Settings from a newer GAZE: what this version doesn't know is left out.
            let (mut cfg, _) = Config::from_toml(&text)?;
            cfg.keep_secrets_from(&m.config());
            n = cfg.cameras.len();
            restart = m.import(cfg, q.keep_login).await?;
            parts.push(format!("{n} camera(s) and all settings"));
        }
        if let Some(v) = manifest.as_ref().and_then(|m| m["gaze_version"].as_str())
            && v != env!("CARGO_PKG_VERSION")
        {
            tracing::info!("importing a backup made by GAZE {v}");
        }
        if let Some(u) = users {
            let (got, skipped) = m.users.import(&u, me.as_deref())?;
            parts.push(format!("{got} user(s) with their layouts"));
            if skipped > 0 {
                parts.push(format!("{skipped} new user(s) skipped — the backup has no passwords; add them in Settings → Users"));
            }
        }
        if let Some(k) = known {
            let got = m.known.import(&k, |id, p| read(&format!("known/{id}/{p}")))?;
            parts.push(format!("{got} people & vehicles"));
        }
        if let Some(st) = states {
            let got = m.states.import(&st, |id, f| read(&format!("states/{id}/{f}")))?;
            parts.push(format!("{got} learned state(s)"));
        }
        if let Some(t) = read("things.json") {
            let got = m.things.import(&t, |id, f| read(&format!("things/{id}/{f}")))?;
            if got > 0 {
                parts.push(format!("{got} kind(s) of your own things"));
            }
        }
        // Which alerts have been viewed (read again when GAZE restarts).
        if let Some(b) = read("data/alerts-seen.json")
            && serde_json::from_slice::<serde_json::Value>(&b).is_ok()
        {
            std::fs::write(m.data_dir.join("alerts-seen.json"), b)?;
            restart = true;
            parts.push("which alerts were viewed".to_string());
        }
        if is_zip {
            let tp = tmp.clone();
            if let Some((added, skipped)) = tokio::task::spawn_blocking(move || import_locker(&tp)).await?? {
                parts.push(format!("{added} Evidence Locker case(s){}", if skipped > 0 { format!(" ({skipped} already here, left as they are)") } else { String::new() }));
            }
        }
        anyhow::Ok((n, restart, parts.join(", ")))
    }
    .await
}
