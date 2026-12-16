//! HTTP stub on 127.0.0.1 only: no test here reaches the network or the Keychain.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

use sh1ft_forge::{ForgeError, GitLab};

const TOKEN: &str = "glpat-SECRET-demo-token";
const PROJECT: &str = "altelis-demo/hotel-vaulnaire-demo";

fn client(base: &str) -> GitLab {
    GitLab::with_base(base, TOKEN).unwrap()
}

/// Serves one canned response; the join handle yields the raw request.
fn serve_once(
    status_line: &'static str,
    extra_headers: &'static str,
    body: String,
) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/api/v4", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&mut stream);
        let response = format!(
            "HTTP/1.1 {status_line}\r\n{extra_headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        request
    });
    (base, handle)
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).unwrap();
        data.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&data);
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                return text.into_owned();
            }
        }
        if n == 0 {
            return String::from_utf8_lossy(&data).into_owned();
        }
    }
}

fn header_present(request: &str, name: &str, value: &str) -> bool {
    request.lines().any(|l| {
        l.to_ascii_lowercase()
            == format!(
                "{}: {}",
                name.to_ascii_lowercase(),
                value.to_ascii_lowercase()
            )
    })
}

#[test]
fn finds_open_mr() {
    let (base, request) = serve_once(
        "200 OK",
        "",
        r#"[{"web_url":"https://gitlab.example.invalid/altelis-demo/hotel-vaulnaire-demo/-/merge_requests/7","source_project_id":5,"target_project_id":5}]"#.into(),
    );
    let url = client(&base).open_mr(PROJECT, "feat/x y").unwrap();
    assert_eq!(
        url.as_deref(),
        Some("https://gitlab.example.invalid/altelis-demo/hotel-vaulnaire-demo/-/merge_requests/7")
    );
    let request = request.join().unwrap();
    let first = request.lines().next().unwrap();
    assert!(
        first.starts_with(
            "GET /api/v4/projects/altelis-demo%2Fhotel-vaulnaire-demo/merge_requests?"
        ),
        "{first}"
    );
    assert!(first.contains("state=opened"), "{first}");
    assert!(first.contains("source_branch=feat%2Fx%20y"), "{first}");
    assert!(header_present(
        &request,
        "Authorization",
        &format!("Bearer {TOKEN}")
    ));
}

#[test]
fn reads_the_default_branch() {
    let (base, request) = serve_once("200 OK", "", r#"{"id":5,"default_branch":"trunk"}"#.into());
    assert_eq!(client(&base).default_branch(PROJECT).unwrap(), "trunk");
    let request = request.join().unwrap();
    assert!(
        request.starts_with("GET /api/v4/projects/altelis-demo%2Fhotel-vaulnaire-demo HTTP/1.1"),
        "{request}"
    );
    assert!(header_present(
        &request,
        "Authorization",
        &format!("Bearer {TOKEN}")
    ));
}

#[test]
fn a_project_without_default_branch_is_a_bad_response() {
    let (base, _request) = serve_once("200 OK", "", r#"{"id":5,"default_branch":null}"#.into());
    assert!(matches!(
        client(&base).default_branch(PROJECT),
        Err(ForgeError::BadResponse)
    ));
}

#[test]
fn no_open_mr_gives_none() {
    let (base, _request) = serve_once("200 OK", "", "[]".into());
    assert_eq!(client(&base).open_mr(PROJECT, "feat/x").unwrap(), None);
}

#[test]
fn creates_draft_mr() {
    let (base, request) = serve_once(
        "201 Created",
        "",
        r#"{"web_url":"https://gitlab.example.invalid/m/1"}"#.into(),
    );
    let url = client(&base)
        .create_mr(PROJECT, "feat/x", "main", "Add rooms", "Body", true)
        .unwrap();
    assert_eq!(url, "https://gitlab.example.invalid/m/1");
    let request = request.join().unwrap();
    assert!(
        request.starts_with(
            "POST /api/v4/projects/altelis-demo%2Fhotel-vaulnaire-demo/merge_requests "
        ),
        "{request}"
    );
    assert!(header_present(
        &request,
        "Authorization",
        &format!("Bearer {TOKEN}")
    ));
    let body: serde_json::Value =
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["title"], "Draft: Add rooms");
    assert_eq!(body["source_branch"], "feat/x");
    assert_eq!(body["target_branch"], "main");
    assert_eq!(body["description"], "Body");
}

#[test]
fn non_draft_title_is_untouched() {
    let (base, request) = serve_once("201 Created", "", r#"{"web_url":"u"}"#.into());
    client(&base)
        .create_mr(PROJECT, "a", "main", "Add rooms", "", false)
        .unwrap();
    assert!(request.join().unwrap().contains(r#""title":"Add rooms""#));
}

#[test]
fn redirect_is_refused() {
    let (base, _request) = serve_once(
        "302 Found",
        "Location: http://127.0.0.1:1/elsewhere\r\n",
        String::new(),
    );
    let err = client(&base).open_mr(PROJECT, "feat/x").unwrap_err();
    assert_eq!(err, ForgeError::Redirect(302));
}

#[test]
fn client_error_without_message_is_a_status() {
    let (base, _request) = serve_once("404 Not Found", "", "{}".into());
    let err = client(&base).open_mr(PROJECT, "feat/x").unwrap_err();
    assert_eq!(err, ForgeError::Status(404));
}

#[test]
fn server_error_is_a_status() {
    let (base, _request) = serve_once(
        "503 Service Unavailable",
        "",
        "{\"message\":\"down\"}".into(),
    );
    assert_eq!(
        client(&base).open_mr(PROJECT, "x").unwrap_err(),
        ForgeError::Status(503)
    );
}

#[test]
fn error_hides_token() {
    let (base, _request) = serve_once("500 Internal Server Error", "", format!("boom {TOKEN}"));
    let gitlab = client(&base);
    let err = gitlab.open_mr(PROJECT, "feat/x").unwrap_err();
    // A port nobody listens on: a transport error.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_base = format!("http://{}/api/v4", closed.local_addr().unwrap());
    drop(closed);
    let transport = client(&dead_base).open_mr(PROJECT, "feat/x").unwrap_err();
    assert_eq!(transport, ForgeError::Network);
    for shown in [
        format!("{err}"),
        format!("{err:?}"),
        format!("{transport}"),
        format!("{transport:?}"),
        format!("{gitlab:?}"),
    ] {
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}

#[test]
fn oversized_body_is_refused() {
    let (base, _request) = serve_once("200 OK", "", format!("[{}]", " ".repeat(2 * 1024 * 1024)));
    let err = client(&base).open_mr(PROJECT, "feat/x").unwrap_err();
    assert_eq!(err, ForgeError::TooLarge);
}

#[test]
fn malformed_json_is_a_bad_response() {
    let (base, _request) = serve_once("200 OK", "", "not json".into());
    let err = client(&base).open_mr(PROJECT, "feat/x").unwrap_err();
    assert_eq!(err, ForgeError::BadResponse);
}

#[test]
fn empty_inputs_are_refused_before_any_request() {
    let client = client("http://127.0.0.1:1/api/v4");
    assert!(matches!(
        client.open_mr("", "x"),
        Err(ForgeError::InvalidInput(_))
    ));
    assert!(matches!(
        client.open_mr(PROJECT, "a\nb"),
        Err(ForgeError::InvalidInput(_))
    ));
}

#[test]
fn rejection_keeps_only_a_sanitized_message() {
    let body = serde_json::json!({
        "message": format!("Branch already exists for {TOKEN}\u{1b}[31m"),
        "other": "dropped",
    })
    .to_string();
    let (base, _request) = serve_once("422 Unprocessable Entity", "", body);
    let err = client(&base)
        .create_mr(PROJECT, "feat/x", "main", "t", "", false)
        .unwrap_err();
    let ForgeError::Rejected(422, msg) = &err else {
        panic!("{err:?}");
    };
    assert!(msg.contains("[redacted]"), "{msg}");
    assert!(!msg.contains("SECRET") && !msg.contains(TOKEN), "{msg}");
    assert!(!msg.chars().any(char::is_control), "{msg:?}");
    assert!(!msg.contains("dropped"));
}

#[test]
fn long_message_is_truncated() {
    let body = serde_json::json!({ "message": "x".repeat(500) }).to_string();
    let (base, _request) = serve_once("422 Unprocessable Entity", "", body);
    let err = client(&base)
        .create_mr(PROJECT, "feat/x", "main", "t", "", false)
        .unwrap_err();
    let ForgeError::Rejected(422, msg) = err else {
        panic!("{err:?}");
    };
    assert!(msg.chars().count() <= 200, "{}", msg.chars().count());
}

#[test]
fn fork_mr_with_the_same_branch_does_not_match() {
    let body = r#"[
        {"web_url":"https://gitlab.example.invalid/fork","source_project_id":99,"target_project_id":5},
        {"web_url":"https://gitlab.example.invalid/unknown"}
    ]"#;
    let (base, _request) = serve_once("200 OK", "", body.into());
    assert_eq!(client(&base).open_mr(PROJECT, "feat/x"), Ok(None));
}

#[test]
fn with_base_refuses_a_bad_token() {
    for bad in ["", "a b"] {
        assert!(
            GitLab::with_base("http://127.0.0.1:1/api/v4", bad).is_err(),
            "{bad:?}"
        );
    }
}
