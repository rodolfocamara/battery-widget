use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub primary: String,
    pub secondary: String,
    pub ble_disabled: bool,
    pub quicklight: QuicklightConfig,
    pub led: LedConfig,
    pub widget: WidgetConfig,
    pub devices: Vec<DeviceSlot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Headset,
    Keyboard,
    Mouse,
}

impl DeviceKind {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "headset" => Some(Self::Headset),
            "keyboard" => Some(Self::Keyboard),
            "mouse" => Some(Self::Mouse),
            _ => None,
        }
    }

    /// Logitech peripherals last weeks — low threshold. Earbuds drain in hours
    /// of use — high enough to leave time to charge them.
    fn default_alert(self) -> i8 {
        match self {
            Self::Headset => 30,
            Self::Keyboard | Self::Mouse => 10,
        }
    }

    /// Reading age past which the cell fades.
    fn default_stale(self) -> u64 {
        150
    }

    /// Age past which the cell disappears without an explicit disconnect.
    /// Peripherals on a receiver "sleep" constantly (they stop answering HID++)
    /// while still sitting on the desk — hence a generous window. The headset
    /// has an explicit BT disconnect, so expiry there is only a safety belt.
    fn default_expire(self) -> Option<u64> {
        match self {
            Self::Headset => Some(5 * 60),
            Self::Keyboard | Self::Mouse => Some(30 * 60),
        }
    }
}

/// A monitored device — 1:1 with a `[[device]]` section in the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSlot {
    /// Substring case-insensitive procurada no FriendlyName do devnode.
    pub pattern: String,
    pub kind: DeviceKind,
    pub alert_below: i8,
    /// Idade (s) a partir da qual a leitura esmaece na UI.
    pub stale_after_secs: u64,
    /// Age (s) past which the cell disappears; None = never expires.
    pub expire_after_secs: Option<u64>,
}

#[derive(Default)]
struct PartialDevice {
    pattern: Option<String>,
    kind: Option<DeviceKind>,
    alert: Option<i8>,
    stale: Option<u64>,
    expire: Option<Option<u64>>,
}

/// "90s" / "2m" / "1h" / a bare number (seconds) / "never"|"off" (None).
fn parse_duration_secs(raw: &str) -> Option<Option<u64>> {
    let v = unquote(raw).unwrap_or_else(|| raw.trim().to_string());
    let v = v.trim().to_lowercase();
    if matches!(v.as_str(), "never" | "off" | "none") {
        return Some(None);
    }
    let (num, mult) = match v.strip_suffix(['s', 'm', 'h']) {
        Some(n) => {
            let mult = match v.as_bytes()[v.len() - 1] {
                b's' => 1,
                b'm' => 60,
                _ => 3600,
            };
            (n.trim().to_string(), mult)
        }
        None => (v, 1),
    };
    let n: u64 = num.parse().ok()?;
    Some(Some(n * mult))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicklightConfig {
    /// Interpretador Python: `pythonw.exe` no Windows (sem console),
    /// `python3` no Linux.
    pub interpreter: PathBuf,
    pub script: PathBuf,
}

/// The screen corner the widget anchors to. On Windows the position derives
/// from the taskbar; on Wayland an application cannot position itself, so the
/// anchor is declared here and the compositor resolves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl WidgetCorner {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().replace('_', "-").as_str() {
            "top-left" => Some(Self::TopLeft),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-right" => Some(Self::BottomRight),
            // Edge names accepted for compatibility with the first version of
            // the config, mapped to the matching corner.
            "bottom" => Some(Self::BottomLeft),
            "top" | "left" => Some(Self::TopLeft),
            "right" => Some(Self::TopRight),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetConfig {
    pub corner: WidgetCorner,
    /// Default gap from the edges, in logical pixels.
    pub margin: i32,
    /// Per-side overrides. They exist to dodge the panel's content: an applet
    /// at the top of the bar (a clock, a memory monitor) takes space the
    /// exclusive zone does not describe, because that only reserves the bar's
    /// *width* — nothing tells the compositor where its applets begin and end.
    pub margin_top: Option<i32>,
    pub margin_right: Option<i32>,
    pub margin_bottom: Option<i32>,
    pub margin_left: Option<i32>,
    /// The widget can sit *on top of* the panel instead of being pushed out of
    /// it. That is the Windows behaviour, where the widget lives inside the
    /// taskbar rectangle. It translates to the layer-shell exclusive zone:
    /// `-1` = "do not push me away from other zones", `0` = "push me".
    pub overlap_panel: bool,
    /// Which monitor to anchor to, by connector name (`DP-4`, `HDMI-A-1`,
    /// `eDP-1`). Without it the compositor picks, and that choice changes when
    /// a monitor is reconnected — the widget migrates screens on its own.
    pub output: Option<String>,
}

impl WidgetConfig {
    /// Margins resolved in the order layer-shell expects.
    pub fn margins(&self) -> (i32, i32, i32, i32) {
        (
            self.margin_top.unwrap_or(self.margin),
            self.margin_right.unwrap_or(self.margin),
            self.margin_bottom.unwrap_or(self.margin),
            self.margin_left.unwrap_or(self.margin),
        )
    }
}

impl Default for WidgetConfig {
    fn default() -> Self {
        // Mirrors Windows with a vertical taskbar on the right: top of the bar,
        // 12 px of clearance.
        Self {
            corner: WidgetCorner::TopRight,
            margin: 12,
            margin_top: None,
            margin_right: None,
            margin_bottom: None,
            margin_left: None,
            overlap_panel: true,
            output: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedConfig {
    pub auto_off_after_minutes: Option<u16>,
}

impl Default for LedConfig {
    fn default() -> Self {
        Self {
            auto_off_after_minutes: Some(23 * 60),
        }
    }
}

impl Default for QuicklightConfig {
    fn default() -> Self {
        #[cfg(windows)]
        {
            let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
            let userprofile = std::env::var("USERPROFILE").unwrap_or_default();
            Self {
                interpreter: PathBuf::from(format!(
                    "{local}\\Programs\\Python\\Python313\\pythonw.exe"
                )),
                script: PathBuf::from(format!(
                    "{userprofile}\\Repos\\dotfiles\\scripts\\quicklight-static.windows.py"
                )),
            }
        }
        #[cfg(not(windows))]
        {
            let home = std::env::var("HOME").unwrap_or_default();
            Self {
                interpreter: PathBuf::from("/usr/bin/python3"),
                script: PathBuf::from(format!(
                    "{home}/Repos/dotfiles/scripts/quicklight-static.windows.py"
                )),
            }
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            primary: "WH-XB900N".to_string(),
            secondary: "LG".to_string(),
            ble_disabled: false,
            quicklight: QuicklightConfig::default(),
            led: LedConfig::default(),
            widget: WidgetConfig::default(),
            devices: vec![DeviceSlot {
                pattern: "wh-xb900n".to_string(),
                kind: DeviceKind::Headset,
                alert_below: 30,
                stale_after_secs: 150,
                expire_after_secs: Some(5 * 60),
            }],
        }
    }
}

pub fn parse(text: &str) -> Config {
    let mut cfg = Config::default();
    let mut section = "";
    let mut partials: Vec<PartialDevice> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[device]]" {
            partials.push(PartialDevice::default());
            section = "device";
            continue;
        }
        if let Some(rest) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = match rest.trim() {
                "audio" => "audio",
                "ble" => "ble",
                "quicklight" => "quicklight",
                "led" => "led",
                "widget" => "widget",
                _ => "",
            };
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        let value = value.trim();
        match (section, key) {
            ("audio", "primary") => if let Some(v) = unquote(value) { cfg.primary = v; },
            ("audio", "secondary") => if let Some(v) = unquote(value) { cfg.secondary = v; },
            ("ble", "disabled") => cfg.ble_disabled = matches!(value, "true" | "1"),
            // "pythonw" is the name inherited from the Windows config;
            // "interpreter" is the neutral one. Both stay valid so existing
            // configs keep working.
            ("quicklight", "pythonw" | "interpreter") => if let Some(v) = unquote(value) { cfg.quicklight.interpreter = PathBuf::from(v); },
            ("quicklight", "script") => if let Some(v) = unquote(value) { cfg.quicklight.script = PathBuf::from(v); },
            ("led", "auto_off_after") => cfg.led.auto_off_after_minutes = parse_time(value),
            ("widget", "output") => {
                if let Some(v) = unquote(value).filter(|v| !v.is_empty()) {
                    cfg.widget.output = Some(v);
                }
            }
            ("widget", "overlap_panel") => {
                cfg.widget.overlap_panel = matches!(value.trim(), "true" | "1");
            }
            ("widget", "corner" | "edge") => {
                if let Some(c) = unquote(value).and_then(|v| WidgetCorner::parse(&v)) {
                    cfg.widget.corner = c;
                }
            }
            ("widget", "margin" | "margin_top" | "margin_right" | "margin_bottom"
                | "margin_left") => {
                if let Ok(v) = value.trim().parse::<i32>() {
                    let v = v.clamp(0, 4000);
                    match key {
                        "margin_top" => cfg.widget.margin_top = Some(v),
                        "margin_right" => cfg.widget.margin_right = Some(v),
                        "margin_bottom" => cfg.widget.margin_bottom = Some(v),
                        "margin_left" => cfg.widget.margin_left = Some(v),
                        _ => cfg.widget.margin = v,
                    }
                }
            }
            ("device", "match") => {
                if let (Some(p), Some(v)) = (partials.last_mut(), unquote(value)) {
                    p.pattern = Some(v.to_lowercase());
                }
            }
            ("device", "kind") => {
                if let (Some(p), Some(v)) = (partials.last_mut(), unquote(value)) {
                    p.kind = DeviceKind::parse(&v);
                }
            }
            ("device", "alert_below") => {
                if let (Some(p), Ok(v)) = (partials.last_mut(), value.parse::<i8>()) {
                    if (0..=100).contains(&v) {
                        p.alert = Some(v);
                    }
                }
            }
            ("device", "stale_after") => {
                if let (Some(p), Some(Some(v))) = (partials.last_mut(), parse_duration_secs(value)) {
                    p.stale = Some(v);
                }
            }
            ("device", "expire_after") => {
                if let (Some(p), Some(v)) = (partials.last_mut(), parse_duration_secs(value)) {
                    p.expire = Some(v);
                }
            }
            _ => {}
        }
    }
    cfg.devices = partials
        .into_iter()
        .filter_map(|p| {
            let pattern = p.pattern.filter(|s| !s.is_empty())?;
            let kind = p.kind.unwrap_or(DeviceKind::Headset);
            Some(DeviceSlot {
                pattern,
                kind,
                alert_below: p.alert.unwrap_or_else(|| kind.default_alert()),
                stale_after_secs: p.stale.unwrap_or_else(|| kind.default_stale()),
                expire_after_secs: p.expire.unwrap_or_else(|| kind.default_expire()),
            })
        })
        .collect();
    // Compat: an old config with no [[device]] monitors only the headset from
    // [audio].primary.
    if cfg.devices.is_empty() {
        cfg.devices.push(DeviceSlot {
            pattern: cfg.primary.to_lowercase(),
            kind: DeviceKind::Headset,
            alert_below: DeviceKind::Headset.default_alert(),
            stale_after_secs: DeviceKind::Headset.default_stale(),
            expire_after_secs: DeviceKind::Headset.default_expire(),
        });
    }
    cfg
}

fn unquote(s: &str) -> Option<String> {
    let s = s.strip_prefix('"')?.strip_suffix('"')?;
    Some(s.to_string())
}

fn parse_time(value: &str) -> Option<u16> {
    let s = unquote(value)?;
    if matches!(s.as_str(), "off" | "disabled" | "none") {
        return None;
    }
    let (hour, minute) = s.split_once(':')?;
    let hour: u16 = hour.parse().ok()?;
    let minute: u16 = minute.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

const DEFAULT_TOML: &str = "[audio]\nprimary = \"WH-XB900N\"\nsecondary = \"LG\"\n\n[ble]\ndisabled = false\n\n[led]\nauto_off_after = \"23:00\"\n\n[[device]]\nmatch = \"wh-xb900n\"\nkind = \"headset\"\nalert_below = 30\n\n[[device]]\nmatch = \"mx mchncl\"\nkind = \"keyboard\"\nalert_below = 10\n\n[[device]]\nmatch = \"mx master\"\nkind = \"mouse\"\nalert_below = 10\n";

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        if !path.exists() {
            // On Linux the destination is ~/.config/battery-widget/, which may
            // not exist yet.
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&path, DEFAULT_TOML);
        }
        let mut cfg = match fs::read_to_string(&path) {
            Ok(t) => parse(&t),
            Err(_) => Config::default(),
        };
        if std::env::var_os("BATTERY_WIDGET_DISABLE_BLE").as_deref() == Some(std::ffi::OsStr::new("1")) {
            cfg.ble_disabled = true;
        }
        cfg
    }
}

/// On Windows the config lives next to the exe (the app is portable). On
/// Linux the binary usually sits in /usr/bin or ~/.local/bin, where writing a
/// config makes no sense — so `$XDG_CONFIG_HOME/battery-widget/` comes first,
/// falling back to the binary's directory if the file is not there.
fn config_path() -> PathBuf {
    #[cfg(windows)]
    {
        exe_dir().join("battery-widget.toml")
    }
    #[cfg(not(windows))]
    {
        let xdg = xdg_config_path();
        if xdg.as_ref().is_some_and(|p| p.exists()) {
            return xdg.unwrap();
        }
        let beside_exe = exe_dir().join("battery-widget.toml");
        if beside_exe.exists() {
            return beside_exe;
        }
        xdg.unwrap_or(beside_exe)
    }
}

#[cfg(not(windows))]
fn xdg_config_path() -> Option<PathBuf> {
    let mut dir = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => {
            let mut home = PathBuf::from(std::env::var_os("HOME")?);
            home.push(".config");
            home
        }
    };
    dir.push("battery-widget");
    dir.push("battery-widget.toml");
    Some(dir)
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_has_soundcore_and_lg() {
        let c = Config::default();
        assert_eq!(c.primary, "WH-XB900N");
        assert_eq!(c.secondary, "LG");
        assert!(!c.ble_disabled);
        assert_eq!(c.led.auto_off_after_minutes, Some(23 * 60));
    }

    #[test]
    fn parse_empty_returns_default() {
        assert_eq!(parse(""), Config::default());
    }

    #[test]
    fn parse_full_config() {
        let text = r#"
[audio]
primary = "Soundcore Foo"
secondary = "Bar"

[ble]
disabled = true

[led]
auto_off_after = "22:30"
"#;
        let c = parse(text);
        assert_eq!(c.primary, "Soundcore Foo");
        assert_eq!(c.secondary, "Bar");
        assert!(c.ble_disabled);
        assert_eq!(c.led.auto_off_after_minutes, Some(22 * 60 + 30));
    }

    #[test]
    fn parse_partial_keeps_defaults() {
        let text = "[audio]\nprimary = \"only this\"\n";
        let c = parse(text);
        assert_eq!(c.primary, "only this");
        assert_eq!(c.secondary, Config::default().secondary);
    }

    #[test]
    fn parse_ignores_comments_and_blank_lines() {
        let text = "\n# comment\n[audio]\n# another\nprimary = \"x\"\n";
        let c = parse(text);
        assert_eq!(c.primary, "x");
    }

    #[test]
    fn parse_section_is_required_for_key_routing() {
        // a key outside [audio]/[ble] is ignored
        let text = "primary = \"ignored\"\n";
        assert_eq!(parse(text), Config::default());
    }

    #[test]
    fn parse_invalid_line_falls_back() {
        let text = "[audio]\ngarbage line without equals\nprimary = \"ok\"\n";
        let c = parse(text);
        assert_eq!(c.primary, "ok");
    }

    #[test]
    fn parse_quicklight_overrides_paths() {
        let text = "[quicklight]\npythonw = \"C:\\custom\\pythonw.exe\"\nscript = \"D:\\foo\\bar.py\"\n";
        let c = parse(text);
        assert_eq!(c.quicklight.interpreter, PathBuf::from("C:\\custom\\pythonw.exe"));
        assert_eq!(c.quicklight.script, PathBuf::from("D:\\foo\\bar.py"));
    }

    #[test]
    fn parse_led_auto_off_can_be_disabled() {
        let c = parse("[led]\nauto_off_after = \"off\"\n");
        assert_eq!(c.led.auto_off_after_minutes, None);
    }

    #[test]
    fn parse_invalid_led_time_disables_auto_off() {
        let c = parse("[led]\nauto_off_after = \"25:99\"\n");
        assert_eq!(c.led.auto_off_after_minutes, None);
    }

    #[test]
    fn parse_devices_full() {
        let text = r#"
[[device]]
match = "WH-XB900N"
kind = "headset"

[[device]]
match = "mx mchncl"
kind = "keyboard"

[[device]]
match = "mx master"
kind = "mouse"
alert_below = 15
"#;
        let c = parse(text);
        assert_eq!(c.devices.len(), 3);
        assert_eq!(c.devices[0].pattern, "wh-xb900n");
        assert_eq!(c.devices[0].kind, DeviceKind::Headset);
        assert_eq!(c.devices[0].alert_below, 30);
        assert_eq!(c.devices[1].kind, DeviceKind::Keyboard);
        assert_eq!(c.devices[1].alert_below, 10);
        assert_eq!(c.devices[2].kind, DeviceKind::Mouse);
        assert_eq!(c.devices[2].alert_below, 15);
    }

    #[test]
    fn parse_no_devices_falls_back_to_primary() {
        let c = parse("[audio]\nprimary = \"FreeBuds\"\n");
        assert_eq!(c.devices.len(), 1);
        assert_eq!(c.devices[0].pattern, "freebuds");
        assert_eq!(c.devices[0].kind, DeviceKind::Headset);
        assert_eq!(c.devices[0].alert_below, 30);
    }

    #[test]
    fn parse_device_without_match_is_dropped() {
        let text = "[[device]]\nkind = \"mouse\"\n\n[[device]]\nmatch = \"x\"\n";
        let c = parse(text);
        assert_eq!(c.devices.len(), 1);
        assert_eq!(c.devices[0].pattern, "x");
    }

    #[test]
    fn parse_device_invalid_kind_defaults_headset() {
        let c = parse("[[device]]\nmatch = \"y\"\nkind = \"toaster\"\n");
        assert_eq!(c.devices[0].kind, DeviceKind::Headset);
        assert_eq!(c.devices[0].alert_below, 30);
    }

    #[test]
    fn parse_device_alert_out_of_range_ignored() {
        let c = parse("[[device]]\nmatch = \"y\"\nkind = \"mouse\"\nalert_below = 120\n");
        assert_eq!(c.devices[0].alert_below, 10);
    }

    #[test]
    fn parse_device_section_does_not_leak_keys() {
        // "match" outside [[device]] creates no slot; an audio key after
        // [[device]] does not leak into the device.
        let text = "match = \"nope\"\n[[device]]\nmatch = \"z\"\n[audio]\nprimary = \"P\"\n";
        let c = parse(text);
        assert_eq!(c.devices.len(), 1);
        assert_eq!(c.devices[0].pattern, "z");
        assert_eq!(c.primary, "P");
    }

    #[test]
    fn default_toml_parses_with_three_devices() {
        let c = parse(DEFAULT_TOML);
        assert_eq!(c.devices.len(), 3);
        assert_eq!(c.devices[0].kind, DeviceKind::Headset);
        assert_eq!(c.devices[1].kind, DeviceKind::Keyboard);
        assert_eq!(c.devices[2].kind, DeviceKind::Mouse);
    }
}
