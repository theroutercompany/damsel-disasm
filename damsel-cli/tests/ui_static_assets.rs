//! Static checks on the page that `damsel ui` serves. The assets come from
//! a really started server, as a browser gets them.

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
            .timeout(Duration::from_secs(10))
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
    assert!(
        ids.len() >= 20,
        "app.js looks up fewer ids than the page needs: {ids:?}"
    );
    let missing: Vec<&str> = ids
        .into_iter()
        .filter(|id| !page.contains(&format!("id=\"{id}\"")))
        .collect();
    assert!(
        missing.is_empty(),
        "ids missing from index.html: {missing:?}"
    );
}

/// WEB-F24: the script marks the listing busy while a request runs, the
/// stylesheet draws a bar for that state, and the bar stands still for
/// users who ask for reduced motion.
#[test]
fn busy_bar_is_styled_and_respects_reduced_motion() {
    let server = UiServer::spawn();
    let script = server.asset("/app.js");
    let styles = server.asset("/styles.css");
    let bar = ".canvas-pane[aria-busy=\"true\"]::before";

    assert!(
        script.contains("setAttribute(\"aria-busy\""),
        "app.js never marks the listing busy"
    );
    assert!(
        styles.contains(bar),
        "styles.css has no busy bar on the listing"
    );
    let reduced = styles
        .split("@media (prefers-reduced-motion: reduce)")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("styles.css has no prefers-reduced-motion block");
    assert!(
        reduced.contains(bar) && reduced.contains("animation: none"),
        "the reduced-motion block does not stop the busy bar: {reduced}"
    );
}
