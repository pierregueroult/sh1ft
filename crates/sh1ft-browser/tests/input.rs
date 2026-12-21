//! The owner's input on the real Chromium, and taking control away from the agents.

mod support;

use sh1ft_browser::{Browser, BrowserError, Control, MouseButton, OwnerInput};
use std::time::{Duration, Instant};
use support::{Profile, Server, evaluate, start};

const TIMEOUT: Duration = Duration::from_secs(10);

/// The center of `selector`, in page CSS pixels.
async fn center(browser: &Browser, selector: &str) -> (f64, f64) {
    let rect = evaluate(
        browser,
        &format!(
            "(() => {{ const r = document.querySelector('{selector}').getBoundingClientRect(); \
             return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
        ),
    )
    .await;
    (rect[0].as_f64().expect("x"), rect[1].as_f64().expect("y"))
}

async fn click(browser: &Browser, (x, y): (f64, f64)) {
    let page = browser.page();
    page.input(OwnerInput::MouseMove { x, y })
        .await
        .expect("move");
    for down in [true, false] {
        let input = if down {
            OwnerInput::MouseDown {
                x,
                y,
                button: MouseButton::Left,
                clicks: 1,
            }
        } else {
            OwnerInput::MouseUp {
                x,
                y,
                button: MouseButton::Left,
                clicks: 1,
            }
        };
        page.input(input).await.expect("click");
    }
}

/// Polls `expression` until it equals `expected`, for up to 2 s.
async fn eventually(browser: &Browser, expression: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let value = evaluate(browser, expression).await;
        if value == expected {
            return;
        }
        assert!(Instant::now() < deadline, "{expression} is {value}");
        smol::Timer::after(Duration::from_millis(20)).await;
    }
}

fn key(down: bool, key: &str, code: &str, text: Option<&str>) -> OwnerInput {
    OwnerInput::Key {
        down,
        key: key.into(),
        code: code.into(),
        text: text.map(str::to_owned),
        modifiers: 0,
    }
}

#[test]
fn an_owner_click_reaches_the_button() {
    let profile = Profile::new("input-click");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/button.html"), TIMEOUT)
            .await
            .expect("goto");
        let at = center(&browser, "#reserver").await;
        click(&browser, at).await;
        eventually(&browser, "document.title", "clicked").await;
        browser.close().await;
    });
}

#[test]
fn typed_text_lands_in_the_input() {
    let profile = Profile::new("input-text");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/input.html"), TIMEOUT)
            .await
            .expect("goto");
        let at = center(&browser, "#nom").await;
        click(&browser, at).await;
        page.input(OwnerInput::Text("Hôtel Brumelonde".into()))
            .await
            .expect("text");
        for (k, code, text) in [
            (" ", "Space", Some(" ")),
            ("x", "KeyX", Some("x")),
            ("Backspace", "Backspace", None),
            ("!", "Digit1", Some("!")),
        ] {
            page.input(key(true, k, code, text)).await.expect("down");
            page.input(key(false, k, code, None)).await.expect("up");
        }
        eventually(
            &browser,
            "document.querySelector('#nom').value",
            "Hôtel Brumelonde !",
        )
        .await;
        browser.close().await;
    });
}

#[test]
fn the_owner_in_control_blocks_agent_navigation() {
    let profile = Profile::new("input-control");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        assert_eq!(browser.control(), Control::Shared);
        browser.set_control(Control::Owner);
        assert_eq!(browser.control(), Control::Owner);
        let blocked = [
            page.goto(&server.url("/title.html"), TIMEOUT).await.err(),
            page.reload(TIMEOUT).await.err(),
            page.go_back(TIMEOUT).await.err(),
            page.go_forward(TIMEOUT).await.err(),
            page.resize(390, 844).await.err(),
        ];
        for error in blocked {
            assert_eq!(error, Some(BrowserError::OwnerHasControl));
        }
        page.screenshot(false)
            .await
            .expect("a screenshot still works");
        assert_eq!(page.info().await.expect("info").title, "Brumelonde");
        let at = (10.0, 10.0);
        page.input(OwnerInput::MouseMove { x: at.0, y: at.1 })
            .await
            .expect("the owner's input still works");
        browser.set_control(Control::Shared);
        let info = page
            .goto(&server.url("/title.html"), TIMEOUT)
            .await
            .expect("agents act again");
        assert_eq!(info.title, "Brumelonde - Chambres");
        browser.close().await;
    });
}
