use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, Mutex, RwLock};
use uuid::Uuid;

use crate::config::Config;
use crate::models::{MetricEvent, Metrics, SessionsFile, TemplateDocument, TemplateMeta, UsersFile};

#[derive(Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub base_url: Option<String>,
    pub config: Config,
    pub inner: Arc<RwLock<Inner>>,
    pub ws_tx: broadcast::Sender<String>,
    pub template_lock: Arc<Mutex<()>>,
}

#[derive(Default)]
pub struct Inner {
    pub users: UsersFile,
    pub sessions: SessionsFile,
    pub metrics: Metrics,
    pub oauth_states: std::collections::HashMap<String, u64>,
}

impl AppState {
    pub fn new(config: &Config) -> io::Result<Self> {
        let data_dir = config.data_dir.clone();
        fs::create_dir_all(data_dir.join("templates"))?;
        fs::create_dir_all(data_dir.join("images"))?;

        let users = read_json_or_default_tolerant(&data_dir.join("users.json"))?;
        let sessions = read_json_or_default_tolerant(&data_dir.join("sessions.json"))?;
        let metrics = read_json_or_default(&data_dir.join("metrics.json"))?;
        let (ws_tx, _ws_rx) = broadcast::channel(256);

        Ok(Self {
            data_dir,
            base_url: config.base_url.clone(),
            config: config.clone(),
            inner: Arc::new(RwLock::new(Inner {
                users,
                sessions,
                metrics,
                oauth_states: std::collections::HashMap::new(),
            })),
            ws_tx,
            template_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn users_path(&self) -> PathBuf {
        self.data_dir.join("users.json")
    }
    pub fn sessions_path(&self) -> PathBuf {
        self.data_dir.join("sessions.json")
    }
    pub fn metrics_path(&self) -> PathBuf {
        self.data_dir.join("metrics.json")
    }
    pub fn templates_dir(&self) -> PathBuf {
        self.data_dir.join("templates")
    }
    pub fn images_dir(&self) -> PathBuf {
        self.data_dir.join("images")
    }
    pub fn template_path(&self, slug: &str) -> PathBuf {
        self.templates_dir().join(format!("{slug}.json"))
    }
    pub fn image_path(&self, filename: &str) -> PathBuf {
        self.images_dir().join(filename)
    }

    pub async fn save_users(&self) -> io::Result<()> {
        let inner = self.inner.read().await;
        write_json_atomic(&self.users_path(), &inner.users)
    }
    pub async fn save_sessions(&self) -> io::Result<()> {
        let inner = self.inner.read().await;
        write_json_atomic(&self.sessions_path(), &inner.sessions)
    }
    pub async fn save_metrics(&self) -> io::Result<()> {
        let inner = self.inner.read().await;
        write_json_atomic(&self.metrics_path(), &inner.metrics)
    }

    pub fn broadcast_ws(&self, msg: serde_json::Value) {
        if let Ok(s) = serde_json::to_string(&msg) {
            let _ = self.ws_tx.send(s);
        }
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn read_json_or_default<T: for<'de> serde::Deserialize<'de> + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// Like `read_json_or_default`, but if the file exists with an incompatible schema,
/// back it up and return the default instead of failing startup.
pub fn read_json_or_default_tolerant<T: for<'de> serde::Deserialize<'de> + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(v) => Ok(v),
            Err(_) => {
                let backup = path.with_extension("json.bak");
                let _ = fs::rename(path, &backup);
                eprintln!(
                    "Warning: could not parse {}; backed up to {} and starting fresh",
                    path.display(),
                    backup.display()
                );
                Ok(T::default())
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

pub fn read_json<T: for<'de> serde::Deserialize<'de>>(path: &Path) -> io::Result<T> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_json_atomic<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, bytes)?;
    fs::rename(tmp, path)?;
    Ok(())
}

pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}

pub fn new_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn sanitize_slug(input: &str) -> Option<String> {
    let slug: String = input
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() || slug.len() > 80 {
        return None;
    }
    Some(slug)
}

pub fn safe_filename(name: &str) -> Option<String> {
    let name = Path::new(name).file_name()?.to_str()?;
    if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
        return None;
    }
    Some(name.to_string())
}

pub fn load_template_meta(data_dir: &Path, slug: &str) -> io::Result<TemplateMeta> {
    read_json(&data_dir.join("templates").join(format!("{slug}.json")))
}

pub fn save_template_meta(data_dir: &Path, meta: &TemplateMeta) -> io::Result<()> {
    write_json_atomic(
        &data_dir.join("templates").join(format!("{}.json", meta.slug)),
        meta,
    )
}

pub fn list_template_metas(data_dir: &Path) -> io::Result<Vec<TemplateMeta>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(data_dir.join("templates"))? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(meta) = read_json::<TemplateMeta>(&path) {
            out.push(meta);
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.slug.cmp(&b.slug)));
    Ok(out)
}

pub fn normalize_document(mut doc: TemplateDocument) -> TemplateDocument {
    if let Some(wl) = &mut doc.whitelist {
        wl.retain(|e| e.name.is_some() || e.url.is_some());
        if wl.is_empty() {
            doc.whitelist = None;
        }
    }
    doc
}

pub fn collect_referenced_owned(
    document: &TemplateDocument,
    owned: &[String],
) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for t in &document.templates {
        for src in &t.sources {
            if let Some(name) = src.rsplit('/').next() {
                if owned.iter().any(|o| o == name) {
                    out.insert(name.to_string());
                }
            }
        }
    }
    out
}

pub fn simple_hash(input: &str) -> String {
    // FNV-1a 64-bit, hex encoded (non-cryptographic, just for coarse uniqueness).
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn detect_device(user_agent: &str) -> String {
    let ua = user_agent.to_lowercase();
    if ua.is_empty() {
        return "unknown".to_string();
    }
    if ua.contains("bot")
        || ua.contains("spider")
        || ua.contains("crawl")
        || ua.contains("slurp")
    {
        return "bot".to_string();
    }
    if ua.contains("ipad")
        || ua.contains("tablet")
        || (ua.contains("android") && !ua.contains("mobile"))
    {
        return "tablet".to_string();
    }
    if ua.contains("mobi")
        || ua.contains("iphone")
        || ua.contains("android")
        || ua.contains("phone")
    {
        return "mobile".to_string();
    }
    "desktop".to_string()
}

pub fn day_key(ts: u64) -> String {
    // UTC day key YYYY-MM-DD
    let days = (ts / 86400) as i64;
    // civil date from days since epoch
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

pub async fn record_template_open(
    state: &AppState,
    slug: &str,
    ip: &str,
    country: &str,
    user_agent: &str,
    path: &str,
) {
    let ts = now_secs();
    let device = detect_device(user_agent);
    let day = day_key(ts);
    let visitor_hash = simple_hash(&format!("{ip}|{user_agent}"));
    let country = if country.trim().is_empty() {
        "Unknown".to_string()
    } else {
        country.trim().to_string()
    };

    let mut inner = state.inner.write().await;
    let m = &mut inner.metrics;
    m.total_opens += 1;
    *m.by_template.entry(slug.to_string()).or_insert(0) += 1;
    *m.by_day.entry(day).or_insert(0) += 1;
    *m.by_country.entry(country.clone()).or_insert(0) += 1;
    *m.by_device.entry(device.clone()).or_insert(0) += 1;
    *m.opens_since_update.entry(slug.to_string()).or_insert(0) += 1;

    if !m.seen_hashes.contains(&visitor_hash) {
        m.unique_visitors += 1;
        m.seen_hashes.push(visitor_hash);
        if m.seen_hashes.len() > 10000 {
            let drain = m.seen_hashes.len() - 10000;
            m.seen_hashes.drain(0..drain);
        }
    }

    m.recent.push(MetricEvent {
        ts,
        slug: slug.to_string(),
        country,
        device,
        path: path.to_string(),
    });
    if m.recent.len() > 200 {
        let drain = m.recent.len() - 200;
        m.recent.drain(0..drain);
    }
    drop(inner);
    let _ = state.save_metrics().await;
}
