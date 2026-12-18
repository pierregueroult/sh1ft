//! Steps 3 to 6: screencast frames decoded off the UI thread, painted as one
//! `RenderImage`, the previous one dropped; owner input mapped back to the page.

use crate::cdp::{self, Browser, Event};
use crate::{flag, opt};
use gpui::{
    App, Application, Bounds, Context, FocusHandle, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, Pixels,
    Point, RenderImage, ScrollWheelEvent, Window, WindowBounds, WindowOptions, canvas, div, img, point,
    prelude::*, px, size,
};
use std::cell::RefCell;
use std::rc::Rc;
use image::{Frame, ImageFormat};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

pub struct Options {
    quality: u32,
    width: u32,
    height: u32,
    scale: f64,
    url: String,
    seconds: u64,
    drop: bool,
    every_nth: u32,
    clicks: usize,
    input_test: bool,
    ack_on_decode: bool,
    save_frame: Option<String>,
    rss_every: u64,
}

impl Options {
    pub fn parse(args: &[String]) -> Self {
        let num = |name: &str, default: u64| opt(args, name).and_then(|v| v.parse().ok()).unwrap_or(default);
        let (width, height) = opt(args, "--size")
            .and_then(|s| s.split_once('x'))
            .map(|(w, h)| (w.parse().expect("width"), h.parse().expect("height")))
            .unwrap_or((1280, 800));
        Options {
            quality: num("--quality", 75) as u32,
            width,
            height,
            scale: opt(args, "--scale").and_then(|v| v.parse().ok()).unwrap_or(1.0),
            url: opt(args, "--url").expect("--url").to_owned(),
            seconds: num("--seconds", 10),
            drop: !flag(args, "--no-drop"),
            every_nth: num("--every-nth", 1) as u32,
            clicks: num("--clicks", 0) as usize,
            input_test: flag(args, "--input-test"),
            ack_on_decode: flag(args, "--ack-on-decode"),
            save_frame: opt(args, "--save-frame").map(str::to_owned),
            // 0: no memory sampling (fps and latency runs).
            rss_every: num("--rss-every", 0),
        }
    }
}

/// A frame decoded on the decode thread, ready to paint.
struct Decoded {
    image: Arc<RenderImage>,
    ack: Value,
    received: Instant,
    decode_ms: f64,
    base64_ms: f64,
    jpeg_kb: f64,
    css_size: (f64, f64),
    probe_green: bool,
}

#[derive(Default)]
struct Stats {
    /// When each image was drawn into the scene GPUI presents in the same tick.
    drawn: Vec<Instant>,
    decoded: usize,
    skipped: usize,
    decode_ms: Vec<f64>,
    base64_ms: Vec<f64>,
    jpeg_kb: Vec<f64>,
    pipe_to_draw_ms: Vec<f64>,
    pipe_to_next_tick_ms: Vec<f64>,
    click_to_pipe_ms: Vec<f64>,
    click_to_draw_ms: Vec<f64>,
    click_to_next_tick_ms: Vec<f64>,
    samples: Vec<Sample>,
}

/// Memory sample, in MiB: spike RSS and footprint, Chromium tree RSS and footprint.
#[derive(Clone, Copy)]
struct Sample {
    t: f64,
    own_rss: f64,
    own_fp: f64,
    tree_rss: f64,
    tree_fp: f64,
}

struct Click {
    at: Instant,
    was_green: bool,
}

/// The newest decoded frame, until the image element has drawn it.
struct Pending {
    image: Arc<RenderImage>,
    ack: Value,
    received: Instant,
    click_at: Option<Instant>,
}

/// State the paint callback shares with the view (paint closures are `'static`).
#[derive(Default)]
struct Shared {
    stats: Stats,
    pending: Option<Pending>,
    shown: Option<Arc<RenderImage>>,
}

struct BrowserView {
    focus: FocusHandle,
    browser: Arc<Browser>,
    session: String,
    frame: Option<Arc<RenderImage>>,
    css_size: (f64, f64),
    display: Bounds<Pixels>,
    drop: bool,
    ack_on_paint: bool,
    probe_green: bool,
    click: Option<Click>,
    shared: Rc<RefCell<Shared>>,
    started: Instant,
}

/// Page CSS pixel of the probe: the center of the fixture's toggle block.
const PROBE: (f64, f64) = (140.0, 140.0);

impl BrowserView {
    /// Window point to page CSS pixel, through the rectangle the frame is painted in.
    fn to_page(&self, p: Point<Pixels>) -> (f64, f64) {
        let x = f64::from(f32::from(p.x - self.display.origin.x)) * self.css_size.0 / f64::from(f32::from(self.display.size.width));
        let y = f64::from(f32::from(p.y - self.display.origin.y)) * self.css_size.1 / f64::from(f32::from(self.display.size.height));
        (x, y)
    }

    fn to_window(&self, (x, y): (f64, f64)) -> Point<Pixels> {
        let wx = x * f64::from(f32::from(self.display.size.width)) / self.css_size.0;
        let wy = y * f64::from(f32::from(self.display.size.height)) / self.css_size.1;
        point(self.display.origin.x + px(wx as f32), self.display.origin.y + px(wy as f32))
    }

    /// The owner's mouse down: GPUI's listener and the synthetic test click both land here.
    fn owner_mouse_down(&mut self, position: Point<Pixels>, click_count: usize) {
        self.click = Some(Click { at: Instant::now(), was_green: self.probe_green });
        let (x, y) = self.to_page(position);
        for kind in ["mousePressed", "mouseReleased"] {
            self.browser.send(
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": click_count }),
                Some(&self.session),
            );
        }
    }

    fn owner_wheel(&mut self, position: Point<Pixels>, dx: f64, dy: f64) {
        let (x, y) = self.to_page(position);
        self.browser.send(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy }),
            Some(&self.session),
        );
    }

    fn owner_key(&mut self, keystroke: &Keystroke) {
        let named = match keystroke.key.as_str() {
            "enter" => Some(("Enter", 13, "\r")),
            "backspace" => Some(("Backspace", 8, "")),
            "tab" => Some(("Tab", 9, "\t")),
            "escape" => Some(("Escape", 27, "")),
            "left" => Some(("ArrowLeft", 37, "")),
            "up" => Some(("ArrowUp", 38, "")),
            "right" => Some(("ArrowRight", 39, "")),
            "down" => Some(("ArrowDown", 40, "")),
            "delete" => Some(("Delete", 46, "")),
            _ => None,
        };
        let (key, code, text) = match named {
            Some((k, c, t)) => (k.to_owned(), c, t.to_owned()),
            None => {
                let text = keystroke.key_char.clone().unwrap_or_else(|| keystroke.key.clone());
                let code = text.chars().next().map(|c| c.to_ascii_uppercase() as i64).unwrap_or(0);
                (text.clone(), code, text)
            }
        };
        let mut down = json!({ "type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": key, "windowsVirtualKeyCode": code });
        if !text.is_empty() {
            down["text"] = Value::String(text);
        }
        self.browser.send("Input.dispatchKeyEvent", down, Some(&self.session));
        self.browser.send(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyUp", "key": key, "windowsVirtualKeyCode": code }),
            Some(&self.session),
        );
    }

    fn owner_insert_text(&mut self, text: &str) {
        self.browser.send("Input.insertText", json!({ "text": text }), Some(&self.session));
    }

    fn ack(&self, ack: Value) {
        self.browser.send("Page.screencastFrameAck", json!({ "sessionId": ack }), Some(&self.session));
    }

    fn on_frame(&mut self, frame: Decoded, cx: &mut Context<Self>) {
        self.css_size = frame.css_size;
        self.probe_green = frame.probe_green;
        let mut click_at = None;
        if let Some(click) = &self.click
            && frame.probe_green != click.was_green
        {
            click_at = Some(click.at);
            self.click = None;
        }
        let mut shared = self.shared.borrow_mut();
        let stats = &mut shared.stats;
        stats.decoded += 1;
        stats.decode_ms.push(frame.decode_ms);
        stats.base64_ms.push(frame.base64_ms);
        stats.jpeg_kb.push(frame.jpeg_kb);
        if let Some(at) = click_at {
            stats.click_to_pipe_ms.push((frame.received - at).as_secs_f64() * 1000.0);
        }
        // A frame replaced before it was drawn is skipped: ack it now so Chromium keeps sending.
        if let Some(old) = shared.pending.take() {
            shared.stats.skipped += 1;
            if self.ack_on_paint {
                self.ack(old.ack);
            }
            if old.click_at.is_some() && click_at.is_none() {
                click_at = old.click_at;
            }
        }
        shared.pending = Some(Pending { image: frame.image.clone(), ack: frame.ack, received: frame.received, click_at });
        drop(shared);
        self.frame = Some(frame.image);
        cx.notify();
    }

    /// Paint callback of the element after the image: the image is in the scene that GPUI
    /// presents at the end of this same tick. Acks the frame, records the timing, and on the
    /// next tick (after that present) drops the image it replaced.
    fn on_drawn(
        shared: &Rc<RefCell<Shared>>,
        image: &Arc<RenderImage>,
        drop_old: bool,
        ack: impl FnOnce(Value),
        window: &mut Window,
    ) {
        let mut s = shared.borrow_mut();
        let Some(pending) = s.pending.take_if(|p| Arc::ptr_eq(&p.image, image)) else { return };
        let drawn = Instant::now();
        ack(pending.ack);
        s.stats.drawn.push(drawn);
        s.stats.pipe_to_draw_ms.push((drawn - pending.received).as_secs_f64() * 1000.0);
        if let Some(at) = pending.click_at {
            s.stats.click_to_draw_ms.push((drawn - at).as_secs_f64() * 1000.0);
        }
        let old = s.shown.replace(image.clone());
        drop(s);
        let shared = shared.clone();
        let received = pending.received;
        let click_at = pending.click_at;
        window.on_next_frame(move |window, cx| {
            let tick = Instant::now();
            let mut s = shared.borrow_mut();
            s.stats.pipe_to_next_tick_ms.push((tick - received).as_secs_f64() * 1000.0);
            if let Some(at) = click_at {
                s.stats.click_to_next_tick_ms.push((tick - at).as_secs_f64() * 1000.0);
            }
            drop(s);
            if let Some(old) = old
                && drop_old
            {
                cx.drop_image(old, Some(window));
            }
        });
    }

    fn record_sample(&mut self, sample: Sample) {
        let fps = self.shared.borrow().stats.drawn.iter().filter(|p| p.elapsed() < Duration::from_secs(1)).count();
        let frames = self.shared.borrow().stats.drawn.len();
        println!(
            "t={:5.1}s fps={fps:3} spike_rss={:7.1} MiB spike_footprint={:7.1} MiB chromium_tree_rss={:7.1} MiB chromium_tree_footprint={:7.1} MiB frames={frames}",
            sample.t, sample.own_rss, sample.own_fp, sample.tree_rss, sample.tree_fp
        );
        self.shared.borrow_mut().stats.samples.push(sample);
    }

    fn summary(&self, warmup: Duration) {
        let shared = self.shared.borrow();
        let stats = &shared.stats;
        let window_start = self.started + warmup;
        let counted: Vec<Instant> = stats.drawn.iter().copied().filter(|p| *p >= window_start).collect();
        let fps = match (counted.first(), counted.last()) {
            (Some(a), Some(b)) if counted.len() > 1 => (counted.len() - 1) as f64 / (*b - *a).as_secs_f64(),
            _ => 0.0,
        };
        let intervals: Vec<f64> = counted.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect();
        println!(
            "SUMMARY decoded={} drawn={} skipped={} fps_drawn_after_warmup={fps:.1}",
            stats.decoded,
            stats.drawn.len(),
            stats.skipped
        );
        println!("  frame_interval_ms {}", pct(&intervals));
        let mut histogram = std::collections::BTreeMap::new();
        for ms in &intervals {
            *histogram.entry(ms.round() as i64).or_insert(0) += 1;
        }
        println!("  frame_interval_histogram_ms {histogram:?}");
        println!("  decode_ms {}", pct(&stats.decode_ms));
        println!("  base64_ms {}", pct(&stats.base64_ms));
        println!("  jpeg_kb {}", pct(&stats.jpeg_kb));
        println!("  pipe_to_draw_ms {}", pct(&stats.pipe_to_draw_ms));
        println!("  pipe_to_next_tick_ms {}", pct(&stats.pipe_to_next_tick_ms));
        if !stats.click_to_draw_ms.is_empty() {
            println!("  click_to_pipe_frame_ms {} {:?}", pct(&stats.click_to_pipe_ms), round(&stats.click_to_pipe_ms));
            println!("  click_to_draw_ms {} {:?}", pct(&stats.click_to_draw_ms), round(&stats.click_to_draw_ms));
            println!("  click_to_next_tick_ms {} {:?}", pct(&stats.click_to_next_tick_ms), round(&stats.click_to_next_tick_ms));
        }
        if let (Some(first), Some(last)) = (stats.samples.iter().find(|r| r.t >= 10.0), stats.samples.last()) {
            println!(
                "  spike (client) footprint t={:.0}s {:.1} MiB -> t={:.0}s {:.1} MiB: growth {:.1} MiB; rss {:.1} -> {:.1} MiB",
                first.t, first.own_fp, last.t, last.own_fp, last.own_fp - first.own_fp, first.own_rss, last.own_rss
            );
            let tree: Vec<f64> = stats.samples.iter().filter(|r| r.t >= 10.0).map(|r| r.tree_fp).collect();
            println!(
                "  chromium tree footprint {:.1} -> {:.1} MiB: growth {:.1} MiB, min {:.1} max {:.1}; rss {:.1} -> {:.1} MiB",
                first.tree_fp,
                last.tree_fp,
                last.tree_fp - first.tree_fp,
                tree.iter().copied().fold(f64::INFINITY, f64::min),
                tree.iter().copied().fold(0.0, f64::max),
                first.tree_rss,
                last.tree_rss
            );
        }
    }
}

fn round(v: &[f64]) -> Vec<i64> {
    v.iter().map(|x| x.round() as i64).collect()
}

fn pct(v: &[f64]) -> String {
    if v.is_empty() {
        return "n=0".into();
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let at = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
    format!("n={} min={:.2} median={:.2} p95={:.2} max={:.2}", s.len(), s[0], at(0.5), at(0.95), s[s.len() - 1])
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let aspect = self.css_size.0 / self.css_size.1;
        let (vw, vh) = (f64::from(f32::from(viewport.width)), f64::from(f32::from(viewport.height)));
        let (w, h) = if vw / vh > aspect { (vh * aspect, vh) } else { (vw, vw / aspect) };
        self.display = Bounds::new(point(px(0.0), px(0.0)), size(px(w as f32), px(h as f32)));
        div()
            .size_full()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, _, _| v.owner_mouse_down(e.position, e.click_count)),
            )
            .on_scroll_wheel(cx.listener(|v, e: &ScrollWheelEvent, window, _| {
                let delta = e.delta.pixel_delta(window.line_height());
                v.owner_wheel(e.position, -f64::from(f32::from(delta.x)), -f64::from(f32::from(delta.y)));
            }))
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                v.owner_key(&e.keystroke);
                cx.stop_propagation();
            }))
            .children(self.frame.clone().map(|frame| img(frame).w(px(w as f32)).h(px(h as f32))))
            .children(self.frame.clone().map(|frame| {
                let shared = self.shared.clone();
                let (browser, session) = (self.browser.clone(), self.session.clone());
                let (drop_old, ack_on_paint) = (self.drop, self.ack_on_paint);
                // Painted after the image, so the image is already in this tick's scene.
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        let ack = |ack: Value| {
                            if ack_on_paint {
                                browser.send("Page.screencastFrameAck", json!({ "sessionId": ack }), Some(&session));
                            }
                        };
                        BrowserView::on_drawn(&shared, &frame, drop_old, ack, window);
                    },
                )
                .size_0()
            }))
    }
}

/// Decode thread: base64, JPEG, RGBA to BGRA, one `RenderImage` per frame.
fn decode_loop(
    events: Receiver<Event>,
    tx: gpui_channel::Sender<Decoded>,
    browser: Arc<Browser>,
    session: String,
    ack_on_decode: bool,
    save_frame: Option<String>,
) {
    let mut saved = false;
    let mut seen = 0u32;
    while let Ok(event) = events.recv() {
        if event.method != "Page.screencastFrame" {
            continue;
        }
        seen += 1;
        // When the reader thread split this message off the pipe.
        let received = event.at;
        let data = event.params["data"].as_str().unwrap_or_default();
        let t0 = Instant::now();
        let jpeg = cdp::base64_decode(data.as_bytes());
        let base64_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if let Some(path) = &save_frame
            && !saved
            && seen == 120
        {
            let _ = std::fs::write(path, &jpeg);
            saved = true;
        }
        let t1 = Instant::now();
        let Ok(decoded) = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg) else { continue };
        let mut rgba = decoded.into_rgba8();
        let meta = &event.params["metadata"];
        let css = (meta["deviceWidth"].as_f64().unwrap_or(1.0), meta["deviceHeight"].as_f64().unwrap_or(1.0));
        let sx = rgba.width() as f64 / css.0;
        let probe = rgba.get_pixel(
            ((PROBE.0 * sx) as u32).min(rgba.width() - 1),
            (((PROBE.1 - meta["scrollOffsetY"].as_f64().unwrap_or(0.0)) * sx).max(0.0) as u32).min(rgba.height() - 1),
        );
        let probe_green = probe[1] > 150 && probe[0] < 100;
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let decode_ms = t1.elapsed().as_secs_f64() * 1000.0;
        let ack = event.params["sessionId"].clone();
        if ack_on_decode {
            browser.send("Page.screencastFrameAck", json!({ "sessionId": ack }), Some(&session));
        }
        let frame = Decoded {
            image: Arc::new(RenderImage::new([Frame::new(rgba)])),
            ack,
            received,
            decode_ms,
            base64_ms,
            jpeg_kb: jpeg.len() as f64 / 1024.0,
            css_size: css,
            probe_green,
        };
        if tx.send_blocking(frame).is_err() {
            return;
        }
    }
}

mod gpui_channel {
    pub use smol::channel::{Sender, unbounded};
}

pub fn run(o: Options) {
    let browser = Browser::launch(&cdp::default_executable(), &[]).expect("launch Chromium (run fetch.sh first)");
    let events = browser.take_events();
    browser
        .call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }), None)
        .expect("setAutoAttach");
    let session = browser.new_page(&events, "about:blank", None).expect("new page");
    let metrics = json!({ "width": o.width, "height": o.height, "deviceScaleFactor": o.scale, "mobile": false });
    browser.call("Emulation.setDeviceMetricsOverride", metrics, Some(&session)).expect("metrics");
    browser.call("Page.enable", json!({}), Some(&session)).expect("Page.enable");
    browser.call("Page.navigate", json!({ "url": o.url }), Some(&session)).expect("navigate");
    cdp::wait_event(&events, Duration::from_secs(20), |e| e.method == "Page.loadEventFired").expect("load");
    let max_w = (o.width as f64 * o.scale) as u32;
    let max_h = (o.height as f64 * o.scale) as u32;
    browser
        .call(
            "Page.startScreencast",
            json!({ "format": "jpeg", "quality": o.quality, "maxWidth": max_w, "maxHeight": max_h, "everyNthFrame": o.every_nth }),
            Some(&session),
        )
        .expect("startScreencast");
    println!(
        "screencast jpeg q={} max {max_w}x{max_h} css {}x{} scale {} every_nth={} drop_image={} ack_on={}",
        o.quality,
        o.width,
        o.height,
        o.scale,
        o.every_nth,
        o.drop,
        if o.ack_on_decode { "decode" } else { "paint" }
    );

    let (tx, rx) = gpui_channel::unbounded::<Decoded>();
    {
        let browser = browser.clone();
        let session = session.clone();
        let save = o.save_frame.clone();
        let ack_on_decode = o.ack_on_decode;
        std::thread::Builder::new()
            .name("decode".into())
            .spawn(move || decode_loop(events, tx, browser, session, ack_on_decode, save))
            .expect("decode thread");
    }

    let window_size = size(px(o.width as f32), px(o.height as f32));
    let seconds = o.seconds;
    let clicks = o.clicks;
    let input_test = o.input_test;
    let rss_every = o.rss_every;
    let drop = o.drop;
    let ack_on_paint = !o.ack_on_decode;
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, window_size, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // Never take the owner's focus: they work on this machine at the same time.
            focus: false,
            show: true,
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let view = BrowserView {
                    focus: cx.focus_handle(),
                    browser: browser.clone(),
                    session: session.clone(),
                    frame: None,
                    css_size: (o.width as f64, o.height as f64),
                    display: Bounds::default(),
                    drop,
                    ack_on_paint,
                    probe_green: false,
                    click: None,
                    shared: Rc::new(RefCell::new(Shared::default())),
                    started: Instant::now(),
                };
                cx.spawn_in(window, async move |this, cx| {
                    while let Ok(frame) = rx.recv().await {
                        if this.update(cx, |v: &mut BrowserView, cx| v.on_frame(frame, cx)).is_err() {
                            break;
                        }
                    }
                })
                .detach();
                let own_pid = std::process::id();
                let chrome_pid = browser.pid;
                let started = Instant::now();
                cx.spawn_in(window, async move |this, cx| {
                    let end = started + Duration::from_secs(seconds);
                    let mut tick = 0u64;
                    while Instant::now() < end {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        tick += 1;
                        if rss_every > 0 && tick.is_multiple_of(rss_every) {
                            // `ps` and `proc_pid_rusage` run on a background thread, never the UI's.
                            let sample = cx
                                .background_executor()
                                .spawn(async move {
                                    Sample {
                                        t: started.elapsed().as_secs_f64(),
                                        own_rss: cdp::rss_mb(own_pid),
                                        own_fp: cdp::footprint_mb(own_pid as i32),
                                        tree_rss: cdp::tree_rss_mb(chrome_pid),
                                        tree_fp: cdp::tree_footprint_mb(chrome_pid),
                                    }
                                })
                                .await;
                            let _ = this.update(cx, |v, _| v.record_sample(sample));
                        }
                    }
                    let _ = this.update(cx, |v, _| {
                        v.summary(Duration::from_secs(2));
                        v.browser.close();
                    });
                    let _ = cx.update(|_, cx| cx.quit());
                })
                .detach();
                if clicks > 0 || input_test {
                    cx.spawn_in(window, async move |this, cx| script(this, cx, clicks, input_test).await).detach();
                }
                view
            })
        })
        .expect("open window");
    });
}

/// Synthetic owner input, through the same handlers GPUI's listeners call.
async fn script(this: gpui::WeakEntity<BrowserView>, cx: &mut gpui::AsyncWindowContext, clicks: usize, input_test: bool) {
    cx.background_executor().timer(Duration::from_secs(3)).await;
    for _ in 0..clicks {
        let _ = this.update(cx, |v, _| {
            let p = v.to_window(PROBE);
            v.owner_mouse_down(p, 1);
        });
        cx.background_executor().timer(Duration::from_millis(700)).await;
    }
    if !input_test {
        return;
    }
    let Ok((browser, session)) = this.update(cx, |v, _| (v.browser.clone(), v.session.clone())) else { return };
    let executor = cx.background_executor().clone();
    let eval = |expr: &'static str| {
        let browser = browser.clone();
        let session = session.clone();
        executor.spawn(async move {
            browser
                .call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), Some(&session))
                .map(|r| r["result"]["value"].clone())
                .unwrap_or_else(|e| e)
        })
    };
    let rect = eval("(() => { const r = document.querySelector('#name').getBoundingClientRect(); return [r.x + 10, r.y + r.height / 2]; })()").await;
    let target = (rect[0].as_f64().unwrap_or(0.0), rect[1].as_f64().unwrap_or(0.0));
    let _ = this.update(cx, |v, _| {
        let p = v.to_window(target);
        v.owner_mouse_down(p, 1);
        v.click = None;
    });
    cx.background_executor().timer(Duration::from_millis(300)).await;
    let _ = this.update(cx, |v, _| {
        v.owner_insert_text("Hôtel Brumelonde");
        for k in ["space", "x", "backspace", "!"] {
            let mut ks = Keystroke::parse(k).expect("keystroke");
            if k == "space" {
                ks.key_char = Some(" ".into());
            }
            v.owner_key(&ks);
        }
    });
    cx.background_executor().timer(Duration::from_millis(300)).await;
    let value = eval("document.querySelector('#name').value").await;
    let focused = eval("document.activeElement && document.activeElement.id").await;
    println!("INPUT value after insertText + keys: {value} (focused #{focused})");
    let before = eval("scrollY").await;
    let _ = this.update(cx, |v, _| {
        let p = v.to_window((400.0, 400.0));
        v.owner_wheel(p, 0.0, 300.0);
    });
    cx.background_executor().timer(Duration::from_millis(500)).await;
    let after = eval("scrollY").await;
    println!("WHEEL scrollY {before} -> {after}");
    let _ = this.update(cx, |v, _| {
        let p = v.to_window((400.0, 400.0));
        v.owner_wheel(p, 0.0, -300.0);
    });
}
