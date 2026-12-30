# Connecting Google Drive and OneDrive (one-time app registration)

Settings → Backup → **Google Drive** / **OneDrive** back up straight to the
account (`src/cloudlink.rs`): the person presses **Connect**, GAZE shows a
short code, and they enter it at google.com/device or
microsoft.com/devicelogin on any phone or computer. Nothing to install.

The same steps are shown on the page (Settings → Backup → choose the
service → *First time: set up …*), with links straight to each console
page; keep the two in step.

Google and Microsoft only let a *registered app* do this. Whoever ships GAZE
registers it once (about 15 minutes each, free) and either:

* puts the IDs in `src/cloudlink.rs` (`GOOGLE_APP_ID`, `GOOGLE_APP_SECRET`,
  `ONEDRIVE_APP_ID`) so every copy of GAZE has them, or
* pastes them into Settings → Backup → *App IDs* on one GAZE.

The "secret" of this kind of Google app is not secret (Google says so for
apps installed on people's computers): it may ship inside GAZE.

## Google Drive

1. Go to <https://console.cloud.google.com/>, create a project ("GAZE").
2. **APIs & Services → Library**: enable **Google Drive API**.
3. **APIs & Services → OAuth consent screen** (Google Auth Platform):
   * User type **External**; app name **GAZE**, your email as support and
     developer contact.
   * **Data access / Scopes**: add `.../auth/drive.file` (and `openid`,
     `email`). `drive.file` only lets GAZE see files it made itself.
   * **Audience**: while the app is in *Testing*, add the Google accounts that
     may connect (up to 100) under *Test users*. Press **Publish app** to let
     anyone connect; `drive.file` is not a restricted scope, so publishing
     needs only Google's brand check, not a security review. Until then
     people see "Google hasn't verified this app" and must press
     *Continue*. **Publish it**: while an External app is in *Testing*,
     Google ends its sign-ins after 7 days and backups would stop.
   * When connecting, Google may list the Drive permission as a **tick box**
     on its consent page. Left unticked, the sign-in works but every Drive
     call fails with "insufficient authentication scopes"; GAZE now refuses
     such a sign-in (`cloudlink::has_drive`) and says to connect again with
     the box ticked.
4. **APIs & Services → Credentials → Create credentials → OAuth client ID**,
   application type **TVs and Limited Input devices**, name "GAZE".
5. Copy the **Client ID** and **Client secret**.

## OneDrive

1. Go to <https://entra.microsoft.com/> (or portal.azure.com) → **App
   registrations → New registration**.
2. Name **GAZE**. Supported account types: **Accounts in any organizational
   directory and personal Microsoft accounts**. No redirect URI.
3. **Authentication → Advanced settings → Allow public client flows: Yes**
   (this is the sign-in-with-a-code flow). Save.
4. **API permissions → Add → Microsoft Graph → Delegated**:
   `Files.ReadWrite.AppFolder`, `User.Read`, `offline_access`.
5. Copy the **Application (client) ID** from Overview.

The app's name is the folder's name: backups go to *OneDrive › Apps › GAZE*.

## What GAZE keeps

The account's sign-in (a refresh token) in the settings file, sealed like
every password (`secrets.rs`, field `token`), never sent to the page.
**Disconnect** forgets it. In the account GAZE only ever deletes copies it
made itself: those older than *keep for*, the oldest when it is to make room
(both off until switched on), and a shared video after 24 hours.
