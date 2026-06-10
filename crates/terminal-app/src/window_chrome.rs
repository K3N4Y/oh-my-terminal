use crate::config::WindowChromeConfig;

/// Apply best-effort visual window effects.
///
/// `winit` exposes blur as a no-op on unsupported platforms, so this function never
/// reports failure. Transparency is enabled whenever opacity is below full opacity or
/// blur is requested, because blur only has visible effect through a transparent surface.
pub fn apply_window_chrome(window: &winit::window::Window, config: &WindowChromeConfig) {
    let transparent = config.blur || config.opacity < 1.0;
    window.set_transparent(transparent);

    if config.blur {
        window.set_blur(true);
        tracing::debug!("requested window blur");
    } else {
        window.set_blur(false);
        tracing::debug!("window blur disabled by config");
    }
}
