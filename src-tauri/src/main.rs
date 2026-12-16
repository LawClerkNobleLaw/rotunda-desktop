// Rotunda for the desktop: one window onto https://myrotunda.com.
//
// Everything real (sign-in, the firm's data, new features) lives on the
// website; this shell only gives it an icon and a window of its own. So it
// almost never needs a new release: a change to the site shows up here the
// next time the window loads.
//
// Three things a browser does that a bare window doesn't, handled below:
// links to other sites (leginfo, LegiScan, CAL-ACCESS, email) go to the
// person's own browser or mail app; "open in new tab" links open in this
// window, since there are no tabs; and downloads land in the Downloads folder.
//
// And one thing a browser can do that an app window can't: Google refuses to
// sign anyone in inside an app window. So "Continue with Google" is handed to
// the person's own browser, and the one-time pass the site gives back there
// comes home to this window over an address only this computer can reach
// (handoff.rs). Sign-in itself still happens on myrotunda.com.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod handoff;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{AppHandle, Manager, Runtime, Url, Webview, WebviewUrl, WebviewWindowBuilder};

// The dashboard sends anyone not signed in to the sign-in page first.
const HOME: &str = "https://myrotunda.com/dashboard";

fn is_rotunda(url: &Url) -> bool {
    matches!(url.host_str(), Some("myrotunda.com") | Some("www.myrotunda.com"))
}

// What may load inside the window: Rotunda's own pages, over an encrypted
// connection on the standard port, and the two in-page kinds the site itself
// makes — a blank page and a file it built for download (blob:). Everything
// else is refused: a file on this computer (file:), a page written into the
// address itself (data:, javascript:) or another program's link has no
// business in a window that is signed in to the firm's records.
fn stays_inside(url: &Url) -> bool {
    match url.scheme() {
        "https" => is_rotunda(url) && url.port().is_none(),
        "about" => matches!(url.as_str(), "about:blank" | "about:srcdoc"),
        "blob" => {
            let s = url.as_str();
            s.starts_with("blob:https://myrotunda.com/") || s.starts_with("blob:https://www.myrotunda.com/")
        }
        _ => false,
    }
}

// An email or phone link is handed to the computer's mail or phone app, so
// only a plain one goes: the address characters people really use, nothing
// a command line could read as more than an address. Staff addresses come
// from imported sheets, so a link's text is not ours to trust.
fn plain_contact_link(url: &Url) -> bool {
    let s = url.as_str();
    let rest = match url.scheme() {
        "mailto" => &s["mailto:".len()..],
        "tel" => &s["tel:".len()..],
        _ => return false,
    };
    !rest.is_empty()
        && s.len() <= 2000
        && rest.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '+' | ',' | '?' | '=' | '%' | '(' | ')' | '\'' | ';' | ':' | '/' | '!' | '*' | '~')
        })
}

// Links to other websites, and plain email and phone links, open in the
// person's own browser, mail or phone app.
fn opens_outside(url: &Url) -> bool {
    match url.scheme() {
        "http" | "https" => !stays_inside(url),
        "mailto" | "tel" => plain_contact_link(url),
        _ => false,
    }
}

fn open_outside(url: &Url) {
    let _ = open::that_detached(url.as_str());
}

// "Continue with Google", step by step. The site's sign-in pages link to
// GOOGLE_START. Instead of loading it (Google would refuse), the app starts
// listening for the pass and loads DESKTOP_BEGIN, telling the site which
// port to send the browser back to. That page asks to open DESKTOP_BROWSER,
// which goes to the person's own browser, where they sign in with Google.
// The site then sends the browser to the listener with a one-time pass, and
// the app loads DESKTOP_FINISH with it, which signs this window in.
const GOOGLE_START: &str = "/auth/google/start";
const DESKTOP_BEGIN: &str = "/auth/desktop/begin";
const DESKTOP_BROWSER: &str = "/auth/desktop/browser";
const DESKTOP_FINISH: &str = "/auth/desktop/finish";

// The listener waiting for a pass, if any (see handoff.rs).
static WAITING: handoff::Waiting = handoff::Waiting::new();

// DESKTOP_FINISH signs the window in to whichever account the pass belongs
// to. So the window loads it only when the app itself is loading it, for a
// pass its own listener has just been given: never from a link or a
// redirect, which could sign the window in to someone else's account and
// have the firm's work land there. The app writes down the exact address it
// is about to load; only that address, and only for a short while, gets in.
struct FinishPass {
    url: Url,
    made: Instant,
}

const FINISH_PASS_LASTS: Duration = Duration::from_secs(30);

static FINISH_PASS: Mutex<Option<FinishPass>> = Mutex::new(None);

fn finish_pass() -> MutexGuard<'static, Option<FinishPass>> {
    FINISH_PASS.lock().unwrap_or_else(|e| e.into_inner())
}

fn finish_allowed(pass: &mut Option<FinishPass>, url: &Url, now: Instant) -> bool {
    if pass.as_ref().is_some_and(|p| now.saturating_duration_since(p.made) > FINISH_PASS_LASTS) {
        *pass = None;
    }
    pass.as_ref().is_some_and(|p| &p.url == url)
}

// %-escapes decoded, as a web server decodes them before it reads a path or
// a query's names.
fn percent_decoded(s: &str) -> String {
    let raw = s.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match (raw[i], raw.get(i + 1).copied().and_then(hex), raw.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// The path as the site's server will read it: decoded, any case, no trailing
// slash. So /Auth/Desktop/%66inish/ is still DESKTOP_FINISH and can't slip
// past the check on it.
fn plain_path(url: &Url) -> String {
    let path = percent_decoded(url.path()).to_lowercase();
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() { "/".into() } else { trimmed.into() }
}

// The name in one name=value part of a query, as the server will read it.
fn query_name(pair: &str) -> String {
    percent_decoded(&pair.split('=').next().unwrap_or("").replace('+', " "))
}

// GOOGLE_START?next=/flagged&remember=1 becomes
// DESKTOP_BEGIN?port=P&next=/flagged&remember=1 on the same host. The rest of
// the query is passed on as it was, except any `port` or `desktop` it
// carried: those are the app's to say, not a link's.
fn begin_url(start: &Url, port: u16) -> Url {
    let mut query = format!("port={port}");
    for pair in start.query().unwrap_or("").split('&') {
        if !pair.is_empty() && !matches!(query_name(pair).as_str(), "port" | "desktop") {
            query.push('&');
            query.push_str(pair);
        }
    }
    let mut begin = start.clone();
    begin.set_path(DESKTOP_BEGIN);
    begin.set_query(Some(&query));
    begin.set_fragment(None);
    begin
}

fn finish_url(host: &str, code: &str) -> Option<Url> {
    format!("https://{host}{DESKTOP_FINISH}?code={code}").parse().ok()
}

fn begin_port(url: &Url) -> Option<u16> {
    url.query_pairs().find(|(k, _)| k == "port").and_then(|(_, v)| v.parse().ok())
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Load,
    Refuse,
    OpenOutside,
    GoogleInBrowser,
}

// What to do with an address the window is about to load. Everything that
// was allowed before still is, except the sign-in hand-off pages:
// - GOOGLE_START never loads; the app starts the hand-off instead;
// - DESKTOP_BEGIN loads only for the port the app is listening on right now,
//   so going Back to it later doesn't send the person to the browser again;
// - DESKTOP_BROWSER opens in the person's own browser;
// - DESKTOP_FINISH loads only with the app's own pass (above).
fn next_step(url: &Url, waiting_port: Option<u16>, pass: &mut Option<FinishPass>, now: Instant) -> Step {
    if !stays_inside(url) {
        return if opens_outside(url) { Step::OpenOutside } else { Step::Refuse };
    }
    if url.scheme() != "https" {
        return Step::Load;
    }
    match plain_path(url).as_str() {
        GOOGLE_START => Step::GoogleInBrowser,
        DESKTOP_BROWSER => Step::OpenOutside,
        DESKTOP_BEGIN if waiting_port.is_some() && begin_port(url) == waiting_port => Step::Load,
        DESKTOP_BEGIN => Step::Refuse,
        DESKTOP_FINISH if finish_allowed(pass, url, now) => Step::Load,
        DESKTOP_FINISH => Step::Refuse,
        _ => Step::Load,
    }
}

fn bring_to_front<R: Runtime>(app: &AppHandle<R>, then_load: Option<Url>) {
    if let Some(main) = app.get_webview_window("main") {
        if let Some(url) = then_load {
            let _ = main.navigate(url);
        }
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
}

// Starts listening for the pass, then sends the window to DESKTOP_BEGIN.
// The window is moved from another thread, not from inside the navigation
// check that called this, so the check is never re-entered midway.
fn continue_with_google<R: Runtime>(app: &AppHandle<R>, start: &Url) {
    let Some(host) = start.host_str().map(String::from) else {
        return;
    };
    let on_pass = app.clone();
    let listening = handoff::listen(&WAITING, handoff::GIVE_UP_AFTER, move |code| {
        let Some(finish) = finish_url(&host, &code) else {
            return;
        };
        *finish_pass() = Some(FinishPass { url: finish.clone(), made: Instant::now() });
        bring_to_front(&on_pass, Some(finish));
    });
    let Ok(port) = listening else {
        return;
    };
    let begin = begin_url(start, port);
    let app = app.clone();
    thread::spawn(move || {
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.navigate(begin);
        }
    });
}

// An app window has no toolbar, so the browser's back / forward / reload
// shortcuts are wired up here: Cmd+[ Cmd+] Cmd+R on a Mac, Alt+Left
// Alt+Right Ctrl+R (or F5) elsewhere.
const SHORTCUTS: &str = r#"
(function () {
  var mac = /Mac/.test(navigator.platform);
  document.addEventListener('keydown', function (e) {
    var key = e.key.toLowerCase();
    if (mac ? e.metaKey && key === '[' : e.altKey && key === 'arrowleft') history.back();
    else if (mac ? e.metaKey && key === ']' : e.altKey && key === 'arrowright') history.forward();
    else if ((mac ? e.metaKey : e.ctrlKey) && key === 'r' || key === 'f5') location.reload();
    else return;
    e.preventDefault();
  });
})();
"#;

// Keeps the name the site gave the file, adding " (1)", " (2)"… rather than
// overwriting something already in Downloads.
fn save_to_downloads<R: Runtime>(webview: &Webview<R>, url: &Url, destination: &mut PathBuf) {
    let Ok(dir) = webview.path().download_dir() else {
        return;
    };
    let name = destination
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .or_else(|| url.path_segments()?.last().filter(|s| !s.is_empty()).map(String::from))
        .unwrap_or_else(|| "Rotunda download".into());
    let first = dir.join(&name);
    let stem = Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(name.clone());
    let ext = Path::new(&name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut path = first;
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    *destination = path;
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            let nav_handle = app.handle().clone();
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(HOME.parse()?))
                .title("Rotunda")
                .inner_size(1280.0, 860.0)
                .min_inner_size(400.0, 500.0)
                .initialization_script(SHORTCUTS)
                // Called for links, for the site's own redirects and for the
                // app's own navigate() alike, on all three systems (WebView2's
                // NavigationStarting, WKWebView's decidePolicyForNavigationAction,
                // webkit2gtk's decide-policy), so every load passes this check.
                .on_navigation(move |url| {
                    let step = next_step(url, WAITING.port(), &mut finish_pass(), Instant::now());
                    match step {
                        Step::Load => true,
                        Step::OpenOutside => {
                            open_outside(url);
                            false
                        }
                        Step::GoogleInBrowser => {
                            continue_with_google(&nav_handle, url);
                            false
                        }
                        Step::Refuse => false,
                    }
                })
                // A page opening a new window never carries the app's own pass,
                // so DESKTOP_FINISH from here is always refused.
                .on_new_window(move |url, _features| {
                    match next_step(&url, WAITING.port(), &mut None, Instant::now()) {
                        Step::Load => {
                            if let Some(main) = handle.get_webview_window("main") {
                                let _ = main.navigate(url);
                            }
                        }
                        Step::OpenOutside => open_outside(&url),
                        Step::GoogleInBrowser => continue_with_google(&handle, &url),
                        Step::Refuse => {}
                    }
                    NewWindowResponse::Deny
                })
                .on_download(|webview, event| {
                    if let DownloadEvent::Requested { url, destination } = event {
                        save_to_downloads(&webview, &url, destination);
                    }
                    true
                })
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Rotunda could not start");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        s.parse().unwrap()
    }

    #[test]
    fn only_rotunda_loads_in_the_window() {
        assert!(stays_inside(&url("https://myrotunda.com/dashboard")));
        assert!(stays_inside(&url("blob:https://myrotunda.com/1234-abcd")));
        assert!(stays_inside(&url("about:blank")));
        for other in [
            "http://myrotunda.com/dashboard",
            "https://myrotunda.com:8443/",
            "https://myrotunda.com.evil.example/",
            "file:///etc/passwd",
            "data:text/html,<script>1</script>",
            "javascript:alert(1)",
            "blob:https://evil.example/1234",
            "ms-msdt:/id",
        ] {
            assert!(!stays_inside(&url(other)), "{other}");
        }
    }

    #[test]
    fn other_sites_and_plain_contact_links_go_outside() {
        assert!(opens_outside(&url("https://leginfo.legislature.ca.gov/x")));
        assert!(opens_outside(&url("http://myrotunda.com/dashboard")));
        assert!(opens_outside(&url("mailto:jane.doe@sen.ca.gov?subject=Hello%20there")));
        assert!(opens_outside(&url("tel:+1-916-555-0100")));
        for bad in [
            "mailto:x\"&calc&\"",
            "mailto:x|calc",
            "mailto:a@b.com&start",
            "mailto:a@b.com^",
            "mailto:`whoami`@b.com",
            "mailto:$(id)@b.com",
            "mailto:",
            "file:///C:/Windows/System32/calc.exe",
            "ms-msdt:/id",
        ] {
            assert!(!opens_outside(&url(bad)), "{bad}");
        }
    }

    fn step(s: &str) -> Step {
        next_step(&url(s), None, &mut None, Instant::now())
    }

    #[test]
    fn continue_with_google_goes_to_the_browser_by_way_of_begin() {
        assert_eq!(step("https://myrotunda.com/auth/google/start"), Step::GoogleInBrowser);
        assert_eq!(step("https://www.myrotunda.com/auth/google/start?next=/flagged&remember=1"), Step::GoogleInBrowser);
        assert_eq!(step("https://myrotunda.com/Auth/Google/Start/"), Step::GoogleInBrowser);
        assert_eq!(step("https://myrotunda.com/auth/desktop/browser?h=abc123"), Step::OpenOutside);
        // Google itself still never loads in the window, and neither does the
        // hand-off on any other site, port or scheme.
        assert_eq!(step("https://accounts.google.com/o/oauth2/v2/auth?client_id=x"), Step::OpenOutside);
        assert!(!stays_inside(&url("https://accounts.google.com/")));
        assert_eq!(step("https://myrotunda.com.evil.example/auth/google/start"), Step::OpenOutside);
        assert_eq!(step("http://myrotunda.com/auth/google/start"), Step::OpenOutside);
        assert_eq!(step("https://myrotunda.com:8443/auth/google/start"), Step::OpenOutside);
        // Everything else is as it was.
        assert_eq!(step("https://myrotunda.com/dashboard"), Step::Load);
        assert_eq!(step("https://myrotunda.com/auth/google/start/more"), Step::Load);
        assert_eq!(step("about:blank"), Step::Load);
        assert_eq!(step("https://leginfo.legislature.ca.gov/x"), Step::OpenOutside);
        assert_eq!(step("file:///etc/passwd"), Step::Refuse);
    }

    #[test]
    fn begin_carries_the_port_and_the_links_own_query() {
        let begin = |s: &str| begin_url(&url(s), 54321).to_string();
        assert_eq!(begin("https://myrotunda.com/auth/google/start"), "https://myrotunda.com/auth/desktop/begin?port=54321");
        assert_eq!(
            begin("https://www.myrotunda.com/auth/google/start?next=/flagged&remember=1"),
            "https://www.myrotunda.com/auth/desktop/begin?port=54321&next=/flagged&remember=1"
        );
        assert_eq!(
            begin("https://myrotunda.com/auth/google/start?next=%2Fbills%3Fq%3Da%26b&remember=1#top"),
            "https://myrotunda.com/auth/desktop/begin?port=54321&next=%2Fbills%3Fq%3Da%26b&remember=1"
        );
        // A link can't pick the port, or pretend to be the app.
        assert_eq!(
            begin("https://myrotunda.com/auth/google/start?port=1&next=/x&desktop=1&%70ort=2&port&desktop=&remember=1"),
            "https://myrotunda.com/auth/desktop/begin?port=54321&next=/x&remember=1"
        );
        assert_eq!(begin("https://myrotunda.com/auth/google/start?"), "https://myrotunda.com/auth/desktop/begin?port=54321");
    }

    #[test]
    fn begin_loads_only_for_the_port_the_app_is_listening_on() {
        let now = Instant::now();
        let begin = url("https://myrotunda.com/auth/desktop/begin?port=54321&next=/flagged");
        assert_eq!(next_step(&begin, Some(54321), &mut None, now), Step::Load);
        assert_eq!(next_step(&begin, Some(1234), &mut None, now), Step::Refuse);
        assert_eq!(next_step(&begin, None, &mut None, now), Step::Refuse);
        assert_eq!(next_step(&url("https://myrotunda.com/auth/desktop/begin"), None, &mut None, now), Step::Refuse);
    }

    #[test]
    fn finish_loads_only_for_the_apps_own_pass() {
        let now = Instant::now();
        let finish = finish_url("myrotunda.com", "Pass_123-x").unwrap();
        assert_eq!(finish.as_str(), "https://myrotunda.com/auth/desktop/finish?code=Pass_123-x");
        let mut pass = Some(FinishPass { url: finish.clone(), made: now });

        // A link or redirect with some other pass, or a dressed-up address, is refused.
        for other in [
            "https://myrotunda.com/auth/desktop/finish?code=Someone_else",
            "https://myrotunda.com/auth/desktop/finish",
            "https://www.myrotunda.com/auth/desktop/finish?code=Pass_123-x",
            "https://myrotunda.com/auth/desktop/finish/?code=Pass_123-x",
            "https://myrotunda.com/Auth/Desktop/Finish?code=Pass_123-x",
            "https://myrotunda.com/auth/desktop/%66inish?code=Pass_123-x",
            "https://myrotunda.com/auth/desktop/finish?code=Pass_123-x&next=/x",
        ] {
            assert_eq!(next_step(&url(other), None, &mut pass, now), Step::Refuse, "{other}");
        }
        // Not opened in the browser either.
        assert!(!opens_outside(&url("https://myrotunda.com/auth/desktop/finish?code=x")));

        // The app's own address gets in, and the site's redirect after it is ordinary.
        assert_eq!(next_step(&finish, None, &mut pass, now + Duration::from_secs(1)), Step::Load);
        assert_eq!(next_step(&url("https://myrotunda.com/dashboard"), None, &mut pass, now), Step::Load);

        // Only for a short while.
        assert_eq!(next_step(&finish, None, &mut pass, now + FINISH_PASS_LASTS + Duration::from_secs(1)), Step::Refuse);
        assert!(pass.is_none());
        // And never without a pass.
        assert_eq!(next_step(&finish, None, &mut None, now), Step::Refuse);
    }
}
