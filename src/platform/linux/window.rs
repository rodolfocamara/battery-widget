//! The widget's window on Wayland, through `zwlr_layer_shell_v1`.
//!
//! The Linux equivalent of everything `platform/windows/window.rs` does with
//! `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE` and a periodic
//! `SetWindowPos` to stay above the taskbar. The underlying difference is that
//! on Wayland an application **cannot** position its own window — hence
//! layer-shell, the extension designed for bars and widgets: instead of
//! computing coordinates, you declare an anchor and the compositor places it.
//!
//! What that replaces, item by item:
//!
//! | Windows                                   | Here                              |
//! |-------------------------------------------|-----------------------------------|
//! | `SetWindowPos(HWND_TOPMOST)` in a loop     | `Layer::Top` (the compositor keeps it)|
//! | `position_near_taskbar` + `FindWindow`     | anchor + `exclusive_zone(0)`      |
//! | `WS_EX_NOACTIVATE` / `WM_MOUSEACTIVATE`    | `KeyboardInteractivity::None`     |
//! | `UpdateLayeredWindow` (per-pixel alpha)    | `wl_shm` `Argb8888` buffer        |
//!
//! `exclusive_zone(0)` is the detail that parks the widget beside the Plasma
//! panel without overlapping it: it means "respect other people's exclusive
//! zones".

use smithay_client_toolkit::reexports::calloop::{
    timer::{TimeoutAction, Timer},
    LoopHandle,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    Connection, QueueHandle,
};

use crate::config::{Config, WidgetCorner};
use crate::render::{layout, Renderer, FLASH_INTERVAL};

/// Left button in the Linux input protocol (`linux/input-event-codes.h`).
const BTN_LEFT: u32 = 0x110;
/// Middle button — fires the audible alert, like `WM_MBUTTONUP` on Windows.
const BTN_MIDDLE: u32 = 0x112;

/// Events coming from the background threads. The battery poll and the BLE
/// watcher run off the UI thread because both block for seconds (HID++
/// timeouts, D-Bus calls) — on Windows that happens on the message pump
/// itself, which is tolerable there and would freeze the widget here.
pub enum AppEvent {
    /// Periodic poll: per-slot results from the system and from HID++.
    Battery {
        polls: Vec<crate::platform::SlotPoll>,
        hidpp: Vec<Option<(i8, bool)>>,
    },
    /// Fast Pair advertisement carrying the earbuds' battery.
    Ble(crate::battery::BatterySnapshot),
    /// The current audio output changed.
    Audio(crate::audio::AudioOutputKind),
}

pub struct Widget {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    compositor: CompositorState,
    layer_shell: LayerShell,
    layer: Option<LayerSurface>,
    pointer: Option<wl_pointer::WlPointer>,

    /// Fator de escala inteiro do output atual (HiDPI).
    scale: i32,
    /// Current logical size of the surface (physical pixels / scale).
    logical_width: i32,
    logical_height: i32,
    configured: bool,
    /// Size requested and not yet confirmed by a `configure`.
    pending_size: Option<(i32, i32)>,
    /// Needed to schedule the flash decay at click time.
    loop_handle: Option<LoopHandle<'static, Self>>,

    pub renderer: Renderer,
    pub config: Config,
    pub led_auto_off_day: Option<u32>,
}

impl Widget {
    pub fn new(
        conn: &Connection,
        config: Config,
    ) -> Result<(Self, wayland_client::EventQueue<Self>), String> {
        let (globals, mut event_queue) =
            registry_queue_init(conn).map_err(|e| format!("registry: {e}"))?;
        let qh = event_queue.handle();

        let compositor =
            CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
        let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| {
            format!("zwlr_layer_shell_v1 unavailable ({e}) — the compositor must support layer-shell")
        })?;
        let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;

        let mut renderer = Renderer::new();
        renderer.set_slots(&config.devices);

        let width = layout::width();
        let height = layout::height(0);
        let pool = SlotPool::new((width * height * 4).max(4096) as usize, &shm)
            .map_err(|e| format!("SlotPool: {e}"))?;

        let mut widget = Self {
            registry_state: RegistryState::new(&globals),
            seat_state: SeatState::new(&globals, &qh),
            output_state: OutputState::new(&globals, &qh),
            shm,
            pool,
            compositor,
            layer_shell,
            layer: None,
            pointer: None,
            scale: 1,
            logical_width: width,
            logical_height: height,
            configured: false,
            pending_size: None,
            loop_handle: None,
            renderer,
            config,
            led_auto_off_day: None,
        };

        // Monitor names only arrive by event, and the surface has to be born
        // already bound to the right monitor — hence the roundtrip before
        // creating it.
        event_queue
            .roundtrip(&mut widget)
            .map_err(|e| format!("roundtrip inicial: {e}"))?;
        widget.attach_layer(&qh);

        Ok((widget, event_queue))
    }

    /// Creates the layer-shell surface, bound to the config's monitor when it
    /// existe.
    fn attach_layer(&mut self, qh: &QueueHandle<Self>) {
        let wanted = self.config.widget.output.as_deref();
        let target = wanted.and_then(|name| self.output_named(name));
        match (wanted, &target) {
            (Some(name), None) => crate::log::write(&format!(
                "wayland: monitor '{name}' not found ({}); letting the compositor choose",
                self.output_names().join(", ")
            )),
            (Some(name), Some(_)) => crate::log::write(&format!("wayland: anchoring on {name}")),
            (None, _) => {}
        }

        let surface = self.compositor.create_surface(qh);
        // The Plasma panel is drawn above the `Top` layer, so staying
        // *sobre* ele exige `Overlay` — em `Top` o widget existe mas fica
        // hidden behind the bar. The cost of `Overlay` is also appearing over
        // fullscreen windows; anyone who does not want that uses
        // `overlap_panel = false` and gets the position beside the bar instead.
        let layer_kind =
            if self.config.widget.overlap_panel { Layer::Overlay } else { Layer::Top };
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            layer_kind,
            Some("battery-widget"),
            target.as_ref(),
        );

        layer.set_anchor(anchor_for(self.config.widget.corner));
        let (top, right, bottom, left) = self.config.widget.margins();
        layer.set_margin(top, right, bottom, left);
        layer.set_size(self.logical_width as u32, self.logical_height as u32);
        // Never take keyboard focus: the widget is an indicator, not a
        // janela. Equivale ao WS_EX_NOACTIVATE do Windows.
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // -1: the compositor does not push the widget away from other exclusive
        // zones, so it can sit on top of the panel — as on Windows, where it
        // lives inside the taskbar rectangle. With 0, it would park beside it.
        layer.set_exclusive_zone(if self.config.widget.overlap_panel { -1 } else { 0 });
        layer.commit();
        self.layer = Some(layer);
    }

    fn output_named(&self, name: &str) -> Option<wl_output::WlOutput> {
        self.output_state
            .outputs()
            .find(|o| self.output_state.info(o).and_then(|i| i.name).as_deref() == Some(name))
    }

    fn output_names(&self) -> Vec<String> {
        self.output_state
            .outputs()
            .filter_map(|o| self.output_state.info(&o).and_then(|i| i.name))
            .collect()
    }

    pub fn set_loop_handle(&mut self, handle: LoopHandle<'static, Self>) {
        self.loop_handle = Some(handle);
    }

    /// Dispara o flash de clique e agenda seu decaimento.
    ///
    /// The periodic animation timer sleeps at a 1 s cadence when nothing is
    /// animating; waiting for it left the control lit for up to a second,
    /// instead of the brief highlight the design asks for. The flash is an
    /// event, so it gets its own timer, created on the spot and dropped at the
    /// end.
    fn start_flash(&mut self, control: usize) {
        self.renderer.start_flash(control);
        let Some(handle) = self.loop_handle.clone() else { return };
        let _ = handle.insert_source(Timer::from_duration(FLASH_INTERVAL), |_, _, widget: &mut Self| {
            let alive = widget.renderer.tick_flash();
            widget.draw();
            if alive {
                TimeoutAction::ToDuration(FLASH_INTERVAL)
            } else {
                TimeoutAction::Drop
            }
        });
    }

    /// Aplica um evento de fundo ao estado do renderer.
    pub fn apply(&mut self, event: AppEvent) {
        match event {
            AppEvent::Ble(snapshot) => self.renderer.update_snapshot(snapshot),
            AppEvent::Audio(kind) => self.renderer.update_output(kind),
            AppEvent::Battery { polls, hidpp } => {
                self.renderer.apply_battery_polls(&polls, &hidpp)
            }
        }
    }

    /// Recreates the surface if it was closed and the configured monitor came
    /// back. Called by the maintenance tick; while the monitor stays away, each
    /// attempt is cheap (one query of the output list).
    pub fn reattach_if_needed(&mut self, qh: &QueueHandle<Self>) {
        if self.layer.is_some() {
            return;
        }
        if let Some(name) = self.config.widget.output.as_deref() {
            if self.output_named(name).is_none() {
                return;
            }
        }
        crate::log::write("wayland: recreating the surface");
        self.attach_layer(qh);
    }

    /// Redraws if the visible state changed. Returns true if it painted.
    pub fn redraw_if_needed(&mut self) -> bool {
        if !self.configured || !self.renderer.tick_status() {
            return false;
        }
        self.draw();
        true
    }

    pub fn draw(&mut self) {
        let Some(layer) = self.layer.clone() else { return };
        if !self.configured {
            return;
        }

        // The surface size is negotiated, not imposed: attaching a buffer whose
        // height differs from the last configuration is a protocol error in
        // layer-shell. When the number of cells changes, the way through is to
        // request the new size, commit without a buffer, and draw when the
        // configure
        // correspondente chegar.
        let desired = (layout::width(), self.renderer.desired_height());
        let (logical_w, logical_h) = (desired.0 / self.scale, desired.1 / self.scale);
        if logical_w != self.logical_width || logical_h != self.logical_height {
            if self.pending_size == Some((logical_w, logical_h)) {
                // We already asked for exactly this size and the compositor
                // answered with another. Asking again would loop forever without
                // anexar buffer; renderiza no tamanho concedido.
                self.renderer.clamp_height(self.logical_height * self.scale);
            } else {
                crate::log::write(&format!(
                    "wayland: renegotiating {}x{} -> {logical_w}x{logical_h}",
                    self.logical_width, self.logical_height
                ));
                self.pending_size = Some((logical_w, logical_h));
                layer.set_size(logical_w as u32, logical_h as u32);
                layer.commit();
                return;
            }
        }

        let canvas_ref = self.renderer.compose_frame();
        let (w, h) = (canvas_ref.width(), canvas_ref.height());
        let frame: &[u8] = canvas_ref.bytes();

        let stride = w * 4;
        let (buffer, canvas) = match self.pool.create_buffer(w, h, stride, wl_shm::Format::Argb8888)
        {
            Ok(pair) => pair,
            Err(e) => {
                crate::log::write(&format!("wayland: falha ao criar buffer: {e}"));
                return;
            }
        };
        // Argb8888 on little-endian is exactly the BGRA order the renderer
        // already produces, premultiplied — a direct copy, no conversion.
        canvas[..frame.len()].copy_from_slice(frame);

        let surface = layer.wl_surface();
        surface.set_buffer_scale(self.scale);
        surface.damage_buffer(0, 0, w, h);
        if let Err(e) = buffer.attach_to(surface) {
            crate::log::write(&format!("wayland: attach falhou: {e}"));
            return;
        }
        layer.commit();
    }

    /// Handles a click on the controls. Coordinates in logical pixels.
    fn on_click(&mut self, button: u32, x: f64, y: f64) {
        if button == BTN_MIDDLE {
            crate::log::write("clique do meio -> alerta sonoro");
            crate::alert::play_low_battery();
            return;
        }
        if button != BTN_LEFT {
            return;
        }
        // The layout hit-test works in physical pixels.
        let px = (x * self.scale as f64).round() as i32;
        let py = (y * self.scale as f64).round() as i32;
        match layout::hit_control(px, py) {
            Some(0) => {
                self.start_flash(0);
                let next = !self.renderer.led_on();
                if crate::quicklight::apply(
                    &self.config.quicklight.interpreter,
                    &self.config.quicklight.script,
                    !next,
                ) {
                    self.renderer.set_led(next);
                    crate::log::write(&format!(
                        "LED alternado -> {}",
                        if next { "on" } else { "off" }
                    ));
                }
                self.draw();
            }
            Some(_) => {
                crate::log::write("click on the audio control -> toggle_output");
                self.start_flash(1);
                if crate::platform::audio::toggle_output(&self.config) {
                    let k = crate::platform::audio::get_current_output(&self.config);
                    self.renderer.update_output(k);
                }
                self.draw();
            }
            None => {}
        }
    }

    /// Time-of-day LED auto-off rule (identical to the Windows one).
    pub fn run_led_auto_off(&mut self) {
        let Some(limit) = self.config.led.auto_off_after_minutes else { return };
        let now = crate::platform::time::local_time();
        let today = now.day_key();
        if self.led_auto_off_day == Some(today) {
            return;
        }
        if now.minutes_of_day() < limit {
            return;
        }
        // Mark the day only after applying: marking first let a quicklight
        // failure cancel the whole day's auto-off. Windows already did
        // nesta ordem.
        if !self.renderer.led_on() {
            self.led_auto_off_day = Some(today);
            return;
        }
        if crate::quicklight::apply(
            &self.config.quicklight.interpreter,
            &self.config.quicklight.script,
            true,
        ) {
            self.led_auto_off_day = Some(today);
            self.renderer.set_led(false);
            crate::log::write("LED switched off by auto_off_after");
            self.draw();
        }
    }
}

/// Two adjacent anchors pin the widget to a corner; a single anchor would
/// centralizaria na borda.
fn anchor_for(corner: WidgetCorner) -> Anchor {
    match corner {
        WidgetCorner::TopLeft => Anchor::TOP | Anchor::LEFT,
        WidgetCorner::TopRight => Anchor::TOP | Anchor::RIGHT,
        WidgetCorner::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
        WidgetCorner::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
    }
}

impl CompositorHandler for Widget {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let new_factor = new_factor.max(1);
        if new_factor == self.scale {
            return;
        }
        crate::log::write(&format!("wayland: escala {} -> {new_factor}", self.scale));
        self.scale = new_factor;
        // The entire layout (measurements and fonts) derives from the scale.
        layout::set_scale(new_factor as f32);
        self.renderer.rescale();
        self.draw();
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wayland_client::protocol::wl_output::Transform,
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
        output: &wl_output::WlOutput,
    ) {
        let name = self
            .output_state
            .info(output)
            .and_then(|i| i.name)
            .unwrap_or_else(|| "?".into());
        crate::log::write(&format!("wayland: surface entered output {name}"));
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

impl LayerShellHandler for Widget {
    /// The compositor closes the surface when the output it is bound to goes
    /// away — a monitor that sleeps, changes mode or is re-enumerated is
    /// enough. Exiting the process here would lose the widget until the next
    /// login; ignoring it would leave a live process with no window at all. The
    /// right answer is to recreate it when the monitor returns.
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        crate::log::write("wayland: surface closed by the compositor — will recreate");
        self.layer = None;
        self.configured = false;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _qh: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        // Zero in a dimension means "you choose" in the protocol. In that case
        // what we just asked for stands — keeping the old value would make
        // `draw` renegotiate forever, never attaching a buffer.
        let (w, h) = configure.new_size;
        let pending = self.pending_size.take();
        self.logical_width = match (w, pending) {
            (w, _) if w > 0 => w as i32,
            (_, Some((pw, _))) => pw,
            _ => self.logical_width,
        };
        self.logical_height = match (h, pending) {
            (h, _) if h > 0 => h as i32,
            (_, Some((_, ph))) => ph,
            _ => self.logical_height,
        };
        self.configured = true;
        crate::log::write(&format!(
            "wayland: configure {}x{}", self.logical_width, self.logical_height
        ));
        self.draw();
    }
}

impl SeatHandler for Widget {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        // Only the pointer matters: the widget never reads the keyboard.
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(e) => crate::log::write(&format!("wayland: sem ponteiro ({e})")),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            if let Some(pointer) = self.pointer.take() {
                pointer.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for Widget {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if self.layer.as_ref().map(|l| l.wl_surface()) != Some(&event.surface) {
                continue;
            }
            // We react on release, like Windows' WM_LBUTTONUP: it lets you
            // cancel the click by dragging off the control.
            if let PointerEventKind::Release { button, .. } = event.kind {
                let (x, y) = event.position;
                self.on_click(button, x, y);
            }
        }
    }
}

impl OutputHandler for Widget {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for Widget {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Widget {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// From SCTK 0.21 on, the per-protocol delegates were replaced by a single
// blanket impl — this pair covers compositor, shm, seat, pointer and
// layer-shell in one go.
delegate_registry!(Widget);
smithay_client_toolkit::delegate_dispatch2!(Widget);
