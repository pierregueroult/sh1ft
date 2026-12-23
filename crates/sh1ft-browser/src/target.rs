//! What a command's target names: a reference from a snapshot (`e5`, `f2e4`), or a selector of
//! the main frame, written as Playwright's locator (`getByRole('button', { name: 'Save' })`) or
//! as CSS. `snapshot`, `eval` and `screenshot` resolve their target here.

use crate::inject::{self, Injected, Resolved};
use crate::scope::Scope;
use crate::snapshot::{self, GONE_GRACE};
use crate::{BrowserError, Page, locator};
use std::time::{Duration, Instant};

/// While a selector matches nothing, it is looked for again this often.
const NO_MATCH_PAUSE: Duration = Duration::from_millis(100);

/// A selector that matched nothing is answered as such this long before the deadline, rather
/// than by the command's own timeout when a later look runs past it.
const NO_MATCH_EARLY: Duration = Duration::from_millis(50);

/// The hint of a selector that matched nothing: selectors read the main frame only.
const IFRAME_HINT: &str =
    "an element inside an iframe is reached through its reference from snapshot";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A reference from a snapshot.
    Ref(String),
    /// A selector for the injected script: a locator turned into Playwright's selector, or CSS.
    Selector(String),
}

impl Target {
    /// What names the element in a file or an error: the reference, or `element`.
    pub(crate) fn label(&self) -> String {
        match self {
            Target::Ref(reference) => reference.clone(),
            Target::Selector(_) => "element".to_owned(),
        }
    }
}

/// The target `input` names; a locator outside the accepted forms is refused with them.
pub fn parse(input: &str) -> Result<Target, BrowserError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(BrowserError::Refused(
            "the target is empty: give a reference from snapshot (e5), a locator or a CSS \
             selector"
                .to_owned(),
        ));
    }
    if reference_seq(input).is_some() {
        return Ok(Target::Ref(input.to_owned()));
    }
    locator::to_selector(input)
        .map(Target::Selector)
        .map_err(BrowserError::Refused)
}

/// The element a target names, alive while this value is: its `objectId` belongs to the
/// value's own object group, released when it is dropped.
pub struct Element {
    pub frame_id: String,
    pub session: String,
    /// The element in the frame's `sh1ft` world.
    pub object: String,
    /// The reference (`e5`), or `element` for a selector: what names it in a file or an error.
    pub label: String,
    pub(crate) injected: Injected,
    pub(crate) scope: Scope,
}

/// The element `target` names, looked for until `deadline`: a reference in its frame's table,
/// else a selector of the main frame, which must match exactly one element. A selector that
/// matches nothing is looked for again, on the new document when the page navigates.
pub(crate) async fn element(
    page: &Page,
    target: &str,
    deadline: Instant,
) -> Result<Element, BrowserError> {
    let scope = page.scope();
    match parse(target)? {
        Target::Ref(reference) => by_reference(page, scope, &reference, deadline).await,
        Target::Selector(selector) => by_selector(page, scope, target, &selector, deadline).await,
    }
}

async fn by_reference(
    page: &Page,
    scope: Scope,
    reference: &str,
    deadline: Instant,
) -> Result<Element, BrowserError> {
    let stale = || BrowserError::StaleRef {
        reference: reference.to_owned(),
    };
    let frame_id = reference_seq(reference)
        .and_then(|seq| inject::frame_of_seq(page, seq))
        .filter(|frame_id| page.frame(frame_id).is_some())
        .ok_or_else(stale)?;
    let injected = inject::instance(page, &frame_id, left(deadline)).await?;
    let object = inject::ref_of(page, &injected, &scope, reference)
        .await
        .map_err(|error| snapshot::in_document(page, &injected, error))?
        .ok_or_else(stale)?;
    Ok(Element {
        frame_id,
        session: injected.session.clone(),
        object,
        label: reference.to_owned(),
        injected,
        scope,
    })
}

async fn by_selector(
    page: &Page,
    scope: Scope,
    target: &str,
    selector: &str,
    deadline: Instant,
) -> Result<Element, BrowserError> {
    let mut looked = false;
    loop {
        let look = look(page, &scope, target, selector, deadline);
        let found = if looked {
            let give_up = deadline.checked_sub(NO_MATCH_EARLY).unwrap_or(deadline);
            let late = async {
                smol::Timer::at(give_up).await;
                Err(no_match(target))
            };
            smol::future::or(look, late).await?
        } else {
            look.await?
        };
        match found {
            Look::Found(injected, object) => {
                return Ok(Element {
                    frame_id: injected.frame_id.clone(),
                    session: injected.session.clone(),
                    object,
                    label: Target::Selector(String::new()).label(),
                    injected,
                    scope,
                });
            }
            Look::Left => {}
            Look::Nothing if Instant::now() + NO_MATCH_PAUSE >= deadline => {
                return Err(no_match(target));
            }
            Look::Nothing => {
                smol::Timer::after(NO_MATCH_PAUSE).await;
                looked = true;
            }
        }
    }
}

/// What one look for a selector saw.
enum Look {
    /// The one element, in the world of `Injected`.
    Found(Injected, String),
    /// Nothing matches yet.
    Nothing,
    /// The document was left during the look: look in the new one at once.
    Left,
}

/// One look for `selector` in the main frame's current document, or the answer to give.
async fn look(
    page: &Page,
    scope: &Scope,
    target: &str,
    selector: &str,
    deadline: Instant,
) -> Result<Look, BrowserError> {
    let injected = inject::instance(page, page.main_frame_id(), left(deadline)).await?;
    let resolved = match inject::resolve(page, &injected, scope, selector, true).await {
        Ok(resolved) => resolved,
        Err(error) => {
            let error = snapshot::in_document(page, &injected, error);
            if left_document(page, &injected, &error, deadline).await? {
                return Ok(Look::Left);
            }
            return Err(not_a_selector(page, &injected, target, selector, error).await);
        }
    };
    match resolved {
        Resolved::One(object) => Ok(Look::Found(injected, object)),
        Resolved::Many { count, detail } => Err(BrowserError::StrictMode {
            target: target.to_owned(),
            count,
            detail,
        }),
        Resolved::None => Ok(Look::Nothing),
    }
}

/// Whether `error` came from a document the page has left, or is leaving: the caller then
/// looks in the new one. Chromium can say a context is gone before its events reach the page,
/// so a gone context is given a moment to show a new generation.
async fn left_document(
    page: &Page,
    injected: &Injected,
    error: &BrowserError,
    deadline: Instant,
) -> Result<bool, BrowserError> {
    if matches!(error, BrowserError::Navigated) {
        return Ok(true);
    }
    if !snapshot::is_gone(error) {
        return Ok(false);
    }
    let grace = deadline.min(Instant::now() + GONE_GRACE);
    snapshot::new_document(page, &injected.frame_id, Some(injected.generation), grace).await
}

/// A selector the script cannot parse is refused with the script's reason; any other error is
/// the answer as it is.
async fn not_a_selector(
    page: &Page,
    injected: &Injected,
    target: &str,
    selector: &str,
    error: BrowserError,
) -> BrowserError {
    match inject::parse_and_check(page, injected, selector).await {
        Ok(Err(reason)) => BrowserError::Refused(format!("{target} is not a selector: {reason}")),
        _ => error,
    }
}

/// A selector that matched nothing in the main frame.
pub(crate) fn no_match(target: &str) -> BrowserError {
    BrowserError::NoMatch {
        target: target.to_owned(),
        hint: Some(IFRAME_HINT.to_owned()),
    }
}

/// The frame number of a reference (`e5` is 0, `f2e4` is 2), or `None` for anything else.
pub(crate) fn reference_seq(target: &str) -> Option<u32> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (frame, number) = target.split_once('e')?;
    if !digits(number) {
        return None;
    }
    match frame.strip_prefix('f') {
        None if frame.is_empty() => Some(0),
        Some(seq) if digits(seq) => seq.parse().ok().filter(|&seq| seq > 0),
        _ => None,
    }
}

pub(crate) fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_names_its_frame() {
        assert_eq!(reference_seq("e5"), Some(0));
        assert_eq!(reference_seq("f2e14"), Some(2));
        for not_one in [
            "", "e", "f2e", "fe5", "f0e5", "e5x", "x5", "button", "#e5", "f2x4",
        ] {
            assert_eq!(reference_seq(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn a_target_is_a_reference_a_locator_or_css() {
        assert_eq!(parse(" e5 "), Ok(Target::Ref("e5".into())));
        assert_eq!(parse("f2e4"), Ok(Target::Ref("f2e4".into())));
        assert_eq!(
            parse("getByTestId('book')"),
            Ok(Target::Selector(
                "internal:testid=[data-testid=\"book\"s]".into()
            ))
        );
        assert_eq!(parse("#e5"), Ok(Target::Selector("#e5".into())));
        assert!(matches!(
            parse("frameLocator('#x')"),
            Err(BrowserError::Refused(_))
        ));
        assert!(matches!(parse("  "), Err(BrowserError::Refused(_))));
    }
}
