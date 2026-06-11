mod frame;
mod gpu;
pub mod palette;

pub use frame::{
    BackgroundInstance, FrameBuilder, GlyphInstance, HoverSpan, PanelChromeInstance, PreparedFrame,
};
pub use gpu::{RenderError, Renderer};

#[allow(dead_code)]
fn renderer_api_is_stable(
    window: std::sync::Arc<winit::window::Window>,
    size: winit::dpi::PhysicalSize<u32>,
) {
    let mut renderer =
        pollster::block_on(Renderer::new(window, size, [0.0, 0.0, 0.0, 1.0])).unwrap();
    renderer.resize(size);
    renderer.upload_atlas(&[]);
    renderer.render(&PreparedFrame::default()).unwrap();
}
