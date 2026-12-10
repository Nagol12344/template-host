use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AccessGrant {
    /// Full server management: manage users/access and all templates.
    Management,
    /// Can view/edit/publish all templates.
    All,
    /// Can view/edit/publish only one template (by slug).
    Template { slug: String },
}

impl AccessGrant {
    pub fn is_management(&self) -> bool {
        matches!(self, AccessGrant::Management)
    }

    pub fn can_access_template(&self, slug: &str) -> bool {
        match self {
            AccessGrant::Management | AccessGrant::All => true,
            AccessGrant::Template { slug: allowed } => allowed == slug,
        }
    }

    pub fn can_manage_users(&self) -> bool {
        matches!(self, AccessGrant::Management)
    }

    pub fn can_manage_all_templates(&self) -> bool {
        matches!(self, AccessGrant::Management | AccessGrant::All)
    }

    pub fn label(&self) -> String {
        match self {
            AccessGrant::Management => "management".to_string(),
            AccessGrant::All => "all".to_string(),
            AccessGrant::Template { slug } => format!("template:{slug}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub discord_id: String,
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub access: AccessGrant,
    pub created_at: u64,
    #[serde(default)]
    pub last_login_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsersFile {
    pub users: Vec<User>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    pub user_id: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionsFile {
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhitelistEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    pub x: i64,
    pub y: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frameWidth: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frameHeight: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frameCount: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondsPerFrame: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frameRate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frameSpeed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startTimestamp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startTime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looping: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blinkingPeriodMillis: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TemplateDocument {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whitelist: Option<Vec<WhitelistEntry>>,
    #[serde(default)]
    pub templates: Vec<TemplateEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateMeta {
    pub slug: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// Published document served at /t/<slug>.json
    pub document: TemplateDocument,
    /// Draft/queued document edited collaboratively; served at /t/<slug>.draft.json
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_document: Option<TemplateDocument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<u64>,
    /// Previous published version (one-step rollback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_document: Option<TemplateDocument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_published_at: Option<u64>,
    #[serde(default)]
    pub owned_images: Vec<String>, // filenames under data/images
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_image_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicTemplateSummary {
    pub slug: String,
    pub title: String,
    pub updated_at: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Metrics {
    #[serde(default)]
    pub total_opens: u64,
    #[serde(default)]
    pub unique_visitors: u64,
    #[serde(default)]
    pub seen_hashes: Vec<String>,
    #[serde(default)]
    pub by_template: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub by_day: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub by_country: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub by_device: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub opens_since_update: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub recent: Vec<MetricEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricEvent {
    pub ts: u64,
    pub slug: String,
    pub country: String,
    pub device: String,
    pub path: String,
}
