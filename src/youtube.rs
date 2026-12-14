use crate::adblock::normalize_host;
use serde::Deserialize;
use std::sync::OnceLock;

const RULES_JSON: &str = include_str!("youtube_rules.json");

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Deserialize)]
pub struct YouTubeRulesConfig {
    pub youtube_hosts: Vec<String>,
    pub ad_fields: Vec<String>,
    pub player_api_substrings: Vec<String>,
    pub css_selectors: Vec<String>,
    pub player_selectors: Vec<String>,
    pub skip_button_selectors: Vec<String>,
}

pub fn rules_config() -> &'static YouTubeRulesConfig {
    static CONFIG: OnceLock<YouTubeRulesConfig> = OnceLock::new();
    CONFIG.get_or_init(|| {
        serde_json::from_str(RULES_JSON).expect("valid embedded youtube_rules.json")
    })
}

pub fn is_youtube_host(host: &str) -> bool {
    let norm = normalize_host(host);
    if norm.is_empty() {
        return false;
    }
    rules_config()
        .youtube_hosts
        .iter()
        .any(|h| norm == *h || norm.ends_with(&format!(".{h}")))
}

/// Builds the document-start YouTube script covering Layer 2 (JSON.parse/fetch/ytInitialPlayerResponse
/// ad-field stripping across SPA navigations), Layer 3 (CSS hiding for banners/feed/sidebar ads),
/// and Layer 4 (MutationObserver auto-mute/skip/seek fallback without polling).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn build_youtube_document_start_script() -> String {
    let cfg = rules_config();
    let ad_fields_json = serde_json::to_string(&cfg.ad_fields).unwrap_or_else(|_| "[]".into());
    let api_paths_json =
        serde_json::to_string(&cfg.player_api_substrings).unwrap_or_else(|_| "[]".into());
    let css_text = format!(
        "{} {{ display: none !important; }}",
        cfg.css_selectors.join(", ")
    );
    let css_json = serde_json::to_string(&css_text).unwrap_or_else(|_| "\"\"".into());
    let player_sels_json =
        serde_json::to_string(&cfg.player_selectors).unwrap_or_else(|_| "[]".into());
    let skip_sels_json =
        serde_json::to_string(&cfg.skip_button_selectors).unwrap_or_else(|_| "[]".into());

    format!(
        r#"(function() {{
  if (window.__lumenYtInstalled) return;
  window.__lumenYtInstalled = true;

  var AD_FIELDS = {ad_fields_json};
  var API_PATHS = {api_paths_json};
  var CSS_TEXT = {css_json};
  var PLAYER_SELS = {player_sels_json};
  var SKIP_SELS = {skip_sels_json};

  window.__lumenYtLog = window.__lumenYtLog || [];
  function logLayer(layer, detail) {{
    var msg = '[Lumen YT] ' + layer + ': ' + detail;
    if (window.__lumenYtLog.length < 100) {{
      window.__lumenYtLog.push(msg);
    }}
    try {{ console.info(msg); }} catch (_) {{}}
  }}

  var NESTED_CONTAINERS = ['playerResponse', 'response', 'contents', 'entries', 'onResponseReceivedEndpoints', 'onResponseReceivedActions', 'overlay', 'watchNextResponse', 'endpoint', 'watchEndpoint', 'unserializedPrefetchData', 'engagementPanels'];

  function hasAdMarkers(s) {{
    return typeof s === 'string' && (
      s.indexOf('adPlacements') !== -1 ||
      s.indexOf('adSlots') !== -1 ||
      s.indexOf('playerAds') !== -1 ||
      s.indexOf('adBreakParams') !== -1 ||
      s.indexOf('adSlotRenderer') !== -1
    );
  }}

  function stripObject(obj, depth) {{
    if (!obj || typeof obj !== 'object' || depth > 10) return false;
    var removed = false;
    if (Array.isArray(obj)) {{
      for (var k = 0; k < obj.length; k++) {{
        if (stripObject(obj[k], depth + 1)) removed = true;
      }}
      return removed;
    }}
    for (var i = 0; i < AD_FIELDS.length; i++) {{
      var key = AD_FIELDS[i];
      if (Object.prototype.hasOwnProperty.call(obj, key) && obj[key] !== undefined) {{
        delete obj[key];
        removed = true;
      }}
    }}
    for (var j = 0; j < NESTED_CONTAINERS.length; j++) {{
      var cKey = NESTED_CONTAINERS[j];
      if (obj[cKey] && typeof obj[cKey] === 'object') {{
        if (stripObject(obj[cKey], depth + 1)) removed = true;
      }}
    }}
    return removed;
  }}

  // Layer 2a: Trap window.ytInitialPlayerResponse before YouTube scripts assign or read it.
  try {{
    var initialPr = window.ytInitialPlayerResponse;
    if (initialPr && typeof initialPr === 'object') {{
      if (stripObject(initialPr, 0)) logLayer('Layer 2 (ytInitialPlayerResponse)', 'stripped initial ad fields');
    }}
    Object.defineProperty(window, 'ytInitialPlayerResponse', {{
      configurable: true,
      get: function() {{ return initialPr; }},
      set: function(val) {{
        if (val && typeof val === 'object') {{
          if (stripObject(val, 0)) logLayer('Layer 2 (ytInitialPlayerResponse)', 'stripped assigned player data');
        }}
        initialPr = val;
      }}
    }});
  }} catch (_) {{}}

  // Layer 2b: Prune ad fields in JSON.parse (covers inline and SPA parsed responses).
  try {{
    var origParse = JSON.parse;
    JSON.parse = function(text) {{
      var parsed = origParse.apply(this, arguments);
      if (parsed && typeof parsed === 'object' && hasAdMarkers(text)) {{
        if (stripObject(parsed, 0)) logLayer('Layer 2 (JSON.parse)', 'pruned ad fields');
      }}
      return parsed;
    }};
  }} catch (_) {{}}

  // Layer 2c: Prune ad fields in fetch responses for player endpoints.
  try {{
    if (window.fetch) {{
      var origFetch = window.fetch;
      window.fetch = async function(input) {{
        var res = await origFetch.apply(this, arguments);
        try {{
          var reqUrl = typeof input === 'string' ? input : (input && input.url ? input.url : '');
          var isPlayerApi = API_PATHS.some(function(p) {{ return reqUrl.indexOf(p) !== -1; }});
          if (!isPlayerApi) return res;
          var ct = (res.headers && res.headers.get && res.headers.get('content-type')) || '';
          if (ct.indexOf('json') === -1) return res;
          var bodyText = await res.clone().text();
          if (!hasAdMarkers(bodyText)) {{
            return res;
          }}
          var data = origParse(bodyText);
          if (stripObject(data, 0)) {{
            logLayer('Layer 2 (fetch)', 'stripped player response for ' + reqUrl.split('?')[0]);
            return new Response(JSON.stringify(data), {{
              status: res.status,
              statusText: res.statusText,
              headers: res.headers
            }});
          }}
        }} catch (_) {{}}
        return res;
      }};
    }}
  }} catch (_) {{}}

  // Layer 2d: Prune ad fields in XMLHttpRequest responses for player/ad endpoints.
  try {{
    var origXhrOpen = XMLHttpRequest.prototype.open;
    var origXhrSend = XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.open = function(method, url) {{
      this.__lumenUrl = typeof url === 'string' ? url : '';
      return origXhrOpen.apply(this, arguments);
    }};
    XMLHttpRequest.prototype.send = function() {{
      var xhr = this;
      var reqUrl = xhr.__lumenUrl || '';
      var isPlayerApi = API_PATHS.some(function(p) {{ return reqUrl.indexOf(p) !== -1; }});
      if (isPlayerApi) {{
        xhr.addEventListener('readystatechange', function() {{
          if (xhr.readyState !== 4) return;
          try {{
            var raw = xhr.responseText;
            if (!hasAdMarkers(raw)) return;
            var data = origParse(raw);
            if (stripObject(data, 0)) {{
              var cleaned = JSON.stringify(data);
              Object.defineProperty(xhr, 'responseText', {{ configurable: true, get: function() {{ return cleaned; }} }});
              Object.defineProperty(xhr, 'response', {{ configurable: true, get: function() {{ return xhr.responseType === 'json' ? data : cleaned; }} }});
              logLayer('Layer 2 (XHR)', 'stripped player response for ' + reqUrl.split('?')[0]);
            }}
          }} catch (_) {{}}
        }});
      }}
      return origXhrSend.apply(this, arguments);
    }};
  }} catch (_) {{}}

  // Layer 3: Inject YouTube banner, feed, and sidebar ad CSS.
  function injectCosmeticCss() {{
    var parent = document.head || document.documentElement;
    if (!parent) return false;
    if (document.querySelector('style[data-lumen-yt-cosmetic="1"]')) return true;
    var style = document.createElement('style');
    style.setAttribute('data-lumen-yt-cosmetic', '1');
    style.textContent = CSS_TEXT;
    parent.appendChild(style);
    logLayer('Layer 3 (CSS)', 'injected YouTube ad hiding rules');
    return true;
  }}

  // Layer 4: Last-resort MutationObserver on the video player (mute + skip/seek, then restore).
  var savedPlayback = null;
  var playerObserver = null;
  var observedPlayer = null;
  var adPollTimer = 0;

  function bindVideoListeners(player) {{
    var videoEl = player && player.querySelector('video');
    if (videoEl && !videoEl.__lumenYtBound) {{
      videoEl.__lumenYtBound = true;
      ['loadedmetadata', 'durationchange', 'playing', 'timeupdate'].forEach(function(ev) {{
        videoEl.addEventListener(ev, handlePlayerMutation, {{ passive: true }});
      }});
    }}
  }}

  function stopAdPoll() {{
    if (adPollTimer) {{
      clearInterval(adPollTimer);
      adPollTimer = 0;
    }}
  }}

  function findPlayer() {{
    for (var i = 0; i < PLAYER_SELS.length; i++) {{
      var el = document.querySelector(PLAYER_SELS[i]);
      if (el) return el;
    }}
    return null;
  }}

  function handlePlayerMutation() {{
    var player = observedPlayer || findPlayer();
    if (!player) return;
    bindVideoListeners(player);
    var video = player.querySelector('video');
    if (!video) return;

    var inAd = player.classList.contains('ad-showing')
      || player.classList.contains('ad-interrupting')
      || Boolean(player.querySelector('.ytp-ad-player-overlay, .ytp-ad-player-overlay-layout, .ytp-ad-preview-container'));
    if (inAd) {{
      if (!adPollTimer) {{
        adPollTimer = setInterval(handlePlayerMutation, 200);
      }}
      if (!savedPlayback) {{
        savedPlayback = {{
          muted: video.muted,
          volume: video.volume,
          playbackRate: video.playbackRate
        }};
        logLayer('Layer 4 (Player)', 'ad detected -> muted & attempting skip');
      }}
      if (!video.muted) video.muted = true;

      for (var i = 0; i < SKIP_SELS.length; i++) {{
        var btn = player.querySelector(SKIP_SELS[i]);
        if (btn && btn.offsetParent !== null) {{
          btn.click();
          logLayer('Layer 4 (Player)', 'clicked skip button');
          return;
        }}
      }}

      if (Number.isFinite(video.duration) && video.duration > 0.3 && video.currentTime < video.duration - 0.15) {{
        try {{
          video.currentTime = Math.max(0, video.duration - 0.05);
          logLayer('Layer 4 (Player)', 'seeked to end of ad slot');
        }} catch (_) {{}}
      }}
      try {{
        if (video.playbackRate < 16) video.playbackRate = 16;
      }} catch (_) {{}}
    }} else {{
      stopAdPoll();
      if (savedPlayback) {{
        try {{
          video.muted = savedPlayback.muted;
          if (Number.isFinite(savedPlayback.volume)) video.volume = savedPlayback.volume;
          if (Number.isFinite(savedPlayback.playbackRate) && savedPlayback.playbackRate > 0) {{
            video.playbackRate = savedPlayback.playbackRate;
          }}
          logLayer('Layer 4 (Player)', 'restored volume & playback speed');
        }} catch (_) {{}}
        savedPlayback = null;
      }}
    }}
  }}

  function attachPlayerObserver() {{
    var player = findPlayer();
    if (!player) return false;
    bindVideoListeners(player);
    if (player === observedPlayer) return true;
    if (playerObserver) playerObserver.disconnect();
    observedPlayer = player;
    playerObserver = new MutationObserver(handlePlayerMutation);
    playerObserver.observe(player, {{ attributes: true, attributeFilter: ['class'], childList: true, subtree: true }});
    handlePlayerMutation();
    return true;
  }}

  function initObservers() {{
    injectCosmeticCss();
    if (!attachPlayerObserver() && document.documentElement) {{
      var bootMo = new MutationObserver(function() {{
        injectCosmeticCss();
        if (attachPlayerObserver()) bootMo.disconnect();
      }});
      bootMo.observe(document.documentElement, {{ childList: true, subtree: true }});
    }}
  }}

  if (document.documentElement) {{
    initObservers();
  }} else {{
    var docMo = new MutationObserver(function() {{
      if (document.documentElement) {{
        docMo.disconnect();
        initObservers();
      }}
    }});
    docMo.observe(document, {{ childList: true }});
  }}

  // Handle YouTube SPA navigation between videos without page reload.
  window.addEventListener('yt-navigate-finish', function() {{
    if (window.ytInitialPlayerResponse && typeof window.ytInitialPlayerResponse === 'object') {{
      if (stripObject(window.ytInitialPlayerResponse, 0)) {{
        logLayer('Layer 2 (SPA navigate)', 'stripped player data on video switch');
      }}
    }}
    attachPlayerObserver();
  }}, true);
}})();"#,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_youtube_hosts_and_loads_rules_file() {
        assert!(is_youtube_host("youtube.com"));
        assert!(is_youtube_host("www.youtube.com"));
        assert!(is_youtube_host("m.youtube.com"));
        assert!(is_youtube_host("www.youtube-nocookie.com"));
        assert!(!is_youtube_host("notyoutube.com"));

        let cfg = rules_config();
        assert!(cfg.ad_fields.iter().any(|f| f == "adPlacements"));
        assert!(cfg.ad_fields.iter().any(|f| f == "adSlots"));
        assert!(cfg.ad_fields.iter().any(|f| f == "playerAds"));
        assert!(!cfg.css_selectors.is_empty());
        assert!(!cfg.skip_button_selectors.is_empty());
    }

    #[test]
    fn generates_document_start_script_with_all_backup_layers() {
        let script = build_youtube_document_start_script();
        assert!(script.contains("ytInitialPlayerResponse"));
        assert!(script.contains("JSON.parse"));
        assert!(script.contains("window.fetch"));
        assert!(script.contains("yt-navigate-finish"));
        assert!(script.contains("MutationObserver"));
        assert!(script.contains("Layer 2"));
        assert!(script.contains("Layer 3"));
        assert!(script.contains("Layer 4"));
    }
}
