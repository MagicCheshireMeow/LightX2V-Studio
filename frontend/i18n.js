"use strict";
/* ==========================================================================
 * LightX2V Studio — 呈现层本地化运行时（i18n）
 * - 源文键字典：简体中文为内置源文，外挂语言包由 Rust 扫描 locales/*.json.br / *.json
 * - 只翻译界面呈现文本与可访问性属性（title / placeholder / aria-label / alt）
 * - 永不翻译用户数据：路径、URL、文件名、日志、提示词、命令预览（data-i18n-skip + 路径/文件名保护）
 * - MutationObserver 自动覆盖动态渲染内容；切换语言即时刷新，不重载、不丢状态
 * ========================================================================== */
(function () {
  const ATTRS = ["title", "placeholder", "aria-label", "alt"];
  const SKIP_SELECTOR = "script,style,textarea,code,pre.out,[data-i18n-skip]";
  const PATH_RE = /^(?:[A-Za-z]:[\\/]|\\\\|https?:\/\/|data:|file:)/;
  const FILE_RE = /^[^\s<>"'\\/]+\.(?:safetensors|gguf|json|png|jpe?g|webp|bmp|gif|mp4|mov|mkv|avi|webm|wav|mp3|flac|m4a|ogg|py|exe|zip|pt|bin|ckpt|txt|md|log|ya?ml|bat|ps1)\b/i;
  const PLACEHOLDER_RE = /\{([a-zA-Z_][a-zA-Z0-9_]*)\}/g;
  const HAN_RE = /[\u3400-\u9fff]/;

  const state = {
    lang: "zh-CN",
    compiled: {},     // code -> { exact: Map, patterns: Array<{ re, key, value }> }
    raw: {},          // code -> raw dict object
    missing: new Set(),
    observer: null,
  };
  const textSource = new WeakMap(); // Text -> 源文
  const textLast = new WeakMap();   // Text -> 上次输出
  const attrSource = new WeakMap(); // Element -> { attr: 源文 }
  const attrLast = new WeakMap();   // Element -> { attr: 上次输出 }

  const escRe = (s) => String(s).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

  function compile(dict) {
    const exact = new Map();
    const patterns = [];
    for (const rawKey of Object.keys(dict || {})) {
      // 键与界面文本统一折叠空白（换行/缩进在编译期与运行期都归一为单个空格）
      const key = String(rawKey).replace(/\s+/g, " ").trim();
      const value = String(dict[rawKey]);
      if (/\{[a-zA-Z_][a-zA-Z0-9_]*\}/.test(key)) {
        const groups = [];
        const src = escRe(key).replace(/\\\{([a-zA-Z_][a-zA-Z0-9_]*)\\\}/g, (_, name) => {
          groups.push(name);
          return "(.+?)";
        });
        patterns.push({ re: new RegExp("^" + src + "$"), groups, value, key });
      } else {
        exact.set(key, value);
      }
    }
    patterns.sort((a, b) => b.key.length - a.key.length);
    return { exact, patterns };
  }

  function fill(template, map) {
    return String(template).replace(PLACEHOLDER_RE, (m, name) => (Object.prototype.hasOwnProperty.call(map, name) ? map[name] : m));
  }

  function lookupCore(compiled, text) {
    if (compiled.exact.has(text)) return compiled.exact.get(text);
    for (const p of compiled.patterns) {
      const m = p.re.exec(text);
      if (!m) continue;
      const map = {};
      p.groups.forEach((name, i) => { map[name] = m[i + 1]; });
      return fill(p.value, map);
    }
    return null;
  }

  function lookup(trimmed) {
    if (!trimmed || state.lang === "zh-CN") return null;
    const compiled = state.compiled[state.lang];
    if (!compiled) return null;
    if (PATH_RE.test(trimmed) || FILE_RE.test(trimmed)) return null;
    if (!HAN_RE.test(trimmed)) return null;
    const norm = trimmed.replace(/\s+/g, " ");
    let out = lookupCore(compiled, trimmed);
    if (out == null && norm !== trimmed) out = lookupCore(compiled, norm);
    if (out == null) out = lookupCore(compiled, norm.replace(/^(\d+)[.、)）]\s*/, ""));
    if (out != null) return out;
    // 编号前缀（如「1. 下载 / 更新 …」）：翻译去掉编号后的剩余部分并保留前缀
    const nm = /^(\d+[.、)）]\s*)(\S.*)$/.exec(trimmed);
    if (nm) {
      const sub = lookupCore(compiled, nm[2].replace(/\s+/g, " "));
      if (sub != null) return nm[1] + sub;
    }
    if (trimmed.length <= 160) state.missing.add(trimmed);
    return null;
  }

  function translate(source) {
    if (typeof source !== "string" || !source) return source;
    if (state.lang === "zh-CN") return source;
    const trimmed = source.trim();
    if (!trimmed) return source;
    const out = lookup(trimmed);
    if (out == null) return source;
    return source.replace(trimmed, out);
  }

  function insideSkip(node) {
    const el = node.nodeType === 1 ? node : node.parentElement;
    if (!el || !el.closest) return true;
    return !!el.closest(SKIP_SELECTOR);
  }

  function processText(node) {
    if (!node || node.nodeType !== 3) return;
    if (insideSkip(node)) return;
    const cur = node.nodeValue;
    let src = textSource.get(node);
    if (src === undefined || (cur !== src && cur !== textLast.get(node))) {
      src = cur;
      textSource.set(node, src);
    }
    const out = translate(src);
    textLast.set(node, out);
    if (cur !== out) node.nodeValue = out;
  }

  function processAttr(el, attr) {
    if (!el || el.nodeType !== 1 || !el.hasAttribute(attr)) return;
    if (el.closest && el.closest("[data-i18n-skip]")) return;
    const cur = el.getAttribute(attr);
    let srcMap = attrSource.get(el);
    if (!srcMap) { srcMap = {}; attrSource.set(el, srcMap); }
    let lastMap = attrLast.get(el);
    if (!lastMap) { lastMap = {}; attrLast.set(el, lastMap); }
    if (srcMap[attr] === undefined || (cur !== srcMap[attr] && cur !== lastMap[attr])) {
      srcMap[attr] = cur;
    }
    const out = translate(srcMap[attr]);
    lastMap[attr] = out;
    if (cur !== out) el.setAttribute(attr, out);
  }

  function processElement(el) {
    if (!el || el.nodeType !== 1) return;
    if (el.closest && el.closest("[data-i18n-skip]")) return;
    for (const attr of ATTRS) processAttr(el, attr);
  }

  function processTree(root) {
    if (!root) return;
    if (root.nodeType === 3) { processText(root); return; }
    if (root.nodeType === 1) {
      if (root.matches && root.matches(SKIP_SELECTOR)) {
        // <textarea> 的内容属于用户输入（不翻译），但它的 placeholder / title / aria-label 仍是界面文案
        if (root.matches("textarea")) processElement(root);
        return;
      }
      processElement(root);
      if (root.matches && root.matches("[data-i18n-skip]")) return;
    }
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        if (node.nodeType === 1) {
          if (node.matches(SKIP_SELECTOR)) {
            if (node.matches("textarea")) processElement(node);
            return NodeFilter.FILTER_REJECT;
          }
          return NodeFilter.FILTER_ACCEPT;
        }
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    let n;
    while ((n = walker.nextNode())) {
      if (n.nodeType === 3) processText(n);
      else processElement(n);
    }
  }

  let scheduled = false;
  let pendingRoots = [];
  function schedule(root) {
    pendingRoots.push(root || document.body);
    if (scheduled) return;
    scheduled = true;
    Promise.resolve().then(() => {
      scheduled = false;
      const roots = pendingRoots;
      pendingRoots = [];
      for (const r of roots) {
        if (r && r.isConnected !== false) processTree(r);
      }
    });
  }

  function onMutations(muts) {
    for (const m of muts) {
      if (m.type === "childList") {
        if (m.addedNodes && m.addedNodes.length) {
          for (const n of m.addedNodes) {
            if (n.nodeType === 1 || n.nodeType === 3) schedule(n);
          }
        } else if (m.target && m.target.nodeType === 1) {
          processElement(m.target);
        }
      } else if (m.type === "characterData") {
        processText(m.target);
      } else if (m.type === "attributes") {
        processAttr(m.target, m.attributeName);
      }
    }
  }

  function startObserver() {
    // 2.9.2 优化：默认简体中文无需实时翻译动态 DOM，关闭全页 MutationObserver；
    // 切换其他语言时才启用，切回简体中文时断开。
    if (state.lang === "zh-CN" || state.observer) return;
    state.observer = new MutationObserver(onMutations);
    state.observer.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ATTRS,
    });
  }

  function stopObserver() {
    if (!state.observer) return;
    state.observer.disconnect();
    state.observer = null;
  }

  const I18n = {
    get language() { return state.lang; },
    get missing() { return state.missing; },
    compile,
    translate,
    t(source, vars) {
      let out = translate(String(source == null ? "" : source));
      if (vars && typeof vars === "object") {
        out = String(out).replace(PLACEHOLDER_RE, (m, name) => (Object.prototype.hasOwnProperty.call(vars, name) ? vars[name] : m));
      }
      return out;
    },
    setDictionary(code, dict) {
      if (!code || code === "zh-CN") return;
      state.raw[code] = dict || {};
      state.compiled[code] = compile(dict || {});
    },
    setLanguage(code) {
      state.lang = code || "zh-CN";
      state.missing.clear();
      document.documentElement.dataset.lang = state.lang;
      document.documentElement.lang = state.lang;
      if (state.lang === "zh-CN") stopObserver();
      else startObserver();
      processTree(document.body);
    },
    refresh(root) {
      if (state.lang === "zh-CN") return;
      if (root) processTree(root); else processTree(document.body);
    },
    start() {
      if (state.lang !== "zh-CN") {
        startObserver();
        processTree(document.body);
      }
    },
    auditKeys() {
      const out = {};
      Object.keys(state.raw).sort().forEach((code) => { out[code] = Object.keys(state.raw[code]).sort(); });
      return out;
    },
  };

  window.I18n = I18n;
  // 首帧前先扫一遍静态 DOM（此时 body 可能尚未解析完，DOMContentLoaded 后再补扫）
  document.addEventListener("DOMContentLoaded", () => {
    if (state.lang !== "zh-CN") processTree(document.body);
  });
})();