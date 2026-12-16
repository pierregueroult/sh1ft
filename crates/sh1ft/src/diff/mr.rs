//! The merge request from a diff pane (`m`): the questions a refusal may ask the owner (copy
//! `glab`'s token, ask the agent to commit) and the window's notice with the URL.

use gpui::{ClickEvent, Context, Div, div, prelude::*, px};
use sh1ft_api::MrOpenResult;

use super::review::sanitize;
use crate::theme::{self, Chrome};
use crate::window::{WorkspaceWindow, dialog, dialog_button};

/// Exactly what the agent gets when the owner asks it to commit.
pub const COMMIT_REQUEST: &str = "Please commit your changes.";

/// A question a merge request's refusal asks the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// sh1ft has no token for `host` and `glab`'s config holds one: copy it to the Keychain,
    /// then open the merge request again.
    GlabToken { terminal: String, host: String },
    /// The work tree has uncommitted changes: send [`COMMIT_REQUEST`] to the agent.
    AskCommit { terminal: String },
}

impl Offer {
    /// The terminal whose diff pane asked.
    pub fn terminal(&self) -> &str {
        match self {
            Offer::GlabToken { terminal, .. } | Offer::AskCommit { terminal } => terminal,
        }
    }

    pub fn question(&self) -> String {
        match self {
            Offer::GlabToken { host, .. } => format!(
                "sh1ft has no GitLab token for {}. Copy the one glab holds for it?",
                sanitize(host)
            ),
            Offer::AskCommit { .. } => {
                "The work tree has uncommitted changes. Ask the agent to commit them?".to_owned()
            }
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Offer::GlabToken { .. } => "sh1ft keeps its own copy in the Keychain, then opens the \
                                        merge request. Remove it in Settings, GitLab."
                .to_owned(),
            Offer::AskCommit { .. } => format!(
                "Sends \"{COMMIT_REQUEST}\" to the agent's terminal. sh1ft never commits for you."
            ),
        }
    }

    fn accept_label(&self) -> &'static str {
        match self {
            Offer::GlabToken { .. } => "Copy  ⏎",
            Offer::AskCommit { .. } => "Ask  ⏎",
        }
    }
}

/// The window's notice over the panes: a merge request's URL, or something said once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub text: String,
    pub url: Option<String>,
}

impl Banner {
    /// A merge request opened or found, with where it lives: the agent controls `origin`.
    pub fn opened(result: &MrOpenResult) -> Banner {
        let state = if result.created {
            "created"
        } else {
            "already open"
        };
        Banner {
            text: format!("Merge request {state} on {}", sanitize(&result.project)),
            url: Some(sanitize(&result.url)),
        }
    }

    /// The local API's socket could not be served at launch.
    pub fn api_down(error: &str) -> Banner {
        Banner::note(format!(
            "The local API could not start ({error}): sh1ft in the panes cannot reach the app"
        ))
    }

    pub fn note(text: impl Into<String>) -> Banner {
        Banner {
            text: sanitize(&text.into()),
            url: None,
        }
    }

    /// The URL `cmd`-click opens: an `https://` one only.
    pub fn openable(&self) -> Option<&str> {
        self.url
            .as_deref()
            .filter(|url| url.starts_with("https://"))
    }
}

/// A merge request's number from its URL (`…/-/merge_requests/<iid>`), query, fragment and
/// trailing `/` aside.
pub(crate) fn mr_iid(url: &str) -> Option<u64> {
    let path = url.split(['?', '#']).next()?.trim_end_matches('/');
    let (head, iid) = path.rsplit_once('/')?;
    if !head.ends_with("/merge_requests") {
        return None;
    }
    iid.parse().ok()
}

/// The banner at the window's bottom, over the panes: `cmd`-click on the URL opens it, the
/// cross dismisses it.
pub(crate) fn banner(banner: &Banner, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let link = banner.url.clone().map(|url| {
        let openable = banner.openable().map(str::to_owned);
        div()
            .id("banner-url")
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.accent)
            .when(openable.is_some(), |d| d.cursor_pointer())
            .child(url)
            .on_click(move |event: &ClickEvent, _, cx| {
                if event.modifiers().platform
                    && let Some(url) = &openable
                {
                    cx.open_url(url);
                }
            })
    });
    let hint = banner.openable().map(|_| {
        div()
            .text_size(px(theme::TEXT_XS))
            .text_color(c.muted)
            .child("⌘-click to open")
    });
    div()
        .absolute()
        .bottom(px(theme::GAP * 2.))
        .right(px(theme::GAP * 2.))
        .child(
            theme::overlay(c)
                .id("banner")
                .max_w(px(560.))
                .px(px(12.))
                .py(px(8.))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(12.))
                .text_size(px(theme::TEXT_BODY))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_color(c.text).child(banner.text.clone()))
                        .children(link)
                        .children(hint),
                )
                .child(
                    div()
                        .id("banner-dismiss")
                        .flex_none()
                        .text_color(c.muted)
                        .cursor_pointer()
                        .child("✕")
                        .on_click(cx.listener(|w, _, _, cx| w.dismiss_banner(cx))),
                ),
        )
}

/// The offer's question: its answer, or Cancel.
pub(crate) fn offer_dialog(offer: &Offer, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let content = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.text)
                .child(offer.question()),
        )
        .child(
            div()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(offer.detail()),
        );
    dialog(
        c,
        content,
        dialog_button(c, "offer-cancel", "Cancel  ⎋", false)
            .on_click(cx.listener(|w, _, window, cx| w.answer_offer(false, window, cx))),
        dialog_button(c, "offer-accept", offer.accept_label(), true)
            .on_click(cx.listener(|w, _, window, cx| w.answer_offer(true, window, cx))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = "gitlab.example.invalid/hotel-vaulnaire/demo";

    fn result(url: &str, created: bool) -> MrOpenResult {
        MrOpenResult {
            url: url.to_owned(),
            created,
            project: PROJECT.to_owned(),
        }
    }

    #[test]
    fn the_notice_names_the_project_beside_the_url() {
        let url = "https://gitlab.example.invalid/hotel-vaulnaire/demo/-/merge_requests/3";
        let banner = Banner::opened(&result(url, true));
        assert_eq!(banner.text, format!("Merge request created on {PROJECT}"));
        assert_eq!(banner.openable(), Some(url));
        let banner = Banner::opened(&result(url, false));
        assert_eq!(
            banner.text,
            format!("Merge request already open on {PROJECT}")
        );
    }

    #[test]
    fn only_https_urls_open() {
        for url in [
            "http://gitlab.example.invalid/x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "HTTPS://gitlab.example.invalid/x",
        ] {
            assert_eq!(Banner::opened(&result(url, true)).openable(), None, "{url}");
        }
        assert_eq!(Banner::api_down("address in use").openable(), None);
    }

    #[test]
    fn mr_iid_reads_the_url() {
        let base = "https://gitlab.example.invalid/hotel-vaulnaire/demo/-";
        assert_eq!(mr_iid(&format!("{base}/merge_requests/14")), Some(14));
        assert_eq!(mr_iid(&format!("{base}/merge_requests/14/")), Some(14));
        assert_eq!(mr_iid(&format!("{base}/merge_requests/14?x")), Some(14));
        assert_eq!(
            mr_iid(&format!("{base}/merge_requests/14#note_1")),
            Some(14)
        );
        assert_eq!(mr_iid(&format!("{base}/issues/3")), None);
        assert_eq!(mr_iid(&format!("{base}/merge_requests/")), None);
        assert_eq!(mr_iid(&format!("{base}/merge_requests/x")), None);
    }

    #[test]
    fn the_glab_question_names_the_host() {
        let offer = Offer::GlabToken {
            terminal: "t1".into(),
            host: "gitlab.example.invalid".into(),
        };
        assert!(offer.question().contains("gitlab.example.invalid"));
        let ask = Offer::AskCommit {
            terminal: "t1".into(),
        };
        assert!(ask.detail().contains("\"Please commit your changes.\""));
    }
}
