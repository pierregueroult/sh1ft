//! The window's side of GitLab: the merge request from a diff pane (`m`), the questions its
//! refusals ask, the notice with its URL, and the palette's token input.

use gpui::{AppContext, Context, KeyDownEvent, Window};
use sh1ft_api::{ApiError, ErrorCode, MrOpenResult};
use sh1ft_forge::{default_glab_files, glab_token};

use super::WorkspaceWindow;
use crate::api::handlers::ApiHandler;
use crate::api::mr::{ForgeTokens, MrRefused, MrRequest};
use crate::api::server::Caller;
use crate::diff::mr::{Banner, COMMIT_REQUEST, Offer, mr_iid};
use crate::palette::{self, Shown, TokenInput};

impl WorkspaceWindow {
    /// `m` on a diff pane: opens its task's merge request as the owner, through the same
    /// handler as the socket's requests; nothing while one is being opened or once its
    /// terminal is gone.
    pub(super) fn open_mr_focused(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.focused_diff().cloned() else {
            return;
        };
        let terminal = view.read(cx).terminal().to_owned();
        self.open_mr_of(terminal, cx);
    }

    /// Opens the merge request of the task `terminal`'s diff pane shows.
    pub(super) fn open_mr_of(&mut self, terminal: String, cx: &mut Context<Self>) {
        let Some(view) = self.diffs.get(&terminal).cloned() else {
            return;
        };
        let Some(cwd) = view.update(cx, |view, cx| view.begin_mr(cx)) else {
            return;
        };
        let Some(handler) = cx.try_global::<ApiHandler>().map(|h| h.0.clone()) else {
            let refused = MrRefused::from(ApiError {
                code: ErrorCode::Internal,
                message: "the local API is not running: no merge request can be opened".into(),
                detail: None,
            });
            self.mr_answered(&terminal, Err(refused), cx);
            return;
        };
        let work = cx.background_spawn(async move {
            handler
                .open_mr(&Caller::Owner, cwd, MrRequest::default())
                .await
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |w, cx| w.mr_answered(&terminal, result, cx));
        })
        .detach();
    }

    /// The merge request's answer: its URL in the window's notice, or the refusal in the pane's
    /// header, with a question when the owner can fix it from here.
    fn mr_answered(
        &mut self,
        terminal: &str,
        result: Result<MrOpenResult, MrRefused>,
        cx: &mut Context<Self>,
    ) {
        let notice = match result {
            Ok(opened) => {
                self.record_mr(terminal, &opened.url);
                self.banner = Some(Banner::opened(&opened));
                None
            }
            Err(MrRefused { error, host }) => {
                match (error.code, host) {
                    (ErrorCode::NoForgeToken, Some(host)) => self.offer_glab(terminal, host, cx),
                    (ErrorCode::UncommittedChanges, _) => self.ask(
                        Offer::AskCommit {
                            terminal: terminal.to_owned(),
                        },
                        cx,
                    ),
                    _ => {}
                }
                Some(error.message)
            }
        };
        if let Some(view) = self.diffs.get(terminal).cloned() {
            view.update(cx, |view, cx| view.mr_done(notice, cx));
        }
        cx.notify();
    }

    /// Keeps the merge request's number under the checkout and branch of `terminal`, for its
    /// task's row; nothing outside a branch.
    fn record_mr(&mut self, terminal: &str, url: &str) {
        let key = self
            .workspace
            .pane(terminal)
            .and_then(|p| p.project.as_ref())
            .and_then(|p| Some((p.checkout.clone(), p.branch.clone()?)));
        if let (Some(key), Some(iid)) = (key, mr_iid(url)) {
            self.workspace.mrs.insert(key, iid);
        }
    }

    /// Offers `glab`'s token for `host` when its config holds one; the file is read off the UI
    /// thread and the token is not kept: only whether there is one.
    fn offer_glab(&mut self, terminal: &str, host: String, cx: &mut Context<Self>) {
        let probe = host.clone();
        let found =
            cx.background_spawn(async move { glab_token(&probe, &default_glab_files()).is_some() });
        let terminal = terminal.to_owned();
        cx.spawn(async move |this, cx| {
            if found.await {
                let _ = this.update(cx, |w, cx| w.ask(Offer::GlabToken { terminal, host }, cx));
            }
        })
        .detach();
    }

    /// Asks `offer`, unless another question is open, the owner is typing a token (the palette
    /// stays), or its diff pane went.
    fn ask(&mut self, offer: Offer, cx: &mut Context<Self>) {
        let busy = self.mr_offer.is_some()
            || matches!(self.palette, Some(Shown::Token(_)))
            || self.quit_confirm.is_some()
            || self.send_confirm.is_some()
            || self.close_confirm.is_some()
            || self.confirm.is_some();
        if busy || !self.diffs.contains_key(offer.terminal()) {
            return;
        }
        self.palette = None;
        self.mr_offer = Some(offer);
        cx.notify();
    }

    /// The owner's answer to the offer; then the focus comes back.
    pub(crate) fn answer_offer(
        &mut self,
        accept: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(offer) = self.mr_offer.take() else {
            return;
        };
        if accept {
            match offer {
                Offer::GlabToken { terminal, host } => self.copy_glab_token(terminal, host, cx),
                Offer::AskCommit { terminal } => self.ask_commit(terminal, cx),
            }
        }
        self.refocus(window, cx);
        cx.notify();
    }

    /// While an offer waits, enter accepts, escape declines and other keys do nothing.
    pub(super) fn offer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "enter" => self.answer_offer(true, window, cx),
            "escape" => self.answer_offer(false, window, cx),
            _ => {}
        }
    }

    /// Copies `glab`'s token for `host` to sh1ft's store, then opens the merge request again.
    fn copy_glab_token(&mut self, terminal: String, host: String, cx: &mut Context<Self>) {
        let Some(store) = cx.try_global::<ForgeTokens>().map(|t| t.0.clone()) else {
            return;
        };
        let copied = cx.background_spawn(async move {
            let token = glab_token(&host, &default_glab_files())
                .ok_or_else(|| format!("glab no longer holds a token for {host}"))?;
            store
                .set(&host, &token)
                .map_err(|e| format!("the token for {host} could not be kept: {e}"))
        });
        cx.spawn(async move |this, cx| {
            let copied = copied.await;
            let _ = this.update(cx, |w, cx| {
                crate::settings::refresh_hosts(cx);
                match copied {
                    Ok(()) => w.open_mr_of(terminal, cx),
                    Err(message) => {
                        if let Some(view) = w.diffs.get(&terminal).cloned() {
                            view.update(cx, |view, cx| view.set_notice(Some(message), cx));
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Sends [`COMMIT_REQUEST`] to the agent with `terminal.send`, never forced.
    fn ask_commit(&mut self, terminal: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let target = terminal.clone();
        let sent = cx.background_spawn(async move { client.send(&target, COMMIT_REQUEST).await });
        cx.spawn(async move |this, cx| {
            let notice = match sent.await {
                Ok(()) => "Asked the agent to commit its changes.".to_owned(),
                Err(error) => format!("The agent was not asked ({error})."),
            };
            let _ = this.update(cx, |w, cx| {
                if let Some(view) = w.diffs.get(&terminal).cloned() {
                    view.update(cx, |view, cx| view.set_notice(Some(notice), cx));
                }
            });
        })
        .detach();
    }

    /// Shows `banner` over the panes until dismissed.
    pub fn show_banner(&mut self, banner: Banner, cx: &mut Context<Self>) {
        self.banner = Some(banner);
        cx.notify();
    }

    /// The window's notice, if any.
    pub fn banner(&self) -> Option<&Banner> {
        self.banner.as_ref()
    }

    pub(crate) fn dismiss_banner(&mut self, cx: &mut Context<Self>) {
        self.banner = None;
        cx.notify();
    }

    /// The question a merge request's refusal asks, if one waits.
    pub fn mr_offer(&self) -> Option<&Offer> {
        self.mr_offer.as_ref()
    }

    /// The palette's input for a GitLab host and its token.
    pub fn open_token_input(&mut self, cx: &mut Context<Self>) {
        self.palette = Some(Shown::Token(TokenInput::default()));
        cx.notify();
    }

    /// A key in the token input: the host, then the token (typed or pasted, never shown).
    pub(super) fn token_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let pasted = (key.modifiers.platform && key.key == "v")
            .then(|| cx.read_from_clipboard().and_then(|item| item.text()))
            .flatten();
        let Some(Shown::Token(input)) = self.palette.as_mut() else {
            return;
        };
        match key.key.as_str() {
            "escape" => return self.close_palette(window, cx),
            "enter" => return self.token_entered(window, cx),
            "backspace" => {
                input.text.pop();
            }
            _ => {
                let text = pasted.or_else(|| palette::typed(key)).unwrap_or_default();
                input.text.extend(
                    text.chars()
                        .filter(|c| !c.is_whitespace() && !c.is_control()),
                );
            }
        }
        cx.notify();
    }

    /// Enter in the token input: takes the host, or keeps the token for it and closes.
    fn token_entered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Shown::Token(input)) = self.palette.as_mut() else {
            return;
        };
        let Some(host) = input.host.clone() else {
            match palette::host_of(&input.text) {
                Some(host) => {
                    input.host = Some(host);
                    input.text.clear();
                    input.problem = None;
                }
                None => {
                    input.problem =
                        Some("Not a host name: type it as the repository's URL names it.".into());
                }
            }
            cx.notify();
            return;
        };
        if input.text.is_empty() {
            return;
        }
        let token = std::mem::take(&mut input.text);
        self.close_palette(window, cx);
        keep_token(host, token, cx);
    }
}

/// Keeps `token` for `host` in sh1ft's store off the UI thread, then says so in the window's
/// notice (never the token) and lists the host in the settings.
fn keep_token(host: String, token: String, cx: &mut Context<WorkspaceWindow>) {
    let Some(store) = cx.try_global::<ForgeTokens>().map(|t| t.0.clone()) else {
        return;
    };
    let shown = host.clone();
    let kept = cx.background_spawn(async move { store.set(&host, &token) });
    cx.spawn(async move |this, cx| {
        let banner = match kept.await {
            Ok(()) => Banner::note(format!("GitLab token kept for {shown}")),
            Err(error) => Banner::note(format!("The token for {shown} was not kept: {error}")),
        };
        let _ = this.update(cx, |w, cx| {
            crate::settings::refresh_hosts(cx);
            w.show_banner(banner, cx);
        });
    })
    .detach();
}
