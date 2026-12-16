//! Shared desktop and messaging preferences persisted per user.
//!
//! Stored as simple `key=value` lines at `${XDG_CONFIG_HOME:-~/.config}/handover/settings.conf`
//! with private (`0o600`) permissions. Every field has a safe default when the
//! file is missing or partially written.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

struct CachedSettings {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    settings: DesktopSettings,
}

fn settings_cache() -> &'static Mutex<Option<CachedSettings>> {
    static CACHE: OnceLock<Mutex<Option<CachedSettings>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// User-configurable desktop and messaging preferences shared by `handoverd`,
/// `handover-control`, and `handover-messages`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopSettings {
    /// Automatically download incoming message attachments into local staging.
    pub auto_download_media: bool,
    /// Pause local Linux MPRIS media players during incoming or active phone calls.
    pub auto_pause_media_on_call: bool,
    /// Send desktop notifications when a connected phone reaches low battery or 100%.
    pub battery_alerts: bool,
    /// Battery percentage threshold for low-battery desktop alerts (5..=40).
    pub low_battery_threshold: u8,
    /// Detect OTP / verification codes in notifications and attach a one-click Copy action.
    pub otp_notifications: bool,
    /// Suppress new Handover desktop alerts without stopping synchronization.
    pub focus: bool,
    /// Offer inline reply directly on Google Messages desktop notifications when supported.
    pub inline_reply_messages: bool,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            auto_download_media: true,
            auto_pause_media_on_call: true,
            battery_alerts: true,
            low_battery_threshold: 15,
            focus: false,
            otp_notifications: true,
            inline_reply_messages: true,
        }
    }
}

impl DesktopSettings {
    /// Loads settings from disk, falling back to defaults for any missing keys.
    pub fn load() -> Self {
        let Some(path) = settings_path() else {
            return Self::default();
        };
        if let Ok(meta) = std::fs::metadata(&path) {
            let modified = meta.modified().ok();
            let len = meta.len();
            if let Ok(guard) = settings_cache().lock()
                && let Some(cached) = guard.as_ref()
                && cached.path == path
                && cached.modified == modified
                && cached.len == len
            {
                return cached.settings;
            }
            if let Ok(contents) = std::fs::read_to_string(&path) {
                let parsed = Self::parse(&contents);
                if let Ok(mut guard) = settings_cache().lock() {
                    *guard = Some(CachedSettings {
                        path,
                        modified,
                        len,
                        settings: parsed,
                    });
                }
                return parsed;
            }
        }
        // Migrate legacy messages.conf if present.
        if let Some(legacy) = path.parent().map(|dir| dir.join("messages.conf"))
            && let Ok(contents) = std::fs::read_to_string(legacy)
        {
            return Self::parse(&contents);
        }
        Self::default()
    }

    /// Saves settings atomically with private file permissions.
    pub fn save(&self) -> std::io::Result<()> {
        let path = settings_path().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "config directory unavailable")
        })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = path.with_extension(format!("conf.tmp.{}", std::process::id()));
        std::fs::write(&tmp, self.serialize())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path)?;
        if let Ok(mut guard) = settings_cache().lock() {
            *guard = None;
        }
        Ok(())
    }

    pub fn parse(contents: &str) -> Self {
        let mut settings = Self::default();
        for line in contents.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, value)) = trimmed.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "auto_download_media" => settings.auto_download_media = parse_bool(value, true),
                "auto_pause_media_on_call" => {
                    settings.auto_pause_media_on_call = parse_bool(value, true);
                }
                "battery_alerts" => settings.battery_alerts = parse_bool(value, true),
                "low_battery_threshold" => {
                    if let Ok(parsed) = value.parse::<u8>() {
                        settings.low_battery_threshold = parsed.clamp(5, 40);
                    }
                }
                "focus" => settings.focus = parse_bool(value, false),
                "otp_notifications" => settings.otp_notifications = parse_bool(value, true),
                "inline_reply_messages" => {
                    settings.inline_reply_messages = parse_bool(value, true);
                }
                _ => {}
            }
        }
        settings
    }

    pub fn serialize(&self) -> String {
        format!(
            "auto_download_media={}\n\
             auto_pause_media_on_call={}\n\
             battery_alerts={}\n\
             low_battery_threshold={}\n\
             focus={}\n\
             otp_notifications={}\n\
             inline_reply_messages={}\n",
            self.auto_download_media,
            self.auto_pause_media_on_call,
            self.battery_alerts,
            self.low_battery_threshold.clamp(5, 40),
            self.focus,
            self.otp_notifications,
            self.inline_reply_messages,
        )
    }
}

fn parse_bool(value: &str, default: bool) -> bool {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        _ => default,
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    if !base.is_absolute() {
        return None;
    }
    Some(base.join("handover").join("settings.conf"))
}

#[cfg(test)]
mod tests {
    use super::DesktopSettings;

    #[test]
    fn round_trips_and_clamps_settings() {
        let input = DesktopSettings {
            auto_download_media: false,
            auto_pause_media_on_call: false,
            battery_alerts: true,
            low_battery_threshold: 25,
            focus: true,
            otp_notifications: false,
            inline_reply_messages: true,
        };
        let parsed = DesktopSettings::parse(&input.serialize());
        assert_eq!(parsed, input);

        let clamped = DesktopSettings::parse("low_battery_threshold=99\n");
        assert_eq!(clamped.low_battery_threshold, 40);
        let clamped_low = DesktopSettings::parse("low_battery_threshold=1\n");
        assert_eq!(clamped_low.low_battery_threshold, 5);
    }
}
