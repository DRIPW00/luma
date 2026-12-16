(function(){
  try {
    var host = (location.hostname || '').toLowerCase();
    if (host !== 'microsoftedge.microsoft.com' && host !== 'chromewebstore.google.com') return;

    var rawUa = navigator.userAgent || '';
    var edgMatch = rawUa.match(/(?:Edg|Chrome)\/([\d.]+)/);
    var fullVer = (edgMatch && edgMatch[1]) ? edgMatch[1] : '131.0.0.0';
    var major = fullVer.split('.')[0] || '131';
    if (rawUa.indexOf('WebView2') !== -1 || rawUa.indexOf('Edg/') === -1) {
      var cleanUa = rawUa.replace(/\s*WebView2\b/g, '');
      if (cleanUa.indexOf('Edg/') === -1) cleanUa += ' Edg/' + fullVer;
      try {
        Object.defineProperty(navigator, 'userAgent', { configurable: true, get: function(){ return cleanUa; } });
      } catch(_) {}
    }

    var origUad = navigator.userAgentData;
    var mapBrand = function(b) {
      if (!b) return b;
      return b.brand === 'Microsoft Edge WebView2' ? { brand: 'Microsoft Edge', version: b.version || major } : b;
    };
    var fixedBrands = (origUad && Array.isArray(origUad.brands) && origUad.brands.length)
      ? origUad.brands.map(mapBrand)
      : [
          { brand: 'Microsoft Edge', version: major },
          { brand: 'Chromium', version: major },
          { brand: 'Not_A Brand', version: '24' }
        ];
    if (!fixedBrands.some(function(b){ return b && b.brand === 'Microsoft Edge'; })) {
      fixedBrands.unshift({ brand: 'Microsoft Edge', version: major });
    }
    var fullList = [
      { brand: 'Microsoft Edge', version: fullVer },
      { brand: 'Chromium', version: fullVer },
      { brand: 'Not_A Brand', version: '24.0.0.0' }
    ];
    var proxyUad = {
      brands: fixedBrands,
      mobile: false,
      platform: (origUad && origUad.platform) ? origUad.platform : 'Windows',
      getHighEntropyValues: function(hints) {
        if (origUad && typeof origUad.getHighEntropyValues === 'function') {
          return origUad.getHighEntropyValues(hints).then(function(vals) {
            var out = Object.assign({}, vals || {});
            out.brands = fixedBrands;
            out.fullVersionList = (Array.isArray(out.fullVersionList) && out.fullVersionList.length)
              ? out.fullVersionList.map(mapBrand)
              : fullList;
            if (!out.uaFullVersion) out.uaFullVersion = fullVer;
            if (!out.platform) out.platform = 'Windows';
            if (!out.platformVersion) out.platformVersion = '15.0.0';
            if (!out.architecture) out.architecture = 'x86';
            if (!out.bitness) out.bitness = '64';
            return out;
          }).catch(function() {
            return { brands: fixedBrands, mobile: false, platform: 'Windows', platformVersion: '15.0.0', architecture: 'x86', bitness: '64', model: '', uaFullVersion: fullVer, fullVersionList: fullList };
          });
        }
        return Promise.resolve({
          brands: fixedBrands, mobile: false, platform: 'Windows', platformVersion: '15.0.0',
          architecture: 'x86', bitness: '64', model: '', uaFullVersion: fullVer, fullVersionList: fullList
        });
      },
      toJSON: function() { return { brands: fixedBrands, mobile: false, platform: 'Windows' }; }
    };
    try {
      Object.defineProperty(navigator, 'userAgentData', { configurable: true, get: function(){ return proxyUad; } });
    } catch(_) {}

    if (!window.chrome) window.chrome = {};
    if (!window.chrome.webstorePrivate) {
      window.chrome.webstorePrivate = {
        getBrowserLogin: function(cb){ if (cb) cb(''); },
        getStoreLogin: function(cb){ if (cb) cb(''); },
        getIsLauncherEnabled: function(cb){ if (cb) cb(false); },
        isInIncognitoMode: function(cb){ if (cb) cb(false); },
        // Lumen installs packages itself, so never let the store report an install.
        beginInstallWithManifest3: function(details, cb){ if (cb) cb('user_cancelled'); },
        completeInstall: function(id, cb){ if (cb) cb(); },
        getExtensionStatus: function(id, manifest, cb){ if (cb) cb('installable'); }
      };
    }
    if (!window.chrome.edgeMarketingPagePrivate) {
      window.chrome.edgeMarketingPagePrivate = {
        getFeatureFlags: function(cb){ if (cb) cb({}); }
      };
    }

    var currentExtId = function() {
      var m = (location.pathname || '').match(/\/([a-p]{32})(?:\/|$)/i);
      return m ? m[1].toLowerCase() : null;
    };
    var triggerLumenInstall = function(extId) {
      if (!extId) return;
      // The app checks that this comes from a store page, then shows progress in a new tab.
      window.chrome.webview.postMessage('lumen-install:' + location.href);
    };

    var enhanceStoreUi = function() {
      var extId = currentExtId();
      var pill = document.getElementById('lumen-store-install-pill');
      if (!extId) {
        if (pill) pill.remove();
        return;
      }
      var btns = document.querySelectorAll('button, [role="button"]');
      for (var i = 0; i < btns.length; i++) {
        var b = btns[i];
        if (!b || b.id === 'lumen-store-install-pill') continue;
        var txt = (b.innerText || b.textContent || '').trim().toLowerCase();
        if (txt === 'get' || txt === 'add extension' || txt === 'add to chrome' || txt === 'add to edge') {
          if (b.disabled) b.disabled = false;
          b.removeAttribute('disabled');
          b.setAttribute('aria-disabled', 'false');
          b.style.pointerEvents = 'auto';
          b.style.opacity = '1';
          b.style.cursor = 'pointer';
          if (txt === 'get' && !b.dataset.lumenLabeled) {
            b.dataset.lumenLabeled = '1';
            b.title = 'Install extension directly in Lumen';
          }
        }
      }
      if (!pill && document.body) {
        pill = document.createElement('button');
        pill.id = 'lumen-store-install-pill';
        pill.type = 'button';
        pill.textContent = 'Install in Lumen';
        pill.style.cssText = 'position:fixed;right:20px;bottom:20px;z-index:2147483647;padding:10px 16px;border:none;border-radius:999px;background:#0a84ff;color:#fff;font:600 13px/1 system-ui,-apple-system,Segoe UI,sans-serif;box-shadow:0 8px 24px rgba(0,0,0,0.32);cursor:pointer;';
        pill.addEventListener('click', function(e) {
          e.preventDefault();
          e.stopPropagation();
          triggerLumenInstall(currentExtId());
        });
        document.body.appendChild(pill);
      }
    };

    var handleStoreTrigger = function(e) {
      var extId = currentExtId();
      if (!extId) return;
      var btn = e.target && e.target.closest && e.target.closest('button, [role="button"]');
      if (!btn || btn.id === 'lumen-store-install-pill') return;
      var txt = (btn.innerText || btn.textContent || '').trim().toLowerCase();
      if (txt === 'get' || txt === 'add extension' || txt === 'add to chrome' || txt === 'add to edge') {
        e.preventDefault();
        e.stopPropagation();
        triggerLumenInstall(extId);
      }
    };
    document.addEventListener('click', handleStoreTrigger, true);

    var obsTimer = 0;
    var scheduleEnhance = function() {
      if (obsTimer) return;
      obsTimer = setTimeout(function() {
        obsTimer = 0;
        enhanceStoreUi();
      }, 120);
    };
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', function() {
        enhanceStoreUi();
        if (document.body && typeof MutationObserver === 'function') {
          new MutationObserver(scheduleEnhance).observe(document.body, { childList: true, subtree: true });
        }
      });
    } else {
      enhanceStoreUi();
      if (document.body && typeof MutationObserver === 'function') {
        new MutationObserver(scheduleEnhance).observe(document.body, { childList: true, subtree: true });
      }
    }
  } catch(_) {}
})();
