//! Native Linux Wayland `zwlr_layer_shell_v1` click-through HUD overlay host
//! using `smithay-client-toolkit` + `wgpu` + `egui-wgpu`.
//!
//! Renders `telemetry_ui::hud::draw_hud` on `Layer::Overlay` with `KeyboardInteractivity::None`
//! and an empty `wl_region` input mask so the HUD floats transparently above both native Wayland
//! and XWayland/Proton games without stealing focus or mouse clicks.

use egui_wgpu::ScreenDescriptor;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use telemetry_ui::{HudAnchor, HudConfig, HudSnapshot, draw_hud, hud_logical_size};
use tracing::{info, warn};
use wayland_client::{
    Connection, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_surface},
};

pub struct WaylandLayerOverlay {
    cfg_tx: triple_buffer::Input<HudConfig>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    pub available: bool,
}

impl WaylandLayerOverlay {
    /// Probes Wayland for `zwlr_layer_shell_v1` and, if supported, spawns the dedicated
    /// click-through overlay thread. Returns `available = false` on X11 or GNOME Mutter.
    pub fn try_spawn(
        initial_cfg: HudConfig,
        hud_rx: triple_buffer::Output<HudSnapshot>,
    ) -> Self {
        let (cfg_tx, cfg_rx) = triple_buffer::triple_buffer(&initial_cfg);
        let stop = Arc::new(AtomicBool::new(false));

        // Quick probe on current thread so caller knows immediately whether layer-shell works
        let probe_ok = probe_layer_shell_available();
        if !probe_ok {
            return Self {
                cfg_tx,
                stop,
                handle: None,
                available: false,
            };
        }

        let stop_clone = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("stagepulse-wl-hud".to_string())
            .spawn(move || {
                if let Err(e) = run_wayland_overlay(cfg_rx, hud_rx, stop_clone) {
                    warn!("Wayland layer-shell overlay exited: {e}");
                }
            })
            .ok();

        let available = handle.is_some();
        Self {
            cfg_tx,
            stop,
            handle,
            available,
        }
    }

    pub fn update_config(&mut self, cfg: HudConfig) {
        self.cfg_tx.write(cfg);
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WaylandLayerOverlay {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn probe_layer_shell_available() -> bool {
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, queue)) = registry_queue_init::<WaylandAppState>(&conn) else {
        return false;
    };
    let qh = queue.handle();
    LayerShell::bind(&globals, &qh).is_ok()
}

fn map_anchor(anchor: HudAnchor) -> Anchor {
    match anchor {
        HudAnchor::BottomCenter => Anchor::BOTTOM,
        HudAnchor::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
        HudAnchor::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
        HudAnchor::TopCenter => Anchor::TOP,
        HudAnchor::TopLeft => Anchor::TOP | Anchor::LEFT,
        HudAnchor::TopRight => Anchor::TOP | Anchor::RIGHT,
    }
}

fn apply_layer_layout(layer: &LayerSurface, cfg: &HudConfig) -> (u32, u32) {
    let sz = hud_logical_size(cfg);
    let w = (sz.x.ceil() as u32).max(64);
    let h = (sz.y.ceil() as u32).max(36);
    layer.set_anchor(map_anchor(cfg.anchor));
    layer.set_size(w, h);
    let (top, right, bottom, left) = match cfg.anchor {
        HudAnchor::BottomCenter => (0, (-cfg.margin_x).max(0), cfg.margin_y, cfg.margin_x.max(0)),
        HudAnchor::BottomLeft => (0, 0, cfg.margin_y, cfg.margin_x.max(0)),
        HudAnchor::BottomRight => (0, cfg.margin_x.max(0), cfg.margin_y, 0),
        HudAnchor::TopCenter => (cfg.margin_y, (-cfg.margin_x).max(0), 0, cfg.margin_x.max(0)),
        HudAnchor::TopLeft => (cfg.margin_y, 0, 0, cfg.margin_x.max(0)),
        HudAnchor::TopRight => (cfg.margin_y, cfg.margin_x.max(0), 0, 0),
    };
    layer.set_margin(top, right, bottom, left);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.set_exclusive_zone(-1);
    (w, h)
}

struct WaylandAppState {
    registry_state: RegistryState,
    output_state: OutputState,
    configured: bool,
    closed: bool,
    width: u32,
    height: u32,
    scale_factor: u32,
}

impl CompositorHandler for WaylandAppState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        self.scale_factor = new_factor.max(1) as u32;
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandAppState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for WaylandAppState {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
    }
}

delegate_compositor!(WaylandAppState);
delegate_output!(WaylandAppState);
delegate_layer!(WaylandAppState);
delegate_registry!(WaylandAppState);

impl ProvidesRegistryState for WaylandAppState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

struct ActiveSurface {
    layer: LayerSurface,
    surface: wgpu::Surface<'static>,
    surface_cfg: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    egui_ctx: egui::Context,
    applied_cfg: HudConfig,
}

fn run_wayland_overlay(
    mut cfg_rx: triple_buffer::Output<HudConfig>,
    mut hud_rx: triple_buffer::Output<HudSnapshot>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, mut event_queue) =
        registry_queue_init::<WaylandAppState>(&conn).map_err(|e| e.to_string())?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| e.to_string())?;

    let mut state = WaylandAppState {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        configured: false,
        closed: false,
        width: 220,
        height: 170,
        scale_factor: 1,
    };

    let mut active: Option<ActiveSurface> = None;

    while !stop.load(Ordering::Relaxed) && !state.closed {
        let cfg = *cfg_rx.read();

        if !cfg.enabled {
            if active.take().is_some() {
                info!("Closed Wayland layer-shell HUD surface");
                let _ = conn.flush();
            }
            let _ = event_queue.dispatch_pending(&mut state);
            thread::sleep(Duration::from_millis(60));
            continue;
        }

        // Create Layer::Overlay click-through surface on demand
        if active.is_none() {
            let wl_surf = compositor.create_surface(&qh);
            // Empty wl_region = 100% click-through (passes all pointer input to RBR/XWayland!)
            if let Ok(empty_region) = Region::new(&compositor) {
                wl_surf.set_input_region(Some(empty_region.wl_region()));
            }
            let layer = layer_shell.create_layer_surface(
                &qh,
                wl_surf,
                Layer::Overlay,
                Some("stagepulse-hud"),
                None,
            );
            let (w, h) = apply_layer_layout(&layer, &cfg);
            state.width = w;
            state.height = h;
            state.configured = false;
            layer.commit();

            while !state.configured && !stop.load(Ordering::Relaxed) {
                event_queue
                    .blocking_dispatch(&mut state)
                    .map_err(|e| e.to_string())?;
            }

            let raw_display = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
                NonNull::new(conn.backend().display_ptr() as *mut _).ok_or("null wl_display")?,
            ));
            let raw_window = RawWindowHandle::Wayland(WaylandWindowHandle::new(
                NonNull::new(layer.wl_surface().id().as_ptr() as *mut _)
                    .ok_or("null wl_surface")?,
            ));

            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            let surface = unsafe {
                instance
                    .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                        raw_display_handle: Some(raw_display),
                        raw_window_handle: raw_window,
                    })
                    .map_err(|e| format!("wgpu surface: {e}"))?
            };

            let adapter = pollster_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                ..Default::default()
            }))
            .map_err(|e| format!("wgpu adapter: {e}"))?;

            let (device, queue) = pollster_block_on(
                adapter.request_device(&wgpu::DeviceDescriptor::default()),
            )
            .map_err(|e| format!("wgpu device: {e}"))?;

            let caps = surface.get_capabilities(&adapter);
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| f.is_srgb())
                .unwrap_or(caps.formats[0]);
            let alpha_mode = if caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
            {
                wgpu::CompositeAlphaMode::PreMultiplied
            } else if caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PostMultiplied)
            {
                wgpu::CompositeAlphaMode::PostMultiplied
            } else {
                caps.alpha_modes[0]
            };

            let mut surface_cfg = surface
                .get_default_config(
                    &adapter,
                    state.width.max(1) * state.scale_factor,
                    state.height.max(1) * state.scale_factor,
                )
                .ok_or("surface default config unavailable")?;
            surface_cfg.format = format;
            surface_cfg.present_mode = wgpu::PresentMode::Fifo;
            surface_cfg.alpha_mode = alpha_mode;
            surface.configure(&device, &surface_cfg);

            let renderer = egui_wgpu::Renderer::new(
                &device,
                format,
                egui_wgpu::RendererOptions::default(),
            );
            let egui_ctx = egui::Context::default();

            info!(
                "Started native Wayland wlr-layer-shell HUD ({}x{}, alpha={:?})",
                surface_cfg.width, surface_cfg.height, alpha_mode
            );

            active = Some(ActiveSurface {
                layer,
                surface,
                surface_cfg,
                device,
                queue,
                renderer,
                egui_ctx,
                applied_cfg: cfg,
            });
        }

        let _ = event_queue.dispatch_pending(&mut state);
        let _ = conn.flush();

        if let Some(act) = active.as_mut() {
            // Re-anchor / resize dynamically if user changed HUD sliders
            if act.applied_cfg.layout != cfg.layout
                || act.applied_cfg.anchor != cfg.anchor
                || act.applied_cfg.margin_x != cfg.margin_x
                || act.applied_cfg.margin_y != cfg.margin_y
                || (act.applied_cfg.scale - cfg.scale).abs() > 0.01
                || act.applied_cfg.show_actuator_mirror != cfg.show_actuator_mirror
            {
                let (w, h) = apply_layer_layout(&act.layer, &cfg);
                state.width = w;
                state.height = h;
                act.layer.commit();
                act.applied_cfg = cfg;
            }

            let target_w = state.width.max(1) * state.scale_factor;
            let target_h = state.height.max(1) * state.scale_factor;
            if act.surface_cfg.width != target_w || act.surface_cfg.height != target_h {
                act.surface_cfg.width = target_w;
                act.surface_cfg.height = target_h;
                act.surface.configure(&act.device, &act.surface_cfg);
            }

            let snap = *hud_rx.read();
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(state.width as f32, state.height as f32),
                )),
                ..Default::default()
            };

            let full_output = act.egui_ctx.run_ui(raw_input, |ui| {
                draw_hud(ui, &snap, &cfg);
            });

            let clipped = act
                .egui_ctx
                .tessellate(full_output.shapes, state.scale_factor as f32);

            let screen_desc = ScreenDescriptor {
                size_in_pixels: [act.surface_cfg.width, act.surface_cfg.height],
                pixels_per_point: state.scale_factor as f32,
            };

            for (id, deltas) in &full_output.textures_delta.set {
                for delta in deltas {
                    act.renderer
                        .update_texture(&act.device, &act.queue, *id, delta);
                }
            }

            if let wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) =
                act.surface.get_current_texture()
            {
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder = act
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("stagepulse-wl-hud"),
                    });

                act.renderer.update_buffers(
                    &act.device,
                    &act.queue,
                    &mut encoder,
                    &clipped,
                    &screen_desc,
                );

                {
                    let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("stagepulse-wl-hud-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    act.renderer
                        .render(&mut rpass.forget_lifetime(), &clipped, &screen_desc);
                }

                act.queue.submit(Some(encoder.finish()));
                act.queue.present(frame);
            }

            for id in &full_output.textures_delta.free {
                act.renderer.free_texture(id);
            }
        }

        thread::sleep(Duration::from_millis(16));
    }

    Ok(())
}

/// Minimal single-future executor so we don't need an extra runtime crate for two wgpu setup calls.
fn pollster_block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => thread::yield_now(),
        }
    }
}
