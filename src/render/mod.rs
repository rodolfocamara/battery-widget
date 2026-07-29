//! Widget drawing — single-source code for Windows and Linux.
//!
//! The renderer produces a frame in a premultiplied BGRA buffer
//! ([`canvas::Canvas`]) and does not know how it reaches the screen. Each
//! platform presents that same buffer its own way: `UpdateLayeredWindow` over
//! a DIB section on Windows, `wl_shm` on a layer-shell surface on Linux.
//!
//! That split is what keeps the look identical on both systems. The previous
//! version drew with GDI, and the two remaining Windows dependencies were text
//! (`DrawTextW`) and icons (Segoe Fluent Icons glyphs) — now handled by
//! [`text`] (fontdue) and [`icons`] (tiny-skia paths).

pub mod canvas;
pub mod icons;
pub mod text;

use std::time::SystemTime;

use crate::audio::AudioOutputKind;
use crate::battery::{BatteryPart, BatterySnapshot};
use crate::config::DeviceKind;
use crate::platform::SlotPoll;
use canvas::Canvas;
use icons::{Icon, IconCache};
use text::TextRenderer;

/// Every measurement of the widget in one place — 1:1 with the approved
/// mockup (docs/specs/multi-device.md). Positions accumulate; none are magic.
pub mod layout {
    use std::sync::atomic::{AtomicU32, Ordering};

    // Base measurements (scale 1.0 = 96 dpi). On scaled monitors everything is
    // multiplied by the DPI factor — without that the widget comes out 20%
    // smaller than the design and the small text loses its sharpness.
    pub const BASE_WIDTH: i32 = 48;
    pub const RADIUS: i32 = 10;
    pub const PAD_TOP: i32 = 8;
    pub const PAD_BOTTOM: i32 = 8;
    pub const CONTROL_SIZE: i32 = 28;
    pub const CONTROL_GAP: i32 = 6;
    pub const CONTROL_RADIUS: f32 = 8.0;
    pub const DIVIDER_GAP: i32 = 5;
    pub const CELL_H: i32 = 44;
    pub const BAR_W: i32 = 30;
    pub const BAR_H: i32 = 3;

    static SCALE_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f32

    /// Define o fator de escala (dpi/96.0). Chamar no boot, antes do
    /// primeiro paint.
    pub fn set_scale(factor: f32) {
        let f = factor.clamp(1.0, 3.0);
        SCALE_BITS.store(f.to_bits(), Ordering::Relaxed);
    }

    pub fn scale() -> f32 {
        f32::from_bits(SCALE_BITS.load(Ordering::Relaxed))
    }

    /// Scales a base measurement to physical pixels.
    pub fn s(v: i32) -> i32 {
        (v as f32 * scale()).round() as i32
    }

    pub fn width() -> i32 {
        s(BASE_WIDTH)
    }

    /// Rectangle (x, y, w, h) of control `n` (0 = LED, 1 = audio output).
    pub fn control_rect(n: i32) -> (i32, i32, i32, i32) {
        let size = s(CONTROL_SIZE);
        let x = (width() - size) / 2;
        let y = s(PAD_TOP) + n * (size + s(CONTROL_GAP));
        (x, y, size, size)
    }

    /// Hit-test for the controls. A 3 px margin so it is not a pixel hunt.
    pub fn hit_control(x: i32, y: i32) -> Option<usize> {
        for n in 0..2 {
            let (cx, cy, cw, ch) = control_rect(n);
            if x >= cx - 3 && x < cx + cw + 3 && y >= cy - 3 && y < cy + ch + 3 {
                return Some(n as usize);
            }
        }
        None
    }

    pub fn divider_y() -> i32 {
        s(PAD_TOP) + 2 * s(CONTROL_SIZE) + s(CONTROL_GAP) + s(DIVIDER_GAP)
    }

    fn cells_top() -> i32 {
        divider_y() + 1 + s(DIVIDER_GAP)
    }

    /// Top y of the visible cell at index `i` (0-based, online cells only).
    pub fn cell_y(i: usize) -> i32 {
        cells_top() + (i as i32) * s(CELL_H)
    }

    /// Total widget height for `n` online cells. With no cells the divider
    /// goes too — only the pair of controls remains.
    pub fn height(n_cells: usize) -> i32 {
        if n_cells == 0 {
            s(PAD_TOP) + 2 * s(CONTROL_SIZE) + s(CONTROL_GAP) + s(PAD_BOTTOM)
        } else {
            cells_top() + (n_cells as i32) * s(CELL_H) + s(PAD_BOTTOM)
        }
    }
}

const PANEL_BGR: [u8; 3] = [0x1C, 0x18, 0x17];
const PANEL_ALPHA: u8 = 242;

const LED_ON_COLOR: [u8; 3] = [0xE8, 0x8B, 0x05]; // igual ao COLOR do quicklight
const LED_OFF_COLOR: [u8; 3] = [0x55, 0x55, 0x5A];
const ICON_COLOR: [u8; 3] = [0xB9, 0xBB, 0xC2];
const HAIRLINE_ALPHA: u8 = 40;

// Text and icon sizes, in base units (scaled by DPI at use time).
const SIZE_VALUE: i32 = 15;
/// Size of the two numbers when the cell shows L and R side by side. Each
/// lives in half of `BAR_W` (14 px base), and 15 px would not fit.
const SIZE_VALUE_SPLIT: i32 = 11;
const SIZE_ICON_CELL: i32 = 13;
const SIZE_ICON_CTRL: i32 = 16;
const SIZE_ICON_CTRL_BIG: i32 = 19;
const SIZE_BOLT: i32 = 9;

/// Cadence of the charging animation (~15 fps) and of the click flash.
/// They live here, not in the window layer, because they describe the cycle of
/// `tick_anim`/`tick_flash` and `breathe()` — Linux used to import them from
/// `platform::window` and Windows repeated the literals in three places.
pub const ANIM_INTERVAL: std::time::Duration = std::time::Duration::from_millis(66);
pub const FLASH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(30);

/// Where a cell's current reading came from — an "offline" from one source
/// only removes the cell if that source fed the reading (the BT offline of a
/// spare keyboard must not erase the keyboard read through the receiver).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellSource {
    Ble,
    /// System battery poll (SetupDi on Windows, BlueZ/sysfs on Linux).
    SystemBatt,
    Hidpp,
}

/// A live reading for a slot; `None` in the Renderer = no cell (offline).
#[derive(Clone, Copy, Debug)]
struct CellData {
    left: BatteryPart,
    right: BatteryPart,
    seen_at: SystemTime,
    source: CellSource,
}

impl CellData {
    /// The worse side with data — it drives the number, the colour and the
    /// alert.
    fn worst(&self) -> BatteryPart {
        match (self.left.percent >= 0, self.right.percent >= 0) {
            (true, true) => {
                if self.left.percent <= self.right.percent {
                    self.left
                } else {
                    self.right
                }
            }
            (true, false) => self.left,
            (false, true) => self.right,
            (false, false) => BatteryPart::EMPTY,
        }
    }

    fn split(&self) -> bool {
        self.left.percent >= 0 && self.right.percent >= 0
    }
}

struct SlotState {
    kind: DeviceKind,
    threshold: i8,
    stale_after: std::time::Duration,
    expire_after: Option<std::time::Duration>,
    data: Option<CellData>,
}

pub struct Renderer {
    canvas: Canvas,
    panel_layer: Vec<u8>,
    text: Option<TextRenderer>,
    /// Smaller atlas, only for the headset cell with both sides visible.
    text_split: Option<TextRenderer>,
    icons: IconCache,
    width: i32,
    height: i32,
    /// Click flash: (control index, intensity 0..=100).
    flash: Option<(usize, u8)>,
    /// Phase of the charging animation (advances ~15x/s while charging).
    anim_phase: u8,
    slots: Vec<SlotState>,
    headset_slot: Option<usize>,
    snapshot: BatterySnapshot,
    output_kind: AudioOutputKind,
    led_on: bool,
    /// Ceiling imposed by the compositor when it refuses the requested height.
    /// Without it, insisting on the natural height would loop renegotiating.
    max_height: Option<i32>,
    last_drawn: Option<u64>,
}

impl Renderer {
    pub fn new() -> Self {
        let width = layout::width();
        let height = layout::height(0);
        Self {
            canvas: Canvas::new(width, height),
            panel_layer: build_panel_layer(width, height),
            text: TextRenderer::load(layout::s(SIZE_VALUE) as f32),
            text_split: TextRenderer::load(layout::s(SIZE_VALUE_SPLIT) as f32),
            icons: IconCache::default(),
            width,
            height,
            flash: None,
            anim_phase: 0,
            slots: Vec::new(),
            headset_slot: None,
            snapshot: BatterySnapshot::EMPTY,
            output_kind: AudioOutputKind::Unknown,
            led_on: true,
            max_height: None,
            last_drawn: None,
        }
    }

    /// Sets the slots up (1:1 with `config.devices`). Call once at startup.
    pub fn set_slots(&mut self, devices: &[crate::config::DeviceSlot]) {
        self.slots = devices
            .iter()
            .map(|d| SlotState {
                kind: d.kind,
                threshold: d.alert_below,
                stale_after: std::time::Duration::from_secs(d.stale_after_secs),
                expire_after: d.expire_after_secs.map(std::time::Duration::from_secs),
                data: None,
            })
            .collect();
        self.headset_slot = devices.iter().position(|d| d.kind == DeviceKind::Headset);
        self.last_drawn = None;
    }

    /// Headset snapshot (BLE Fast Pair, or the system poll as a fallback).
    /// Keeps merging the partial per-earbud readings of the BLE stream.
    pub fn update_snapshot(&mut self, s: BatterySnapshot) {
        let merged = if s.aggregate || self.snapshot.aggregate {
            s
        } else {
            BatterySnapshot {
                left: if s.left.percent >= 0 { s.left } else { self.snapshot.left },
                right: if s.right.percent >= 0 { s.right } else { self.snapshot.right },
                seen_at: s.seen_at,
                aggregate: false,
            }
        };
        self.snapshot = merged;
        let Some(hs) = self.headset_slot else { return };
        if merged.has_data() {
            let data = CellData {
                left: merged.left,
                right: merged.right,
                seen_at: merged.seen_at,
                source: if merged.aggregate { CellSource::SystemBatt } else { CellSource::Ble },
            };
            let worst = data.worst();
            // Charging does not alert — and rearms, so it sounds again if it
            // comes back
            // a descarregar ainda na zona baixa.
            let effective = if worst.charging { -1 } else { worst.percent };
            crate::alert::maybe_alert(hs, effective, self.slots[hs].threshold);
            self.slots[hs].data = Some(data);
        }
        self.last_drawn = None;
    }

    /// The system poll confirmed the headset is paired but disconnected: the
    /// cell goes away and the alert rearms. Returns true if the visible state
    /// changed.
    pub fn mark_headset_offline(&mut self) -> bool {
        self.snapshot = BatterySnapshot::EMPTY;
        let Some(hs) = self.headset_slot else { return false };
        crate::alert::reset(hs);
        if self.slots[hs].data.is_none() {
            return false;
        }
        self.slots[hs].data = None;
        self.last_drawn = None;
        true
    }

    /// Poll result for a peripheral slot, with the sources kept apart.
    /// Priority: HID++ (it carries charging) > system poll. `bt_offline` (a
    /// paired but disconnected BT device) only removes the cell if the current
    /// reading came from the system poll — a device asleep on the receiver
    /// (HID++ silent) or a powered-off spare BT keyboard do NOT take the cell
    /// down; it ages and expires through the slot's timeout.
    pub fn update_peripheral(
        &mut self,
        slot: usize,
        hidpp: Option<(i8, bool)>,
        sysbatt: Option<(i8, bool)>,
        bt_offline: bool,
    ) {
        if Some(slot) == self.headset_slot || slot >= self.slots.len() {
            return;
        }
        let reading = hidpp
            .map(|(p, c)| (p, c, CellSource::Hidpp))
            .or(sysbatt.map(|(p, c)| (p, c, CellSource::SystemBatt)));
        match reading {
            Some((p, charging, source)) => {
                let effective = if charging { -1 } else { p };
                crate::alert::maybe_alert(slot, effective, self.slots[slot].threshold);
                self.slots[slot].data = Some(CellData {
                    left: BatteryPart { percent: p, charging },
                    right: BatteryPart::EMPTY,
                    seen_at: SystemTime::now(),
                    source,
                });
                self.last_drawn = None;
            }
            None if bt_offline
                && self.slots[slot]
                    .data
                    .map(|d| d.source == CellSource::SystemBatt)
                    .unwrap_or(false) =>
            {
                crate::alert::reset(slot);
                if self.slots[slot].data.take().is_some() {
                    self.last_drawn = None;
                }
            }
            None => {}
        }
    }

    /// Applies one full system poll cycle to the cells.
    ///
    /// This was duplicated across both platforms and had already diverged (one
    /// indexed `hidpp[slot]` directly, the other used `get`). It is domain
    /// logic — reading the battery belongs to the platform, deciding what to do
    /// with the reading belongs to the widget — so it lives here and the tests
    /// exercise it.
    pub fn apply_battery_polls(&mut self, polls: &[SlotPoll], hidpp: &[Option<(i8, bool)>]) {
        for (slot, poll) in polls.iter().enumerate() {
            if slot >= self.slots.len() {
                break;
            }
            if Some(slot) == self.headset_slot {
                // A recent BLE reading is per earbud; the system poll only knows
                // the aggregate and must not overwrite it.
                if self.has_fresh_ble() {
                    continue;
                }
                if let Some(p) = poll.percent {
                    self.update_snapshot(BatterySnapshot {
                        left: BatteryPart { percent: p, charging: poll.charging },
                        right: BatteryPart::EMPTY,
                        seen_at: SystemTime::now(),
                        aggregate: true,
                    });
                } else if poll.offline && self.mark_headset_offline() {
                    crate::log::write("devbatt: headset offline -> cell removed");
                }
            } else {
                self.update_peripheral(
                    slot,
                    hidpp.get(slot).copied().flatten(),
                    poll.percent.map(|p| (p, poll.charging)),
                    poll.offline,
                );
            }
        }
    }

    /// Removes cells whose reading passed the slot's expire_after. Returns
    /// true se algo mudou (precisa sync de tamanho + repaint).
    pub fn purge_expired(&mut self) -> bool {
        let mut changed = false;
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(expire) = slot.expire_after else { continue };
            let expired = slot.data.map(|d| age_of(d.seen_at) > expire).unwrap_or(false);
            if expired {
                slot.data = None;
                crate::alert::reset(i);
                changed = true;
            }
        }
        if changed {
            self.last_drawn = None;
        }
        changed
    }

    pub fn led_on(&self) -> bool {
        self.led_on
    }

    pub fn set_led(&mut self, on: bool) {
        if self.led_on != on {
            self.led_on = on;
            self.last_drawn = None;
        }
    }

    pub fn update_output(&mut self, k: AudioOutputKind) {
        if self.output_kind != k {
            self.output_kind = k;
            self.last_drawn = None;
        }
    }

    /// The current reading came from BLE (not the aggregate) and is recent
    /// enough that the system poll must not overwrite it.
    pub fn has_fresh_ble(&self) -> bool {
        if self.snapshot.aggregate || !self.snapshot.has_data() {
            return false;
        }
        age_of(self.snapshot.seen_at) < std::time::Duration::from_secs(20)
    }

    /// The height the window should have for the current state, respecting a
    /// ceiling imposed by the platform. The floor is the height with no cells:
    /// below that not even the pair of controls fits.
    pub fn desired_height(&self) -> i32 {
        let natural = layout::height(self.visible_cells().len());
        match self.max_height {
            Some(max) => natural.min(max.max(layout::height(0))),
            None => natural,
        }
    }

    /// Caps the height at what the platform granted. Cells that do not fit stop
    /// being drawn — degrading beats drawing nothing.
    pub fn clamp_height(&mut self, max: i32) {
        if self.max_height != Some(max) {
            crate::log::write(&format!("render: height capped at {max}px by the platform"));
            self.max_height = Some(max);
            self.last_drawn = None;
        }
    }

    /// Online cells in config slot order (with staleness computed from each
    /// slot's own timeout).
    fn visible_cells(&self) -> Vec<(DeviceKind, i8, CellData, bool)> {
        self.slots
            .iter()
            .filter_map(|s| {
                s.data.map(|d| (s.kind, s.threshold, d, age_of(d.seen_at) > s.stale_after))
            })
            .collect()
    }

    /// Signature of the visible state — if it changes, a repaint is needed.
    fn signature(&self) -> u64 {
        let mut h: u64 = 1469598103934665603; // FNV-1a
        let mut mix = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(1099511628211);
        };
        mix(self.led_on as u64);
        mix(self.output_kind as u64);
        mix(match self.flash {
            Some((c, i)) => 0x1_0000 + (c as u64) * 256 + i as u64,
            None => 0,
        });
        for (i, s) in self.slots.iter().enumerate() {
            match &s.data {
                None => mix(0xFF00 + i as u64),
                Some(d) => {
                    mix(i as u64);
                    mix((d.left.percent as u8) as u64 | ((d.left.charging as u64) << 8));
                    mix((d.right.percent as u8) as u64 | ((d.right.charging as u64) << 8));
                    mix((age_of(d.seen_at) > s.stale_after) as u64);
                }
            }
        }
        h
    }

    /// True if the visible state changed and a repaint is needed.
    pub fn tick_status(&mut self) -> bool {
        self.last_drawn != Some(self.signature())
    }

    /// Draws the current frame and returns the buffer ready for presentation.
    pub fn compose_frame(&mut self) -> &Canvas {
        self.ensure_height(self.desired_height());
        self.compose();
        self.last_drawn = Some(self.signature());
        &self.canvas
    }

    /// Rebuilds everything that depends on the DPI scale, keeping the readings.
    /// Called when the window changes monitor and the scale factor changes —
    /// recreating the whole Renderer would blank the cells until the next poll.
    pub fn rescale(&mut self) {
        self.width = layout::width();
        self.height = layout::height(self.visible_cells().len());
        self.canvas.resize(self.width, self.height);
        self.panel_layer = build_panel_layer(self.width, self.height);
        // Cached masks and atlases are at the old size.
        self.icons = IconCache::default();
        self.text = TextRenderer::load(layout::s(SIZE_VALUE) as f32);
        self.text_split = TextRenderer::load(layout::s(SIZE_VALUE_SPLIT) as f32);
        self.last_drawn = None;
    }

    /// Recreates the buffer and the panel mask when the number of cells changes.
    fn ensure_height(&mut self, h: i32) {
        if h == self.height {
            return;
        }
        self.canvas.resize(self.width, h);
        self.height = h;
        self.panel_layer = build_panel_layer(self.width, h);
    }

    fn compose(&mut self) {
        let cells = self.visible_cells();
        let (led_on, output_kind, flash, anim_phase) =
            (self.led_on, self.output_kind, self.flash, self.anim_phase);
        let (width, height) = (self.width, self.height);

        // Disjoint borrows: the painter writes to the canvas while reading the
        // font and the icon cache.
        self.canvas.blit_layer(&self.panel_layer);
        let mut p = Painter {
            canvas: &mut self.canvas,
            text: self.text.as_ref(),
            text_split: self.text_split.as_ref(),
            icons: &mut self.icons,
        };

        p.draw_panel_edge(width, height);
        p.draw_control(0, Icon::Bulb, if led_on { LED_ON_COLOR } else { LED_OFF_COLOR }, flash);
        let audio_icon = match output_kind {
            AudioOutputKind::Headset => Icon::Headset,
            _ => Icon::Monitor,
        };
        p.draw_control(1, audio_icon, ICON_COLOR, flash);

        if !cells.is_empty() {
            p.draw_divider(width);
        }
        for (i, (kind, threshold, data, is_stale)) in cells.iter().enumerate() {
            p.draw_cell(i, *kind, *threshold, data, *is_stale, width, anim_phase);
        }
    }

    /// Dispara o feedback visual de clique num controle.
    pub fn start_flash(&mut self, ctrl: usize) {
        self.flash = Some((ctrl, 100));
        self.last_drawn = None;
    }

    /// Is any visible device charging? (this turns the animation timer on)
    pub fn any_charging(&self) -> bool {
        self.slots
            .iter()
            .any(|s| s.data.map(|d| d.left.charging || d.right.charging).unwrap_or(false))
    }

    /// Advances the charging animation by one frame.
    pub fn tick_anim(&mut self) {
        self.anim_phase = self.anim_phase.wrapping_add(1);
        self.last_drawn = None;
    }

    /// Advances the flash by one frame. Returns true while the animation runs.
    pub fn tick_flash(&mut self) -> bool {
        match self.flash {
            Some((c, i)) => {
                let next = i.saturating_sub(18);
                self.flash = if next == 0 { None } else { Some((c, next)) };
                self.last_drawn = None;
                self.flash.is_some()
            }
            None => false,
        }
    }

}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

/// A brush over the canvas: it groups the drawing resources so the routines
/// can borrow canvas, font and icons at the same time.
struct Painter<'a> {
    canvas: &'a mut Canvas,
    text: Option<&'a TextRenderer>,
    text_split: Option<&'a TextRenderer>,
    icons: &'a mut IconCache,
}

impl Painter<'_> {
    fn draw_panel_edge(&mut self, width: i32, height: i32) {
        let r = layout::s(layout::RADIUS);
        for x in r..(width - r) {
            self.canvas.put_pixel(x, 0, [255, 255, 255], 16);
            self.canvas.put_pixel(x, height - 1, [0, 0, 0], 90);
        }
        for y in r..(height - r) {
            self.canvas.put_pixel(0, y, [255, 255, 255], 12);
            self.canvas.put_pixel(width - 1, y, [0, 0, 0], 100);
        }
    }

    fn draw_divider(&mut self, width: i32) {
        let y = layout::divider_y();
        let m = layout::s(10);
        for x in m..(width - m) {
            self.canvas.put_pixel(x, y, [255, 255, 255], 22);
        }
    }

    /// Draws an icon horizontally centred in `[x, x+w)`, with the
    /// topo em `y` e lado `size`.
    fn draw_icon(&mut self, icon: Icon, x: i32, y: i32, w: i32, size: i32, color: [u8; 3], alpha: u8) {
        if alpha == 0 {
            return;
        }
        let Some(mask) = self.icons.get(icon, size) else { return };
        let gx = x + (w - mask.size) / 2;
        self.canvas
            .blend_mask(&mask.coverage, mask.size, mask.size, gx, y, color, alpha);
    }

    fn draw_text(&mut self, s: &str, x: i32, y: i32, w: i32, color: [u8; 3], alpha: u8) {
        let Some(text) = self.text else { return };
        text.draw_centered(self.canvas, s, x, y, w, color, alpha);
    }

    fn draw_text_split(&mut self, s: &str, x: i32, y: i32, w: i32, color: [u8; 3], alpha: u8) {
        let Some(text) = self.text_split else { return };
        text.draw_centered(self.canvas, s, x, y, w, color, alpha);
    }

    fn draw_control(&mut self, n: i32, icon: Icon, color: [u8; 3], flash: Option<(usize, u8)>) {
        let (x, y, w, h) = layout::control_rect(n);
        let r = layout::CONTROL_RADIUS * layout::scale();
        let flash = match flash {
            Some((c, i)) if c == n as usize => i as u32,
            _ => 0,
        };
        if flash > 0 {
            // Click feedback: a fill that decays over ~150 ms.
            self.canvas.fill_rounded_rect(
                x,
                y,
                w,
                h,
                r,
                [255, 255, 255],
                (44 * flash / 100) as u8,
            );
        }
        self.canvas
            .stroke_rounded_rect(x, y, w, h, r, [255, 255, 255], HAIRLINE_ALPHA);
        // Icon "pop" at the start of the flash: one size step up.
        let size = if flash > 50 { layout::s(SIZE_ICON_CTRL_BIG) } else { layout::s(SIZE_ICON_CTRL) };
        self.draw_icon(icon, x, y + (h - size) / 2, w, size, color, 255);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cell(
        &mut self,
        i: usize,
        kind: DeviceKind,
        threshold: i8,
        data: &CellData,
        dim: bool,
        width: i32,
        anim_phase: u8,
    ) {
        let y = layout::cell_y(i);
        let worst = data.worst();
        let in_alert = worst.percent >= 0 && !worst.charging && worst.percent <= threshold;

        if in_alert {
            self.canvas.fill_rounded_rect(
                layout::s(3),
                y + 1,
                width - layout::s(6),
                layout::s(layout::CELL_H) - 2,
                8.0 * layout::scale(),
                [255, 78, 78],
                36,
            );
        }

        let text_alpha: u8 = if dim { 115 } else { 255 };

        // Icon at the top of the cell.
        self.draw_icon(
            Icon::for_device(kind),
            0,
            y + layout::s(4),
            width,
            layout::s(SIZE_ICON_CELL),
            ICON_COLOR,
            text_alpha,
        );

        // Micro-bar geometry before the number: with both sides visible, each
        // is centred over the half of the bar it belongs to, and that column is
        // what says which number is which.
        let bar_w = layout::s(layout::BAR_W);
        let bar_h = layout::s(layout::BAR_H);
        let bar_x = (width - bar_w) / 2;
        let bar_y = y + layout::s(layout::CELL_H) - bar_h - layout::s(4);
        let gap = layout::s(2);
        let half = (bar_w - gap) / 2;
        let track_alpha = if dim { 20 } else { 46 };
        let fill_alpha = if dim { 105 } else { 235 };

        if data.split() {
            // One number per side, each in its own side's colour. No bolt: blue
            // already means charging, and it would take the space of the
            // right-hand number.
            //
            // The numbers spread over the halves of the *cell*, not the halves
            // of the bar: centred over the bar (30 px) left a 3 px gap between
            // them, and "78" and "74" read as "7874". Over the cell (48 px) the
            // gap grows to ~10 px, and each number stays unmistakably on the
            // side of its own bar.
            let top = y + layout::s(21);
            let column = width / 2;
            self.draw_side_value(data.left, 0, top, column, text_alpha);
            self.draw_side_value(data.right, column, top, column, text_alpha);

            self.draw_bar(bar_x, bar_y, half, data.left, track_alpha, fill_alpha, anim_phase);
            self.draw_bar(
                bar_x + half + gap,
                bar_y,
                half,
                data.right,
                track_alpha,
                fill_alpha,
                anim_phase,
            );
        } else {
            // A single side (or the aggregate): one large number, centred.
            let value_color = battery_color_rgb(worst.percent, worst.charging);
            let label =
                if worst.percent < 0 { "--".to_string() } else { worst.percent.to_string() };
            self.draw_text(&label, 0, y + layout::s(18), width, value_color, text_alpha);

            // Charging bolt on the right — it pulses like breathing.
            if worst.charging {
                let bolt_alpha = (breathe(anim_phase) as u32 * text_alpha as u32 / 255) as u8;
                let size = layout::s(SIZE_BOLT);
                self.draw_icon(
                    Icon::Bolt,
                    width - layout::s(14),
                    y + layout::s(22),
                    layout::s(12),
                    size,
                    value_color,
                    bolt_alpha,
                );
            }

            self.draw_bar(bar_x, bar_y, bar_w, worst, track_alpha, fill_alpha, anim_phase);
        }
    }

    /// One of the two numbers of the split cell, at the smaller size, centred
    /// in the
    /// faixa da sua metade da barra.
    fn draw_side_value(&mut self, part: BatteryPart, x: i32, y: i32, w: i32, alpha: u8) {
        let label = if part.percent < 0 { "--".to_string() } else { part.percent.to_string() };
        self.draw_text_split(
            &label,
            x,
            y,
            w,
            battery_color_rgb(part.percent, part.charging),
            alpha,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bar(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        part: BatteryPart,
        track_alpha: u8,
        fill_alpha: u8,
        anim_phase: u8,
    ) {
        let bar_h = layout::s(layout::BAR_H);
        let r = bar_h as f32 / 2.0;
        self.canvas
            .fill_rounded_rect(x, y, w, bar_h, r, [255, 255, 255], track_alpha);
        let p = part.percent.clamp(0, 100) as i32;
        if p > 0 {
            let fw = (w * p / 100).max(2);
            self.canvas.fill_rounded_rect(
                x,
                y,
                fw,
                bar_h,
                r,
                battery_color_rgb(part.percent, part.charging),
                fill_alpha,
            );
            // Charging: a highlight sweeps across the fill (0 -> level),
            // reiniciando a cada ciclo — leitura imediata de "enchendo".
            if part.charging {
                let seg = layout::s(7).max(3);
                let cycle = 40i32;
                let ph = (anim_phase as i32) % cycle;
                let head = (fw + seg) * ph / cycle;
                let sx = x + head - seg;
                for xx in sx.max(x)..(sx + seg).min(x + fw) {
                    // Intensity grows from the tail to the head.
                    let t = (xx - sx) as u32 * 90 / seg as u32;
                    for yy in y..(y + bar_h) {
                        self.canvas.put_pixel(xx, yy, [255, 255, 255], (30 + t) as u8);
                    }
                }
            }
        }
    }
}

fn build_panel_layer(width: i32, height: i32) -> Vec<u8> {
    canvas::build_panel_layer(
        width as usize,
        height as usize,
        layout::s(layout::RADIUS) as usize,
        PANEL_BGR,
        PANEL_ALPHA,
    )
}

fn age_of(t: SystemTime) -> std::time::Duration {
    SystemTime::now().duration_since(t).unwrap_or(std::time::Duration::ZERO)
}

/// Triangular wave 120..=252 with a 24-frame cycle (~1.6 s at 15 fps).
fn breathe(phase: u8) -> u8 {
    let p = (phase % 24) as i32;
    let tri = if p < 12 { p } else { 24 - p };
    (120 + tri * 11).min(255) as u8
}

fn battery_color_rgb(percent: i8, charging: bool) -> [u8; 3] {
    if percent < 0 {
        [150, 150, 154]
    } else if charging {
        [58, 151, 255]
    } else if percent <= 20 {
        [255, 78, 78]
    } else if percent <= 45 {
        [255, 204, 73]
    } else {
        [47, 208, 122]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeviceSlot;
    use std::time::Duration;

    fn slot(pattern: &str, kind: DeviceKind, alert: i8) -> DeviceSlot {
        DeviceSlot {
            pattern: pattern.into(),
            kind,
            alert_below: alert,
            stale_after_secs: 150,
            expire_after_secs: Some(1800),
        }
    }

    fn slots() -> Vec<DeviceSlot> {
        vec![
            slot("wh", DeviceKind::Headset, 30),
            slot("kb", DeviceKind::Keyboard, 10),
            slot("ms", DeviceKind::Mouse, 10),
        ]
    }

    fn part(p: i8, charging: bool) -> BatteryPart {
        BatteryPart { percent: p, charging }
    }

    #[test]
    fn layout_heights() {
        // No cells: just padding + 2 controls + gap.
        assert_eq!(layout::height(0), 8 + 28 + 6 + 28 + 8);
        // Each cell adds CELL_H.
        assert_eq!(layout::height(2) - layout::height(1), layout::CELL_H);
        // Controls do not overlap and fit within the width.
        let (x, _, w, _) = layout::control_rect(0);
        assert!(x >= 0 && x + w <= layout::width());
        let (_, y0, _, h0) = layout::control_rect(0);
        let (_, y1, _, _) = layout::control_rect(1);
        assert!(y0 + h0 <= y1);
        // Divider below the last control.
        assert!(layout::divider_y() > y1 + h0);
    }

    #[test]
    fn hit_control_targets() {
        let (x, y, w, h) = layout::control_rect(0);
        assert_eq!(layout::hit_control(x + w / 2, y + h / 2), Some(0));
        let (x, y, w, h) = layout::control_rect(1);
        assert_eq!(layout::hit_control(x + w / 2, y + h / 2), Some(1));
        assert_eq!(layout::hit_control(layout::width() / 2, layout::height(3) - 6), None);
    }

    #[test]
    fn worst_side_picks_minimum() {
        let d = CellData { left: part(70, false), right: part(30, true), seen_at: SystemTime::now(), source: CellSource::SystemBatt };
        assert_eq!(d.worst().percent, 30);
        assert!(d.worst().charging);
        let single = CellData { left: part(-1, false), right: part(55, false), seen_at: SystemTime::now(), source: CellSource::SystemBatt };
        assert_eq!(single.worst().percent, 55);
        assert!(!single.split());
        assert!(d.split());
    }

    #[test]
    fn desired_height_tracks_online_cells() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        assert_eq!(r.desired_height(), layout::height(0));
        r.update_peripheral(2, None, Some((45, false)), false);
        assert_eq!(r.desired_height(), layout::height(1));
        r.update_snapshot(BatterySnapshot {
            left: part(78, false),
            right: part(74, false),
            seen_at: SystemTime::now(),
            aggregate: false,
        });
        assert_eq!(r.desired_height(), layout::height(2));
        r.update_peripheral(2, None, None, true);
        assert_eq!(r.desired_height(), layout::height(1));
        assert!(r.mark_headset_offline());
        assert_eq!(r.desired_height(), layout::height(0));
    }

    #[test]
    fn peripheral_unknown_keeps_last_reading() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(1, None, Some((85, false)), false);
        r.update_peripheral(1, None, None, false);
        assert_eq!(r.desired_height(), layout::height(1));
    }

    #[test]
    fn bt_offline_does_not_remove_hidpp_cell() {
        // G915 lido via receiver (HID++); o "offline" vem do dispositivo BT
        // of the spare keyboard — it must not take the cell down.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(1, Some((50, false)), None, false);
        assert_eq!(r.desired_height(), layout::height(1));
        // Poll seguinte: teclado dormindo (hidpp None) + BT reserva offline.
        r.update_peripheral(1, None, None, true);
        assert_eq!(r.desired_height(), layout::height(1), "the cell must not disappear");
    }

    #[test]
    fn bt_offline_removes_system_batt_cell() {
        // Mouse read over BT and then switched off: the BT offline belongs to
        // the device itself — that one does remove it.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(2, None, Some((45, false)), false);
        assert_eq!(r.desired_height(), layout::height(1));
        r.update_peripheral(2, None, None, true);
        assert_eq!(r.desired_height(), layout::height(0));
    }

    #[test]
    fn hidpp_takes_priority_over_system_batt() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(2, Some((45, true)), Some((44, false)), false);
        let cells = r.visible_cells();
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].2.left.percent, 45);
        assert!(cells[0].2.left.charging);
        assert_eq!(cells[0].2.source, CellSource::Hidpp);
    }

    #[test]
    fn purge_expired_removes_old_cells() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(1, Some((50, false)), None, false);
        assert!(!r.purge_expired());
        // Age the reading past the expiry (1800 s in the test slot).
        if let Some(d) = &mut r.slots[1].data {
            d.seen_at = SystemTime::now() - Duration::from_secs(1801);
        }
        assert!(r.purge_expired());
        assert_eq!(r.desired_height(), layout::height(0));
    }

    #[test]
    fn never_expire_keeps_cell_forever() {
        let mut r = Renderer::new();
        let mut sl = slots();
        sl[1].expire_after_secs = None;
        r.set_slots(&sl);
        r.update_peripheral(1, Some((50, false)), None, false);
        if let Some(d) = &mut r.slots[1].data {
            d.seen_at = SystemTime::now() - Duration::from_secs(100_000);
        }
        assert!(!r.purge_expired());
        assert_eq!(r.desired_height(), layout::height(1));
    }

    #[test]
    fn headset_slot_rejects_peripheral_update() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(0, None, Some((50, false)), false);
        assert_eq!(r.desired_height(), layout::height(0));
    }

    /// Regression: the charging state from the system poll has to reach the
    /// cell. On Linux the kernel exposes `status=Charging` in power_supply, and
    /// losing that bit left the charging animation dead for the mouse.
    #[test]
    fn system_poll_charging_reaches_the_cell() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(2, None, Some((45, true)), false);
        assert!(r.any_charging(), "the cell should be charging");
        let cells = r.visible_cells();
        assert!(cells[0].2.left.charging);
        assert_eq!(cells[0].2.source, CellSource::SystemBatt);
    }

    /// And the converse: with no charging, the animation must not turn on.
    #[test]
    fn system_poll_without_charging_leaves_animation_off() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(2, None, Some((45, false)), false);
        assert!(!r.any_charging());
    }

    fn poll(percent: Option<i8>, charging: bool, offline: bool) -> SlotPoll {
        SlotPoll { percent, charging, offline }
    }

    /// The poll cycle has to feed headset and peripherals by the right rules
    /// from a single entry point.
    #[test]
    fn apply_battery_polls_feeds_every_slot_kind() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.apply_battery_polls(
            &[poll(Some(80), false, false), poll(None, false, false), poll(Some(45), true, false)],
            &[None, Some((55, false)), None],
        );
        let cells = r.visible_cells();
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0].2.left.percent, 80); // headset from the aggregate
        assert_eq!(cells[1].2.left.percent, 55); // keyboard from HID++
        assert_eq!(cells[2].2.left.percent, 45); // mouse from the system poll
        assert!(cells[2].2.left.charging, "carga do sistema tem de chegar");
    }

    /// Extra entries in `polls` beyond the configured slots must not panic —
    /// that was the risk of direct indexing, which the Windows path had.
    #[test]
    fn apply_battery_polls_tolerates_length_mismatch() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.apply_battery_polls(
            &[poll(Some(50), false, false); 6],
            &[], // sem nenhuma leitura HID++
        );
        assert_eq!(r.visible_cells().len(), 3);
    }

    /// BLE recente vence o agregado do sistema no slot do headset.
    #[test]
    fn apply_battery_polls_keeps_fresh_ble() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_snapshot(BatterySnapshot {
            left: part(78, false),
            right: part(74, false),
            seen_at: SystemTime::now(),
            aggregate: false,
        });
        r.apply_battery_polls(&[poll(Some(30), false, false)], &[]);
        let cells = r.visible_cells();
        assert_eq!(cells[0].2.left.percent, 78, "the aggregate must not override BLE");
    }

    /// O frame composto tem exatamente o tamanho anunciado por
    /// `desired_height` — this is the guarantee that the buffer handed to the
    /// platform
    /// matches the surface size.
    #[test]
    fn composed_frame_matches_desired_size() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_peripheral(2, None, Some((45, false)), false);
        let expected = r.desired_height();
        let canvas = r.compose_frame();
        assert_eq!(canvas.height(), expected);
        assert_eq!(canvas.width(), layout::width());
        assert_eq!(canvas.bytes().len(), (canvas.width() * canvas.height() * 4) as usize);
    }

    /// With L and R both known the cell shows two numbers, each over its own
    /// half of the bar. Before this the widget showed only the worse side, and
    /// there was no way to tell which earbud that number belonged to.
    #[test]
    fn split_cell_draws_each_side_on_its_own_column() {
        const YELLOW: [u8; 3] = [255, 204, 73]; // 42% — entre 21 e 45
        const GREEN: [u8; 3] = [47, 208, 122]; // 64%

        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_snapshot(BatterySnapshot {
            left: part(42, false),
            right: part(64, false),
            seen_at: SystemTime::now(),
            aggregate: false,
        });
        let canvas = r.compose_frame();
        let (w, bytes) = (canvas.width(), canvas.bytes());

        // Count pixels exactly in each side's colour, per half of the cell.
        // Only the core of the glyphs and the bar fill match exactly — the
        // anti-aliased edge stays out of the count, and that is enough.
        let mut counts = [[0; 2]; 2]; // [yellow, green][left, right]
        let y0 = layout::cell_y(0);
        for y in y0..(y0 + layout::s(layout::CELL_H)) {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let px = [bytes[i + 2], bytes[i + 1], bytes[i]]; // BGRA -> RGB
                let side = if x < w / 2 { 0 } else { 1 };
                if px == YELLOW {
                    counts[0][side] += 1;
                } else if px == GREEN {
                    counts[1][side] += 1;
                }
            }
        }

        assert!(counts[0][0] > 0, "the left side (42%) should paint the left column");
        assert_eq!(counts[0][1], 0, "nothing from the left side may leak to the right");
        assert!(counts[1][1] > 0, "the right side (64%) should paint the right column");
        assert_eq!(counts[1][0], 0, "nothing from the right side may leak to the left");
    }

    /// A single side keeps the big centred number — the path taken by the
    /// BlueZ aggregate and by peripherals, which have no L/R.
    #[test]
    fn single_side_keeps_the_big_centered_value() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_snapshot(BatterySnapshot {
            left: part(64, false),
            right: BatteryPart::EMPTY,
            seen_at: SystemTime::now(),
            aggregate: true,
        });
        let canvas = r.compose_frame();
        let (w, bytes) = (canvas.width(), canvas.bytes());

        // The big number is centred in the cell, so its ink lands in both
        // halves. Two small numbers in the columns would each have their colour
        // on one side only, because the sides here hold different values.
        let y0 = layout::cell_y(0);
        let mut halves = [0; 2];
        for y in y0..(y0 + layout::s(layout::CELL_H) - layout::s(8)) {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if [bytes[i + 2], bytes[i + 1], bytes[i]] == [47, 208, 122] {
                    halves[if x < w / 2 { 0 } else { 1 }] += 1;
                }
            }
        }
        assert!(
            halves[0] > 0 && halves[1] > 0,
            "a single-side number should cross the centre of the cell, got {halves:?}"
        );
    }

    /// The background panel is opaque at the centre: if the frame comes out
    /// transparent, compositing broke somewhere.
    #[test]
    fn composed_frame_has_opaque_panel() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        let canvas = r.compose_frame();
        let (w, h) = (canvas.width(), canvas.height());
        let center = (((h / 2) * w + w / 2) * 4 + 3) as usize;
        assert!(canvas.bytes()[center] > 200, "the panel should be nearly opaque");
    }

    /// Recomposing after the number of cells changes must resize the buffer —
    /// the classic bug here is presenting a buffer of the old size.
    #[test]
    fn frame_resizes_when_cells_appear_and_vanish() {
        let mut r = Renderer::new();
        r.set_slots(&slots());
        let h0 = r.compose_frame().height();
        r.update_peripheral(2, None, Some((45, false)), false);
        let h1 = r.compose_frame().height();
        assert!(h1 > h0);
        r.update_peripheral(2, None, None, true);
        let h2 = r.compose_frame().height();
        assert_eq!(h2, h0);
    }

    /// Writes PNG snapshots of the reference states for visual inspection.
    /// It always passes — the value is in the files under target/snapshots/.
    #[test]
    fn dump_visual_snapshots() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/snapshots");
        let bg = [0x20, 0x21, 0x26];

        // State 1: everything online — earbuds L78/R74, keyboard 85, mouse 45.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_output(AudioOutputKind::Monitor);
        r.update_snapshot(BatterySnapshot {
            left: part(78, false),
            right: part(74, false),
            seen_at: SystemTime::now(),
            aggregate: false,
        });
        r.update_peripheral(1, None, Some((85, false)), false);
        r.update_peripheral(2, None, Some((45, false)), false);
        dump_png(&mut r, &dir.join("1-tudo-online.png"), bg);

        // State 2: earbuds in alert (18/64) + mouse with a stale reading.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_output(AudioOutputKind::Headset);
        r.set_led(false);
        r.update_snapshot(BatterySnapshot {
            left: part(18, false),
            right: part(64, false),
            seen_at: SystemTime::now(),
            aggregate: false,
        });
        r.update_peripheral(2, None, Some((62, false)), false);
        if let Some(d) = &mut r.slots[2].data {
            d.seen_at = SystemTime::now() - Duration::from_secs(600);
        }
        dump_png(&mut r, &dir.join("2-alerta-e-stale.png"), bg);

        // State 3: nothing connected — controls only.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_output(AudioOutputKind::Monitor);
        dump_png(&mut r, &dir.join("3-nada-conectado.png"), bg);

        // State 4: headset aggregate charging (a single number) + mouse at 9%.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.update_output(AudioOutputKind::Headset);
        r.update_snapshot(BatterySnapshot {
            left: part(78, true),
            right: BatteryPart::EMPTY,
            seen_at: SystemTime::now(),
            aggregate: true,
        });
        r.update_peripheral(1, None, Some((85, false)), false);
        r.update_peripheral(2, None, Some((9, false)), false);
        dump_png(&mut r, &dir.join("4-charging-e-alerta-mouse.png"), bg);
        for _ in 0..8 {
            r.tick_anim();
        }
        dump_png(&mut r, &dir.join("4b-charging-frame08.png"), bg);
        for _ in 0..14 {
            r.tick_anim();
        }
        dump_png(&mut r, &dir.join("4c-charging-frame22.png"), bg);

        // State 5: click flash on the LED control.
        let mut r = Renderer::new();
        r.set_slots(&slots());
        r.start_flash(0);
        dump_png(&mut r, &dir.join("5-flash-clique.png"), bg);
    }

    /// Composes the frame over an opaque background and writes it as a PNG.
    fn dump_png(r: &mut Renderer, path: &std::path::Path, bg: [u8; 3]) {
        let canvas = r.compose_frame();
        let (w, h) = (canvas.width() as usize, canvas.height() as usize);
        let src = canvas.bytes();
        let mut rgba = vec![0u8; w * h * 4];
        for i in 0..(w * h) {
            let a = src[i * 4 + 3] as u32;
            // Premultiplied source-over onto the background, in RGB order.
            for c in 0..3 {
                let premul = src[i * 4 + (2 - c)] as u32;
                rgba[i * 4 + c] = (premul + (255 - a) * bg[c] as u32 / 255).min(255) as u8;
            }
            rgba[i * 4 + 3] = 255;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = std::fs::File::create(path).expect("criar png");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .expect("png header")
            .write_image_data(&rgba)
            .expect("dados png");
    }
}
