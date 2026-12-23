//! `request <n>`: one kept request with its bodies, read from Chromium while it still holds
//! them. Chromium drops a body when a new document commits and when its buffer is full: a body
//! it no longer holds is said gone, never guessed.

use crate::logs::cut;
use crate::page::before;
use crate::{Browser, BrowserError, RequestEntry, TaskRecord, base64};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// The headers whose values are secrets, shown by their length only.
const SECRETS: [&str; 4] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
];

/// A header value is cut at this many characters.
const HEADER_LIMIT: usize = 2_000;

/// What a stopped browser leaves of a body.
const STOPPED: &str = "the browser stopped since";

/// Why the bodies of a request the owner sent are not read: a sign-in's password or token
/// would reach the agent's transcript.
const OWNER_SENT: &str = "sent while the owner had control";

#[derive(Debug, Clone, PartialEq)]
pub struct RequestDetail {
    /// The request as kept, its secret headers masked and every header value cut.
    pub entry: RequestEntry,
    /// The request's body (a POST's form or JSON), when it had one and Chromium holds it.
    pub post_data: Option<String>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// A text body, decoded from UTF-8.
    Text(String),
    /// Any other body, and the extension of its MIME type.
    Binary(Vec<u8>, &'static str),
    /// Chromium no longer holds it, or never had it: why.
    Gone(String),
    /// The response has not ended yet.
    Pending,
}

/// The request numbered `n` in the task's record, its bodies from `browser` when one lives,
/// both read within `timeout`, the command's: a body not read by then is said gone. Without a
/// browser (an idle stop, a crash) the request is still answered, its body gone. A request sent
/// while the owner had control never has its bodies read: both are said hidden.
pub async fn request_detail(
    record: &TaskRecord,
    browser: Option<&Browser>,
    n: u64,
    timeout: Duration,
) -> Result<RequestDetail, BrowserError> {
    let deadline = Instant::now() + timeout;
    let mut entry = record.request_entry(n)?;
    let redirected = record
        .requests(true)
        .iter()
        .any(|later| later.n > entry.n && later.request_id == entry.request_id);
    let (post_data, body) = match browser {
        _ if entry.owner_control => (
            entry
                .has_post_data
                .then(|| format!("<hidden, {OWNER_SENT}>")),
            Body::Gone(format!("hidden, {OWNER_SENT}")),
        ),
        None => (None, Body::Gone(STOPPED.to_owned())),
        Some(browser) => {
            let post_data = post_data(browser, &entry, deadline).await;
            let body = body(browser, &entry, redirected, deadline).await;
            (post_data, body)
        }
    };
    entry.request_headers = mask_headers(&entry.request_headers);
    entry.response_headers = mask_headers(&entry.response_headers);
    Ok(RequestDetail {
        entry,
        post_data,
        body,
    })
}

/// The headers with the values of `Authorization`, `Proxy-Authorization`, `Cookie` and
/// `Set-Cookie` as `<hidden, N characters>`, and every other value cut at 2,000 characters.
pub fn mask_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let secret = SECRETS.iter().any(|s| name.eq_ignore_ascii_case(s));
            let shown = if secret {
                format!("<hidden, {} characters>", value.chars().count())
            } else {
                cut(value, HEADER_LIMIT)
            };
            (name.clone(), shown)
        })
        .collect()
}

/// The file extension of a body of `mime`, from a fixed list, `bin` for any other.
pub fn extension(mime: &str) -> &'static str {
    let essence = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        "application/json" => "json",
        "text/html" | "application/xhtml+xml" => "html",
        "text/plain" => "txt",
        "text/javascript" | "application/javascript" | "application/x-javascript" => "js",
        "text/css" => "css",
        "text/xml" | "application/xml" => "xml",
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        other if other.ends_with("+json") => "json",
        other if other.ends_with("+xml") => "xml",
        _ => "bin",
    }
}

/// Whether a body of `mime` is text when its bytes are UTF-8.
fn textual(mime: &str) -> bool {
    matches!(
        extension(mime),
        "json" | "html" | "txt" | "js" | "css" | "xml"
    ) || mime.trim_start().to_ascii_lowercase().starts_with("text/")
}

async fn post_data(browser: &Browser, entry: &RequestEntry, deadline: Instant) -> Option<String> {
    let params = json!({"requestId": entry.request_id});
    let reply = call(
        browser,
        entry,
        "Network.getRequestPostData",
        params,
        deadline,
    )
    .await;
    reply.ok()?["postData"].as_str().map(str::to_owned)
}

async fn body(
    browser: &Browser,
    entry: &RequestEntry,
    redirected: bool,
    deadline: Instant,
) -> Body {
    if redirected {
        return Body::Gone("a redirect has no body of its own".to_owned());
    }
    if let (Some(failure), None) = (&entry.failure, entry.status) {
        return Body::Gone(format!("no response: {failure}"));
    }
    if entry.ended.is_none() {
        return Body::Pending;
    }
    let params = json!({"requestId": entry.request_id});
    match call(browser, entry, "Network.getResponseBody", params, deadline).await {
        Ok(reply) => decode(&reply, entry.mime.as_deref().unwrap_or_default()),
        Err(BrowserError::Closed) => Body::Gone(STOPPED.to_owned()),
        Err(BrowserError::Protocol { message, .. }) => Body::Gone(message),
        Err(error) => Body::Gone(error.to_string()),
    }
}

/// `Network.getResponseBody`'s reply as text when the MIME type says text and the bytes are
/// UTF-8, else as bytes.
fn decode(reply: &Value, mime: &str) -> Body {
    let body = reply["body"].as_str().unwrap_or_default();
    let bytes = if reply["base64Encoded"] == true {
        match base64::decode(body) {
            Some(bytes) => bytes,
            None => return Body::Gone("the body is not base64".to_owned()),
        }
    } else {
        body.as_bytes().to_vec()
    };
    if textual(mime) {
        match String::from_utf8(bytes) {
            Ok(text) => Body::Text(text),
            Err(error) => Body::Binary(error.into_bytes(), extension(mime)),
        }
    } else {
        Body::Binary(bytes, extension(mime))
    }
}

/// A read of the session that last reported the request, in the queue's slot while sent,
/// answered before `deadline`.
async fn call(
    browser: &Browser,
    entry: &RequestEntry,
    method: &str,
    params: Value,
    deadline: Instant,
) -> Result<Value, BrowserError> {
    let read = browser.page().queued(Some(&entry.session), method, params);
    before(deadline, read, || method.to_owned()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_shown_by_their_length() {
        let headers = vec![
            ("Set-Cookie".to_owned(), "session=brumelonde".to_owned()),
            ("authorization".to_owned(), "Bearer é".to_owned()),
            ("Proxy-Authorization".to_owned(), "Basic x".to_owned()),
            ("COOKIE".to_owned(), "a=1".to_owned()),
            ("X-Api-Key".to_owned(), "visible".to_owned()),
            ("X-Long".to_owned(), "v".repeat(3_000)),
        ];
        let masked = mask_headers(&headers);
        assert_eq!(masked[0].1, "<hidden, 18 characters>");
        assert_eq!(
            masked[1].1, "<hidden, 8 characters>",
            "characters, not bytes"
        );
        assert_eq!(masked[2].1, "<hidden, 7 characters>");
        assert_eq!(masked[3].1, "<hidden, 3 characters>");
        assert_eq!(masked[4].1, "visible");
        assert_eq!(masked[5].1.chars().count(), 2_000);
    }

    #[test]
    fn the_extension_comes_from_the_mime_type() {
        for (mime, ext) in [
            ("application/json; charset=utf-8", "json"),
            ("application/problem+json", "json"),
            ("text/html", "html"),
            ("text/plain", "txt"),
            ("text/javascript", "js"),
            ("text/css", "css"),
            ("image/svg+xml", "xml"),
            ("IMAGE/PNG", "png"),
            ("image/jpeg", "jpg"),
            ("image/gif", "gif"),
            ("image/webp", "webp"),
            ("application/pdf", "pdf"),
            ("application/octet-stream", "bin"),
            ("", "bin"),
        ] {
            assert_eq!(extension(mime), ext, "{mime}");
        }
    }

    #[test]
    fn a_body_is_text_only_when_its_type_and_bytes_say_so() {
        let plain = json!({"body": "prêt", "base64Encoded": false});
        assert_eq!(decode(&plain, "text/plain"), Body::Text("prêt".into()));
        // "AAEC" is the bytes 0, 1, 2.
        let bytes = json!({"body": "AAEC", "base64Encoded": true});
        assert_eq!(
            decode(&bytes, "image/png"),
            Body::Binary(vec![0, 1, 2], "png")
        );
        let invalid = json!({"body": "/w==", "base64Encoded": true});
        assert_eq!(
            decode(&invalid, "application/json"),
            Body::Binary(vec![0xff], "json")
        );
        assert_eq!(
            decode(
                &json!({"body": "{}", "base64Encoded": false}),
                "text/event-stream"
            ),
            Body::Text("{}".into())
        );
    }
}
