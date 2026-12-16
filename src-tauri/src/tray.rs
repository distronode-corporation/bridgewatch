// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The tray icon and its menu.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use bridgewatch_core::client::github;
use bridgewatch_core::config::{Config, ProjectRef, Provider};
use bridgewatch_core::poll::PollNow;
use bridgewatch_core::verdict::WatchView;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;
use crate::windows;

/// The tray's id. `TrayIconBuilder::with_id` fixes it so `tray_by_id` can find
/// the same icon again to swap its image every tick.
pub const TRAY_ID: &str = "bridgewatch";

/// The tooltip's product name, on the platforms that have a tooltip.
///
/// ⛔ `TrayIconBuilder::title` is NOT the way to name the tray, on either
/// desktop we ship. Read at the versions in Cargo.lock (tauri 2.11.5
/// `src/tray/mod.rs`, tray-icon 0.24.2): the macOS backend implements it as
/// `NSStatusBarButton::setTitle` (`platform_impl/macos/mod.rs`) and the GTK
/// backend as `AppIndicator::set_label` (`platform_impl/gtk/mod.rs`). Both draw
/// the string as TEXT beside the icon, in the menu bar and in the panel, and
/// bridgewatch's presence there is an icon and nothing else.
///
/// ⚠ So the Linux tray still reports the binary name, `bridgewatch-app`, as
/// its StatusNotifierItem `Title` (seen over D-Bus and in shells that show it).
/// That property defaults to `g_get_application_name()`; `libappindicator`
/// exposes `set_title` and tray-icon never calls it, so it cannot be set
/// through Tauri 2. The route that would work is `glib::set_application_name`
/// before Tauri starts, which means a direct dependency on the archived
/// gtk-rs 0.18 `glib`. Not taken for a string most desktops never display.
/// `tooltip` is documented "**Linux:** Unsupported", so Linux gets neither.
#[cfg(not(target_os = "linux"))]
const TRAY_LABEL: &str = "bridgewatch";

/// The items whose state changes after the menu is built, and the pause state
/// the menu was last drawn for.
struct LiveItems {
    autostart: CheckMenuItem<tauri::Wry>,
    // Linux rebuilds the menu instead of changing these (see `apply_pause`).
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pause: Submenu<tauri::Wry>,
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    resume: MenuItem<tauri::Wry>,
    paused: bool,
}

/// The current menu's [`LiveItems`]: the "Launch at login" checkbox, the
/// "Pause notifications" submenu and its Resume item.
///
/// ⛔ `TrayIcon` has no `menu()` getter in Tauri 2 — only `set_menu` — so the
/// only way to flip a checkbox after the menu is built is to have kept the item
/// itself. Without this the checkbox would show what was ASKED for rather than
/// what the OS did, which on a failed `enable()` is a lie.
///
/// ⛔ Touched on the MAIN thread only ([`sync_pause`], [`sync_autostart_check`]).
/// A menu call made off it blocks until the main thread runs it, so a worker
/// holding this lock across one while the main thread waits for the lock would
/// hang both.
static LIVE: Mutex<Option<LiveItems>> = Mutex::new(None);

const ID_SHOW: &str = "show";
const ID_PIPELINES: &str = "pipelines";
const ID_REFRESH: &str = "refresh";
const ID_RELOAD: &str = "reload";
const ID_OPEN_CONFIG: &str = "open-config";
const ID_OPEN_LOGS: &str = "open-logs";
const ID_SETTINGS: &str = "settings";
const ID_WIZARD: &str = "wizard";
const ID_AUTOSTART: &str = "autostart";
const ID_PAUSE_HOUR: &str = "pause-hour";
const ID_PAUSE_UNTIL_RESUMED: &str = "pause-until-resumed";
const ID_RESUME: &str = "resume-notifications";

/// The submenu's label, paused or not.
fn pause_label(paused: bool) -> &'static str {
    if paused {
        "Notifications paused"
    } else {
        "Pause notifications"
    }
}
const ID_QUIT: &str = "quit";

/// Where this process's tray image files go on Linux, or `None` elsewhere.
///
/// ⛔ Linux's AppIndicator takes an icon as a FILE PATH, so `tray-icon` writes
/// every image it is handed to disk, by default into a directory shared by
/// every app using the crate. It deletes the previous file on each swap and the
/// current one when the tray is dropped, but a process that is killed (logout,
/// `kill`, a crash) never drops it, and those files stayed forever. So each run
/// gets a directory of its own, named for its pid, which [`remove_icon_dir`]
/// deletes on exit and the next start sweeps if the owner is gone.
pub fn icon_dir() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join("bridgewatch");
    sweep_icon_dirs(&base, |pid| {
        Path::new("/proc").join(pid.to_string()).exists()
    });
    Some(icon_dir_for(&base, std::process::id()))
}

fn icon_dir_for(base: &Path, pid: u32) -> PathBuf {
    base.join(format!("tray-{pid}"))
}

/// Remove every `tray-<pid>` directory under `base` whose process is gone.
fn sweep_icon_dirs(base: &Path, alive: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("tray-"))
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != std::process::id() && !alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Drop the tray (which deletes its current image file) and remove this
/// process's icon directory. Called on exit.
pub fn remove_icon_dir(app: &AppHandle) {
    let _ = app.remove_tray_by_id(TRAY_ID);
    if let Some(dir) = ICON_DIR.get() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The directory [`build`] handed to the tray, for [`remove_icon_dir`].
static ICON_DIR: OnceLock<PathBuf> = OnceLock::new();

/// The tray menu, drawn for a pause state, and the items that change later.
fn build_menu(app: &AppHandle, paused: bool) -> tauri::Result<(Menu<tauri::Wry>, LiveItems)> {
    let launch_at_login = app.autolaunch().is_enabled().unwrap_or(false);

    // ⛔ "Show status" is first because Linux is the platform that needs it.
    // Most AppIndicator implementations deliver NO left-click event at all —
    // the shell opens the menu instead — so on those desktops this item is the
    // only way to reach the popover. It is present on macOS too rather than
    // conditionally compiled: one harmless item is cheaper than two menus.
    let show = MenuItem::with_id(app, ID_SHOW, "Show status", true, None::<&str>)?;
    let pipelines =
        MenuItem::with_id(app, ID_PIPELINES, "Open pipelines page", true, None::<&str>)?;
    let refresh = MenuItem::with_id(app, ID_REFRESH, "Refresh now", true, None::<&str>)?;
    let pause_hour = MenuItem::with_id(app, ID_PAUSE_HOUR, "For 1 hour", true, None::<&str>)?;
    let pause_until = MenuItem::with_id(
        app,
        ID_PAUSE_UNTIL_RESUMED,
        "Until resumed",
        true,
        None::<&str>,
    )?;
    let resume = MenuItem::with_id(app, ID_RESUME, "Resume", paused, None::<&str>)?;
    let pause = Submenu::with_items(
        app,
        pause_label(paused),
        true,
        &[
            &pause_hour,
            &pause_until,
            &PredefinedMenuItem::separator(app)?,
            &resume,
        ],
    )?;
    let reload = MenuItem::with_id(app, ID_RELOAD, "Reload config", true, None::<&str>)?;
    let open_config =
        MenuItem::with_id(app, ID_OPEN_CONFIG, "Open config file", true, None::<&str>)?;
    let open_logs = MenuItem::with_id(app, ID_OPEN_LOGS, "Open log folder", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, ID_SETTINGS, "Settings…", true, None::<&str>)?;
    let wizard = MenuItem::with_id(app, ID_WIZARD, "Setup wizard…", true, None::<&str>)?;
    let autostart = CheckMenuItem::with_id(
        app,
        ID_AUTOSTART,
        "Launch at login",
        true,
        launch_at_login,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, ID_QUIT, "Quit bridgewatch", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &show,
            &pipelines,
            &refresh,
            &pause,
            &PredefinedMenuItem::separator(app)?,
            &reload,
            &open_config,
            &open_logs,
            &settings,
            &wizard,
            &PredefinedMenuItem::separator(app)?,
            &autostart,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    Ok((
        menu,
        LiveItems {
            autostart,
            pause,
            resume,
            paused,
        },
    ))
}

/// Whether notifications are paused now.
fn paused_now(app: &AppHandle) -> bool {
    app.state::<Arc<AppState>>()
        .with_quiet(|q| q.current(jiff::Timestamp::now()).is_some())
}

/// Build the tray icon, its menu and its event handlers.
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let (menu, live) = build_menu(app, paused_now(app))?;

    // Through `drawable_for`, like every later swap: the tray is never built
    // without an image (a status item with none is invisible).
    let initial = crate::icons::drawable_for(
        &app.state::<Arc<AppState>>()
            .config()
            .map(|c| c.icon)
            .unwrap_or_default(),
        bridgewatch_core::verdict::IconState::Unknown,
    );

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        // Without this macOS opens the menu on a left click too, and the
        // popover can never be toggled.
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| on_menu(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            // This must run for EVERY event, not just clicks: it is how the
            // positioner learns where the tray icon is, and a popover placed
            // without it lands in the middle of the screen.
            tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                windows::toggle_popover(tray.app_handle());
            }
        });

    // See [`TRAY_LABEL`]: a tooltip where the platform has one, and never a
    // title, which both desktops draw as text beside the icon.
    #[cfg(not(target_os = "linux"))]
    {
        builder = builder.tooltip(TRAY_LABEL);
    }

    // The template flag goes in with the image (see `TraySink::put`).
    builder = if initial.template {
        builder.icon_templated(initial.image)
    } else {
        builder.icon(initial.image)
    };
    if let Some(dir) = icon_dir() {
        builder = builder.temp_dir_path(&dir);
        let _ = ICON_DIR.set(dir);
    }

    builder.build(app)?;
    *LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(live);
    Ok(())
}

/// Reflect the notification pause in the menu: the submenu's label says
/// whether notifications are paused, and Resume is offered only then.
///
/// Called on every poller tick (a timed pause that ran out), so it does
/// nothing unless the state changed. Runs on the main thread: see [`LIVE`].
pub fn sync_pause(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || apply_pause(&handle, paused_now(&handle)));
}

fn apply_pause(app: &AppHandle, paused: bool) {
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(items) = live.as_mut() else { return };
    if items.paused == paused {
        return;
    }
    // ⛔ Linux: `Submenu::set_text` changes the GTK item's label and never
    // reaches the menu the tray host reads. libappindicator exports the GTK
    // menu over dbusmenu, and a renamed submenu item kept its old "label" there
    // (read back with `GetGroupProperties`), so a paused tray still offered
    // "Pause notifications". A NEW menu is exported whole, so the menu is
    // rebuilt for the new state and handed to the tray instead.
    #[cfg(target_os = "linux")]
    {
        let Some(tray) = app.tray_by_id(TRAY_ID) else {
            return;
        };
        match build_menu(app, paused) {
            Ok((menu, fresh)) => match tray.set_menu(Some(menu)) {
                Ok(()) => *items = fresh,
                Err(e) => tracing::warn!(error = %e, "could not replace the tray menu"),
            },
            Err(e) => tracing::warn!(error = %e, "could not rebuild the tray menu"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        let _ = items.pause.set_text(pause_label(paused));
        let _ = items.resume.set_enabled(paused);
        items.paused = paused;
    }
}

/// Reflect the OS's idea of the login item back into the menu's checkbox.
///
/// Called after the checkbox is toggled, because `enable()` can fail — a
/// LaunchAgent directory that is not writable, for one — and a checkbox that
/// shows what was asked for rather than what happened is a lie.
pub fn sync_autostart_check(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let enabled = handle.autolaunch().is_enabled().unwrap_or(false);
        if let Some(items) = LIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            let _ = items.autostart.set_checked(enabled);
        }
    });
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        ID_SHOW => windows::show_popover(app),
        ID_PIPELINES => {
            // ⛔ Through `links::open`, like every other link: the URL is
            // derived from a GitLab-supplied `web_url`, and the Rust opener has
            // no scope, so a hostile instance could otherwise have this menu
            // item open `file://` anything.
            if let Some(url) = pipelines_url(app) {
                let config = app.state::<Arc<AppState>>().config();
                if let Err(e) = crate::links::open(app, &url, config.as_ref()) {
                    tracing::warn!(error = %e, "could not open the pipelines page");
                }
            } else {
                tracing::warn!("no pipelines URL could be derived from the configuration");
            }
        }
        ID_REFRESH => {
            app.state::<Arc<AppState>>().request_poll(PollNow::Manual);
        }
        ID_PAUSE_HOUR | ID_PAUSE_UNTIL_RESUMED | ID_RESUME => {
            app.state::<Arc<AppState>>().with_quiet(|q| match id {
                ID_PAUSE_HOUR => q.pause_for_an_hour(jiff::Timestamp::now()),
                ID_PAUSE_UNTIL_RESUMED => q.pause_until_resumed(),
                _ => q.resume(),
            });
            sync_pause(app);
        }
        ID_RELOAD => {
            // Off the main thread: a reload that sees an account moved reads
            // the credential store (`commands::reload_from_disk`).
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                crate::commands::reload_from_disk(&app, true);
            });
        }
        ID_OPEN_CONFIG => {
            let path = app.state::<Arc<AppState>>().config_path.clone();
            if let Err(e) = app.opener().open_path(path.to_string_lossy(), None::<&str>) {
                tracing::warn!(error = %e, "could not open the config file");
            }
        }
        ID_OPEN_LOGS => {
            // A local directory this process chose, never a URL, so it goes
            // straight to `open_path` as "Open config file" does and never near
            // `links::open`, whose allowlist is about hosts. Keeping the two
            // doors apart means neither can be used to open what the other
            // refuses.
            let Some(dir) = crate::logging::folder() else {
                tracing::warn!("there is no log folder: no home directory was found");
                return;
            };
            // It exists unless the file layer failed to create it, and then
            // this is a second try whose failure is logged like any other.
            let _ = std::fs::create_dir_all(&dir);
            if let Err(e) = app.opener().open_path(dir.to_string_lossy(), None::<&str>) {
                tracing::warn!(error = %e, dir = %dir.display(), "could not open the log folder");
            }
        }
        ID_SETTINGS => windows::show_settings(app, None),
        ID_WIZARD => crate::wizard::show_wizard(app),
        ID_AUTOSTART => {
            let enabled = app.autolaunch().is_enabled().unwrap_or(false);
            // The config file records the result too, so the Settings pane
            // and the menu cannot disagree.
            if let Err(e) = crate::commands::set_login_item(app, !enabled) {
                tracing::warn!(error = %e, "could not change the login item");
            }
        }
        ID_QUIT => app.exit(0),
        other => tracing::debug!(id = other, "unhandled tray menu id"),
    }
}

/// A pipeline's `web_url` minus its trailing id: the project's pipelines
/// index. `None` when the URL does not end in an id.
///
/// GitLab's runs end `/-/pipelines/42`, so the parent directory is the index.
fn gitlab_pipelines_index(web_url: &str) -> Option<String> {
    let (head, tail) = web_url.rsplit_once('/')?;
    (!tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())).then(|| head.to_string())
}

/// A workflow run's `html_url` reduced to the repository's Actions page.
///
/// ⛔ GitHub's URL is `https://<host>/<owner>/<repo>/actions/runs/<id>`, and
/// the two segments above the id are `runs` and `actions`, so GitLab's
/// "strip the last segment" gives `.../actions/runs`, which is a 404 rather
/// than a wrong-looking page. The shape is matched instead of trimmed: anything
/// that is not exactly this is no link at all, which is the same answer the
/// GitLab side gives a URL it does not recognise.
fn github_actions_index(web_url: &str) -> Option<String> {
    let (head, id) = web_url.rsplit_once('/')?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let repo = head.strip_suffix("/actions/runs")?;
    // A bare origin has no owner/repo above it, so `https://github.com` alone
    // must not become a link to github.com's front page.
    (repo.matches('/').count() >= 4).then(|| format!("{repo}/actions"))
}

/// The provider's own index page for the row a `web_url` came from.
fn runs_index(provider: Provider, web_url: &str) -> Option<String> {
    match provider {
        Provider::Gitlab => gitlab_pipelines_index(web_url),
        Provider::Github => github_actions_index(web_url),
    }
}

/// Where "Open pipelines page" goes.
///
/// Derived from the snapshot rather than assembled from the configuration
/// wherever possible: a pipeline row's `web_url` is a URL GitLab itself
/// produced, and its parent directory is the project's pipelines index. A
/// project addressed by NUMERIC id has no URL that can be constructed without
/// asking the API what its path is, so the fallback only works for a
/// `group/path` project — and returning nothing is better than opening a 404.
pub fn pipelines_url(app: &AppHandle) -> Option<String> {
    let state = app.state::<Arc<AppState>>();
    // ⛔ ONE lock, and the configuration read through the guard already held.
    // `AppState::config()` takes the same (non-reentrant) mutex, so calling it
    // while `inner` is alive would hang the menu handler on this very click.
    let inner = state.lock();
    index_for(&inner.snapshot.watches, inner.config.as_ref())
}

/// [`pipelines_url`] without the app handle: the snapshot first, then the
/// configuration.
fn index_for(watches: &[WatchView], config: Option<&Config>) -> Option<String> {
    // ⚠ Which provider the row belongs to is read from the CONFIGURATION, by
    // the watch id the snapshot carries: a `web_url` alone cannot say, and
    // guessing from the host would be wrong for GitHub Enterprise Server, whose
    // web host looks like nothing in particular.
    let from_snapshot = watches
        .iter()
        .find(|w| w.role.is_primary())
        .or_else(|| watches.first())
        .and_then(|w| {
            let provider = config
                .and_then(|c| {
                    let cw = c.watches.iter().find(|cw| cw.id == w.id)?;
                    c.accounts.get(&cw.account)
                })
                .map(|a| a.provider)
                .unwrap_or_default();
            w.rows
                .first()
                .and_then(|r| r.web_url.as_deref())
                .and_then(|url| runs_index(provider, url))
        });
    if from_snapshot.is_some() {
        return from_snapshot;
    }

    let config = config?;
    let watch = config
        .watches
        .iter()
        .find(|w| w.role.is_primary())
        .or_else(|| config.watches.first())?;
    let account = config.accounts.get(&watch.account)?;
    match (&watch.project, account.provider) {
        // ⛔ GitHub's WEB host is not the account's `base_url`, which is the API
        // host (`https://api.github.com`). `web_origin` is the one rule for it,
        // the same one the commit group's checks URL and the link check use.
        (ProjectRef::Path(path), Provider::Github) => Some(format!(
            "{}/{}/actions",
            github::web_origin(&account.base_url),
            path.trim_matches('/')
        )),
        (ProjectRef::Path(path), Provider::Gitlab) => Some(format!(
            "{}/{}/-/pipelines",
            account.base_url.trim_end_matches('/'),
            path.trim_matches('/')
        )),
        // No URL can be constructed for a numeric id without asking the API
        // what its path is, and nothing addresses a GitHub repository by one.
        (ProjectRef::Id(_), _) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostile_web_url_never_reaches_the_opener() {
        // M12: the menu item derives its URL from GitLab's `web_url`.
        let config = bridgewatch_core::config::parse_str(
            "[accounts.gl]\nbase_url = \"https://gitlab.com\"\n",
            Path::new("x.toml"),
        )
        .unwrap()
        .config;
        let good = runs_index(Provider::Gitlab, "https://gitlab.com/g/p/-/pipelines/42").unwrap();
        assert_eq!(good, "https://gitlab.com/g/p/-/pipelines");
        assert!(crate::links::check(&good, Some(&config)).is_ok());
        for hostile in [
            "file:///etc/passwd/1",
            "https://evil.example/g/p/-/pipelines/1",
        ] {
            let url = runs_index(Provider::Gitlab, hostile).unwrap();
            assert!(crate::links::check(&url, Some(&config)).is_err(), "{url}");
        }
        assert_eq!(runs_index(Provider::Gitlab, "https://gitlab.com/g/p"), None);
    }

    /// ⛔ A workflow run's URL has TWO segments above the id, so GitLab's
    /// "strip the last one" would give `.../actions/runs`, a 404 that looks
    /// like a link. Garbage yields nothing rather than a wrong page, and
    /// whatever it yields still goes through the checked opener.
    /// With nothing in the snapshot yet the configuration is the fallback, and
    /// a github account's `base_url` is the API host, so the link needs the WEB
    /// host: `api.` off github.com and off a data-residency host, nothing off
    /// GHES, whose API is a path.
    #[test]
    fn with_no_rows_yet_the_link_is_built_from_the_configuration() {
        let parse = |text: &str| {
            bridgewatch_core::config::parse_str(text, Path::new("x.toml"))
                .unwrap()
                .config
        };
        let watch = |project: &str| {
            format!(
                "[[watches]]\nid = \"w\"\naccount = \"a\"\nproject = {project}\nref = \"main\"\n"
            )
        };
        let cases = [
            (
                format!("[accounts.a]\nprovider = \"github\"\n{}", watch("\"o/r\"")),
                Some("https://github.com/o/r/actions"),
            ),
            (
                format!(
                    "[accounts.a]\nprovider = \"github\"\nbase_url = \"https://ghe.acme.com\"\napi_path = \"/api/v3\"\n{}",
                    watch("\"o/r\"")
                ),
                Some("https://ghe.acme.com/o/r/actions"),
            ),
            (
                format!(
                    "[accounts.a]\nprovider = \"github\"\nbase_url = \"https://api.acme.ghe.com\"\n{}",
                    watch("\"o/r\"")
                ),
                Some("https://acme.ghe.com/o/r/actions"),
            ),
            (
                format!(
                    "[accounts.a]\nbase_url = \"https://gitlab.com\"\n{}",
                    watch("\"g/p\"")
                ),
                Some("https://gitlab.com/g/p/-/pipelines"),
            ),
            (
                format!(
                    "[accounts.a]\nbase_url = \"https://gitlab.com\"\n{}",
                    watch("42")
                ),
                None,
            ),
        ];
        for (text, want) in cases {
            let config = parse(&text);
            assert_eq!(index_for(&[], Some(&config)).as_deref(), want, "{text}");
        }
        assert_eq!(index_for(&[], None), None);
    }

    #[test]
    fn a_github_run_url_becomes_the_repository_s_actions_page() {
        let config = bridgewatch_core::config::parse_str(
            "[accounts.gh]\nprovider = \"github\"\n",
            Path::new("x.toml"),
        )
        .unwrap()
        .config;
        let good = runs_index(
            Provider::Github,
            "https://github.com/acme-corp/monorepo/actions/runs/1234",
        )
        .unwrap();
        assert_eq!(good, "https://github.com/acme-corp/monorepo/actions");
        // GHES: the web host is the account host, and the shape is the same.
        assert_eq!(
            runs_index(Provider::Github, "https://ghe.acme.com/a/b/actions/runs/9").unwrap(),
            "https://ghe.acme.com/a/b/actions"
        );
        for garbage in [
            "https://github.com/acme/web/actions/runs/",
            "https://github.com/acme/web/actions/runs/abc",
            "https://github.com/acme/web/-/pipelines/42",
            "https://github.com/1",
            "https://github.com",
            "",
            "not a url at all",
        ] {
            assert_eq!(
                runs_index(Provider::Github, garbage),
                None,
                "{garbage:?} produced a link"
            );
        }
        // A hostile host still fails the opener's check, exactly as GitLab's does.
        let hostile =
            runs_index(Provider::Github, "https://evil.example/a/b/actions/runs/1").unwrap();
        assert!(
            crate::links::check(&hostile, Some(&config)).is_err(),
            "{hostile}"
        );
        // ...and the provider is not interchangeable: a GitLab URL read as
        // GitHub is no link, rather than a plausible wrong one.
        assert_eq!(
            runs_index(Provider::Github, "https://gitlab.com/g/p/-/pipelines/42"),
            None
        );
    }

    #[test]
    fn a_dead_runs_icon_directory_is_swept_and_a_live_one_is_not() {
        let base = std::env::temp_dir().join(format!("bridgewatch-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for pid in [11, 22] {
            let dir = icon_dir_for(&base, pid);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("tray-icon-bridgewatch-3.png"), b"png").unwrap();
        }
        std::fs::create_dir_all(base.join("unrelated")).unwrap();

        sweep_icon_dirs(&base, |pid| pid == 22);

        assert!(
            !icon_dir_for(&base, 11).exists(),
            "a dead run's files were left"
        );
        assert!(
            icon_dir_for(&base, 22).exists(),
            "a live run's files were removed"
        );
        assert!(base.join("unrelated").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
