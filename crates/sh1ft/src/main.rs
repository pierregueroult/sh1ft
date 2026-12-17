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
            // Reached when no focused element took `Quit`: the workspace's quit, or a plain quit
            // before the workspace shows.
            sh1ft::app::install_quit(cx);
            sh1ft::settings::init(cx);
            sh1ft::appearance::init(cx);
            load_config(cx);
            // Closing the window quits. The workspace holds the close until it has stopped the
            // terminals and the core; a window closing without one has nothing to stop.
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

/// Reads sh1ft's config for the user, for the system's appearance and the palette's.
fn load_config(cx: &mut App) {
    let sources = sh1ft::appearance::sources_from_env();
    // Keeps the editor's completion in step with this version, for a user who has a config.
    if sources.dir.is_dir() {
        let _ = sh1ft_config::schema::write(&sources.schemas());
    }
    let config = sh1ft_config::load(&sources);
    // The palette's appearance, kept in `ui.json`, before the first frame.
    if let Ok(paths) = sh1ft::core::CorePaths::for_user() {
        let saved = sh1ft::workspace::saved_appearance(&sh1ft::workspace::ui_path(&paths.root));
        sh1ft::appearance::set_mode(cx, saved);
    }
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
