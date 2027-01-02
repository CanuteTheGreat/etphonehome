//! Application messages and events

use etphonehome_common::{ConnectionState, ConnectionStats, LogEntry, Profile};

/// Application messages
#[derive(Debug, Clone)]
pub enum Message {
    // Navigation
    NavigateTo(View),

    // Connection actions
    Connect,
    /// Connect over the USB cable without a saved profile (same as `etphonehome usb`).
    ConnectUsb,
    Disconnect,
    ToggleAutoReconnect,

    // Profile actions
    SelectProfile(String),
    CreateProfile,
    EditProfile(String),
    DeleteProfile(String),
    /// (original_name, new_profile) -- original_name is Some(..) when editing an
    /// existing profile (None for a brand-new one) and lets the handler detect a
    /// rename so it can remove the old on-disk/in-memory entry instead of leaving
    /// a stale duplicate behind under the old name.
    SaveProfile(Option<String>, Profile),
    CancelProfileEdit,
    Filter(crate::filter::Edit),

    // Profile form updates
    ProfileNameChanged(String),
    ProfileHostChanged(String),
    ProfilePortChanged(String),
    ProfileConnectionTypeChanged(String),
    ProfileDescriptionChanged(String),
    ProfileAddressChanged(String),
    ProfileTokenChanged(String),

    // Find phones on the WiFi network (same as `etphonehome discover-wifi`)
    FindPhones,
    PhonesFound(Result<Vec<FoundPhone>, String>),
    /// Start a new profile from the n-th phone found.
    UsePhone(usize),

    // One edit of a setting from the settings table (key as in config.toml, e.g. "default.interface")
    SettingEdited(String, String),
    /// "Show names for the config file" switch on the settings page.
    ShowConfigNames(bool),

    // State updates from connection service. The live connection is now
    // polled from `ConnectionService` on every Tick; these remain for
    // pushing updates directly.
    #[allow(dead_code)]
    StateChanged(ConnectionState),
    #[allow(dead_code)]
    StatsUpdated(ConnectionStats),
    #[allow(dead_code)]
    LogReceived(LogEntry),

    // Settings
    ClearLogs,

    // Async task results
    ProfilesLoaded(Vec<Profile>),
    ProfileSaved(Result<(), String>),
    /// Every setting of the table, as saved in config.toml.
    AllSettingsLoaded(Vec<(String, String)>),
    /// Result of writing the GUI preferences back to config.toml.
    SettingsSaved(Result<(), String>),
    ProfileDeleted(Result<(), String>),
    ConnectionResult(Result<(), String>),

    // Ticks for periodic updates
    Tick,
}

/// A phone found by mDNS.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundPhone {
    pub name: String,
    pub host: String,
    pub port: u16,
}

/// Application views
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Connection,
    Profiles,
    Logs,
    Settings,
}

impl View {
    /// Human-readable label for a view — not yet wired into any view's
    /// rendering (nav bar/title currently hardcodes labels inline), kept
    /// as the intended single source of truth for when that's cleaned up.
    #[allow(dead_code)]
    pub fn title(&self) -> &'static str {
        match self {
            View::Connection => "Connection",
            View::Profiles => "Profiles",
            View::Logs => "Logs",
            View::Settings => "Settings",
        }
    }
}
