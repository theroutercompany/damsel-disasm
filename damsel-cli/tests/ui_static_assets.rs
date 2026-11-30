//! What `damsel ui` serves as its page: the assets come from a really
//! started server, as a browser gets them.

use reqwest::blocking::Client;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct UiServer {
    child: Child,
    base_url: String,
}

impl Drop for UiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl UiServer {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_damsel-cli"))
            .args(["ui", "--no-open", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ui server");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout pipe"))
            .read_line(&mut line)
            .expect("read ui server line");
        // The server prints its URL once it listens: `http://host:port/#token=...`.
        let printed = line.split_whitespace().last().expect("ui server url");
        let (base_url, _token) = printed.split_once("/#token=").expect("token in ui url");
        Self {
            child,
            base_url: base_url.to_string(),
        }
    }

    /// The page assets are public: no session token is sent.
    fn asset(&self, path: &str) -> String {
        let response = Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("http client")
            .get(format!("{}{path}", self.base_url))
            .send()
            .expect("fetch asset");
        assert!(response.status().is_success(), "GET {path}: {response:?}");
        response.text().expect("asset text")
    }
}

/// Every `getElementById("...")` in the served script names an element of
/// the served page.
#[test]
fn assets_reference_known_ids() {
    let server = UiServer::spawn();
    let script = server.asset("/app.js");
    let page = server.asset("/");

    let ids: Vec<&str> = script
        .split("getElementById(\"")
        .skip(1)
        .map(|rest| rest.split('"').next().expect("closing quote"))
        .collect();
    assert!(!ids.is_empty(), "app.js looks up no ids");
    let missing: Vec<&str> = ids
        .into_iter()
        .filter(|id| !page.contains(&format!("id=\"{id}\"")))
        .collect();
    assert!(
        missing.is_empty(),
        "ids missing from index.html: {missing:?}"
    );
}

/// WEB-F24: the listing shows a busy bar while a request runs (app.js sets
/// `aria-busy` on it), and the bar does not move for users who ask for
/// reduced motion.
#[test]
fn styles_show_busy_listing_and_respect_reduced_motion() {
    let server = UiServer::spawn();
    let styles = server.asset("/styles.css");

    assert!(
        styles.contains(".canvas-pane[aria-busy=\"true\"]::before"),
        "styles.css has no busy bar on the listing"
    );
    let reduced = styles
        .split("@media (prefers-reduced-motion: reduce)")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("styles.css has no prefers-reduced-motion block");
    assert!(
        reduced.contains("animation: none"),
        "the reduced-motion block does not stop the busy bar"
    );
}
