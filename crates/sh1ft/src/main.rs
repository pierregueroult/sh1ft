use gpui::{
    App, Application, Bounds, KeyBinding, TitlebarOptions, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, actions, prelude::*, px, size,
};
use sh1ft::app::Root;
use sh1ft::appearance::ConfigState;

actions!(sh1ft, [Quit]);

fn main() {
    Application::new().run(|cx: &mut App| {
        sh1ft::window::bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-shift-,", sh1ft::appearance::ReloadConfig, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        sh1ft::settings::init(cx);
        sh1ft::appearance::init(cx);
        load_config(cx);
        // Closing the window quits; terminals keep running in the core.
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1100.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("sh1ft".into()),
                ..Default::default()
            }),
            window_background: background(cx),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| cx.new(|cx| Root::new(window, cx)))
            .expect("open the window");
        cx.activate(true);
    });
}

/// Reads the Ghostty config and sh1ft's for the user's home, for the system's appearance.
fn load_config(cx: &mut App) {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    let sources = sh1ft_config::Sources::for_home(&home, xdg.as_deref());
    let config = sh1ft_config::load(&sources);
    let dark = sh1ft::appearance::is_dark(cx.window_appearance());
    sh1ft::appearance::install(cx, config, sources, dark);
}

/// A translucent window when the config asks for one, blurred behind when it says so.
fn background(cx: &App) -> WindowBackgroundAppearance {
    let config = &cx.global::<ConfigState>().config;
    match (config.background_opacity < 1., config.blur) {
        (false, _) => WindowBackgroundAppearance::Opaque,
        (true, true) => WindowBackgroundAppearance::Blurred,
        (true, false) => WindowBackgroundAppearance::Transparent,
    }
}
