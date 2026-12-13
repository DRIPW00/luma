use serde::{Deserialize, Serialize};
use url::Url;

pub const INTERNAL_NEWTAB_URL: &str = "lumen://localhost/newtab";
pub const INTERNAL_ADBLOCK_TEST_URL: &str = "lumen://localhost/adblock-test";
pub const INTERNAL_SETTINGS_URL: &str = "lumen://localhost/settings";
pub const INTERNAL_HISTORY_URL: &str = "lumen://localhost/history";
pub const INTERNAL_DOWNLOADS_URL: &str = "lumen://localhost/downloads";
pub const INTERNAL_BOOKMARKS_URL: &str = "lumen://localhost/bookmarks";
pub const INTERNAL_EXTENSIONS_URL: &str = "lumen://localhost/extensions";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    Google,
    Brave,
    Bing,
}

impl SearchEngine {
    pub fn search_url(&self, query: &str) -> String {
        let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        match self {
            SearchEngine::DuckDuckGo => format!("https://duckduckgo.com/?q={encoded}"),
            SearchEngine::Google => format!("https://www.google.com/search?q={encoded}"),
            SearchEngine::Brave => format!("https://search.brave.com/search?q={encoded}"),
            SearchEngine::Bing => format!("https://www.bing.com/search?q={encoded}"),
        }
    }
}

/// Normalizes omnibox input into a navigable URL, trying HTTPS first for bare domains
/// and falling back to the configured search engine for queries.
pub fn resolve_omnibox_input(raw: &str, engine: SearchEngine) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "lumen://newtab" || lower == "lumen://newtab/" || lower == INTERNAL_NEWTAB_URL {
        return Some(INTERNAL_NEWTAB_URL.to_string());
    }
    if lower == "lumen://adblock-test"
        || lower == "lumen://adblock-test/"
        || lower == INTERNAL_ADBLOCK_TEST_URL
    {
        return Some(INTERNAL_ADBLOCK_TEST_URL.to_string());
    }
    if lower == "lumen://settings"
        || lower == "lumen://settings/"
        || lower == INTERNAL_SETTINGS_URL
    {
        return Some(INTERNAL_SETTINGS_URL.to_string());
    }
    if lower == "lumen://history"
        || lower == "lumen://history/"
        || lower == INTERNAL_HISTORY_URL
    {
        return Some(INTERNAL_HISTORY_URL.to_string());
    }
    if lower == "lumen://downloads"
        || lower == "lumen://downloads/"
        || lower == INTERNAL_DOWNLOADS_URL
    {
        return Some(INTERNAL_DOWNLOADS_URL.to_string());
    }
    if lower == "lumen://bookmarks"
        || lower == "lumen://bookmarks/"
        || lower == INTERNAL_BOOKMARKS_URL
    {
        return Some(INTERNAL_BOOKMARKS_URL.to_string());
    }
    if lower == "lumen://extensions"
        || lower == "lumen://extensions/"
        || lower == INTERNAL_EXTENSIONS_URL
    {
        return Some(INTERNAL_EXTENSIONS_URL.to_string());
    }

    // Reject script injection schemes from the address bar.
    if lower.starts_with("javascript:") || lower.starts_with("vbscript:") {
        return None;
    }

    // Explicit scheme provided by the user.
    if (trimmed.contains("://") || lower == "about:blank")
        && let Ok(parsed) = Url::parse(trimmed)
        && matches!(parsed.scheme(), "http" | "https" | "about" | "file" | "lumen")
    {
        return Some(parsed.to_string());
    }

    // Bare input without spaces: check for localhost, IP (v4/v6), or domain-like host.
    if !trimmed.chars().any(char::is_whitespace) {
        let authority = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
        if authority.starts_with('[')
            && let Some((bracket_host, rest)) = authority.split_once(']')
            && (rest.is_empty() || rest.starts_with(':'))
            && bracket_host
                .trim_start_matches('[')
                .parse::<std::net::Ipv6Addr>()
                .is_ok()
        {
            let candidate = format!("http://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return Some(parsed.to_string());
            }
        }

        let host_only = authority
            .split(':')
            .next()
            .unwrap_or(authority)
            .to_lowercase();

        if host_only == "localhost"
            || host_only.ends_with(".localhost")
            || host_only.parse::<std::net::Ipv4Addr>().is_ok()
        {
            let candidate = format!("http://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return Some(parsed.to_string());
            }
        }

        if looks_like_domain(host_only.as_str()) {
            // Try HTTPS first as required.
            let candidate = format!("https://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return Some(parsed.to_string());
            }
        }
    }

    Some(engine.search_url(trimmed))
}

fn looks_like_domain(host: &str) -> bool {
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || !host.contains('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let Some(tld) = labels.last() else {
        return false;
    };
    let tld_valid = tld.starts_with("xn--")
        && tld.len() > 4
        && tld[4..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        || (tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic));
    if !tld_valid {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_alphanumeric() || c == '-')
    })
}

/// Normalizes internal custom-protocol URLs (`http(s)://lumen.localhost/...` -> `lumen://localhost/...`).
pub fn normalize_internal_url(raw_url: &str) -> String {
    let lower = raw_url.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("http://lumen.localhost/")
        .or_else(|| lower.strip_prefix("https://lumen.localhost/"))
    {
        let idx = raw_url.len() - rest.len();
        return format!("lumen://localhost/{}", raw_url[idx..].trim_end_matches('/'));
    }
    raw_url.to_string()
}

/// Converts internal custom-protocol workaround URLs back into clean display values.
pub fn display_url(raw_url: &str) -> (String, bool) {
    let lower = raw_url.to_ascii_lowercase();
    if lower == INTERNAL_NEWTAB_URL
        || lower == "http://lumen.localhost/newtab"
        || lower == "http://lumen.localhost/newtab/"
        || lower == "https://lumen.localhost/newtab"
        || lower == "https://lumen.localhost/newtab/"
        || lower == "about:blank"
    {
        return (String::new(), true);
    }

    if let Some(rest) = lower
        .strip_prefix("http://lumen.localhost/")
        .or_else(|| lower.strip_prefix("https://lumen.localhost/"))
    {
        let idx = raw_url.len() - rest.len();
        return (format!("lumen://{}", &raw_url[idx..]), false);
    }

    (raw_url.to_string(), false)
}

/// Checks if a URL uses HTTPS (or an internal secure Lumen page).
pub fn is_secure_url(raw_url: &str) -> bool {
    let lower = raw_url.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("lumen://")
        || lower.starts_with("http://lumen.localhost/")
        || lower.starts_with("https://lumen.localhost/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_bare_domains_to_https_first() {
        assert_eq!(
            resolve_omnibox_input("example.com", SearchEngine::DuckDuckGo).as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            resolve_omnibox_input("docs.rs/wry/latest", SearchEngine::DuckDuckGo).as_deref(),
            Some("https://docs.rs/wry/latest")
        );
    }

    #[test]
    fn preserves_explicit_http_and_localhost() {
        assert_eq!(
            resolve_omnibox_input("http://example.com", SearchEngine::DuckDuckGo).as_deref(),
            Some("http://example.com/")
        );
        assert_eq!(
            resolve_omnibox_input("localhost:3000/test", SearchEngine::DuckDuckGo).as_deref(),
            Some("http://localhost:3000/test")
        );
        assert_eq!(
            resolve_omnibox_input("127.0.0.1:8080", SearchEngine::DuckDuckGo).as_deref(),
            Some("http://127.0.0.1:8080/")
        );
    }

    #[test]
    fn treats_queries_as_searches() {
        assert_eq!(
            resolve_omnibox_input("rust programming", SearchEngine::DuckDuckGo).as_deref(),
            Some("https://duckduckgo.com/?q=rust+programming")
        );
        assert_eq!(
            resolve_omnibox_input("lumen", SearchEngine::Google).as_deref(),
            Some("https://www.google.com/search?q=lumen")
        );
    }

    #[test]
    fn rejects_javascript_scheme_and_empty_input() {
        assert_eq!(
            resolve_omnibox_input("javascript:alert(1)", SearchEngine::DuckDuckGo),
            None
        );
        assert_eq!(
            resolve_omnibox_input("   ", SearchEngine::DuckDuckGo),
            None
        );
    }

    #[test]
    fn resolves_query_unicode_and_ipv6_hosts() {
        assert_eq!(
            resolve_omnibox_input("example.com?x=1", SearchEngine::DuckDuckGo).as_deref(),
            Some("https://example.com/?x=1")
        );
        assert_eq!(
            resolve_omnibox_input("[::1]:3000/api", SearchEngine::DuckDuckGo).as_deref(),
            Some("http://[::1]:3000/api")
        );
        let intl = resolve_omnibox_input("münchen.de", SearchEngine::DuckDuckGo).unwrap();
        assert!(intl.starts_with("https://xn--mnchen-3ya.de"));
        assert!(resolve_omnibox_input("JAVASCRIPT:alert(1)", SearchEngine::DuckDuckGo).is_none());
    }

    #[test]
    fn normalizes_newtab_display_url() {
        assert_eq!(
            display_url("http://lumen.localhost/newtab"),
            (String::new(), true)
        );
        assert_eq!(
            display_url(INTERNAL_NEWTAB_URL),
            (String::new(), true)
        );
        assert_eq!(
            display_url("https://example.com/"),
            ("https://example.com/".to_string(), false)
        );
    }
}
