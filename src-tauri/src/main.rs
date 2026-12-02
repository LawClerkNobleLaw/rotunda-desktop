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
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};

use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{Manager, Runtime, Url, Webview, WebviewUrl, WebviewWindowBuilder};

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
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(HOME.parse()?))
                .title("Rotunda")
                .inner_size(1280.0, 860.0)
                .min_inner_size(400.0, 500.0)
                .initialization_script(SHORTCUTS)
                .on_navigation(|url| {
                    if stays_inside(url) {
                        return true;
                    }
                    if opens_outside(url) {
                        open_outside(url);
                    }
                    false
                })
                .on_new_window(move |url, _features| {
                    if stays_inside(&url) {
                        if let Some(main) = handle.get_webview_window("main") {
                            let _ = main.navigate(url);
                        }
                    } else if opens_outside(&url) {
                        open_outside(&url);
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
}
