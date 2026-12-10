use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub data_dir: PathBuf,
    pub port: u16,
    pub base_url: Option<String>,
    pub discord_client_id: Option<String>,
    pub discord_client_secret: Option<String>,
    pub discord_redirect_uri: Option<String>,
    pub admin_discord_ids: Vec<String>,
}

impl Config {
    pub fn from_env() -> Self {
        let data_dir = std::env::var("DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("data"));

        let port: u16 = std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(8080);

        let base_url = std::env::var("BASE_URL")
            .ok()
            .map(|v| v.trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty());

        let discord_client_id = std::env::var("DISCORD_CLIENT_ID")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let discord_client_secret = std::env::var("DISCORD_CLIENT_SECRET")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let discord_redirect_uri = std::env::var("DISCORD_REDIRECT_URI")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let admin_discord_ids = std::env::var("ADMIN_DISCORD_IDS")
            .ok()
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        Self {
            data_dir,
            port,
            base_url,
            discord_client_id,
            discord_client_secret,
            discord_redirect_uri,
            admin_discord_ids,
        }
    }

    pub fn discord_configured(&self) -> bool {
        self.discord_client_id.is_some() && self.discord_client_secret.is_some()
    }

    pub fn is_admin_discord_id(&self, discord_id: &str) -> bool {
        self.admin_discord_ids.iter().any(|id| id == discord_id)
    }
}
