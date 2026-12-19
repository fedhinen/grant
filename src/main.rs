mod access;
mod aws;
mod browser;
mod catalog;
mod cli;
mod console;
mod federation;
mod input;
mod mcp;
mod process;
mod publication;
mod ui;

use gpui::{
    App, AppContext, Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBounds, WindowOptions,
    point, px, size,
};
use gpui_platform::application;

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some("--cli".as_ref()) {
        std::process::exit(cli::main(std::env::args_os().skip(2).collect()));
    }
    if std::env::args_os().nth(1).as_deref() == Some("--mcp".as_ref()) {
        std::process::exit(mcp::main());
    }
    if std::env::args_os().nth(1).as_deref() == Some("--firefox-native-host".as_ref()) {
        if console::native_host().is_err() {
            std::process::exit(1);
        }
        return;
    }
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            ui::bind_keys(cx);
            set_dock_icon();
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(760.), px(520.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Grant".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(14.), px(14.))),
                    }),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| ui::Grant::new(window, cx)),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

/// Shows Grant's icon in the Dock and app switcher, also when it runs outside `Grant.app`.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(include_bytes!("../assets/app-icon/grant-icon-512.png"));
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        // SAFETY: the image is a valid, non-nil NSImage.
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
    }
}

#[cfg(not(target_os = "macos"))]
fn set_dock_icon() {}

#[cfg(test)]
mod tests;
