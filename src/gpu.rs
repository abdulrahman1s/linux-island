//! OpenGL ES on Wayland surfaces, for Skia.

use anyhow::{Context, Result, anyhow};
use khronos_egl as egl;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, backend_render_targets, gl};
use skia_safe::{Canvas, Color, ColorType};
use std::time::Duration;
use wayland_client::{Connection, Proxy, protocol::wl_surface::WlSurface};
use wayland_egl::WlEglSurface;

type Egl = egl::Instance<egl::Static>;

pub struct Gpu {
    egl: Egl,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    skia: DirectContext,
}

/// What is drawn on one Wayland surface.
pub struct Target {
    window: WlEglSurface,
    surface: egl::Surface,
    size: (i32, i32),
}

impl Gpu {
    pub fn new(wayland: &Connection) -> Result<Self> {
        let egl = Egl::new(egl::Static);
        // SAFETY: the pointer is the connection's own, which outlives this.
        let display = unsafe { egl.get_display(wayland.backend().display_ptr().cast()) }
            .context("no EGL display")?;
        egl.initialize(display)?;
        egl.bind_api(egl::OPENGL_ES_API)?;
        let wanted = [
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES3_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::ALPHA_SIZE,
            8,
            egl::STENCIL_SIZE,
            8,
            egl::NONE,
        ];
        let config = egl
            .choose_first_config(display, &wanted)?
            .context("no EGL config with transparency")?;
        let attributes = [egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE];
        let context = egl.create_context(display, config, None, &attributes)?;
        // Without a surface, until there is one.
        egl.make_current(display, None, None, Some(context))?;
        let interface = gl::Interface::new_load_with(|name| {
            egl.get_proc_address(name)
                .map_or(std::ptr::null(), |f| f as *const _)
        })
        .context("OpenGL ES is incomplete")?;
        let mut skia =
            gpu::direct_contexts::make_gl(interface, None).context("Skia cannot use the GPU")?;
        // A few layers of this small surface.
        skia.set_resource_cache_limit(32 << 20);
        Ok(Self {
            egl,
            display,
            config,
            context,
            skia,
        })
    }

    /// How many bytes of pictures may stay on the GPU.
    pub fn cache(&mut self, bytes: usize) {
        self.skia.set_resource_cache_limit(bytes);
    }

    pub fn target(&self, surface: &WlSurface, size: (i32, i32)) -> Result<Target> {
        let window = WlEglSurface::new(surface.id(), size.0, size.1)?;
        // SAFETY: the window lives in Target next to the surface made from it.
        let egl_surface = unsafe {
            self.egl.create_window_surface(
                self.display,
                self.config,
                window.ptr() as egl::NativeWindowType,
                None,
            )
        }?;
        self.egl.make_current(
            self.display,
            Some(egl_surface),
            Some(egl_surface),
            Some(self.context),
        )?;
        // niri says when to draw: waiting here would stop everything else.
        self.egl.swap_interval(self.display, 0)?;
        Ok(Target {
            window,
            surface: egl_surface,
            size,
        })
    }

    /// Draw a frame and give it to the compositor.
    pub fn frame(
        &mut self,
        target: &mut Target,
        size: (i32, i32),
        draw: impl FnOnce(&Canvas),
    ) -> Result<()> {
        if target.size != size {
            target.window.resize(size.0, size.1, 0, 0);
            target.size = size;
        }
        self.egl.make_current(
            self.display,
            Some(target.surface),
            Some(target.surface),
            Some(self.context),
        )?;
        let info = gl::FramebufferInfo {
            fboid: 0,
            format: gl::Format::RGBA8.into(),
            ..Default::default()
        };
        let back = backend_render_targets::make_gl(size, 0, 8, info);
        let mut surface = gpu::surfaces::wrap_backend_render_target(
            &mut self.skia,
            &back,
            SurfaceOrigin::BottomLeft,
            ColorType::RGBA8888,
            None,
            None,
        )
        .ok_or_else(|| anyhow!("no surface of {size:?}"))?;
        surface.canvas().clear(Color::TRANSPARENT);
        draw(surface.canvas());
        self.skia.flush_and_submit()?;
        self.egl.swap_buffers(self.display, target.surface)?;
        Ok(())
    }

    /// Give back what an animation has used. What is still of use comes again with the next frame.
    pub fn tidy(&mut self) {
        // Some of it is free only after the first time.
        for _ in 0..2 {
            self.skia.perform_deferred_cleanup(Duration::ZERO, None);
        }
    }

    /// Call this before the Wayland surface goes away.
    pub fn remove(&self, target: Target) {
        let _ = self
            .egl
            .make_current(self.display, None, None, Some(self.context));
        let _ = self.egl.destroy_surface(self.display, target.surface);
    }
}
