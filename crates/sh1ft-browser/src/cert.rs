//! Which certificate errors the browser lets through, and how one Chromium dropped is recovered.

use crate::Event;
use std::collections::HashMap;

/// True only when the URL's host is exactly `localhost`, `127.0.0.1` or `::1`, on any port and
/// any scheme. No suffix match: `a.localhost` and `localhost.example` are refused.
pub fn accepted_host(url: &str) -> bool {
    host(url).is_some_and(|host| {
        ["localhost", "127.0.0.1", "::1"]
            .iter()
            .any(|local| host.eq_ignore_ascii_case(local))
    })
}

/// The host of `scheme://[user@]host[:port][/?#...]`, brackets of an IPv6 address removed.
/// `\` ends the authority, as WHATWG has it for `http`, `https`, `ws`, `wss` and `file`.
fn host(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        return (after.is_empty() || after.starts_with(':')).then_some(host);
    }
    host_port.split(':').next()
}

/// Navigation reasons never replayed: a form's body is not sh1ft's to send again, and a reload
/// is the page's own.
const NOT_REPLAYED: [&str; 2] = ["formSubmissionPost", "reload"];

/// The latest navigation each frame requested, for a certificate error Chromium dropped while it
/// waited (spike 05): fed with `Page.frameRequestedNavigation` from page and iframe sessions,
/// emptied as frames commit or go.
#[derive(Debug, Default)]
pub(crate) struct Requests {
    /// The page session of each page or iframe session.
    pages: HashMap<String, String>,
    /// By frame id.
    latest: HashMap<String, Request>,
}

#[derive(Debug)]
struct Request {
    url: String,
    reason: String,
    /// The session that reported it.
    session: String,
    /// Its page's session, where the error comes and where it is replayed.
    page: String,
    replayed: bool,
}

impl Requests {
    pub(crate) fn observe(&mut self, event: &Event) {
        let params = &event.params;
        match event.method.as_str() {
            "Target.attachedToTarget" => self.attached(event),
            "Target.detachedFromTarget" => {
                if let Some(ended) = params["sessionId"].as_str() {
                    self.pages.retain(|s, page| s != ended && page != ended);
                    self.latest
                        .retain(|_, r| r.session != ended && r.page != ended);
                }
            }
            "Page.frameRequestedNavigation" => self.requested(event),
            "Page.frameNavigated" => self.forget(params["frame"]["id"].as_str()),
            "Page.frameDetached" => self.forget(params["frameId"].as_str()),
            _ => {}
        }
    }

    fn attached(&mut self, event: &Event) {
        let Some(session) = event.params["sessionId"].as_str() else {
            return;
        };
        let page = match event.params["targetInfo"]["type"].as_str() {
            Some("page") => session.to_owned(),
            Some("iframe") => match event.session.as_deref() {
                Some(parent) => self.page_of(parent),
                None => return,
            },
            _ => return,
        };
        self.pages.insert(session.to_owned(), page);
    }

    fn requested(&mut self, event: &Event) {
        let params = &event.params;
        let (Some(session), Some(frame), Some(url)) = (
            event.session.as_deref(),
            params["frameId"].as_str(),
            params["url"].as_str(),
        ) else {
            return;
        };
        let page = self.page_of(session);
        // The replay's own request is the same URL again: it stays replayed, so a second drop
        // is left as it is.
        let replayed = self
            .latest
            .get(frame)
            .is_some_and(|r| r.replayed && r.url == url);
        self.latest.insert(
            frame.to_owned(),
            Request {
                url: url.to_owned(),
                reason: params["reason"].as_str().unwrap_or_default().to_owned(),
                session: session.to_owned(),
                page,
                replayed,
            },
        );
    }

    fn forget(&mut self, frame: Option<&str>) {
        if let Some(frame) = frame {
            self.latest.remove(frame);
        }
    }

    fn page_of(&self, session: &str) -> String {
        self.pages
            .get(session)
            .cloned()
            .unwrap_or_else(|| session.to_owned())
    }

    /// The frame to navigate again to `url` after the page session `page` saw its certificate
    /// error dropped, at most once: only when exactly one frame of that page has `url` as its
    /// latest request, of a reason that may be replayed.
    pub(crate) fn replay(&mut self, page: &str, url: &str) -> Option<String> {
        let mut waiting = self
            .latest
            .iter_mut()
            .filter(|(_, r)| r.page == page && r.url == url);
        let (frame, request) = waiting.next()?;
        if waiting.next().is_some()
            || request.replayed
            || NOT_REPLAYED.contains(&request.reason.as_str())
        {
            return None;
        }
        request.replayed = true;
        Some(frame.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn only_the_three_local_hosts_pass() {
        for url in [
            "https://localhost:5173/x",
            "https://127.0.0.1/",
            "https://[::1]:8443/",
        ] {
            assert!(accepted_host(url), "{url} should pass");
        }
        for url in [
            "https://localhost.evil.com/",
            "https://a.localhost/",
            "https://127.0.0.2/",
            "https://example.com/",
            "https://evil.com\\@localhost/",
            "https://evil.com\\localhost/",
        ] {
            assert!(!accepted_host(url), "{url} should be refused");
        }
    }

    #[test]
    fn any_scheme_and_port_on_the_three_hosts() {
        for url in [
            "wss://localhost:9000/socket",
            "http://127.0.0.1:8080",
            "https://[::1]/",
            "https://LOCALHOST/",
            "https://localhost?x=1",
            "https://localhost#top",
        ] {
            assert!(accepted_host(url), "{url} should pass");
        }
    }

    #[test]
    fn credentials_and_lookalikes_are_refused() {
        for url in [
            "https://localhost@example.com/",
            "https://localhost:443@example.com/",
            "https://example.com/localhost",
            "https://example.com/?to=https://localhost/",
            "https://localhost./",
            "https://[::2]/",
            "https://[::1].example.com/",
            "https://127.0.0.1.example.com/",
            "localhost",
            "https:///",
            "",
        ] {
            assert!(!accepted_host(url), "{url} should be refused");
        }
    }

    fn event(session: Option<&str>, method: &str, params: Value) -> Event {
        Event {
            session: session.map(str::to_owned),
            method: method.into(),
            params,
        }
    }

    fn attached(on: Option<&str>, session: &str, kind: &str) -> Event {
        event(
            on,
            "Target.attachedToTarget",
            json!({"sessionId": session, "targetInfo": {"type": kind, "targetId": session}}),
        )
    }

    fn requested(session: &str, frame: &str, url: &str, reason: &str) -> Event {
        event(
            Some(session),
            "Page.frameRequestedNavigation",
            json!({"frameId": frame, "url": url, "reason": reason, "disposition": "currentTab"}),
        )
    }

    fn url(path: &str) -> String {
        format!("https://localhost:8443/{path}")
    }

    /// A page `P` with an out-of-process iframe `I`, and another page `Q`.
    fn table() -> Requests {
        let mut kept = Requests::default();
        kept.observe(&attached(None, "P", "page"));
        kept.observe(&attached(Some("P"), "I", "iframe"));
        kept.observe(&attached(None, "Q", "page"));
        kept
    }

    #[test]
    fn a_newer_navigation_is_not_replayed() {
        let mut kept = table();
        kept.observe(&requested("P", "F1", &url("a"), "initialFrameNavigation"));
        kept.observe(&requested("P", "F1", &url("b"), "scriptInitiated"));
        assert_eq!(kept.replay("P", &url("a")), None, "b is the frame's latest");
        assert_eq!(kept.replay("P", &url("b")), Some("F1".into()));
        assert_eq!(kept.replay("P", &url("b")), None, "replayed once only");
        // The replay's own request changes nothing: a second drop is left as it is.
        kept.observe(&requested("P", "F1", &url("b"), "other"));
        assert_eq!(kept.replay("P", &url("b")), None);

        kept.observe(&requested("P", "F2", &url("form"), "formSubmissionPost"));
        assert_eq!(kept.replay("P", &url("form")), None, "never a form's body");
        kept.observe(&requested("P", "F3", &url("again"), "reload"));
        assert_eq!(kept.replay("P", &url("again")), None);

        kept.observe(&requested("P", "F4", &url("done"), "scriptInitiated"));
        kept.observe(&event(
            Some("P"),
            "Page.frameNavigated",
            json!({"frame": {"id": "F4", "url": url("done")}}),
        ));
        assert_eq!(kept.replay("P", &url("done")), None, "committed");
        kept.observe(&requested("P", "F5", &url("gone"), "scriptInitiated"));
        kept.observe(&event(
            Some("P"),
            "Page.frameDetached",
            json!({"frameId": "F5"}),
        ));
        assert_eq!(kept.replay("P", &url("gone")), None, "detached");
        // A redirect's URL matches nothing.
        kept.observe(&requested("P", "F6", &url("from"), "scriptInitiated"));
        assert_eq!(kept.replay("P", &url("to")), None);
    }

    /// A later navigation inside an out-of-process iframe is reported on the iframe's session
    /// and replayed on its page's; nothing crosses to another page.
    #[test]
    fn an_iframe_request_is_replayed_on_its_page() {
        let mut kept = table();
        kept.observe(&requested("I", "I", &url("next"), "scriptInitiated"));
        assert_eq!(kept.replay("Q", &url("next")), None, "another page");
        assert_eq!(kept.replay("P", &url("next")), Some("I".into()));

        kept.observe(&requested("I", "I", &url("later"), "scriptInitiated"));
        kept.observe(&event(
            Some("P"),
            "Target.detachedFromTarget",
            json!({"sessionId": "I", "targetId": "I"}),
        ));
        assert_eq!(kept.replay("P", &url("later")), None, "its session ended");

        kept.observe(&requested("P", "F7", &url("page"), "scriptInitiated"));
        kept.observe(&event(
            None,
            "Target.detachedFromTarget",
            json!({"sessionId": "P", "targetId": "P"}),
        ));
        assert_eq!(kept.replay("P", &url("page")), None, "its page ended");
    }

    /// Two frames waiting on the same URL: which one was dropped is unknown, none is replayed.
    #[test]
    fn two_frames_on_one_url_replay_none() {
        let mut kept = table();
        kept.observe(&requested(
            "P",
            "F1",
            &url("same"),
            "initialFrameNavigation",
        ));
        kept.observe(&requested("I", "F2", &url("same"), "scriptInitiated"));
        assert_eq!(kept.replay("P", &url("same")), None);
        // Once one of them commits, the other is no longer ambiguous.
        kept.observe(&event(
            Some("I"),
            "Page.frameNavigated",
            json!({"frame": {"id": "F2"}}),
        ));
        assert_eq!(kept.replay("P", &url("same")), Some("F1".into()));
    }
}
