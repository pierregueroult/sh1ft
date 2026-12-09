use gpui::{
    App, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px,
    size,
};
use sh1ft::app::Root;
use sh1ft::appearance::ConfigState;

fn main() {
    Application::new()
        .with_assets(sh1ft::assets::Assets)
        .run(|cx: &mut App| {
            sh1ft::window::bind_keys(cx);
            cx.on_action(|_: &sh1ft::window::Quit, cx| cx.quit());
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
                    appears_transparent: true,
                    traffic_light_position: Some(point(
                        px(sh1ft::theme::TRAFFIC_LIGHTS.0),
                        px(sh1ft::theme::TRAFFIC_LIGHTS.1),
                    )),
                }),
                window_background: sh1ft::appearance::window_background(
                    &cx.global::<ConfigState>().config,
                ),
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
    // The default shortcuts follow the keys' places: a new layout moves them.
    cx.on_keyboard_layout_change(|cx| {
        if let Some(config) = cx
            .try_global::<sh1ft::appearance::ConfigState>()
            .map(|s| s.config.clone())
        {
            sh1ft::keymap::install(cx, &config);
        }
    })
    .detach();
}
