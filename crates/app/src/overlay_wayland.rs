//! Native Linux Wayland `zwlr_layer_shell_v1` click-through HUD overlay host
//! using `smithay-client-toolkit` + `wgpu` + `egui-wgpu`.
//!
//! Renders `telemetry_ui::hud::draw_hud` on `Layer::Overlay` with `KeyboardInteractivity::None`
//! and an empty `wl_region` input mask so the HUD floats transparently above both native Wayland
//! and XWayland/Proton games without stealing focus or mouse clicks.
//!
//! Target monitor selection:
//! - Explicit output name (`cfg.target_monitor = "DP-1"`): binds directly to that `wl_output`.
//! - Auto (`cfg.target_monitor = ""`): watches `zwlr_foreign_toplevel_manager_v1` to locate the
//!   `wl_output` where Richard Burns Rally is active (falling back to the primary landscape
//!   monitor when RBR is not open), and automatically re-initializes the layer surface whenever
//!   the target output differs from the output currently hosting the overlay.

use crate::rbr_window::{RbrWindowProbe, is_rbr_game_window, is_rbr_launcher_window};
use egui_wgpu::ScreenDescriptor;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry,
    output::{OutputHandler, OutputInfo, OutputState},
    reexports::protocols_wlr::foreign_toplevel::v1::client::{
        zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
        zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
    },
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
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use telemetry_ui::{
    HudAnchor, HudConfig, HudOverlayController, HudSnapshot, MonitorOption, draw_hud_with_opacity,
    hud_logical_size,
};
use tracing::{info, warn};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output, wl_registry, wl_seat, wl_surface},
};

#[derive(Debug, Clone, Default)]
pub struct OverlayStatus {
    pub monitors: Vec<MonitorOption>,
    pub active_target: String,
    pub rbr_window_present: bool,
    pub hud_visible: bool,
}

/// Serializes Vulkan device/swapchain initialization between `eframe::run_native` on the main
/// thread and `stagepulse-wl-hud` on the overlay thread.
///
/// Workaround for an AB-BA lock-order deadlock in `libVkLayer_zoolander_wsi.so`: `vkCreateDevice`
/// enters the layer while `libvulkan` holds `loader_lock`, whereas `vkCreateSwapchainKHR` acquires
/// the layer's internal mutex before calling back into `libvulkan`. Ensuring overlay `wgpu`
/// device/swapchain setup never overlaps `eframe::run_native` setup avoids the deadlock.
#[derive(Default)]
struct VulkanInitGateState {
    main_init_active: bool,
    overlay_init_active: bool,
}

struct VulkanInitGate {
    state: Mutex<VulkanInitGateState>,
    cvar: Condvar,
}

struct OverlayInitGuard<'a> {
    gate: &'a VulkanInitGate,
}

impl Drop for OverlayInitGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut s) = self.gate.state.lock() {
            s.overlay_init_active = false;
            self.gate.cvar.notify_all();
        }
    }
}

impl VulkanInitGate {
    fn new(main_init_active: bool) -> Self {
        Self {
            state: Mutex::new(VulkanInitGateState {
                main_init_active,
                overlay_init_active: false,
            }),
            cvar: Condvar::new(),
        }
    }

    fn begin_main_init(&self) {
        let Ok(mut s) = self.state.lock() else {
            return;
        };
        s.main_init_active = true;
        while s.overlay_init_active {
            match self.cvar.wait(s) {
                Ok(guard) => s = guard,
                Err(poisoned) => s = poisoned.into_inner(),
            }
        }
    }

    fn end_main_init(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.main_init_active = false;
            self.cvar.notify_all();
        }
    }

    fn try_begin_overlay_init(&self) -> Option<OverlayInitGuard<'_>> {
        let mut s = self.state.lock().ok()?;
        if s.main_init_active {
            return None;
        }
        s.overlay_init_active = true;
        Some(OverlayInitGuard { gate: self })
    }
}

pub struct WaylandLayerOverlay {
    cfg_tx: triple_buffer::Input<HudConfig>,
    status: Arc<Mutex<OverlayStatus>>,
    stop: Arc<AtomicBool>,
    vulkan_init_gate: Arc<VulkanInitGate>,
    handle: Option<JoinHandle<()>>,
    pub available: bool,
}

impl WaylandLayerOverlay {
    /// Probes Wayland for `zwlr_layer_shell_v1` and, if supported, spawns the dedicated
    /// click-through overlay thread. Returns `available = false` on X11 or GNOME Mutter.
    /// Leaves `hud_rx` with the caller unless the overlay worker starts successfully, so
    /// the deferred viewport fallback can receive live telemetry instead.
    ///
    /// When `defer_wgpu_init` is `true`, the overlay thread defers `wgpu` device/swapchain
    /// creation until `end_main_window_init()` is called (after `eframe` finishes startup).
    pub fn try_spawn(
        initial_cfg: HudConfig,
        hud_rx: &mut Option<triple_buffer::Output<HudSnapshot>>,
        defer_wgpu_init: bool,
    ) -> Self {
        let (cfg_tx, cfg_rx) = triple_buffer::triple_buffer(&initial_cfg);
        let status = Arc::new(Mutex::new(OverlayStatus::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let vulkan_init_gate = Arc::new(VulkanInitGate::new(defer_wgpu_init));

        // Quick probe on current thread so caller knows immediately whether layer-shell works
        let probe_ok = probe_layer_shell_available();
        if !probe_ok {
            return Self {
                cfg_tx,
                status,
                stop,
                vulkan_init_gate,
                handle: None,
                available: false,
            };
        }

        let stop_clone = Arc::clone(&stop);
        let status_clone = Arc::clone(&status);
        let gate_clone = Arc::clone(&vulkan_init_gate);
        let handle = match spawn_hud_worker(hud_rx, move |handoff| {
            thread::Builder::new()
                .name("stagepulse-wl-hud".to_string())
                .spawn(move || {
                    let Ok(hud_rx) = handoff.recv() else {
                        return;
                    };
                    if let Err(e) =
                        run_wayland_overlay(cfg_rx, hud_rx, status_clone, stop_clone, gate_clone)
                    {
                        warn!("Wayland layer-shell overlay exited: {e}");
                    }
                })
        }) {
            Ok(handle) => Some(handle),
            Err(e) => {
                warn!("Wayland layer-shell overlay could not start: {e}");
                None
            }
        };

        let available = handle.is_some();
        Self {
            cfg_tx,
            status,
            stop,
            vulkan_init_gate,
            handle,
            available,
        }
    }

    /// Call before entering `eframe::run_native` so overlay Vulkan init cannot overlap with
    /// `eframe`'s `vkCreateDevice` / swapchain setup.
    pub fn begin_main_window_init(&self) {
        self.vulkan_init_gate.begin_main_init();
    }

    /// Call once `eframe` has finished creating its `wgpu` device/surface (or if `run_native`
    /// returns early) so the overlay thread can initialize its `wgpu` surface.
    pub fn end_main_window_init(&self) {
        self.vulkan_init_gate.end_main_init();
    }

    pub fn update_config(&mut self, cfg: HudConfig) {
        self.cfg_tx.write(cfg);
    }

    pub fn status(&self) -> OverlayStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.vulkan_init_gate.end_main_init();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Hand off the sole triple-buffer reader only after thread creation succeeds.
fn spawn_hud_worker(
    hud_rx: &mut Option<triple_buffer::Output<HudSnapshot>>,
    spawn: impl FnOnce(
        std::sync::mpsc::Receiver<triple_buffer::Output<HudSnapshot>>,
    ) -> std::io::Result<JoinHandle<()>>,
) -> std::io::Result<JoinHandle<()>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = spawn(rx)?;
    if let Err(err) = tx.send(hud_rx.take().expect("hud triple_buffer")) {
        *hud_rx = Some(err.0);
        let _ = handle.join();
        return Err(std::io::Error::other("HUD worker exited before handoff"));
    }
    Ok(handle)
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

/// Synchronously inspects connected Wayland outputs and the Auto RBR target heuristic
/// for `--self-check` diagnostics.
pub fn probe_overlay_diagnostics() -> Option<OverlayStatus> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut event_queue) = registry_queue_init::<WaylandAppState>(&conn).ok()?;
    let qh = event_queue.handle();
    let _layer_shell = LayerShell::bind(&globals, &qh).ok()?;

    // Bind wl_outputs FIRST (via OutputState) and roundtrip so the server knows our
    // wl_output proxies before we bind zwlr_foreign_toplevel_manager_v1 (required for
    // the compositor to emit `output_enter` events referencing our wl_output resources!).
    let mut state = WaylandAppState::new(&globals, &qh);
    let _ = event_queue.roundtrip(&mut state);

    let _foreign_toplevel = globals
        .bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ())
        .ok();
    let _ = event_queue.roundtrip(&mut state);
    let _ = event_queue.roundtrip(&mut state);

    let monitors = build_monitor_options(&state.output_state);
    let ipc_rbr = query_zoolander_rbr_info();
    let rbr_window_present = state
        .toplevels
        .values()
        .any(|tl| is_rbr_game_window(&tl.app_id, &tl.title))
        || ipc_rbr.as_ref().is_some_and(|i| i.game_window_present);
    let active_target = resolve_target_output(
        &state,
        &HudConfig::default(),
        ipc_rbr.as_ref().and_then(|i| i.output.as_deref()),
    )
    .map(|t| format!("{} ({})", t.name, t.reason))
    .unwrap_or_else(|| "Compositor default".to_string());

    Some(OverlayStatus {
        monitors,
        active_target,
        rbr_window_present,
        hud_visible: false,
    })
}

/// Requests compositor activation/focus for an already-open StagePulse window
/// via `zwlr_foreign_toplevel_manager_v1` (Sway, Hyprland, River, Wayfire, Labwc, Zoolander).
/// Best-effort no-op on compositors without `zwlr_foreign_toplevel_manager_v1` (e.g. GNOME).
pub fn focus_stagepulse_window() {
    #[derive(Default)]
    struct FocusToplevel {
        handle: Option<ZwlrForeignToplevelHandleV1>,
        app_id: String,
        title: String,
    }

    #[derive(Default)]
    struct FocusState {
        toplevels: HashMap<ObjectId, FocusToplevel>,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for FocusState {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for FocusState {
        fn event(
            _: &mut Self,
            _: &wl_seat::WlSeat,
            _: wl_seat::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for FocusState {
        fn event(
            state: &mut Self,
            _: &ZwlrForeignToplevelManagerV1,
            event: zwlr_foreign_toplevel_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                    let id = toplevel.id();
                    state.toplevels.insert(
                        id,
                        FocusToplevel {
                            handle: Some(toplevel),
                            app_id: String::new(),
                            title: String::new(),
                        },
                    );
                }
                zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                    state.toplevels.clear();
                }
                _ => {}
            }
        }

        event_created_child!(FocusState, ZwlrForeignToplevelManagerV1, [
            zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
        ]);
    }

    impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for FocusState {
        fn event(
            state: &mut Self,
            proxy: &ZwlrForeignToplevelHandleV1,
            event: zwlr_foreign_toplevel_handle_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let id = proxy.id();
            match event {
                zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                    if let Some(entry) = state.toplevels.get_mut(&id) {
                        entry.title = title;
                    }
                }
                zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                    if let Some(entry) = state.toplevels.get_mut(&id) {
                        entry.app_id = app_id;
                    }
                }
                zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                    state.toplevels.remove(&id);
                    proxy.destroy();
                }
                _ => {}
            }
        }
    }

    let Ok(conn) = Connection::connect_to_env() else {
        return;
    };
    let Ok((globals, mut event_queue)) = registry_queue_init::<FocusState>(&conn) else {
        return;
    };
    let qh = event_queue.handle();
    let Ok(seat) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=9, ()) else {
        return;
    };
    let Ok(_mgr) = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ()) else {
        return;
    };

    let mut state = FocusState::default();
    let _ = event_queue.roundtrip(&mut state);
    let _ = event_queue.roundtrip(&mut state);

    for tl in state.toplevels.values() {
        let is_stagepulse =
            tl.app_id.eq_ignore_ascii_case("stagepulse") || tl.title.starts_with("StagePulse");
        if is_stagepulse && let Some(handle) = &tl.handle {
            handle.activate(&seat);
        }
    }
    let _ = event_queue.roundtrip(&mut state);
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

#[derive(Debug, Clone, Default)]
struct ToplevelInfo {
    app_id: String,
    title: String,
    outputs: Vec<ObjectId>,
    minimized: bool,
    activated: bool,
    fullscreen: bool,
}

struct WaylandAppState {
    registry_state: RegistryState,
    output_state: OutputState,
    toplevels: HashMap<ObjectId, ToplevelInfo>,
    active_surface_id: Option<ObjectId>,
    configured: bool,
    closed: bool,
    width: u32,
    height: u32,
    scale_factor: u32,
    /// `wl_output` id the compositor reports our active layer surface is currently on.
    current_surface_output: Option<ObjectId>,
    /// Set whenever outputs or toplevels change so we refresh UI status cleanly.
    topology_dirty: bool,
}

impl WaylandAppState {
    fn new(globals: &wayland_client::globals::GlobalList, qh: &QueueHandle<Self>) -> Self {
        Self {
            registry_state: RegistryState::new(globals),
            output_state: OutputState::new(globals, qh),
            toplevels: HashMap::new(),
            active_surface_id: None,
            configured: false,
            closed: false,
            width: 220,
            height: 170,
            scale_factor: 1,
            current_surface_output: None,
            topology_dirty: true,
        }
    }

    fn clear_active_surface(&mut self) {
        self.active_surface_id = None;
        self.current_surface_output = None;
        self.configured = false;
        self.closed = false;
    }
}

impl CompositorHandler for WaylandAppState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if self.active_surface_id.as_ref() == Some(&surface.id()) {
            self.scale_factor = new_factor.max(1) as u32;
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if self.active_surface_id.as_ref() == Some(&surface.id()) {
            self.current_surface_output = Some(output.id());
            self.topology_dirty = true;
        }
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if self.active_surface_id.as_ref() == Some(&surface.id())
            && self.current_surface_output.as_ref() == Some(&output.id())
        {
            self.current_surface_output = None;
            self.topology_dirty = true;
        }
    }
}

impl OutputHandler for WaylandAppState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.topology_dirty = true;
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.topology_dirty = true;
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let oid = output.id();
        if self.current_surface_output.as_ref() == Some(&oid) {
            self.current_surface_output = None;
        }
        for tl in self.toplevels.values_mut() {
            tl.outputs.retain(|id| id != &oid);
        }
        self.topology_dirty = true;
    }
}

impl LayerShellHandler for WaylandAppState {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.active_surface_id.as_ref() == Some(&layer.wl_surface().id()) {
            self.closed = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.active_surface_id.as_ref() != Some(&layer.wl_surface().id()) {
            return;
        }
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WaylandAppState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                state.toplevels.entry(toplevel.id()).or_default();
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state.toplevels.clear();
                state.topology_dirty = true;
            }
            _ => {}
        }
    }

    event_created_child!(WaylandAppState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WaylandAppState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = proxy.id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                state.toplevels.entry(id).or_default().title = title;
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                state.toplevels.entry(id).or_default().app_id = app_id;
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                let entry = state.toplevels.entry(id).or_default();
                let oid = output.id();
                if !entry.outputs.contains(&oid) {
                    entry.outputs.push(oid);
                }
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                if let Some(entry) = state.toplevels.get_mut(&id) {
                    let oid = output.id();
                    entry.outputs.retain(|o| o != &oid);
                }
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw } => {
                let (minimized, activated, fullscreen) = parse_toplevel_state(&raw);
                let entry = state.toplevels.entry(id).or_default();
                entry.minimized = minimized;
                entry.activated = activated;
                entry.fullscreen = fullscreen;
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                state.topology_dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevels.remove(&id);
                proxy.destroy();
                state.topology_dirty = true;
            }
            _ => {}
        }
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

fn parse_toplevel_state(raw: &[u8]) -> (bool, bool, bool) {
    let mut minimized = false;
    let mut activated = false;
    let mut fullscreen = false;
    for chunk in raw.chunks_exact(4) {
        let code = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        match code {
            1 => minimized = true,
            2 => activated = true,
            3 => fullscreen = true,
            _ => {}
        }
    }
    (minimized, activated, fullscreen)
}

/// Scores a Wayland toplevel window as a candidate Richard Burns Rally game or launcher window.
/// Returns `None` for unrelated windows.
fn score_rbr_toplevel(
    app_id: &str,
    title: &str,
    minimized: bool,
    activated: bool,
    fullscreen: bool,
) -> Option<i32> {
    let base = if is_rbr_game_window(app_id, title) {
        1000
    } else if is_rbr_launcher_window(app_id, title) {
        150
    } else {
        return None;
    };

    let mut score = base;
    if !minimized {
        score += 200;
    }
    if fullscreen {
        score += 100;
    }
    if activated {
        score += 50;
    }
    Some(score)
}

/// Scores a Wayland output as the primary gaming monitor fallback when RBR is not open.
fn score_primary_output(
    logical_size: (i32, i32),
    position: (i32, i32),
    refresh_mhz: i32,
    is_normal_or_180: bool,
) -> i64 {
    let mut score: i64 = 0;
    // Strongly prefer landscape / unrotated monitors over vertical side displays
    if logical_size.0 >= logical_size.1 {
        score += 10_000;
    }
    if is_normal_or_180 {
        score += 2_000;
    }
    // Conventional primary monitor origin (0, 0)
    if position == (0, 0) {
        score += 5_000;
    }
    // Prefer higher refresh rate & larger resolution as tie-breakers
    score += (refresh_mhz.max(0) / 1000) as i64 * 10;
    score += ((logical_size.0.max(0) as i64) * (logical_size.1.max(0) as i64)) / 100_000;
    score
}

fn output_display_name(info: &OutputInfo) -> String {
    info.name
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("output-{}", info.id))
}

fn output_current_mode(info: &OutputInfo) -> Option<(i32, i32, i32)> {
    info.modes
        .iter()
        .find(|m| m.current)
        .or_else(|| info.modes.first())
        .map(|m| (m.dimensions.0, m.dimensions.1, m.refresh_rate))
}

fn build_monitor_options(output_state: &OutputState) -> Vec<MonitorOption> {
    let mut list = Vec::new();
    for out in output_state.outputs() {
        let Some(info) = output_state.info(&out) else {
            continue;
        };
        let name = output_display_name(&info);
        let mut details = Vec::new();
        if let Some((w, h)) = info.logical_size {
            if let Some((_, _, mhz)) = output_current_mode(&info) {
                let hz = (mhz as f32 / 1000.0).round() as i32;
                if hz > 0 {
                    details.push(format!("{w}×{h} @ {hz} Hz"));
                } else {
                    details.push(format!("{w}×{h}"));
                }
            } else {
                details.push(format!("{w}×{h}"));
            }
        }
        let model_str = format!("{} {}", info.make.trim(), info.model.trim())
            .trim()
            .to_string();
        if !model_str.is_empty() {
            details.push(model_str);
        }
        let label = if details.is_empty() {
            name.clone()
        } else {
            format!("{name} ({})", details.join(" · "))
        };
        list.push(MonitorOption { name, label });
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

struct ResolvedTarget {
    output: wl_output::WlOutput,
    output_id: ObjectId,
    name: String,
    reason: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ZoolanderRbrInfo {
    output: Option<String>,
    game_window_present: bool,
}

/// Optional zero-subprocess fallback for compositors whose `zwlr_foreign_toplevel_handle_v1`
/// only emits `output_enter` for visible workspaces (e.g. Zoolander when RBR sits on an
/// inactive workspace). Queries `$XDG_RUNTIME_DIR/zoolander-<wayland_display>.sock` with a
/// short timeout and returns the best RBR output plus whether an RBR game window exists.
fn query_zoolander_rbr_info() -> Option<ZoolanderRbrInfo> {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok()?;
    let display_name = wayland_display
        .rsplit('/')
        .next()
        .unwrap_or(&wayland_display);
    let sock_path = PathBuf::from(runtime_dir).join(format!("zoolander-{display_name}.sock"));
    let mut stream = UnixStream::connect(&sock_path).ok()?;
    let timeout = Some(Duration::from_millis(120));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    stream.write_all(b"clients-json\n").ok()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);

    let mut reply = String::new();
    stream.read_to_string(&mut reply).ok()?;
    parse_zoolander_clients_rbr_info(&reply)
}

fn parse_zoolander_clients_rbr_info(reply: &str) -> Option<ZoolanderRbrInfo> {
    let json_start = reply.find('[')?;
    let clients: Vec<serde_json::Value> = serde_json::from_str(&reply[json_start..]).ok()?;
    let mut best: Option<(i32, String)> = None;
    let mut game_window_present = false;
    for c in clients {
        let app_id = c.get("app_id").and_then(|v| v.as_str()).unwrap_or("");
        let class = c.get("class").and_then(|v| v.as_str()).unwrap_or("");
        let instance = c.get("instance").and_then(|v| v.as_str()).unwrap_or("");
        let title = c.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let minimized = c
            .get("minimized")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let focused = c.get("focused").and_then(|v| v.as_bool()).unwrap_or(false);
        let fullscreen = c
            .get("fullscreen")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if is_rbr_game_window(app_id, title)
            || (!class.is_empty() && is_rbr_game_window(class, title))
            || (!instance.is_empty() && is_rbr_game_window(instance, title))
        {
            game_window_present = true;
        }

        let Some(output) = c
            .get("output")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let score = (!class.is_empty())
            .then(|| score_rbr_toplevel(class, title, minimized, focused, fullscreen))
            .flatten()
            .or_else(|| {
                (!instance.is_empty())
                    .then(|| score_rbr_toplevel(instance, title, minimized, focused, fullscreen))
                    .flatten()
            })
            .or_else(|| score_rbr_toplevel(app_id, title, minimized, focused, fullscreen));
        let Some(score) = score else {
            continue;
        };
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, output.to_string()));
        }
    }
    Some(ZoolanderRbrInfo {
        output: best.map(|(_, out)| out),
        game_window_present,
    })
}

fn resolve_target_output(
    state: &WaylandAppState,
    cfg: &HudConfig,
    ipc_rbr_output: Option<&str>,
) -> Option<ResolvedTarget> {
    let outputs: Vec<(wl_output::WlOutput, OutputInfo)> = state
        .output_state
        .outputs()
        .filter_map(|o| state.output_state.info(&o).map(|i| (o, i)))
        .collect();
    if outputs.is_empty() {
        return None;
    }

    // 1. Explicit manual target monitor selection
    if !cfg.target_monitor.is_empty() {
        if let Some((out, info)) = outputs
            .iter()
            .find(|(_, info)| output_display_name(info) == cfg.target_monitor)
        {
            return Some(ResolvedTarget {
                output: out.clone(),
                output_id: out.id(),
                name: output_display_name(info),
                reason: "manual",
            });
        }
    }

    // 2. Auto heuristic (Tier 1): active/visible RBR toplevel via zwlr_foreign_toplevel_manager_v1
    let mut best_rbr: Option<(i32, wl_output::WlOutput, String)> = None;
    for tl in state.toplevels.values() {
        let Some(score) = score_rbr_toplevel(
            &tl.app_id,
            &tl.title,
            tl.minimized,
            tl.activated,
            tl.fullscreen,
        ) else {
            continue;
        };
        for oid in &tl.outputs {
            if let Some((out, info)) = outputs.iter().find(|(o, _)| o.id() == *oid) {
                if best_rbr.as_ref().is_none_or(|(best, _, _)| score > *best) {
                    best_rbr = Some((score, out.clone(), output_display_name(info)));
                }
            }
        }
    }
    if let Some((_, output, name)) = best_rbr {
        let output_id = output.id();
        let reason = if cfg.target_monitor.is_empty() {
            "auto: RBR / ReRBR"
        } else {
            "fallback: RBR / ReRBR"
        };
        return Some(ResolvedTarget {
            output,
            output_id,
            name,
            reason,
        });
    }

    // 2b. Auto heuristic (Tier 2): compositor IPC for RBR on inactive/background workspaces
    if let Some(rbr_out_name) = ipc_rbr_output {
        if let Some((out, info)) = outputs
            .iter()
            .find(|(_, info)| output_display_name(info) == rbr_out_name)
        {
            let reason = if cfg.target_monitor.is_empty() {
                "auto: RBR / ReRBR"
            } else {
                "fallback: RBR / ReRBR"
            };
            return Some(ResolvedTarget {
                output: out.clone(),
                output_id: out.id(),
                name: output_display_name(info),
                reason,
            });
        }
    }

    // 3. Smart primary monitor fallback (landscape + origin (0,0) + highest refresh)
    let mut best_primary: Option<(i64, wl_output::WlOutput, String)> = None;
    for (out, info) in &outputs {
        let (w, h, mhz) = output_current_mode(info).unwrap_or((0, 0, 0));
        let logical_size = info.logical_size.unwrap_or((w, h));
        let pos = info.logical_position.unwrap_or(info.location);
        let normal_or_180 = matches!(
            info.transform,
            wl_output::Transform::Normal | wl_output::Transform::_180
        );
        let score = score_primary_output(logical_size, pos, mhz, normal_or_180);
        if best_primary
            .as_ref()
            .is_none_or(|(best, _, _)| score > *best)
        {
            best_primary = Some((score, out.clone(), output_display_name(info)));
        }
    }

    best_primary.map(|(_, output, name)| {
        let output_id = output.id();
        let reason = if cfg.target_monitor.is_empty() {
            "auto: primary"
        } else {
            "fallback: primary"
        };
        ResolvedTarget {
            output,
            output_id,
            name,
            reason,
        }
    })
}

/// Non-blocking Wayland event pump: flushes outbound requests, reads any buffered server
/// events (ignoring `WouldBlock`), and dispatches them into `WaylandAppState`.
fn pump_wayland_events(
    conn: &Connection,
    event_queue: &mut EventQueue<WaylandAppState>,
    state: &mut WaylandAppState,
) {
    let _ = event_queue.dispatch_pending(state);
    let _ = conn.flush();
    if let Some(guard) = conn.prepare_read() {
        let _ = guard.read();
    }
    let _ = event_queue.dispatch_pending(state);
}

struct OverlayGpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

struct ActiveSurface {
    // Drop GPU resources BEFORE `layer` (which owns `wl_surface`) to avoid destroying
    // the underlying Wayland surface ahead of `vkDestroySurfaceKHR`.
    renderer: egui_wgpu::Renderer,
    surface: wgpu::Surface<'static>,
    surface_cfg: wgpu::SurfaceConfiguration,
    egui_ctx: egui::Context,
    applied_cfg: HudConfig,
    target_output_id: Option<ObjectId>,
    target_output_name: Option<String>,
    layer: LayerSurface,
}

fn run_wayland_overlay(
    mut cfg_rx: triple_buffer::Output<HudConfig>,
    mut hud_rx: triple_buffer::Output<HudSnapshot>,
    shared_status: Arc<Mutex<OverlayStatus>>,
    stop: Arc<AtomicBool>,
    vulkan_init_gate: Arc<VulkanInitGate>,
) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, mut event_queue) =
        registry_queue_init::<WaylandAppState>(&conn).map_err(|e| e.to_string())?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| e.to_string())?;

    // Bind wl_outputs BEFORE zwlr_foreign_toplevel_manager_v1 so the compositor can emit
    // `output_enter` events referencing our bound `wl_output` proxies immediately.
    let mut state = WaylandAppState::new(&globals, &qh);
    let _ = event_queue.roundtrip(&mut state);

    let foreign_toplevel = globals
        .bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ())
        .ok();
    let _ = event_queue.roundtrip(&mut state);
    let _ = event_queue.roundtrip(&mut state);

    let has_foreign_toplevel = foreign_toplevel.is_some();
    // Keep `gpu` declared before `active` so all surfaces/renderers drop before `device`/`instance`.
    let mut gpu: Option<OverlayGpu> = None;
    let mut active: Option<ActiveSurface> = None;
    let mut hud_ctrl = HudOverlayController::default();
    let mut rbr_probe = RbrWindowProbe::default();
    let mut last_published_target = String::new();
    let mut last_published_monitors: Vec<MonitorOption> = Vec::new();
    let mut last_published_rbr_present = false;
    let mut last_published_hud_visible = false;
    let mut cached_ipc_rbr: Option<ZoolanderRbrInfo> = query_zoolander_rbr_info();
    let mut last_ipc_poll = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        pump_wayland_events(&conn, &mut event_queue, &mut state);

        let now = Instant::now();
        let cfg = cfg_rx.read().clone();
        // Refresh compositor IPC cache on topology changes or every 500 ms when HUD is active / Auto mode
        if (cfg.enabled || cfg.target_monitor.is_empty())
            && (state.topology_dirty
                || now.saturating_duration_since(last_ipc_poll) >= Duration::from_millis(500))
        {
            cached_ipc_rbr = query_zoolander_rbr_info();
            last_ipc_poll = now;
        }

        let toplevel_rbr = state
            .toplevels
            .values()
            .any(|tl| is_rbr_game_window(&tl.app_id, &tl.title));
        let ipc_rbr = cached_ipc_rbr
            .as_ref()
            .is_some_and(|info| info.game_window_present);
        let rbr_window_present = if has_foreign_toplevel || cached_ipc_rbr.is_some() {
            toplevel_rbr || ipc_rbr
        } else {
            rbr_probe.is_present(now)
        };

        let was_visible = hud_ctrl.is_visible();
        let (should_show, _) = hud_ctrl.update(&cfg, rbr_window_present, now);

        let desired = resolve_target_output(
            &state,
            &cfg,
            cached_ipc_rbr.as_ref().and_then(|i| i.output.as_deref()),
        );

        // Publish updated monitor list, target label, and HUD visibility to the UI whenever they change
        let target_label = desired
            .as_ref()
            .map(|t| format!("{} ({})", t.name, t.reason))
            .unwrap_or_else(|| "Compositor default".to_string());
        if state.topology_dirty
            || target_label != last_published_target
            || rbr_window_present != last_published_rbr_present
            || should_show != last_published_hud_visible
        {
            let monitors = build_monitor_options(&state.output_state);
            if monitors != last_published_monitors
                || target_label != last_published_target
                || rbr_window_present != last_published_rbr_present
                || should_show != last_published_hud_visible
            {
                if let Ok(mut s) = shared_status.lock() {
                    s.monitors = monitors.clone();
                    s.active_target = target_label.clone();
                    s.rbr_window_present = rbr_window_present;
                    s.hud_visible = should_show;
                }
                last_published_monitors = monitors;
                last_published_target = target_label;
                last_published_rbr_present = rbr_window_present;
                last_published_hud_visible = should_show;
            }
            state.topology_dirty = false;
        }

        if !should_show {
            if active.is_some() {
                drop_active_surface(&mut active, gpu.as_ref(), &mut state, &conn);
                info!(
                    "Hid Wayland layer-shell HUD surface (enabled={}, rbr_present={})",
                    cfg.enabled, rbr_window_present
                );
            }
            thread::sleep(Duration::from_millis(60));
            continue;
        }

        // Re-initialize surface if compositor closed it or target output changed
        if let Some(act) = active.as_ref() {
            let output_mismatch = match (&desired, &act.target_output_id) {
                (Some(d), Some(cur)) => d.output_id != *cur,
                (Some(_), None) => true,
                _ => false,
            };
            let compositor_moved_surface = match (&desired, &state.current_surface_output) {
                (Some(d), Some(actual)) => *actual != d.output_id,
                _ => false,
            };
            if state.closed || output_mismatch || compositor_moved_surface {
                info!(
                    "Re-initializing Wayland HUD overlay: {:?} -> {} (closed={}, mismatch={}, moved={})",
                    act.target_output_name,
                    desired
                        .as_ref()
                        .map(|d| format!("{} ({})", d.name, d.reason))
                        .unwrap_or_else(|| "default".to_string()),
                    state.closed,
                    output_mismatch,
                    compositor_moved_surface,
                );
                drop_active_surface(&mut active, gpu.as_ref(), &mut state, &conn);
            }
        }

        // Create Layer::Overlay click-through surface on demand
        if active.is_none() {
            // Defer Vulkan device/swapchain creation while `eframe::run_native` is initializing
            // on the main thread (prevents AB-BA deadlock in `libVkLayer_zoolander_wsi.so`).
            let Some(_vk_init_guard) = vulkan_init_gate.try_begin_overlay_init() else {
                thread::sleep(Duration::from_millis(16));
                continue;
            };
            let wl_surf = compositor.create_surface(&qh);
            // Empty wl_region = 100% click-through (passes all pointer input to RBR/XWayland!)
            if let Ok(empty_region) = Region::new(&compositor) {
                wl_surf.set_input_region(Some(empty_region.wl_region()));
            }
            let target_wl_output = desired.as_ref().map(|d| &d.output);
            let layer = layer_shell.create_layer_surface(
                &qh,
                wl_surf,
                Layer::Overlay,
                Some("stagepulse-hud"),
                target_wl_output,
            );
            let (w, h) = apply_layer_layout(&layer, &cfg);
            state.active_surface_id = Some(layer.wl_surface().id());
            state.width = w;
            state.height = h;
            state.configured = false;
            state.closed = false;
            state.current_surface_output = desired.as_ref().map(|d| d.output_id.clone());
            layer.commit();

            while !state.configured && !state.closed && !stop.load(Ordering::Relaxed) {
                event_queue
                    .blocking_dispatch(&mut state)
                    .map_err(|e| e.to_string())?;
            }
            if state.closed || stop.load(Ordering::Relaxed) {
                state.clear_active_surface();
                thread::sleep(Duration::from_millis(60));
                continue;
            }

            let raw_display = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
                NonNull::new(conn.backend().display_ptr() as *mut _).ok_or("null wl_display")?,
            ));
            let raw_window = RawWindowHandle::Wayland(WaylandWindowHandle::new(
                NonNull::new(layer.wl_surface().id().as_ptr() as *mut _)
                    .ok_or("null wl_surface")?,
            ));

            let instance = gpu.as_ref().map_or_else(
                || wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle()),
                |g| g.instance.clone(),
            );
            let surface = unsafe {
                instance
                    .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                        raw_display_handle: Some(raw_display),
                        raw_window_handle: raw_window,
                    })
                    .map_err(|e| format!("wgpu surface: {e}"))?
            };

            let gpu_ref = match gpu.as_ref() {
                Some(existing) => existing,
                None => {
                    let adapter =
                        pollster_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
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

                    gpu.insert(OverlayGpu {
                        instance,
                        adapter,
                        device,
                        queue,
                    })
                }
            };

            let caps = surface.get_capabilities(&gpu_ref.adapter);
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| f.is_srgb())
                .or_else(|| caps.formats.first().copied())
                .ok_or("no supported wgpu surface formats")?;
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
                caps.alpha_modes
                    .first()
                    .copied()
                    .ok_or("no supported wgpu alpha modes")?
            };

            let mut surface_cfg = surface
                .get_default_config(
                    &gpu_ref.adapter,
                    state.width.max(1) * state.scale_factor,
                    state.height.max(1) * state.scale_factor,
                )
                .ok_or("surface default config unavailable")?;
            surface_cfg.format = format;
            surface_cfg.present_mode = wgpu::PresentMode::Fifo;
            surface_cfg.alpha_mode = alpha_mode;
            surface.configure(&gpu_ref.device, &surface_cfg);

            let renderer = egui_wgpu::Renderer::new(
                &gpu_ref.device,
                format,
                egui_wgpu::RendererOptions::default(),
            );
            let egui_ctx = egui::Context::default();

            let target_name = desired.as_ref().map(|d| d.name.clone());
            let target_id = desired.as_ref().map(|d| d.output_id.clone());
            info!(
                "Started native Wayland wlr-layer-shell HUD on {} ({}x{}, alpha={:?})",
                desired
                    .as_ref()
                    .map(|d| format!("{} [{}]", d.name, d.reason))
                    .unwrap_or_else(|| "default".to_string()),
                surface_cfg.width,
                surface_cfg.height,
                alpha_mode
            );

            active = Some(ActiveSurface {
                renderer,
                surface,
                surface_cfg,
                egui_ctx,
                applied_cfg: cfg.clone(),
                target_output_id: target_id,
                target_output_name: target_name,
                layer,
            });
            // Reset the blink start timestamp once GPU/surface setup completes so all 3 blinks
            // render cleanly from frame 0.
            if !was_visible {
                hud_ctrl.restart_blink(&cfg, Instant::now());
            }
        }

        if let (Some(gpu_ref), Some(act)) = (gpu.as_ref(), active.as_mut()) {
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
                act.applied_cfg = cfg.clone();
            }

            let target_w = state.width.max(1) * state.scale_factor;
            let target_h = state.height.max(1) * state.scale_factor;
            if act.surface_cfg.width != target_w || act.surface_cfg.height != target_h {
                if let Some(_vk_init_guard) = vulkan_init_gate.try_begin_overlay_init() {
                    act.surface_cfg.width = target_w;
                    act.surface_cfg.height = target_h;
                    act.surface.configure(&gpu_ref.device, &act.surface_cfg);
                }
            }

            let snap = *hud_rx.read();
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(state.width as f32, state.height as f32),
                )),
                ..Default::default()
            };

            let opacity_mult = hud_ctrl.current_opacity(&cfg, Instant::now());
            let full_output = act.egui_ctx.run_ui(raw_input, |ui| {
                draw_hud_with_opacity(ui, &snap, &cfg, opacity_mult);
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
                        .update_texture(&gpu_ref.device, &gpu_ref.queue, *id, delta);
                }
            }

            let mut recreate_surface = false;
            match act.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(frame) => {
                    render_overlay_frame(gpu_ref, act, &clipped, &screen_desc, frame);
                }
                wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                    render_overlay_frame(gpu_ref, act, &clipped, &screen_desc, frame);
                    if let Some(_vk_init_guard) = vulkan_init_gate.try_begin_overlay_init() {
                        act.surface.configure(&gpu_ref.device, &act.surface_cfg);
                    }
                }
                wgpu::CurrentSurfaceTexture::Outdated => {
                    if let Some(_vk_init_guard) = vulkan_init_gate.try_begin_overlay_init() {
                        act.surface.configure(&gpu_ref.device, &act.surface_cfg);
                    }
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    warn!("Wayland HUD wgpu surface lost; recreating");
                    recreate_surface = true;
                }
                wgpu::CurrentSurfaceTexture::Timeout
                | wgpu::CurrentSurfaceTexture::Occluded
                | wgpu::CurrentSurfaceTexture::Validation => {}
            }

            for id in &full_output.textures_delta.free {
                act.renderer.free_texture(id);
            }

            if recreate_surface {
                drop_active_surface(&mut active, gpu.as_ref(), &mut state, &conn);
            }
        }

        thread::sleep(Duration::from_millis(16));
    }

    Ok(())
}

fn drop_active_surface(
    active: &mut Option<ActiveSurface>,
    gpu: Option<&OverlayGpu>,
    state: &mut WaylandAppState,
    conn: &Connection,
) {
    if let Some(gpu_ref) = gpu {
        let _ = gpu_ref.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_millis(100)),
        });
    }
    *active = None;
    state.clear_active_surface();
    let _ = conn.flush();
}

fn render_overlay_frame(
    gpu_ref: &OverlayGpu,
    act: &mut ActiveSurface,
    clipped: &[egui::ClippedPrimitive],
    screen_desc: &ScreenDescriptor,
    frame: wgpu::SurfaceTexture,
) {
    let view = frame
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = gpu_ref
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("stagepulse-wl-hud"),
        });

    act.renderer.update_buffers(
        &gpu_ref.device,
        &gpu_ref.queue,
        &mut encoder,
        clipped,
        screen_desc,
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
            .render(&mut rpass.forget_lifetime(), clipped, screen_desc);
    }

    gpu_ref.queue.submit(Some(encoder.finish()));
    gpu_ref.queue.present(frame);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_receiver_remains_live_for_fallback_when_thread_spawn_fails() {
        let (mut tx, rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let mut hud_rx = Some(rx);
        let result = spawn_hud_worker(&mut hud_rx, |_| {
            Err(std::io::Error::other("simulated thread creation failure"))
        });
        assert!(result.is_err());

        tx.write(HudSnapshot {
            time_s: 42.0,
            ..Default::default()
        });
        assert_eq!(
            hud_rx.as_mut().expect("fallback receiver").read().time_s,
            42.0
        );
    }

    #[test]
    fn hud_receiver_is_restored_when_worker_exits_before_handoff() {
        let (mut tx, rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let mut hud_rx = Some(rx);
        let result = spawn_hud_worker(&mut hud_rx, |handoff| {
            drop(handoff);
            Ok(thread::spawn(|| {}))
        });
        assert!(result.is_err());

        tx.write(HudSnapshot {
            time_s: 43.0,
            ..Default::default()
        });
        assert_eq!(
            hud_rx.as_mut().expect("fallback receiver").read().time_s,
            43.0
        );
    }

    #[test]
    fn hud_receiver_is_handed_to_started_worker() {
        let (mut tx, rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let mut hud_rx = Some(rx);
        tx.write(HudSnapshot {
            time_s: 44.0,
            ..Default::default()
        });
        let handle = spawn_hud_worker(&mut hud_rx, |handoff| {
            thread::Builder::new().spawn(move || {
                let mut rx = handoff.recv().expect("worker receiver");
                assert_eq!(rx.read().time_s, 44.0);
            })
        })
        .expect("worker started");
        assert!(hud_rx.is_none());
        handle.join().unwrap();
    }

    #[test]
    fn rbr_sim_window_beats_launcher_and_ignores_unrelated_apps() {
        let sim = score_rbr_toplevel(
            "richardburnsrally_sse.exe",
            "Richard Burns Rally - DirectX9",
            false,
            false,
            true,
        )
        .expect("RBR sim matches");
        let launcher = score_rbr_toplevel("rsf_launcher.exe", "RSF Launcher", true, false, false)
            .expect("launcher matches as fallback");
        assert!(sim > launcher);

        let rerbr_sim =
            score_rbr_toplevel("rerbr", "ReRBR", false, false, true).expect("ReRBR viewer matches");
        let rerbr_launcher = score_rbr_toplevel("rerbr", "ReRBR 0.1.0-alpha.9", false, true, false)
            .expect("ReRBR launcher matches as fallback");
        assert!(rerbr_sim > rerbr_launcher);

        assert!(score_rbr_toplevel("stagepulse", "StagePulse", false, true, false).is_none());
        assert!(score_rbr_toplevel("discord", "Discord", false, false, false).is_none());
        assert!(
            score_rbr_toplevel(
                "zen",
                "JodusNodus/rerbr: Richard Burns Rally — Zen Browser",
                false,
                false,
                false
            )
            .is_none()
        );
        assert!(
            score_rbr_toplevel(
                "zen",
                "Richard Burns Rally - YouTube — Zen Browser",
                false,
                false,
                false
            )
            .is_none()
        );
    }

    #[test]
    fn primary_output_heuristic_prefers_landscape_origin_high_refresh() {
        let dp1 = score_primary_output((2560, 1440), (0, 0), 279_961, true);
        let dp3 = score_primary_output((1440, 2560), (2560, -620), 74_971, false);
        assert!(dp1 > dp3);
    }

    #[test]
    fn parse_toplevel_state_decodes_flags() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&2u32.to_ne_bytes()); // activated
        raw.extend_from_slice(&3u32.to_ne_bytes()); // fullscreen
        assert_eq!(parse_toplevel_state(&raw), (false, true, true));
    }

    #[test]
    fn rerbr_hud_follows_the_viewer_even_when_the_launcher_is_focused() {
        let sample = r#"[
            {"app_id":"rerbr","title":"ReRBR 0.1.0","output":"DP-1","focused":true},
            {"app_id":"rerbr","title":"ReRBR","output":"DP-2"}
        ]"#;
        let info = parse_zoolander_clients_rbr_info(sample).unwrap();
        assert!(info.game_window_present);
        assert_eq!(info.output.as_deref(), Some("DP-2"));
    }

    #[test]
    fn zoolander_clients_json_finds_rbr_output_across_workspaces() {
        let sample = "HELLO zoolander\nOK json\n[\
            {\"app_id\":\"stagepulse\",\"title\":\"StagePulse\",\"output\":\"DP-3\",\"minimized\":false,\"focused\":true,\"fullscreen\":false},\
            {\"app_id\":\"rsf_launcher.exe\",\"title\":\"RSF Launcher\",\"output\":\"DP-3\",\"minimized\":true,\"focused\":false,\"fullscreen\":false},\
            {\"app_id\":\"richardburnsrally_sse.exe\",\"title\":\"Richard Burns Rally - DirectX9\",\"output\":\"DP-1\",\"minimized\":false,\"focused\":false,\"fullscreen\":true}\
        ]\n";
        assert_eq!(
            parse_zoolander_clients_rbr_info(sample),
            Some(ZoolanderRbrInfo {
                output: Some("DP-1".to_string()),
                game_window_present: true,
            })
        );
    }

    #[test]
    fn zoolander_clients_json_does_not_treat_launcher_or_browser_as_rbr_game_window() {
        let sample = "ZLCTL 1\nOK json\n[\
            {\"app_id\":\"steam_app_default\",\"title\":\"RSF Launcher\",\"output\":\"DP-1\",\"minimized\":false,\"focused\":false,\"fullscreen\":false},\
            {\"app_id\":\"rerbr\",\"title\":\"ReRBR 0.1.0-alpha.9\",\"output\":\"DP-1\",\"minimized\":false,\"focused\":false,\"fullscreen\":false},\
            {\"app_id\":\"zen\",\"title\":\"JodusNodus/rerbr: Richard Burns Rally, rewritten from scratch in Rust. Native on Linux, macOS and Windows. — Zen Browser\",\"output\":\"DP-1\",\"minimized\":false,\"focused\":false,\"fullscreen\":false},\
            {\"app_id\":\"antigravity\",\"title\":\"RBR HUD Blink and Hide\",\"output\":\"DP-1\",\"minimized\":false,\"focused\":true,\"fullscreen\":false}\
        ]\n";
        assert_eq!(
            parse_zoolander_clients_rbr_info(sample),
            Some(ZoolanderRbrInfo {
                output: Some("DP-1".to_string()),
                game_window_present: false,
            })
        );
    }

    #[test]
    fn vulkan_init_gate_serializes_main_and_overlay_setup() {
        let gate = Arc::new(VulkanInitGate::new(true));
        // Deferred on startup while main window is initializing
        assert!(gate.try_begin_overlay_init().is_none());

        gate.end_main_init();
        let overlay_guard = gate
            .try_begin_overlay_init()
            .expect("overlay init allowed after main init completes");

        // Reopening main window waits until in-flight overlay init drops its guard
        let gate_bg = Arc::clone(&gate);
        let main_entered = Arc::new(AtomicBool::new(false));
        let main_entered_bg = Arc::clone(&main_entered);
        let waiter = thread::spawn(move || {
            gate_bg.begin_main_init();
            main_entered_bg.store(true, Ordering::SeqCst);
            gate_bg.end_main_init();
        });

        thread::sleep(Duration::from_millis(20));
        assert!(
            !main_entered.load(Ordering::SeqCst),
            "main init must wait while overlay holds init guard"
        );

        drop(overlay_guard);
        waiter.join().expect("waiter thread joins cleanly");
        assert!(main_entered.load(Ordering::SeqCst));
        assert!(gate.try_begin_overlay_init().is_some());
    }
}
