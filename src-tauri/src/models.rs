use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum StudioMode {
    AudioOnly,
    AudioVideo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSettings {
    pub name: String,
    pub mode: StudioMode,
    pub frame_rate: u32,
    pub resolution: String,
}

impl Default for StudioSettings {
    fn default() -> Self {
        Self {
            name: "Episode 1".into(),
            mode: StudioMode::AudioVideo,
            frame_rate: 30,
            resolution: "1080p".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Participant {
    pub id: String,
    pub name: String,
    pub role: String,
    pub resolution: String,
}

/// Join/leave relative to the take timeline (0 = Record pressed).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceEvent {
    pub participant_id: String,
    /// "join" | "leave"
    pub kind: String,
    pub t_ms: u64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub name: String,
    pub mode: StudioMode,
    pub frame_rate: u32,
    pub resolution: String,
    pub created_at: DateTime<Utc>,
    pub duration_secs: f64,
    pub participants: Vec<Participant>,
    pub has_video: bool,
    pub local_path: String,
    pub drive_uploaded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqBand {
    pub id: String,
    #[serde(rename = "type")]
    pub band_type: String,
    pub frequency: f32,
    pub gain: f32,
    pub q: f32,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqProfile {
    pub id: String,
    pub name: String,
    pub bands: Vec<EqBand>,
    #[serde(default)]
    pub bypass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub display_name: String,
    pub recording_folder: Option<String>,
    pub drive_connected: bool,
    pub ai_base_url: Option<String>,
    pub ai_has_key: bool,
    pub echo_cancellation: bool,
    #[serde(default)]
    pub preferred_camera_id: Option<String>,
    #[serde(default)]
    pub preferred_mic_id: Option<String>,
    #[serde(default)]
    pub favorite_camera_ids: Vec<String>,
    #[serde(default)]
    pub favorite_mic_ids: Vec<String>,
    #[serde(default)]
    pub preferred_speaker_id: Option<String>,
    /// "dark" | "light" — UI appearance preference
    #[serde(default = "default_theme")]
    pub theme: String,
    /// User-saved voice EQ profiles (builtins live in the UI).
    #[serde(default)]
    pub eq_profiles: Vec<EqProfile>,
    #[serde(default = "default_eq_profile_id")]
    pub active_eq_profile_id: String,
}

fn default_theme() -> String {
    "light".into()
}

fn default_eq_profile_id() -> String {
    "broadcast".into()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            display_name: "Host".into(),
            recording_folder: None,
            drive_connected: false,
            ai_base_url: None,
            ai_has_key: false,
            echo_cancellation: true,
            preferred_camera_id: None,
            preferred_mic_id: None,
            favorite_camera_ids: vec![],
            favorite_mic_ids: vec![],
            preferred_speaker_id: None,
            theme: default_theme(),
            eq_profiles: Vec::new(),
            active_eq_profile_id: default_eq_profile_id(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteTicket {
    /// 2 = iroh (cross-network). Version 1 was LAN-only TCP.
    pub version: u8,
    /// iroh `EndpointTicket` string (`endpoint…`) for dialing the host.
    pub iroh_ticket: String,
    pub password: String,
    pub studio: StudioSettings,
    pub host_name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptionCue {
    pub index: usize,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub label: String,
    pub kind: String,
}
