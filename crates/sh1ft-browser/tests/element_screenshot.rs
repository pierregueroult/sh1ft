//! `screenshot <target>` on the real Chromium: each image is the element's box at scale 2, once
//! the element is visible and stable, wherever it is.
//!
//! Each `// Playwright 1.66.1:` comment says what `locator.screenshot()` of `playwright-core`
//! 1.66.1 gave on `slide.html` (the cross-origin frame on `localhost`), run once by hand in a
//! scratch folder outside the repository: `chromium.launch({ executablePath: <the pinned
//! Chromium>, headless: true })` at 1280 x 800, scale 2, the fixtures served on 127.0.0.1 by a
//! small Node server, the PNG's size read from its header.

mod support;

use sh1ft_browser::{Browser, BrowserError, Control};
use std::time::{Duration, Instant};
use support::{Profile, Server, png_size, start};

const TIMEOUT: Duration = Duration::from_secs(10);

async fn open_slide(browser: &Browser, server: &Server) -> Instant {
    let cross = server.url_on("localhost", "/frames-child.html");
    let url = server.url(&format!("/slide.html?cross={cross}"));
    browser.page().goto(&url, TIMEOUT).await.expect("goto");
    Instant::now()
}

async fn shot(browser: &Browser, target: &str) -> (Vec<u8>, String) {
    browser
        .page()
        .element_screenshot(target, TIMEOUT)
        .await
        .unwrap_or_else(|error| panic!("{target}: {error:?}"))
}

#[test]
fn a_button_that_slides_in() {
    let profile = Profile::new("shot-slide");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let loaded = open_slide(&browser, &server).await;
        let (png, label) = shot(&browser, "#glisse").await;
        // Playwright 1.66.1: 240 x 80 for the 120 x 40 button, after 928 ms of waiting for it
        // to be stable.
        assert_eq!(png_size(&png), (240, 80));
        assert_eq!(label, "element");
        // The slide takes 800 ms from the load: the shot waited for its end.
        assert!(
            loaded.elapsed() >= Duration::from_millis(600),
            "captured after {:?}",
            loaded.elapsed()
        );
        let left = support::evaluate(
            &browser,
            "document.getElementById('glisse').getBoundingClientRect().x",
        )
        .await;
        assert_eq!(left, 30, "the slide had ended");
        browser.close().await;
    });
}

#[test]
fn a_button_below_the_fold() {
    let profile = Profile::new("shot-below");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_slide(&browser, &server).await;
        let (png, _) = shot(&browser, "getByRole('button', { name: 'Confirmer' })").await;
        // Playwright 1.66.1: 240 x 80.
        assert_eq!(png_size(&png), (240, 80));
        browser.close().await;
    });
}

#[test]
fn an_element_taller_than_the_viewport() {
    let profile = Profile::new("shot-tall");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_slide(&browser, &server).await;
        let (png, _) = shot(&browser, "#haute").await;
        // Playwright 1.66.1: 600 x 2400, the 300 x 1200 element whole.
        assert_eq!(png_size(&png), (600, 2400));
        // The viewport is left as it was.
        assert_eq!(support::evaluate(&browser, "innerHeight").await, 800);
        browser.close().await;
    });
}

#[test]
fn a_button_in_the_cross_origin_iframe() {
    let profile = Profile::new("shot-cross");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_slide(&browser, &server).await;
        let page = browser.page();
        let yaml = page.snapshot(None, None, TIMEOUT).await.expect("snapshot");
        let line = yaml
            .lines()
            .find(|line| line.contains("button \"Réserver un soin\""))
            .expect("the frame's button");
        let start = line.find("[ref=").expect("a reference") + "[ref=".len();
        let reference = line[start..start + line[start..].find(']').expect("its end")].to_owned();
        // Scrolled away first: the frame is out of view. Playwright 1.66.1 then waits for the
        // button to be stable until its 30 s timeout.
        support::evaluate(&browser, "scrollTo(0, 2000); true").await;
        let (png, label) = shot(&browser, &reference).await;
        // Playwright 1.66.1, the frame in view: 234 x 44 for the 116.77 x 21.5 button.
        assert_eq!(png_size(&png), (234, 44));
        assert_eq!(label, reference);
        // Where the image was taken: the button made solid red on a blue frame, every pixel of
        // its shot must be red. Playwright 1.66.1 places its clip by the iframe's border box,
        // 6 + 4 px off here, and its shot starts on the frame's blue.
        page.eval(
            "el => { el.style.cssText = 'position: absolute; left: 10px; top: 10px; \
             width: 100px; height: 20px; padding: 0; border: 0; border-radius: 0; \
             background: rgb(255, 0, 0); color: rgb(255, 0, 0)'; \
             el.ownerDocument.body.style.background = 'rgb(0, 0, 255)'; }",
            Some(&reference),
            TIMEOUT,
        )
        .await
        .expect("restyle");
        let (red, _) = shot(&browser, &reference).await;
        assert_eq!(png_size(&red), (200, 40));
        assert_eq!(
            not_red(&browser, &red).await,
            0,
            "every pixel is the button's"
        );
        browser.close().await;
    });
}

/// How many pixels of `png` are not red, decoded by the page itself.
async fn not_red(browser: &Browser, png: &[u8]) -> u64 {
    let decode = format!(
        "(async () => {{
           const bytes = new Uint8Array({png:?});
           const image = await createImageBitmap(new Blob([bytes], {{ type: 'image/png' }}));
           const canvas = new OffscreenCanvas(image.width, image.height);
           const context = canvas.getContext('2d');
           context.drawImage(image, 0, 0);
           const data = context.getImageData(0, 0, image.width, image.height).data;
           let count = 0;
           for (let i = 0; i < data.length; i += 4) {{
             if (data[i] < 250 || data[i + 1] > 5 || data[i + 2] > 5) count++;
           }}
           return count;
         }})()"
    );
    let count = browser
        .page()
        .eval(&decode, None, TIMEOUT)
        .await
        .expect("decoded");
    count.parse().expect("a count")
}

#[test]
fn a_hidden_element_times_out_saying_why() {
    let profile = Profile::new("shot-hidden");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_slide(&browser, &server).await;
        support::evaluate(
            &browser,
            "document.getElementById('bas').style.visibility = 'hidden'; true",
        )
        .await;
        let answer = browser
            .page()
            .element_screenshot("#bas", Duration::from_secs(1))
            .await;
        assert_eq!(
            answer.map(|(_, label)| label),
            Err(BrowserError::Timeout("element: not visible".into()))
        );
        // Allowed while the owner has control: it only reads the page.
        browser.set_control(Control::Owner);
        let (png, _) = shot(&browser, "#glisse").await;
        assert_eq!(png_size(&png), (240, 80));
        browser.close().await;
    });
}
