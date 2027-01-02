//! Main application state and logic

use std::time::Duration;

use iced::widget::{button, column, container, row, space, text};
use iced::{Element, Length, Subscription, Task, Theme};

use etphonehome_common::config::{self, SETTINGS};
use etphonehome_common::runner::{self, RetryPolicy};
use etphonehome_common::{
    Config, ConnectionService, ConnectionState, ConnectionStats, ConnectionType, FilterConfig,
    LogEntry, LogLevel, Profile,
};
use tokio::sync::{broadcast, watch};

use crate::message::{FoundPhone, Message, View};
use crate::views;

/// Main application state
pub struct EtPhoneHomeApp {
    /// Current view
    current_view: View,

    /// Connection service
    connection_service: ConnectionService,

    /// Current connection state
    connection_state: ConnectionState,

    /// Current statistics
    stats: ConnectionStats,

    /// Log entries
    logs: Vec<LogEntry>,

    /// Available profiles
    profiles: Vec<Profile>,

    /// Currently selected profile name
    selected_profile: Option<String>,

    /// Auto-reconnect enabled
    auto_reconnect: bool,

    /// Dark mode enabled
    dark_mode: bool,

    /// Profile being edited (for create/edit form)
    editing_profile: Option<ProfileForm>,

    /// Stops the running connection task (Disconnect button).
    shutdown: Option<watch::Sender<bool>>,

    /// Log events published by the connection task.
    log_rx: broadcast::Receiver<LogEntry>,

    /// Every setting of `config::SETTINGS` as text (what the settings form shows;
    /// a value that is not allowed stays here as typed and is not saved).
    settings: Vec<(String, String)>,
    settings_error: Option<String>,

    /// Settings page: also show the key of each setting as in config.toml.
    show_config_names: bool,

    /// Phones found on the WiFi network.
    discovering: bool,
    found: Vec<FoundPhone>,
    discover_note: Option<String>,
}

/// One line of the settings form, built from `config::SETTINGS`.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingRow {
    pub key: String,
    pub section: &'static str,
    pub text: &'static str,
    pub allowed: &'static str,
    pub value: String,
    pub is_bool: bool,
}

/// Profile edit form state
#[derive(Debug, Clone, Default)]
pub struct ProfileForm {
    pub name: String,
    pub host: String,
    pub port: String,
    pub connection_type: String,
    pub description: String,
    pub address: String,
    /// The pairing token the phone app shows (WiFi, Bluetooth). Kept per profile.
    pub token: String,
    pub is_new: bool,
    /// The profile's name at the time the form was opened, if editing an existing
    /// profile (None for a brand-new one). Needed because `name` itself is freely
    /// editable in the form -- without tracking the pre-edit name separately, saving
    /// a renamed profile would upsert a new entry under the new name while leaving
    /// the old-named entry behind as an orphaned duplicate, both in memory and in
    /// config.toml.
    pub original_name: Option<String>,
    pub filter: FilterConfig,
    /// The rule the last Delete took out, for "Undo".
    pub filter_undo: crate::filter::UndoSlot,
}

impl ProfileForm {
    pub fn new() -> Self {
        Self {
            name: String::new(),
            host: "192.168.1.1".to_string(),
            port: "8888".to_string(),
            connection_type: "wifi".to_string(),
            description: String::new(),
            address: String::new(),
            token: String::new(),
            is_new: true,
            original_name: None,
            filter: FilterConfig::default(),
            filter_undo: None,
        }
    }

    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            name: profile.name.clone(),
            host: profile
                .host
                .clone()
                .unwrap_or_else(|| "192.168.1.1".to_string()),
            port: profile
                .port
                .map(|p| p.to_string())
                .unwrap_or_else(|| "8888".to_string()),
            connection_type: format!("{:?}", profile.connection_type).to_lowercase(),
            description: profile.description.clone().unwrap_or_default(),
            address: profile.address.clone().unwrap_or_default(),
            token: String::new(),
            is_new: false,
            original_name: Some(profile.name.clone()),
            filter: profile.filter.clone(),
            filter_undo: None,
        }
    }
}

impl EtPhoneHomeApp {
    pub fn new() -> (Self, Task<Message>) {
        let connection_service = ConnectionService::new();
        let log_rx = connection_service.subscribe_logs();

        let app = Self {
            current_view: View::Connection,
            connection_service,
            connection_state: ConnectionState::Disconnected,
            stats: ConnectionStats::default(),
            logs: Vec::new(),
            profiles: Vec::new(),
            selected_profile: None,
            auto_reconnect: true,
            dark_mode: false,
            editing_profile: None,
            shutdown: None,
            log_rx,
            settings: default_settings_text(),
            settings_error: None,
            show_config_names: false,
            discovering: false,
            found: Vec::new(),
            discover_note: None,
        };

        // Load profiles and the saved GUI preferences on startup
        let load_profiles = Task::perform(
            async { load_profiles_from_config().await },
            Message::ProfilesLoaded,
        );
        let load_settings = Task::perform(
            async { load_all_settings_from_config().await },
            Message::AllSettingsLoaded,
        );

        (app, Task::batch([load_profiles, load_settings]))
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            // Navigation
            Message::NavigateTo(view) => {
                self.current_view = view;
                Task::none()
            }

            // Connection actions
            Message::Connect => {
                // The Connect button used to only set the label to
                // "Connecting" -- nothing ever opened a connection. It now
                // runs the same session runner the CLI uses, reporting state
                // and stats through `connection_service`.
                let Some(profile) = self
                    .selected_profile
                    .as_ref()
                    .and_then(|n| self.profiles.iter().find(|p| &p.name == n))
                    .cloned()
                else {
                    return Task::none();
                };
                self.start_session(profile)
            }

            Message::ConnectUsb => {
                // Like `etphonehome usb`: no saved profile needed (not saved either).
                self.start_session(Profile {
                    name: "USB".to_string(),
                    connection_type: ConnectionType::Usb,
                    description: None,
                    port: Some(8888),
                    host: None,
                    address: None,
                    token: None,
                    filter: FilterConfig::default(),
                })
            }

            Message::FindPhones => {
                if self.discovering {
                    return Task::none();
                }
                self.discovering = true;
                self.found.clear();
                self.discover_note = Some("Looking for phones on the WiFi network...".into());
                Task::perform(
                    async {
                        runner::discover_mdns(Duration::from_secs(5))
                            .await
                            .map(|v| {
                                v.into_iter()
                                    .filter_map(|d| {
                                        d.addresses.first().map(|a| FoundPhone {
                                            name: d.name.clone(),
                                            host: a.to_string(),
                                            port: d.port,
                                        })
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .map_err(|e| format!("{:#}", e))
                    },
                    Message::PhonesFound,
                )
            }

            Message::PhonesFound(result) => {
                self.discovering = false;
                match result {
                    Ok(v) if v.is_empty() => {
                        self.discover_note = Some(
                            "No phone found. Check that the phone is on the same WiFi, the app is tethering in WiFi mode and the firewall allows mDNS (UDP 5353)."
                                .into(),
                        );
                    }
                    Ok(v) => {
                        self.discover_note = Some(format!("Found {} phone(s):", v.len()));
                        self.found = v;
                    }
                    Err(e) => self.discover_note = Some(format!("Search failed: {e}")),
                }
                Task::none()
            }

            Message::UsePhone(i) => {
                if let Some(f) = self.found.get(i) {
                    let mut form = ProfileForm::new();
                    form.name = f
                        .name
                        .chars()
                        .map(|c| {
                            if c.is_alphanumeric() || c == '-' {
                                c
                            } else {
                                '-'
                            }
                        })
                        .collect();
                    form.host = f.host.clone();
                    form.port = f.port.to_string();
                    self.editing_profile = Some(form);
                }
                Task::none()
            }

            Message::ShowConfigNames(on) => {
                self.show_config_names = on;
                Task::none()
            }
            Message::SettingEdited(key, value) => {
                let mut scratch = Config::default();
                match config::set_setting(&mut scratch, &key, &value) {
                    Err(e) => {
                        self.settings_error = Some(e.to_string());
                        self.set_setting_text(&key, value);
                        Task::none()
                    }
                    Ok(()) => {
                        self.settings_error = None;
                        let clean = config::get_setting(&scratch, &key).unwrap_or(value);
                        self.set_setting_text(&key, clean.clone());
                        match key.as_str() {
                            "default.auto_reconnect" => {
                                self.auto_reconnect = clean == "true";
                                self.connection_service
                                    .set_auto_reconnect(self.auto_reconnect);
                            }
                            "gui.dark_mode" => self.dark_mode = clean == "true",
                            _ => {}
                        }
                        Task::perform(store_setting(key, clean), Message::SettingsSaved)
                    }
                }
            }

            Message::AllSettingsLoaded(values) => {
                for (k, v) in values {
                    if k == "default.auto_reconnect" {
                        self.auto_reconnect = v == "true";
                        self.connection_service
                            .set_auto_reconnect(self.auto_reconnect);
                    }
                    if k == "gui.dark_mode" {
                        self.dark_mode = v == "true";
                    }
                    self.set_setting_text(&k, v);
                }
                Task::none()
            }

            Message::Disconnect => {
                if let Some(tx) = self.shutdown.take() {
                    let _ = tx.send(true);
                }
                self.connection_state = ConnectionState::Disconnected;
                self.connection_service
                    .set_state(ConnectionState::Disconnected);
                self.stats = ConnectionStats::default();
                log::info!("Disconnected");
                Task::none()
            }

            Message::ToggleAutoReconnect => {
                let v = (!self.auto_reconnect).to_string();
                self.update(Message::SettingEdited("default.auto_reconnect".into(), v))
            }

            // Profile selection
            Message::SelectProfile(name) => {
                self.selected_profile = Some(name);
                Task::none()
            }

            Message::CreateProfile => {
                self.editing_profile = Some(ProfileForm::new());
                Task::none()
            }

            Message::EditProfile(name) => {
                if let Some(profile) = self.profiles.iter().find(|p| p.name == name) {
                    self.editing_profile = Some(ProfileForm::from_profile(profile));
                }
                Task::none()
            }

            Message::DeleteProfile(name) => {
                self.profiles.retain(|p| p.name != name);
                if self.selected_profile.as_ref() == Some(&name) {
                    self.selected_profile = self.profiles.first().map(|p| p.name.clone());
                }
                // Persist the removal to disk immediately. Without this, deleting a
                // profile only mutated the in-memory `self.profiles` list -- the next
                // app restart reloads straight from config.toml via
                // `load_profiles_from_config()`, which still has the "deleted" profile
                // on it, silently undoing the deletion.
                Task::perform(delete_profile_from_config(name), Message::ProfileDeleted)
            }

            Message::Filter(edit) => {
                if let Some(form) = &mut self.editing_profile {
                    crate::filter::apply_with_undo(&mut form.filter, &mut form.filter_undo, edit);
                }
                Task::none()
            }
            Message::SaveProfile(original_name, mut profile) => {
                if profile.filter.wire_problem().is_some() {
                    return Task::none();
                }
                let submitted = profile.clone();
                if profile.token.is_none() && profile.connection_type != ConnectionType::Usb {
                    profile.token = self
                        .profiles
                        .iter()
                        .find(|p| Some(&p.name) == original_name.as_ref())
                        .and_then(|p| p.token.clone());
                }
                // If this is a rename (editing an existing profile whose name field was
                // changed), drop the stale entry under the old name first -- otherwise
                // upserting under the new name leaves the old-named profile behind as an
                // orphaned duplicate instead of actually renaming it.
                if let Some(old_name) = &original_name {
                    if old_name != &profile.name {
                        self.profiles.retain(|p| &p.name != old_name);
                        if self.selected_profile.as_ref() == Some(old_name) {
                            self.selected_profile = Some(profile.name.clone());
                        }
                    }
                }

                // Update or add profile
                if let Some(pos) = self.profiles.iter().position(|p| p.name == profile.name) {
                    self.profiles[pos] = profile.clone();
                } else {
                    self.profiles.push(profile.clone());
                }
                self.editing_profile = None;
                if self.selected_profile.is_none() {
                    self.selected_profile = Some(profile.name.clone());
                }
                // Persist to disk. Same bug as DeleteProfile above: creating/editing a
                // profile here previously only updated in-memory state, never writing
                // it to config.toml, so any profile created or edited in the GUI was
                // silently lost the moment the app restarted.
                Task::perform(
                    save_profile_to_config(original_name, submitted),
                    Message::ProfileSaved,
                )
            }

            Message::CancelProfileEdit => {
                self.editing_profile = None;
                Task::none()
            }

            // Profile form updates
            Message::ProfileNameChanged(name) => {
                if let Some(form) = &mut self.editing_profile {
                    form.name = name;
                }
                Task::none()
            }

            Message::ProfileHostChanged(host) => {
                if let Some(form) = &mut self.editing_profile {
                    form.host = host;
                }
                Task::none()
            }

            Message::ProfilePortChanged(port) => {
                if let Some(form) = &mut self.editing_profile {
                    form.port = port;
                }
                Task::none()
            }

            Message::ProfileConnectionTypeChanged(conn_type) => {
                if let Some(form) = &mut self.editing_profile {
                    form.connection_type = conn_type;
                }
                Task::none()
            }

            Message::ProfileDescriptionChanged(desc) => {
                if let Some(form) = &mut self.editing_profile {
                    form.description = desc;
                }
                Task::none()
            }

            Message::ProfileAddressChanged(addr) => {
                if let Some(form) = &mut self.editing_profile {
                    form.address = addr;
                }
                Task::none()
            }

            Message::ProfileTokenChanged(token) => {
                if let Some(form) = &mut self.editing_profile {
                    form.token = token;
                }
                Task::none()
            }

            // State updates
            Message::StateChanged(state) => {
                self.connection_state = state;
                Task::none()
            }

            Message::StatsUpdated(stats) => {
                self.stats = stats;
                Task::none()
            }

            Message::LogReceived(entry) => {
                self.logs.push(entry);
                // Keep last 1000 log entries
                if self.logs.len() > 1000 {
                    self.logs.remove(0);
                }
                Task::none()
            }

            // Settings
            Message::SettingsSaved(result) => {
                if let Err(e) = result {
                    log::error!("Failed to save settings to config file: {}", e);
                }
                Task::none()
            }

            Message::ClearLogs => {
                self.logs.clear();
                Task::none()
            }

            // Async results
            Message::ProfilesLoaded(profiles) => {
                self.profiles = profiles;
                self.selected_profile = self.profiles.first().map(|p| p.name.clone());
                Task::none()
            }

            Message::ProfileSaved(result) => {
                if let Err(e) = result {
                    log::error!("Failed to save profile to config file: {}", e);
                }
                Task::none()
            }

            Message::ProfileDeleted(result) => {
                if let Err(e) = result {
                    log::error!("Failed to delete profile from config file: {}", e);
                }
                Task::none()
            }

            Message::ConnectionResult(result) => {
                self.shutdown = None;
                match result {
                    Ok(()) => self.connection_state = ConnectionState::Disconnected,
                    Err(message) => {
                        log::error!("Connection failed: {}", message);
                        self.connection_service
                            .log(LogLevel::Error, message.clone());
                        self.connection_state = ConnectionState::Error { message };
                    }
                }
                Task::none()
            }

            // Periodic tick: pull live state/stats/logs from the connection task.
            Message::Tick => {
                if self.shutdown.is_some() {
                    self.connection_state = self.connection_service.state();
                    self.stats = self.connection_service.stats();
                }
                loop {
                    match self.log_rx.try_recv() {
                        Ok(entry) => {
                            self.logs.push(entry);
                        }
                        Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
                if self.logs.len() > 1000 {
                    let excess = self.logs.len() - 1000;
                    self.logs.drain(..excess);
                }
                if let ConnectionState::Connected { started_at, .. } = &self.connection_state {
                    if self.stats.uptime_seconds == 0 {
                        self.stats.uptime_seconds = started_at.elapsed().as_secs() as u32;
                    }
                }
                Task::none()
            }
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let sidebar = self.view_sidebar();
        let content = match self.current_view {
            View::Connection => views::connection::view(self),
            View::Profiles => views::profiles::view(self),
            View::Logs => views::logs::view(self),
            View::Settings => views::settings::view(self),
        };

        let main_content = row![
            sidebar,
            container(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(20)
        ];

        container(main_content)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        // Tick every second for stats updates
        iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick)
    }

    /// Run a session for `profile` with the same runner the CLI uses.
    fn start_session(&mut self, profile: Profile) -> Task<Message> {
        if self.shutdown.is_some() {
            return Task::none();
        }
        log::info!("Connecting to profile: {}", profile.name);
        let (tx, rx) = runner::shutdown_channel();
        self.shutdown = Some(tx);
        self.connection_state = ConnectionState::Connecting {
            profile: profile.clone(),
            attempt: 1,
        };
        self.connection_service
            .set_state(self.connection_state.clone());
        let svc = self.connection_service.clone();
        let auto = self.auto_reconnect;
        Task::perform(
            async move {
                let config = Config::load_or_default().map_err(|e| format!("{:#}", e))?;
                let policy = RetryPolicy {
                    reconnect: auto,
                    max_retries: config.default.max_retries,
                };
                let iface = config.default.interface.clone();
                runner::connect_profile(&config, &profile, &iface, policy, rx, Some(svc))
                    .await
                    .map_err(|e| format!("{:#}", e))
            },
            Message::ConnectionResult,
        )
    }

    fn set_setting_text(&mut self, key: &str, value: String) {
        match self.settings.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => self.settings.push((key.to_string(), value)),
        }
    }

    /// The rows of the settings form: one per entry of `config::SETTINGS`.
    pub fn setting_rows(&self) -> Vec<SettingRow> {
        SETTINGS
            .iter()
            .map(|s| SettingRow {
                key: s.key(),
                section: s.section,
                text: s.text,
                allowed: s.allowed,
                value: self
                    .settings
                    .iter()
                    .find(|(k, _)| *k == s.key())
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| s.default.to_string()),
                is_bool: matches!(s.kind, config::Kind::Bool),
            })
            .collect()
    }

    pub fn show_config_names(&self) -> bool {
        self.show_config_names
    }

    pub fn settings_error(&self) -> Option<&str> {
        self.settings_error.as_deref()
    }

    pub fn discovering(&self) -> bool {
        self.discovering
    }

    pub fn found(&self) -> &[FoundPhone] {
        &self.found
    }

    pub fn discover_note(&self) -> Option<&str> {
        self.discover_note.as_deref()
    }

    pub fn theme(&self) -> Theme {
        if self.dark_mode {
            Theme::Dark
        } else {
            Theme::Light
        }
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let current = self.current_view;

        let nav_button = |label: &'static str, view: View| -> Element<Message> {
            let is_active = view == current;
            button(text(label))
                .width(Length::Fill)
                .padding(10)
                .style(crate::style::nav_button(is_active))
                .on_press(Message::NavigateTo(view))
                .into()
        };

        let nav_items = column![
            nav_button("Connection", View::Connection),
            nav_button("Profiles", View::Profiles),
            nav_button("Logs", View::Logs),
            nav_button("Settings", View::Settings),
        ]
        .spacing(5);

        let status_text = match &self.connection_state {
            ConnectionState::Connected { .. } => "Connected",
            ConnectionState::Connecting { .. } => "Connecting...",
            ConnectionState::Reconnecting { .. } => "Reconnecting...",
            ConnectionState::Error { .. } => "Error",
            ConnectionState::Disconnected => "Disconnected",
        };

        let status_color = match &self.connection_state {
            ConnectionState::Connected { .. } => iced::Color::from_rgb(0.2, 0.8, 0.3),
            ConnectionState::Error { .. } => iced::Color::from_rgb(0.9, 0.2, 0.2),
            ConnectionState::Connecting { .. } | ConnectionState::Reconnecting { .. } => {
                iced::Color::from_rgb(0.9, 0.7, 0.1)
            }
            ConnectionState::Disconnected => self.theme().palette().text,
        };

        let status_indicator = text(status_text).color(status_color);

        let sidebar_content = column![
            text("ET Phone Home").size(20),
            space::horizontal(),
            nav_items,
            space::horizontal(),
            status_indicator,
        ]
        .spacing(10)
        .padding(10)
        .width(Length::Fixed(180.0));

        container(sidebar_content)
            .height(Length::Fill)
            .style(container::rounded_box)
            .into()
    }

    // Public getters for views
    pub fn connection_state(&self) -> &ConnectionState {
        &self.connection_state
    }

    pub fn stats(&self) -> &ConnectionStats {
        &self.stats
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    pub fn selected_profile(&self) -> Option<&String> {
        self.selected_profile.as_ref()
    }

    pub fn auto_reconnect(&self) -> bool {
        self.auto_reconnect
    }

    pub fn logs(&self) -> &[LogEntry] {
        &self.logs
    }

    #[cfg(test)]
    pub fn dark_mode(&self) -> bool {
        self.dark_mode
    }

    pub fn editing_profile(&self) -> Option<&ProfileForm> {
        self.editing_profile.as_ref()
    }
}

/// Persist a created/edited profile to the on-disk config file.
///
/// Loads the current config (or defaults if none exists yet), upserts the
/// given profile into it, and writes it back out. Runs on a blocking thread
/// since `Config::load`/`Config::save` do synchronous file I/O.
///
/// `original_name` is the profile's name before this edit (None for a brand-new
/// profile). When it differs from `profile.name` this is a rename: the old-named
/// entry is removed first so the rename doesn't leave a duplicate profile behind
/// under the stale name in config.toml.
async fn save_profile_to_config(
    original_name: Option<String>,
    profile: Profile,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let path = Config::default_path().map_err(|e| e.to_string())?;
        crate::profile_save::save(&path, original_name.as_deref(), &profile)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Persist a profile deletion to the on-disk config file.
async fn delete_profile_from_config(name: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let mut config = Config::load_or_default().map_err(|e| e.to_string())?;
        config.remove_profile(&name);
        let path = Config::default_path().map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        config.save(&path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Every setting of the table as text, from the built-in defaults.
fn default_settings_text() -> Vec<(String, String)> {
    let d = Config::default();
    SETTINGS
        .iter()
        .map(|s| {
            (
                s.key(),
                config::get_setting(&d, &s.key()).unwrap_or_default(),
            )
        })
        .collect()
}

/// Saved values of every setting; the defaults when there is no readable config.
async fn load_all_settings_from_config() -> Vec<(String, String)> {
    tokio::task::spawn_blocking(|| {
        let c = match Config::load_or_default() {
            Ok(c) => c,
            Err(e) => {
                log::warn!("Failed to load config: {}", e);
                Config::default()
            }
        };
        SETTINGS
            .iter()
            .map(|s| {
                (
                    s.key(),
                    config::get_setting(&c, &s.key()).unwrap_or_default(),
                )
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Save one setting in the default config file.
async fn store_setting(key: String, value: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let path = Config::default_path().map_err(|e| e.to_string())?;
        store_setting_at(&path, &key, &value)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Change one setting in the config file at `path`, keeping profiles, tokens and every
/// other setting as they are (creates the file if missing).
fn store_setting_at(path: &std::path::Path, key: &str, value: &str) -> Result<(), String> {
    let mut config = if path.exists() {
        Config::load(path).map_err(|e| format!("{:#}", e))?
    } else {
        Config::default()
    };
    config::set_setting(&mut config, key, value).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    config.save(path).map_err(|e| format!("{:#}", e))
}

/// Auto-reconnect and dark mode only (kept for the round-trip test).
#[cfg(test)]
fn store_gui_settings(
    path: &std::path::Path,
    auto_reconnect: bool,
    dark_mode: bool,
) -> Result<(), String> {
    store_setting_at(path, "default.auto_reconnect", &auto_reconnect.to_string())?;
    store_setting_at(path, "gui.dark_mode", &dark_mode.to_string())
}

/// Load profiles from config file
async fn load_profiles_from_config() -> Vec<Profile> {
    match Config::load_or_default() {
        Ok(config) => config.profiles,
        Err(e) => {
            log::warn!("Failed to load config: {}", e);
            // Return a default profile
            vec![Profile {
                name: "Default".to_string(),
                connection_type: ConnectionType::Usb,
                description: Some("Default USB connection".to_string()),
                port: Some(8888),
                host: None,
                address: None,
                token: None,
                filter: FilterConfig::default(),
            }]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with(profiles: Vec<Profile>) -> EtPhoneHomeApp {
        let (mut app, _) = EtPhoneHomeApp::new();
        let _ = app.update(Message::ProfilesLoaded(profiles));
        app
    }

    fn wifi(name: &str) -> Profile {
        Profile {
            name: name.into(),
            connection_type: ConnectionType::Wifi,
            description: None,
            port: Some(8888),
            host: Some("192.168.1.10".into()),
            address: None,
            token: None,
            filter: FilterConfig::default(),
        }
    }

    #[test]
    fn new_profile_form_defaults_to_the_app_port() {
        // The form used to default to 8765 while the Android app listens on
        // 8888, so every GUI-created profile pointed at the wrong port.
        assert_eq!(ProfileForm::new().port, "8888");
        let mut p = wifi("x");
        p.port = None;
        assert_eq!(ProfileForm::from_profile(&p).port, "8888");
    }

    #[test]
    fn rename_replaces_instead_of_duplicating() {
        let mut app = app_with(vec![wifi("a"), wifi("b")]);
        assert_eq!(app.selected_profile().map(String::as_str), Some("a"));
        let mut renamed = wifi("a2");
        renamed.filter.enabled = true;
        let _ = app.update(Message::SaveProfile(Some("a".into()), renamed));
        let names: Vec<_> = app.profiles().iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, vec!["b".to_string(), "a2".to_string()]);
        assert_eq!(app.selected_profile().map(String::as_str), Some("a2"));
        assert!(app.profiles()[1].filter.enabled);
    }

    #[test]
    fn invalid_filter_keeps_editor_open_and_saved_profile_unchanged() {
        use crate::filter::{Edit::*, Field};
        let mut phone = wifi("f");
        phone.token = Some("SECRET_SENTINEL".into());
        let mut app = app_with(vec![phone]);
        let _ = app.update(Message::EditProfile("f".into()));
        for edit in [
            Toggle,
            Add,
            Rule(0, Field::Enabled),
            Rule(0, Field::Destination("bad".into())),
        ] {
            let _ = app.update(Message::Filter(edit));
        }
        let form = app.editing_profile().unwrap();
        let _view = crate::views::profiles::view(&app);
        let save = Message::SaveProfile(
            form.original_name.clone(),
            crate::views::profiles::form_to_profile(form),
        );
        assert!(!format!("{save:?}").contains("SECRET_SENTINEL"));
        drop(_view);
        let _ = app.update(save);
        assert!(app.editing_profile().is_some());
        assert!(app.profiles()[0].filter.rules.is_empty());
    }

    #[test]
    fn edit_form_carries_filter_through() {
        let mut p = wifi("f");
        p.filter.enabled = true;
        let mut app = app_with(vec![p]);
        let _ = app.update(Message::EditProfile("f".into()));
        assert!(app.editing_profile().unwrap().filter.enabled);
        let _ = app.update(Message::CancelProfileEdit);
        assert!(app.editing_profile().is_none());
    }

    #[test]
    fn deleting_selected_profile_moves_selection() {
        let mut app = app_with(vec![wifi("a"), wifi("b")]);
        let _ = app.update(Message::DeleteProfile("a".into()));
        assert_eq!(app.profiles().len(), 1);
        assert_eq!(app.selected_profile().map(String::as_str), Some("b"));
    }

    #[test]
    fn connect_starts_a_session_and_disconnect_stops_it() {
        let mut app = app_with(vec![wifi("a")]);
        let _task = app.update(Message::Connect);
        assert!(matches!(
            app.connection_state(),
            ConnectionState::Connecting { .. }
        ));
        assert!(
            app.shutdown.is_some(),
            "Connect must start a connection task"
        );
        let mut rx = app.shutdown.as_ref().unwrap().subscribe();
        // A second click while connecting is ignored.
        let _ = app.update(Message::Connect);
        let _ = app.update(Message::Disconnect);
        assert!(matches!(
            app.connection_state(),
            ConnectionState::Disconnected
        ));
        assert!(*rx.borrow_and_update(), "Disconnect must signal the task");
        assert!(app.shutdown.is_none());
    }

    #[test]
    fn connection_failure_is_shown_and_logged() {
        let mut app = app_with(vec![wifi("a")]);
        let _ = app.update(Message::Connect);
        let _ = app.update(Message::ConnectionResult(Err("connection refused".into())));
        match app.connection_state() {
            ConnectionState::Error { message } => assert!(message.contains("refused")),
            s => panic!("{:?}", s),
        }
        let _ = app.update(Message::Tick);
        assert!(app.logs().iter().any(|l| l.message.contains("refused")));
    }

    #[test]
    fn tick_pulls_live_state_and_stats_from_the_service() {
        let mut app = app_with(vec![wifi("a")]);
        let _ = app.update(Message::Connect);
        app.connection_service
            .set_state(ConnectionState::Connected {
                profile: wifi("a"),
                started_at: std::time::Instant::now(),
            });
        app.connection_service.update_stats(ConnectionStats {
            bytes_received: 1234,
            packets_received: 3,
            ..Default::default()
        });
        app.connection_service.log_info("tunnel up");
        let _ = app.update(Message::Tick);
        assert!(matches!(
            app.connection_state(),
            ConnectionState::Connected { .. }
        ));
        assert_eq!(app.stats().bytes_received, 1234);
        assert!(app.logs().iter().any(|l| l.message == "tunnel up"));
    }

    #[test]
    fn toggles() {
        let mut app = app_with(vec![]);
        assert!(app.auto_reconnect());
        let _ = app.update(Message::ToggleAutoReconnect);
        assert!(!app.auto_reconnect());
        assert!(!app.dark_mode());
        let _ = app.update(Message::SettingEdited(
            "gui.dark_mode".into(),
            "true".into(),
        ));
        assert!(app.dark_mode());
        let _ = app.update(Message::NavigateTo(View::Logs));
        let _ = app.update(Message::ClearLogs);
        assert!(app.logs().is_empty());
    }

    #[test]
    fn saved_settings_are_applied_at_startup() {
        let mut app = app_with(vec![]);
        let _ = app.update(Message::AllSettingsLoaded(vec![
            ("default.auto_reconnect".into(), "false".into()),
            ("gui.dark_mode".into(), "true".into()),
            ("default.interface".into(), "tun5".into()),
        ]));
        let rows = app.setting_rows();
        let iface = rows.iter().find(|r| r.key == "default.interface").unwrap();
        assert_eq!(iface.value, "tun5");
        assert!(!app.auto_reconnect());
        assert!(app.dark_mode());
        assert!(matches!(app.theme(), Theme::Dark));
    }

    #[test]
    fn gui_settings_round_trip_through_config_toml_without_touching_profiles() {
        let dir = std::env::temp_dir().join(format!("etph-gui-settings-{}", std::process::id()));
        let path = dir.join("nested").join("config.toml");
        let _ = std::fs::remove_dir_all(&dir);

        // No file yet: created with just the preferences.
        store_gui_settings(&path, false, true).unwrap();
        let c = Config::load(&path).unwrap();
        assert!(!c.default.auto_reconnect);
        assert!(c.gui.dark_mode);

        // An existing profile survives a later preference change.
        let mut c = Config::load(&path).unwrap();
        c.upsert_profile(wifi("home"));
        c.save(&path).unwrap();
        store_gui_settings(&path, true, false).unwrap();
        let c = Config::load(&path).unwrap();
        assert!(c.default.auto_reconnect);
        assert!(!c.gui.dark_mode);
        assert_eq!(c.list_profiles(), vec!["home".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_settings_form_has_one_row_per_entry_of_the_settings_table() {
        // The form, `etphonehome config get`, config.example.toml and the docs all come
        // from config::SETTINGS: a setting added there shows up here by itself.
        let app = app_with(vec![]);
        let rows = app.setting_rows();
        let keys: Vec<String> = rows.iter().map(|r| r.key.clone()).collect();
        let table: Vec<String> = SETTINGS.iter().map(|s| s.key()).collect();
        assert_eq!(keys, table);
        for (row, s) in rows.iter().zip(SETTINGS) {
            assert_eq!(
                row.value, s.default,
                "{}: the form starts at the default",
                row.key
            );
            assert_eq!(row.text, s.text);
            assert_eq!(row.allowed, s.allowed);
        }
    }

    #[test]
    fn a_setting_that_is_not_allowed_is_shown_as_typed_but_not_saved() {
        let mut app = app_with(vec![]);
        let _ = app.update(Message::SettingEdited(
            "advanced.timeout".into(),
            "9999".into(),
        ));
        assert!(app.settings_error().unwrap().contains("advanced.timeout"));
        let _ = app.update(Message::SettingEdited(
            "advanced.timeout".into(),
            "45".into(),
        ));
        assert!(app.settings_error().is_none());
        let rows = app.setting_rows();
        assert_eq!(
            rows.iter()
                .find(|r| r.key == "advanced.timeout")
                .unwrap()
                .value,
            "45"
        );
        // TLS is a switch of the form now (it was only readable from the file).
        let _ = app.update(Message::SettingEdited(
            "auth.tls_enabled".into(),
            "off".into(),
        ));
        let rows = app.setting_rows();
        assert_eq!(
            rows.iter()
                .find(|r| r.key == "auth.tls_enabled")
                .unwrap()
                .value,
            "false"
        );
    }

    #[test]
    fn the_token_goes_through_the_form_into_the_profile() {
        // A profile made in the GUI had no way to carry the pairing token, so the
        // phone refused every connection.
        let mut app = app_with(vec![]);
        let _ = app.update(Message::CreateProfile);
        let _ = app.update(Message::ProfileNameChanged("phone".into()));
        let _ = app.update(Message::ProfileTokenChanged("  AbC123XyZ4567890 ".into()));
        let form = app.editing_profile().unwrap().clone();
        let p = crate::views::profiles::form_to_profile(&form);
        assert_eq!(p.token.as_deref(), Some("AbC123XyZ4567890"));
        // Saved tokens never enter the edit form.
        let again = ProfileForm::from_profile(&p);
        assert!(again.token.is_empty());
        let mut usb = again;
        usb.connection_type = "usb".into();
        assert_eq!(crate::views::profiles::form_to_profile(&usb).token, None);
    }

    #[test]
    fn usb_connects_without_a_saved_profile() {
        let mut app = app_with(vec![]);
        let _task = app.update(Message::ConnectUsb);
        assert!(app.shutdown.is_some());
        match app.connection_state() {
            ConnectionState::Connecting { profile, .. } => {
                assert_eq!(profile.connection_type, ConnectionType::Usb);
                assert_eq!(profile.name, "USB");
            }
            s => panic!("{:?}", s),
        }
        assert!(app.profiles().is_empty(), "nothing is saved");
    }

    #[test]
    fn found_phones_become_a_new_profile_form() {
        let mut app = app_with(vec![]);
        let _ = app.update(Message::FindPhones);
        assert!(app.discovering());
        let phone = FoundPhone {
            name: "Pixel 8._etph".into(),
            host: "192.168.1.77".into(),
            port: 9000,
        };
        let _ = app.update(Message::PhonesFound(Ok(vec![phone])));
        assert!(!app.discovering());
        assert_eq!(app.found().len(), 1);
        let _ = app.update(Message::UsePhone(0));
        let f = app.editing_profile().unwrap();
        assert_eq!((f.host.as_str(), f.port.as_str()), ("192.168.1.77", "9000"));
        assert_eq!(f.name, "Pixel-8--etph");
        let _ = app.update(Message::PhonesFound(Ok(vec![])));
        assert!(app.discover_note().unwrap().contains("No phone found"));
    }
}
