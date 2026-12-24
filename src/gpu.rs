//! OpenGL renderer for the main window (the `gpu` build). Same egui output as the CPU
//! rasterizer, drawn by egui_glow into a WGL surface with per-pixel alpha.

use egui::{ClippedPrimitive, TexturesDelta};
use glutin::config::{Config, ConfigTemplateBuilder, GlConfig};
use glutin::context::{ContextAttributesBuilder, NotCurrentGlContext, PossiblyCurrentContext};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::surface::{GlSurface, Surface, SwapInterval, WindowSurface};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use std::num::NonZeroU32;
use std::sync::Arc;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

pub struct Gl {
    ctx: PossiblyCurrentContext,
    surface: Surface<WindowSurface>,
    painter: egui_glow::Painter,
    size: (u32, u32),
}

fn pick(configs: Box<dyn Iterator<Item = Config> + '_>) -> Config {
    // prefer a config with real alpha so the desktop shows through the mini clock
    configs
        .reduce(|a, b| {
            let ta = a.supports_transparency().unwrap_or(false);
            let tb = b.supports_transparency().unwrap_or(false);
            if tb && !ta || (tb == ta && b.num_samples() < a.num_samples()) {
                b
            } else {
                a
            }
        })
        .expect("no GL config")
}

/// Create the window together with its GL context. `None` when OpenGL is unusable.
pub fn create(el: &ActiveEventLoop, attrs: WindowAttributes) -> Option<(Window, Gl)> {
    let template = ConfigTemplateBuilder::new().with_alpha_size(8).with_transparency(true);
    let (window, config) = DisplayBuilder::new().with_window_attributes(Some(attrs)).build(el, template, pick).ok()?;
    let window = window?;
    let raw = window.window_handle().ok()?.as_raw();
    let display = config.display();
    let ctx_attrs = ContextAttributesBuilder::new().build(Some(raw));
    let not_current = unsafe { display.create_context(&config, &ctx_attrs) }.ok()?;
    let sattrs = window.build_surface_attributes(Default::default()).ok()?;
    let surface = unsafe { display.create_window_surface(&config, &sattrs) }.ok()?;
    let ctx = not_current.make_current(&surface).ok()?;
    let _ = surface.set_swap_interval(&ctx, SwapInterval::Wait(NonZeroU32::MIN));
    let gl = unsafe { egui_glow::glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s)) };
    let painter = egui_glow::Painter::new(Arc::new(gl), "", None, false).ok()?;
    let sz = window.inner_size();
    Some((window, Gl { ctx, surface, painter, size: (sz.width, sz.height) }))
}

impl Gl {
    pub fn paint(&mut self, w: u32, h: u32, ppp: f32, prims: &[ClippedPrimitive], textures: &TexturesDelta) {
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) else { return };
        if self.size != (w, h) {
            self.surface.resize(&self.ctx, nw, nh);
            self.size = (w, h);
        }
        self.painter.clear([w, h], [0.0; 4]);
        let mut t = textures.clone();
        self.painter.paint_and_update_textures([w, h], ppp, prims, &mut t);
        let _ = self.surface.swap_buffers(&self.ctx);
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        self.painter.destroy();
    }
}
