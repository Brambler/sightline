//! The window's own icon: title bar, taskbar button and Alt+Tab.
//!
//! `build.rs` embeds `assets/branding/sightline.ico` in the exe as icon
//! resource 1, which Explorer and shortcuts use. A running window shows
//! the icons set on it instead: winit 0.30 registers its window class
//! with none, and Bevy 0.20 has no window-icon setting. So once the
//! primary window exists, this loads resource 1 through winit at the sizes
//! Windows draws (`ICON_SMALL` for the title bar, `ICON_BIG` for the
//! taskbar and Alt+Tab, both times the window's scale factor) and sets
//! them. Windows only; elsewhere the plugin does nothing.
//! Sources: docs/research.md §20.6.

use bevy::app::{App, Plugin, Update};

pub struct WindowIconPlugin;

impl Plugin for WindowIconPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(windows)]
        app.add_systems(Update, windows::set_icon);
        #[cfg(not(windows))]
        let _ = app;
    }
}

/// Icon sizes at a scale factor: Windows' small and large icon metrics
/// (16 and 32 px at 100 %) scaled and rounded, as a DPI-aware window gets
/// them from `GetSystemMetricsForDpi`.
#[cfg_attr(not(windows), allow(dead_code))]
fn icon_sizes(scale: f64) -> (u32, u32) {
    let px = |base: f64| (base * scale.max(1.0)).round() as u32;
    (px(16.0), px(32.0))
}

#[cfg(windows)]
mod windows {
    use bevy::ecs::entity::Entity;
    use bevy::ecs::query::With;
    use bevy::ecs::system::{Local, NonSendMarker, Query};
    use bevy::log::{info, warn};
    use bevy::window::PrimaryWindow;
    use bevy::winit::WINIT_WINDOWS;
    use winit::dpi::PhysicalSize;
    use winit::platform::windows::{IconExtWindows, WindowExtWindows};
    use winit::window::Icon;

    /// The resource id `build.rs` gives the icon.
    const ICON_RESOURCE: u16 = 1;

    /// Runs on the main thread (winit's icon calls must) until the primary
    /// window exists, then sets its icons once.
    pub(super) fn set_icon(
        mut done: Local<bool>,
        primary: Query<Entity, With<PrimaryWindow>>,
        _main_thread: NonSendMarker,
    ) {
        if *done {
            return;
        }
        let Ok(entity) = primary.single() else {
            return;
        };
        WINIT_WINDOWS.with_borrow(|windows| {
            let Some(window) = windows.get_window(entity) else {
                return;
            };
            *done = true;
            let (small, big) = super::icon_sizes(window.scale_factor());
            let load =
                |px: u32| Icon::from_resource(ICON_RESOURCE, Some(PhysicalSize::new(px, px)));
            match (load(small), load(big)) {
                (Ok(small_icon), Ok(big_icon)) => {
                    window.set_window_icon(Some(small_icon));
                    window.set_taskbar_icon(Some(big_icon));
                    info!("window icon set: title bar {small} px, taskbar {big} px");
                }
                // A build without the Windows SDK has no icon resource
                // (build.rs); the window keeps the default icon.
                (Err(e), _) | (_, Err(e)) => warn!("window icon: {e}"),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::icon_sizes;

    #[test]
    fn sizes_follow_scale_factor() {
        assert_eq!(icon_sizes(1.0), (16, 32));
        assert_eq!(icon_sizes(1.25), (20, 40));
        assert_eq!(icon_sizes(1.5), (24, 48));
        assert_eq!(icon_sizes(2.0), (32, 64));
        // Never below the 100 % sizes.
        assert_eq!(icon_sizes(0.5), (16, 32));
    }
}
