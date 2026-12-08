//! StagePulse — Cross-Platform Sim DualSense Haptics, Adaptive Triggers & Grip HUD.

#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod config;
mod hil_lab;
mod overlay_viewport;
#[cfg(target_os = "linux")]
mod overlay_wayland;
mod rbr_window;
mod recordings;
mod runtime;
mod single_instance;
mod tray;
#[cfg(target_os = "windows")]
mod win32_window;

use config::AppConfig;
use eframe::egui;
use raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
use runtime::{RuntimeCommand, StagePulseRuntime, TraceSample, parse_relay_csv};
use single_instance::{AcquireOutcome, SingleInstanceGuard};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};
use telemetry_ui::{AppAction, MainTab, PALETTE, UiRuntimeView, draw_main_panel};
use tracing::{info, warn};
use tray::{TrayCommand, TrayController};

const HISTORY_WINDOW_S: f64 = 6.0;
const HISTORY_MAX_LEN: usize = 4096;
const MAX_DISPLAY_EXTRAPOLATION_S: f64 = 0.05;
const BASE_60_FPS_PERIOD: Duration = Duration::from_nanos(16_666_667);
const BASE_60_FPS_VSYNC_LEAD: Duration = Duration::from_millis(2);
const TOAST_LIFETIME: Duration = Duration::from_secs(3);
const TOAST_FADE: Duration = Duration::from_millis(400);

/// Short-lived floating status message (e.g. "Saved config.toml").
struct StatusToast {
    text: String,
    is_error: bool,
    expires_at: Instant,
}

impl StatusToast {
    fn new(text: String, is_error: bool) -> Self {
        Self {
            text,
            is_error,
            expires_at: Instant::now() + TOAST_LIFETIME,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run one egui frame and clear its 	extures_delta: egui panics under
    /// debug_assertions if an unapplied TexturesDelta is dropped.
    fn run_ui_and_clear(ctx: &egui::Context, run_ui: impl FnMut(&mut egui::Ui)) {
        let mut output = ctx.run_ui(egui::RawInput::default(), run_ui);
        output.textures_delta.clear();
    }

    #[test]
    fn status_toast_schedules_fade_then_expires() {
        let ctx = egui::Context::default();
        let mut toast = Some(StatusToast::new("Saved config.toml".into(), false));
        let expires_at = toast.as_ref().unwrap().expires_at;
        run_ui_and_clear(&ctx, |_| {
            assert_eq!(
                draw_status_toast(&ctx, &mut toast, expires_at - TOAST_LIFETIME),
                Some(TOAST_LIFETIME - TOAST_FADE)
            );
        });
        run_ui_and_clear(&ctx, |_| {
            assert_eq!(
                draw_status_toast(&ctx, &mut toast, expires_at - Duration::from_millis(200)),
                Some(Duration::from_millis(16))
            );
        });
        run_ui_and_clear(&ctx, |_| {
            assert_eq!(
                draw_status_toast(&ctx, &mut toast, expires_at - Duration::from_millis(1)),
                Some(Duration::from_millis(1))
            );
        });
        assert!(toast.is_some());
        run_ui_and_clear(&ctx, |_| {
            assert_eq!(draw_status_toast(&ctx, &mut toast, expires_at), None);
        });
        assert!(toast.is_none());
    }

    #[test]
    fn push_ring_prunes_to_six_second_window_at_low_and_high_fps() {
        let mut ring = VecDeque::new();
        // Simulate 90 seconds at 3 Hz (unfocused)
        for i in 0..270 {
            let t = i as f64 / 3.0;
            push_ring(&mut ring, [t, 0.25]);
        }
        let last_t = ring.back().unwrap()[0];
        let first_t = ring.front().unwrap()[0];
        assert!(
            first_t >= last_t - HISTORY_WINDOW_S - 1.0,
            "stale point retained: first_t={first_t}, last_t={last_t}"
        );
        assert!(ring.len() <= 21);

        // Simulate 10 seconds at 60 Hz (focused / full-speed unfocused)
        ring.clear();
        for i in 0..600 {
            let t = i as f64 / 60.0;
            push_ring(&mut ring, [t, -0.5]);
        }
        let last_t = ring.back().unwrap()[0];
        let first_t = ring.front().unwrap()[0];
        assert!(
            ring.len() >= 360,
            "expected full 6s at 60Hz, got {}",
            ring.len()
        );
        assert!(first_t >= last_t - HISTORY_WINDOW_S - 0.05);

        // Simulate a long hidden-to-tray gap (> 6s)
        push_ring(&mut ring, [last_t + 15.0, 0.0]);
        assert_eq!(ring.len(), 1);
    }

    #[test]
    fn adaptive_repaint_honors_unfocused_full_speed_and_native_refresh_toggles() {
        let mut pacer = FramePacer::default();
        let t0 = Instant::now();
        // Native refresh rate enabled -> immediate VSync-paced repaint (`Duration::ZERO`)
        assert_eq!(
            adaptive_repaint_delay(
                true, false, false, true, false, true, false, None, &mut pacer, t0
            ),
            Duration::ZERO
        );
        assert_eq!(
            adaptive_repaint_delay(
                true, false, false, false, true, true, false, None, &mut pacer, t0
            ),
            Duration::ZERO
        );

        // Base 60 FPS mode (native_refresh_rate = false) uses phase-locked 60 Hz pacing
        let d0 = adaptive_repaint_delay(
            true, false, false, false, true, false, false, None, &mut pacer, t0,
        );
        assert!(d0 > Duration::ZERO && d0 <= BASE_60_FPS_PERIOD);

        // Unfocused without full_fps_when_unfocused stays throttled even if native_refresh_rate is on
        assert_eq!(
            adaptive_repaint_delay(
                true, false, false, false, false, true, false, None, &mut pacer, t0
            ),
            Duration::from_millis(330)
        );
        // An enabled/active viewport HUD does NOT force the unfocused root window to full FPS
        assert_eq!(
            adaptive_repaint_delay(
                true, false, false, false, false, true, true, None, &mut pacer, t0
            ),
            Duration::from_millis(250)
        );
        // Minimized, occluded, or hidden windows stay throttled even if toggles are on
        assert_eq!(
            adaptive_repaint_delay(
                true, true, false, false, true, true, false, None, &mut pacer, t0
            ),
            Duration::from_millis(330)
        );
        assert_eq!(
            adaptive_repaint_delay(
                true, false, true, false, true, true, false, None, &mut pacer, t0
            ),
            Duration::from_millis(330)
        );
        assert_eq!(
            adaptive_repaint_delay(
                false, false, false, false, true, true, false, None, &mut pacer, t0
            ),
            Duration::from_millis(500)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_adapter_rank_prefers_dx12_and_honors_power_preference() {
        use eframe::wgpu::{Backend, DeviceType, PowerPreference};

        let dx12_dgpu = windows_adapter_rank(
            Backend::Dx12,
            DeviceType::DiscreteGpu,
            PowerPreference::HighPerformance,
        );
        let vk_dgpu = windows_adapter_rank(
            Backend::Vulkan,
            DeviceType::DiscreteGpu,
            PowerPreference::HighPerformance,
        );
        let dx12_igpu = windows_adapter_rank(
            Backend::Dx12,
            DeviceType::IntegratedGpu,
            PowerPreference::HighPerformance,
        );
        assert!(dx12_dgpu < vk_dgpu);
        assert!(dx12_igpu < vk_dgpu);
        assert!(dx12_dgpu < dx12_igpu);

        let low_igpu = windows_adapter_rank(
            Backend::Dx12,
            DeviceType::IntegratedGpu,
            PowerPreference::LowPower,
        );
        let low_dgpu = windows_adapter_rank(
            Backend::Dx12,
            DeviceType::DiscreteGpu,
            PowerPreference::LowPower,
        );
        assert!(low_igpu < low_dgpu);
    }

    #[test]
    fn frame_pacer_maintains_60fps_on_75hz_pulldown_and_early_input_redraws() {
        // Simulate a 75 Hz VSync display (13.333 ms per VSync) with base 60 FPS target.
        let vsync_75 = Duration::from_nanos(13_333_333);
        let t0 = Instant::now();
        let mut pacer = FramePacer::default();
        let mut now = t0;
        let mut vsync_idx = 0u64;
        let mut frame_times_ms = Vec::new();

        for _ in 0..20 {
            let delay = pacer.next_60fps_delay(now);
            let wake = now + delay;
            // Next VSync at or after `wake`
            while t0 + vsync_75 * (vsync_idx as u32) < wake {
                vsync_idx += 1;
            }
            let next_vsync = t0 + vsync_75 * (vsync_idx as u32);
            frame_times_ms.push((next_vsync - now).as_secs_f64() * 1000.0);
            now = next_vsync;
        }
        // Average over 20 frames (5 cycles of 4 frames per 5 VSyncs) must be ~60 FPS (16.67 ms), NOT 37.5 FPS (26.67 ms)!
        let avg_ms = frame_times_ms.iter().sum::<f64>() / frame_times_ms.len() as f64;
        assert!(
            (avg_ms - 16.667).abs() < 0.2,
            "expected ~60 FPS (16.67 ms avg) on 75 Hz display, got {avg_ms:.2} ms ({frame_times_ms:?})"
        );

        // Early input-driven redraw before scheduled deadline must preserve the deadline.
        let mut pacer2 = FramePacer::default();
        let d_initial = pacer2.next_60fps_delay(t0);
        let early = t0 + Duration::from_millis(5);
        let d_remaining = pacer2.next_60fps_delay(early);
        assert_eq!(d_initial - Duration::from_millis(5), d_remaining);
    }

    #[test]
    fn continuous_chart_display_time_advances_when_display_exceeds_engine_rate() {
        // Engine stuck at 10.000 s while 280 Hz display advances in 3.57 ms steps
        let mut prev = 10.000;
        for step in 1..=6 {
            let ui_now = 10.000 + (step as f64) * 0.00357;
            let t = compute_chart_display_time(10.000, ui_now, prev);
            assert!(
                t > prev,
                "expected smooth forward step at 280 Hz step {step}: prev={prev}, t={t}"
            );
            prev = t;
        }
        // Clamped if engine actually stalls > MAX_DISPLAY_EXTRAPOLATION_S
        let stalled = compute_chart_display_time(10.000, 10.500, prev);
        assert!((stalled - (10.000 + MAX_DISPLAY_EXTRAPOLATION_S)).abs() < 1e-9);
        // Never regresses if a frame arrives slightly after clamp
        assert_eq!(compute_chart_display_time(10.000, 10.010, stalled), stalled);
    }

    #[test]
    fn deferred_hud_yield_tracker_adapts_across_monitor_refresh_rates() {
        let mut tracker = DeferredHudYieldTracker::default();
        let mut now = Instant::now();

        // Simulate 280 Hz primary monitor (3.57 ms VSync) with HUD deadline 12 ms away.
        let far_hud = Some(now + Duration::from_millis(12));
        let d1 = tracker.adjust_delay(Duration::ZERO, now, false, far_hud);
        assert_eq!(d1, Duration::from_millis(2));
        tracker.on_frame_end(now, d1);

        now += Duration::from_nanos(3_570_000);
        tracker.on_frame_start(now, false);
        assert_eq!(
            tracker.est_present_duration,
            Duration::from_nanos(3_570_000)
        );

        // Simulate a 1.8 s window drag across monitors: must NOT inflate est_present_duration,
        // and overdue HUD must force a yield large enough to outlast a 60/75 Hz VSync wait.
        now += Duration::from_millis(1800);
        tracker.on_frame_start(now, true);
        assert_eq!(
            tracker.est_present_duration,
            Duration::from_nanos(3_570_000)
        );
        let d_recover = tracker.adjust_delay(Duration::ZERO, now, true, None);
        assert!(d_recover >= Duration::from_millis(28));
        tracker.on_frame_end(now, d_recover);

        // Now on a 75 Hz secondary monitor (13.33 ms VSync): once an un-throttled frame overruns
        // 2 ms, est_present_duration learns ~13.33 ms and subsequent yields leave >= 4 ms after VSync.
        now += d_recover;
        tracker.on_frame_start(now, false);
        let d_probe = tracker.adjust_delay(
            Duration::ZERO,
            now,
            false,
            Some(now + Duration::from_millis(16)),
        );
        assert_eq!(d_probe, Duration::from_millis(2));
        tracker.on_frame_end(now, d_probe);

        let vsync_75 = Duration::from_nanos(13_333_333);
        now += vsync_75;
        tracker.on_frame_start(now, false);
        assert_eq!(tracker.est_present_duration, vsync_75);

        let near_hud = Some(now + Duration::from_millis(14));
        let d_yield_75 = tracker.adjust_delay(Duration::ZERO, now, false, near_hud);
        assert!(
            d_yield_75 >= vsync_75 + Duration::from_millis(4),
            "expected yield past 75 Hz VSync ({vsync_75:?}), got {d_yield_75:?}"
        );

        // Even with base_delay = 14.67 ms (60 Hz FramePacer) on a 60 Hz monitor (16.67 ms VSync),
        // overdue or near-due HUD must push delay past 16.67 ms.
        let vsync_60 = Duration::from_nanos(16_666_667);
        tracker.on_frame_end(now, Duration::from_millis(14));
        now += vsync_60;
        tracker.on_frame_start(now, false);
        assert_eq!(tracker.est_present_duration, vsync_60);
        let d_yield_60 = tracker.adjust_delay(
            Duration::from_millis(14),
            now,
            false,
            Some(now + Duration::from_millis(10)),
        );
        assert!(d_yield_60 >= vsync_60 + Duration::from_millis(4));

        // Moving back to a faster monitor where requested delays are met decays the estimate.
        for _ in 0..30 {
            let d = tracker.adjust_delay(
                Duration::ZERO,
                now,
                false,
                Some(now + Duration::from_millis(5)),
            );
            tracker.on_frame_end(now, d);
            now += d;
            tracker.on_frame_start(now, false);
        }
        assert!(tracker.est_present_duration < vsync_60);
    }
}

/// Persistent state owned outside `eframe::run_native` so the audio DSP, DualSense HID,
/// Wayland layer-shell HUD, and system tray survive hide-to-tray window close/reopen cycles.
struct HostState {
    cfg: AppConfig,
    recordings_dir_input: String,
    saved_cfg_toml: String,
    runtime: StagePulseRuntime,
    #[cfg(target_os = "linux")]
    wl_overlay: overlay_wayland::WaylandLayerOverlay,
    viewport_hud: overlay_viewport::ViewportHudState,
    active_tab: MainTab,
    slip_history: VecDeque<[f64; 2]>,
    vcm_left_history: VecDeque<[f64; 2]>,
    vcm_right_history: VecDeque<[f64; 2]>,
    trace_scratch: Vec<TraceSample>,
    last_trace_t: f64,
    last_chart_x_max: f64,
    last_sent_haptics: haptics_dsp::HapticConfig,
    last_sent_ctrl: platform_io::ControllerConfig,
    tray: TrayController,
    single_instance: Option<SingleInstanceGuard>,
    activation_rx: Option<crossbeam_channel::Receiver<()>>,
    window_visible: bool,
    quit_requested: bool,
    is_wayland_runtime: bool,
}

impl HostState {
    fn new(single_instance: Option<SingleInstanceGuard>) -> Self {
        let cfg = AppConfig::load();
        let recordings_dir_input = cfg
            .recordings_dir
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let saved_cfg_toml = toml::to_string(&cfg).unwrap_or_default();
        let mut runtime = StagePulseRuntime::spawn(&cfg);

        let last_sent_haptics = cfg.haptics;
        let last_sent_ctrl = cfg.controller.clone();
        let tray = TrayController::new(cfg.tray.enabled, true, cfg.hud.enabled);
        let activation_rx = single_instance.as_ref().map(|g| g.receiver().clone());

        let start_hidden = cfg.tray.enabled
            && cfg.tray.start_in_tray
            && (tray.is_available() || cfg!(target_os = "windows"));

        #[cfg(target_os = "linux")]
        let wl_overlay = overlay_wayland::WaylandLayerOverlay::try_spawn(
            cfg.hud.clone(),
            runtime.hud_rx.take().expect("hud triple_buffer"),
            !start_hidden,
        );
        #[cfg(target_os = "linux")]
        let viewport_hud = overlay_viewport::ViewportHudState::default();
        #[cfg(not(target_os = "linux"))]
        let viewport_hud = overlay_viewport::ViewportHudState::new(runtime.hud_rx.take());

        Self {
            cfg,
            recordings_dir_input,
            saved_cfg_toml,
            runtime,
            #[cfg(target_os = "linux")]
            wl_overlay,
            viewport_hud,
            active_tab: MainTab::LiveTelemetry,
            slip_history: VecDeque::with_capacity(2048),
            vcm_left_history: VecDeque::with_capacity(2048),
            vcm_right_history: VecDeque::with_capacity(2048),
            trace_scratch: Vec::with_capacity(64),
            last_trace_t: -1.0,
            last_chart_x_max: 0.0,
            last_sent_haptics,
            last_sent_ctrl,
            tray,
            single_instance,
            activation_rx,
            window_visible: !start_hidden,
            quit_requested: false,
            is_wayland_runtime: is_wayland_env(),
        }
    }

    fn overlay_backend_label(&self) -> &'static str {
        #[cfg(target_os = "linux")]
        {
            if self.wl_overlay.available {
                return "Native Wayland wlr-layer-shell (Layer::Overlay Click-Through)";
            }
            return "eframe Secondary Viewport (X11 / GNOME Fallback)";
        }
        #[cfg(target_os = "windows")]
        {
            "Windows Transparent Always-On-Top Viewport (WS_EX_TRANSPARENT)"
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            "eframe Secondary Viewport"
        }
    }

    fn uses_wayland_layer_overlay(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.wl_overlay.available
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn shutdown(&mut self) {
        if let Some(mut inst) = self.single_instance.take() {
            inst.shutdown();
        }
        let _ = self.cfg.save();
        self.tray.shutdown();
        #[cfg(target_os = "linux")]
        self.wl_overlay.shutdown();
        self.runtime.shutdown();
    }
}

struct StagePulseApp {
    host: Rc<RefCell<HostState>>,
    status_toast: Option<StatusToast>,
    frame_pacer: FramePacer,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    hud_yield_tracker: DeferredHudYieldTracker,
    is_wayland: bool,
    was_minimized: bool,
    restore_grace_until: Option<Instant>,
    focus_retry_until: Option<Instant>,
    startup_settle_frames: u8,
    main_init_released: bool,
    #[cfg(target_os = "windows")]
    win32_hwnd: Option<isize>,
    #[cfg(target_os = "windows")]
    dwm_draws_border: bool,
    #[cfg(target_os = "windows")]
    last_dwm_focused: Option<bool>,
}

impl StagePulseApp {
    fn new(cc: &eframe::CreationContext<'_>, host: Rc<RefCell<HostState>>) -> Self {
        telemetry_ui::theme::apply_theme(&cc.egui_ctx);
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            let adapter_info = rs.adapter.get_info();
            info!(
                "GPU renderer: {} (backend={:?}, type={:?}, driver='{}' '{}')",
                adapter_info.name,
                adapter_info.backend,
                adapter_info.device_type,
                adapter_info.driver,
                adapter_info.driver_info
            );
            rs.device.on_uncaptured_error(std::sync::Arc::new(|err| {
                tracing::error!("wgpu uncaptured error: {err}");
            }));
            rs.device.set_device_lost_callback(|reason, msg| {
                tracing::error!("wgpu device lost ({reason:?}): {msg}");
            });
        }
        let is_wayland = matches!(
            cc.display_handle().map(|h| h.as_raw()),
            Ok(RawDisplayHandle::Wayland(_))
        );
        #[cfg(target_os = "windows")]
        let (win32_hwnd, dwm_draws_border) = {
            use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
            let hwnd = cc.window_handle().ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                _ => None,
            });
            let dwm_ok =
                hwnd.is_some_and(|h| win32_window::configure_dwm_chrome(h, PALETTE.border_strong));
            (hwnd, dwm_ok)
        };
        {
            let mut h = host.borrow_mut();
            h.is_wayland_runtime = is_wayland;
            h.tray.set_egui_ctx(Some(cc.egui_ctx.clone()));
            if let Some(inst) = &h.single_instance {
                inst.set_egui_ctx(Some(cc.egui_ctx.clone()));
            }
            let tray_enabled = h.cfg.tray.enabled;
            let visible = h.window_visible;
            let hud_enabled = h.cfg.hud.enabled;
            h.tray.sync(tray_enabled, visible, hud_enabled);
        }
        Self {
            host,
            status_toast: None,
            frame_pacer: FramePacer::default(),
            hud_yield_tracker: DeferredHudYieldTracker::default(),
            is_wayland,
            was_minimized: false,
            restore_grace_until: None,
            focus_retry_until: None,
            startup_settle_frames: 0,
            main_init_released: false,
            #[cfg(target_os = "windows")]
            win32_hwnd,
            #[cfg(target_os = "windows")]
            dwm_draws_border,
            #[cfg(target_os = "windows")]
            last_dwm_focused: None,
        }
    }

    fn maybe_release_main_init(&mut self, host: &HostState) {
        if self.main_init_released {
            return;
        }
        // Wait until eframe finishes its initial Wayland configure/resize swapchain setup
        // and first couple frames before allowing the overlay thread to initialize wgpu.
        self.startup_settle_frames = self.startup_settle_frames.saturating_add(1);
        if self.startup_settle_frames >= 3 {
            self.main_init_released = true;
            #[cfg(target_os = "linux")]
            host.wl_overlay.end_main_window_init();
            #[cfg(not(target_os = "linux"))]
            let _ = host;
        }
    }

    fn hide_window(ctx: &egui::Context, host: &mut HostState, is_wayland: bool) {
        host.window_visible = false;
        if is_wayland {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    fn show_window(&mut self, ctx: &egui::Context, host: &mut HostState) {
        let now = Instant::now();
        host.window_visible = true;
        self.was_minimized = false;
        self.restore_grace_until = Some(now + Duration::from_millis(300));
        self.focus_retry_until = Some(now + Duration::from_millis(250));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        if self.is_wayland {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
            #[cfg(target_os = "linux")]
            std::thread::spawn(overlay_wayland::focus_stagepulse_window);
        }
    }
}

impl eframe::App for StagePulseApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Deferred secondary viewports (the HUD overlay) clear with app.clear_color().
        // Root window panels paint opaque backgrounds, while the transparent HUD needs alpha 0.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let host_rc = Rc::clone(&self.host);
        let host = host_rc.borrow();
        self.maybe_release_main_init(&host);
        if !host.uses_wayland_layer_overlay() {
            host.viewport_hud.nudge_if_overdue(ctx, Instant::now());
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let is_wayland = self.is_wayland;
        let host_rc = Rc::clone(&self.host);
        let mut host_ref = host_rc.borrow_mut();
        let host = &mut *host_ref;

        self.maybe_release_main_init(host);

        host.tray.sync(
            host.cfg.tray.enabled,
            host.window_visible,
            host.cfg.hud.enabled,
        );

        // Drain system tray events before handling close/minimize/UI
        while let Some(cmd) = host.tray.try_recv() {
            match cmd {
                TrayCommand::ToggleWindow => {
                    if host.window_visible {
                        Self::hide_window(&ctx, host, is_wayland);
                    } else {
                        self.show_window(&ctx, host);
                    }
                }
                TrayCommand::ToggleHud => {
                    host.cfg.hud.enabled = !host.cfg.hud.enabled;
                }
                TrayCommand::Quit => {
                    host.quit_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // Drain single-instance activation signals (always unhide from tray + focus)
        let mut activate_requested = false;
        if let Some(rx) = &host.activation_rx {
            while rx.try_recv().is_ok() {
                activate_requested = true;
            }
        }
        if activate_requested {
            self.show_window(&ctx, host);
        }

        // Minimize-to-tray (Windows & X11 where winit reports minimized state)
        let now = Instant::now();
        let in_restore_grace = self.restore_grace_until.is_some_and(|until| now < until);
        if !in_restore_grace {
            self.restore_grace_until = None;
        }
        if !is_wayland && !in_restore_grace {
            let minimized = ctx.input(|i| i.viewport().minimized) == Some(true);
            if minimized
                && !self.was_minimized
                && host.window_visible
                && host.cfg.tray.enabled
                && host.cfg.tray.minimize_to_tray
                && host.tray.is_available()
            {
                Self::hide_window(&ctx, host, is_wayland);
            }
            self.was_minimized = minimized;
        }

        // Close-to-tray interception
        if ctx.input(|i| i.viewport().close_requested()) && !host.quit_requested {
            if host.cfg.tray.enabled && host.cfg.tray.close_to_tray && host.tray.is_available() {
                if is_wayland {
                    // Let Wayland close the toplevel surface so it disappears from taskbar/dock;
                    // `main()` will keep HostState alive and wait on tray events to reopen.
                    host.window_visible = false;
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    host.window_visible = false;
                }
            } else {
                host.quit_requested = true;
            }
        }

        let snap = host.runtime.ui_rx.read().clone();

        if host.window_visible {
            // Drain all 240–250 Hz engine trace samples since the previous frame so
            // 60 FPS, 75 FPS pulldown, and 280+ FPS displays all preserve the full waveform.
            let mut scratch = std::mem::take(&mut host.trace_scratch);
            host.runtime
                .drain_trace_samples_since(host.last_trace_t, &mut scratch);
            if scratch.is_empty() && host.slip_history.is_empty() && snap.hud.time_s > 0.0 {
                let peak_signed_slip = snap
                    .hud
                    .telem
                    .slip_pct
                    .into_iter()
                    .max_by(|a, b| a.abs().total_cmp(&b.abs()))
                    .unwrap_or(0.0) as f64
                    / 100.0;
                scratch.push(TraceSample {
                    time_s: snap.hud.time_s,
                    peak_signed_slip,
                    left_vcm: snap.hud.left_vcm as f64,
                    right_vcm: snap.hud.right_vcm as f64,
                });
            }
            for sample in &scratch {
                push_ring(
                    &mut host.slip_history,
                    [sample.time_s, sample.peak_signed_slip],
                );
                push_ring(&mut host.vcm_left_history, [sample.time_s, sample.left_vcm]);
                push_ring(
                    &mut host.vcm_right_history,
                    [sample.time_s, sample.right_vcm],
                );
                host.last_trace_t = sample.time_s;
            }
            host.trace_scratch = scratch;

            // Advance the chart's live X edge monotonically using the shared engine clock
            // so refresh rates above the engine publish rate (e.g. 280 Hz > 250 Hz) scroll smoothly.
            let engine_t = host.last_trace_t.max(snap.hud.time_s);
            let ui_now_s = now
                .saturating_duration_since(host.runtime.start_time)
                .as_secs_f64();
            let chart_x_max = compute_chart_display_time(engine_t, ui_now_s, host.last_chart_x_max);
            host.last_chart_x_max = chart_x_max;

            let slip_vec: Vec<[f64; 2]> = host.slip_history.iter().copied().collect();
            let lv_vec: Vec<[f64; 2]> = host.vcm_left_history.iter().copied().collect();
            let rv_vec: Vec<[f64; 2]> = host.vcm_right_history.iter().copied().collect();
            let overlay_label = host.overlay_backend_label();
            let tray_available = host.tray.is_available();
            #[cfg(target_os = "linux")]
            let overlay_status = if host.wl_overlay.available {
                host.wl_overlay.status()
            } else {
                overlay_wayland::OverlayStatus::default()
            };
            #[cfg(not(target_os = "linux"))]
            let overlay_monitors: Vec<telemetry_ui::MonitorOption> = Vec::new();
            #[cfg(not(target_os = "linux"))]
            let overlay_active_monitor = "";
            let has_unsaved_changes =
                toml::to_string(&host.cfg).unwrap_or_default() != host.saved_cfg_toml;
            #[cfg(target_os = "windows")]
            let window_chrome = {
                let minimize_hides_to_tray =
                    tray_available && host.cfg.tray.enabled && host.cfg.tray.minimize_to_tray;
                let close_hides_to_tray =
                    tray_available && host.cfg.tray.enabled && host.cfg.tray.close_to_tray;
                Some(telemetry_ui::WindowChrome {
                    minimize_hides_to_tray,
                    minimize_tooltip: if minimize_hides_to_tray {
                        "Minimize to Tray"
                    } else {
                        "Minimize"
                    },
                    close_tooltip: if close_hides_to_tray {
                        "Close to Tray"
                    } else {
                        "Close"
                    },
                    draw_outer_border: !self.dwm_draws_border,
                })
            };
            #[cfg(not(target_os = "windows"))]
            let window_chrome = None;

            let recordings_dir_label = host
                .cfg
                .recordings_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|e| e);
            let actions = {
                let mut view = UiRuntimeView {
                    hud_snap: &snap.hud,
                    active_source: snap.active_source,
                    bench_state: &snap.bench_state,
                    replay_state: &snap.replay_state,
                    replay_files: &snap.replay_files,
                    controller: &snap.controller,
                    audio_health: &snap.audio_health,
                    audio_devices: &snap.audio_devices,
                    selected_audio_device: &mut host.cfg.preferred_audio_device,
                    slip_history: &slip_vec,
                    vcm_left_history: &lv_vec,
                    vcm_right_history: &rv_vec,
                    sweep_active: snap.sweep_active,
                    sweep_progress: snap.sweep_progress,
                    sweep_results: &snap.sweep_results,
                    sweep_suggestion: snap.sweep_suggestion,
                    udp_port: &mut host.cfg.rbr_udp_port,
                    udp_relay_csv: &mut host.cfg.udp_relay_csv,
                    rbr_udp_listen_port: snap.rbr_udp_listen_port,
                    rbr_udp_error: snap.rbr_udp_error.as_deref(),
                    recording_active: snap.recording_active,
                    recording_error: snap.recording_error.as_deref(),
                    auto_record_live: &mut host.cfg.auto_record_live,
                    recordings_dir_input: &mut host.recordings_dir_input,
                    recordings_dir_label: &recordings_dir_label,
                    rbr_ffb_source: snap.rbr_ffb_source,
                    has_unsaved_changes,
                    overlay_backend_label: overlay_label,
                    #[cfg(target_os = "linux")]
                    hud_monitors: &overlay_status.monitors,
                    #[cfg(target_os = "linux")]
                    hud_active_monitor: &overlay_status.active_target,
                    #[cfg(target_os = "linux")]
                    hud_rbr_detected: if host.wl_overlay.available {
                        overlay_status.rbr_window_present
                    } else {
                        host.viewport_hud.rbr_present
                    },
                    #[cfg(target_os = "linux")]
                    hud_visible: if host.wl_overlay.available {
                        overlay_status.hud_visible
                    } else {
                        host.viewport_hud.hud_visible
                    },
                    #[cfg(not(target_os = "linux"))]
                    hud_monitors: &overlay_monitors,
                    #[cfg(not(target_os = "linux"))]
                    hud_active_monitor: overlay_active_monitor,
                    #[cfg(not(target_os = "linux"))]
                    hud_rbr_detected: host.viewport_hud.rbr_present,
                    #[cfg(not(target_os = "linux"))]
                    hud_visible: host.viewport_hud.hud_visible,
                    tray_cfg: &mut host.cfg.tray,
                    tray_available,
                    full_fps_when_unfocused: &mut host.cfg.full_fps_when_unfocused,
                    native_refresh_rate: &mut host.cfg.native_refresh_rate,
                    chart_x_max: Some(chart_x_max),
                    window_chrome,
                };

                draw_main_panel(
                    ui,
                    &mut host.active_tab,
                    &mut host.cfg.haptics,
                    &mut host.cfg.controller,
                    &mut host.cfg.hud,
                    &mut view,
                )
            };

            // Dispatch discrete UI actions
            for action in actions {
                match action {
                    AppAction::Bench(b) => {
                        let _ = host.runtime.cmd_tx.try_send(RuntimeCommand::Bench(b));
                    }
                    AppAction::Replay(r) => {
                        let _ = host.runtime.cmd_tx.try_send(RuntimeCommand::Replay(r));
                    }
                    AppAction::RefreshRecordings => {
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::RefreshRecordings);
                    }
                    AppAction::SetRecordingsDirectory(input) => {
                        let mut candidate = host.cfg.clone();
                        candidate.recordings_dir = if input.trim().is_empty() {
                            None
                        } else {
                            Some(std::path::PathBuf::from(input))
                        };
                        let result = candidate.prepare_recordings_dir().and_then(|path| {
                            host.runtime
                                .cmd_tx
                                .try_send(RuntimeCommand::SetRecordingsDirectory(path))
                                .map_err(|e| format!("Cannot apply recordings directory: {e}"))
                        });
                        match result {
                            Ok(()) => {
                                host.cfg.recordings_dir = candidate.recordings_dir;
                                host.recordings_dir_input = host
                                    .cfg
                                    .recordings_dir
                                    .as_ref()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                self.status_toast = Some(StatusToast::new(
                                    "Recordings folder applied. Save Config to keep it.".into(),
                                    false,
                                ));
                            }
                            Err(e) => self.status_toast = Some(StatusToast::new(e, true)),
                        }
                    }
                    AppAction::OpenRecordingsFolder => {
                        if let Err(e) = host
                            .cfg
                            .prepare_recordings_dir()
                            .and_then(|path| recordings::open_folder(&path))
                        {
                            self.status_toast = Some(StatusToast::new(e, true));
                        }
                    }
                    AppAction::SelectGameSource(g) => {
                        let _ = host.runtime.cmd_tx.try_send(RuntimeCommand::SetSource(g));
                    }
                    AppAction::SetStageSurface(s) => {
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::SetStageSurface(s));
                    }
                    AppAction::ReconnectAudio(pref) => {
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::ReconnectAudio(pref));
                    }
                    AppAction::RefreshAudioDevices => {
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::RefreshAudioDevices);
                    }
                    AppAction::StartImuSweep => {
                        let _ = host.runtime.cmd_tx.try_send(RuntimeCommand::StartSweep);
                    }
                    AppAction::CancelImuSweep => {
                        let _ = host.runtime.cmd_tx.try_send(RuntimeCommand::CancelSweep);
                    }
                    AppAction::ApplySweepSuggestion {
                        rear_hz,
                        front_hz,
                        rear_gain,
                    } => {
                        host.cfg.haptics.rear_hz_range = rear_hz;
                        host.cfg.haptics.front_hz_range = front_hz;
                        host.cfg.haptics.rear_gain = rear_gain;
                    }
                    AppAction::SaveConfig => match host.cfg.save() {
                        Ok(p) => {
                            info!("Saved config to {}", p.display());
                            host.saved_cfg_toml = toml::to_string(&host.cfg).unwrap_or_default();
                            self.status_toast =
                                Some(StatusToast::new(format!("Saved {}", p.display()), false));
                        }
                        Err(e) => {
                            self.status_toast =
                                Some(StatusToast::new(format!("Save failed: {e}"), true));
                        }
                    },
                    AppAction::ApplyUdpSettings { port, relay_csv } => {
                        let relays = parse_relay_csv(&relay_csv);
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::UpdateUdp { port, relays });
                    }
                    AppAction::ToggleRecording => {
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::ToggleRecording);
                    }
                    AppAction::SetAutoRecord(enabled) => {
                        let _ = host
                            .runtime
                            .cmd_tx
                            .try_send(RuntimeCommand::SetAutoRecord(enabled));
                    }
                    AppAction::HideToTray => {
                        if host.tray.is_available() && host.cfg.tray.enabled {
                            Self::hide_window(&ctx, host, is_wayland);
                        }
                    }
                    AppAction::QuitApp => {
                        host.quit_requested = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        // Push live config edits immediately to the engine
        if host.cfg.haptics != host.last_sent_haptics {
            let _ = host
                .runtime
                .cmd_tx
                .try_send(RuntimeCommand::UpdateHapticConfig(host.cfg.haptics));
            host.last_sent_haptics = host.cfg.haptics;
        }
        if host.cfg.controller != host.last_sent_ctrl {
            let _ = host
                .runtime
                .cmd_tx
                .try_send(RuntimeCommand::UpdateControllerConfig(
                    host.cfg.controller.clone(),
                ));
            host.last_sent_ctrl = host.cfg.controller.clone();
        }

        // Sync tray after UI & TrayCommand edits
        host.tray.sync(
            host.cfg.tray.enabled,
            host.window_visible,
            host.cfg.hud.enabled,
        );

        let toast_repaint = if host.window_visible {
            draw_status_toast(&ctx, &mut self.status_toast, Instant::now())
        } else {
            None
        };

        // Update Wayland wlr-layer-shell overlay OR show Windows/X11 secondary viewport
        #[cfg(target_os = "linux")]
        if host.wl_overlay.available {
            host.wl_overlay.update_config(host.cfg.hud.clone());
        }

        let uses_wl_overlay = host.uses_wayland_layer_overlay();
        if !uses_wl_overlay {
            overlay_viewport::show_viewport_overlay(
                &ctx,
                &snap.hud,
                &host.cfg.hud,
                &mut host.viewport_hud,
            );
        }

        // Adaptive repaint discipline: 60 Hz (or native refresh) while focused or configured
        // to animate while unfocused; 3–4 Hz in background or when occluded/minimized
        // (a visible toast keeps repainting so it fades out and clears on time).
        let minimized = ctx.input(|i| i.viewport().minimized) == Some(true);
        let occluded = ctx.input(|i| i.viewport().occluded) == Some(true);
        let focused = ctx.input(|i| i.focused);
        #[cfg(target_os = "windows")]
        if self.dwm_draws_border
            && let Some(hwnd) = self.win32_hwnd
            && self.last_dwm_focused != Some(focused)
        {
            let border = if focused {
                PALETTE.border_strong
            } else {
                PALETTE.border_subtle
            };
            win32_window::set_dwm_border_color(hwnd, border);
            self.last_dwm_focused = Some(focused);
        }
        if focused {
            self.focus_retry_until = None;
        } else if let Some(until) = self.focus_retry_until {
            if Instant::now() < until && host.window_visible {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            } else {
                self.focus_retry_until = None;
            }
        }
        let frame_now = Instant::now();
        #[cfg(target_os = "windows")]
        let yield_for_deferred_hud = !uses_wl_overlay
            && host.viewport_hud.hud_visible
            && host.window_visible
            && !minimized
            && !occluded;
        #[cfg(not(target_os = "windows"))]
        let yield_for_deferred_hud = false;

        // While the Windows deferred HUD is active alongside an unfocused root window,
        // cap the background root window at 60 Hz rather than uncapped native refresh (e.g. 280 Hz)
        // so it does not compete with RBR or starve the HUD's WM_PAINT loop.
        let allow_native_refresh =
            host.cfg.native_refresh_rate && (focused || !yield_for_deferred_hud);
        let mut delay = adaptive_repaint_delay(
            host.window_visible,
            minimized,
            occluded,
            focused,
            host.cfg.full_fps_when_unfocused,
            allow_native_refresh,
            !uses_wl_overlay && host.cfg.hud.enabled,
            toast_repaint,
            &mut self.frame_pacer,
            frame_now,
        );
        if self.focus_retry_until.is_some() || !self.main_init_released {
            delay = delay.min(Duration::from_millis(16));
        }

        if yield_for_deferred_hud {
            let hud_overdue = host
                .viewport_hud
                .is_hud_overdue(frame_now, Duration::from_millis(20));
            let hud_deadline = host.viewport_hud.next_hud_deadline();
            self.hud_yield_tracker
                .on_frame_start(frame_now, hud_overdue);
            let effective_delay =
                self.hud_yield_tracker
                    .adjust_delay(delay, frame_now, hud_overdue, hud_deadline);
            ctx.request_repaint_after(effective_delay);
            self.hud_yield_tracker
                .on_frame_end(Instant::now(), effective_delay);
        } else {
            self.hud_yield_tracker.reset();
            if delay.is_zero() {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(delay);
            }
        }
    }

    fn on_exit(&mut self) {
        let h = self.host.borrow();
        self.main_init_released = true;
        #[cfg(target_os = "linux")]
        h.wl_overlay.end_main_window_init();
        h.tray.set_egui_ctx(None);
        if let Some(inst) = &h.single_instance {
            inst.set_egui_ctx(None);
        }
    }
}

#[derive(Debug, Default)]
struct FramePacer {
    next_deadline: Option<Instant>,
}

/// Estimates the root window's `present()` / VSync duration so Windows repaint yields leave
/// an actual idle gap after `present()` completes (preventing `PeekMessageW` from always
/// picking the root window's `WM_PAINT` ahead of the deferred HUD viewport, even when the
/// root window is moved onto a slower 60/75 Hz secondary monitor).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Default)]
struct DeferredHudYieldTracker {
    last_ui_end: Option<Instant>,
    last_requested_delay: Duration,
    est_present_duration: Duration,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl DeferredHudYieldTracker {
    fn reset(&mut self) {
        self.last_ui_end = None;
        self.last_requested_delay = Duration::ZERO;
        self.est_present_duration = Duration::ZERO;
    }

    fn on_frame_start(&mut self, now: Instant, hud_overdue: bool) {
        let Some(prev_end) = self.last_ui_end else {
            return;
        };
        let wall_dt = now.saturating_duration_since(prev_end);
        // Ignore long pauses such as OS modal window drags across monitors.
        if wall_dt > Duration::from_millis(100) {
            return;
        }
        let capped_dt = wall_dt.min(Duration::from_millis(40));
        if self.last_requested_delay <= Duration::from_millis(2)
            || wall_dt > self.last_requested_delay + Duration::from_millis(1)
        {
            self.est_present_duration = self.est_present_duration.max(capped_dt);
        } else if !hud_overdue {
            self.est_present_duration = self.est_present_duration.mul_f32(0.99);
        }
    }

    fn adjust_delay(
        &self,
        base_delay: Duration,
        now: Instant,
        hud_overdue: bool,
        hud_next_deadline: Option<Instant>,
    ) -> Duration {
        if hud_overdue {
            let min_yield = (self.est_present_duration + Duration::from_millis(12))
                .max(Duration::from_millis(28));
            return base_delay.max(min_yield);
        }

        if let Some(deadline) = hud_next_deadline {
            let until_hud = deadline.saturating_duration_since(now);
            let present_window = self.est_present_duration + Duration::from_millis(2);
            if until_hud <= present_window {
                let min_yield = (self.est_present_duration + Duration::from_millis(4))
                    .max(until_hud + Duration::from_millis(4));
                return base_delay.max(min_yield);
            }
        }

        if base_delay.is_zero() {
            // Avoid posting Duration::ZERO (WM_USER) inside WM_PAINT while a deferred HUD
            // viewport is active, which can starve the HUD window's synthesized WM_PAINT.
            Duration::from_millis(2)
        } else {
            base_delay
        }
    }

    fn on_frame_end(&mut self, now: Instant, requested_delay: Duration) {
        self.last_ui_end = Some(now);
        self.last_requested_delay = requested_delay;
    }
}

impl FramePacer {
    fn reset(&mut self) {
        self.next_deadline = None;
    }

    /// Phase-locked 60 FPS deadline pacer that keeps 60 Hz locked without missing VSyncs
    /// and maintains clean 3:2 pulldown (~60 FPS average) on mismatched monitors like 75 Hz.
    fn next_60fps_delay(&mut self, now: Instant) -> Duration {
        let deadline = match self.next_deadline {
            Some(prev) if now < prev => prev,
            Some(prev) => {
                let candidate = prev + BASE_60_FPS_PERIOD;
                if candidate <= now || now.saturating_duration_since(prev) > BASE_60_FPS_PERIOD * 2
                {
                    now + BASE_60_FPS_PERIOD - BASE_60_FPS_VSYNC_LEAD
                } else {
                    candidate
                }
            }
            None => now + BASE_60_FPS_PERIOD - BASE_60_FPS_VSYNC_LEAD,
        };
        self.next_deadline = Some(deadline);
        deadline.saturating_duration_since(now)
    }
}

#[inline]
fn compute_chart_display_time(engine_t: f64, ui_now_s: f64, prev_display_t: f64) -> f64 {
    let clamped_ui = ui_now_s
        .max(engine_t)
        .min(engine_t + MAX_DISPLAY_EXTRAPOLATION_S);
    clamped_ui.max(prev_display_t)
}

#[allow(clippy::too_many_arguments)]
fn adaptive_repaint_delay(
    window_visible: bool,
    minimized: bool,
    occluded: bool,
    focused: bool,
    full_fps_when_unfocused: bool,
    native_refresh_rate: bool,
    viewport_hud_enabled: bool,
    toast_repaint: Option<Duration>,
    frame_pacer: &mut FramePacer,
    now: Instant,
) -> Duration {
    let active_window = window_visible && !minimized && !occluded;
    if active_window && (focused || full_fps_when_unfocused) {
        if native_refresh_rate {
            frame_pacer.reset();
            Duration::ZERO
        } else {
            frame_pacer.next_60fps_delay(now)
        }
    } else {
        frame_pacer.reset();
        let idle = if viewport_hud_enabled {
            Duration::from_millis(250)
        } else if window_visible {
            Duration::from_millis(330)
        } else {
            Duration::from_millis(500)
        };
        toast_repaint.map_or(idle, |d| d.min(idle))
    }
}

fn push_ring(ring: &mut VecDeque<[f64; 2]>, pt: [f64; 2]) {
    if !pt[0].is_finite() || !pt[1].is_finite() {
        return;
    }
    if let Some(last) = ring.back_mut() {
        if pt[0] < last[0] || pt[0] - last[0] > HISTORY_WINDOW_S {
            ring.clear();
        } else if (pt[0] - last[0]).abs() < 1e-6 {
            *last = pt;
            return;
        }
    }
    ring.push_back(pt);

    let cutoff = pt[0] - HISTORY_WINDOW_S;
    while ring.front().is_some_and(|first| {
        first[0] < cutoff
            && (cutoff - first[0] > 1.0 || ring.get(1).is_some_and(|second| second[0] < cutoff))
    }) {
        ring.pop_front();
    }
    while ring.len() > HISTORY_MAX_LEN {
        ring.pop_front();
    }
}

fn draw_status_toast(
    ctx: &egui::Context,
    status_toast: &mut Option<StatusToast>,
    now: Instant,
) -> Option<Duration> {
    let toast = status_toast.as_ref()?;
    let remaining = toast.expires_at.saturating_duration_since(now);
    if remaining.is_zero() {
        *status_toast = None;
        return None;
    }

    let color = if toast.is_error {
        PALETTE.danger_text
    } else {
        PALETTE.text_primary
    };
    let opacity = (remaining.as_secs_f32() / TOAST_FADE.as_secs_f32()).min(1.0);
    egui::Area::new(egui::Id::unique("stagepulse_toast"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-14.0, -14.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(opacity);
            egui::Frame::NONE
                .fill(PALETTE.bg_elevated)
                .stroke(egui::Stroke::new(1.0, PALETTE.border_strong))
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(&toast.text).color(color))
                });
        });

    Some(if remaining > TOAST_FADE {
        remaining - TOAST_FADE
    } else {
        remaining.min(Duration::from_millis(16))
    })
}

fn run_self_check() {
    println!("StagePulse Hardware & Environment Self-Check");
    println!("============================================");

    // 1. DSX.Mod.v1 live probe (read-only GetDSXStatus)
    println!(
        "DSX process running    : {}",
        if dsx_bridge::detect_dsx_process_running() {
            "yes"
        } else {
            "no"
        }
    );
    #[cfg(target_os = "windows")]
    println!(
        "DSX Windows mod pipe   : {}",
        if dsx_bridge::detect_dsx_windows_pipe() {
            "present (\\\\.\\pipe\\DSX.Mod.v1)"
        } else {
            "not found"
        }
    );
    #[cfg(not(target_os = "windows"))]
    {
        println!(
            "DSX Linux proxy active : {}",
            dsx_bridge::detect_dsx_proxy_active()
        );
        println!(
            "DSX Linux mod socket   : {:?}",
            dsx_bridge::detect_dsx_linux_socket()
        );
    }
    match dsx_bridge::DsxV3Client::connect_default().and_then(|mut c| c.get_status()) {
        Ok(resp) => {
            println!(
                "DSX.Mod.v1 status      : OK (connected={}, battery={}%, devices={}, diagnostics={})",
                resp.is_controller_connected,
                resp.battery_level,
                resp.devices.len(),
                resp.diagnostics.len()
            );
            for d in &resp.devices {
                println!(
                    "  - Device #{}: type={} conn={} bat={}% AT={} LB={} Haptics={}",
                    d.index,
                    d.device_type,
                    d.connection_type,
                    d.battery_level,
                    d.is_support_at,
                    d.is_support_lightbar,
                    d.is_support_haptics
                );
            }
        }
        Err(e) => println!("DSX.Mod.v1 status      : not connected ({e})"),
    }

    // 2. Native PipeWire / WASAPI 4-ch sink discovery & DSX audio loopback check
    let devs = platform_io::AudioEngine::enumerate_devices();
    let dsx_loopback = platform_io::AudioEngine::detect_dsx_audio_loopback();
    println!(
        "DSX audio loopback     : {}",
        if dsx_loopback {
            "ACTIVE (WARNING: DSX Audio-to-Haptics is mixing desktop audio into DualSense haptics)"
        } else {
            "inactive"
        }
    );
    println!("Audio output sinks     : {} found", devs.len());
    for d in &devs {
        if d.is_likely_dualsense || d.supports_4ch_48k {
            println!(
                "  - {} [node={}] (ch={}, 4ch48k={}, dualsense={})",
                d.display_name, d.name, d.max_channels, d.supports_4ch_48k, d.is_likely_dualsense
            );
        }
    }

    // 3. Wayland wlr-layer-shell check (Linux)
    #[cfg(target_os = "linux")]
    {
        match overlay_wayland::probe_overlay_diagnostics() {
            Some(diag) => {
                println!("Wayland layer-shell    : SUPPORTED (Layer::Overlay click-through ready)");
                println!("Wayland auto target    : {}", diag.active_target);
                println!(
                    "RBR game window        : {}",
                    if diag.rbr_window_present {
                        "detected"
                    } else {
                        "not detected"
                    }
                );
                for m in &diag.monitors {
                    println!("  - {}", m.label);
                }
            }
            None => {
                println!("Wayland layer-shell    : unavailable (will use viewport fallback)");
                println!(
                    "RBR game window        : {}",
                    if rbr_window::probe_now() {
                        "detected"
                    } else {
                        "not detected"
                    }
                );
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        println!(
            "HUD overlay backend    : {}",
            if cfg!(target_os = "windows") {
                "Windows Transparent Always-On-Top Viewport (WS_EX_TRANSPARENT)"
            } else {
                "eframe Secondary Viewport"
            }
        );
        println!(
            "RBR game window        : {}",
            if rbr_window::probe_now() {
                "detected"
            } else {
                "not detected"
            }
        );
    }
}

/// Headless Hardware-in-the-Loop replay benchmark: plays a `.simrec` slice through the live
/// 4-ch DualSense VCMs with Adaptive Triggers forced OFF and logs synced 1 kHz DualSense IMU
/// vibration data for objective before/after tuning on a stationary table-resting controller.
fn run_hil_replay(
    simrec_path: &str,
    start_s: f64,
    dur_s: f64,
    out_csv: &str,
    backend_override: Option<platform_io::BackendPreference>,
) {
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::sync::Arc;
    use std::time::Instant;

    let mut cfg = AppConfig::load();
    cfg.controller.triggers.enabled = false; // Zero trigger-motor pollution!
    if let Some(pref) = backend_override {
        cfg.controller.preference = pref;
    }

    let mut player = sim_telemetry::SimRecPlayer::default();
    player
        .apply_control(sim_telemetry::ReplayControl::Load(simrec_path.into()))
        .expect("load simrec");
    player
        .apply_control(sim_telemetry::ReplayControl::SetLoop(false))
        .expect("set loop");
    player
        .apply_control(sim_telemetry::ReplayControl::Seek(start_s))
        .expect("seek");

    let meters = Arc::new(platform_io::AudioMetersAtomic::default());
    let mut audio = platform_io::AudioEngine::new(Arc::clone(&meters));
    let (mut dsp_telem_tx, dsp_telem_rx) =
        triple_buffer::triple_buffer(&sim_telemetry::TelemetrySnapshot::default());
    let (mut dsp_cfg_tx, dsp_cfg_rx) = triple_buffer::triple_buffer(&cfg.haptics);
    let pref = if cfg.preferred_audio_device.is_empty() {
        None
    } else {
        Some(cfg.preferred_audio_device.as_str())
    };
    audio
        .start(pref, dsp_telem_rx, dsp_cfg_rx)
        .expect("start 4ch PipeWire haptic sink");

    let mut controller = platform_io::ControllerRuntime::default();
    // Connect controller & force triggers OFF before starting playback
    let idle = sim_telemetry::TelemetrySnapshot::default();
    for _ in 0..5 {
        controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
        std::thread::sleep(Duration::from_millis(50));
    }

    let f = File::create(out_csv).expect("create out csv");
    let mut bw = BufWriter::new(f);
    writeln!(
        bw,
        "sim_time_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,left_vcm,right_vcm,imp_fl,imp_fr,imp_rl,imp_rr"
    )
    .unwrap();

    println!(
        "HIL Replay: {} [{:.1}s..{:.1}s] -> {} (Triggers=OFF, backend={:?})",
        simrec_path,
        start_s,
        start_s + dur_s,
        out_csv,
        controller.status.backend
    );

    let mut imu_batch = Vec::with_capacity(32);
    // Drain stale HID queue
    controller.poll_imu_batch(&mut imu_batch);
    imu_batch.clear();

    let run_start = Instant::now();
    let mut last_step = Instant::now();
    let mut last_ctrl = Instant::now();
    let mut total_imu = 0usize;

    while run_start.elapsed().as_secs_f64() < dur_s {
        let now = Instant::now();
        let dt = (now - last_step).as_secs_f64().clamp(0.0005, 0.02);
        last_step = now;

        let telem = player.step(dt);
        meters.latch_impacts(telem.impact_intensity);
        meters.latch_chassis_crash(telem.chassis_crash);
        dsp_telem_tx.write(telem);
        dsp_cfg_tx.write(cfg.haptics);

        controller.pump_usb_audio_keepalive(true);
        if last_ctrl.elapsed() >= Duration::from_millis(100) {
            last_ctrl = now;
            controller.tick(&telem, &cfg.controller, &cfg.haptics, true, false);
        }

        imu_batch.clear();
        controller.poll_imu_batch(&mut imu_batch);
        if !imu_batch.is_empty() {
            let sim_ms = (player.state.position_s * 1000.0) as u64;
            let (lv, rv, _) = meters.load();
            for fb in &imu_batch {
                total_imu += 1;
                let _ = writeln!(
                    bw,
                    "{sim_ms},{},{},{},{},{},{},{:.2},{:.4},{:.4},{:.3},{:.3},{:.3},{:.3}",
                    fb.gyro[0],
                    fb.gyro[1],
                    fb.gyro[2],
                    fb.accel[0],
                    fb.accel[1],
                    fb.accel[2],
                    fb.accel_magnitude(),
                    lv,
                    rv,
                    telem.impact_intensity[0],
                    telem.impact_intensity[1],
                    telem.impact_intensity[2],
                    telem.impact_intensity[3],
                );
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    let _ = bw.flush();
    audio.stop();
    controller.disconnect_cleanly();
    println!("HIL Replay complete: logged {total_imu} IMU rows -> {out_csv}");
}

fn parse_cli_backend(args: &[String]) -> Option<platform_io::BackendPreference> {
    let pos = args.iter().position(|a| a == "--backend")?;
    let val = args.get(pos + 1)?.to_ascii_lowercase();
    match val.as_str() {
        "auto" => Some(platform_io::BackendPreference::Auto),
        "native" | "native-direct" => Some(platform_io::BackendPreference::NativeDirect),
        "dsx" | "dsx-v3" | "dsxv3" => Some(platform_io::BackendPreference::DsxV3),
        "udp" | "dsx-udp" | "legacy-udp" => Some(platform_io::BackendPreference::DsxLegacyUdp),
        other => panic!("Unknown --backend '{other}' (expected auto|native|dsx|udp)"),
    }
}

/// Used only when a HIL command omits its explicit output path.
fn default_recording_output(name: &str) -> String {
    match AppConfig::load().prepare_recordings_dir() {
        Ok(directory) => directory.join(name).to_string_lossy().into_owned(),
        Err(e) => {
            eprintln!("Cannot select HIL output directory: {e}");
            std::process::exit(1);
        }
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "warn,stagepulse=info,platform_io=info,dsx_bridge=info".into());

    #[cfg(target_os = "windows")]
    {
        use tracing_subscriber::fmt::writer::MakeWriterExt as _;

        let log_file = directories::ProjectDirs::from("io", "Detoii", "StagePulse").and_then(|d| {
            let dir = d.data_local_dir();
            std::fs::create_dir_all(dir).ok()?;
            let path = dir.join("stagepulse.log");
            let truncate = std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024);
            std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(!truncate)
                .truncate(truncate)
                .open(path)
                .ok()
                .map(std::sync::Mutex::new)
        });

        if let Some(file) = log_file {
            let prev_hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic_info| {
                tracing::error!("StagePulse panic: {panic_info}");
                prev_hook(panic_info);
            }));
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::io::stderr.and(file))
                .init();
            return;
        }
    }

    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    #[cfg(target_os = "windows")]
    win32_window::attach_parent_console_if_needed(&args);

    #[cfg(target_os = "linux")]
    if std::env::var_os("ZOOLANDER_WSI").is_some()
        && std::env::var_os("ZOOLANDER_WSI_DISABLE").is_none()
    {
        // StagePulse is a native Wayland SDR app; `libVkLayer_zoolander_wsi.so` (the X11 HDR
        // bypass layer) has an AB-BA lock-order inversion between `libvulkan`'s `loader_lock`
        // and its internal mutex when two threads invoke Vulkan instance/device vs swapchain
        // calls concurrently.
        // SAFETY: Executed at the very start of `main()` before any worker threads exist.
        unsafe {
            std::env::set_var("ZOOLANDER_WSI_DISABLE", "1");
        }
    }

    init_logging();

    let cli_backend = parse_cli_backend(&args);
    if args.iter().any(|a| a == "--self-check") {
        run_self_check();
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-dsx-verify") {
        let out_csv = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .cloned()
            .unwrap_or_else(|| default_recording_output("hil_dsx_verify.csv"));
        hil_lab::run_dsx_verification_suite(&out_csv);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-characterize") {
        let out_dir = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .cloned()
            .unwrap_or_else(|| default_recording_output("hil_lab"));
        hil_lab::run_characterization_suite(&out_dir, cli_backend);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-fifo-probe") {
        let opens: usize = args.get(pos + 1).and_then(|s| s.parse().ok()).unwrap_or(20);
        let out_csv = args
            .get(pos + 2)
            .cloned()
            .unwrap_or_else(|| default_recording_output("hil_fifo_reopen.csv"));
        hil_lab::run_fifo_reopen_probe(opens, &out_csv);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-fifo-stability") {
        let trials: usize = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);
        let sleep_ms: u64 = args
            .get(pos + 2)
            .filter(|a| !a.starts_with("--"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(platform_io::AudioEngine::DEFAULT_LOW_FIFO_BOUNCE_MS);
        let out_csv = args
            .get(pos + 3)
            .filter(|a| !a.starts_with("--"))
            .cloned()
            .unwrap_or_else(|| default_recording_output("hil_fifo_stability.csv"));
        hil_lab::run_fifo_bounce_stability_test(trials, sleep_ms, &out_csv, cli_backend);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-replay") {
        if pos + 4 < args.len() {
            let simrec = &args[pos + 1];
            let start_s: f64 = args[pos + 2].parse().expect("start_s");
            let dur_s: f64 = args[pos + 3].parse().expect("dur_s");
            let out_csv = &args[pos + 4];
            run_hil_replay(simrec, start_s, dur_s, out_csv, cli_backend);
            return Ok(());
        }
    }

    let single_instance = match single_instance::acquire_or_activate() {
        Ok(AcquireOutcome::Primary(guard)) => Some(guard),
        Ok(AcquireOutcome::ActivatedExisting) => {
            info!("StagePulse is already running; unhid and focused existing instance");
            return Ok(());
        }
        Err(e) => {
            warn!("Single-instance guard unavailable ({e}); continuing anyway");
            None
        }
    };

    let host = Rc::new(RefCell::new(HostState::new(single_instance)));
    let app_icon = std::sync::Arc::new(tray::window_icon_data());

    let mut run_result: eframe::Result<()> = Ok(());
    loop {
        let (is_wl, visible, quit) = {
            let h = host.borrow();
            (h.is_wayland_runtime, h.window_visible, h.quit_requested)
        };
        if quit {
            break;
        }
        if is_wl && !visible {
            if wait_while_hidden_wayland(&host) {
                break;
            }
            continue;
        }

        let viewport = egui::ViewportBuilder::default()
            .with_app_id("stagepulse")
            .with_title("StagePulse — DualSense Haptics & Grip HUD (Works with DSX)")
            .with_icon(std::sync::Arc::clone(&app_icon))
            .with_inner_size([1080.0, 740.0])
            .with_min_inner_size([880.0, 620.0])
            .with_max_inner_size([1360.0, 880.0])
            .with_maximize_button(false)
            .with_visible(visible);
        #[cfg(target_os = "windows")]
        let viewport = viewport
            .with_decorations(false)
            // Enables `support_transparent_backbuffer` in egui-wgpu so DX12 `DxgiFromVisual`
            // uses `PreMultiplied` alpha for the transparent deferred HUD viewport while the
            // root panels paint opaque backgrounds.
            .with_transparent(true);

        let mut wgpu_options = eframe::WgpuConfiguration::default();
        #[cfg(target_os = "windows")]
        configure_windows_wgpu(&mut wgpu_options);
        wgpu_options.on_surface_status = std::sync::Arc::new(|status| match status {
            eframe::wgpu::CurrentSurfaceTexture::Outdated => {
                tracing::debug!("Surface outdated; reconfiguring");
                eframe::egui_wgpu::SurfaceErrorAction::Reconfigure
            }
            eframe::wgpu::CurrentSurfaceTexture::Lost => {
                tracing::warn!("Surface lost; recreating swapchain");
                eframe::egui_wgpu::SurfaceErrorAction::RecreateSurface
            }
            eframe::wgpu::CurrentSurfaceTexture::Occluded => {
                eframe::egui_wgpu::SurfaceErrorAction::SkipFrame
            }
            other => {
                tracing::warn!("Dropped frame with surface status: {other:?}");
                eframe::egui_wgpu::SurfaceErrorAction::SkipFrame
            }
        });

        let options = eframe::NativeOptions {
            viewport,
            wgpu_options,
            ..Default::default()
        };

        #[cfg(target_os = "linux")]
        host.borrow().wl_overlay.begin_main_window_init();

        let host_clone = Rc::clone(&host);
        run_result = eframe::run_native(
            "StagePulse",
            options,
            Box::new(move |cc| Ok(Box::new(StagePulseApp::new(cc, host_clone)))),
        );

        #[cfg(target_os = "linux")]
        host.borrow().wl_overlay.end_main_window_init();

        let (quit_after, is_wl_after, visible_after) = {
            let h = host.borrow();
            (h.quit_requested, h.is_wayland_runtime, h.window_visible)
        };
        if run_result.is_err() || quit_after || !is_wl_after || visible_after {
            break;
        }
    }

    host.borrow_mut().shutdown();
    run_result
}

#[cfg(target_os = "windows")]
fn windows_adapter_rank(
    backend: eframe::wgpu::Backend,
    device_type: eframe::wgpu::DeviceType,
    power_preference: eframe::wgpu::PowerPreference,
) -> (u8, u8) {
    use eframe::wgpu::{Backend, DeviceType, PowerPreference};

    // Prefer DirectX 12 over Vulkan on Windows to avoid AMD Vulkan multi-swapchain
    // presentation timeouts (LiveKernelEvent 141 TDR) alongside fullscreen/borderless games.
    let backend_rank = match backend {
        Backend::Dx12 => 0,
        Backend::Vulkan => 1,
        Backend::Gl => 2,
        _ => 3,
    };
    let device_rank = match (power_preference, device_type) {
        (PowerPreference::LowPower, DeviceType::IntegratedGpu) => 0,
        (PowerPreference::LowPower, DeviceType::DiscreteGpu) => 1,
        (_, DeviceType::DiscreteGpu) => 0,
        (_, DeviceType::IntegratedGpu) => 1,
        (_, DeviceType::VirtualGpu) => 2,
        (_, DeviceType::Other) => 3,
        (_, DeviceType::Cpu) => 4,
    };
    (backend_rank, device_rank)
}

#[cfg(target_os = "windows")]
fn configure_windows_wgpu(wgpu_options: &mut eframe::egui_wgpu::WgpuConfiguration) {
    use eframe::wgpu::{Backends, Dx12SwapchainKind, PowerPreference};

    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut create_new) = wgpu_options.wgpu_setup {
        if std::env::var_os("WGPU_BACKEND").is_none() {
            create_new.instance_descriptor.backends =
                Backends::DX12 | Backends::VULKAN | Backends::GL;
            let power_pref = create_new.power_preference;
            create_new.native_adapter_selector =
                Some(std::sync::Arc::new(move |adapters, compatible_surface| {
                    let mut best: Option<((u8, u8), &eframe::wgpu::Adapter)> = None;
                    for adapter in adapters {
                        if let Some(surface) = compatible_surface
                            && !adapter.is_surface_supported(surface)
                        {
                            continue;
                        }
                        let info = adapter.get_info();
                        let rank = windows_adapter_rank(info.backend, info.device_type, power_pref);
                        if best.is_none_or(|(best_rank, _)| rank < best_rank) {
                            best = Some((rank, adapter));
                        }
                    }
                    best.map(|(_, adapter)| adapter.clone()).ok_or_else(|| {
                        let _ = PowerPreference::HighPerformance;
                        "No compatible Windows wgpu adapter found".to_owned()
                    })
                }));
        }
        create_new
            .instance_descriptor
            .backend_options
            .dx12
            .presentation_system =
            Dx12SwapchainKind::from_env().unwrap_or(Dx12SwapchainKind::DxgiFromVisual);
    }
}

fn is_wayland_env() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_SOCKET").is_some_and(|v| !v.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Blocks on the system tray channel while the main Wayland window is hidden, keeping
/// `StagePulseRuntime` and `WaylandLayerOverlay` active with zero UI CPU usage.
/// Returns `true` if the process should quit, `false` when the window should reopen.
fn wait_while_hidden_wayland(host: &Rc<RefCell<HostState>>) -> bool {
    let tray_rx = host.borrow().tray.receiver().clone();
    let mut act_rx = host.borrow().activation_rx.clone();
    loop {
        let cmd = if let Some(rx) = &act_rx {
            crossbeam_channel::select! {
                recv(tray_rx) -> msg => msg.ok(),
                recv(rx) -> msg => match msg {
                    Ok(()) => {
                        let mut h = host.borrow_mut();
                        h.window_visible = true;
                        let tray_enabled = h.cfg.tray.enabled;
                        let hud_enabled = h.cfg.hud.enabled;
                        h.tray.sync(tray_enabled, true, hud_enabled);
                        return false;
                    }
                    Err(_) => {
                        act_rx = None;
                        continue;
                    }
                }
            }
        } else {
            tray_rx.recv().ok()
        };

        match cmd {
            Some(TrayCommand::ToggleWindow) => {
                let mut h = host.borrow_mut();
                h.window_visible = true;
                let tray_enabled = h.cfg.tray.enabled;
                let hud_enabled = h.cfg.hud.enabled;
                h.tray.sync(tray_enabled, true, hud_enabled);
                return false;
            }
            Some(TrayCommand::ToggleHud) => {
                let mut h = host.borrow_mut();
                h.cfg.hud.enabled = !h.cfg.hud.enabled;
                #[cfg(target_os = "linux")]
                if h.wl_overlay.available {
                    let hud_cfg = h.cfg.hud.clone();
                    h.wl_overlay.update_config(hud_cfg);
                }
                let tray_enabled = h.cfg.tray.enabled;
                let hud_enabled = h.cfg.hud.enabled;
                h.tray.sync(tray_enabled, false, hud_enabled);
            }
            Some(TrayCommand::Quit) | None => {
                host.borrow_mut().quit_requested = true;
                return true;
            }
        }
    }
}
