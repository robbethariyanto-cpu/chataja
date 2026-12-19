use url::Url;

const DEFAULT_DEV_HOMESERVER: &str = "http://localhost:8008";

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub homeserver_url: String,
    pub is_read_only: bool,
    pub is_query_override: bool,
    pub hint_text: String,
}

impl AppConfig {
    pub fn load() -> Self {
        let build_hs = option_env!("MATRIX_HOMESERVER_URL")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string());

        let query_override = read_hs_query_override();

        if let Some(override_url) = query_override {
            return Self {
                homeserver_url: override_url,
                is_read_only: !cfg!(debug_assertions),
                is_query_override: true,
                hint_text: "Mode staging aktif dari parameter ?hs= (override build)."
                    .to_string(),
            };
        }

        let homeserver_url = build_hs.unwrap_or_else(|| DEFAULT_DEV_HOMESERVER.to_string());
        let is_read_only = !cfg!(debug_assertions);
        let hint_text = if is_read_only {
            "Homeserver dikelola administrator.".to_string()
        } else {
            "Homeserver dikelola administrator (dapat diubah pada mode pengembangan atau via ?hs=)."
                .to_string()
        };

        Self {
            homeserver_url,
            is_read_only,
            is_query_override: false,
            hint_text,
        }
    }
}

fn read_hs_query_override() -> Option<String> {
    let window = web_sys::window()?;
    let search = window.location().search().ok()?;
    if search.is_empty() {
        return None;
    }
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
    let raw = params.get("hs")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    let is_local = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1"));
    if parsed.scheme() == "https" || (parsed.scheme() == "http" && is_local) {
        Some(trimmed.trim_end_matches('/').to_string())
    } else {
        None
    }
}
