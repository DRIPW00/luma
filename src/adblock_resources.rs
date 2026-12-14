use adblock::resources::{MimeType, PermissionMask, Resource, ResourceType};

/// Encodes arbitrary bytes into standard base64 without adding external crate dependencies.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Parses a `data:<mime>;base64,<payload>` URL produced by adblock-rust redirect rules.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn parse_base64_data_url(data_url: &str) -> Option<(&str, Vec<u8>)> {
    let rest = data_url.strip_prefix("data:")?;
    let (meta, b64) = rest.split_once(";base64,")?;
    let bytes = decode_base64(b64)?;
    let mime = if meta.is_empty() { "text/plain" } else { meta };
    Some((mime, bytes))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if chunk[2] == b'=' { 0 } else { val(chunk[2])? };
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3])? };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

fn fn_scriptlet(name: &str, aliases: &[&str], js: &str) -> Resource {
    Resource {
        name: name.to_string(),
        aliases: aliases.iter().map(|s| (*s).to_string()).collect(),
        kind: ResourceType::Mime(MimeType::ApplicationJavascript),
        content: encode_base64(js.as_bytes()),
        dependencies: Vec::new(),
        permission: PermissionMask::default(),
    }
}

fn redirect_bytes(name: &str, aliases: &[&str], mime: MimeType, bytes: &[u8]) -> Resource {
    Resource {
        name: name.to_string(),
        aliases: aliases.iter().map(|s| (*s).to_string()).collect(),
        kind: ResourceType::Mime(mime),
        content: encode_base64(bytes),
        dependencies: Vec::new(),
        permission: PermissionMask::default(),
    }
}

/// Clean-room, permissive set of known uBlock-compatible scriptlets and redirect resources.
/// No privileged `trusted-*` scriptlets are exposed.
pub fn known_resources() -> Vec<Resource> {
    // 1x1 transparent GIF (35 bytes) and 2x2 transparent PNG (68 bytes).
    const TRANSPARENT_GIF_1X1: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xFF, 0xFF,
        0xFF, 0x00, 0x00, 0x00, 0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
    ];
    const TRANSPARENT_PNG_2X2: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72,
        0xB6, 0x0D, 0x24, 0x00, 0x00, 0x00, 0x0E, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x62, 0x60,
        0x18, 0x05, 0xA3, 0x60, 0x14, 0x00, 0x00, 0x24, 0x00, 0x01, 0x1D, 0xB8, 0xD2, 0x8C, 0x00,
        0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    vec![
        // Redirect stubs
        redirect_bytes("noop.js", &["noopjs"], MimeType::ApplicationJavascript, b"(function(){})();"),
        redirect_bytes("noop.txt", &["nooptext"], MimeType::TextPlain, b""),
        redirect_bytes("noop.html", &["noopframe"], MimeType::TextHtml, b"<!DOCTYPE html><html></html>"),
        redirect_bytes("noop.css", &[], MimeType::TextCss, b""),
        redirect_bytes("empty", &[], MimeType::TextPlain, b""),
        redirect_bytes("1x1.gif", &["1x1-transparent.gif"], MimeType::ImageGif, TRANSPARENT_GIF_1X1),
        redirect_bytes("2x2.png", &["2x2-transparent.png", "3x2.png", "32x32.png"], MimeType::ImagePng, TRANSPARENT_PNG_2X2),

        // Scriptlets (function-style so adblock-rust safely quotes args and wraps in try/catch)
        fn_scriptlet(
            "set-constant.js",
            &["set.js", "set-constant"],
            r#"function lumenSetConstant(chain, rawVal) {
  if (!chain) return;
  let val = undefined;
  if (rawVal === 'true') val = true;
  else if (rawVal === 'false') val = false;
  else if (rawVal === 'null') val = null;
  else if (rawVal === 'undefined') val = undefined;
  else if (rawVal === 'noopFunc') val = function(){};
  else if (rawVal === 'noopPromiseResolve') val = function(){ return Promise.resolve(); };
  else if (rawVal === 'noopPromiseReject') val = function(){ return Promise.reject(); };
  else if (rawVal === 'throwFunc') val = function(){ throw new Error(); };
  else if (rawVal === 'trueFunc') val = function(){ return true; };
  else if (rawVal === 'falseFunc') val = function(){ return false; };
  else if (rawVal === 'emptyArr') val = [];
  else if (rawVal === 'emptyObj') val = {};
  else if (rawVal === 'emptyStr') val = '';
  else if (/^-?\d+(\.\d+)?$/.test(rawVal)) val = Number(rawVal);
  else val = rawVal;

  const isFuncVal = typeof val === 'function';
  const parts = String(chain).split('.');
  let obj = window;
  for (let i = 0; i < parts.length - 1; i++) {
    const key = parts[i];
    if (!obj[key] || (typeof obj[key] !== 'object' && typeof obj[key] !== 'function')) obj[key] = {};
    obj = obj[key];
  }
  const prop = parts[parts.length - 1];
  if (!isFuncVal && typeof obj[prop] === 'function') return;
  try {
    Object.defineProperty(obj, prop, {
      configurable: true,
      get: function() { return val; },
      set: function() {}
    });
  } catch (_) {}
}"#,
        ),
        fn_scriptlet(
            "abort-on-property-read.js",
            &["aopr.js", "abort-on-property-read"],
            r#"function lumenAbortOnPropertyRead(chain) {
  if (!chain) return;
  const tag = '__lumenAbort_' + Math.random().toString(36).slice(2);
  const parts = String(chain).split('.');
  const makeTrap = (target, idx) => {
    const prop = parts[idx];
    if (idx === parts.length - 1) {
      Object.defineProperty(target, prop, {
        configurable: true,
        get: function() { throw new ReferenceError(tag); },
        set: function() {}
      });
      return;
    }
    let cur = target[prop];
    if (cur && typeof cur === 'object') {
      makeTrap(cur, idx + 1);
    } else {
      Object.defineProperty(target, prop, {
        configurable: true,
        get: function() { return cur; },
        set: function(v) {
          cur = v;
          if (v && typeof v === 'object') makeTrap(v, idx + 1);
        }
      });
    }
  };
  makeTrap(window, 0);
}"#,
        ),
        fn_scriptlet(
            "abort-on-property-write.js",
            &["aopw.js", "abort-on-property-write"],
            r#"function lumenAbortOnPropertyWrite(chain) {
  if (!chain) return;
  const tag = '__lumenAbortW_' + Math.random().toString(36).slice(2);
  const parts = String(chain).split('.');
  let obj = window;
  for (let i = 0; i < parts.length - 1; i++) {
    if (!obj[parts[i]] || typeof obj[parts[i]] !== 'object') return;
    obj = obj[parts[i]];
  }
  Object.defineProperty(obj, parts[parts.length - 1], {
    configurable: true,
    get: function() { return undefined; },
    set: function() { throw new ReferenceError(tag); }
  });
}"#,
        ),
        fn_scriptlet(
            "abort-current-script.js",
            &["acs.js", "abort-current-inline-script.js", "abort-current-script"],
            r#"function lumenAbortCurrentScript(target, needle) {
  if (!target) return;
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const tag = '__lumenAcs_' + Math.random().toString(36).slice(2);
  const parts = String(target).split('.');
  let obj = window;
  for (let i = 0; i < parts.length - 1; i++) {
    if (!obj[parts[i]]) return;
    obj = obj[parts[i]];
  }
  const prop = parts[parts.length - 1];
  let orig = obj[prop];
  Object.defineProperty(obj, prop, {
    configurable: true,
    get: function() {
      const cs = document.currentScript;
      if (cs && (!re || re.test(cs.textContent || ''))) {
        throw new ReferenceError(tag);
      }
      return orig;
    },
    set: function(v) { orig = v; }
  });
}"#,
        ),
        fn_scriptlet(
            "no-setTimeout-if.js",
            &["nostif.js", "setTimeout-defuser.js", "no-setTimeout-if"],
            r#"function lumenNoSetTimeoutIf(needle, delayMatch) {
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const orig = window.setTimeout;
  window.setTimeout = function(fn, delay) {
    const src = typeof fn === 'function' ? fn.toString() : String(fn || '');
    const delayOk = !delayMatch || String(delay || 0) === String(delayMatch);
    if (delayOk && (!re || re.test(src))) {
      return 0;
    }
    return orig.apply(this, arguments);
  };
}"#,
        ),
        fn_scriptlet(
            "no-setInterval-if.js",
            &["nosiif.js", "setInterval-defuser.js", "no-setInterval-if"],
            r#"function lumenNoSetIntervalIf(needle, delayMatch) {
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const orig = window.setInterval;
  window.setInterval = function(fn, delay) {
    const src = typeof fn === 'function' ? fn.toString() : String(fn || '');
    const delayOk = !delayMatch || String(delay || 0) === String(delayMatch);
    if (delayOk && (!re || re.test(src))) {
      return 0;
    }
    return orig.apply(this, arguments);
  };
}"#,
        ),
        fn_scriptlet(
            "no-fetch-if.js",
            &["prevent-fetch.js", "no-fetch-if"],
            r#"function lumenNoFetchIf(needle) {
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const orig = window.fetch;
  if (!orig) return;
  window.fetch = function(input) {
    const url = typeof input === 'string' ? input : (typeof URL !== 'undefined' && input instanceof URL ? input.href : (input && input.url ? input.url : ''));
    if (!re || re.test(url)) {
      return Promise.resolve(new Response('', { status: 200 }));
    }
    return orig.apply(this, arguments);
  };
}"#,
        ),
        fn_scriptlet(
            "no-xhr-if.js",
            &["prevent-xhr.js", "no-xhr-if"],
            r#"function lumenNoXhrIf(needle) {
  if (!needle) return;
  const toRe = (s) => { try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const blockedXhrs = new WeakSet();
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(_method, url) {
    if (re.test(String(url || ''))) blockedXhrs.add(this);
    else blockedXhrs.delete(this);
    return origOpen.apply(this, arguments);
  };
  const origSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function() {
    if (blockedXhrs.has(this)) {
      const xhr = this;
      Object.defineProperty(xhr, 'readyState', { configurable: true, get: () => 4 });
      Object.defineProperty(xhr, 'status', { configurable: true, get: () => 200 });
      Object.defineProperty(xhr, 'statusText', { configurable: true, get: () => 'OK' });
      Object.defineProperty(xhr, 'responseText', { configurable: true, get: () => '' });
      Object.defineProperty(xhr, 'response', { configurable: true, get: () => '' });
      setTimeout(() => {
        try {
          xhr.dispatchEvent(new Event('readystatechange'));
          xhr.dispatchEvent(new ProgressEvent('load'));
          xhr.dispatchEvent(new ProgressEvent('loadend'));
        } catch (_) {}
      }, 0);
      return;
    }
    return origSend.apply(this, arguments);
  };
}"#,
        ),
        fn_scriptlet(
            "json-prune.js",
            &["json-prune"],
            r#"function lumenJsonPrune(rawPaths, rawNeedles) {
  if (!rawPaths) return;
  const paths = String(rawPaths).split(/\s+/).filter(Boolean);
  const needles = rawNeedles ? String(rawNeedles).split(/\s+/).filter(Boolean) : [];
  const pruneObj = (obj) => {
    if (!obj || typeof obj !== 'object') return obj;
    for (const p of paths) {
      const segs = p.split('.');
      let cur = obj;
      for (let i = 0; i < segs.length - 1; i++) {
        if (!cur || typeof cur !== 'object') { cur = null; break; }
        cur = cur[segs[i]];
      }
      if (cur && typeof cur === 'object') {
        delete cur[segs[segs.length - 1]];
      }
    }
    return obj;
  };
  const origParse = JSON.parse;
  JSON.parse = function(text) {
    const res = origParse.apply(this, arguments);
    if (needles.length === 0 || needles.every(n => typeof text === 'string' && text.includes(n))) {
      return pruneObj(res);
    }
    return res;
  };
}"#,
        ),
        fn_scriptlet(
            "json-prune-fetch-response.js",
            &["json-prune-fetch-response"],
            r#"function lumenJsonPruneFetchResponse(rawPaths, rawNeedles, urlNeedle) {
  if (!rawPaths || !window.fetch) return;
  const paths = String(rawPaths).split(/\s+/).filter(Boolean);
  const needles = rawNeedles ? String(rawNeedles).split(/\s+/).filter(Boolean) : [];
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const urlRe = toRe(urlNeedle);
  const pruneObj = (obj) => {
    if (!obj || typeof obj !== 'object') return obj;
    for (const p of paths) {
      const segs = p.split('.');
      let cur = obj;
      for (let i = 0; i < segs.length - 1; i++) {
        if (!cur || typeof cur !== 'object') { cur = null; break; }
        cur = cur[segs[i]];
      }
      if (cur && typeof cur === 'object') delete cur[segs[segs.length - 1]];
    }
    return obj;
  };
  const origFetch = window.fetch;
  window.fetch = async function(input) {
    const res = await origFetch.apply(this, arguments);
    const url = typeof input === 'string' ? input : (input && input.url ? input.url : '');
    if (urlRe && !urlRe.test(url)) return res;
    const ct = (res.headers && res.headers.get && res.headers.get('content-type')) || '';
    if (!ct.toLowerCase().includes('json')) return res;
    try {
      const text = await res.clone().text();
      if (needles.length > 0 && !needles.every(n => text.includes(n))) return res;
      const pruned = JSON.stringify(pruneObj(JSON.parse(text)));
      return new Response(pruned, { status: res.status, statusText: res.statusText, headers: res.headers });
    } catch (_) {
      return res;
    }
  };
}"#,
        ),
        fn_scriptlet(
            "nowebrtc.js",
            &["nowebrtc"],
            r#"function lumenNoWebRtc() {
  const noop = function(){};
  window.RTCPeerConnection = function(){ return { createOffer: noop, setLocalDescription: noop, close: noop }; };
  window.webkitRTCPeerConnection = window.RTCPeerConnection;
}"#,
        ),
        fn_scriptlet(
            "window.open-defuser.js",
            &["nowoif.js", "no-window-open-if.js", "window.open-defuser"],
            r#"function lumenWindowOpenDefuser(needle) {
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const orig = window.open;
  window.open = function(url) {
    if (!re || re.test(String(url || ''))) return null;
    return orig.apply(this, arguments);
  };
}"#,
        ),
        fn_scriptlet(
            "json-prune-xhr-response.js",
            &["json-prune-xhr-response"],
            r#"function lumenJsonPruneXhrResponse(rawPaths, rawNeedles, urlNeedle) {
  if (!rawPaths) return;
  const paths = String(rawPaths).split(/\s+/).filter(Boolean);
  const needles = rawNeedles ? String(rawNeedles).split(/\s+/).filter(Boolean) : [];
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const urlRe = toRe(urlNeedle);
  const pruneObj = (obj) => {
    if (!obj || typeof obj !== 'object') return obj;
    for (const p of paths) {
      const segs = p.split('.');
      let cur = obj;
      for (let i = 0; i < segs.length - 1; i++) {
        if (!cur || typeof cur !== 'object') { cur = null; break; }
        cur = cur[segs[i]];
      }
      if (cur && typeof cur === 'object') delete cur[segs[segs.length - 1]];
    }
    return obj;
  };
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(_method, url) {
    this.__lumenUrl = String(url || '');
    return origOpen.apply(this, arguments);
  };
  const origSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function() {
    if (!urlRe || urlRe.test(this.__lumenUrl || '')) {
      const descText = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'responseText');
      if (descText && descText.get) {
        Object.defineProperty(this, 'responseText', {
          configurable: true,
          get: () => {
            const raw = descText.get.call(this);
            if (!raw || (needles.length > 0 && !needles.every(n => raw.includes(n)))) return raw;
            try { return JSON.stringify(pruneObj(JSON.parse(raw))); } catch (_) { return raw; }
          }
        });
      }
    }
    return origSend.apply(this, arguments);
  };
}"#,
        ),
        fn_scriptlet(
            "nano-setTimeout-booster.js",
            &["nano-stb.js", "nano-stb", "nano-setTimeout-booster"],
            r#"function lumenNanoStb(needle, delayMatch, boost) {
  const toRe = (s) => { if (!s) return null; try { const m = /^\/(.+)\/([dgimsuvy]*)$/.exec(s); return m ? new RegExp(m[1], m[2]) : new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); } catch (_) { return /$^/; } };
  const re = toRe(needle);
  const orig = window.setTimeout;
  const factor = Number(boost) || 0.05;
  window.setTimeout = function(fn, delay) {
    const src = typeof fn === 'function' ? fn.toString() : String(fn || '');
    const d = Number(delay || 0);
    const delayOk = !delayMatch || d === Number(delayMatch);
    if (delayOk && (!re || re.test(src))) {
      const args = Array.prototype.slice.call(arguments);
      args[1] = Math.max(0, Math.round(d * factor));
      return orig.apply(this, args);
    }
    return orig.apply(this, arguments);
  };
}"#,
        ),
    ]
}
