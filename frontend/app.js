"use strict";
/* ==========================================================================
 * LightX2V Studio — 前端逻辑（原生 JS，无构建步骤；通过 Tauri 2 global API 调用 Rust）
 * ========================================================================== */
(function () {
  // ---------------------------- Tauri 桥接 ----------------------------
  function getInvoke() {
    const t = window.__TAURI__;
    if (t && t.core && typeof t.core.invoke === "function") return t.core.invoke.bind(t.core);
    if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === "function") {
      return window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    }
    return null;
  }
  function getListen() {
    const t = window.__TAURI__;
    if (t && t.event && typeof t.event.listen === "function") return t.event.listen.bind(t.event);
    return null;
  }
  async function invoke(cmd, args) {
    const fn = getInvoke();
    if (!fn) throw new Error("Tauri 运行时不可用");
    return fn(cmd, args || {});
  }
  async function listen(event, handler) {
    const fn = getListen();
    if (!fn) return null;
    try { return await fn(event, handler); } catch (e) { console.warn("listen failed", event, e); return null; }
  }
  function waitForTauri(timeoutMs) {
    return new Promise((resolve) => {
      const started = Date.now();
      const tick = () => {
        if (getInvoke()) return resolve(true);
        if (Date.now() - started > timeoutMs) return resolve(false);
        setTimeout(tick, 60);
      };
      tick();
    });
  }

  // ---------------------------- 小工具 ----------------------------
  const $ = (id) => document.getElementById(id);
  const esc = (s) => String(s == null ? "" : s)
    .replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;").replace(/'/g, "&#39;");

  let toastTimer = null;
  function toast(msg, isErr) {
    const el = $("toast");
    if (!el) return;
    el.textContent = String(msg == null ? "" : msg);
    el.classList.toggle("err", !!isErr);
    el.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove("show"), isErr ? 4200 : 2800);
  }

  function fmtSize(bytes) {
    let v = Number(bytes) || 0;
    const units = ["B", "KB", "MB", "GB", "TB"];
    let i = 0;
    while (v >= 1024 && i < units.length - 1) { v /= 1024; i += 1; }
    return i === 0 ? `${v} B` : `${v.toFixed(1)} ${units[i]}`;
  }
  function pad2(n) { return String(n).padStart(2, "0"); }
  function fmtTime(ms) {
    if (!ms) return "—";
    const d = new Date(ms);
    const now = new Date();
    const sameDay = d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate();
    if (sameDay) return `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
    return `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  }
  function fmtElapsed(ms) {
    const total = Math.max(0, Math.floor((ms || 0) / 1000));
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const s = total % 60;
    return h > 0 ? `${h}:${pad2(m)}:${pad2(s)}` : `${pad2(m)}:${pad2(s)}`;
  }
  function fmtDuration(ms) {
    if (ms == null || ms < 0) return "";
    if (ms < 1000) return `${Math.round(ms)} 毫秒`;
    const sec = ms / 1000;
    if (sec < 60) return `${sec.toFixed(1)} 秒`;
    const m = Math.floor(sec / 60);
    const s = Math.round(sec % 60);
    if (m < 60) return `${m} 分 ${pad2(s)} 秒`;
    return `${Math.floor(m / 60)} 时 ${pad2(m % 60)} 分`;
  }
  function joinWin(dir, name) {
    if (!dir) return name;
    const sep = dir.includes("\\") || /^[A-Za-z]:/.test(dir) ? "\\" : "/";
    return dir.replace(/[\\/]+$/, "") + sep + name;
  }
  function baseName(p) {
    const parts = String(p || "").split(/[\\/]/);
    return parts[parts.length - 1] || "";
  }
  function debounce(fn, ms) {
    let timer = null;
    return function (...args) { clearTimeout(timer); timer = setTimeout(() => fn.apply(this, args), ms); };
  }

  // ---------------------------- 首帧前状态镜像（UX-SYS-01） ----------------------------
  const LS_KEYS = { theme: "lx.ui.theme", shell: "lx.ui.shellMode", lang: "lx.ui.lang", rail: "lx.ui.railCollapsed", minLevel: "lx.ui.minLevel", hwDock: "lx.ui.hwDockCollapsed" };
  function lsSet(key, value) {
    try { localStorage.setItem(key, String(value)); } catch (e) { /* 本地存储不可用时忽略 */ }
  }
  function lsGet(key) {
    try { return localStorage.getItem(key); } catch (e) { return null; }
  }

  // 异步按钮统一 busy 态：点击后禁用并 aria-busy，结束后恢复（UX-COMP-03）
  async function withBusy(btn, fn) {
    const el = typeof btn === "string" ? $(btn) : btn;
    if (el) {
      if (el.getAttribute("aria-busy") === "true" || el.disabled) return;
      el.setAttribute("aria-busy", "true");
      el.disabled = true;
    }
    try { return await fn(); }
    finally {
      if (el) {
        el.removeAttribute("aria-busy");
        el.disabled = false;
      }
    }
  }

  // 应用自建确认框（Promise）：禁止使用 Tauri 下被覆写为 async 的 window.confirm（UX-SYS-02）
  let confirmResolve = null;
  function askConfirm(opts) {
    const o = Object.assign({ title: "确认操作", body: "", okText: "确认", cancelText: "取消", danger: true }, opts || {});
    const dlg = $("confirmDialog");
    if (!dlg) return Promise.resolve(false);
    $("confirmTitle").textContent = o.title;
    $("confirmBody").textContent = o.body;
    $("confirmCancelBtn").textContent = o.cancelText;
    $("confirmOkBtn").textContent = o.okText;
    $("confirmOkBtn").className = (o.danger ? "danger" : "primary") + " confirm-ok";
    if (confirmResolve) { const prev = confirmResolve; confirmResolve = null; prev(false); }
    return new Promise((resolve) => {
      confirmResolve = resolve;
      dlg.returnValue = "";
      dlg.showModal();
      setTimeout(() => { try { $("confirmCancelBtn").focus(); } catch (e) {} }, 0);
    });
  }
  function settleConfirm(ok) {
    const dlg = $("confirmDialog");
    const res = confirmResolve;
    confirmResolve = null;
    if (dlg && dlg.open) dlg.close(ok ? "ok" : "cancel");
    if (res) res(!!ok);
  }

  async function copyText(text) {
    const s = String(text || "");
    if (!s) { toast("没有可复制的内容", true); return; }
    try {
      await navigator.clipboard.writeText(s);
      toast("已复制到剪贴板");
      return;
    } catch (e) { /* 退回 execCommand */ }
    const ta = document.createElement("textarea");
    ta.value = s;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    try {
      document.execCommand("copy");
      toast("已复制到剪贴板");
    } catch (e) { toast("复制失败，请手动选择文本复制", true); }
    ta.remove();
  }

  // ---------------------------- 常量 / 默认值 ----------------------------
  const H3_TASKS = ["t2av", "i2av", "l2av", "fl2av", "ref2av"];
  const TASK_TABS = [
    "t2v", "i2v", "flf2v", "s2v", "t2i", "i2i", "t2av", "i2av", "l2av", "fl2av", "ref2av",
    "refa2v", "refa2av", "sr"
  ];
  // 2.4.0：对齐上游 ModelTC/LightX2V main（registry.py RUNNER_MODULES + request_spec）当前有效 model_cls。
  // 旧名（wan2.2_moe_distill / wan2.2_ti2v / wan2.1_distill / hunyuan_video / qwen_image_edit / wan2.2_animate2_distill）
  // 已被上游 registry 重构移除，不再作为候选；蒸馏 / 量化 / LoRA 改为同 model_cls + 对应配置或 LoRA。
  const MODEL_CLASSES = [
    "wan2.1", "wan2.2", "wan2.2_moe", "wan2.2_s2v", "wan2.2_animate", "wan2.2_animate2_distilled",
    "wan2.1_vace", "wan2.2_moe_vace", "hunyuan_video_1.5", "seko_talk", "ltx2", "ltx2_5",
    "minimax_h3", "minimax_h3_animate", "minimax_h3_replace", "minimax_h3_subject_replace", "minimax_h3_remake",
    "minimax_h3_causal", "magi2", "magi2-preview",
    "qwen_image", "qwen_image_21", "minimax_h3_image", "ideogram", "moss_image", "hunyuan_image3",
    "z_image", "flux2", "longcat_image", "ernie_image",
    "relayvsr_x2", "relayvsr_x4", "swiftvr", "seedvr2"
  ];
  const H3_VIDEO_MODEL_RE = /^minimax_h3(_animate|_replace|_subject_replace|_remake)?$/i;
  const H3_EDIT_MODEL_RE = /^minimax_h3_(animate|replace|subject_replace|remake)$/i;
  const MAGI2_MODEL_RE = /^magi2(-preview)?$/i;
  // 官方 magi2（--seconds 等预设参数）与 magi2-preview（--size 高 宽 + 预览/精修参数，支持 negative_prompt）的请求规格不同
  const MAGI2_OFFICIAL_RE = /^magi2$/i;
  const MAGI2_PREVIEW_RE = /^magi2-preview$/i;
  const IMAGE_SIZE_ONLY_MODELS = ["moss_image", "ideogram", "hunyuan_image3"];
  const MODEL_NO_NEGATIVE = ["minimax_h3_causal", "ideogram", "hunyuan_image3", "magi2", "ltx2_5", "flux2"];
  function isH3VideoModel(cls) { return H3_VIDEO_MODEL_RE.test(String(cls || "").trim()); }
  function isH3EditModel(cls) { return H3_EDIT_MODEL_RE.test(String(cls || "").trim()); }
  function isMagi2Model(cls) { return MAGI2_MODEL_RE.test(String(cls || "").trim()); }
  function isMagi2OfficialModel(cls) { return MAGI2_OFFICIAL_RE.test(String(cls || "").trim()); }
  function isMagi2PreviewModel(cls) { return MAGI2_PREVIEW_RE.test(String(cls || "").trim()); }
  function isImageSizeOnlyModel(cls) { return IMAGE_SIZE_ONLY_MODELS.includes(String(cls || "").trim().toLowerCase()); }
  // H3 界面语义按任务 + 模型共同判定：i2av / t2av 同样属于 MAGI-2 / LTX-2，不能只看任务名
  function effectiveH3(task, cls) {
    if (!H3_TASKS.includes(task)) return false;
    const c = String(cls || "").trim();
    return !c || isH3VideoModel(c);
  }
  function acceptsNegativePrompt(task, cls) {
    if (task === "sr") return false;
    if (effectiveH3(task, cls)) return false;
    return !MODEL_NO_NEGATIVE.includes(String(cls || "").trim().toLowerCase());
  }
  const TASKS = [
    "t2v", "i2v", "flf2v", "s2v", "rs2v", "t2i", "i2i", "ti2i", "animate", "vace", "v2v",
    "ltx2_s2v", "v2av", "t2av", "i2av", "l2av", "fl2av", "ref2av", "refa2v", "refa2av", "sr"
  ];
  const TASK_KEYWORDS = {
    t2v: ["wan/wan_t2v", "wan22", "t2v"], i2v: ["wan_i2v", "wan22", "i2v"], flf2v: ["flf2v"],
    s2v: ["seko_talk", "wan22_s2v"], t2i: ["t2i"], i2i: ["i2i", "edit"], ti2i: ["ti2i", "hunyuan_image3"],
    rs2v: ["rs2v"], animate: ["animate"], vace: ["vace"], v2v: ["v2v"], ltx2_s2v: ["ltx2"], v2av: ["ltx2", "v2av"],
    t2av: ["t2av", "minimax_h3", "magi2", "ltx2"], i2av: ["i2av", "minimax_h3", "magi2", "ltx2"],
    l2av: ["minimax_h3"], fl2av: ["minimax_h3"], ref2av: ["minimax_h3"],
    refa2v: ["minimax_h3_causal", "refa2v"], refa2av: ["minimax_h3_causal", "refa2av"],
    sr: ["relayvsr", "swiftvr", "seedvr"]
  };
  const TASK_LABEL = {
    t2v: "文生视频", i2v: "图生视频", flf2v: "首尾帧", s2v: "音频生视频", t2i: "文生图", i2i: "图生图",
    ti2i: "图文生图", t2av: "文生音视频", i2av: "图生音视频", l2av: "尾帧音视频", fl2av: "首尾帧音视频",
    ref2av: "参考音视频", refa2v: "音频驱动视频", refa2av: "参考语音生视频", sr: "超分辨率",
    ltx2_s2v: "音频生音视频", v2av: "视频重绘", rs2v: "参考图生视频", animate: "角色动画", vace: "VACE 编辑", v2v: "视频转视频"
  };
  // 2.9.1：创作台页头按任务类型显示专属介绍（工作台 / 极简均通过 syncTaskTab 更新）
  const TASK_INTRO = {
    t2v: "文生视频（T2V）：只需写一段画面提示词，由 Wan2.1 / Wan2.2 等模型从零生成视频。适合创意镜头、空镜与概念短片，可搭配蒸馏 LoRA 减少推理步数。",
    i2v: "图生视频（I2V）：以首帧图片为起点，用提示词描述动作与运镜，让静态画面动起来。适合把插画、分镜或照片转成动态镜头。",
    flf2v: "首尾帧（FLF2V）：同时给出首帧与尾帧图片，由模型补全中间的过渡动作与运镜。适合精确控制起止画面，生成连贯的转场镜头。",
    s2v: "音频生视频（S2V）：上传一段人声或音频作为驱动，生成口型、表情与节奏同步的数字人视频（如 Seko Talk、Wan2.2 S2V）。",
    t2i: "文生图（T2I）：用文字提示生成超清图片，支持 Qwen-Image / MOSS-Image / Ideogram / HunyuanImage 等模型。适合海报、分镜与素材定帧。",
    i2i: "图生图（I2I）：在参考图基础上按提示词重绘或编辑，支持多图参考（Qwen-Image-Edit / FLUX.2 / LongCat 等）。适合风格迁移、局部修改与角色一致性创作。",
    t2av: "文生音视频（T2AV）：由文字同时生成画面与同步声音，支持 MiniMax-H3、MAGI-2、LTX-2.5 等模型。适合带对白、音效的完整短片镜头。",
    i2av: "图生音视频（I2AV）：以首帧图片加提示词驱动画面，并同步生成与画面对齐的声音（MiniMax-H3 / MAGI-2 / LTX-2.5）。",
    l2av: "尾帧音视频（L2AV）：给定尾帧图片与提示词，由 MiniMax-H3 反推并生成通向该尾帧的音视频片段，适合衔接固定落幅的镜头。",
    fl2av: "首尾帧音视频（FL2AV）：同时提供首帧与尾帧图片，由 MiniMax-H3 生成中间过渡画面与同步声音，兼顾起止构图与镜头连贯。",
    ref2av: "参考音视频（REF2AV）：用参考图片 / 视频 / 音频锁定人物、场景或风格后生成音视频；支持 MiniMax-H3、Singularity V3 与 H3 视频编辑（animate / replace / remake）。",
    refa2v: "音频驱动（REFA2V）：由 SenseNova-Realita 模型以输入音频驱动人物图像或视频，生成口型、表情与动作同步的数字人片段。",
    refa2av: "参考语音生视频（REFA2AV）：结合参考语音与提示词，由 SenseNova-Realita 生成人物说话的动作、表情与配套声音，适合口播与角色对白。",
    sr: "超分辨率（SR）：对图片或视频进行 2× / 4× 放大与细节修复，支持 RelayVSR、SwiftVR、SeedVR2。无需提示词，直接提升分辨率与清晰度。"
  };
  const TASK_INTRO_FALLBACK = "选择模型与配置，填写提示词与生成参数，由外部 LightX2V 环境执行推理（不打包引擎与模型）；支持 LoRA、MiniMax-H3 音视频任务与技能一键套用。";
  // 极简模式只暴露 4 个常用单次任务（参考 Tela Precision Minimalism 的 4 个任务导航）；
  // 其余任务（S2V / I2I / MiniMax-H3 5 类）仅工作台提供。
  const MIN_TASKS = ["t2v", "i2v", "flf2v", "t2i"];
  const MIN_TASK_META = {
    t2v: { name: "文生视频", desc: "文字直接生成视频", crumb: "文生视频 T2V" },
    i2v: { name: "图生视频", desc: "首帧图 + 提示词生成视频", crumb: "图生视频 I2V" },
    flf2v: { name: "首尾帧", desc: "首帧 / 尾帧过渡生成视频", crumb: "首尾帧 FLF2V" },
    t2i: { name: "文生图", desc: "文字生成超清图片", crumb: "文生图 T2I" }
  };

  // 可用模型清单与预设清单在仓库在线维护（models/index.json、presets/index.json）；
  // 软件每次启动拉取（GitHub 优先，CNB 托底），不在二进制中写死模型列表或内置预设内容。
  let MODEL_CATALOG = [];
  let CATALOG_SNAPSHOT = null;
  let CATALOG_SYNCING = false;
  let CATALOG_SYNC_PROMISE = null;
  let CATALOG_LOADED = false;

  function i18nText(source, vars) {
    return (window.I18n && typeof window.I18n.t === "function") ? window.I18n.t(source, vars) : source;
  }
  function singularityCatalogIndex() {
    return MODEL_CATALOG.findIndex((i) => i && i.hf === "DataifyResearch/Minimax-h3_Singularity_V3");
  }
  function baseModelCatalogIndex() {
    return MODEL_CATALOG.findIndex((i) => i && i.hf === "MiniMaxAI/MiniMax-H3");
  }
  function catalogSourceLabel(src) {
    const key = String(src || "").trim().toLowerCase();
    if (key === "github") return "GitHub";
    if (key === "cnb") return i18nText("CNB 托底");
    if (key === "cache") return i18nText("本地缓存");
    return key || i18nText("未同步");
  }
  function applyCatalogSnapshot(snap) {
    CATALOG_SNAPSHOT = snap || null;
    MODEL_CATALOG = (snap && Array.isArray(snap.models)) ? snap.models : [];
    CATALOG_LOADED = true;
  }
  function catalogSnapshotErrors(snap, err) {
    const list = [];
    if (err) list.push(String(err));
    if (snap) {
      if (snap.modelsError) list.push(String(snap.modelsError));
      if (snap.presetsError) list.push(String(snap.presetsError));
      if (Array.isArray(snap.presetErrors)) snap.presetErrors.forEach((x) => { if (x) list.push(String(x)); });
    }
    return list;
  }
  async function loadRepositoryCatalogCache() {
    try {
      applyCatalogSnapshot(await invoke("repositoryCatalog"));
    } catch (e) {
      CATALOG_SNAPSHOT = {
        models: [], presets: [],
        modelsError: i18nText("读取本地清单缓存失败：{e}", { e: String(e) }),
        presetsError: "", presetErrors: [], lastSyncAt: ""
      };
      MODEL_CATALOG = [];
      CATALOG_LOADED = true;
    }
    renderCatalogStatus();
  }
  function renderCatalogStatus() {
    const el = $("catalogSyncStatus");
    const btn = $("modelsCatalogRefreshBtn");
    if (btn) {
      btn.disabled = CATALOG_SYNCING;
      btn.textContent = i18nText(CATALOG_SYNCING ? "刷新中…" : "刷新清单");
    }
    if (!el) return;
    if (CATALOG_SYNCING) {
      el.innerHTML = `<span class="hint">${esc(i18nText("正在从仓库在线拉取模型清单与预设（GitHub 优先，CNB 托底）…"))}</span>`;
      return;
    }
    const s = CATALOG_SNAPSHOT || {};
    const models = Array.isArray(s.models) ? s.models.length : 0;
    const presets = Array.isArray(s.presets) ? s.presets : [];
    const cachedPresets = presets.filter((p) => p && p.cached).length;
    const parts = [];
    if (models > 0) parts.push(i18nText("模型清单 {n} 项 · 来源 {s}", { n: models, s: catalogSourceLabel(s.modelsSource) }));
    else if (!s.modelsError) parts.push(i18nText("模型清单为空"));
    if (presets.length) parts.push(i18nText("预设 {c}/{d} 已缓存", { c: cachedPresets, d: presets.length }));
    if (s.lastSyncAt) parts.push(i18nText("同步于 {t}", { t: s.lastSyncAt }));
    let html = parts.length
      ? `<span class="hint">${esc(parts.join(" · "))}</span>`
      : `<span class="hint">${esc(i18nText("尚未同步在线清单（GitHub 优先，CNB 托底）"))}</span>`;
    const errs = [];
    if (s.modelsError) errs.push(String(s.modelsError));
    if (s.presetsError) errs.push(String(s.presetsError));
    if (Array.isArray(s.presetErrors)) s.presetErrors.forEach((x) => { if (x) errs.push(String(x)); });
    if (errs.length) {
      const more = errs.length > 1 ? esc(i18nText("（另 {n} 项）", { n: errs.length - 1 })) : "";
      html += ` <span class="err-t" title="${esc(errs.join("；"))}">· ${esc(i18nText(errs[0]))}${more}</span>`;
    }
    el.innerHTML = html;
  }
  function finishCatalogRefresh(snap, err, manual) {
    if (snap) {
      applyCatalogSnapshot(snap);
    } else {
      const prev = CATALOG_SNAPSHOT || { models: [], presets: [], modelsError: "", presetsError: "", presetErrors: [], lastSyncAt: "" };
      CATALOG_SNAPSHOT = Object.assign({}, prev, {
        modelsError: prev.modelsError || i18nText("在线同步失败：{e}", { e: err })
      });
      CATALOG_LOADED = true;
    }
    CATALOG_SYNCING = false;
    renderCatalogStatus();
    if (typeof updateAssetCounts === "function") updateAssetCounts();
    if (currentPage === "models") { renderCatalog(); renderCtxModels(); }
    if (currentPage === "assets") renderAssetModels();
    if (manual) {
      const errs = catalogSnapshotErrors(snap, err);
      const hasModels = !!(CATALOG_SNAPSHOT && Array.isArray(CATALOG_SNAPSHOT.models) && CATALOG_SNAPSHOT.models.length);
      const ok = errs.length === 0 && hasModels;
      toast(ok ? i18nText("模型清单与预设已刷新") : i18nText("在线刷新失败，请检查网络或稍后重试"), !ok);
    }
    return CATALOG_SNAPSHOT;
  }
  async function refreshRepositoryCatalog(manual) {
    // 复用/等待进行中的同步，避免启动同步未结束时按钮或旗标操作拿到旧的空清单。
    if (CATALOG_SYNC_PROMISE) {
      const snap = await CATALOG_SYNC_PROMISE.catch(() => CATALOG_SNAPSHOT);
      if (manual) {
        const errs = catalogSnapshotErrors(snap, "");
        const hasModels = !!(snap && Array.isArray(snap.models) && snap.models.length);
        const ok = errs.length === 0 && hasModels;
        toast(ok ? i18nText("模型清单与预设已刷新") : i18nText("在线刷新失败，请检查网络或稍后重试"), !ok);
      }
      return snap;
    }
    CATALOG_SYNCING = true;
    renderCatalogStatus();
    if (currentPage === "models") renderCatalog();
    const run = (async () => {
      let snap = null;
      let err = "";
      try {
        snap = await invoke("syncRepositoryCatalog");
      } catch (e) {
        err = String(e);
      }
      const result = finishCatalogRefresh(snap, err, manual);
      try { await refreshSingularityStatus(); } catch (e) {}
      return result;
    })();
    CATALOG_SYNC_PROMISE = run;
    try {
      return await run;
    } finally {
      if (CATALOG_SYNC_PROMISE === run) CATALOG_SYNC_PROMISE = null;
      if (CATALOG_SYNCING) { CATALOG_SYNCING = false; renderCatalogStatus(); }
    }
  }

  const DL_SOURCE_LABEL = { auto: "自动探测", huggingface: "HuggingFace", "hf-mirror": "hf-mirror 镜像", modelscope: "ModelScope" };

  // 表单字段 ↔ DOM id（refImagePaths 等为多行数组字段，单独处理）
  const TEXT_FIELDS = {
    modelCls: "modelCls",
    task: "task",
    modelPath: "modelPath",
    configJson: "configJson",
    prompt: "prompt",
    negativePrompt: "negativePrompt",
    imagePath: "imagePath",
    lastFramePath: "lastFramePath",
    audioPath: "audioPath",
    videoPath: "videoPath",
    aspectRatio: "aspectRatio",
    seconds: "seconds",
    fps: "fps",
    referenceGroups: "referenceGroups",
    imageQuality: "imageQuality",
    srRatio: "srRatio",
    outputDir: "outputDir",
    outputName: "outputName",
    modelVariant: "modelVariant",
    extraArgs: "extraArgs"
  };
  const NUMBER_FIELDS = {
    width: "width",
    height: "height",
    numFrames: "numFrames",
    seed: "seed",
    inferSteps: "inferSteps"
  };

  const DEFAULT_FORM = {
    task: "t2v", modelCls: "wan2.1", modelPath: "", configJson: "", prompt: "",
    negativePrompt: "", imagePath: "", lastFramePath: "", audioPath: "", videoPath: "",
    refImagePaths: [], refVideoPaths: [], refAudioPaths: [],
    width: 832, height: 480, numFrames: 81, seed: 42, inferSteps: 0,
    aspectRatio: "16:9",
    seconds: "10.0", fps: "25", resolution: "", progressiveResolution: false, referenceGroups: "",
    imageQuality: "", srRatio: "",
    outputDir: "", outputName: "output.mp4",
    usePromptEnhancer: false, modelVariant: "", extraArgs: "",
    loras: [], loraMode: ""
  };

  // 安装步骤（与后端 installer::STEPS 对应；用于首屏占位）
  const INSTALL_STEPS = [
    { id: "engine", title: "下载 / 更新 LightX2V 引擎源码", status: "pending", message: "" },
    { id: "python", title: "准备基础 Python（3.10–3.12）", status: "pending", message: "" },
    { id: "venv", title: "创建独立虚拟环境 venv", status: "pending", message: "" },
    { id: "torch", title: "安装 PyTorch（按后端选择 CUDA / XPU / CPU）", status: "pending", message: "" },
    { id: "lightx2v", title: "安装 LightX2V 及依赖（pip install -e）", status: "pending", message: "" }
  ];
  const INSTALL_STEP_STATUS_TEXT = { pending: "待执行", running: "进行中…", success: "完成", skipped: "已跳过", warning: "完成（有警告）", failed: "失败" };
  const INSTALL_STEP_ICON = { pending: "○", success: "✓", skipped: "–", warning: "!", failed: "✕" };

  // ---------------------------- 全局状态 ----------------------------
  let INFO = null;
  let CONFIG = null;
  let ENV = null;
  let CONFIG_FILES = [];
  let MODEL_DIRS = [];
  let QUEUE = { tasks: [], current: null, queuedCount: 0, runningCount: 0 };
  let RUN = makeRunState();
  let PREVIEW = null;
  let LAST_RESULT = null;
  let LAST_AUTO_CONFIG = "";
  let DL_SOURCE = "auto";
  // 2.6.0：模型下载任务（download-tasks.json 持久化）+ 模型目录可用空间
  let DL_JOBS = [];
  // 2.9.2：按模型维度记录正在保存配置 / 探测下载源 / 启动的任务，允许不同模型并行启动
  const DL_STARTING = new Set();
  let DL_CONCURRENCY = 3;
  let DL_UI_RAF = 0;
  let CATALOG_JOB_SIG = "";
  let HF_CLI_MODULE = "";
  let HF_CLI_MODULE_PY = "";
  let HF_CLI_PROBE = null;
  let DISK_FREE = null;
  let DISK_FREE_DIR = "";
  let saveTimer = null;
  let previewTimer = null;
  let previewToken = 0;
  let elapsedTimer = null;
  let currentPage = "generate";
  let isMaximized = false;
  let FORM_LORAS = [];
  let LORA_FILES = [];
  let SKILLS = [];
  let SKILL_VIEW_IDX = -1;
  let ENGINE_STATUS = null;
  let INSTALL = { state: "idle", runId: "", steps: INSTALL_STEPS.map((s) => Object.assign({}, s)), startedAt: 0, endedAt: null, error: "", seq: 0, envApplied: false };
  let installTimer = null;
  let SING_STATUS = null;
  let SING_PROGRESS = null;
  let SING_BUSY = false;
  let SING_LAST_ERROR = "";
  const SING_PRESET_CONFIG = "configs/minimax_h3/minimax_h3_singularity_v3.json";
  // 2.0 双模式 / 资产中心 / 舞台状态
  let WORKS = [];
  let ASSET_TAB = "works";
  let ASSET_WORK_VIEW = [];
  let PROMPT_VIEW = [];
  const ASSET_SEL = { works: new Set(), refs: new Set(), prompts: new Set() };
  let ASSET_BULK_BUSY = false;
  let STAGE_WORK = null;
  let PICK_TARGET = null;
  let PICK_SELECTED = new Set();
  // 2.9.2：预览图 LRU 缓存（最多 16 张且总字符预算 64MB，按 base64 近似 2 字节/字符计）+ 并发上限 3 的整图读取队列
  // 2.9.2 追加修正：缓存 key 带文件版本（mtime+size）；同路径覆盖后自动失效，删除作品时清理全部版本条目。
  const WORK_IMG_CACHE = new Map();
  const WORK_IMG_CACHE_MAX = 16;
  const WORK_IMG_CACHE_MAX_BYTES = 64 * 1024 * 1024;
  let WORK_IMG_CACHE_BYTES = 0;
  const WORK_IMG_INFLIGHT = new Map();
  const IMG_READ_QUEUE = [];
  const IMG_READ_CONCURRENCY = 3;
  let IMG_READ_ACTIVE = 0;

  function workImageBytes(url) {
    return String(url || "").length * 2;
  }

  function workImageVersion(w) {
    return `${Number(w && w.modifiedMs) || 0}:${Number(w && w.sizeBytes) || 0}`;
  }

  function cacheGetWorkImage(key) {
    if (!WORK_IMG_CACHE.has(key)) return "";
    const entry = WORK_IMG_CACHE.get(key);
    WORK_IMG_CACHE.delete(key);
    WORK_IMG_CACHE.set(key, entry);
    return entry.url;
  }

  function cacheSetWorkImage(key, url) {
    if (!url) return;
    if (WORK_IMG_CACHE.has(key)) {
      WORK_IMG_CACHE_BYTES -= WORK_IMG_CACHE.get(key).bytes || 0;
      WORK_IMG_CACHE.delete(key);
    }
    const bytes = workImageBytes(url);
    if (bytes > WORK_IMG_CACHE_MAX_BYTES) return;
    WORK_IMG_CACHE.set(key, { url, bytes });
    WORK_IMG_CACHE_BYTES += bytes;
    while (WORK_IMG_CACHE.size > WORK_IMG_CACHE_MAX || WORK_IMG_CACHE_BYTES > WORK_IMG_CACHE_MAX_BYTES) {
      const oldest = WORK_IMG_CACHE.keys().next().value;
      const old = WORK_IMG_CACHE.get(oldest);
      WORK_IMG_CACHE.delete(oldest);
      WORK_IMG_CACHE_BYTES -= (old && old.bytes) || 0;
    }
  }

  function cacheDropWorkImage(path) {
    const base = normKey(path);
    for (const key of Array.from(WORK_IMG_CACHE.keys())) {
      if (key === base || key.startsWith(base + "|")) {
        const old = WORK_IMG_CACHE.get(key);
        WORK_IMG_CACHE.delete(key);
        WORK_IMG_CACHE_BYTES -= (old && old.bytes) || 0;
      }
    }
    if (WORK_IMG_CACHE_BYTES < 0) WORK_IMG_CACHE_BYTES = 0;
  }

  function pumpImageReadQueue() {
    while (IMG_READ_ACTIVE < IMG_READ_CONCURRENCY && IMG_READ_QUEUE.length) {
      const task = IMG_READ_QUEUE.shift();
      IMG_READ_ACTIVE++;
      invoke("readImageDataUrl", { path: task.path })
        .then(task.resolve, task.reject)
        .finally(() => { IMG_READ_ACTIVE--; pumpImageReadQueue(); });
    }
  }

  function readImageCached(path, version) {
    const ver = (version === undefined || version === null) ? "" : String(version);
    const key = normKey(path) + (ver ? "|" + ver : "");
    const hit = cacheGetWorkImage(key);
    if (hit) return Promise.resolve(hit);
    if (WORK_IMG_INFLIGHT.has(key)) return WORK_IMG_INFLIGHT.get(key);
    const promise = new Promise((resolve, reject) => {
      IMG_READ_QUEUE.push({ path, resolve, reject });
      pumpImageReadQueue();
    }).then((url) => {
      cacheSetWorkImage(key, url);
      return url;
    }).finally(() => {
      WORK_IMG_INFLIGHT.delete(key);
    });
    WORK_IMG_INFLIGHT.set(key, promise);
    return promise;
  }

  function runKindLabel(kind) {
    return kind === "download" ? "模型下载" : kind === "prep" ? "Singularity V3 准备" : "推理生成";
  }

  function makeRunState() {
    return { active: false, kind: "", taskId: "", name: "", startedAt: 0, lines: [], lastSeq: 0, lastProgress: "" };
  }

  // ---------------------------- 配置与表单 ----------------------------
  function splitLines(text) {
    return String(text == null ? "" : text).split(/\r?\n/).map((s) => s.trim()).filter((s) => s.length > 0);
  }
  function slugifyJs(input) {
    return String(input || "").trim().toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 48);
  }
  function normalizeLora(l) {
    const raw = l || {};
    const strength = Number(raw.strength);
    let alpha = raw.alpha;
    if (alpha === null || alpha === undefined || alpha === "") alpha = null;
    else {
      alpha = Math.round(Number(alpha));
      if (!Number.isFinite(alpha)) alpha = null;
    }
    return {
      path: String(raw.path || "").trim(),
      strength: Number.isFinite(strength) ? strength : 1.0,
      alpha
    };
  }

  function ensureConfigShape() {
    if (!CONFIG) return;
    CONFIG.env = CONFIG.env || {};
    CONFIG.ui = CONFIG.ui || {};
    CONFIG.install = Object.assign({
      engineSource: "ghproxy", customEngineUrl: "", torchCuda: "auto", torchMirror: "nju",
      pypiMirror: "tuna", customPypiUrl: "", basePython: "",
      forceEngine: false, reinstall: false, skipTorch: false, skipLightx2v: false
    }, CONFIG.install || {});
    CONFIG.generate = Object.assign({}, DEFAULT_FORM, CONFIG.generate || {});
    for (const k of Object.keys(DEFAULT_FORM)) {
      if (CONFIG.generate[k] === undefined || CONFIG.generate[k] === null) CONFIG.generate[k] = DEFAULT_FORM[k];
    }
    for (const k of ["refImagePaths", "refVideoPaths", "refAudioPaths", "loras"]) {
      if (!Array.isArray(CONFIG.generate[k])) CONFIG.generate[k] = [];
    }
    CONFIG.generate.loras = CONFIG.generate.loras.map(normalizeLora);
    if (!String(CONFIG.generate.seconds || "").trim()) CONFIG.generate.seconds = "10.0";
    if (!String(CONFIG.generate.fps || "").trim()) CONFIG.generate.fps = "25";
    CONFIG.env.cliMode = CONFIG.env.cliMode || "auto";
    CONFIG.env.deviceBackend = CONFIG.env.deviceBackend || "auto";
    CONFIG.env.cudaDevices = CONFIG.env.cudaDevices === undefined ? "0" : CONFIG.env.cudaDevices;
    CONFIG.env.extraEnv = CONFIG.env.extraEnv || "";
    CONFIG.env.outputDir = CONFIG.env.outputDir || (INFO ? INFO.outputsDir : "");
    CONFIG.env.engineDir = CONFIG.env.engineDir || "";
    CONFIG.env.runtimeDir = CONFIG.env.runtimeDir || "";
    CONFIG.ui.theme = CONFIG.ui.theme || "system";
    CONFIG.ui.page = CONFIG.ui.page || "generate";
    if (!["auto", "huggingface", "hf-mirror", "modelscope"].includes(CONFIG.ui.dlSource)) CONFIG.ui.dlSource = "auto";
    CONFIG.ui.shellMode = CONFIG.ui.shellMode === "workbench" ? "workbench" : "minimal";
    CONFIG.ui.minLevel = CONFIG.ui.minLevel === "pro" ? "pro" : "beginner";
    if (typeof CONFIG.ui.lang !== "string" || !/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(CONFIG.ui.lang)) CONFIG.ui.lang = "zh-CN";
    if (typeof CONFIG.ui.railCollapsed !== "boolean") CONFIG.ui.railCollapsed = false;
    if (!["works", "refs", "prompts", "models"].includes(CONFIG.ui.assetTab)) CONFIG.ui.assetTab = "works";
    CONFIG.library = CONFIG.library || {};
    if (!Array.isArray(CONFIG.library.refs)) CONFIG.library.refs = [];
    if (!Array.isArray(CONFIG.library.prompts)) CONFIG.library.prompts = [];
    if (!Array.isArray(CONFIG.library.favorites)) CONFIG.library.favorites = [];
    if (!Array.isArray(CONFIG.library.extraWorkDirs)) CONFIG.library.extraWorkDirs = [];
    CONFIG.ui.dlConcurrency = Math.max(1, Math.min(6, Math.round(Number(CONFIG.ui.dlConcurrency) || 3)));
    DL_SOURCE = CONFIG.ui.dlSource;
    DL_CONCURRENCY = CONFIG.ui.dlConcurrency;
    ASSET_TAB = CONFIG.ui.assetTab || "works";
  }

  function collectForm() {
    const f = {};
    for (const [key, id] of Object.entries(TEXT_FIELDS)) {
      const el = $(id);
      f[key] = el ? el.value : "";
    }
    for (const [key, id] of Object.entries(NUMBER_FIELDS)) {
      const el = $(id);
      const raw = el ? el.value.trim() : "";
      let num = raw === "" ? 0 : Math.round(Number(raw));
      if (!Number.isFinite(num)) num = 0;
      f[key] = num;
    }
    f.refImagePaths = splitLines($("refImagePaths").value);
    f.refVideoPaths = splitLines($("refVideoPaths").value);
    f.refAudioPaths = splitLines($("refAudioPaths").value);
    // resolution：官方 MAGI-2 用 magiResolution 下拉（540p/720p），Qwen-Image-2.1 用 qwenResolution 整数输入；
    // magi2-preview 不传 --resolution / --progressive_resolution / --reference_groups（只传 --size 高 宽）
    const magiForm = isMagi2OfficialModel(f.modelCls);
    const h3ImageForm = /^minimax_h3_image$/i.test(String(f.modelCls || "").trim());
    f.resolution = magiForm
      ? (($("magiResolution") && $("magiResolution").value) || "720p")
      : (($("qwenResolution") && $("qwenResolution").value.trim()) || "");
    f.progressiveResolution = magiForm && !!($("progressiveResolution") && $("progressiveResolution").checked);
    // 与当前模型 / 任务无关的隐藏字段不提交，避免把旧值传给上游触发额外告警
    f.referenceGroups = magiForm && $("referenceGroups") ? $("referenceGroups").value : "";
    f.imageQuality = h3ImageForm && $("imageQuality") ? $("imageQuality").value : "";
    f.srRatio = f.task === "sr" && $("srRatio") ? $("srRatio").value : "";
    f.loras = FORM_LORAS.map((l) => Object.assign({}, l));
    f.loraMode = $("loraMode").value || "";
    f.usePromptEnhancer = $("usePromptEnhancer").checked;
    return f;
  }

  function applyFormToUI(form) {
    for (const [key, id] of Object.entries(TEXT_FIELDS)) {
      const el = $(id);
      if (el) el.value = form[key] == null ? "" : form[key];
    }
    for (const [key, id] of Object.entries(NUMBER_FIELDS)) {
      const el = $(id);
      if (el) el.value = form[key] == null ? 0 : form[key];
    }
    $("refImagePaths").value = (form.refImagePaths || []).join("\n");
    $("refVideoPaths").value = (form.refVideoPaths || []).join("\n");
    $("refAudioPaths").value = (form.refAudioPaths || []).join("\n");
    if ($("magiResolution")) {
      const r = String(form.resolution || "").trim();
      $("magiResolution").value = (r === "540p" || r === "720p") ? r : "720p";
    }
    if ($("qwenResolution")) {
      const r = String(form.resolution || "").trim();
      $("qwenResolution").value = isMagi2Model(form.modelCls) ? "" : (/^\d+$/.test(r) ? r : "");
    }
    if ($("progressiveResolution")) $("progressiveResolution").checked = !!form.progressiveResolution;
    FORM_LORAS = Array.isArray(form.loras) ? form.loras.map(normalizeLora) : [];
    renderLoras();
    $("loraMode").value = form.loraMode || "";
    $("usePromptEnhancer").checked = !!form.usePromptEnhancer;
    syncSizePreset();
    syncRatioButtons();
    syncTaskTab();
    applyTaskVisibility();
    updateFramesHint();
    updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
    updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview");
  }

  function currentRequest() {
    const form = collectForm();
    CONFIG.generate = form;
    const env = CONFIG.env || {};
    return Object.assign({}, DEFAULT_FORM, form, {
      lightx2vDir: env.lightx2vDir || "",
      pythonExe: (ENV && ENV.python && ENV.python.resolved) || env.pythonExe || "",
      cudaDevices: env.cudaDevices || "",
      deviceBackend: (ENV && ENV.backend) || env.deviceBackend || "auto",
      extraEnv: env.extraEnv || "",
      cliMode: env.cliMode || "auto",
      outputDir: (form.outputDir || "").trim() || env.outputDir || (INFO ? INFO.outputsDir : "")
    });
  }

  async function saveConfigNow() {
    if (!CONFIG) return null;
    CONFIG.generate = collectForm();
    try {
      CONFIG = await invoke("saveConfig", { cfg: CONFIG });
      return CONFIG;
    } catch (e) {
      console.warn("saveConfig failed", e);
      return null;
    }
  }

  function scheduleSave() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => { saveTimer = null; saveConfigNow(); }, 650);
  }

  // ---------------------------- 预览 ----------------------------
  function schedulePreview() {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(() => { previewTimer = null; refreshPreview(); }, 240);
  }

  async function refreshPreview() {
    if (!CONFIG) return;
    const token = ++previewToken;
    try {
      const res = await invoke("buildPreview", { req: currentRequest() });
      if (token !== previewToken) return;
      PREVIEW = res;
      renderPreview(res);
    } catch (e) {
      if (token !== previewToken) return;
      PREVIEW = null;
      $("cmdPreview").textContent = "预览失败：" + String(e);
      updateActionState();
    }
  }

  function noteHtml(kind, text) {
    const prefix = kind === "err" ? "✘" : kind === "warn" ? "⚠" : "ℹ";
    return `<div class="note ${kind}"><span>${prefix}</span><span>${esc(text)}</span></div>`;
  }

  function renderPreview(res) {
    $("cmdPreview").textContent = res.display || "—";
    const notes = [];
    (res.errors || []).forEach((m) => notes.push(noteHtml("err", m)));
    (res.warnings || []).forEach((m) => notes.push(noteHtml("warn", m)));
    (res.notes || []).forEach((m) => notes.push(noteHtml("info", m)));
    const box = $("previewNotes");
    if (notes.length) {
      box.innerHTML = notes.join("");
      box.hidden = false;
    } else {
      box.innerHTML = "";
      box.hidden = true;
    }
    $("outputPathHint").textContent = "最终输出：" + (res.outputPath || "—");
    updateActionState();
  }

  function updateActionState() {
    const ok = !!(PREVIEW && PREVIEW.ok);
    const busy = !!(RUN.active || (QUEUE && QUEUE.current));
    $("runBtn").disabled = !ok || busy;
    $("enqueueBtn").disabled = !ok;
    $("stopBtn").disabled = !busy;
    const minBlocked = currentShell() === "minimal" && !isMinTaskSupported();
    if ($("minRunBtn")) $("minRunBtn").disabled = !ok || busy || minBlocked;
    if ($("minStopBtn")) { $("minStopBtn").hidden = !busy; $("minStopBtn").disabled = !busy; }
    if (RUN.active) { syncMinStatus(); return; }
    const st = $("statusText");
    if (busy) {
      st.textContent = "队列中有任务正在运行…";
      st.className = "status run";
      syncMinStatus();
      return;
    }
    const dlSummary = downloadSummaryText();
    if (dlSummary) {
      st.textContent = dlSummary;
      st.className = "status run";
      syncMinStatus();
      return;
    }
    if (!ok && PREVIEW) {
      st.textContent = `请修正 ${(PREVIEW.errors || []).length} 项参数错误`;
      st.className = "status err";
      syncMinStatus();
      return;
    }
    if (LAST_RESULT) {
      st.textContent = LAST_RESULT.text;
      st.className = "status " + LAST_RESULT.cls;
      syncMinStatus();
      return;
    }
    st.textContent = ok ? "就绪 · 可开始生成" : "就绪";
    st.className = ok ? "status ok" : "status";
    syncMinStatus();
  }

  function syncMinStatus() {
    const st = $("statusText"), mst = $("minStatusText");
    if (st && mst) { mst.textContent = st.textContent; mst.className = st.className; }
    if ($("minRunBtn")) $("minRunBtn").disabled = $("runBtn").disabled || !isMinTaskSupported();
    if (currentShell() === "minimal" && !isMinTaskSupported() && mst) {
      mst.textContent = "当前任务仅工作台可用";
      mst.className = "status warn";
    }
  }

  function isMinTaskSupported() {
    return MIN_TASKS.includes(($("task").value || "").trim());
  }

  // ---------------------------- 表单交互 ----------------------------
  function onFormChanged() {
    LAST_RESULT = null;
    if (CONFIG) CONFIG.generate = collectForm();
    updateFramesHint();
    updatePromptCount();
    updateActionState();
    scheduleSave();
    schedulePreview();
  }

  // ---------------------------- 2.5 提示词计数 / 放大编辑对话框 ----------------------------
  function updatePromptCount() {
    const src = $("prompt");
    const text = src ? String(src.value || "") : "";
    const lines = text ? text.split(/\r?\n/).length : 0;
    if ($("promptCount")) $("promptCount").textContent = `${text.length} 字`;
    if ($("promptLines")) $("promptLines").textContent = `${lines} 行`;
    return { chars: text.length, lines };
  }

  function updatePromptExpandMeta() {
    const area = $("promptExpandArea");
    const text = area ? String(area.value || "") : "";
    const lines = text ? text.split(/\r?\n/).length : 0;
    if ($("promptExpandMeta")) $("promptExpandMeta").textContent = `${text.length} 字 · ${lines} 行`;
  }

  function openPromptExpandDialog() {
    const src = $("prompt"), dlg = $("promptExpandDialog"), area = $("promptExpandArea");
    if (!src || !dlg || !area) return;
    if (!dlg.open) {
      area.value = src.value || "";
      updatePromptExpandMeta();
      dlg.showModal();
    }
    setTimeout(() => {
      try { area.focus(); area.setSelectionRange(area.value.length, area.value.length); } catch (e) { /* ignore */ }
    }, 0);
  }

  function applyPromptExpand() {
    const src = $("prompt"), dlg = $("promptExpandDialog"), area = $("promptExpandArea");
    if (!src || !area) return;
    const next = String(area.value || "");
    if (src.value !== next) {
      src.value = next;
      src.dispatchEvent(new Event("input", { bubbles: true }));
    } else {
      updatePromptCount();
    }
    if (dlg && dlg.open) dlg.close("apply");
    toast("提示词已更新");
  }

  // 双击空白区域判定：用离屏镜像测量文本每行实际占用矩形，只有点在文字之外才打开放大编辑
  function isPromptBlankDblClick(el, ev) {
    const text = String(el.value || "");
    if (!text) return true;
    const cs = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    const padL = parseFloat(cs.paddingLeft) || 0;
    const padT = parseFloat(cs.paddingTop) || 0;
    const padR = parseFloat(cs.paddingRight) || 0;
    const x = ev.clientX - rect.left - (el.clientLeft || 0) - padL + el.scrollLeft;
    const y = ev.clientY - rect.top - (el.clientTop || 0) - padT + el.scrollTop;
    if (x < 0 || y < 0) return true;
    const mirror = document.createElement("div");
    const width = Math.max(20, rect.width - (el.clientLeft || 0) - (el.clientRight || 0) - padL - padR);
    mirror.style.cssText = "position:fixed;left:-99999px;top:0;visibility:hidden;pointer-events:none;margin:0;border:0;padding:0;box-sizing:border-box;white-space:pre-wrap;overflow-wrap:break-word;word-break:break-word;";
    mirror.style.width = `${width}px`;
    ["fontFamily", "fontSize", "fontWeight", "fontStyle", "lineHeight", "letterSpacing", "textAlign", "textTransform", "textIndent"].forEach((p) => { mirror.style[p] = cs[p]; });
    mirror.textContent = text;
    document.body.appendChild(mirror);
    let rects = [];
    let origin = { left: 0, top: 0 };
    try {
      const mirrorRect = mirror.getBoundingClientRect();
      origin = { left: mirrorRect.left, top: mirrorRect.top };
      const range = document.createRange();
      range.selectNodeContents(mirror);
      rects = Array.from(range.getClientRects ? range.getClientRects() : []);
    } catch (e) { rects = []; }
    mirror.remove();
    for (const r of rects) {
      const l = r.left - origin.left;
      const t = r.top - origin.top;
      const rr = r.right - origin.left;
      const b = r.bottom - origin.top;
      if (x >= l - 2 && x <= rr + 2 && y >= t - 2 && y <= b + 2) return false;
    }
    return true;
  }

  function syncTaskTab() {
    const task = ($("task").value || "").trim();
    const crumb = $("crumbTask");
    if (crumb) crumb.textContent = TASK_LABEL[task] || task || "生成";
    const intro = $("taskIntro");
    if (intro) intro.textContent = TASK_INTRO[task] || TASK_INTRO_FALLBACK;
    renderCtxTasks();
  }

  function syncSizePreset() {
    const sel = $("sizePreset");
    const key = `${$("width").value.trim()},${$("height").value.trim()}`;
    let found = false;
    for (const opt of sel.options) {
      if (opt.value === key && key !== "custom") { found = true; break; }
    }
    sel.value = found ? key : "custom";
  }

  function syncRatioButtons() {
    const ratio = $("aspectRatio").value;
    document.querySelectorAll("#ratioRow .ratio-btn").forEach((b) => b.classList.toggle("active", b.dataset.ratio === ratio));
  }

  function updateFramesHint() {
    const el = $("framesHint");
    if (!el) return;
    const n = Math.round(Number($("numFrames").value) || 0);
    if (n <= 0) { el.textContent = ""; return; }
    const task = ($("task").value || "").trim();
    const cls = ($("modelCls").value || "").trim();
    if (H3_TASKS.includes(task) && effectiveH3(task, cls)) {
      if (isH3EditModel(cls)) {
        el.textContent = `≈ ${(n / 24).toFixed(1)} 秒 @24fps（编辑模式按 24fps 裁剪帧数，超出自动分段）`;
        return;
      }
      const ok17 = n >= 22 && n <= 362 && (n - 5) % 17 === 0;
      if (n < 22 || n > 362) {
        el.textContent = `≈ ${(n / 24).toFixed(1)} 秒 @24fps · ⚠ 超出 22–362 帧`;
      } else {
        const aligned = (Math.floor((n - 5 + 16) / 17) * 17 + 5);
        el.textContent = `≈ ${(n / 24).toFixed(1)} 秒 @24fps · ${ok17 ? "✓ 17n+5" : "⚠ 非 17n+5，将向上对齐到 " + aligned}`;
      }
      return;
    }
    if (cls.toLowerCase() === "minimax_h3_causal") {
      el.textContent = `≈ ${(n / 24).toFixed(1)} 秒 @24fps（参考语音 / 音频驱动）`;
      return;
    }
    const ok4 = (n - 1) % 4 === 0;
    el.textContent = `≈ ${(n / 16).toFixed(1)} 秒 @16fps · ${ok4 ? "✓ 4n+1" : "⚠ 非常见 4n+1"}`;
  }

  // ---------------------------- LoRA 列表 ----------------------------
  function renderLoras() {
    const list = $("loraList");
    if (!list) return;
    list.innerHTML = FORM_LORAS.map((l, idx) => `
      <div class="lora-row" data-idx="${idx}">
        <div class="lora-file" title="${esc(l.path)}">
          <b>${esc(baseName(l.path) || "（未命名）")}</b>
          <span>${esc(l.path)}</span>
        </div>
        <div class="lora-ctl">
          <label>强度 strength（0–2）</label>
          <input type="number" data-lora="strength" data-idx="${idx}" min="0" max="2" step="0.05" value="${esc(String(l.strength))}">
        </div>
        <div class="lora-ctl">
          <label>alpha（可选，如 128）</label>
          <input type="number" data-lora="alpha" data-idx="${idx}" min="1" max="8192" step="1" placeholder="留空" value="${l.alpha == null ? "" : esc(String(l.alpha))}">
        </div>
        <button type="button" class="mini danger-mini" data-lora="remove" data-idx="${idx}">移除</button>
      </div>`).join("");
    $("loraEmpty").hidden = FORM_LORAS.length > 0;
    $("loraCountHint").textContent = FORM_LORAS.length ? `已添加 ${FORM_LORAS.length} 个 LoRA` : "";
    const sum = $("loraSummary");
    if (sum) {
      sum.textContent = FORM_LORAS.length
        ? `LoRA：已添加 ${FORM_LORAS.length} 个（${FORM_LORAS.map((l) => baseName(l.path)).join("、")}）— 详见下方「LoRA 加速与风格」`
        : "LoRA：未添加（在下方「LoRA 加速与风格」中添加）";
    }
  }

  function addLoraPath(p) {
    const path = String(p || "").trim();
    if (!path) return;
    if (FORM_LORAS.some((l) => l.path.toLowerCase() === path.toLowerCase())) { toast("该 LoRA 已在列表中"); return; }
    FORM_LORAS.push({ path, strength: 1.0, alpha: null });
    renderLoras();
    onFormChanged();
  }

  async function refreshLoraQuick() {
    const sel = $("loraQuick");
    if (!sel) return;
    const dir = (CONFIG.env && CONFIG.env.modelsDir) || "";
    try { LORA_FILES = dir ? await invoke("scanLoras", { modelsDir: dir }) : []; } catch (e) { LORA_FILES = []; }
    const cur = FORM_LORAS.map((l) => l.path.toLowerCase());
    const opts = [`<option value="">— 扫描到的 LoRA 文件（${LORA_FILES.length} 个）—</option>`];
    for (const f of LORA_FILES.slice(0, 200)) {
      const dup = cur.includes(String(f.path).toLowerCase());
      opts.push(`<option value="${esc(f.path)}" ${dup ? "disabled" : ""}>${esc(f.folder ? f.folder + "/" + f.name : f.name)} · ${esc(fmtSize(f.sizeBytes))}${dup ? "（已添加）" : ""}</option>`);
    }
    sel.innerHTML = opts.join("");
    if (currentPage === "assets") renderAssetModels();
  }

  let LAST_MODEL_CLS_FOR_DIMS = null;

  function applyTaskVisibility() {
    const task = ($("task").value || "").trim();
    const clsRaw = ($("modelCls").value || "").trim();
    const cls = clsRaw.toLowerCase();
    const isImage = task === "t2i" || task === "i2i" || task === "ti2i";
    const isH3 = effectiveH3(task, clsRaw);
    const isH3Edit = isH3 && isH3EditModel(clsRaw);
    const isMagi2 = isMagi2Model(clsRaw);
    const isMagi2Official = isMagi2OfficialModel(clsRaw);
    const isMagi2Preview = isMagi2PreviewModel(clsRaw);
    const isSr = task === "sr";
    const isRef = task === "ref2av";
    const isMultiEdit = task === "i2i" || task === "ti2i";
    const sizeOnly = isImage && isImageSizeOnlyModel(clsRaw);
    // LongCat-Image / FLUX.2 的 i2i 规格只有 prompt + image_path（无 aspect_ratio / size）
    const noAspectImage = isImage && ((cls === "longcat_image" || cls === "flux2") && (task === "i2i" || task === "ti2i"));
    const aspectImage = isImage && !sizeOnly && !noAspectImage;
    const normalVideo = !isImage && !isSr && !isMagi2;

    // 在 magi2-preview 与其他模型之间切换时，自动在 1920×1088（Preview 默认画幅）与常见默认 832×480 之间切换输出尺寸
    if (LAST_MODEL_CLS_FOR_DIMS !== cls) {
      const wasPreview = LAST_MODEL_CLS_FOR_DIMS === "magi2-preview";
      const wNow = ($("width").value || "").trim();
      const hNow = ($("height").value || "").trim();
      if (isMagi2Preview && !wasPreview && ((wNow === "832" && hNow === "480") || (wNow === "960" && hNow === "544"))) {
        $("width").value = "1920";
        $("height").value = "1088";
        syncSizePreset();
      } else if (!isMagi2Preview && wasPreview && wNow === "1920" && hNow === "1088") {
        $("width").value = "832";
        $("height").value = "480";
        syncSizePreset();
      }
      LAST_MODEL_CLS_FOR_DIMS = cls;
    }

    // 尺寸 / 画幅区域（2.4.0 上游不同模型接受的参数不同）
    $("videoDims").hidden = !normalVideo;
    $("pixelDims").hidden = !(normalVideo || sizeOnly || isMagi2Preview);
    // size-only 图像模型与 MAGI-2-preview 在极简新手档下也必须显示输出像素（否则无法调整 --size）
    if ($("pixelDims")) {
      if (sizeOnly || isMagi2Preview) $("pixelDims").removeAttribute("data-min-only");
      else $("pixelDims").setAttribute("data-min-only", "pro");
    }
    $("imageDims").hidden = !(isImage || isMagi2Official);
    $("ratioField").hidden = !(aspectImage || isMagi2Official);
    const qImageField = $("imageQualityField");
    if (qImageField) qImageField.hidden = !(isImage && cls === "minimax_h3_image");
    const qResField = $("qwenResolutionField");
    if (qResField) qResField.hidden = !(isImage && cls === "qwen_image_21");
    if ($("magi2Dims")) $("magi2Dims").hidden = !isMagi2Official;
    if ($("magi2PreviewHint")) $("magi2PreviewHint").hidden = !isMagi2Preview;
    if ($("srDims")) $("srDims").hidden = !isSr;
    if (isMagi2Official && $("magiResolution") && !/^(540p|720p)$/.test($("magiResolution").value)) $("magiResolution").value = "720p";

    // 输入素材
    const needsImage = ["i2v", "i2i", "ti2i", "flf2v", "s2v", "rs2v", "i2av", "fl2av", "refa2v", "refa2av"].includes(task) || isSr;
    const needsVideoPath = isSr || task === "v2av";
    const needsLast = ["flf2v", "l2av", "fl2av"].includes(task);
    const needsAudio = ["s2v", "rs2v", "refa2v", "refa2av", "ltx2_s2v"].includes(task);
    const showRefImages = isRef || isMultiEdit;
    $("imageField").hidden = !needsImage;
    if ($("videoPathField")) $("videoPathField").hidden = !needsVideoPath;
    $("lastFrameField").hidden = !needsLast;
    $("audioField").hidden = !needsAudio;
    $("refImageField").hidden = !showRefImages;
    $("refVideoField").hidden = !isRef;
    $("refAudioField").hidden = !isRef;
    $("refHint").hidden = !isRef;
    if (isRef && $("refHint")) {
      $("refHint").textContent = isH3Edit
        ? "H3 视频编辑：需要驱动视频（参考视频）+ 参考图片（可选参考音频），提示词用 <Picture 1> / <Video 1> 指代；--reference_roles / --guide_scale / --edit_range 等可写在附加 CLI 参数。"
        : "ref2av：至少提供一类参考素材；多个文件可按「添加文件」多选后一次加入。";
    }
    const anyInput = needsImage || needsVideoPath || needsLast || needsAudio || isRef;
    $("inputsHint").hidden = anyInput;
    if (!anyInput) $("inputsHint").textContent = "当前任务无需输入素材：直接填写提示词生成即可。";
    $("inputsCard").hidden = !anyInput;

    // 负向提示词：上游 request_spec 不接受 --negative_prompt 的模型自动隐藏并说明
    const supportsNegative = acceptsNegativePrompt(task, clsRaw);
    $("negativePromptField").hidden = !supportsNegative;
    $("h3PromptHint").hidden = !isH3;
    if ($("noNegativeHint")) {
      const showNoNeg = !supportsNegative && !isH3 && !isSr;
      $("noNegativeHint").hidden = !showNoNeg;
      if (showNoNeg) {
        $("noNegativeHint").textContent = "当前模型 / 任务不接受 negative_prompt，已自动隐藏该输入框（请把描述直接写在 prompt 中）。";
      }
    }

    // 尺寸 / 帧数标注
    $("dimsLabel").textContent = isH3
      ? "宽 × 高（MiniMax-H3 需为 32 的倍数，16~4096）"
      : sizeOnly
        ? "输出宽 × 高（16 的倍数，16~8192；Ideogram 为 256~8192）"
        : isMagi2Preview
          ? "输出宽 × 高（16 的倍数，16~4096；MAGI-2-preview 默认 1920×1088，--size 按 高 宽 传入）"
          : "宽 × 高（16 的倍数，16~4096）";
    $("width").step = isH3 ? "32" : "16";
    $("height").step = isH3 ? "32" : "16";
    $("width").min = sizeOnly && cls === "ideogram" ? "256" : sizeOnly ? "16" : "16";
    $("height").min = sizeOnly && cls === "ideogram" ? "256" : sizeOnly ? "16" : "16";
    $("width").max = sizeOnly ? "8192" : "4096";
    $("height").max = sizeOnly ? "8192" : "4096";
    $("numFrames").min = isH3 && !isH3Edit ? "22" : "1";
    $("numFrames").max = isH3 && !isH3Edit ? "362" : "2000";
    $("numFrames").step = isH3 && !isH3Edit ? "17" : "4";
    $("framesLabel").textContent = isH3
      ? (isH3Edit ? "视频帧数 num_frames（H3 编辑：按 24fps 裁剪帧数，1~2000）" : "视频帧数 num_frames（MiniMax-H3：22–362，建议 17n+5：124 / 141）")
      : "视频帧数 num_frames（常见 4n+1：49 / 81 / 121）";
    // model-variant：H3 用下拉框，并按任务自动对齐
    $("modelVariantField").hidden = isH3;
    $("h3VariantField").hidden = !isH3;
    if (isH3) {
      let v = ($("modelVariant").value || "").trim();
      if (v !== "fl2av" && v !== "ref2av") v = task === "ref2av" ? "ref2av" : "fl2av";
      if (task === "ref2av") v = "ref2av";
      else if (v === "ref2av") v = "fl2av";
      $("h3Variant").value = v;
      $("modelVariant").value = v;
    } else if (/^(fl2av|ref2av)$/.test(($("modelVariant").value || "").trim())) {
      $("modelVariant").value = "";
    }
    const modern = !!(ENV && ENV.cliMode === "modern");
    $("usePromptEnhancer").disabled = modern;
    if (modern) $("usePromptEnhancer").checked = false;
    $("enhancerRow").hidden = isH3 || isSr;
    // 编辑模型需要自备 configs/minimax_h3/<model_cls>.json（上游 2.4.0 H3 视频编辑文档）
    if ($("h3EditConfigHint")) {
      $("h3EditConfigHint").hidden = !isH3Edit;
    }
    // SR 默认倍率随模型自动切换（仅在用户未手工修改过时）
    if (isSr && $("srRatio")) {
      const want = /relayvsr_x4/i.test(clsRaw) ? "4" : "2";
      const cur = $("srRatio").value.trim();
      if (!cur || cur === "2" || cur === "4") $("srRatio").value = want;
    }
    syncMinimalUI();
  }

  function selectTaskTab(task, userClick) {
    if (!TASK_TABS.includes(task)) return;
    const prevTask = ($("task").value || "").trim();
    const prevImage = prevTask === "t2i" || prevTask === "i2i" || prevTask === "ti2i";
    const prevH3 = effectiveH3(prevTask, ($("modelCls").value || "").trim());
    $("task").value = task;
    if (userClick) {
      const curCls = ($("modelCls").value || "").trim();
      const isImage = task === "t2i" || task === "i2i" || task === "ti2i";
      const isH3Tab = H3_TASKS.includes(task);
      let wantCls = curCls;
      if (isH3Tab) {
        const keep = task === "ref2av" ? isH3VideoModel(curCls) : curCls.toLowerCase() === "minimax_h3";
        if (!keep) wantCls = "minimax_h3";
      } else if (task === "refa2v" || task === "refa2av") {
        wantCls = "minimax_h3_causal";
      } else if (task === "sr") {
        if (!/^(relayvsr|swiftvr|seedvr2)/i.test(curCls)) wantCls = "relayvsr_x2";
      } else if (isImage) {
        if (!/^(qwen_image(_21)?|minimax_h3_image|ideogram|moss_image|hunyuan_image3|z_image|flux2|longcat_image|ernie_image)$/i.test(curCls)) wantCls = "qwen_image";
      } else if (task === "s2v") {
        if (!/seko|s2v|wan2\.2_s2v/i.test(curCls)) wantCls = "seko_talk";
      } else if (task === "t2v" || task === "i2v" || task === "flf2v") {
        if (!/^(wan2\.1|wan2\.2|hunyuan_video_1\.5)/i.test(curCls)) wantCls = "wan2.1";
      }
      $("modelCls").value = wantCls;

      // model-variant：H3 随任务自动设置；离开 H3 时清掉自动值
      const nowH3 = effectiveH3(task, wantCls);
      if (nowH3) {
        $("modelVariant").value = task === "ref2av" ? "ref2av" : "fl2av";
      } else if (/^(fl2av|ref2av)$/.test(($("modelVariant").value || "").trim())) {
        $("modelVariant").value = "";
      }
      // 默认分辨率 / 帧数（仅在仍是默认值时自动切换，不覆盖用户自定义）
      if (nowH3 && !prevH3) {
        if ($("width").value.trim() === "832" && $("height").value.trim() === "480") {
          $("width").value = 960; $("height").value = 544;
        }
        if ($("numFrames").value.trim() === "81") $("numFrames").value = 124;
      } else if (!nowH3 && prevH3) {
        if ($("width").value.trim() === "960" && $("height").value.trim() === "544") {
          $("width").value = 832; $("height").value = 480;
        }
        if ($("numFrames").value.trim() === "124") $("numFrames").value = 81;
      }
      if (isImage && !prevImage) {
        const w = $("width").value.trim(), h = $("height").value.trim();
        if ((w === "832" && h === "480") || (w === "960" && h === "544")) {
          $("width").value = 1024; $("height").value = 1024;
        }
      } else if (!isImage && prevImage) {
        if ($("width").value.trim() === "1024" && $("height").value.trim() === "1024") {
          $("width").value = 832; $("height").value = 480;
        }
      }

      const curCfg = ($("configJson").value || "").trim();
      const curCfgLow = curCfg.toLowerCase();
      const newKws = TASK_KEYWORDS[task] || [task];
      const prevKws = TASK_KEYWORDS[prevTask] || [];
      const matchesNew = newKws.some((k) => curCfgLow.includes(k));
      const matchesPrev = prevKws.some((k) => curCfgLow.includes(k));
      const staleConfig = !!prevTask && prevTask !== task && matchesPrev && !matchesNew;
      if (!curCfg || curCfg === LAST_AUTO_CONFIG || staleConfig) {
        const sug = suggestConfig(task, wantCls);
        if (sug) {
          $("configJson").value = sug;
          LAST_AUTO_CONFIG = sug;
        }
      }
      const outName = ($("outputName").value || "").trim();
      if (!outName) {
        $("outputName").value = isImage ? "output.png" : "output.mp4";
      } else if (isImage && /\.(mp4|mov|webm|mkv|avi)$/i.test(outName)) {
        // 切到图像任务时把视频扩展名换成 .png（保留文件名主体）
        $("outputName").value = outName.replace(/\.(mp4|mov|webm|mkv|avi)$/i, ".png");
      } else if (!isImage && /\.(png|jpe?g|webp|bmp)$/i.test(outName)) {
        // 切回视频任务时把图片扩展名换成 .mp4
        $("outputName").value = outName.replace(/\.(png|jpe?g|webp|bmp)$/i, ".mp4");
      }
    }
    syncTaskTab();
    applyTaskVisibility();
    syncSizePreset();
    updateFramesHint();
    refreshConfigQuick();
    onFormChanged();
  }

  function suggestConfig(task, cls) {
    const has = (rel) => CONFIG_FILES.some((f) => f.rel === rel);
    const lc = String(cls || "").trim().toLowerCase();
    const pick = (list) => {
      for (const rel of list) if (rel && has(rel)) return rel;
      return "";
    };
    const isH3 = effectiveH3(task, cls) || isH3VideoModel(lc);
    if (isH3) {
      // Singularity V3 社区权重有专用 29 步 ref2av 预设（模型目录名含 singularity，或原生 H3 目录已就绪 Singularity 时自动优先）
      const mp = (($("modelPath") && $("modelPath").value) || "").toLowerCase();
      const singularRel = SING_PRESET_CONFIG;
      const normPath = (p) => String(p || "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
      const preparedAtH3 = !!(SING_STATUS && SING_STATUS.convertedValid && SING_STATUS.h3Root && normPath(mp) === normPath(SING_STATUS.h3Root));
      if (task === "ref2av" && lc === "minimax_h3" && (mp.includes("singularity") || /singularity/i.test(cls || "") || preparedAtH3) && has(singularRel)) return singularRel;
      // 2.4.0：H3 视频编辑（animate / replace / subject_replace / remake）需要自备 configs/minimax_h3/<model_cls>.json
      if (isH3EditModel(lc)) {
        const own = `configs/minimax_h3/${lc}.json`;
        if (has(own)) return own;
      }
      const h3List = [
        "configs/minimax_h3/minimax_h3.json",
        task === "ref2av" ? "configs/minimax_h3/4090/minimax_h3_ref2av_4090d.json" : "configs/minimax_h3/4090/minimax_h3_i2av_4090d.json",
        "configs/minimax_h3/minimax_h3_sp.json"
      ];
      const hitH3 = pick(h3List);
      if (hitH3) return hitH3;
      const anyH3 = CONFIG_FILES.find((f) => f.rel.toLowerCase().includes("minimax_h3"));
      return anyH3 ? anyH3.rel : "";
    }
    const isWan22 = /^wan2\.2/i.test(lc);
    const isHunyuanV = /^hunyuan_video/i.test(lc);
    const isMagi2 = isMagi2Model(lc);
    const isCausal = lc === "minimax_h3_causal";
    let list = [];
    if (task === "t2av" || task === "i2av") {
      if (isMagi2) {
        list = isMagi2PreviewModel(lc)
          ? ["configs/magi2_preview/magi2_preview_8gpu_cfg2_sp4_ep4.json"]
          : ["configs/magi2/5090/magi2_5090_8gpu_sp8_ep8_bf16.json", "configs/magi2/magi2_8gpu_sp8_ep8.json"];
      } else if (lc === "ltx2_5") {
        list = ["configs/ltx2/ltx2_5_distilled.json"];
      } else {
        list = ["configs/ltx2/ltx2.json", "configs/ltx2/ltx2_3.json"];
      }
    } else if (task === "refa2av") {
      list = ["configs/minimax_h3_causal/5090/refa2av_fp8_1gpu.json", "configs/minimax_h3_causal/h100/refa2av_realtime_768p_fp8_sp4.json"];
    } else if (task === "refa2v") {
      list = ["configs/minimax_h3_causal/5090/refa2v_fp8_1gpu.json", "configs/minimax_h3_causal/h100/refa2v_realtime_768p_fp8_sp4.json"];
    } else if (task === "sr") {
      if (/relayvsr_x4/i.test(lc)) list = ["configs/relayvsr/relayvsr_x4.json", "configs/relayvsr/4090/relayvsr_x4_offload.json"];
      else if (/relayvsr/i.test(lc)) list = ["configs/relayvsr/relayvsr_x2.json", "configs/relayvsr/4090/relayvsr_x2_offload.json"];
      else if (lc === "swiftvr") list = ["configs/swiftvr/h100/swiftvr.json", "configs/swiftvr/4090/swiftvr_4090d.json"];
      else if (lc === "seedvr2") list = ["configs/seedvr/seedvr2_3b.json", "configs/seedvr/seedvr2_7b.json"];
    } else if (task === "t2v") {
      if (isWan22) list = ["configs/wan22/wan22_t2v.json", "configs/wan22/4090/wan22_t2v_distill_4090d.json"];
      else if (isHunyuanV) list = ["configs/hunyuan_video_15/hunyuan_video_t2v_480p.json", "configs/hunyuan_video_15/hunyuan_video_t2v_720p.json"];
      else list = ["configs/wan/wan_t2v.json"];
    } else if (task === "i2v") {
      if (isWan22) list = ["configs/wan22/wan22_i2v.json", "configs/wan22/4090/wan22_i2v_distill_4090d.json"];
      else if (isHunyuanV) list = ["configs/hunyuan_video_15/hunyuan_video_i2v_480p.json", "configs/hunyuan_video_15/hunyuan_video_i2v_720p.json"];
      else list = ["configs/wan/wan_i2v.json"];
    } else if (task === "flf2v") {
      if (isWan22) list = ["configs/wan22/wan22_flf2v.json", "configs/wan22/4090/wan22_flf2v_distill_4090d.json"];
      else list = ["configs/wan/wan_flf2v.json"];
    } else if (task === "t2i") {
      if (lc === "qwen_image") list = ["configs/qwen_image/qwen_image_t2i_2512.json"];
      else if (lc === "qwen_image_21") list = ["configs/qwen_image_21/qwen_image_21.json", "configs/qwen_image_21/qwen_image_21_turbo.json"];
      else if (lc === "minimax_h3_image") list = ["configs/minimax_h3_image/minimax_h3_image.json"];
      else if (lc === "ideogram") list = ["configs/ideogram46/ideogram46_dev.json", "configs/ideogram46/ideogram46_dev_offload.json"];
      else if (lc === "moss_image") list = ["configs/moss_image/moss_image.json", "configs/moss_image/moss_image_dmd2.json", "configs/moss_image/moss_image_offload.json"];
      else if (lc === "hunyuan_image3") list = ["configs/hunyuan_image3/offload/hunyuan_image3_block_shared.json", "configs/hunyuan_image3/hunyuan_image3_t2i_dist_cfg.json"];
      else if (lc === "z_image") list = ["configs/z_image/z_image_turbo_t2i.json", "configs/z_image/z_image_turbo_t2i_offload.json"];
      else if (lc === "flux2") list = ["configs/flux2/flux2_klein_distill.json", "configs/flux2/flux2_dev.json"];
      else if (lc === "longcat_image") list = ["configs/longcat_image/longcat_image_t2i.json"];
      else list = ["configs/qwen_image/qwen_image_t2i_2512.json"];
    } else if (task === "i2i" || task === "ti2i") {
      if (lc === "qwen_image") list = ["configs/qwen_image/qwen_image_i2i_2511.json"];
      else if (lc === "qwen_image_21") list = ["configs/qwen_image_21/qwen_image_21.json", "configs/qwen_image_21/qwen_image_21_turbo.json"];
      else if (lc === "minimax_h3_image") list = ["configs/minimax_h3_image/5090/minimax_h3_image_i2i_5090.json", "configs/minimax_h3_image/minimax_h3_image.json"];
      else if (lc === "ideogram") list = ["configs/ideogram46/ideogram46_dev.json", "configs/ideogram46/ideogram46_dev_offload.json"];
      else if (lc === "hunyuan_image3") list = ["configs/hunyuan_image3/offload/hunyuan_image3_block_shared.json", "configs/hunyuan_image3/hunyuan_image3_ti2i_tp_sp_cfg_flashinfer.json"];
      else if (lc === "z_image") list = ["configs/z_image/z_image_turbo_i2i.json"];
      else if (lc === "flux2") list = ["configs/flux2/flux2_klein_i2i_edit.json", "configs/flux2/flux2_klein_i2i_distill.json"];
      else if (lc === "longcat_image") list = ["configs/longcat_image/longcat_image_i2i.json"];
      else list = ["configs/qwen_image/qwen_image_i2i_2511.json"];
    } else if (task === "s2v") {
      list = lc === "wan2.2_s2v" ? ["configs/wan22/wan22_s2v.json"] : ["configs/seko_talk/seko_talk_01_base.json"];
    } else if (task === "vace") {
      list = ["configs/wan/wan_vace.json"];
    } else if (task === "ltx2_s2v" || task === "v2av") {
      list = ["configs/ltx2/ltx2.json", "configs/ltx2/ltx2_3.json"];
    }
    const exact = pick(list);
    if (exact) return exact;
    // 回退：按任务关键词 + 模型名扫描 configs 目录，避免旧版配置名不一致时无建议
    const kws = TASK_KEYWORDS[task] || [task];
    const lowCls = lc.replace(/[^a-z0-9]/g, "");
    const modelHit = lowCls ? CONFIG_FILES.find((f) => f.rel.toLowerCase().replace(/[^a-z0-9]/g, "").includes(lowCls)) : null;
    if (modelHit && !/^ltx2/.test(lc)) return modelHit.rel;
    const hit = CONFIG_FILES.find((f) => {
      const low = f.rel.toLowerCase();
      return kws.some((k) => low.includes(k));
    });
    return hit ? hit.rel : "";
  }

  async function updateImagePreview(inputId, wrapId, imgId) {
    const wrap = $(wrapId), img = $(imgId), input = $(inputId);
    if (!wrap || !img || !input) return;
    const path = input.value.trim();
    if (!path) { wrap.hidden = true; img.removeAttribute("src"); return; }
    try {
      const url = await readImageCached(path);
      if (input.value.trim() !== path) return;
      img.src = url;
      wrap.hidden = false;
    } catch (e) {
      if (input.value.trim() === path) { wrap.hidden = true; img.removeAttribute("src"); }
    }
  }

  // ---------------------------- 环境检测 ----------------------------
  function kvRow(k, vHtml) {
    return `<div class="kv-row"><span class="kv-k">${esc(k)}</span><span class="kv-v">${vHtml}</span></div>`;
  }

  function lxVersionText() {
    if (!ENV) return "";
    const v = ENV.python && ENV.python.lightx2vVersion;
    return v ? `（v${esc(v)}）` : "";
  }

  async function rescanEnv() {
    setSideStatus("", "环境检测中…");
    try {
      ENV = await invoke("scanEnv", { env: CONFIG.env });
    } catch (e) {
      ENV = null;
      toast("环境检测失败：" + e, true);
      setSideStatus("err", "检测失败");
      return;
    }
    try {
      CONFIG_FILES = ENV.lightx2vDirExists ? await invoke("scanConfigs", { lightx2vDir: CONFIG.env.lightx2vDir }) : [];
    } catch (e) { CONFIG_FILES = []; }
    try {
      MODEL_DIRS = CONFIG.env.modelsDir ? await invoke("scanModels", { modelsDir: CONFIG.env.modelsDir }) : [];
    } catch (e) { MODEL_DIRS = []; }

    renderEnvCard();
    renderSettingsReport();
    updateDeviceEnvLabels();
    renderGpuOptions();
    refreshConfigDatalist();
    refreshConfigQuick();
    refreshModelDatalist();
    refreshModelQuick();
    renderModelsPage();
    refreshLoraQuick();
    applyTaskVisibility();
    updateCliHints();
    updateSideStatus();
    updateActionState();
    schedulePreview();
    await refreshSingularityStatus();
    if (currentPage === "settings") { syncEngineForm(); refreshEngineStatus(); }
  }

  function backendLabelOf(id) {
    return ({ auto: "自动", cuda: "NVIDIA CUDA", xpu: "Intel XPU", rocm: "AMD ROCm", other: "其他加速卡", cpu: "CPU" })[id] || id || "自动";
  }
  function torchTargetLabel(t) {
    if (t === "xpu") return "xpu（Intel XPU）";
    if (t === "cpu") return "cpu（CPU）";
    if (t === "manual") return "manual（需手动配置 PyTorch）";
    if (t && t.startsWith("cu")) return `${t}（CUDA ${t.slice(2)}）`;
    return t || "cpu";
  }
  function gpuMemoryLabel(g) {
    return g.memoryMib > 0 ? `${(g.memoryMib / 1024).toFixed(1)} GB` : "显存共享/未知";
  }
  function gpuLine(g) {
    return `#${g.index} ${esc(g.name)} · ${esc(backendLabelOf(g.backend))} · ${gpuMemoryLabel(g)}`;
  }
  function backendSummary(e) {
    const eff = e.backendLabel || backendLabelOf(e.backend);
    return (e.backendSetting || "auto") === "auto" ? `自动检测 → ${eff}` : `${eff}（手动选择）`;
  }
  function updateDeviceEnvLabels(useSelected) {
    const sel = $("setDeviceBackend");
    const selected = sel ? sel.value : "auto";
    const env = useSelected ? selected : ((ENV && ENV.backend) || selected || (CONFIG && CONFIG.env && CONFIG.env.deviceBackend) || "auto");
    const label = $("setDeviceEnvLabel");
    const hint = $("setDeviceEnvHint");
    const input = $("setCudaDevices");
    if (!label || !hint || !input) return;
    if (env === "xpu") {
      label.textContent = "GPU 设备选择 ONEAPI_DEVICE_SELECTOR（level_zero 编号）";
      input.placeholder = "例如 0 或 0,1（自动加 level_zero: 前缀）";
      hint.textContent = "Intel XPU 后端写入 ONEAPI_DEVICE_SELECTOR=level_zero:<编号>；不写入 CUDA_VISIBLE_DEVICES。";
    } else if (env === "cuda") {
      label.textContent = "GPU 设备选择 CUDA_VISIBLE_DEVICES";
      input.placeholder = "例如 0 或 0,1";
      hint.textContent = "NVIDIA CUDA 后端写入 CUDA_VISIBLE_DEVICES 与 PYTORCH_CUDA_ALLOC_CONF。";
    } else if (env === "rocm") {
      label.textContent = "GPU 设备选择 HIP_VISIBLE_DEVICES";
      input.placeholder = "例如 0 或 0,1";
      hint.textContent = "AMD ROCm 后端写入 HIP_VISIBLE_DEVICES；Windows 下请手动配置 ROCm PyTorch 环境。";
    } else {
      label.textContent = "GPU 设备选择（当前后端不注入设备变量）";
      input.placeholder = "例如 0 或 0,1";
      hint.textContent = env === "cpu" ? "CPU 后端不注入 GPU 设备变量。" : "其他加速卡后端不自动注入设备变量，请在「额外环境变量」中按厂商文档填写。";
    }
  }

  function renderEnvCard() {
    const e = ENV;
    if (!e) { $("envSummary").innerHTML = kvRow("状态", '<span class="err-t">检测失败</span>'); return; }
    const lxOk = e.lightx2vDirExists;
    const lxText = lxOk
      ? `<span class="ok-t">✓</span> ${esc(e.lightx2vDir)}${lxVersionText()}`
      : e.lightx2vDir
        ? `<span class="err-t">✗</span> 目录不存在：${esc(e.lightx2vDir)}`
        : '<span class="err-t">✗</span> 未设置项目目录';
    const py = e.python || {};
    const portableMb = ((Number(e.portablePythonBytes || 0)) / 1048576).toFixed(1);
    const portablePy = e.portablePythonVersion
      ? (e.portablePythonError
        ? `精简 Python ${esc(e.portablePythonVersion)} 运行时准备失败`
        : `精简 Python ${esc(e.portablePythonVersion)} 尚未下载（约 ${portableMb} MB，安装引擎时按需下载）`)
      : "";
    const pyText = py.exists
      ? (py.error
        ? `<span class="err-t">✗</span> ${esc(py.error)}`
        : `<span class="ok-t">✓</span> Python ${esc(py.version || "?")} · <span class="mono">${esc(py.resolved)}</span> <span class="hint">（${esc(py.source || "")}）</span>`)
      : (portablePy
        ? `<span class="warn-t">⚠</span> ${portablePy}`
        : '<span class="err-t">✗</span> 未找到 Python 解释器');
    const cliText = (e.cliMode === "modern"
      ? "新版 CLI（--size / --num_frames）"
      : "经典 CLI（旧版 infer.py · 自动生成配置覆盖）") + (e.cliModeSetting === "auto" ? " · 自动检测" : " · 手动指定");
    const gpuText = (e.gpus && e.gpus.length)
      ? e.gpus.map(gpuLine).join(" · ")
      : `<span class="warn-t">未检测到 GPU（当前后端：${esc(e.backendLabel || backendLabelOf(e.backend))}）</span>`;
    const modelText = e.modelsDirExists
      ? `${esc(e.modelsDir)}（${e.modelCount} 个模型）`
      : e.modelsDir
        ? `<span class="warn-t">目录不存在：</span>${esc(e.modelsDir)}`
        : '<span class="warn-t">未设置（可选）</span>';

    $("envSummary").innerHTML = [
      kvRow("LightX2V", lxText),
      kvRow("Python", pyText),
      kvRow("CLI 风格", esc(cliText)),
      kvRow("计算后端", esc(backendSummary(e))),
      kvRow("GPU", gpuText),
      kvRow("模型目录", modelText)
    ].join("");

    const critical = [];
    if (!lxOk) critical.push(e.lightx2vDir ? "LightX2V 项目目录不存在" : "未设置 LightX2V 项目目录");
    if (!py.exists) critical.push(portablePy || "未找到 Python 解释器");
    else if (py.error) critical.push(py.error);
    else if (lxOk && !py.lightx2vOrigin && !py.lightx2vVersion) critical.push("当前 Python 环境未检测到 lightx2v 包");
    const warnBox = $("envWarn");
    if (critical.length) {
      const more = (e.warnings || []).length > critical.length ? " 其余提示见下方环境检测。" : "";
      warnBox.textContent = "⚠ " + critical.join("；") + "。" + more + " 可点击「引擎与运行环境」一键下载引擎并补齐独立运行环境，或在下方「LightX2V 环境」中手动配置。";
      warnBox.hidden = false;
    } else {
      warnBox.hidden = true;
      warnBox.textContent = "";
    }
  }

  function renderSettingsReport() {
    const box = $("envReport");
    const e = ENV;
    if (!e) { box.innerHTML = kvRow("状态", '<span class="err-t">检测失败</span>'); return; }
    const py = e.python || {};
    const gpuText = (e.gpus && e.gpus.length)
      ? e.gpus.map(gpuLine).join("<br>")
      : `<span class="warn-t">未检测到 GPU（当前后端：${esc(e.backendLabel || backendLabelOf(e.backend))}）</span>`;
    const portableMb = ((Number(e.portablePythonBytes || 0)) / 1048576).toFixed(1);
    const rows = [
      kvRow("项目目录", e.lightx2vDirExists ? `<span class="ok-t">✓</span> ${esc(e.lightx2vDir)}` : `<span class="err-t">✗</span> ${e.lightx2vDir ? "不存在" : "未设置"}`),
      kvRow("Python", py.exists
        ? `<span class="ok-t">✓</span> ${esc(py.version || "?")} · ${esc(py.source || "")}<br><span class="mono">${esc(py.resolved)}</span>`
        : (e.portablePythonVersion
          ? `<span class="warn-t">⚠</span> ${esc(e.portablePythonError ? `精简 Python ${e.portablePythonVersion} 运行时准备失败` : `精简 Python ${e.portablePythonVersion} 尚未下载（约 ${portableMb} MB，安装引擎时按需下载）`)}`
          : `<span class="err-t">✗</span> ${esc(py.error || "未找到")}`)),
      kvRow("lightx2v", py.lightx2vOrigin
        ? `<span class="ok-t">✓</span> ${esc(py.lightx2vOrigin)}${py.lightx2vVersion ? "（v" + esc(py.lightx2vVersion) + "）" : ""}`
        : (py.lightx2vVersion ? `<span class="ok-t">✓</span> pip 包 v${esc(py.lightx2vVersion)}` : '<span class="warn-t">未检测到</span>')),
      kvRow("CLI 风格", `${e.cliMode === "modern" ? "新版" : "经典"}（${e.cliModeSetting === "auto" ? "自动检测" : "手动指定"}）${e.cliPyExists ? " · 存在 utils/cli.py" : ""}`),
      kvRow("配置数量", `${e.configCount} 个 configs/*.json`),
      kvRow("计算后端", esc(backendSummary(e))),
      kvRow("GPU", gpuText),
      kvRow("模型目录", e.modelsDirExists ? `${esc(e.modelsDir)}（${e.modelCount} 个）` : `<span class="warn-t">${esc(e.modelsDir ? "不存在：" + e.modelsDir : "未设置")}</span>`),
      kvRow("输出目录", e.outputDir ? (e.outputDirExists ? `<span class="ok-t">✓</span> ${esc(e.outputDir)}` : `${esc(e.outputDir)} <span class="hint">（运行时自动创建）</span>`) : '<span class="warn-t">未设置</span>')
    ];
    if (e.backend === "xpu") {
      rows.splice(7, 0, kvRow("Intel oneAPI", e.oneapiDetected
        ? '<span class="ok-t">✓</span> 已检测到 setvars.bat'
        : '<span class="warn-t">未找到 setvars.bat（XPU 适配通常需要 Intel oneAPI Base Toolkit）</span>'));
    }
    if (e.warnings && e.warnings.length) {
      rows.push(`<div class="kv-row"><span class="kv-k">提示</span><span class="kv-v"><span class="warn-t">${e.warnings.map(esc).join("<br>")}</span></span></div>`);
    }
    box.innerHTML = rows.join("");
  }

  function updateCliHints() {
    const e = ENV;
    let text = "CLI 风格：检测中…";
    if (e) {
      text = e.cliMode === "modern"
        ? "CLI 风格：新版 CLI（自动检测）—— 尺寸/帧数通过 --size / --num_frames 传递"
        : "CLI 风格：经典 CLI（旧版 infer.py）—— 尺寸/帧数/步数通过自动生成的配置覆盖文件传递";
      if (e.cliModeSetting !== "auto") text += " · 手动指定";
    }
    $("cliModeHint").textContent = text;
    $("setCliModeHint").textContent = e
      ? `当前生效：${e.cliMode === "modern" ? "新版 CLI" : "经典 CLI"}${e.cliModeSetting === "auto" ? "（自动检测）" : "（手动指定）"}`
      : "—";
  }

  function updateSideStatus() {
    const e = ENV;
    if (!e) { setSideStatus("err", "环境检测失败"); return; }
    const py = e.python || {};
    const ready = e.lightx2vDirExists && py.exists && !py.error && !!(py.lightx2vOrigin || py.lightx2vVersion);
    if (ready) setSideStatus("ok", "环境就绪");
    else if (e.lightx2vDirExists || py.exists) setSideStatus("warn", "环境配置未完成");
    else setSideStatus("err", "尚未配置环境");
  }
  function setSideStatus(level, text) {
    const dot = $("sideDot");
    if (dot) dot.className = "dot-i " + (level || "");
    if ($("sideStatusText")) $("sideStatusText").textContent = text;
    const md = $("minEnvDot");
    if (md) md.className = "dot-i " + (level || "");
    if ($("minEnvText")) $("minEnvText").textContent = text;
    if ($("minEnvPill")) $("minEnvPill").dataset.level = level || "";
  }

  // ---------------------------- 配置 / 模型列表 ----------------------------
  function refreshConfigDatalist() {
    const dl = $("configList");
    const items = CONFIG_FILES.slice(0, 500);
    dl.innerHTML = items.map((f) => `<option value="${esc(f.rel)}"></option>`).join("");
  }

  function refreshConfigQuick() {
    const sel = $("configQuick");
    if (!sel) return;
    const task = ($("task").value || "").trim();
    const kws = TASK_KEYWORDS[task] || (task ? [task] : []);
    let files = CONFIG_FILES;
    if (kws.length) {
      const filtered = CONFIG_FILES.filter((f) => kws.some((k) => f.rel.toLowerCase().includes(k)));
      if (filtered.length) files = filtered;
    }
    const cur = ($("configJson").value || "").trim();
    const opts = [`<option value="">— 选择 config_json（${files.length}/${CONFIG_FILES.length}）—</option>`];
    let hasCur = false;
    for (const f of files.slice(0, 400)) {
      if (f.rel === cur) hasCur = true;
      opts.push(`<option value="${esc(f.rel)}">${esc(f.rel)}</option>`);
    }
    sel.innerHTML = opts.join("");
    sel.value = hasCur ? cur : "";
  }

  function refreshModelDatalist() {
    $("modelDirList").innerHTML = MODEL_DIRS.map((m) => `<option value="${esc(m.path)}"></option>`).join("");
  }

  function refreshModelQuick() {
    const sel = $("modelQuick");
    if (!sel) return;
    const cur = ($("modelPath").value || "").trim();
    const opts = [`<option value="">— 模型库目录（${MODEL_DIRS.length}）—</option>`];
    let hasCur = false;
    for (const m of MODEL_DIRS) {
      if (m.path === cur) hasCur = true;
      opts.push(`<option value="${esc(m.path)}">${esc(m.name)} · ${esc(fmtSize(m.sizeBytes))}</option>`);
    }
    sel.innerHTML = opts.join("");
    sel.value = hasCur ? cur : "";
  }

  // ---------------------------- 模型库页面 ----------------------------
  // ---------------------------- Singularity V3 一键准备 ----------------------------
  function singularityPrepRunning() {
    return !!(SING_BUSY || (RUN && RUN.active && RUN.kind === "prep") || (QUEUE && QUEUE.current && QUEUE.current.kind === "prep"));
  }

  async function refreshSingularityStatus() {
    if (!CONFIG) return null;
    const modelsDir = ((CONFIG.env && CONFIG.env.modelsDir) || "").trim();
    const lightx2vDir = ((CONFIG.env && CONFIG.env.lightx2vDir) || "").trim();
    try {
      SING_STATUS = await invoke("singularityStatus", { modelsDir, lightx2vDir });
    } catch (e) {
      SING_STATUS = {
        modelsDir, h3Root: modelsDir ? joinWin(modelsDir, "MiniMax-H3") : "", downloadDir: modelsDir ? joinWin(modelsDir, "MiniMax-H3\\editing") : "",
        baseReady: false, baseMissing: [], sourcePath: "", sourceExists: false, sourceBytes: 0,
        convertedPath: "", convertedExists: false, convertedValid: false, convertedBytes: 0, convertedError: "",
        cacheReady: false, cacheDir: "", configAvailable: false, cacheScriptAvailable: false,
        lightx2vDir, state: "error", canConvert: false, canCacheOnly: false, canGo: false,
        message: "检测 Singularity V3 状态失败：" + String(e), warning: ""
      };
    }
    if (currentPage === "models") {
      renderSingularityBanner();
      renderCatalog();
    }
    return SING_STATUS;
  }

  function singStageLabel(stage) {
    return ({ starting: "准备中", convert: "转换原生格式", cache: "生成 AdaLN 缓存", done: "完成" })[stage] || "准备中";
  }

  function singBadgeInfo(st, running) {
    if (running) {
      const stage = SING_PROGRESS && SING_PROGRESS.stage;
      const pct = SING_PROGRESS ? Math.max(0, Math.min(100, Number(SING_PROGRESS.percent) || 0)) : 0;
      return { text: `${singStageLabel(stage)}${stage === "starting" || stage === "done" ? "" : ` ${pct}%`}`, cls: "run" };
    }
    switch ((st && st.state) || "") {
      case "ready": return { text: "已就绪", cls: "ok" };
      case "downloaded": return { text: "待转换", cls: "warn" };
      case "converted": return { text: "待生成缓存", cls: "warn" };
      case "cache_ready_base_missing": return { text: "缺基础模型", cls: "warn" };
      case "converted_invalid": return { text: "转换文件无效", cls: "err" };
      case "invalid_need_source": return { text: "需重新下载", cls: "err" };
      case "no_models_dir": return { text: "未设置目录", cls: "" };
      case "error": return { text: "检测失败", cls: "err" };
      default: return { text: "未下载", cls: "" };
    }
  }

  function renderSingularityBanner() {
    const box = $("singularityBanner");
    if (!box) return;
    const st = SING_STATUS;
    if (!st) {
      box.innerHTML = `<section class="card full sing-card"><div class="sing-empty">正在检测 Singularity V3 状态…</div></section>`;
      return;
    }
    const running = singularityPrepRunning();
    const badge = singBadgeInfo(st, running);
    const stage = SING_PROGRESS ? SING_PROGRESS.stage : "";
    const percent = SING_PROGRESS ? Math.max(0, Math.min(100, Number(SING_PROGRESS.percent) || 0)) : 0;
    const detail = SING_PROGRESS ? String(SING_PROGRESS.detail || "") : "";

    const stepDefs = [
      { label: "下载 BF16", done: !!(st.sourceExists || st.convertedValid), run: false, bad: false },
      { label: "转换原生格式", done: !!st.convertedValid, run: running && (stage === "starting" || stage === "convert"), bad: !!(st.convertedExists && !st.convertedValid) },
      { label: "AdaLN 缓存", done: !!st.cacheReady, run: running && stage === "cache", bad: false },
      { label: "H3 基础模型", done: !!st.baseReady, run: false, bad: false }
    ];
    const stepsHtml = stepDefs.map((s, i) => {
      const cls = s.done ? "done" : s.bad ? "bad" : s.run ? "run" : "todo";
      const mark = s.done ? "✓" : s.bad ? "✕" : s.run ? "…" : String(i + 1);
      return `<span class="sing-step ${cls}"><b>${mark}</b>${esc(s.label)}</span>`;
    }).join('<span class="sing-step-arrow">→</span>');

    let actions = "";
    if (running) {
      actions += `<button type="button" class="primary primary-mini" disabled>正在${esc(singStageLabel(stage))}…</button>`;
      actions += `<button type="button" class="mini" data-sing="stop">停止</button>`;
      actions += `<button type="button" class="mini" data-sing="logs">查看日志</button>`;
    } else {
      switch (st.state) {
        case "no_models_dir":
          actions += `<button type="button" class="primary primary-mini" data-sing="settings">去设置模型根目录</button>`;
          break;
        case "not_downloaded":
          actions += `<button type="button" class="primary primary-mini" data-sing="download">去下载 Singularity V3 BF16</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          break;
        case "downloaded":
          actions += `<button type="button" class="primary primary-mini" data-sing="prep">转换并生成缓存</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          actions += `<button type="button" class="mini" data-sing="open">打开模型目录</button>`;
          break;
        case "converted":
          actions += `<button type="button" class="primary primary-mini" data-sing="prep">生成 AdaLN 缓存</button>`;
          actions += `<button type="button" class="mini" data-sing="force">重新转换</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          break;
        case "cache_ready_base_missing":
          actions += `<button type="button" class="primary primary-mini" data-sing="base">去下载 MiniMax-H3 基础模型</button>`;
          actions += `<button type="button" class="mini" data-sing="force">重新转换</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          break;
        case "ready":
          actions += `<button type="button" class="primary primary-mini" data-sing="generate">去生成（套用 ref2av 预设）</button>`;
          actions += `<button type="button" class="mini" data-sing="force">重新转换</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          break;
        case "converted_invalid":
          actions += `<button type="button" class="primary primary-mini" data-sing="force">重新转换</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          actions += `<button type="button" class="mini" data-sing="open">打开模型目录</button>`;
          break;
        case "invalid_need_source":
          actions += `<button type="button" class="primary primary-mini" data-sing="download">去下载 Singularity V3 BF16</button>`;
          actions += `<button type="button" class="mini" data-sing="recheck">重新检测</button>`;
          break;
        default:
          actions += `<button type="button" class="primary primary-mini" data-sing="recheck">重新检测</button>`;
          actions += `<button type="button" class="mini" data-sing="settings">环境与设置</button>`;
      }
      if (st.state !== "no_models_dir" && st.state !== "error") {
        actions += `<button type="button" class="mini" data-sing="logs">查看日志</button>`;
      }
    }

    const progressHtml = running
      ? `<div class="sing-progress">
           <div class="sing-progress-head"><span>${esc(singStageLabel(stage))} · ${percent}%</span><span class="mono">${esc(detail)}</span></div>
           <div class="sing-bar"><div class="sing-bar-fill" style="width:${percent}%"></div></div>
         </div>`
      : "";
    let warningHtml = "";
    if (st.warning) {
      const engineIssue = !st.configAvailable || !st.cacheScriptAvailable || !st.lightx2vDir;
      warningHtml = `<div class="sing-warning"><span>⚠ ${esc(st.warning)}</span>${engineIssue && !running ? '<button type="button" class="mini sing-inline-btn" data-sing="engine">引擎与运行环境</button>' : ""}</div>`;
    }
    const errorHtml = (!running && SING_LAST_ERROR && st.state !== "ready")
      ? `<div class="sing-error">✘ 上次准备失败：${esc(SING_LAST_ERROR)}（详见运行日志）</div>`
      : "";
    const cacheText = st.cacheReady ? st.cacheDir : (running && stage === "cache" ? "生成中…" : "未生成");
    const metaHtml = `<div class="sing-meta">
      <span class="sing-meta-item"><em>源权重</em><span class="mono ${st.sourceExists ? "ok-t" : "muted-t"}">${esc(st.sourceExists ? st.sourcePath : "未下载")}</span>${st.sourceExists ? ` · ${esc(fmtSize(st.sourceBytes))}` : ""}</span>
      <span class="sing-meta-item"><em>转换输出</em><span class="mono ${st.convertedValid ? "ok-t" : (st.convertedExists ? "err-t" : "muted-t")}">${esc(st.convertedPath || "—")}</span>${st.convertedValid ? ` · ${esc(fmtSize(st.convertedBytes))}` : (st.convertedExists ? " · 校验未通过" : "")}</span>
      <span class="sing-meta-item"><em>AdaLN 缓存</em><span class="mono ${st.cacheReady ? "ok-t" : "muted-t"}">${esc(cacheText)}</span></span>
    </div>`;

    box.innerHTML = `
      <section class="card full sing-card">
        <div class="sing-head">
          <div class="sing-title-wrap">
            <div class="sing-title">MiniMax-H3 Singularity V3 <span class="sing-badge ${esc(badge.cls)}">${esc(badge.text)}</span></div>
            <div class="sing-sub">下载后点击一次：自动转换原生格式 → 生成 AdaLN 缓存 → 套用 ref2av 29 步预设，完成后可直接生成。</div>
          </div>
          <div class="sing-actions">${actions}</div>
        </div>
        <div class="sing-steps">${stepsHtml}</div>
        ${progressHtml}
        <div class="sing-message">${esc(st.message || "")}</div>
        ${errorHtml}
        ${warningHtml}
        ${metaHtml}
      </section>`;
  }

  function locateCatalogRow(idx) {
    const row = document.getElementById("cat-row-" + idx);
    if (!row) return false;
    row.scrollIntoView({ behavior: "smooth", block: "center" });
    row.classList.remove("cat-row-flash");
    void row.offsetWidth;
    row.classList.add("cat-row-flash");
    setTimeout(() => row.classList.remove("cat-row-flash"), 2400);
    const dl = row.querySelector('button[data-cat="dl"]');
    if (dl && !dl.disabled) dl.focus({ preventScroll: true });
    return true;
  }

  async function locateSingularityRow() {
    let idx = singularityCatalogIndex();
    if (idx < 0) {
      await refreshRepositoryCatalog(false);
      idx = singularityCatalogIndex();
    }
    if (idx < 0) {
      toast(i18nText("模型清单尚未获取，请检查网络后点击「刷新清单」"), true);
      return;
    }
    locateCatalogRow(idx);
  }

  function locateBaseModelRow() {
    const idx = baseModelCatalogIndex();
    if (idx < 0) {
      toast(i18nText("模型清单中没有 MiniMax-H3 基础模型条目，请点击「刷新清单」"), true);
      return;
    }
    locateCatalogRow(idx);
  }

  async function openSingularityDir() {
    const st = SING_STATUS || {};
    const modelsDir = st.modelsDir || ((CONFIG && CONFIG.env && CONFIG.env.modelsDir) || "");
    if (!modelsDir) { toast("尚未设置模型根目录", true); switchPage("settings"); return; }
    const candidates = [];
    if (st.cacheReady && st.cacheDir) candidates.push(st.cacheDir);
    if (st.h3Root) candidates.push(st.h3Root);
    if (st.downloadDir) candidates.push(st.downloadDir);
    candidates.push(modelsDir);
    for (const p of candidates) {
      try { await invoke("openPath", { path: p }); return; } catch (e) { /* 尝试下一个 */ }
    }
    toast("模型目录尚未创建", true);
  }

  async function startSingularityPrep(force) {
    if (!CONFIG) return;
    if (!(CONFIG.env && CONFIG.env.modelsDir)) {
      toast("请先在「环境与设置」填写模型根目录", true);
      switchPage("settings");
      return;
    }
    if (RUN.active || (QUEUE && QUEUE.current) || SING_BUSY) {
      toast("当前有任务正在运行，请等待结束或先停止", true);
      return;
    }
    if (force) {
      const ok = await askConfirm({
        title: "重新转换 Singularity V3",
        body: "将重新转换 Singularity V3 BF16 并重建 AdaLN 缓存（需要约 66 GB 额外临时空间，耗时可能较长），确定继续？",
        okText: "继续转换"
      });
      if (!ok) return;
    }
    const saved = await saveConfigNow();
    if (!saved) { toast("保存设置失败，无法开始准备", true); return; }
    SING_BUSY = true;
    SING_LAST_ERROR = "";
    SING_PROGRESS = { stage: "starting", percent: 0, detail: "正在启动转换与缓存流程…" };
    if (currentPage === "models") { renderSingularityBanner(); renderCatalog(); }
    try {
      await invoke("startSingularityPrep", {
        modelsDir: (CONFIG.env && CONFIG.env.modelsDir) || "",
        lightx2vDir: (CONFIG.env && CONFIG.env.lightx2vDir) || "",
        force: !!force
      });
      toast(force ? "已开始重新转换并重建 AdaLN 缓存…" : "已开始转换并生成 AdaLN 缓存…");
    } catch (e) {
      SING_BUSY = false;
      SING_PROGRESS = null;
      toast("准备启动失败：" + String(e), true);
      await refreshSingularityStatus();
    }
  }

  function applySingularityRecipe(goGenerate) {
    if (!CONFIG) return;
    const st = SING_STATUS || {};
    const h3Root = st.h3Root || joinWin((CONFIG.env && CONFIG.env.modelsDir) || "", "MiniMax-H3");
    $("task").value = "ref2av";
    $("modelCls").value = "minimax_h3";
    $("modelVariant").value = "ref2av";
    $("modelPath").value = h3Root;
    $("configJson").value = SING_PRESET_CONFIG;
    LAST_AUTO_CONFIG = SING_PRESET_CONFIG;
    $("width").value = 960;
    $("height").value = 544;
    $("numFrames").value = 124;
    $("seed").value = 42;
    $("inferSteps").value = 0;
    $("aspectRatio").value = "16:9";
    $("outputName").value = "singularity-v3-ref2av.mp4";
    FORM_LORAS = [];
    $("loraMode").value = "";
    const promptEl = $("prompt");
    if (promptEl && !promptEl.value.trim()) {
      promptEl.value = "A cinematic reference generation: <Subject 1> from <Picture 1> moves naturally in a realistic live-action style, with detailed motion, coherent lighting and matching ambient sound. No music.";
    }
    renderLoras();
    syncSizePreset();
    syncRatioButtons();
    syncTaskTab();
    applyTaskVisibility();
    updateFramesHint();
    refreshModelQuick();
    refreshConfigQuick();
    onFormChanged();
    if (goGenerate) switchPage("generate");
  }

  async function goSingularityGenerate() {
    if (!SING_STATUS || !SING_STATUS.canGo) {
      await refreshSingularityStatus();
    }
    if (!SING_STATUS || !SING_STATUS.canGo) {
      const msg = (SING_STATUS && (SING_STATUS.warning || SING_STATUS.message)) || "请先完成转换、缓存与基础模型准备";
      toast("Singularity V3 尚未完全就绪：" + msg, true);
      return;
    }
    applySingularityRecipe(true);
    await saveConfigNow();
    toast("已套用 Singularity V3 ref2av 29 步预设");
  }

  async function handlePrepTerminal(p) {
    SING_BUSY = false;
    if (p.state === "success") {
      SING_LAST_ERROR = "";
      SING_PROGRESS = { stage: "done", percent: 100, detail: "转换与 AdaLN 缓存完成" };
      await refreshSingularityStatus();
      const st = SING_STATUS;
      if (st && st.convertedValid && st.cacheReady) {
        applySingularityRecipe(false);
        await saveConfigNow();
        if (st.baseReady) {
          toast("Singularity V3 已就绪，已自动套用 ref2av 29 步预设，可直接去生成");
        } else {
          toast("转换与 AdaLN 缓存已完成并已套用预设；还缺基础模型：" + ((st.baseMissing || []).join("、") || "MiniMax-H3"), true);
        }
      } else {
        toast("准备流程已结束，但状态校验未通过：" + ((st && (st.convertedError || st.message)) || "请查看提示与日志"), true);
      }
      SING_PROGRESS = null;
    } else if (p.state === "cancelled") {
      SING_PROGRESS = null;
      await refreshSingularityStatus();
    } else {
      SING_PROGRESS = null;
      SING_LAST_ERROR = p.error || "准备流程失败";
      await refreshSingularityStatus();
    }
    if (currentPage === "models") { renderSingularityBanner(); renderCatalog(); }
  }

  function onPrepProgress(p) {
    if (!p) return;
    SING_PROGRESS = { stage: p.stage || "convert", percent: Math.max(0, Math.min(100, Number(p.percent) || 0)), detail: p.detail || "", taskId: p.taskId || "" };
    if (RUN && RUN.taskId === p.taskId) {
      RUN.lastProgress = `${singStageLabel(SING_PROGRESS.stage)} ${SING_PROGRESS.percent}%`;
      if (RUN.active) tickElapsed();
    }
    if (currentPage === "models") { renderSingularityBanner(); renderCatalog(); }
  }

  function rescanModels() {
    const reqSeq = ++rescanModels._seq || (rescanModels._seq = 1);
    const dir = CONFIG.env.modelsDir || "";
    let p;
    try { p = invoke("scanModels", { modelsDir: dir }); } catch (e) { p = Promise.resolve([]); }
    return Promise.resolve(p).then(async (list) => {
      if (reqSeq !== rescanModels._seq) return;
      MODEL_DIRS = list || [];
      renderModelsPage();
      refreshModelDatalist();
      refreshModelQuick();
      refreshLoraQuick();
      await refreshSingularityStatus();
    }).catch((e) => { console.warn("scanModels failed", e); });
  }

  function dlSourceName(src) {
    const base = DL_SOURCE_LABEL[src] || src || "";
    return (window.I18n && typeof window.I18n.t === "function") ? window.I18n.t(base) : base;
  }
  function autoSourceName(eff) {
    const label = dlSourceName(eff);
    return (window.I18n && typeof window.I18n.t === "function")
      ? window.I18n.t("自动探测 → {a}", { a: label })
      : `自动探测 → ${label}`;
  }
  function markDlSource() {
    document.querySelectorAll("#ctxDlSource [data-ctx-dlsource]").forEach((b) => {
      const on = b.dataset.ctxDlsource === DL_SOURCE;
      b.classList.toggle("active", on);
      b.setAttribute("aria-pressed", String(on));
    });
    updateDlSourceHint();
  }
  function setDlSource(source) {
    if (!["auto", "huggingface", "hf-mirror", "modelscope"].includes(source)) return;
    DL_SOURCE = source;
    if (CONFIG) {
      CONFIG.ui = CONFIG.ui || {};
      CONFIG.ui.dlSource = DL_SOURCE;
      scheduleSave();
    }
    markDlSource();
    renderCatalog();
    if (currentPage === "models") renderCtxModels();
  }
  function updateDlSourceHint() {
    const el = $("dlSourceHint");
    if (!el) return;
    const map = {
      auto: "自动探测（默认）：开始下载或复制命令时，根据模型在 ModelScope 是否有官方仓库，并实时检测 HuggingFace / hf-mirror / ModelScope 的连通性与延迟，自动选择可用且更快的下载源；选定后对该任务锁定，断点续传沿用同一源。",
      huggingface: "HuggingFace 官方源（huggingface.co）：海外网络或已配置代理时使用。",
      "hf-mirror": "hf-mirror 国内镜像：下载进程自动设置 HF_ENDPOINT=https://hf-mirror.com 加速 HuggingFace 仓库。下面命令为 cmd 写法；PowerShell 请先执行 $env:HF_ENDPOINT='https://hf-mirror.com'。",
      modelscope: "ModelScope 魔搭（国内）：仅对在 ModelScope 上有官方仓库的模型可用（MiniMax-H3 基础模型仓库为 MiniMax/MiniMax-H3；lightx2v 蒸馏 / Turbo LoRA 与社区模型 Singularity V3 暂无 ModelScope 仓库，请切回自动探测、hf-mirror 或 HuggingFace）。"
    };
    el.textContent = map[DL_SOURCE] || "";
  }
  function catalogMsRepo(item) {
    return item.ms === null ? "" : (item.ms || item.hf);
  }
  function catalogRepo(item) {
    if (DL_SOURCE === "modelscope") return catalogMsRepo(item);
    return item.hf;
  }

  function catalogRelDir(item) {
    return item.folder + (item.subdir ? "\\" + item.subdir : "");
  }

  const HF_CLI_NEW_MODULE = "huggingface_hub.cli.hf";

  function hfCliPythonKey() {
    return String((ENV && ENV.python && ENV.python.resolved) || "python");
  }

  function ensureHfCliModule() {
    const pyKey = hfCliPythonKey();
    if (HF_CLI_MODULE && HF_CLI_MODULE_PY === pyKey) return Promise.resolve(HF_CLI_MODULE);
    if (HF_CLI_PROBE && HF_CLI_PROBE.py === pyKey) return HF_CLI_PROBE.promise;
    const probe = invoke("resolveHfCliModule")
      .then((mod) => {
        const s = String(mod || "").trim() || HF_CLI_NEW_MODULE;
        if (hfCliPythonKey() === pyKey) {
          HF_CLI_MODULE = s;
          HF_CLI_MODULE_PY = pyKey;
          refreshCatalogCommands();
        }
        return s;
      })
      .catch(() => HF_CLI_NEW_MODULE)
      .finally(() => {
        if (HF_CLI_PROBE && HF_CLI_PROBE.promise === probe) HF_CLI_PROBE = null;
      });
    HF_CLI_PROBE = { py: pyKey, promise: probe };
    return probe;
  }

  function buildCatalogCommand(item, source, repo, hfModOverride) {
    const py = (ENV && ENV.python && ENV.python.resolved) || "python";
    const modelsDir = CONFIG.env.modelsDir || "<模型根目录>";
    const target = joinWin(modelsDir, catalogRelDir(item));
    if (!repo) return "（该模型暂无 ModelScope 官方仓库：请切换到自动探测、hf-mirror 镜像或 HuggingFace）";
    if (source === "modelscope") {
      return `"${py}" -m modelscope.cli.cli download --model ${repo} --local_dir "${target}"`;
    }
    const hfMod = hfModOverride || HF_CLI_MODULE || HF_CLI_NEW_MODULE;
    const hfArgs = hfMod === HF_CLI_NEW_MODULE ? "download --format human" : "download";
    const inc = item.include ? ` --include "${item.include}"` : "";
    if (source === "hf-mirror") {
      return `set HF_ENDPOINT=https://hf-mirror.com && "${py}" -m ${hfMod} ${hfArgs} ${repo}${inc} --local-dir "${target}"`;
    }
    // 2.9.2 追加修正：显式官方源覆盖用户环境继承的 HF_ENDPOINT，避免实际仍走镜像。
    return `set HF_ENDPOINT=https://huggingface.co && "${py}" -m ${hfMod} ${hfArgs} ${repo}${inc} --local-dir "${target}"`;
  }

  function catalogCommand(item) {
    if (DL_SOURCE === "auto") {
      const canMs = !!catalogMsRepo(item) && !item.include;
      return canMs
        ? "自动探测：开始下载或复制命令时，按模型与各源连通性在 HuggingFace / hf-mirror 镜像 / ModelScope 中选择"
        : "自动探测：开始下载或复制命令时，按模型与各源连通性在 HuggingFace / hf-mirror 镜像中选择";
    }
    return buildCatalogCommand(item, DL_SOURCE, catalogRepo(item));
  }

  function fmtGb(v) {
    const n = Number(v) || 0;
    return Math.abs(n - Math.round(n)) < 0.05 ? String(Math.round(n)) : n.toFixed(1);
  }

  function modelDownloadJob(item) {
    if (!CONFIG || !CONFIG.env || !CONFIG.env.modelsDir) return null;
    const target = joinWin(CONFIG.env.modelsDir, catalogRelDir(item));
    let best = null;
    for (const j of DL_JOBS) {
      if (!j || !j.targetDir) continue;
      const repoOk = j.repo === item.hf || (item.ms && j.repo === item.ms);
      if (!repoOk || j.targetDir.toLowerCase() !== target.toLowerCase()) continue;
      if (!best || (j.updatedAt || 0) >= (best.updatedAt || 0)) best = j;
    }
    return best;
  }

  function catalogJobSignature() {
    return MODEL_CATALOG.map((item) => {
      const j = modelDownloadJob(item);
      if (!j) return "-";
      return [j.id, j.status || "", j.source || "", j.resolvedSource || j.resolved_source || "", j.repo || "", j.msRepo || ""].join("~");
    }).join("|");
  }

  function refreshCatalogForJobs() {
    if (currentPage !== "models") return;
    if (catalogJobSignature() !== CATALOG_JOB_SIG) { renderCatalog(); return; }
    MODEL_CATALOG.forEach((item, idx) => {
      const job = modelDownloadJob(item);
      if (!job) return;
      const el = document.querySelector(`#cat-row-${idx} .cat-dl`);
      if (!el) return;
      const pct = Math.max(0, Math.min(100, Number(job.progress) || 0));
      const detail = (job.error || job.detail || "").trim();
      const pctEl = el.querySelector(".cat-dl-pct");
      if (pctEl) pctEl.textContent = `${pct}%`;
      const bar = el.querySelector(".cat-dl-bar i");
      if (bar) bar.style.width = `${pct}%`;
      const detailEl = el.querySelector(".cat-dl-detail");
      if (detailEl) { detailEl.textContent = detail; detailEl.title = detail; }
    });
  }

  function scheduleDownloadUiRender() {
    if (DL_UI_RAF) return;
    DL_UI_RAF = requestAnimationFrame(() => {
      DL_UI_RAF = 0;
      renderDownloadQueue();
      if (currentPage === "models") refreshCatalogForJobs();
    });
  }

  async function refreshDownloadJobs() {
    try {
      const list = await invoke("downloadJobs");
      DL_JOBS = Array.isArray(list) ? list : [];
    } catch (e) { /* 旧内核无此命令时忽略 */ }
    renderDownloadQueue();
    if (currentPage === "models") refreshCatalogForJobs();
  }

  const DL_STATUS_LABEL = {
    queued: "排队中",
    running: "下载中",
    paused: "已暂停 · 可续传",
    interrupted: "上次中断 · 待续传",
    failed: "下载失败",
    completed: "已下载完成"
  };

  function dlJobPct(job) {
    return Math.max(0, Math.min(100, Math.round(Number(job && job.progress) || 0)));
  }

  function dlJobSourceLabel(job) {
    if (!job) return "";
    const src = String(job.source || "").trim().toLowerCase();
    const resolved = String(job.resolvedSource || job.resolved_source || "").trim().toLowerCase();
    if (src === "auto") {
      const eff = resolved && resolved !== "auto" ? autoSourceName(resolved) : "";
      return eff || dlSourceName("auto");
    }
    return dlSourceName(src);
  }
  function dlJobRepo(job) {
    if (!job) return "";
    const src = String(job.source || "").trim().toLowerCase();
    const resolved = String(job.resolvedSource || job.resolved_source || "").trim().toLowerCase();
    if ((resolved === "modelscope" || src === "modelscope") && job.msRepo) return job.msRepo;
    return job.repo || "";
  }

  function syncDlConcurrencyUI() {
    const v = Math.max(1, Math.min(6, Math.round(Number(CONFIG && CONFIG.ui && CONFIG.ui.dlConcurrency) || 3)));
    DL_CONCURRENCY = v;
    const sel = $("dlConcurrencySel");
    if (sel) sel.value = String(v);
  }

  function downloadSummaryText() {
    const jobs = Array.isArray(DL_JOBS) ? DL_JOBS : [];
    const running = jobs.filter((j) => j && j.status === "running");
    const queued = jobs.filter((j) => j && j.status === "queued");
    if (!running.length && !queued.length) return "";
    const parts = [];
    if (running.length) {
      const items = running.slice(0, 3).map((j) => `${j.title || j.repo || "模型"} ${dlJobPct(j)}%`).join("、");
      parts.push(`正在下载 ${running.length} 个模型：${items}${running.length > 3 ? " …" : ""}`);
    }
    if (queued.length) parts.push(`${queued.length} 个排队中`);
    return parts.join(" · ");
  }

  // 2.9.2：下载任务队列（模型库页 + 运行日志页共用），显示所有下载任务的实时进度、排队与操作。
  function patchDownloadJobNode(el, j) {
    const pct = dlJobPct(j);
    const st = j.status || "";
    const detail = (j.error || j.detail || "").trim();
    const detailText = detail || (st === "queued" ? "等待并发槽位…" : "");
    const pctEl = el.querySelector(".dl-job-pct");
    if (pctEl) pctEl.textContent = `${pct}%`;
    const bar = el.querySelector(".cat-dl-bar i");
    if (bar) bar.style.width = `${pct}%`;
    const detailEl = el.querySelector(".dl-job-detail");
    if (detailEl) { detailEl.textContent = detailText; detailEl.title = detail; }
    const srcEl = el.querySelector(".dl-job-src");
    if (srcEl) srcEl.textContent = dlJobSourceLabel(j);
    const repoEl = el.querySelector(".dl-job-repo");
    if (repoEl) {
      const repo = dlJobRepo(j);
      repoEl.textContent = repo;
      repoEl.title = repo;
    }
  }

  function renderDownloadQueue() {
    const boxes = [$("modelsDownloads"), $("logsDownloads")].filter(Boolean);
    const jobs = Array.isArray(DL_JOBS) ? DL_JOBS.slice() : [];
    const order = { running: 0, queued: 1, interrupted: 2, paused: 3, failed: 4, completed: 5 };
    jobs.sort((a, b) => {
      const oa = Object.prototype.hasOwnProperty.call(order, a.status) ? order[a.status] : 9;
      const ob = Object.prototype.hasOwnProperty.call(order, b.status) ? order[b.status] : 9;
      if (oa !== ob) return oa - ob;
      // 2.9.2 追加修正：同状态按创建时间 / id 稳定排序；updatedAt 随进度刷新，不能参与排序否则队列每次跳动。
      const ca = Number(a.createdAt) || 0;
      const cb = Number(b.createdAt) || 0;
      if (ca !== cb) return cb - ca;
      return String(a.id || "").localeCompare(String(b.id || ""));
    });
    const active = jobs.filter((j) => j.status === "running");
    const queued = jobs.filter((j) => j.status === "queued");
    const completed = jobs.filter((j) => j.status === "completed").slice(0, 3);
    const shown = jobs.filter((j) => j.status !== "completed").concat(completed);
    const summary = (active.length || queued.length)
      ? `运行中 ${active.length} · 排队 ${queued.length} · 并行上限 ${DL_CONCURRENCY}`
      : `暂无进行中的下载（并行上限 ${DL_CONCURRENCY}）`;
    for (const id of ["dlQueueSummary", "logsDlSummary"]) {
      const el = $(id);
      if (el) el.textContent = summary;
    }
    for (const box of boxes) {
      const isLogs = box.id === "logsDownloads";
      if (!shown.length) {
        if (box.dataset.dlSig === "empty" && box.querySelector(".dl-queue-empty")) continue;
        box.innerHTML = `<div class="dl-queue-empty">${isLogs ? "暂无模型下载任务。可在「模型库」开始下载多个模型，下载队列会显示在这里。" : "暂无模型下载任务。在下方推荐模型点击「开始下载」；可同时下载多个模型，超出的任务自动排队。"}</div>`;
        box.dataset.dlSig = "empty";
        continue;
      }
      const sig = shown.map((j) => [j.id, j.status || "", dlJobSourceLabel(j), dlJobRepo(j), j.title || j.repo || ""].join("~")).join("|");
      if (box.dataset.dlSig === sig) {
        const nodes = Array.from(box.children).filter((n) => n.classList && n.classList.contains("dl-job"));
        if (nodes.length === shown.length) {
          shown.forEach((j, i) => patchDownloadJobNode(nodes[i], j));
          continue;
        }
      }
      box.innerHTML = shown.map((j) => {
        const pct = dlJobPct(j);
        const st = j.status || "";
        const stLabel = DL_STATUS_LABEL[st] || st;
        const detail = (j.error || j.detail || "").trim();
        const barCls = st === "failed" ? "err" : st === "completed" ? "ok" : (st === "paused" || st === "interrupted") ? "paused" : st === "queued" ? "queued" : "";
        const canPause = st === "running" || st === "queued";
        const canResume = st === "paused" || st === "interrupted" || st === "failed";
        const canRemove = !canPause;
        const btns = [];
        if (canPause) {
          btns.push(`<button type="button" class="mini" data-dl-act="pause" data-id="${esc(j.id)}" title="${st === "queued" ? "取消排队（保留任务，可随时继续）" : "暂停下载（已下载部分保留，可继续续传）"}">${st === "queued" ? "取消排队" : "暂停"}</button>`);
        }
        if (canResume) {
          btns.push(`<button type="button" class="mini" data-dl-act="resume" data-id="${esc(j.id)}">${st === "failed" ? "重试" : "继续下载"}</button>`);
        }
        if (canRemove) {
          btns.push(`<button type="button" class="mini" data-dl-act="remove" data-id="${esc(j.id)}" title="从下载列表移除（不删除已下载文件）">移除</button>`);
        }
        return `<div class="dl-job ${esc(st)}" data-job-id="${esc(j.id)}" data-status="${esc(st)}">
          <div class="dl-job-head">
            <span class="dl-job-title" title="${esc(j.title || j.repo || "")}">${esc(j.title || j.repo || "模型下载")}</span>
            <span class="dl-job-src">${esc(dlJobSourceLabel(j))}</span>
            <span class="cat-dl-status ${esc(st)}">${esc(stLabel)}${st === "queued" ? " · 等待空闲" : ""}</span>
            <span class="dl-job-pct">${pct}%</span>
            <span class="dl-job-actions">${btns.join("")}</span>
          </div>
          <div class="cat-dl-bar ${barCls}"><i style="width:${pct}%"></i></div>
          <div class="dl-job-meta"><span class="dl-job-repo" title="${esc(dlJobRepo(j))}">${esc(dlJobRepo(j))}</span><span class="dl-job-detail" title="${esc(detail)}">${esc(detail || (st === "queued" ? "等待并发槽位…" : ""))}</span></div>
        </div>`;
      }).join("");
      box.dataset.dlSig = sig;
    }
    if (!RUN.active) updateActionState();
  }

  function renderDiskInfo() {
    const el = $("modelsDiskInfo");
    if (!el) return;
    if (DISK_FREE === null || DISK_FREE === undefined) {
      el.textContent = "模型目录可用空间：计算中…";
    } else if (!DISK_FREE) {
      el.textContent = "模型目录可用空间：未知";
    } else {
      el.textContent = `模型目录可用空间：${fmtSize(DISK_FREE)}${DISK_FREE_DIR ? "" : "（数据目录）"}`;
    }
  }

  async function refreshDiskFree() {
    if (!CONFIG || !CONFIG.env) return;
    const dir = CONFIG.env.modelsDir || "";
    try {
      const free = await invoke("diskFree", { path: dir });
      DISK_FREE = Number(free) || 0;
    } catch (e) { DISK_FREE = null; }
    DISK_FREE_DIR = dir;
    renderDiskInfo();
  }

  function renderModelsPage() {
    const dir = CONFIG.env.modelsDir || "";
    $("modelsDirLabel").textContent = dir || "未设置模型根目录";
    syncDlConcurrencyUI();
    renderDownloadQueue();
    renderDiskInfo();
    const list = $("modelsList");
    const cards = (MODEL_DIRS || []).map((m) => `
      <div class="model-card">
        <div class="model-name" title="${esc(m.path)}">${esc(m.name)}</div>
        <div class="model-meta">
          <span>${esc(fmtSize(m.sizeBytes))}</span>
          <span>${m.fileCount} 个文件</span>
          <span>${m.safetensorsCount} 个 safetensors</span>
          ${m.hasConfigJson ? "<span>含 config.json</span>" : ""}
        </div>
        <div class="model-meta"><span>修改于 ${esc(fmtTime(m.modifiedMs))}</span></div>
        <div class="model-actions">
          <button type="button" class="mini" data-act="use" data-path="${esc(m.path)}">用作模型路径</button>
          <button type="button" class="mini" data-act="open" data-path="${esc(m.path)}">打开目录</button>
        </div>
      </div>`).join("");
    list.innerHTML = cards;
    $("modelsEmpty").hidden = MODEL_DIRS.length > 0;
    updateAssetCounts();
    if (currentPage === "models") renderCtxModels();
    if (currentPage === "assets") renderAssetModels();
    renderSingularityBanner();
    renderCatalog();
    ensureHfCliModule();
    if (currentPage === "models") {
      refreshDiskFree();
      refreshDownloadJobs();
    }
  }

  function renderCatalog() {
    renderCatalogStatus();
    const box = $("modelCatalog");
    if (!box) return;
    if (!MODEL_CATALOG.length) {
      const s = CATALOG_SNAPSHOT || {};
      let msg = i18nText("暂无可用模型清单。请点击「刷新清单」重试。");
      if (CATALOG_SYNCING) msg = i18nText("正在从仓库在线拉取可用模型清单…（GitHub 优先，CNB 托底）");
      else if (!CATALOG_LOADED) msg = i18nText("正在读取本地清单缓存…");
      else if (s.modelsError) msg = i18nText("模型清单尚未获取：{e}", { e: s.modelsError });
      box.innerHTML = `<div class="list-empty">${esc(msg)}</div>`;
      CATALOG_JOB_SIG = "";
      return;
    }
    const singIdx = singularityCatalogIndex();
    box.innerHTML = MODEL_CATALOG.map((item, idx) => {
      const repo = catalogRepo(item);
      const sizeBadge = `<div class="cat-size-line">
          <span class="cat-size" title="按 HuggingFace 官方仓库 2027-01-02 的文件体积汇总">下载约 ${esc(fmtGb(item.sizeGb))} GB</span>
          <span class="cat-reserve">建议预留 ≥ ${esc(item.reserveGb)} GB</span>
          ${item.sizeNote ? `<span class="cat-size-note">${esc(item.sizeNote)}</span>` : ""}
        </div>`;
      const repoHtml = repo
        ? `<div class="cat-repo-col"><div class="cat-repo">${esc(repo)}</div>${sizeBadge}</div>`
        : `<div class="cat-repo-col"><div class="cat-repo unavail">ModelScope 暂无官方仓库 · HF：${esc(item.hf)}</div>${sizeBadge}</div>`;
      const msDisabled = item.ms === null ? 'disabled title="ModelScope 暂无官方仓库"' : "";
      const isSing = idx === singIdx;
      let singBadgeHtml = "";
      let singButtons = "";
      if (isSing) {
        const st = SING_STATUS;
        const running = singularityPrepRunning();
        const info = singBadgeInfo(st, running);
        singBadgeHtml = `<span class="cat-tag sing-state ${esc(info.cls)}">${esc(info.text)}</span>`;
        if (running) {
          singButtons = `<button type="button" class="mini" data-cat="stop" data-idx="${idx}">停止</button>`;
        } else if (st) {
          if (st.state === "downloaded") {
            singButtons = `<button type="button" class="mini" data-cat="prep" data-idx="${idx}">转换并生成缓存</button>`;
          } else if (st.state === "converted") {
            singButtons = `<button type="button" class="mini" data-cat="prep" data-idx="${idx}">生成缓存</button><button type="button" class="mini" data-cat="force" data-idx="${idx}">重转</button>`;
          } else if (st.state === "cache_ready_base_missing") {
            singButtons = `<button type="button" class="mini" data-cat="base" data-idx="${idx}">下载基础模型</button>`;
          } else if (st.state === "ready") {
            singButtons = `<button type="button" class="mini" data-cat="generate" data-idx="${idx}">去生成</button><button type="button" class="mini" data-cat="force" data-idx="${idx}">重转</button>`;
          } else if (st.state === "converted_invalid") {
            singButtons = `<button type="button" class="mini" data-cat="force" data-idx="${idx}">重新转换</button>`;
          }
        }
      }
      // 2.6.0：下载任务状态（运行中显示进度 + 暂停；暂停 / 中断 / 失败可续传；完成显示已下载）
      const job = modelDownloadJob(item);
      let dlInfoHtml = "";
      let dlBtnLabel = "开始下载";
      let dlBtnDisabled = "";
      let pauseBtn = "";
      if (job) {
        const pct = Math.max(0, Math.min(100, Number(job.progress) || 0));
        const stLabels = { queued: "排队中", running: "下载中", paused: "已暂停 · 可续传", interrupted: "上次中断 · 启动后自动续传", failed: "下载失败 · 可重试", completed: "已下载完成" };
        const stLabel = stLabels[job.status] || job.status;
        const detail = (job.error || job.detail || "").trim();
        const barCls = job.status === "failed" ? "err" : job.status === "completed" ? "ok" : job.status === "paused" || job.status === "interrupted" ? "paused" : "";
        dlInfoHtml = `<div class="cat-dl" data-job-id="${esc(job.id)}" data-job-status="${esc(job.status)}">
            <div class="cat-dl-line">
              <span class="cat-dl-status ${esc(job.status)}">${esc(stLabel)}</span>
              <span class="cat-dl-pct">${pct}%</span>
              <span class="cat-dl-detail" title="${esc(detail)}">${esc(detail)}</span>
            </div>
            <div class="cat-dl-bar ${barCls}"><i style="width:${pct}%"></i></div>
          </div>`;
        if (job.status === "queued") {
          dlBtnLabel = "排队中…";
          dlBtnDisabled = "disabled";
          pauseBtn = `<button type="button" class="mini" data-cat="pause" data-idx="${idx}" data-id="${esc(job.id)}" title="取消排队（保留任务，可随时继续）">取消排队</button>`;
        } else if (job.status === "running") {
          dlBtnLabel = "下载中…";
          dlBtnDisabled = "disabled";
          pauseBtn = `<button type="button" class="mini" data-cat="pause" data-idx="${idx}" data-id="${esc(job.id)}" title="暂停下载（已下载部分保留，可继续续传）">暂停</button>`;
        } else if (job.status === "completed") {
          dlBtnLabel = "重新下载";
        } else if (job.status === "failed") {
          dlBtnLabel = "重试下载";
        } else {
          dlBtnLabel = "继续下载";
        }
      }
      if (DL_STARTING.has(catalogItemKey(item, idx))) {
        dlBtnLabel = DL_SOURCE === "auto" ? "正在探测下载源…" : "正在启动…";
        dlBtnDisabled = "disabled";
        pauseBtn = "";
      }
      return `
      <div class="cat-row ${isSing ? "cat-row-sing" : ""}" id="cat-row-${idx}">
        <div class="cat-name">${esc(item.name)}${singBadgeHtml}<span class="cat-tag ${esc(item.tagClass || "")}">${esc(item.tag)}</span></div>
        ${repoHtml}
        <div class="cat-note">${esc(item.note)}</div>
        <div class="cat-ops">
          ${singButtons}
          <button type="button" class="mini" data-cat="hf" data-idx="${idx}" title="打开 HuggingFace 页面">HF</button>
          <button type="button" class="mini" data-cat="ms" data-idx="${idx}" ${msDisabled} title="打开 ModelScope 页面">MS</button>
          <button type="button" class="mini" data-cat="copy" data-idx="${idx}">复制命令</button>
          ${pauseBtn}
          <button type="button" class="mini" data-cat="dl" data-idx="${idx}" ${dlBtnDisabled}>${dlBtnLabel}</button>
        </div>
        <div class="cat-cmd" data-cmd-idx="${idx}">${esc(catalogCommand(item))}</div>
        ${dlInfoHtml}
      </div>`;
    }).join("");
    CATALOG_JOB_SIG = catalogJobSignature();
  }

  function refreshCatalogCommands() {
    MODEL_CATALOG.forEach((item, idx) => {
      const el = document.querySelector(`.cat-cmd[data-cmd-idx="${idx}"]`);
      if (el) el.textContent = catalogCommand(item);
    });
  }

  async function copyCatalogCommand(item, idx) {
    let source = DL_SOURCE;
    let repo = catalogRepo(item);
    const requestedAuto = source === "auto";
    if (source === "auto") {
      try {
        const res = await invoke("previewDownloadSource", {
          repo: item.hf,
          msRepo: catalogMsRepo(item),
          include: item.include ? [item.include] : []
        });
        source = (res && res.source) || "hf-mirror";
        repo = (res && res.repo) || item.hf;
      } catch (e) {
        toast("自动探测下载源失败：" + String(e), true);
        return;
      }
    }
    // 2.9.2：复制命令前解析当前 venv 实际使用的 HF CLI 模块（旧版 0.x 不带 --format human）
    const hfMod = await ensureHfCliModule();
    const cmd = buildCatalogCommand(item, source, repo, hfMod);
    const el = document.querySelector(`.cat-cmd[data-cmd-idx="${idx}"]`);
    if (el) el.textContent = cmd;
    await copyText(cmd);
    if (requestedAuto && DL_SOURCE === "auto") toast(`已按自动探测选择 ${dlSourceName(source)} 并复制对应命令`);
  }

  function catalogItemKey(item, idx) {
    return Number.isInteger(idx)
      ? `idx:${idx}`
      : `repo:${item.hf || ""}|${item.folder || ""}|${item.subdir || ""}`;
  }

  async function startModelDownload(item, idx) {
    const key = catalogItemKey(item, idx);
    if (DL_STARTING.has(key)) return;
    const repo = DL_SOURCE === "modelscope" ? catalogRepo(item) : item.hf;
    if (!repo) {
      toast("该模型暂无 ModelScope 官方仓库，请切换到自动探测、hf-mirror 镜像 / HuggingFace", true);
      return;
    }
    if (!CONFIG.env.modelsDir) {
      toast("请先在「环境与设置」填写模型根目录", true);
      switchPage("settings");
      return;
    }
    const job = modelDownloadJob(item);
    const isFresh = !job || job.status === "completed";
    // 2.9.2：先按模型上锁（允许不同模型并行启动，重复点击同一模型直接忽略）
    DL_STARTING.add(key);
    if (currentPage === "models") renderCatalog();
    try {
      const saved = await saveConfigNow();
      if (!saved) { toast("保存设置失败，无法开始下载", true); return; }
      // 2.6.0：开始全新下载前检查目标磁盘可用空间（续传不重复提示）
      if (isFresh) {
        await refreshDiskFree();
        const need = (Number(item.reserveGb) || 0) * 1024 * 1024 * 1024;
        if (need > 0 && DISK_FREE && DISK_FREE < need) {
          const ok = await askConfirm({
            title: "磁盘空间可能不足",
            body: `${item.name} 下载约需 ${fmtGb(item.sizeGb)} GB，建议预留 ≥ ${item.reserveGb} GB；当前模型目录可用空间约 ${fmtSize(DISK_FREE)}。仍要继续下载吗？`,
            okText: "仍然下载",
            cancelText: "取消",
            danger: false
          });
          if (!ok) return;
        }
      }
      const target = joinWin(CONFIG.env.modelsDir, catalogRelDir(item));
      const include = item.include ? [item.include] : [];
      const chosen = await invoke("startDownload", { repo, source: DL_SOURCE, msRepo: catalogMsRepo(item), targetDir: target, include, title: item.name });
      await refreshDownloadJobs();
      const fresh = modelDownloadJob(item);
      const effSource = (typeof chosen === "string" && chosen) ? chosen : (DL_SOURCE === "auto" ? "auto" : DL_SOURCE);
      const srcName = (DL_SOURCE === "auto" && effSource !== "auto") ? autoSourceName(effSource) : dlSourceName(effSource);
      const reused = !!(job && job.status && job.status !== "completed" && fresh && fresh.id === job.id);
      if (reused) {
        const pct = Math.max(0, Math.min(99, Number(job.progress) || 0));
        if (fresh.status === "queued") toast(`已加入下载队列：${item.name}（将从 ${pct}% 断点续传，${srcName}）`);
        else toast(`已继续下载 ${item.name}（从 ${pct}% 断点续传，${srcName}）`);
      } else if (fresh && fresh.status === "queued") {
        toast(`已加入下载队列：${item.name}（并行上限 ${DL_CONCURRENCY}，有空位后自动开始）`);
      } else {
        toast(`已开始下载 ${item.name}（${srcName}；支持暂停与断点续传）`);
      }
    } catch (e) {
      toast("下载启动失败：" + String(e), true);
      await refreshDownloadJobs();
    } finally {
      DL_STARTING.delete(key);
      if (currentPage === "models") renderCatalog();
    }
  }

  async function pauseModelDownload(jobId) {
    try {
      await invoke("pauseDownload", { id: jobId });
      toast("已暂停 / 取消排队，已下载部分保留；可随时继续下载");
      await refreshDownloadJobs();
    } catch (e) {
      toast("暂停失败：" + String(e), true);
      await refreshDownloadJobs();
    }
  }

  async function resumeModelDownload(jobId) {
    try {
      await invoke("resumeDownload", { id: jobId });
      await refreshDownloadJobs();
      const job = DL_JOBS.find((j) => j && j.id === jobId);
      if (job && job.status === "queued") toast(`已加入下载队列，等待空闲槽位自动开始：${job.title || job.repo}`);
      else toast("已继续下载");
    } catch (e) {
      toast("继续下载失败：" + String(e), true);
      await refreshDownloadJobs();
    }
  }

  async function removeModelDownload(jobId) {
    try {
      await invoke("removeDownload", { id: jobId });
      toast("已从下载列表移除（不会删除已下载的文件）");
      await refreshDownloadJobs();
    } catch (e) {
      toast("移除失败：" + String(e), true);
      await refreshDownloadJobs();
    }
  }

  // ---------------------------- 技能（Skills） ----------------------------
  async function refreshSkills(showToast) {
    const lx = (CONFIG && CONFIG.env && CONFIG.env.lightx2vDir) || "";
    try {
      SKILLS = await invoke("skillList", { lightx2vDir: lx });
    } catch (e) {
      SKILLS = [];
      toast("读取技能失败：" + String(e), true);
    }
    renderSkills();
    if (showToast) toast(`技能库已刷新（${SKILLS.length} 个）`);
  }

  function skillRecipeLine(r) {
    if (!r) return "无配方（仅说明文档）";
    const parts = [];
    if (r.task || r.modelCls) parts.push(`${r.task || "?"} → ${r.modelCls || "?"}`);
    if (r.configJson) parts.push(r.configJson);
    if (r.loras && r.loras.length) parts.push(`LoRA ×${r.loras.length}`);
    if (r.width && r.height) parts.push(`${r.width}×${r.height}`);
    else if (r.aspectRatio) parts.push(r.aspectRatio);
    if (r.numFrames) parts.push(`${r.numFrames} 帧`);
    if (r.modelVariant) parts.push(`variant=${r.modelVariant}`);
    return parts.join(" · ");
  }

  function renderSkills() {
    const box = $("skillsList");
    if (!box) return;
    box.innerHTML = SKILLS.map((s, idx) => `
      <div class="skill-card" data-idx="${idx}" data-id="${esc(s.id)}">
        <div class="skill-head">
          <span class="skill-title">${esc(s.title || s.name || s.id)}</span>
          <span class="skill-badge ${s.source === "project" ? "project" : ""}">${s.source === "project" ? "LightX2V 项目" : "数据目录"}</span>
          ${s.version ? `<span class="skill-ver">v${esc(s.version)}</span>` : ""}
          ${s.hasRecipe ? "" : '<span class="skill-ver">仅说明</span>'}
        </div>
        <div class="skill-desc">${esc(s.description || "（无描述）")}</div>
        ${(s.tags && s.tags.length) ? `<div class="skill-tags">${s.tags.map((t) => `<span class="skill-tag">${esc(t)}</span>`).join("")}</div>` : ""}
        <div class="skill-recipe-line" title="${esc(skillRecipeLine(s.recipe))}">${esc(skillRecipeLine(s.recipe))}</div>
        ${s.error ? `<div class="skill-recipe-line" style="color:var(--err)">${esc(s.error)}</div>` : ""}
        <div class="skill-actions">
          <button type="button" class="mini" data-skill="apply" data-idx="${idx}" ${s.hasRecipe ? "" : 'disabled title="该技能没有配方"'}>套用到生成页</button>
          <button type="button" class="mini" data-skill="view" data-idx="${idx}">查看说明</button>
          <button type="button" class="mini" data-skill="export" data-idx="${idx}">导出</button>
          ${s.source === "user" ? `<button type="button" class="mini danger-mini" data-skill="delete" data-idx="${idx}">删除</button>` : ""}
        </div>
      </div>`).join("");
    $("skillsEmpty").hidden = SKILLS.length > 0;
    $("skillsSummary").textContent = `${SKILLS.length} 个技能` + (INFO && INFO.skillsDir ? ` · 技能目录：${INFO.skillsDir}` : "");
    renderCtxRecipes();
    updateAssetCounts();
    if (currentPage === "skills") renderCtxSkills();
    if (currentPage === "assets") renderAssetModels();
  }

  function applySkill(skill) {
    if (!skill) return;
    if (!skill.recipe) { toast("该技能没有配方（仅说明文档）", true); return; }
    const r = skill.recipe;
    const task = r.task || ($("task").value || "").trim() || DEFAULT_FORM.task;
    const cls = r.modelCls || ($("modelCls").value || "").trim() || DEFAULT_FORM.modelCls;
    $("task").value = task;
    $("modelCls").value = cls;
    if (r.modelPath !== undefined && r.modelPath !== null) $("modelPath").value = r.modelPath;
    let cfg = (r.configJson !== undefined && r.configJson !== null) ? r.configJson : ($("configJson").value || "");
    let cfgNote = "";
    if (cfg && CONFIG_FILES.length && !CONFIG_FILES.some((f) => f.rel === cfg)) {
      const alt = suggestConfig(task, cls);
      if (alt) { cfgNote = `（技能指定的 ${cfg} 不存在，已改用 ${alt}）`; cfg = alt; }
    }
    $("configJson").value = cfg;
    LAST_AUTO_CONFIG = cfg;
    if (r.modelVariant !== undefined && r.modelVariant !== null) $("modelVariant").value = r.modelVariant;
    if (r.prompt !== undefined && r.prompt !== null) $("prompt").value = r.prompt;
    if (r.negativePrompt !== undefined && r.negativePrompt !== null) $("negativePrompt").value = r.negativePrompt;
    if (r.width !== undefined && r.width !== null) $("width").value = r.width;
    if (r.height !== undefined && r.height !== null) $("height").value = r.height;
    if (r.numFrames !== undefined && r.numFrames !== null) $("numFrames").value = r.numFrames;
    if (r.seed !== undefined && r.seed !== null) $("seed").value = r.seed;
    if (r.inferSteps !== undefined && r.inferSteps !== null) $("inferSteps").value = r.inferSteps;
    if (r.aspectRatio !== undefined && r.aspectRatio !== null) $("aspectRatio").value = r.aspectRatio;
    if (r.outputName !== undefined && r.outputName !== null) $("outputName").value = r.outputName;
    if (r.extraArgs !== undefined && r.extraArgs !== null) $("extraArgs").value = r.extraArgs;
    if (r.usePromptEnhancer !== undefined && r.usePromptEnhancer !== null) $("usePromptEnhancer").checked = !!r.usePromptEnhancer;
    if (Array.isArray(r.loras)) FORM_LORAS = r.loras.map(normalizeLora);
    if (r.loraMode !== undefined && r.loraMode !== null) $("loraMode").value = r.loraMode;
    if (Array.isArray(r.refImagePaths)) $("refImagePaths").value = r.refImagePaths.join("\n");
    if (Array.isArray(r.refVideoPaths)) $("refVideoPaths").value = r.refVideoPaths.join("\n");
    if (Array.isArray(r.refAudioPaths)) $("refAudioPaths").value = r.refAudioPaths.join("\n");
    renderLoras();
    syncSizePreset();
    syncRatioButtons();
    syncTaskTab();
    applyTaskVisibility();
    updateFramesHint();
    updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
    updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview");
    switchPage("generate");
    onFormChanged();
    toast(`已套用技能：${skill.title || skill.id}${cfgNote}`);
  }

  function viewSkill(skill) {
    SKILL_VIEW_IDX = SKILLS.indexOf(skill);
    $("skillViewTitle").textContent = `技能 · ${skill.title || skill.name || skill.id}`;
    $("skillViewMeta").innerHTML = [
      kvRow("标识", `<span class="mono">${esc(skill.id)}</span>`),
      kvRow("来源", esc(skill.source === "project" ? "LightX2V 项目目录 skills\\（只读）" : "数据目录 skills\\")),
      kvRow("描述", esc(skill.description || "—")),
      kvRow("标签", (skill.tags || []).map(esc).join("、") || "—"),
      kvRow("目录", `<span class="mono">${esc(skill.dir)}</span>`)
    ].join("");
    $("skillViewBody").textContent = skill.body || "（无正文）";
    $("skillViewRecipe").textContent = skill.recipe ? JSON.stringify(skill.recipe, null, 2) : "（该技能没有配方）";
    $("skillViewApplyBtn").disabled = !skill.hasRecipe;
    $("skillViewDialog").showModal();
  }

  async function exportSkill(skill) {
    try {
      const dest = await invoke("pickSaveFile", { title: "导出技能", defaultName: `${skill.id}.skill.json`, kind: "skilljson" });
      if (!dest) return;
      await invoke("skillExport", { id: skill.id, dest, lightx2vDir: (CONFIG.env && CONFIG.env.lightx2vDir) || "" });
      toast(`已导出技能：${dest}`);
    } catch (e) { toast("导出失败：" + String(e), true); }
  }

  function openSkillInstallUrlDialog() {
    $("skillInstallUrlInput").value = "";
    $("skillInstallUrlDialog").showModal();
    setTimeout(() => { try { $("skillInstallUrlInput").focus(); } catch (e) {} }, 30);
  }

  async function installSkillFromUrl() {
    const url = $("skillInstallUrlInput").value.trim();
    if (!url) { toast("请输入技能链接", true); return; }
    if (!/^https?:\/\//i.test(url) && !/^github\.com\//i.test(url) && !/^www\.github\.com\//i.test(url)) {
      toast("仅支持 http(s) 链接", true);
      return;
    }
    try {
      const res = await invoke("skillInstallUrl", { url });
      const n = (res.imported || []).length;
      const sk = (res.skipped || []).length;
      if (n === 0) {
        toast(`安装失败：未导入任何技能${sk ? `（跳过 ${sk} 个）` : ""}`, true);
        return;
      }
      $("skillInstallUrlDialog").close();
      toast(`已从链接安装 ${n} 个技能${sk ? `，跳过 ${sk} 个` : ""}`);
      await refreshSkills();
    } catch (e) { toast("安装失败：" + String(e), true); }
  }

  function openSkillNewDialog() {
    $("skillNewTitle").value = "";
    $("skillNewId").value = "";
    $("skillNewId").dataset.touched = "";
    $("skillNewDesc").value = "";
    $("skillNewVersion").value = "1.0.0";
    $("skillNewTags").value = "";
    $("skillNewBody").value = "";
    $("skillNewIncludeRecipe").checked = true;
    $("skillNewDialog").showModal();
  }

  async function createSkillFromForm() {
    const title = $("skillNewTitle").value.trim();
    const id = $("skillNewId").value.trim().toLowerCase();
    const description = $("skillNewDesc").value.trim();
    const version = $("skillNewVersion").value.trim() || "1.0.0";
    const tags = $("skillNewTags").value.split(/[,，]/).map((s) => s.trim()).filter(Boolean);
    const body = $("skillNewBody").value;
    if (!title) { toast("请填写技能名称", true); return; }
    if (!/^[a-z0-9_-]{2,48}$/.test(id)) { toast("技能标识只能包含小写字母、数字、- 与 _，长度 2–48", true); return; }
    if (!description) { toast("请填写一句话描述", true); return; }
    let recipe = null;
    if ($("skillNewIncludeRecipe").checked) {
      const f = collectForm();
      const r = { task: f.task, modelCls: f.modelCls };
      if (f.configJson) r.configJson = f.configJson;
      if (f.modelVariant) r.modelVariant = f.modelVariant;
      if (f.prompt) r.prompt = f.prompt;
      if (f.negativePrompt) r.negativePrompt = f.negativePrompt;
      if (f.width) r.width = f.width;
      if (f.height) r.height = f.height;
      if (f.numFrames) r.numFrames = f.numFrames;
      r.seed = f.seed;
      if (f.inferSteps) r.inferSteps = f.inferSteps;
      if (f.aspectRatio) r.aspectRatio = f.aspectRatio;
      if (f.outputName) r.outputName = f.outputName;
      if (f.extraArgs) r.extraArgs = f.extraArgs;
      r.usePromptEnhancer = !!f.usePromptEnhancer;
      if (f.loras && f.loras.length) r.loras = f.loras.map(normalizeLora);
      if (f.loraMode) r.loraMode = f.loraMode;
      if (f.refImagePaths && f.refImagePaths.length) r.refImagePaths = f.refImagePaths;
      if (f.refVideoPaths && f.refVideoPaths.length) r.refVideoPaths = f.refVideoPaths;
      if (f.refAudioPaths && f.refAudioPaths.length) r.refAudioPaths = f.refAudioPaths;
      recipe = r;
    }
    try {
      const created = await invoke("skillCreate", {
        payload: { id, name: id, title, description, version, author: "", tags, body, recipe }
      });
      $("skillNewDialog").close();
      toast(`已创建技能：${created.title || created.id}`);
      await refreshSkills();
    } catch (e) { toast("创建失败：" + String(e), true); }
  }

  // ---------------------------- 引擎与运行环境 ----------------------------
  const ENG_FORM_IDS = [
    "engEngineDir", "engRuntimeDir", "engSource", "engCustomUrl", "engDeviceBackend", "engTorchCuda", "engTorchMirror",
    "engPypi", "engCustomPypi", "engBasePython", "engForceEngine", "engReinstall", "engSkipTorch", "engSkipLightx2v"
  ];

  function syncEngineForm() {
    if (!CONFIG || !$("engEngineDir")) return;
    const env = CONFIG.env || {};
    const inst = CONFIG.install || {};
    $("engEngineDir").value = env.engineDir || "";
    $("engRuntimeDir").value = env.runtimeDir || "";
    $("engSource").value = inst.engineSource || "ghproxy";
    $("engCustomUrl").value = inst.customEngineUrl || "";
    $("engDeviceBackend").value = env.deviceBackend || "auto";
    $("engTorchCuda").value = inst.torchCuda || "auto";
    $("engTorchMirror").value = inst.torchMirror || "nju";
    $("engPypi").value = inst.pypiMirror || "tuna";
    $("engCustomPypi").value = inst.customPypiUrl || "";
    $("engBasePython").value = inst.basePython || "";
    $("engForceEngine").checked = !!inst.forceEngine;
    $("engReinstall").checked = !!inst.reinstall;
    $("engSkipTorch").checked = !!inst.skipTorch;
    $("engSkipLightx2v").checked = !!inst.skipLightx2v;
    updateEngineFormVisibility();
  }

  function readEngineOptions() {
    const env = CONFIG.env;
    env.engineDir = $("engEngineDir").value.trim();
    env.runtimeDir = $("engRuntimeDir").value.trim();
    env.deviceBackend = $("engDeviceBackend").value || "auto";
    CONFIG.install = Object.assign({}, CONFIG.install, {
      engineSource: $("engSource").value,
      customEngineUrl: $("engCustomUrl").value.trim(),
      torchCuda: $("engTorchCuda").value,
      torchMirror: $("engTorchMirror").value,
      pypiMirror: $("engPypi").value,
      customPypiUrl: $("engCustomPypi").value.trim(),
      basePython: $("engBasePython").value.trim(),
      forceEngine: $("engForceEngine").checked,
      reinstall: $("engReinstall").checked,
      skipTorch: $("engSkipTorch").checked,
      skipLightx2v: $("engSkipLightx2v").checked
    });
    const i = CONFIG.install;
    return {
      engineDir: env.engineDir || "", runtimeDir: env.runtimeDir || "",
      deviceBackend: env.deviceBackend || "auto",
      engineSource: i.engineSource, customEngineUrl: i.customEngineUrl,
      torchCuda: i.torchCuda, torchMirror: i.torchMirror,
      pypiMirror: i.pypiMirror, customPypiUrl: i.customPypiUrl,
      basePython: i.basePython, forceEngine: !!i.forceEngine, reinstall: !!i.reinstall,
      skipTorch: !!i.skipTorch, skipLightx2v: !!i.skipLightx2v
    };
  }

  function updateEngineFormVisibility() {
    if (!$("engSource")) return;
    $("engCustomUrlField").hidden = $("engSource").value !== "custom";
    $("engCustomPypiField").hidden = $("engPypi").value !== "custom";
    const gpus = (ENV && ENV.gpus) || [];
    const sel = $("engTorchCuda").value;
    const s = ENGINE_STATUS || {};
    const effBackend = s.backend || (CONFIG && CONFIG.env && CONFIG.env.deviceBackend) || "cpu";
    const backendSet = (CONFIG && CONFIG.env && CONFIG.env.deviceBackend) || "auto";
    const rec = s.recommendedTorchCuda || (effBackend === "xpu" ? "xpu" : (effBackend === "cuda" ? "cu128" : (effBackend === "rocm" || effBackend === "other" ? "manual" : "cpu")));
    const eff = sel === "auto" ? rec : sel;
    let gpuTxt;
    if (gpus.length) {
      gpuTxt = `检测到 ${gpus.length} 个设备：` + gpus.map((g) => `#${g.index} ${g.name}（${backendLabelOf(g.backend)}，${gpuMemoryLabel(g)}）`).join("、");
    } else if (effBackend === "cpu") {
      gpuTxt = "未检测到 GPU（NVIDIA / Intel Arc / Core Ultra / AMD 均未发现；自动按 CPU 处理）";
    } else {
      gpuTxt = `未检测到 ${backendLabelOf(effBackend)} 设备（请检查驱动或切换计算后端）`;
    }
    let extra = "";
    if (effBackend === "xpu") {
      extra = s.oneapiDetected ? " · Intel oneAPI 已检测到" : " · 未找到 Intel oneAPI（setvars.bat），LightX2V XPU 适配通常需要 Intel oneAPI Base Toolkit";
      if (eff === "cpu") extra += " · PyTorch 目标为 cpu，与 Intel XPU 不匹配（建议改回 auto 或 xpu）";
    } else if (effBackend === "cuda") {
      if (eff === "cpu") extra += " · PyTorch 目标为 cpu，与 NVIDIA CUDA 不匹配（建议改回 auto 或 cu128）";
    } else if (effBackend === "rocm" || effBackend === "other") {
      extra = " · 自动安装器不提供该后端 PyTorch，请手动配置对应环境与额外环境变量";
    }
    if (sel === "auto" && rec === "manual") {
      extra += " · 自动 PyTorch 安装将跳过";
    }
    $("engTorchHint").textContent = `当前生效：${torchTargetLabel(eff)}${sel === "auto" ? "（自动）" : ""} · 计算后端：${backendLabelOf(effBackend)}（${backendSet === "auto" ? "自动" : "手动"}）${extra} · ${gpuTxt}`;
  }

  async function refreshEngineStatus(showToast) {
    readEngineOptions();
    const env = Object.assign({}, CONFIG.env);
    const inst = Object.assign({}, CONFIG.install);
    try {
      ENGINE_STATUS = await invoke("engineStatus", { env, install: inst });
    } catch (e) {
      ENGINE_STATUS = null;
      toast("引擎环境检测失败：" + String(e), true);
    }
    renderEnginePage();
    if (showToast) toast("引擎环境已重新检测");
  }

  function renderEnginePage() {
    const s = ENGINE_STATUS;
    const srcBox = $("engineSourceInfo");
    const rtBox = $("engineRuntimeInfo");
    if (!s) {
      srcBox.innerHTML = kvRow("状态", '<span class="err-t">检测失败</span>');
      rtBox.innerHTML = kvRow("状态", '<span class="err-t">检测失败</span>');
      renderEngineInstallState();
      return;
    }
    const engineText = s.engineExists
      ? `<span class="ok-t">✓</span> 已安装${s.engineVersion ? "（v" + esc(s.engineVersion) + "）" : ""}${s.engineHasGit ? " · Git 仓库" : ""}<br><span class="mono">${esc(s.engineDir)}</span>`
      : `<span class="err-t">✗</span> 未安装${s.engineDir ? "<br>目标目录：" + esc(s.engineDir) : ""}`;
    const spaceText = s.freeSpaceGb > 0
      ? (s.freeSpaceGb >= 30
        ? `${s.freeSpaceGb.toFixed(1)} GB 可用`
        : `<span class="warn-t">${s.freeSpaceGb.toFixed(1)} GB 可用（建议 ≥ 30 GB：完整安装约需 8–12 GB，模型另计）</span>`)
      : "—";
    srcBox.innerHTML = [
      kvRow("引擎状态", engineText),
      kvRow("运行目录", `<span class="mono">${esc(s.runtimeDir || "—")}</span>`),
      kvRow("磁盘空间", spaceText),
      kvRow("下载源", esc({ ghproxy: "gh-proxy 国内加速", gitee: "Gitee 社区镜像", github: "GitHub 官方", custom: "自定义地址" }[$("engSource").value] || $("engSource").value))
    ].join("");

    const pyText = s.venvExists
      ? `<span class="ok-t">✓</span> Python ${esc(s.pythonVersion || "?")}<br><span class="mono">${esc(s.venvPython)}</span>`
      : `<span class="warn-t">未创建</span><br><span class="mono">${esc(s.venvPython || "—")}</span>`;
    let torchText;
    if (s.torchInstalled) {
      let kind;
      if (s.torchXpu) {
        kind = `XPU ${esc(s.torchXpu)}${!s.torchXpuAvailable ? ' · <span class="warn-t">torch.xpu.is_available()=false</span>' : ""}`;
      } else if (s.torchCuda) {
        kind = `CUDA ${esc(s.torchCuda)}${!s.torchCudaAvailable ? ' · <span class="warn-t">torch.cuda.is_available()=false</span>' : ""}`;
      } else {
        kind = "CPU 版";
      }
      torchText = `<span class="ok-t">✓</span> PyTorch ${esc(s.torchVersion)} · ${kind}`;
    } else {
      torchText = '<span class="warn-t">未安装</span>';
    }
    const lxText = s.lxInstalled
      ? `<span class="ok-t">✓</span> lightx2v ${esc(s.lxVersion || "")}${s.lxOrigin ? "<br><span class=\"mono\">" + esc(s.lxOrigin) + "</span>" : ""}`
      : '<span class="warn-t">未检测到可导入的 lightx2v</span>';
    const baseText = s.basePython && s.basePython.ok
      ? `<span class="ok-t">✓</span> Python ${esc(s.basePython.version)} · ${esc(s.basePython.note)}<br><span class="mono">${esc(s.basePython.path)}</span>`
      : `<span class="warn-t">${esc((s.basePython && s.basePython.note) || "未找到 Python 3.10–3.12（安装时按需下载精简 Python 3.12）")}</span>`;
    const portableMb = (Number(s.portablePythonBytes || 0) / 1048576).toFixed(1);
    const portableText = s.portablePython
      ? `<span class="ok-t">✓</span> 已解压：精简便携 Python ${esc(s.portablePythonVersion || "")}<br><span class="mono">${esc(s.portablePython)}</span>`
      : (s.portablePythonVersion
        ? `<span class="warn-t">未下载</span> 精简 Python ${esc(s.portablePythonVersion)}（约 ${portableMb} MB，安装引擎时按需下载，支持断点续传）`
        : "—");
    const gpuText = (s.gpus && s.gpus.length)
      ? s.gpus.map(gpuLine).join("<br>")
      : `<span class="warn-t">未检测到 GPU（当前后端：${esc(s.backendLabel || backendLabelOf(s.backend))}）</span>`;
    const backendText = `${esc(backendLabelOf(s.backend))}（${s.backendSetting === "auto" ? "自动检测" : "手动选择"}）`;
    const envText = s.envUsingManaged
      ? '<span class="ok-t">✓</span> 已启用：环境与设置已指向这套独立环境'
      : '<span class="warn-t">未启用</span>：安装成功后会自动指向；也可在「环境与设置」手动填写';
    const rtRows = [
      kvRow("环境 Python", pyText),
      kvRow("PyTorch", torchText),
      kvRow("lightx2v", lxText),
      kvRow("基础 Python", baseText),
      kvRow("精简 Python", portableText),
      kvRow("计算后端", backendText)
    ];
    if (s.backend === "xpu") {
      rtRows.push(kvRow("Intel oneAPI", s.oneapiDetected
        ? '<span class="ok-t">✓</span> 已检测到 setvars.bat'
        : '<span class="warn-t">未找到 setvars.bat（LightX2V XPU 适配通常需要 Intel oneAPI Base Toolkit）</span>'));
    }
    rtRows.push(kvRow("GPU", gpuText));
    rtRows.push(kvRow("环境状态", envText));
    rtRows.push(kvRow("就绪状态", s.ready ? '<span class="ok-t">✓ 引擎与环境已就绪，可直接回生成工作台</span>' : '<span class="warn-t">尚未就绪：可点击下方按钮一键安装 / 补齐</span>'));
    rtBox.innerHTML = rtRows.join("");
    updateEngineFormVisibility();
    renderEngineInstallState();
  }

  function renderInstallSteps() {
    const box = $("installSteps");
    if (!box) return;
    const steps = (INSTALL.steps && INSTALL.steps.length) ? INSTALL.steps : INSTALL_STEPS;
    box.innerHTML = steps.map((st) => {
      const icon = st.status === "running" ? '<span class="spin"></span>' : (INSTALL_STEP_ICON[st.status] || "○");
      const msg = st.message || INSTALL_STEP_STATUS_TEXT[st.status] || "";
      return `<div class="step-row ${esc(st.status)}" data-step="${esc(st.id)}"><span class="step-icon">${icon}</span><span class="step-title">${esc(st.title)}</span><span class="step-msg">${esc(msg)}</span></div>`;
    }).join("");
  }

  function renderEngineInstallState() {
    const st = $("engineStatusText");
    if (!st) return;
    const running = INSTALL.state === "running";
    $("engineStopBtn").disabled = !running;
    $("engineInstallBtn").disabled = running;
    if (running) {
      const done = (INSTALL.steps || []).filter((x) => ["success", "skipped", "warning"].includes(x.status)).length;
      st.textContent = `正在安装 · 已完成 ${done}/${(INSTALL.steps || []).length} 步 · 耗时 ${fmtElapsed(Date.now() - (INSTALL.startedAt || Date.now()))}`;
      st.className = "status run";
    } else if (INSTALL.state === "success") {
      st.textContent = `✔ 安装完成${INSTALL.envApplied ? " · 已自动启用独立环境" : ""}${INSTALL.endedAt && INSTALL.startedAt ? " · 耗时 " + fmtDuration(INSTALL.endedAt - INSTALL.startedAt) : ""}`;
      st.className = "status ok";
    } else if (INSTALL.state === "failed") {
      st.textContent = "✘ 安装失败：" + (INSTALL.error || "未知错误");
      st.className = "status err";
    } else if (INSTALL.state === "cancelled") {
      st.textContent = "■ 已停止安装";
      st.className = "status";
    } else if (ENGINE_STATUS) {
      st.textContent = ENGINE_STATUS.ready ? "就绪 · 引擎与环境已可用" : "就绪 · 点击「下载引擎并补齐运行环境」开始安装";
      st.className = ENGINE_STATUS.ready ? "status ok" : "status";
    } else {
      st.textContent = "就绪";
      st.className = "status";
    }
    const btn = $("engineInstallBtn");
    if (running) btn.textContent = "正在安装…";
    else if (ENGINE_STATUS && ENGINE_STATUS.ready) btn.textContent = "↻ 补齐 / 修复运行环境（已完成步骤自动跳过）";
    else if (ENGINE_STATUS && (ENGINE_STATUS.engineExists || ENGINE_STATUS.venvExists)) btn.textContent = "⬇ 继续安装 / 补齐运行环境";
    else btn.textContent = "⬇ 下载引擎并补齐运行环境";
    $("engineStepsHint").textContent = INSTALL.runId ? `run ${INSTALL.runId}` : "";
    renderInstallSteps();
  }

  function startInstallTimer() {
    if (installTimer) return;
    installTimer = setInterval(() => {
      if (INSTALL.state === "running") renderEngineInstallState();
    }, 1000);
  }
  function stopInstallTimer() {
    if (installTimer) { clearInterval(installTimer); installTimer = null; }
  }

  async function refreshInstallState() {
    try {
      const v = await invoke("engineInstallState");
      const prevRun = INSTALL.runId;
      INSTALL = {
        state: v.state || "idle", runId: v.runId || "",
        steps: (v.steps && v.steps.length) ? v.steps : INSTALL_STEPS.map((s) => Object.assign({}, s)),
        startedAt: v.startedAt || 0, endedAt: v.endedAt || null,
        error: v.error || "", seq: v.seq || 0, envApplied: !!v.envApplied
      };
      if (v.runId && v.runId !== prevRun) resetBox($("installLog"), "");
      resetBox($("installLog"), "");
      (v.logTail || []).forEach((l) => appendLineToBox($("installLog"), l.line));
      if (INSTALL.state === "running") startInstallTimer(); else stopInstallTimer();
    } catch (e) { /* ignore */ }
    renderEngineInstallState();
  }

  function onInstallLog(p) {
    if (!p) return;
    if (INSTALL.runId && p.runId && p.runId !== INSTALL.runId) return;
    if (p.seq <= INSTALL.seq) return;
    INSTALL.seq = p.seq;
    appendLineToBox($("installLog"), p.line);
  }

  function onInstallState(p) {
    if (!p) return;
    const prevState = INSTALL.state;
    const newRun = p.runId && p.runId !== INSTALL.runId;
    INSTALL.state = p.state || INSTALL.state;
    if (p.runId) INSTALL.runId = p.runId;
    if (p.steps && p.steps.length) INSTALL.steps = p.steps;
    if (p.startedAt) INSTALL.startedAt = p.startedAt;
    if (p.endedAt !== undefined) INSTALL.endedAt = p.endedAt;
    INSTALL.error = p.error || "";
    INSTALL.envApplied = !!p.envApplied;
    if (newRun) { INSTALL.seq = 0; resetBox($("installLog"), ""); }
    if (INSTALL.state === "running") startInstallTimer(); else stopInstallTimer();
    renderEngineInstallState();
    if (INSTALL.state !== prevState) {
      if (INSTALL.state === "success") {
        toast("引擎与运行环境安装完成");
        refreshEngineStatus();
        reloadEnvFromBackend();
      } else if (INSTALL.state === "failed") {
        toast("安装失败：" + (INSTALL.error || "未知错误"), true);
        refreshEngineStatus();
      } else if (INSTALL.state === "cancelled") {
        toast("安装已停止");
        refreshEngineStatus();
      }
    }
  }

  /** 安装成功后：只刷新配置里的环境部分（不覆盖用户正在编辑的生成页表单）。 */
  async function reloadEnvFromBackend() {
    try {
      const saved = await invoke("loadConfig");
      if (saved && saved.env) CONFIG.env = saved.env;
      if (saved && saved.install) CONFIG.install = saved.install;
    } catch (e) { console.warn("reloadEnvFromBackend failed", e); }
    syncSettingsInputs();
    syncEngineForm();
    await rescanEnv();
    if (currentPage === "settings") refreshEngineStatus();
  }

  async function startEngineInstall() {
    const opts = readEngineOptions();
    if (opts.engineSource === "custom" && !opts.customEngineUrl) {
      toast("请填写自定义引擎地址（http(s) 链接或本地 zip 路径）", true);
      return;
    }
    if (opts.pypiMirror === "custom" && !opts.customPypiUrl) {
      toast("请填写自定义 PyPI 源地址（http/https 开头）", true);
      return;
    }
    const saved = await saveConfigNow();
    if (!saved) { toast("保存安装选项失败，无法开始", true); return; }
    try {
      await invoke("engineInstall", { opts });
      toast("已开始下载引擎并安装运行环境，请留意下方进度与日志");
    } catch (e) {
      toast("启动安装失败：" + String(e), true);
    }
  }

  // ---------------------------- 队列 ----------------------------
  async function refreshQueue() {
    try {
      const payload = await invoke("queueList");
      QUEUE = payload || { tasks: [], current: null, queuedCount: 0, runningCount: 0 };
    } catch (e) { console.warn("queueList failed", e); }
    renderQueue();
    updateActionState();
  }

  // 任务栏进度指示（UX-SYS-05）：Windows 原生 ITaskbarList3（任务栏按钮本身即进度条，图标不变形、不重绘图标）
  // 失败/取消 → TBPF_ERROR（红满）；否则有运行/排队 → TBPF_NORMAL（绿色进度 floor(完成/总数*100%)）；
  // 全部完成 → TBPF_NORMAL 100%（绿满）；空闲 → TBPF_NOPROGRESS 清除
  let LAST_TASKBAR = "";
  function taskbarProgressState() {
    const tasks = (QUEUE && QUEUE.tasks) || [];
    const total = tasks.length;
    if (!total) return { state: "idle", percent: 0 };
    const failed = tasks.filter((t) => t.status === "failed" || t.status === "cancelled").length;
    const done = tasks.filter((t) => t.status === "success").length;
    const active = tasks.some((t) => t.status === "running" || t.status === "queued");
    if (failed > 0) return { state: "error", percent: 100 };
    if (active) return { state: "running", percent: Math.floor((done / total) * 100) };
    if (done === total) return { state: "success", percent: 100 };
    return { state: "idle", percent: 0 };
  }
  function syncTaskbarProgress() {
    const st = taskbarProgressState();
    const key = st.state + ":" + st.percent;
    if (key === LAST_TASKBAR) return;
    LAST_TASKBAR = key;
    invoke("setTaskbarProgress", { state: st.state, percent: st.percent }).catch(() => {});
  }

  function renderQueue() {
    const tasks = (QUEUE && QUEUE.tasks) || [];
    syncTaskbarProgress();
    const active = tasks.filter((t) => t.status === "queued" || t.status === "running").length + (QUEUE && QUEUE.current && (QUEUE.current.kind === "download" || QUEUE.current.kind === "prep") ? 1 : 0);
    const badge = $("navQueueBadge");
    badge.hidden = active === 0;
    badge.textContent = active > 99 ? "99+" : String(active);
    const mbadge = $("minQueueBadge");
    if (mbadge) { mbadge.hidden = active === 0; mbadge.textContent = active > 99 ? "99+" : String(active); }
    $("navRunDot").hidden = !(QUEUE && QUEUE.current);
    const qb = $("ctxQueueBadge");
    if (qb) qb.textContent = String(active);
    $("queueSummary").textContent = `排队 ${(QUEUE && QUEUE.queuedCount) || 0} · 运行 ${(QUEUE && QUEUE.runningCount) || 0} · 共 ${tasks.length} 条任务`;

    const cur = QUEUE && QUEUE.current;
    const runCard = $("queueRunningCard");
    runCard.hidden = !cur;
    if (cur) {
      const elapsed = fmtElapsed(Date.now() - cur.startedAt);
      $("queueRunningInfo").textContent = `${runKindLabel(cur.kind)} · ${cur.name} · 已运行 ${elapsed}`;
      $("queueRunLog").dataset.ready = "1";
    }

    const list = $("queueList");
    $("queueEmpty").hidden = tasks.length > 0;
    list.innerHTML = tasks.map(queueRowHtml).join("");
    if (currentPage === "queue") renderCtxQueue();
    if ($("minQueueDialog") && $("minQueueDialog").open) renderMinQueue();
  }

  function queueRowHtml(t) {
    const s = t.snapshot || {};
    const label = { queued: "排队中", running: "运行中", success: "已完成", failed: "失败", cancelled: "已取消" }[t.status] || t.status;
    const pill = `<span class="pill ${esc(t.status)}">${t.status === "running" ? '<span class="spin"></span>' : ""}${label}</span>`;
    const isCur = !!(QUEUE.current && QUEUE.current.taskId === t.id);
    const when = fmtTime(t.startedAt || t.createdAt);
    let sub = "";
    if (t.startedAt && t.endedAt) sub = fmtDuration(t.endedAt - t.startedAt);
    else if (t.status === "running" && t.startedAt) sub = "已运行 " + fmtElapsed(Date.now() - t.startedAt);
    if (t.status === "success" && t.outputExists) sub += (sub ? " · " : "") + fmtSize(t.outputSize);
    const ops = [];
    if (t.status === "queued") ops.push(`<button type="button" class="mini" data-act="cancel" data-id="${esc(t.id)}">取消</button>`);
    if (t.status === "running" && isCur) ops.push(`<button type="button" class="mini danger-mini" data-act="stop" data-id="${esc(t.id)}">停止</button>`);
    if (t.status === "success" && t.outputExists) ops.push(`<button type="button" class="mini" data-act="open" data-id="${esc(t.id)}">打开输出</button>`);
    if (t.status === "failed" || t.status === "cancelled") ops.push(`<button type="button" class="mini" data-act="retry" data-id="${esc(t.id)}">重试</button>`);
    if (t.status !== "running") ops.push(`<button type="button" class="mini" data-act="load" data-id="${esc(t.id)}">载入参数</button>`);
    ops.push(`<button type="button" class="mini" data-act="log" data-id="${esc(t.id)}">日志</button>`);
    if (t.status !== "running") ops.push(`<button type="button" class="mini" data-act="delete" data-id="${esc(t.id)}">删除</button>`);
    const errHtml = t.error ? `<div class="q-sub" title="${esc(t.error)}">${esc(t.error)}</div>` : "";
    const subMeta = [
      (s.width && s.height) ? `${s.width}×${s.height}` : "",
      s.numFrames ? `${s.numFrames} 帧` : "",
      (s.seed !== undefined && s.seed !== null && s.seed !== "") ? `seed ${s.seed}` : ""
    ].filter(Boolean).join(" · ");
    const nameSub = errHtml || (subMeta ? `<div class="q-sub">${esc(subMeta)}</div>` : "");
    const prompt = String(s.prompt || "").replace(/\s+/g, " ");
    return `<div class="q-row ${isCur ? "is-current" : ""}" data-id="${esc(t.id)}">
      <span class="q-cell">${pill}</span>
      <span class="q-cell" title="${esc(t.outputPath || t.name)}"><b>${esc(t.name)}</b>${nameSub}</span>
      <span class="q-cell">${esc(s.task || "")}</span>
      <span class="q-cell" title="${esc(s.modelCls || "")}">${esc(s.modelCls || "")}</span>
      <span class="q-cell q-prompt" title="${esc(s.prompt || "")}">${esc(prompt.slice(0, 90)) || '<span class="hint">（空）</span>'}</span>
      <span class="q-cell" title="${esc(when)}">${esc(when)}${sub ? `<div class="q-sub">${esc(sub)}</div>` : ""}</span>
      <span class="q-ops">${ops.join("")}</span>
    </div>`;
  }

  function loadSnapshot(snap) {
    if (!snap) return;
    const form = Object.assign({}, DEFAULT_FORM, snap);
    applyFormToUI(form);
    CONFIG.generate = collectForm();
    switchPage("generate");
    refreshLoraQuick();
    scheduleSave();
    schedulePreview();
    toast("已载入任务参数");
  }

  async function showTaskLog(task) {
    $("logDialogTitle").textContent = `任务日志 · ${task.name}`;
    $("logDialogBody").textContent = "读取中…";
    $("logDialog").showModal();
    try {
      const text = await invoke("getTaskLog", { taskId: task.id });
      $("logDialogBody").textContent = text || "（暂无日志）";
      $("logDialogBody").scrollTop = $("logDialogBody").scrollHeight;
    } catch (e) {
      $("logDialogBody").textContent = "读取日志失败：" + String(e);
    }
  }

  // ---------------------------- 日志展示 ----------------------------
  const PROGRESS_RE = /it\/s|s\/it|\d+%\|/;

  function lineClass(line) {
    if (/\b(error|traceback|exception|failed)\b|错误|失败|Error:|Exception:/i.test(line)) return "err";
    if (/\bwarn(ing)?\b|警告|deprecated/i.test(line)) return "warn";
    if (/^\[LightX2V Studio\]/.test(line)) return "sys";
    return "";
  }

  function appendLineToBox(box, line) {
    if (!box) return;
    if (box.dataset.ready !== "1") { box.textContent = ""; box.dataset.ready = "1"; }
    const isProg = PROGRESS_RE.test(line);
    const cls = lineClass(line);
    const last = box.lastElementChild;
    if (isProg && last && last.classList.contains("prog")) {
      last.textContent = line;
    } else {
      const span = document.createElement("span");
      span.className = "log-line " + (isProg ? "prog" : cls);
      span.textContent = line;
      box.appendChild(span);
      while (box.childElementCount > 2500) box.removeChild(box.firstElementChild);
    }
    const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 100;
    if (nearBottom || isProg) box.scrollTop = box.scrollHeight;
  }

  function resetBox(box, placeholder) {
    if (!box) return;
    box.textContent = placeholder || "";
    box.dataset.ready = "1";
  }

  function repopulateBoxFromRun(box, maxLines) {
    if (!box) return;
    box.textContent = "";
    box.dataset.ready = "1";
    const lines = RUN.lines.slice(-(maxLines || 1500));
    for (const line of lines) appendLineToBox(box, line);
  }

  function appendLogLine(line, quiet) {
    appendLineToBox($("runLog"), line);
    appendLineToBox($("queueRunLog"), line);
    appendLineToBox($("logsRun"), line);
    if (quiet) return;
    if (PROGRESS_RE.test(line)) {
      RUN.lastProgress = line.trim();
      if (RUN.active) tickElapsed();
    }
  }

  function appendSysLine(line) {
    RUN.lines.push(line);
    appendLineToBox($("runLog"), line);
    appendLineToBox($("queueRunLog"), line);
    appendLineToBox($("logsRun"), line);
  }

  // ---------------------------- 运行状态 / 事件 ----------------------------
  function startElapsedTimer() {
    if (elapsedTimer) return;
    elapsedTimer = setInterval(tickElapsed, 1000);
  }
  function stopElapsedTimer() {
    if (elapsedTimer) { clearInterval(elapsedTimer); elapsedTimer = null; }
  }

  function tickElapsed() {
    const cur = QUEUE && QUEUE.current;
    const startedAt = RUN.active ? RUN.startedAt : (cur ? cur.startedAt : 0);
    if (!startedAt) return;
    const elapsed = fmtElapsed(Date.now() - startedAt);
    if (RUN.active) {
      $("runElapsed").textContent = "耗时 " + elapsed;
      const st = $("statusText");
      st.className = "status run";
      if (RUN.kind === "download") {
        const dj = DL_JOBS.find((j) => j && j.id === RUN.taskId);
        const pct = dj ? ` · 已下载 ${dj.progress}%` : "";
        st.textContent = `正在下载模型 · ${RUN.name}${pct} · ${elapsed}`;
      } else if (RUN.kind === "prep") {
        const prog = RUN.lastProgress ? " · " + RUN.lastProgress : "";
        st.textContent = `正在准备 Singularity V3 · ${elapsed}${prog}`;
      } else {
        const prog = RUN.lastProgress ? " · " + RUN.lastProgress.slice(-52) : "";
        st.textContent = `正在运行 · ${RUN.name} · ${elapsed}${prog}`;
      }
    }
    if (cur) {
      $("queueRunningInfo").textContent = `${runKindLabel(cur.kind)} · ${cur.name} · 已运行 ${elapsed}`;
      $("logsRunInfo").textContent = `运行中 · 已运行 ${elapsed}`;
    }
  }

  function onRunLog(p) {
    if (!p) return;
    if (p.taskId !== RUN.taskId) {
      // 未收到 started 事件（极少见）：若队列 current 匹配则接管，否则忽略旧任务残留日志
      if (QUEUE && QUEUE.current && QUEUE.current.taskId === p.taskId) {
        RUN = makeRunState();
        RUN.taskId = p.taskId;
      } else {
        return;
      }
    }
    if (p.seq <= RUN.lastSeq) return;
    RUN.lastSeq = p.seq;
    RUN.lines.push(p.line);
    if (RUN.lines.length > 2600) RUN.lines.splice(0, RUN.lines.length - 2600);
    appendLogLine(p.line, false);
  }

  function onRunState(p) {
    if (!p) return;
    if (p.state === "started") {
      const wasSame = RUN.taskId === p.taskId;
      const keepLines = wasSame ? RUN.lines.slice() : [];
      RUN = makeRunState();
      RUN.active = true;
      RUN.kind = p.kind;
      RUN.taskId = p.taskId;
      RUN.name = p.name;
      RUN.startedAt = p.startedAt || Date.now();
      RUN.lines = keepLines;
      RUN.lastSeq = 0;
      resetBox($("runLog"), "");
      resetBox($("queueRunLog"), "");
      resetBox($("logsRun"), "");
      $("runElapsed").textContent = "耗时 00:00";
      $("statusText").className = "status run";
      LAST_RESULT = null;
      startElapsedTimer();
      tickElapsed();
      updateActionState();
      refreshQueue();
      if (p.kind === "prep") {
        SING_BUSY = false;
        SING_PROGRESS = { stage: "starting", percent: 0, detail: "准备中…", taskId: p.taskId };
        if (currentPage === "models") { renderSingularityBanner(); renderCatalog(); }
      }
      if (p.kind === "download") refreshDownloadJobs();
      return;
    }

    // 终态：success | failed | cancelled
    const dur = p.endedAt && p.startedAt ? fmtDuration(p.endedAt - p.startedAt) : "";
    if (RUN.taskId === p.taskId) {
      RUN.active = false;
      stopElapsedTimer();
      const st = $("statusText");
      if (p.state === "success") {
        const doneText = p.kind === "download" ? "模型下载完成" : p.kind === "prep" ? "Singularity V3 准备完成" : "生成完成";
        const txt = `✔ ${doneText} · ${p.name}${dur ? " · " + dur : ""}`;
        LAST_RESULT = { text: txt, cls: "ok" };
        st.textContent = txt;
        st.className = "status ok";
        appendSysLine(`[LightX2V Studio] 任务完成（退出码 0${dur ? "，耗时 " + dur : ""}${p.outputExists && p.kind === "generate" ? "，输出 " + fmtSize(p.outputSize) : ""}）`);
        toast(p.kind === "download" ? "模型下载完成" : p.kind === "prep" ? "Singularity V3 准备完成" : `生成完成：${p.name}`);
        if (p.kind === "generate" && p.outputPath) {
          setStageWork({ path: p.outputPath, name: baseName(p.outputPath), kind: workKindFromPath(p.outputPath), sizeBytes: p.outputSize || 0, modifiedMs: Date.now() }, true);
          refreshWorks(true);
        }
      } else if (p.state === "cancelled") {
        if (p.kind === "download") {
          LAST_RESULT = { text: "■ 下载已暂停", cls: "" };
          st.textContent = "■ 下载已暂停（已下载部分保留，可继续下载）";
          st.className = "status";
          appendSysLine("[LightX2V Studio] 下载已暂停，可随时在模型库点击「继续下载」断点续传");
          toast("下载已暂停，可继续下载");
        } else {
          LAST_RESULT = { text: "■ 已停止", cls: "" };
          st.textContent = "■ 已停止";
          st.className = "status";
          appendSysLine("[LightX2V Studio] 任务已手动停止");
          toast("任务已停止");
        }
      } else {
        const msg = p.error || "未知错误";
        LAST_RESULT = { text: "✘ 失败：" + msg, cls: "err" };
        st.textContent = "✘ 失败：" + msg;
        st.className = "status err";
        appendSysLine("[LightX2V Studio] 任务失败：" + msg);
        toast((p.kind === "download" ? "下载失败：" : p.kind === "prep" ? "Singularity V3 准备失败：" : "生成失败：") + msg, true);
      }
      $("runElapsed").textContent = dur ? "耗时 " + dur : "";
      if (p.kind === "download") {
        if (p.state === "success") rescanModels();
        else refreshDownloadJobs();
      }
    } else if (p.state === "failed" && p.error) {
      toast("任务失败：" + p.error, true);
    }
    if (p.kind === "prep") {
      handlePrepTerminal(p);
    }
    updateActionState();
    refreshQueue();
  }

  async function restoreRunState() {
    try {
      const st = await invoke("getRunState");
      const tail = st.logTail || [];
      RUN.lastSeq = Math.max(0, (st.seq || 1) - 1);
      if (st.current) {
        RUN = makeRunState();
        RUN.active = true;
        RUN.kind = st.current.kind;
        RUN.taskId = st.current.taskId;
        RUN.name = st.current.name;
        RUN.startedAt = st.current.startedAt;
        RUN.lastSeq = Math.max(0, (st.seq || 1) - 1);
        if (RUN.kind === "prep") {
          SING_BUSY = false;
          SING_PROGRESS = { stage: "starting", percent: 0, detail: "准备中…", taskId: RUN.taskId };
        }
        resetBox($("runLog"), "");
        resetBox($("queueRunLog"), "");
        resetBox($("logsRun"), "");
        for (const l of tail) {
          RUN.lines.push(l.line);
          appendLogLine(l.line, true);
        }
        startElapsedTimer();
        tickElapsed();
      } else if (tail.length) {
        resetBox($("runLog"), "");
        for (const l of tail) {
          RUN.lines.push(l.line);
          appendLogLine(l.line, true);
        }
      }
    } catch (e) { console.warn("getRunState failed", e); }
  }

  async function refreshLogsPage() {
    repopulateBoxFromRun($("logsRun"), 1500);
    if (!RUN.lines.length) resetBox($("logsRun"), "暂无运行日志");
    const cur = QUEUE && QUEUE.current;
    $("logsRunInfo").textContent = cur ? `运行中 · 已运行 ${fmtElapsed(Date.now() - cur.startedAt)}` : (RUN.lines.length ? "最近一次运行" : "");
    try {
      const lines = await invoke("readAppLog", { limit: 600 });
      const box = $("logsApp");
      box.textContent = "";
      if (lines && lines.length) {
        box.innerHTML = lines.map((l) => `<span class="log-line">${esc(l)}</span>`).join("");
        box.scrollTop = box.scrollHeight;
      } else {
        box.innerHTML = '<span class="log-line sys">（暂无应用日志）</span>';
      }
    } catch (e) {
      $("logsApp").textContent = "读取应用日志失败：" + String(e);
    }
    if (currentPage === "logs") updateCtxColumn("logs");
  }

  // ---------------------------- 页面切换 ----------------------------
  function normalizePage(page) {
    // 引擎与运行环境已并入「环境与设置」：旧配置里的 ui.page="engine" 自动落到 settings
    if (page === "engine") return "settings";
    return ["generate", "assets", "queue", "models", "skills", "logs", "settings"].includes(page) ? page : "generate";
  }

  function switchPage(page, silent) {
    page = normalizePage(page);
    // 极简模式只保留「创作台 + 完整环境与设置」两个页面；其他 6 个进阶页面的入口自动升级到工作台
    if (page !== "generate" && page !== "settings" && currentShell() === "minimal" && document.documentElement.dataset.shell === "minimal") {
      applyShell("workbench", false);
      if (!silent) { toast("已切换到工作台模式：完整页面已启用"); saveConfigNow(); }
    }
    currentPage = page;
    document.documentElement.dataset.page = page;
    document.querySelectorAll("#nav .nav-item").forEach((b) => {
      const on = b.dataset.page === page;
      b.classList.toggle("active", on);
      if (on) b.setAttribute("aria-current", "page"); else b.removeAttribute("aria-current");
    });
    document.querySelectorAll(".page").forEach((el) => el.classList.toggle("active", el.id === "page-" + page));
    $("appScroll").scrollTop = 0;
    if (CONFIG) {
      CONFIG.ui.page = page;
      if (!silent) scheduleSave();
    }
    renderCtxPage(page);
    if (page === "generate") {
      renderCtxTasks();
    } else if (page === "assets") {
      renderAssetsPage();
    } else if (page === "queue") {
      refreshQueue();
      if (RUN.lines.length || (QUEUE && QUEUE.current)) repopulateBoxFromRun($("queueRunLog"), 400);
      else resetBox($("queueRunLog"), "");
    } else if (page === "models") {
      syncDlConcurrencyUI();
      renderDownloadQueue();
      rescanModels();
      markDlSource();
    } else if (page === "skills") {
      refreshSkills();
    } else if (page === "logs") {
      renderDownloadQueue();
      refreshLogsPage();
    } else if (page === "settings") {
      syncSettingsInputs();
      syncEngineForm();
      if (ENV) renderSettingsReport();
      refreshEngineStatus();
      refreshInstallState();
    }
    if (currentShell() === "minimal") syncMinimalUI();
  }

  // ---------------------------- 设置页 ----------------------------
  function syncSettingsInputs() {
    const env = CONFIG.env || {};
    $("setLightx2vDir").value = env.lightx2vDir || "";
    $("setPythonExe").value = env.pythonExe || "";
    $("setModelsDir").value = env.modelsDir || "";
    $("setOutputDir").value = env.outputDir || "";
    $("setDeviceBackend").value = env.deviceBackend || "auto";
    $("setCudaDevices").value = env.cudaDevices || "";
    $("setCliMode").value = env.cliMode || "auto";
    $("setExtraEnv").value = env.extraEnv || "";
    fillGpuSelect();
    updateDeviceEnvLabels();
    syncShellSeg();
  }

  function renderGpuOptions() {
    fillGpuSelect();
  }
  function fillGpuSelect() {
    const sel = $("setCudaSelect");
    if (!sel) return;
    const gpus = (ENV && ENV.gpus) || [];
    const opts = ['<option value="">— 从检测到的 GPU 选择 —</option>'];
    for (const g of gpus) {
      opts.push(`<option value="${g.index}">#${g.index} ${esc(g.name)} · ${esc(backendLabelOf(g.backend))} · ${gpuMemoryLabel(g)}</option>`);
    }
    sel.innerHTML = opts.join("");
    const cur = ($("setCudaDevices").value || "").trim();
    sel.value = gpus.some((g) => String(g.index) === cur) ? cur : "";
  }

  async function saveSettings() {
    const oldOut = CONFIG.env.outputDir || "";
    CONFIG.env.lightx2vDir = $("setLightx2vDir").value.trim();
    CONFIG.env.pythonExe = $("setPythonExe").value.trim();
    CONFIG.env.modelsDir = $("setModelsDir").value.trim();
    let newOut = $("setOutputDir").value.trim();
    if (!newOut) newOut = INFO ? INFO.outputsDir : "";
    CONFIG.env.outputDir = newOut;
    CONFIG.env.cudaDevices = $("setCudaDevices").value.trim();
    CONFIG.env.deviceBackend = $("setDeviceBackend").value || "auto";
    CONFIG.env.cliMode = $("setCliMode").value || "auto";
    CONFIG.env.extraEnv = $("setExtraEnv").value;
    // 生成页输出目录跟随默认输出目录（当它为空或仍等于旧默认值时）
    const genOut = ($("outputDir").value || "").trim();
    if (!genOut || genOut === oldOut) {
      $("outputDir").value = newOut;
    }
    CONFIG.generate = collectForm();
    try {
      CONFIG = await invoke("saveConfig", { cfg: CONFIG });
      toast("设置已保存，正在重新检测环境…");
    } catch (e) {
      toast("保存设置失败：" + String(e), true);
      return;
    }
    syncSettingsInputs();
    await rescanEnv();
    const ready = ENV && ENV.lightx2vDirExists && ENV.python && ENV.python.exists;
    if (ready) toast("环境检测完成");
  }

  // ---------------------------- 主题 / 材质 / 窗口 ----------------------------
  function syncThemeSegments() {
    const theme = (CONFIG && CONFIG.ui.theme) || "system";
    document.querySelectorAll("#themeSeg [data-theme]").forEach((b) => b.setAttribute("aria-checked", String(b.dataset.theme === theme)));
  }
  function applyTheme(theme) {
    if (!["light", "dark", "system"].includes(theme)) theme = "system";
    CONFIG.ui.theme = theme;
    document.documentElement.dataset.theme = theme;
    lsSet(LS_KEYS.theme, theme);
    syncThemeSegments();
  }
  async function setTheme(theme) {
    applyTheme(theme);
    await saveConfigNow();
  }

  function updateMaxButton() {
    const btn = $("winMaxBtn");
    if (!btn) return;
    btn.title = isMaximized ? "还原" : "最大化";
    btn.setAttribute("aria-label", btn.title);
    btn.innerHTML = isMaximized
      ? '<svg viewBox="0 0 12 12" width="11" height="11"><rect x="1.8" y="3.4" width="6.2" height="6.2" rx="1" fill="none" stroke="currentColor" stroke-width="1.1"/><path d="M4 3.2V2.4a1 1 0 0 1 1-1h4.8a1 1 0 0 1 1 1V7.2a1 1 0 0 1-1 1h-.8" fill="none" stroke="currentColor" stroke-width="1.1"/></svg>'
      : '<svg viewBox="0 0 12 12" width="11" height="11"><rect x="2.3" y="2.3" width="7.4" height="7.4" rx="1" fill="none" stroke="currentColor" stroke-width="1.2"/></svg>';
  }
  // 标题栏高度实测回写布局变量（UX-LAYOUT-01）
  function applyTopbarHeight() {
    const tb = $("titleBar");
    if (!tb) return;
    const h = Math.round(tb.getBoundingClientRect().height || 40);
    if (h > 0) document.documentElement.style.setProperty("--topbar-h", h + "px");
  }
  async function toggleMaximize() {
    try {
      isMaximized = await invoke("winToggleMaximize");
      updateMaxButton();
    } catch (e) { /* ignore */ }
  }

  // ---------------------------- 2.8.0 软件更新（GitHub Releases） ----------------------------
  const UPDATE = { info: null, busy: false, installing: false };
  const UPDATE_DEFAULT_STATUS = "点击“检查更新”从 GitHub Releases 获取最新版本（不可用时自动改用 CNB）";

  function updateStatusNodes() {
    return [$("aboutUpdateStatus"), $("settingsUpdateStatus")].filter(Boolean);
  }
  function setUpdateStatus(text, kind) {
    updateStatusNodes().forEach((el) => {
      el.textContent = text;
      el.classList.toggle("is-error", kind === "error");
      el.classList.toggle("is-ok", kind === "ok");
      if (window.I18n) window.I18n.refresh(el);
    });
  }
  function setUpdateNotes(text) {
    const body = String(text || "").trim();
    ["aboutUpdateNotes", "settingsUpdateNotes"].forEach((id) => {
      const el = $(id);
      if (!el) return;
      el.textContent = body;
      el.hidden = !body;
    });
  }
  function syncUpdateButtons() {
    const busy = UPDATE.busy || UPDATE.installing;
    ["aboutCheckUpdateBtn", "settingsCheckUpdateBtn"].forEach((id) => {
      const btn = $(id);
      if (btn) btn.disabled = busy;
    });
    const showInstall = !!(UPDATE.info && UPDATE.info.hasUpdate) && !UPDATE.installing;
    ["aboutInstallUpdateBtn", "settingsInstallUpdateBtn"].forEach((id) => {
      const btn = $(id);
      if (!btn) return;
      btn.hidden = !showInstall;
      btn.disabled = busy;
    });
    const ver = INFO ? INFO.version : (UPDATE.info ? UPDATE.info.currentVersion : "");
    ["aboutUpdateCurrent", "settingsUpdateCurrent"].forEach((id) => {
      const el = $(id);
      if (el && ver) el.textContent = ver;
    });
  }
  function onUpdateProgress(payload) {
    if (!UPDATE.installing || !payload) return;
    const stage = String(payload.stage || "");
    if (stage === "downloading") {
      const total = Number(payload.total) || 0;
      const got = Number(payload.downloaded) || 0;
      if (total > 0) {
        const pct = Math.max(0, Math.min(100, Math.floor((got * 100) / total)));
        setUpdateStatus(`正在下载更新 ${pct}%（${(got / 1048576).toFixed(1)} MB / ${(total / 1048576).toFixed(1)} MB）`);
      } else {
        setUpdateStatus("正在下载更新…");
      }
    } else if (stage === "verifying") {
      setUpdateStatus("正在校验更新…");
    } else if (stage === "preparing") {
      setUpdateStatus("正在准备重启…");
    }
  }
  async function checkForUpdates() {
    if (UPDATE.busy || UPDATE.installing) return;
    UPDATE.busy = true;
    syncUpdateButtons();
    setUpdateStatus("正在检查更新…");
    setUpdateNotes("");
    try {
      const info = await invoke("checkUpdate");
      UPDATE.info = info;
      if (info && info.hasUpdate) {
        setUpdateStatus(`发现新版本 ${info.latestVersion}（当前 ${info.currentVersion}）`);
        setUpdateNotes(info.notes || "");
      } else if (info) {
        setUpdateStatus(`已是最新版本（${info.currentVersion}）`, "ok");
        setUpdateNotes("");
      }
    } catch (e) {
      UPDATE.info = null;
      setUpdateStatus(`检查更新失败：${String(e)}`, "error");
      toast("检查更新失败：" + String(e), true);
    } finally {
      UPDATE.busy = false;
      syncUpdateButtons();
    }
  }
  async function installUpdate() {
    if (UPDATE.busy || UPDATE.installing || !UPDATE.info || !UPDATE.info.hasUpdate) return;
    const version = UPDATE.info.latestVersion;
    const ok = await askConfirm({
      title: "安装更新",
      body: `将下载并安装 LightX2V Studio ${version}，应用会自动退出并重启；正在运行的任务会被停止。是否继续？`,
      okText: "下载并更新",
      cancelText: "取消"
    });
    if (!ok) return;
    UPDATE.installing = true;
    syncUpdateButtons();
    setUpdateStatus("正在下载更新…");
    try {
      await invoke("installUpdate");
      setUpdateStatus("更新已下载，即将重启应用完成安装…", "ok");
    } catch (e) {
      UPDATE.installing = false;
      setUpdateStatus(`更新安装失败：${String(e)}`, "error");
      toast("更新安装失败：" + String(e), true);
      syncUpdateButtons();
    }
  }

  // ---------------------------- 弹窗 ----------------------------
  function showAbout() {
    $("aboutInfo").innerHTML = [
      kvRow("版本", esc(INFO.version)),
      kvRow("数据目录", `<span class="mono">${esc(INFO.dataDir)}</span>`),
      kvRow("配置文件", `<span class="mono">${esc(INFO.configPath)}</span>`),
      kvRow("队列文件", `<span class="mono">${esc(INFO.queuePath)}</span>`)
    ].join("");
    $("aboutDialog").showModal();
    syncUpdateButtons();
  }

  // ---------------------------- 关闭确认（标题栏 X / Alt+F4 / 托盘退出统一入口，UX-SYS-03） ----------------------------
  let closeConfirmPending = false;
  function openCloseConfirm() {
    const dlg = $("closeConfirmDialog");
    if (!dlg) return;
    if (dlg.open) { try { $("closeTrayBtn").focus(); } catch (e) {} return; }
    closeConfirmPending = true;
    dlg.showModal();
    // 默认焦点：最小化到托盘（更安全的选项）
    setTimeout(() => { try { $("closeTrayBtn").focus(); } catch (e) {} }, 0);
  }
  async function doMinimizeToTray() {
    try { await invoke("hideToTray"); } catch (e) { toast("最小化到托盘失败：" + String(e), true); }
  }
  async function doQuitApp() {
    try { await invoke("forceClose"); } catch (e) { toast("退出失败：" + String(e), true); }
  }

  // ---------------------------- 事件绑定 ----------------------------
  // ---------------------------- 2.0 双模式 / 资产中心 / 舞台 / 素材库 ----------------------------
  const SHELL_COPY = {
    minimal: {
      sub: "极简 · 单次出片", badge: "极简", title: "极简单次出片", tag: "极简 · 单次出片",
      desc: "只保留 4 个常用单次任务（文生视频、图生视频、首尾帧、文生图）与新手 / 专业两档，默认 1 次直出、即看即下。其余任务、批量队列、资产中心与模型引擎管理请使用工作台。",
      btn: "切换到工作台 →"
    },
    workbench: {
      sub: "工作台 · 连续创作", badge: "工作台", title: "工作台 · 连续创作", tag: "工作台 · 连续创作",
      desc: "完整 7 页与全部 14 个任务类型（含 MiniMax-H3 / MAGI-2 音视频、H3 视频编辑、参考语音与超分）：上下文列 + 资产中心 + 批量队列 + 技能库 + 模型库 / 运行日志 / 环境与设置（含引擎安装）。",
      btn: "切换到极简模式 →"
    }
  };
  const CTX_TASKS = [
    { task: "t2v", name: "文生视频 T2V", desc: "文字直接生成视频" },
    { task: "i2v", name: "图生视频 I2V", desc: "首帧图 + 提示词" },
    { task: "flf2v", name: "首尾帧 FLF2V", desc: "首帧 / 尾帧过渡" },
    { task: "s2v", name: "音频生视频 S2V", desc: "音频驱动人物" },
    { task: "t2i", name: "文生图 T2I", desc: "Qwen / MOSS / Ideogram 图像" },
    { task: "i2i", name: "图生图 I2I", desc: "图像编辑（支持多图参考）" },
    { task: "t2av", name: "文生音视频 T2AV", desc: "MiniMax-H3 / MAGI-2 / LTX-2.5" },
    { task: "i2av", name: "图生音视频 I2AV", desc: "H3 / MAGI-2 / LTX-2.5" },
    { task: "l2av", name: "尾帧音视频 L2AV", desc: "H3 尾帧约束" },
    { task: "fl2av", name: "首尾帧音视频 FL2AV", desc: "H3 首尾帧" },
    { task: "ref2av", name: "参考音视频 REF2AV", desc: "H3 / Singularity / H3 视频编辑" },
    { task: "refa2v", name: "音频驱动 REFA2V", desc: "SenseNova-Realita 输入音频驱动" },
    { task: "refa2av", name: "参考语音 REFA2AV", desc: "SenseNova-Realita 语音生成" },
    { task: "sr", name: "超分辨率 SR", desc: "RelayVSR / SwiftVR / SeedVR2" }
  ];
  const REF_KIND_LABEL = { image: "图片", video: "视频", audio: "音频" };
  const REF_CAT_LABEL = { character: "角色", scene: "场景", prop: "道具", other: "其他" };
  const PICK_TARGETS = {
    imagePath: { label: "输入图片", kinds: ["image"], multi: false },
    lastFramePath: { label: "尾帧图片", kinds: ["image"], multi: false },
    audioPath: { label: "音频", kinds: ["audio"], multi: false },
    videoPath: { label: "输入视频", kinds: ["video"], multi: false },
    refImagePaths: { label: "参考图片", kinds: ["image"], multi: true },
    refVideoPaths: { label: "参考视频", kinds: ["video"], multi: true },
    refAudioPaths: { label: "参考音频", kinds: ["audio"], multi: true }
  };
  let ASSET_REF_VIEW = [];

  function currentShell() {
    return (CONFIG && CONFIG.ui && CONFIG.ui.shellMode === "workbench") ? "workbench" : "minimal";
  }

  function syncShellSeg() {
    const mode = currentShell();
    document.querySelectorAll("#shellSeg [data-shell-btn]").forEach((b) => {
      const on = b.dataset.shellBtn === mode;
      b.classList.toggle("active", on);
      b.setAttribute("aria-checked", on ? "true" : "false");
    });
  }

  // ---------- 左侧导轨折叠（UX-LAYOUT-02） ----------
  function railCollapsed() {
    return document.documentElement.dataset.rail === "collapsed";
  }
  function applyRail(collapsed, opts) {
    const o = opts || {};
    const c = !!collapsed;
    document.documentElement.dataset.rail = c ? "collapsed" : "expanded";
    const btn = $("railToggleBtn");
    if (btn) {
      btn.setAttribute("aria-expanded", c ? "false" : "true");
      btn.title = c ? "展开" : "折叠";
      btn.setAttribute("aria-label", c ? "展开导轨" : "折叠导轨");
    }
    if (CONFIG) {
      CONFIG.ui.railCollapsed = c;
      if (!o.silent) lsSet(LS_KEYS.rail, c ? "1" : "0");
    }
    if (!o.silent) scheduleSave();
    syncHwDockToggleState();
  }
  function toggleRail() { applyRail(!railCollapsed()); }

  // ---------- 2.9.0 左侧导航栏硬件监控（GPU / VRAM / CPU / RAM，参考 Tela-H3-Studio） ----------
  let HW_BUSY = false;
  let HW_TIMER = null;
  let HW_SNAP = null;

  function hwClampPct(v) {
    const n = Number(v);
    if (!Number.isFinite(n)) return 0;
    return Math.max(0, Math.min(100, n));
  }
  function hwBarLevel(pct) {
    return pct >= 90 ? "hot" : (pct >= 75 ? "warn" : "");
  }
  function setHwBar(id, pct) {
    const el = $(id);
    if (!el) return;
    const p = hwClampPct(pct);
    el.style.width = p.toFixed(1) + "%";
    const lvl = hwBarLevel(p);
    if (lvl) el.dataset.lvl = lvl; else delete el.dataset.lvl;
  }
  function setHwText(id, text) {
    const el = $(id);
    if (el) el.textContent = text;
  }
  function hwDockCollapsed() {
    const dock = $("hwDock");
    return !!(dock && dock.classList.contains("collapsed"));
  }
  function syncHwDockToggleState() {
    const dock = $("hwDock");
    const btn = $("hwDockToggle");
    if (!dock || !btn) return;
    const expanded = !hwDockCollapsed() && !railCollapsed();
    btn.setAttribute("aria-expanded", expanded ? "true" : "false");
    btn.title = expanded ? "折叠硬件监控" : "展开硬件监控";
    btn.setAttribute("aria-label", expanded ? "折叠硬件监控" : "展开硬件监控");
  }
  function setHwDockCollapsed(collapsed, persist) {
    const dock = $("hwDock");
    if (!dock) return;
    dock.classList.toggle("collapsed", !!collapsed);
    if (persist) lsSet(LS_KEYS.hwDock, collapsed ? "1" : "0");
    syncHwDockToggleState();
  }
  function toggleHwDock() {
    const dock = $("hwDock");
    if (!dock) return;
    // 与 Tela 一致：导轨折叠时点击硬件卡片先展开导轨并展开硬件面板
    if (railCollapsed()) {
      applyRail(false);
      setHwDockCollapsed(false, true);
      return;
    }
    setHwDockCollapsed(!dock.classList.contains("collapsed"), true);
  }
  function initHwDock() {
    const saved = lsGet(LS_KEYS.hwDock);
    const collapsed = saved !== null ? saved === "1" : (window.innerWidth > 0 && window.innerWidth < 1200);
    setHwDockCollapsed(collapsed, false);
  }
  function hwGpuDevice() {
    const env = (CONFIG && CONFIG.env) || {};
    // 2.9.1 起 GPU 指标走 Windows 原生 PDH + DXGI，不再按后端跳过；设备索引仍取 env.cudaDevices（默认 0）
    const raw = env.cudaDevices == null ? "0" : String(env.cudaDevices);
    const m = raw.match(/\d+/);
    if (!m) return 0;
    const n = parseInt(m[0], 10);
    return Number.isFinite(n) && n >= 0 ? n : 0;
  }
  function hwGpuBackend() {
    const env = (CONFIG && CONFIG.env) || {};
    return String(env.deviceBackend || "auto").trim().toLowerCase() || "auto";
  }
  function renderHwSnapshot(d) {
    HW_SNAP = d || null;
    const g = (d && d.gpu) ? d.gpu : null;
    const gpuOk = !!(g && g.ok);
    const utilRaw = gpuOk && g.util != null ? Number(g.util) : NaN;
    const gpuPct = Number.isFinite(utilRaw) ? hwClampPct(utilRaw) : null;
    let gpuText = "N/A";
    if (gpuOk) {
      const parts = [];
      if (gpuPct != null) parts.push(Math.round(gpuPct) + "%");
      const temp = g.temp != null ? Number(g.temp) : NaN;
      if (Number.isFinite(temp)) parts.push(Math.round(temp) + "°C");
      const power = g.power != null ? Number(g.power) : NaN;
      if (Number.isFinite(power)) parts.push(Math.round(power) + "W");
      if (parts.length) gpuText = parts.join(" · ");
    }
    setHwText("hwGpu", gpuText);
    setHwBar("hwGpuBar", gpuPct == null ? 0 : gpuPct);

    let vramPct = null;
    let vramText = "--";
    if (gpuOk) {
      const used = g.memUsedGb != null ? Number(g.memUsedGb) : NaN;
      const total = g.memTotalGb != null ? Number(g.memTotalGb) : NaN;
      if (Number.isFinite(used) && Number.isFinite(total) && total > 0) {
        vramPct = hwClampPct(used * 100 / total);
        vramText = used.toFixed(1) + "/" + total.toFixed(1) + "G";
      }
    }
    setHwText("hwVram", vramText);
    setHwBar("hwVramBar", vramPct == null ? 0 : vramPct);

    const cpuRaw = (d && d.cpu && d.cpu.pct != null) ? Number(d.cpu.pct) : NaN;
    const cpuPct = Number.isFinite(cpuRaw) ? hwClampPct(cpuRaw) : null;
    setHwText("hwCpu", cpuPct == null ? "--" : Math.round(cpuPct) + "%");
    setHwBar("hwCpuBar", cpuPct == null ? 0 : cpuPct);

    let ramPct = null;
    let ramText = "--";
    if (d && d.ram) {
      const used = d.ram.usedGb != null ? Number(d.ram.usedGb) : NaN;
      const total = d.ram.totalGb != null ? Number(d.ram.totalGb) : NaN;
      if (Number.isFinite(used) && Number.isFinite(total) && total > 0) {
        ramPct = hwClampPct(used * 100 / total);
        ramText = used.toFixed(1) + "/" + total.toFixed(1) + "G";
      }
    }
    setHwText("hwRam", ramText);
    setHwBar("hwRamBar", ramPct == null ? 0 : ramPct);

    setHwText("hwDockMini", gpuPct == null ? "--" : Math.round(gpuPct) + "%");

    const dot = $("hwDockDot");
    if (dot) {
      dot.classList.remove("is-warn", "is-err");
      if (!d || d.ok === false) dot.classList.add("is-err");
      else if ((vramPct != null && vramPct >= 85) || (gpuPct != null && gpuPct >= 90)) dot.classList.add("is-warn");
    }
  }
  async function refreshHw() {
    if (HW_BUSY || document.hidden) return;
    HW_BUSY = true;
    try {
      const snap = await invoke("hwSnapshot", { device: hwGpuDevice(), backend: hwGpuBackend() });
      renderHwSnapshot(snap);
    } catch (e) {
      if (!HW_SNAP) renderHwSnapshot(null);
    } finally {
      HW_BUSY = false;
    }
  }
  function startHwWatch() {
    if (HW_TIMER) clearInterval(HW_TIMER);
    refreshHw();
    HW_TIMER = setInterval(refreshHw, 3000);
  }

  // ---------- 语言：动态扫描外挂语言包（.json.br 优先，.json 回落） ----------
  let LANG_CODES = [{ code: "zh-CN", name: "简体中文" }];
  async function loadLocaleDict(code) {
    if (code === "zh-CN") return {};
    try {
      const res = await invoke("loadLocale", { lang: code });
      if (!res) return null;
      if (typeof res === "string") return JSON.parse(res);
      return res.dict || res.data || res;
    } catch (e) {
      console.warn("loadLocale failed", code, e);
      return null;
    }
  }
  function fillLangOptions() {
    const sel = $("langSelect");
    if (!sel) return;
    sel.innerHTML = LANG_CODES.map((l) => `<option value="${esc(l.code)}">${esc(l.name)}</option>`).join("");
  }
  function renderLangMenu() {
    const menu = $("langMenu");
    if (!menu) return;
    const cur = (CONFIG && CONFIG.ui.lang) || "zh-CN";
    // 每次打开时从隐藏的 select 现读现建，不写死语言数量与名称（UX-COMP-01）
    const opts = Array.from(($("langSelect") || {}).options || []);
    menu.innerHTML = opts.map((o) => {
      const on = o.value === cur;
      return `<button type="button" class="lang-opt" role="option" aria-selected="${on ? "true" : "false"}" data-lang="${esc(o.value)}"><span>${esc(o.textContent)}</span><span class="lang-code">${esc(o.value)}</span></button>`;
    }).join("");
    menu.hidden = false;
    $("langBtn").setAttribute("aria-expanded", "true");
    const active = menu.querySelector('.lang-opt[aria-selected="true"]') || menu.querySelector(".lang-opt");
    if (active) setTimeout(() => { try { active.focus(); } catch (e) {} }, 0);
  }
  function closeLangMenu(restoreFocus) {
    const menu = $("langMenu");
    if (!menu || menu.hidden) return;
    menu.hidden = true;
    $("langBtn").setAttribute("aria-expanded", "false");
    if (restoreFocus) { try { $("langBtn").focus(); } catch (e) {} }
  }
  async function applyLanguage(code, silent) {
    const valid = LANG_CODES.some((l) => l.code === code) ? code : "zh-CN";
    if (valid !== "zh-CN") {
      const dict = await loadLocaleDict(valid);
      if (dict) window.I18n.setDictionary(valid, dict);
      else {
        toast("语言包读取失败，已回退简体中文", true);
        code = "zh-CN";
      }
    }
    const use = LANG_CODES.some((l) => l.code === code) ? code : "zh-CN";
    if (CONFIG) {
      CONFIG.ui.lang = use;
      if (!silent) { lsSet(LS_KEYS.lang, use); scheduleSave(); }
    }
    const sel = $("langSelect");
    if (sel) sel.value = use;
    const label = LANG_CODES.find((l) => l.code === use);
    if ($("langBtnText")) $("langBtnText").textContent = label ? label.name : use;
    window.I18n.setLanguage(use);
    renderCatalogStatus();
    if (!silent) toast(use === "zh-CN" ? "已切换界面语言：简体中文" : `已切换界面语言：${label ? label.name : use}`);
  }
  async function setLanguage(code) {
    closeLangMenu(true);
    await applyLanguage(code, false);
    await saveConfigNow();
  }
  async function initI18n() {
    try {
      const list = await invoke("listLocales");
      if (Array.isArray(list) && list.length) {
        const seen = new Set();
        LANG_CODES = [];
        for (const item of list) {
          const c = typeof item === "string" ? item : (item.code || item.lang || "");
          if (!c || seen.has(c) || !/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(c)) continue;
          seen.add(c);
          const n = typeof item === "string" ? c : (item.name || c);
          LANG_CODES.push({ code: c, name: n });
        }
        if (!seen.has("zh-CN")) LANG_CODES.unshift({ code: "zh-CN", name: "简体中文" });
      }
    } catch (e) { console.warn("listLocales failed", e); }
    fillLangOptions();
    const want = (CONFIG && CONFIG.ui && CONFIG.ui.lang) || "zh-CN";
    await applyLanguage(want, true);
    window.I18n.start();
  }

  function updateRoleBar() {
    const c = SHELL_COPY[currentShell()];
    if ($("sideBrandSub")) $("sideBrandSub").textContent = c.sub;
    if ($("genModeTag")) $("genModeTag").textContent = c.tag;
  }

  function applyShell(mode, silent) {
    const m = mode === "workbench" ? "workbench" : "minimal";
    document.documentElement.dataset.shell = m;
    document.documentElement.dataset.minLevel = minLevel();
    if (CONFIG) {
      CONFIG.ui = CONFIG.ui || {};
      CONFIG.ui.shellMode = m;
      if (!silent) lsSet(LS_KEYS.shell, m);
      if (!silent) scheduleSave();
    }
    syncShellSeg();
    updateRoleBar();
    renderCtxPage(currentPage);
    updateAssetCounts();
    applyTopbarHeight();
    // 极简模式支持「创作台 + 完整环境与设置」：切回极简时若在其他工作台页面则回到创作台
    if (m === "minimal" && currentPage !== "generate" && currentPage !== "settings") switchPage("generate", true);
    syncMinimalUI();
  }

  async function setShellMode(mode) {
    if (!CONFIG) return;
    const before = currentShell();
    applyShell(mode, false);
    if (before !== currentShell()) {
      if (currentShell() === "workbench") {
        toast("已切换到工作台模式：全部页面、上下文列、资产中心与快捷配方已启用");
      } else if (isMinTaskSupported()) {
        toast("已切换到极简模式：专注 4 个常用单次任务（新手 / 专业两档）");
      } else {
        toast("已切换到极简模式：当前进阶任务不在极简支持范围，请在极简导航选择常用任务或切回工作台", true);
      }
    }
    await saveConfigNow();
  }

  // ---------------------------- 极简模式功能分层（参考 Tela-H3-Studio Precision Minimalism） ----------------------------
  // 极简 = 4 个常用单次任务 + 新手/专业两档 + 步骤锚点 + 队列抽屉/技能配方/极简设置；
  // 其余 7 个进阶任务、8 页完整导航、资产中心、上下文列、命令预览/日志卡片全部只属于工作台。
  let minStepCards = [];
  let minSpyRaf = 0;

  function minLevel() {
    return (CONFIG && CONFIG.ui && CONFIG.ui.minLevel === "pro") ? "pro" : "beginner";
  }

  function syncMinLevelSeg() {
    const lv = minLevel();
    document.querySelectorAll("#minLevelSeg [data-min-level]").forEach((b) => {
      const on = b.dataset.minLevel === lv;
      b.classList.toggle("active", on);
      b.setAttribute("aria-checked", on ? "true" : "false");
    });
  }

  function setMinLevel(level) {
    const lv = level === "pro" ? "pro" : "beginner";
    if (CONFIG) { CONFIG.ui = CONFIG.ui || {}; CONFIG.ui.minLevel = lv; }
    lsSet(LS_KEYS.minLevel, lv);
    document.documentElement.dataset.minLevel = lv;
    syncMinLevelSeg();
    renderMinSteps();
    if ($("appScroll")) $("appScroll").scrollTop = 0;
    scheduleSave();
    toast(lv === "pro" ? "专业档：已展开全部参数" : "新手档：只保留出片必需项");
  }

  function syncMinimalUI() {
    const task = ($("task") && $("task").value || "").trim();
    const meta = MIN_TASK_META[task];
    const blocked = !MIN_TASKS.includes(task);
    const m = currentShell();
    document.querySelectorAll("#minNav [data-min-task]").forEach((b) => {
      const on = currentPage === "generate" && b.dataset.minTask === task;
      b.classList.toggle("active", on);
      if (on) b.setAttribute("aria-current", "page"); else b.removeAttribute("aria-current");
    });
    if ($("minSetupBtn")) {
      const onSet = currentPage === "settings";
      $("minSetupBtn").classList.toggle("active", onSet);
      if (onSet) $("minSetupBtn").setAttribute("aria-current", "page"); else $("minSetupBtn").removeAttribute("aria-current");
    }
    const title = meta ? meta.name : (TASK_LABEL[task] || task || "—");
    const desc = meta ? meta.desc : "该任务为工作台进阶任务";
    if ($("minTaskTitle")) $("minTaskTitle").textContent = title;
    if ($("minTaskDesc")) $("minTaskDesc").textContent = meta ? meta.desc : "进阶任务仅工作台提供";
    if ($("minCrumbTask")) $("minCrumbTask").textContent = title;
    if ($("minCrumbDesc")) $("minCrumbDesc").textContent = desc;
    if ($("page-generate")) $("page-generate").classList.toggle("min-blocked", m === "minimal" && blocked);
    if ($("minTaskBlocked")) $("minTaskBlocked").hidden = !(m === "minimal" && blocked);
    syncMinLevelSeg();
    renderMinSteps();
    syncMinStatus();
  }

  function renderMinSteps() {
    const wrap = $("minSteps");
    if (!wrap) return;
    if (currentShell() !== "minimal") { minStepCards = []; restoreStepNos(); wrap.innerHTML = ""; return; }
    if (!isMinTaskSupported()) {
      minStepCards = [];
      restoreStepNos();
      wrap.innerHTML = '<div class="min-step-empty">请先选择极简任务</div>';
      return;
    }
    const prev = wrap.querySelector('.min-step[aria-current="step"]');
    const prevIdx = prev ? Number(prev.dataset.stepIdx) : 0;
    const cards = Array.from(document.querySelectorAll("#page-generate .form-pane .grid > .card")).filter((c) => {
      if (c.hasAttribute("data-min-step-ignore")) return false;
      if (c.hidden) return false;
      return getComputedStyle(c).display !== "none";
    });
    minStepCards = cards;
    const activeIdx = Math.min(Math.max(prevIdx || 0, 0), Math.max(cards.length - 1, 0));
    wrap.innerHTML = cards.map((c, i) => {
      const h = c.querySelector("h2");
      const title = h ? h.textContent.trim() : "";
      const no = c.querySelector(".step-no");
      const num = String(i + 1).padStart(2, "0");
      if (no) {
        if (no.dataset.stepNoOrig === undefined) no.dataset.stepNoOrig = no.textContent.trim();
        no.textContent = num;
      }
      return `<button type="button" class="min-step" data-step-idx="${i}" aria-current="${i === activeIdx ? "step" : "false"}" title="${esc(title)}"><span class="min-step-num">${num}</span><span class="min-step-title">${esc(title)}</span></button>`;
    }).join("");
  }

  function restoreStepNos() {
    document.querySelectorAll("#page-generate .form-pane .grid > .card .step-no").forEach((no) => {
      if (no.dataset.stepNoOrig !== undefined) no.textContent = no.dataset.stepNoOrig;
    });
  }

  function setMinStepActive(idx) {
    document.querySelectorAll("#minSteps .min-step").forEach((b) => {
      b.setAttribute("aria-current", Number(b.dataset.stepIdx) === idx ? "step" : "false");
    });
  }

  function spyMinSteps() {
    if (currentShell() !== "minimal" || !minStepCards.length) return;
    const sc = $("appScroll");
    if (!sc) return;
    const scRect = sc.getBoundingClientRect();
    const line = scRect.top + Math.min(200, Math.max(80, scRect.height * 0.32));
    let active = 0;
    minStepCards.forEach((c, i) => {
      if (c.getBoundingClientRect().top <= line + 24) active = i;
    });
    const cur = document.querySelector('#minSteps .min-step[aria-current="step"]');
    if (!cur || Number(cur.dataset.stepIdx) !== active) setMinStepActive(active);
  }

  function onMinScroll() {
    if (minSpyRaf) return;
    minSpyRaf = requestAnimationFrame(() => { minSpyRaf = 0; spyMinSteps(); });
  }

  function minQueueRowHtml(t) {
    const s = t.snapshot || {};
    const label = { queued: "排队中", running: "运行中", success: "已完成", failed: "失败", cancelled: "已取消" }[t.status] || t.status;
    const pill = `<span class="pill ${esc(t.status)}">${t.status === "running" ? '<span class="spin"></span>' : ""}${label}</span>`;
    const isCur = !!(QUEUE.current && QUEUE.current.taskId === t.id);
    const when = fmtTime(t.startedAt || t.createdAt);
    let sub = "";
    if (t.startedAt && t.endedAt) sub = fmtDuration(t.endedAt - t.startedAt);
    else if (t.status === "running" && t.startedAt) sub = "已运行 " + fmtElapsed(Date.now() - t.startedAt);
    if (t.status === "success" && t.outputExists) sub += (sub ? " · " : "") + fmtSize(t.outputSize);
    const ops = [];
    if (t.status === "queued") ops.push(`<button type="button" class="mini" data-act="cancel" data-id="${esc(t.id)}">取消</button>`);
    if (t.status === "running" && isCur) ops.push(`<button type="button" class="mini danger-mini" data-act="stop" data-id="${esc(t.id)}">停止</button>`);
    if (t.status === "success" && t.outputExists) ops.push(`<button type="button" class="mini" data-act="open" data-id="${esc(t.id)}">打开输出</button>`);
    if (t.status === "failed" || t.status === "cancelled") ops.push(`<button type="button" class="mini" data-act="retry" data-id="${esc(t.id)}">重试</button>`);
    if (t.status !== "running") ops.push(`<button type="button" class="mini" data-act="load" data-id="${esc(t.id)}">载入参数</button>`);
    ops.push(`<button type="button" class="mini" data-act="log" data-id="${esc(t.id)}">日志</button>`);
    if (t.status !== "running") ops.push(`<button type="button" class="mini" data-act="delete" data-id="${esc(t.id)}">删除</button>`);
    const meta = [
      s.task || "",
      (s.width && s.height) ? `${s.width}×${s.height}` : "",
      s.numFrames ? `${s.numFrames} 帧` : "",
      when,
      sub
    ].filter(Boolean).join(" · ");
    const errHtml = t.error ? `<div class="min-q-meta" style="color:var(--err)" title="${esc(t.error)}">${esc(t.error)}</div>` : "";
    return `<div class="min-q-row ${isCur ? "is-current" : ""}" data-id="${esc(t.id)}">
      <div class="min-q-top">${pill}<b class="min-q-name" title="${esc(t.outputPath || t.name)}">${esc(t.name)}</b></div>
      <div class="min-q-meta">${esc(meta)}</div>
      ${errHtml}
      <div class="min-q-ops">${ops.join("")}</div>
    </div>`;
  }

  function renderMinQueue() {
    const list = $("minQueueList");
    if (!list) return;
    const tasks = (QUEUE && QUEUE.tasks) || [];
    list.innerHTML = tasks.map(minQueueRowHtml).join("");
    if ($("minQueueEmpty")) $("minQueueEmpty").hidden = tasks.length > 0;
    if ($("minQueueSummary")) {
      $("minQueueSummary").textContent = `排队 ${(QUEUE && QUEUE.queuedCount) || 0} · 运行 ${(QUEUE && QUEUE.runningCount) || 0} · 共 ${tasks.length} 条任务`;
    }
  }

  function openMinQueue() {
    renderMinQueue();
    if (!$("minQueueDialog").open) $("minQueueDialog").showModal();
    refreshQueue();
  }

  function renderMinSkills() {
    const box = $("minSkillList");
    if (!box) return;
    const list = (SKILLS || []).filter((s) => s.hasRecipe && (!s.recipe || !s.recipe.task || MIN_TASKS.includes(s.recipe.task)));
    box.innerHTML = list.map((s) => {
      const idx = SKILLS.indexOf(s);
      const title = s.title || s.name || s.id;
      return `<div class="min-skill-row">
        <div class="min-skill-main"><b title="${esc(title)}">${esc(title)}</b><span title="${esc(skillRecipeLine(s.recipe))}">${esc(skillRecipeLine(s.recipe))}</span></div>
        <button type="button" class="mini primary-mini" data-min-skill="${idx}">套用</button>
      </div>`;
    }).join("");
    if ($("minSkillEmpty")) $("minSkillEmpty").hidden = list.length > 0;
  }

  function openMinSkills() {
    renderMinSkills();
    if (!$("minSkillsDialog").open) $("minSkillsDialog").showModal();
  }

  async function goWorkbenchPage(page) {
    document.querySelectorAll("dialog.min-dialog[open]").forEach((d) => { try { d.close(); } catch (e) {} });
    if (currentShell() !== "workbench") {
      applyShell("workbench", false);
      await saveConfigNow();
    }
    if (page) switchPage(page);
  }

  async function onQueueActionClick(ev) {
    const btn = ev.target.closest("button[data-act]");
    if (!btn) return;
    const act = btn.dataset.act;
    const id = btn.dataset.id;
    const task = ((QUEUE && QUEUE.tasks) || []).find((t) => t.id === id);
    try {
      if (act === "cancel") {
        if (!await askConfirm({ title: "取消排队任务", body: `将取消排队中的任务「${task ? (task.name || task.id) : id}」。`, okText: "取消任务", cancelText: "保留" })) return;
        await invoke("queueCancel", { taskId: id }); toast("已取消排队任务");
      }
      else if (act === "stop") {
        if (!await askConfirm({ title: "停止当前任务", body: `将停止正在运行的任务「${task ? (task.name || task.id) : id}」。`, okText: "停止" })) return;
        await invoke("stopRun"); toast("正在停止…");
      }
      else if (act === "retry") { await invoke("queueRetry", { taskId: id }); toast("已重新加入队列"); }
      else if (act === "delete") {
        if (!await askConfirm({ title: "删除队列任务", body: `将从队列中删除任务记录「${task ? (task.name || task.id) : id}」（不删除已生成的输出文件）。`, okText: "删除" })) return;
        await invoke("queueDelete", { taskId: id });
      }
      else if (act === "open" && task) { await invoke("openPath", { path: task.outputPath }); }
      else if (act === "load" && task) { loadSnapshot(task.snapshot); return; }
      else if (act === "log" && task) { showTaskLog(task); return; }
    } catch (e) { toast(String(e), true); }
    refreshQueue();
  }

  function startGenerate(btnId) {
    return withBusy(btnId, async () => {
      if (currentShell() === "minimal" && !isMinTaskSupported()) {
        toast("极简模式只支持 4 个常用单次任务，请切换任务或到工作台使用", true);
        return;
      }
      try {
        const task = await invoke("runGenerate", { req: currentRequest() });
        toast("已开始生成：" + task.name);
        refreshQueue();
      } catch (e) { toast(String(e), true); }
    }).finally(() => updateActionState());
  }

  function renderCtxTasks() {
    const box = $("ctxTasks");
    if (!box) return;
    const cur = ($("task") && $("task").value || "").trim();
    box.innerHTML = CTX_TASKS.map((t) => `<button type="button" class="ctx-task ${t.task === cur ? "active" : ""}" data-ctx-task="${t.task}"><b>${esc(t.name)}</b><span>${esc(t.desc)}</span></button>`).join("");
  }

  function renderCtxRecipes() {
    const box = $("ctxRecipes");
    if (!box) return;
    const list = (SKILLS || []).filter((s) => s.hasRecipe).slice(0, 6);
    if (!list.length) { box.innerHTML = '<div class="hint">暂无带配方的技能</div>'; return; }
    box.innerHTML = list.map((s) => {
      const r = s.recipe || {};
      const meta = [r.task || "", r.modelCls || ""].filter(Boolean).join(" · ") || "配方";
      return `<button type="button" class="recipe" data-ctx-recipe="${esc(s.id)}" title="${esc(s.description || "")}"><b>${esc(s.title || s.id)}</b><span>${esc(meta)}</span></button>`;
    }).join("");
  }

  // ---------- 上下文列：随主标签切换对应二级内容（参考 Tela instrument-desk） ----------
  function renderCtxPage(page) {
    const cur = ["generate", "assets", "queue", "models", "skills", "logs", "settings"].includes(page) ? page : "generate";
    document.querySelectorAll("#ctxCol .ctx-panel").forEach((p) => { p.hidden = p.dataset.ctxPanel !== cur; });
    updateCtxColumn(cur);
  }

  function updateCtxColumn(page) {
    const pageNow = page || currentPage;
    if (pageNow === "generate") {
      renderCtxTasks();
      renderCtxRecipes();
    }
    if (pageNow === "generate" || pageNow === "assets") {
      document.querySelectorAll("#ctxCol [data-atab-jump]").forEach((b) => b.classList.toggle("active", b.dataset.atabJump === ASSET_TAB));
    }
    if (pageNow === "queue") renderCtxQueue();
    else if (pageNow === "models") renderCtxModels();
    else if (pageNow === "skills") renderCtxSkills();
    else if (pageNow === "logs") {
      const sub = $("ctxLogRunSub");
      if (sub) sub.textContent = (QUEUE && QUEUE.current) ? `运行中 · ${QUEUE.current.name || ""}` : (RUN.lines && RUN.lines.length ? "最近一次运行日志" : "实时运行日志");
    } else if (pageNow === "settings") {
      syncShellSeg();
    }
  }

  function renderCtxQueue() {
    const tasks = (QUEUE && QUEUE.tasks) || [];
    const n = (st) => tasks.filter((t) => t.status === st).length;
    const set = (id, v) => { const el = $(id); if (el) el.textContent = String(v); };
    const queued = n("queued");
    const running = n("running");
    set("ctxQAll", tasks.length);
    set("ctxQRunning", running);
    set("ctxQQueued", queued);
    set("ctxQSuccess", n("success"));
    set("ctxQFailed", n("failed") + n("cancelled"));
    set("ctxQActive", queued + running);
  }

  function renderCtxModels() {
    const sub = $("ctxModelsLocalSub");
    if (sub) sub.textContent = `${(MODEL_DIRS || []).length} 个本地模型 · ${MODEL_CATALOG.length} 个推荐条目`;
    document.querySelectorAll("#ctxDlSource [data-ctx-dlsource]").forEach((b) => b.classList.toggle("active", b.dataset.ctxDlsource === DL_SOURCE));
  }

  function renderCtxSkills() {
    const set = (id, v) => { const el = $(id); if (el) el.textContent = String(v); };
    set("ctxSkillsAll", (SKILLS || []).length);
    set("ctxSkillsRecipe", (SKILLS || []).filter((s) => s.hasRecipe).length);
    set("ctxSkillsUser", (SKILLS || []).filter((s) => s.source === "user").length);
    const box = $("ctxSkillsList");
    if (!box) return;
    if (!(SKILLS || []).length) { box.innerHTML = '<div class="hint">暂无技能</div>'; return; }
    box.innerHTML = (SKILLS || []).map((s, idx) => s.hasRecipe
      ? `<button type="button" class="recipe" data-ctx-skill="${idx}" title="${esc(s.description || "")}"><b>${esc(s.title || s.name || s.id)}</b><span>${esc(skillRecipeLine(s.recipe))}</span></button>`
      : `<div class="recipe recipe-static" title="${esc(s.description || "")}"><b>${esc(s.title || s.name || s.id)}</b><span>仅说明文档</span></div>`
    ).join("");
  }

  function scrollCtxTarget(sel) {
    const el = document.querySelector(sel);
    if (!el) return;
    const sc = $("appScroll");
    // 设置页标题/保存栏吸顶：滚动到分区卡片时避开吸顶栏高度，避免卡片标题被遮住
    if (currentPage === "settings" && sc) {
      const head = document.querySelector("#page-settings > .page-head");
      const off = head ? head.getBoundingClientRect().height + 14 : 0;
      const top = el.getBoundingClientRect().top - sc.getBoundingClientRect().top + sc.scrollTop - off;
      try { sc.scrollTo({ top: Math.max(0, top), behavior: "smooth" }); } catch (e) { sc.scrollTop = Math.max(0, top); }
    } else {
      try { el.scrollIntoView({ behavior: "smooth", block: "start" }); } catch (e) { el.scrollIntoView(); }
    }
    el.classList.remove("ctx-flash");
    void el.offsetWidth;
    el.classList.add("ctx-flash");
    setTimeout(() => el.classList.remove("ctx-flash"), 1300);
  }

  // 打开「环境与设置」并定位到其中的「引擎与运行环境」分区（工作台 / 极简完整设置通用）
  function openSettingsEngine() {
    if (currentPage === "settings") {
      scrollCtxTarget("#settingsEngineHead");
    } else {
      switchPage("settings");
      setTimeout(() => scrollCtxTarget("#settingsEngineHead"), 80);
    }
  }

  function handleCtxAction(act) {
    const clickId = (id) => { const el = $(id); if (el && !el.disabled) { el.click(); return true; } return false; };
    if (act === "assets-refresh") { if (!clickId("assetsRefreshBtn")) { refreshWorks(); renderAssetsPage(); } }
    else if (act === "assets-open-dir") clickId("assetsOpenDirBtn");
    else if (act === "queue-refresh") clickId("queueRefreshBtn");
    else if (act === "queue-clear") clickId("queueClearBtn");
    else if (act === "models-rescan") clickId("modelsRescanBtn");
    else if (act === "models-open-dir") clickId("modelsOpenDirBtn");
    else if (act === "skills-install-url") clickId("skillsInstallUrlBtn");
    else if (act === "skills-import-zip") clickId("skillsImportZipBtn");
    else if (act === "skills-new") clickId("skillsNewBtn");
    else if (act === "skills-import-folder") clickId("skillsImportFolderBtn");
    else if (act === "skills-import-file") clickId("skillsImportFileBtn");
    else if (act === "skills-open-dir") clickId("skillsOpenDirBtn");
    else if (act === "logs-refresh") clickId("logsRefreshBtn");
    else if (act === "logs-open-dir") clickId("logsOpenDirBtn");
    else if (act === "logs-clear") clickId("logsClearBtn");
  }

  // ---------- 作品 / 舞台 ----------
  function normKey(p) {
    return String(p || "").trim().replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
  }
  function dirnameOf(p) {
    const s = String(p || "");
    const i = Math.max(s.lastIndexOf("\\"), s.lastIndexOf("/"));
    return i > 0 ? s.slice(0, i) : s;
  }
  function workKindFromPath(p) {
    return /\.(png|jpe?g|webp|bmp|gif)$/i.test(String(p || "")) ? "image" : "video";
  }
  function workDirs() {
    const dirs = [];
    const add = (d) => {
      const s = String(d || "").trim();
      if (s && !dirs.some((x) => normKey(x) === normKey(s))) dirs.push(s);
    };
    if (INFO) add(INFO.outputsDir);
    if (CONFIG && CONFIG.env) add(CONFIG.env.outputDir);
    if ($("outputDir")) add($("outputDir").value);
    if (CONFIG && CONFIG.library && Array.isArray(CONFIG.library.extraWorkDirs)) CONFIG.library.extraWorkDirs.forEach(add);
    return dirs;
  }
  function requestForWork(w) {
    if (!w) return null;
    if (w.meta && w.meta.request) return w.meta.request;
    if (w.snapshot) return w.snapshot;
    return null;
  }
  function isFavorite(path) {
    return ((CONFIG && CONFIG.library && CONFIG.library.favorites) || []).some((p) => normKey(p) === normKey(path));
  }
  async function toggleFavorite(path) {
    if (!CONFIG) return;
    CONFIG.library = CONFIG.library || {};
    if (!Array.isArray(CONFIG.library.favorites)) CONFIG.library.favorites = [];
    const i = CONFIG.library.favorites.findIndex((p) => normKey(p) === normKey(path));
    if (i >= 0) { CONFIG.library.favorites.splice(i, 1); toast("已取消收藏"); }
    else { CONFIG.library.favorites.push(path); toast("已收藏作品"); }
    await saveConfigNow();
    if (currentPage === "assets") renderAssetsWorks();
    renderRecentWorks();
  }
  async function openOutputFolder() {
    // 优先打开当前结果所在目录（含外部自定义目录）；无结果时打开默认输出目录（UX-FLOW-01）
    let dir = "";
    if (STAGE_WORK && STAGE_WORK.path) dir = dirnameOf(STAGE_WORK.path);
    if (!dir) dir = (CONFIG && CONFIG.env && CONFIG.env.outputDir) || (INFO && INFO.outputsDir) || "";
    if (!dir) { toast("尚未设置输出目录", true); return; }
    try { await invoke("openPath", { path: dir }); } catch (e) { toast(String(e), true); }
  }

  // 删除作品文件后同步队列的 outputExists（queueList 会按磁盘刷新），避免已删文件被队列成功记录重新合并回作品列表
  async function syncQueueOutputState() {
    try {
      const payload = await invoke("queueList");
      if (payload && typeof payload === "object") {
        QUEUE = payload;
        updateActionState();
      }
    } catch (e) { /* best-effort：队列状态刷新失败不阻断作品删除 */ }
  }

  async function refreshWorks(silent) {
    let entries = [];
    try {
      entries = await invoke("listWorks", { dirs: workDirs(), limit: 400 });
    } catch (e) {
      console.warn("listWorks failed", e);
      entries = [];
    }
    const list = Array.isArray(entries) ? entries.slice() : [];
    const seen = new Set(list.map((w) => normKey(w.path)));
    const tasks = (QUEUE && QUEUE.tasks) || [];
    for (const t of tasks) {
      if (t.status !== "success" || !t.outputPath) continue;
      if (seen.has(normKey(t.outputPath)) || t.outputExists === false) continue;
      seen.add(normKey(t.outputPath));
      const ext = (String(t.outputPath).match(/\.([a-z0-9]+)$/i) || ["", ""])[1].toLowerCase();
      list.push({
        path: t.outputPath, name: baseName(t.outputPath), dir: dirnameOf(t.outputPath), ext,
        kind: workKindFromPath(t.outputPath), sizeBytes: t.outputSize || 0,
        modifiedMs: t.endedAt || t.createdAt || 0, hasMeta: false, meta: null,
        taskName: t.name || "", snapshot: t.snapshot || null
      });
    }
    list.sort((a, b) => (b.modifiedMs || 0) - (a.modifiedMs || 0));
    WORKS = list;
    renderRecentWorks();
    if (currentPage === "assets") renderAssetsWorks();
    updateAssetCounts();
    if (!STAGE_WORK && WORKS.length) setStageWork(WORKS[0], true);
    if (!silent && currentPage === "assets" && ASSET_TAB === "models") renderAssetModels();
  }

  function recentList() { return WORKS.slice(0, 8); }

  async function loadThumbInto(el, w) {
    if (!el || !w) return;
    try {
      const url = await readImageCached(w.path, workImageVersion(w));
      if (!url || !el.isConnected) return;
      if (el.tagName === "IMG") { el.src = url; el.style.display = "block"; }
      else el.innerHTML = `<img src="${url}" alt="">`;
    } catch (e) {
      if (el.tagName !== "IMG") el.innerHTML = `<span class="kind-ico">${esc(String(w.ext || "image").toUpperCase())}</span>`;
    }
  }

  function renderRecentWorks() {
    const strip = $("recentWorks");
    if (!strip) return;
    const list = recentList();
    if ($("recentEmpty")) $("recentEmpty").hidden = list.length > 0;
    if ($("recentInfo")) $("recentInfo").textContent = list.length ? `共 ${WORKS.length} 个作品` : "";
    strip.innerHTML = list.map((w, i) => {
      const active = STAGE_WORK && normKey(STAGE_WORK.path) === normKey(w.path);
      const thumb = w.kind === "image"
        ? `<span class="recent-thumb" data-recent-img="${i}"></span>`
        : `<span class="recent-thumb vid" aria-hidden="true"><svg viewBox="0 0 24 24" width="20" height="20"><polygon points="7 4 20 12 7 20 7 4" fill="currentColor"/></svg></span>`;
      return `<button type="button" class="recent-item ${active ? "is-active" : ""}" data-recent="${i}" title="${esc(w.path)}">${thumb}<span class="recent-name">${esc(w.name)}</span></button>`;
    }).join("");
    list.forEach((w, i) => { if (w.kind === "image") loadThumbInto(document.querySelector(`[data-recent-img="${i}"]`), w); });
  }

  function setStageWork(w, quiet) {
    if (!w) { STAGE_WORK = null; renderStage(); return; }
    STAGE_WORK = {
      path: w.path, name: w.name || baseName(w.path), kind: w.kind || workKindFromPath(w.name || w.path),
      sizeBytes: w.sizeBytes || 0, modifiedMs: w.modifiedMs || 0, meta: w.meta || null,
      taskName: w.taskName || "", snapshot: w.snapshot || null, dir: w.dir || dirnameOf(w.path)
    };
    renderRecentWorks();
    if (currentPage === "assets") renderAssetsWorks();
    renderStage(quiet);
  }

  async function renderStage(quiet) {
    const body = $("stageBody");
    if (!body) return;
    const w = STAGE_WORK;
    if ($("stageInfo")) $("stageInfo").textContent = w ? `${w.kind === "image" ? "图像" : "视频"} · ${w.sizeBytes ? fmtSize(w.sizeBytes) : "生成中…"}` : "";
    if ($("stageOpenBtn")) $("stageOpenBtn").hidden = !w;
    if ($("stageDirBtn")) $("stageDirBtn").hidden = !w;
    if (!w) {
      body.innerHTML = '<div class="stage-empty" id="stageEmpty"><b>还没有可预览的作品</b><span>填写左侧参数并开始生成；完成后产物会自动出现在舞台与「最近作品」。</span></div>';
      return;
    }
    const req = requestForWork(w) || {};
    const metaBits = [];
    if (w.taskName) metaBits.push(`任务 ${w.taskName}`);
    if (req.task) metaBits.push(`task=${req.task}`);
    if (req.modelCls) metaBits.push(`model=${req.modelCls}`);
    if (req.width && req.height) metaBits.push(`${req.width}×${req.height}`);
    if (req.numFrames) metaBits.push(`${req.numFrames} 帧`);
    if (req.seed !== undefined && req.seed !== null && req.seed !== "") metaBits.push(`seed ${req.seed}`);
    if (w.modifiedMs) metaBits.push(fmtTime(w.modifiedMs));
    const prompt = String(req.prompt || "").trim();
    const metaHtml = `<div class="stage-meta"><span class="mono" title="${esc(w.path)}">${esc(w.path)}</span>${metaBits.map((m) => `<span>${esc(m)}</span>`).join("")}</div>`;
    const promptHtml = prompt ? `<div class="stage-prompt" data-i18n-skip title="${esc(prompt)}">${esc(prompt)}</div>` : "";
    if (w.kind === "image") {
      body.innerHTML = `<img id="stageImg" alt="${esc(w.name)}" style="display:none">${metaHtml}${promptHtml}`;
      try {
        const url = await readImageCached(w.path, workImageVersion(w));
        if (STAGE_WORK && normKey(STAGE_WORK.path) === normKey(w.path)) {
          const img = $("stageImg");
          if (img && url) { img.src = url; img.style.display = "block"; }
        }
      } catch (e) {
        if (STAGE_WORK && normKey(STAGE_WORK.path) === normKey(w.path)) {
          const img = $("stageImg");
          if (img) img.style.display = "none";
        }
      }
    } else {
      body.innerHTML = `<div class="stage-video"><span class="play-ico"><svg viewBox="0 0 24 24" width="24" height="24"><polygon points="7 4 20 12 7 20 7 4" fill="currentColor"/></svg></span><b>${esc(w.name)}</b><span>视频作品 · ${esc(w.sizeBytes ? fmtSize(w.sizeBytes) : "—")} · 点「打开文件」用系统播放器播放</span></div>${metaHtml}${promptHtml}`;
    }
    if (!quiet) { /* 静默刷新不弹提示 */ }
  }

  async function loadWorkRequest(w) {
    const req = requestForWork(w);
    if (!req) { toast("该作品没有可用的参数记录（缺少侧车 .meta.json 与队列记录）", true); return; }
    loadSnapshot(req);
  }

  async function handleWorkAction(act, w) {
    if (!w) return;
    if (act === "preview") {
      setStageWork(w, true);
      switchPage("generate");
      toast(`舞台预览：${w.name}`);
    } else if (act === "star") {
      await toggleFavorite(w.path);
    } else if (act === "load") {
      await loadWorkRequest(w);
    } else if (act === "open") {
      try { await invoke("openPath", { path: w.path }); } catch (e) { toast(String(e), true); }
    } else if (act === "dir") {
      try { await invoke("openPath", { path: dirnameOf(w.path) }); } catch (e) { toast(String(e), true); }
    } else if (act === "delete") {
      const ok = await askConfirm({
        title: "删除作品",
        body: `将删除作品「${w.name}」及侧车元数据，不可恢复：\n${w.path}`,
        okText: "删除"
      });
      if (!ok) return;
      try {
        await invoke("removeWork", { path: w.path, roots: workDirs() });
        if (CONFIG && CONFIG.library) {
          CONFIG.library.favorites = (CONFIG.library.favorites || []).filter((p) => normKey(p) !== normKey(w.path));
          await saveConfigNow();
        }
        cacheDropWorkImage(w.path);
        if (STAGE_WORK && normKey(STAGE_WORK.path) === normKey(w.path)) STAGE_WORK = null;
        await syncQueueOutputState();
        await refreshWorks();
        renderStage();
        toast("已删除作品");
      } catch (e) { toast("删除失败：" + String(e), true); }
    }
  }

  // ---------- 2.5 资产中心：批量选择 / 批量删除 / 一键清空 ----------
  function assetSelPrune() {
    const workKeys = new Set(WORKS.map((w) => normKey(w.path)));
    Array.from(ASSET_SEL.works).forEach((k) => { if (!workKeys.has(k)) ASSET_SEL.works.delete(k); });
    const refs = (CONFIG && CONFIG.library && CONFIG.library.refs) || [];
    const refIds = new Set(refs.map((r) => r.id));
    Array.from(ASSET_SEL.refs).forEach((id) => { if (!refIds.has(id)) ASSET_SEL.refs.delete(id); });
    const saved = (CONFIG && CONFIG.library && CONFIG.library.prompts) || [];
    const prmIds = new Set(saved.map((p) => p.id));
    Array.from(ASSET_SEL.prompts).forEach((id) => { if (!prmIds.has(id)) ASSET_SEL.prompts.delete(id); });
  }

  function syncWorksBulkUI() {
    assetSelPrune();
    const selN = ASSET_SEL.works.size;
    const info = $("assetWorksSelInfo");
    if (info) info.textContent = `已选 ${selN} 项`;
    const del = $("assetWorksDeleteSel");
    if (del) { del.disabled = selN === 0; del.textContent = selN ? `删除所选（${selN}）` : "删除所选"; }
    const clr = $("assetWorksClearAll");
    if (clr) clr.disabled = WORKS.length === 0;
    const all = $("assetWorksSelectAll");
    if (all) {
      const viewKeys = ASSET_WORK_VIEW.map((w) => normKey(w.path));
      const picked = viewKeys.filter((k) => ASSET_SEL.works.has(k)).length;
      all.disabled = viewKeys.length === 0;
      all.checked = viewKeys.length > 0 && picked === viewKeys.length;
      all.indeterminate = picked > 0 && picked < viewKeys.length;
    }
  }

  function syncRefsBulkUI() {
    assetSelPrune();
    const refs = (CONFIG && CONFIG.library && CONFIG.library.refs) || [];
    const selN = ASSET_SEL.refs.size;
    const info = $("assetRefsSelInfo");
    if (info) info.textContent = `已选 ${selN} 项`;
    const del = $("assetRefsDeleteSel");
    if (del) { del.disabled = selN === 0; del.textContent = selN ? `移除所选（${selN}）` : "移除所选"; }
    const clr = $("assetRefsClearAll");
    if (clr) clr.disabled = refs.length === 0;
    const all = $("assetRefsSelectAll");
    if (all) {
      const viewIds = ASSET_REF_VIEW.map((r) => r.id);
      const picked = viewIds.filter((id) => ASSET_SEL.refs.has(id)).length;
      all.disabled = viewIds.length === 0;
      all.checked = viewIds.length > 0 && picked === viewIds.length;
      all.indeterminate = picked > 0 && picked < viewIds.length;
    }
  }

  function syncPromptsBulkUI() {
    assetSelPrune();
    const savedAll = (CONFIG && CONFIG.library && CONFIG.library.prompts) || [];
    const savedIds = new Set(savedAll.map((p) => p.id));
    const selN = ASSET_SEL.prompts.size;
    const info = $("assetPromptsSelInfo");
    if (info) info.textContent = `已选 ${selN} 项`;
    const del = $("assetPromptsDeleteSel");
    if (del) { del.disabled = selN === 0; del.textContent = selN ? `删除所选（${selN}）` : "删除所选"; }
    const clr = $("assetPromptsClearAll");
    if (clr) clr.disabled = savedAll.length === 0;
    const all = $("assetPromptsSelectAll");
    if (all) {
      const viewSaved = PROMPT_VIEW.filter((p) => !p.temp && savedIds.has(p.id)).map((p) => p.id);
      const picked = viewSaved.filter((id) => ASSET_SEL.prompts.has(id)).length;
      all.disabled = viewSaved.length === 0;
      all.checked = viewSaved.length > 0 && picked === viewSaved.length;
      all.indeterminate = picked > 0 && picked < viewSaved.length;
    }
  }

  async function withAssetBulkLock(fn) {
    if (ASSET_BULK_BUSY) return false;
    ASSET_BULK_BUSY = true;
    try { await fn(); return true; } finally { ASSET_BULK_BUSY = false; }
  }

  async function deleteWorksByKeys(keys, opts) {
    if (ASSET_BULK_BUSY) return;
    const o = opts || {};
    const keySet = new Set((keys || []).map((k) => normKey(k)));
    const items = WORKS.filter((w) => keySet.has(normKey(w.path)));
    if (!items.length) { toast("没有可删除的作品", true); syncWorksBulkUI(); return; }
    if (!o.skipConfirm) {
      const sample = items.slice(0, 4).map((w) => ` · ${w.name}`).join("\n") + (items.length > 4 ? `\n · … 等共 ${items.length} 个` : "");
      const ok = await askConfirm({
        title: o.title || "批量删除作品",
        body: `将删除以下 ${items.length} 个作品文件及侧车元数据，不可恢复：\n${sample}`,
        okText: `删除 ${items.length} 个`
      });
      if (!ok) return;
    }
    return withAssetBulkLock(async () => {
      let okCount = 0;
      const failed = [];
      for (const w of items) {
        try {
          await invoke("removeWork", { path: w.path, roots: workDirs() });
          okCount += 1;
          const k = normKey(w.path);
          cacheDropWorkImage(w.path);
          ASSET_SEL.works.delete(k);
          if (STAGE_WORK && normKey(STAGE_WORK.path) === k) STAGE_WORK = null;
          if (CONFIG && CONFIG.library) {
            CONFIG.library.favorites = (CONFIG.library.favorites || []).filter((p) => normKey(p) !== k);
          }
        } catch (e) { failed.push(w.name); }
      }
      if (okCount && CONFIG && CONFIG.library) await saveConfigNow();
      if (okCount) await syncQueueOutputState();
      await refreshWorks(true);
      if (STAGE_WORK && !WORKS.some((w) => normKey(w.path) === normKey(STAGE_WORK.path))) STAGE_WORK = null;
      renderStage();
      updateAssetCounts();
      syncWorksBulkUI();
      if (failed.length) toast(`已删除 ${okCount} 个作品，${failed.length} 个失败：${failed.slice(0, 3).join("、")}`, true);
      else toast(`已删除 ${okCount} 个作品`);
    });
  }

  async function clearAllWorks() {
    if (ASSET_BULK_BUSY) return;
    if (!WORKS.length) { toast("暂无作品可清空", true); syncWorksBulkUI(); return; }
    const n = WORKS.length;
    const ok = await askConfirm({
      title: "清空全部作品",
      body: `将删除全部 ${n} 个作品文件及侧车元数据（包括输出目录中扫描到的所有作品），不可恢复：\n${workDirs().join(" ; ")}`,
      okText: "清空全部"
    });
    if (!ok) return;
    await deleteWorksByKeys(WORKS.map((w) => normKey(w.path)), { skipConfirm: true });
  }

  async function removeRefsByIds(ids, opts) {
    if (ASSET_BULK_BUSY) return;
    const o = opts || {};
    const idSet = new Set(ids || []);
    const refs = (CONFIG && CONFIG.library && CONFIG.library.refs) || [];
    const items = refs.filter((r) => idSet.has(r.id));
    if (!items.length) { toast("没有可移除的参考素材", true); syncRefsBulkUI(); return; }
    if (!o.skipConfirm) {
      const sample = items.slice(0, 4).map((r) => ` · ${r.name}`).join("\n") + (items.length > 4 ? `\n · … 等共 ${items.length} 个` : "");
      const ok = await askConfirm({
        title: o.title || "批量移除参考素材",
        body: `将从素材库移除以下 ${items.length} 个参考素材（只移除登记，不删除原文件）：\n${sample}`,
        okText: `移除 ${items.length} 项`
      });
      if (!ok) return;
    }
    return withAssetBulkLock(async () => {
      const removeIds = new Set(items.map((r) => r.id));
      CONFIG.library.refs = refs.filter((r) => !removeIds.has(r.id));
      items.forEach((r) => ASSET_SEL.refs.delete(r.id));
      await saveConfigNow();
      if (currentPage === "assets" && ASSET_TAB === "refs") renderAssetsRefs();
      else syncRefsBulkUI();
      updateAssetCounts();
      toast(`已移除 ${items.length} 个参考素材（不删除原文件）`);
    });
  }

  async function clearAllRefs() {
    if (ASSET_BULK_BUSY) return;
    const refs = (CONFIG && CONFIG.library && CONFIG.library.refs) || [];
    if (!refs.length) { toast("暂无参考素材可清空", true); syncRefsBulkUI(); return; }
    const n = refs.length;
    const ok = await askConfirm({
      title: "清空参考素材",
      body: `将从素材库移除全部 ${n} 个参考素材登记（只移除登记，不删除原文件），不可撤销。`,
      okText: "清空全部"
    });
    if (!ok) return;
    await removeRefsByIds(refs.map((r) => r.id), { skipConfirm: true });
  }

  async function deletePromptsByIds(ids, opts) {
    if (ASSET_BULK_BUSY) return;
    const o = opts || {};
    const idSet = new Set(ids || []);
    CONFIG.library = CONFIG.library || {};
    if (!Array.isArray(CONFIG.library.prompts)) CONFIG.library.prompts = [];
    const saved = CONFIG.library.prompts || [];
    const items = saved.filter((p) => idSet.has(p.id));
    if (!items.length) { toast("没有可删除的已保存提示词", true); syncPromptsBulkUI(); return; }
    if (!o.skipConfirm) {
      const ok = await askConfirm({
        title: o.title || "批量删除提示词",
        body: `将删除以下 ${items.length} 条已保存的提示词（不影响任务队列与临时记录），不可撤销。`,
        okText: `删除 ${items.length} 条`
      });
      if (!ok) return;
    }
    return withAssetBulkLock(async () => {
      const removeIds = new Set(items.map((p) => p.id));
      CONFIG.library.prompts = saved.filter((p) => !removeIds.has(p.id));
      removeIds.forEach((id) => ASSET_SEL.prompts.delete(id));
      await saveConfigNow();
      if (currentPage === "assets" && ASSET_TAB === "prompts") renderAssetsPrompts();
      else syncPromptsBulkUI();
      updateAssetCounts();
      toast(`已删除 ${items.length} 条已保存提示词`);
    });
  }

  async function clearAllSavedPrompts() {
    if (ASSET_BULK_BUSY) return;
    const saved = (CONFIG && CONFIG.library && CONFIG.library.prompts) || [];
    if (!saved.length) { toast("暂无已保存提示词可清空", true); syncPromptsBulkUI(); return; }
    const n = saved.length;
    const ok = await askConfirm({
      title: "清空已保存提示词",
      body: `将删除全部 ${n} 条已保存提示词（不影响任务队列与临时记录），不可撤销。`,
      okText: "清空全部"
    });
    if (!ok) return;
    await deletePromptsByIds(saved.map((p) => p.id), { skipConfirm: true });
  }

  // ---------- 资产中心：页签 / 计数 ----------
  function updateAssetCounts() {
    const refs = ((CONFIG && CONFIG.library && CONFIG.library.refs) || []).length;
    const prompts = ((CONFIG && CONFIG.library && CONFIG.library.prompts) || []).length;
    const models = (MODEL_DIRS || []).length;
    const recipes = (SKILLS || []).length;
    const set = (id, n) => { const el = $(id); if (el) el.textContent = String(n); };
    set("assetCountWorks", WORKS.length);
    set("assetCountRefs", refs);
    set("assetCountPrompts", prompts + collectTempPrompts().length);
    set("assetCountModels", models + recipes);
    set("ctxCountWorks", WORKS.length);
    set("ctxCountRefs", refs);
    set("ctxCountPrompts", prompts + collectTempPrompts().length);
    set("ctxCountModels", models + recipes);
    set("ctxAssetCountWorks", WORKS.length);
    set("ctxAssetCountRefs", refs);
    set("ctxAssetCountPrompts", prompts + collectTempPrompts().length);
    set("ctxAssetCountModels", models + recipes);
  }

  function setAssetTab(tab, silent) {
    if (!["works", "refs", "prompts", "models"].includes(tab)) tab = "works";
    ASSET_TAB = tab;
    if (CONFIG) { CONFIG.ui.assetTab = tab; if (!silent) scheduleSave(); }
    document.querySelectorAll("#assetTabs .tab").forEach((b) => b.classList.toggle("active", b.dataset.atab === tab));
    const panels = { works: "assetPanelWorks", refs: "assetPanelRefs", prompts: "assetPanelPrompts", models: "assetPanelModels" };
    for (const k of Object.keys(panels)) { const p = $(panels[k]); if (p) p.hidden = k !== tab; }
    document.querySelectorAll("#ctxCol [data-atab-jump]").forEach((b) => b.classList.toggle("active", b.dataset.atabJump === tab));
    if (tab === "works") renderAssetsWorks();
    else if (tab === "refs") renderAssetsRefs();
    else if (tab === "prompts") renderAssetsPrompts();
    else if (tab === "models") renderAssetModels();
  }

  function renderAssetsPage() {
    const tab = ASSET_TAB || (CONFIG && CONFIG.ui && CONFIG.ui.assetTab) || "works";
    setAssetTab(tab, true);
    refreshWorks(true);
    refreshSkills();
    updateAssetCounts();
  }

  // ---------- 资产中心：作品 ----------
  const WORK_PAGE_SIZE = 12;
  let WORK_PAGE = 1;
  function renderAssetsWorks() {
    const grid = $("assetWorksGrid");
    if (!grid) return;
    const q = ($("assetWorkSearch").value || "").trim().toLowerCase();
    const kind = $("assetWorkKind").value || "all";
    const sort = $("assetWorkSort").value || "newest";
    const onlyStar = $("assetWorkStarred").checked;
    let list = WORKS.slice();
    if (kind !== "all") list = list.filter((w) => w.kind === kind);
    if (onlyStar) list = list.filter((w) => isFavorite(w.path));
    if (q) {
      list = list.filter((w) => {
        const req = requestForWork(w) || {};
        return w.name.toLowerCase().includes(q) || w.path.toLowerCase().includes(q) || String(req.prompt || "").toLowerCase().includes(q);
      });
    }
    if (sort === "name") list.sort((a, b) => a.name.localeCompare(b.name, "zh-CN"));
    else list.sort((a, b) => (b.modifiedMs || 0) - (a.modifiedMs || 0));
    ASSET_WORK_VIEW = list;
    const total = list.length;
    const pages = Math.max(1, Math.ceil(total / WORK_PAGE_SIZE));
    if (WORK_PAGE > pages) WORK_PAGE = pages;
    if (WORK_PAGE < 1) WORK_PAGE = 1;
    const start = (WORK_PAGE - 1) * WORK_PAGE_SIZE;
    const pageList = list.slice(start, start + WORK_PAGE_SIZE);
    $("assetWorksEmpty").hidden = total > 0;
    $("assetWorksMeta").textContent = `共 ${total} 个作品` + (WORKS.length !== total ? `（全部 ${WORKS.length}）` : "") + ` · 扫描目录：${workDirs().join(" ; ")}`;
    grid.innerHTML = pageList.map((w, i) => {
      const idx = start + i;
      const req = requestForWork(w) || {};
      const fav = isFavorite(w.path);
      const active = STAGE_WORK && normKey(STAGE_WORK.path) === normKey(w.path);
      const picked = ASSET_SEL.works.has(normKey(w.path));
      const thumb = w.kind === "image"
        ? `<div class="asset-thumb" data-work-act="preview" data-idx="${idx}" title="在舞台预览（图片）"><img data-work-img="${idx}" alt="" style="display:none"><span class="kind-badge">图像</span><button type="button" class="star-btn ${fav ? "on" : ""}" data-work-act="star" data-idx="${idx}" title="收藏">★</button></div>`
        : `<div class="asset-thumb vid" data-work-act="preview" data-idx="${idx}" title="在舞台预览（视频）"><span class="kind-badge">视频</span><svg viewBox="0 0 24 24" width="34" height="34" aria-hidden="true"><polygon points="7 4 20 12 7 20 7 4" fill="currentColor"/></svg><button type="button" class="star-btn ${fav ? "on" : ""}" data-work-act="star" data-idx="${idx}" title="收藏">★</button></div>`;
      const sub = [w.ext ? String(w.ext).toUpperCase() : "", fmtSize(w.sizeBytes), fmtTime(w.modifiedMs)].filter(Boolean).join(" · ");
      const reqLine = [req.task || "", req.modelCls || "", (req.width && req.height) ? `${req.width}×${req.height}` : ""].filter(Boolean).join(" · ");
      const prompt = String(req.prompt || "").trim();
      const canLoad = !!requestForWork(w);
      return `<div class="asset-card ${active ? "is-active" : ""} ${picked ? "is-selected" : ""}" data-idx="${idx}">
        <label class="asset-check" title="选择此作品"><input type="checkbox" data-work-check="${idx}" aria-label="选择作品 ${esc(w.name)}" ${picked ? "checked" : ""}></label>
        ${thumb}
        <div class="asset-card-body">
          <div class="asset-name" title="${esc(w.path)}">${esc(w.name)}</div>
          <div class="asset-sub"><span>${esc(sub)}</span>${reqLine ? `<span>${esc(reqLine)}</span>` : ""}</div>
          ${prompt ? `<div class="asset-prompt" data-i18n-skip title="${esc(prompt)}">${esc(prompt)}</div>` : ""}
          <div class="asset-actions">
            <button type="button" class="mini" data-work-act="preview" data-idx="${idx}">舞台预览</button>
            <button type="button" class="mini" data-work-act="load" data-idx="${idx}" ${canLoad ? "" : 'disabled title="无侧车参数 / 队列记录"'}>载入参数</button>
            <button type="button" class="mini" data-work-act="open" data-idx="${idx}">打开</button>
            <button type="button" class="mini" data-work-act="dir" data-idx="${idx}">目录</button>
            <button type="button" class="mini danger-mini" data-work-act="delete" data-idx="${idx}">删除</button>
          </div>
        </div>
      </div>`;
    }).join("");
    const pager = $("assetWorksPager");
    if (pager) {
      pager.hidden = total <= WORK_PAGE_SIZE;
      if ($("assetWorksPageInfo")) $("assetWorksPageInfo").textContent = `第 ${WORK_PAGE} / ${pages} 页 · 共 ${total} 项`;
      if ($("assetWorksPrev")) $("assetWorksPrev").disabled = WORK_PAGE <= 1;
      if ($("assetWorksNext")) $("assetWorksNext").disabled = WORK_PAGE >= pages;
    }
    syncWorksBulkUI();
    pageList.forEach((w, i) => { if (w.kind === "image") loadThumbInto(document.querySelector(`img[data-work-img="${start + i}"]`), w); });
  }

  // ---------- 资产中心：参考素材 ----------
  function refKindFromPath(path) {
    const ext = (String(path || "").match(/\.([a-z0-9]+)$/i) || ["", ""])[1].toLowerCase();
    if (["png", "jpg", "jpeg", "webp", "bmp", "gif"].includes(ext)) return "image";
    if (["mp4", "mov", "webm", "mkv", "avi"].includes(ext)) return "video";
    if (["wav", "mp3", "flac", "m4a", "ogg"].includes(ext)) return "audio";
    return "other";
  }

  async function addRefAssets(paths) {
    if (!CONFIG) return;
    CONFIG.library = CONFIG.library || {};
    if (!Array.isArray(CONFIG.library.refs)) CONFIG.library.refs = [];
    let added = 0;
    for (const p of (paths || [])) {
      const path = String(p || "").trim();
      if (!path) continue;
      if (CONFIG.library.refs.some((r) => normKey(r.path) === normKey(path))) continue;
      const kind = refKindFromPath(path);
      if (kind === "other") continue;
      CONFIG.library.refs.push({
        id: "ref-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 7),
        name: baseName(path), path, kind, category: "other", note: "", addedAt: Date.now()
      });
      added += 1;
    }
    if (!added) { toast("所选素材已在参考素材库中（仅支持图片 / 视频 / 音频）"); return; }
    await saveConfigNow();
    toast(`已导入 ${added} 个参考素材`);
    renderAssetsRefs();
    updateAssetCounts();
  }

  function renderAssetsRefs() {
    const grid = $("assetRefsGrid");
    if (!grid) return;
    const q = ($("assetRefSearch").value || "").trim().toLowerCase();
    const type = $("assetRefType").value || "all";
    const cat = $("assetRefCategory").value || "all";
    let list = ((CONFIG.library && CONFIG.library.refs) || []).slice();
    if (type !== "all") list = list.filter((r) => r.kind === type);
    if (cat !== "all") list = list.filter((r) => (r.category || "other") === cat);
    if (q) list = list.filter((r) => (r.name + " " + r.path + " " + (r.note || "")).toLowerCase().includes(q));
    ASSET_REF_VIEW = list;
    $("assetRefsEmpty").hidden = list.length > 0;
    $("assetRefsMeta").textContent = `共 ${list.length} 个参考素材` + (((CONFIG.library && CONFIG.library.refs) || []).length !== list.length ? `（全部 ${CONFIG.library.refs.length}）` : "") + " · 只登记绝对路径，不复制文件";
    grid.innerHTML = list.map((r, i) => {
      const thumb = r.kind === "image"
        ? `<div class="asset-thumb" data-ref-img="${i}" title="图片素材"></div>`
        : `<div class="asset-thumb ${r.kind === "video" ? "vid" : ""}"><div class="kind-ico ${r.kind === "audio" ? "im" : ""}">${r.kind === "video" ? "▶ 视频" : (r.kind === "audio" ? "♪ 音频" : String(r.kind || "").toUpperCase())}</div></div>`;
      const catOpts = ["character", "scene", "prop", "other"].map((c) => `<option value="${c}" ${(r.category || "other") === c ? "selected" : ""}>${REF_CAT_LABEL[c]}</option>`).join("");
      const picked = ASSET_SEL.refs.has(r.id);
      return `<div class="asset-card ref-card ${picked ? "is-selected" : ""}" data-ref-id="${esc(r.id)}">
        <label class="asset-check" title="选择此素材"><input type="checkbox" data-ref-check="${esc(r.id)}" aria-label="选择素材 ${esc(r.name)}" ${picked ? "checked" : ""}></label>
        ${thumb}
        <div class="asset-card-body">
          <div class="asset-name" title="${esc(r.path)}">${esc(r.name)}</div>
          <div class="asset-sub"><span>${esc(REF_KIND_LABEL[r.kind] || r.kind)}</span><span>${r.addedAt ? esc(fmtTime(r.addedAt)) : ""}</span></div>
          <select class="ref-cat-select" data-ref-cat="${esc(r.id)}" aria-label="参考素材分类">${catOpts}</select>
          <input class="ref-note-input" type="text" data-ref-note="${esc(r.id)}" value="${esc(r.note || "")}" placeholder="备注（可选）" aria-label="参考素材备注">
          <div class="asset-actions">
            <button type="button" class="mini" data-ref-act="use" data-id="${esc(r.id)}">加入当前生成</button>
            <button type="button" class="mini" data-ref-act="open" data-id="${esc(r.id)}">打开</button>
            <button type="button" class="mini danger-mini" data-ref-act="remove" data-id="${esc(r.id)}">移除</button>
          </div>
        </div>
      </div>`;
    }).join("");
    syncRefsBulkUI();
    list.forEach((r, i) => { if (r.kind === "image") loadThumbInto(document.querySelector(`[data-ref-img="${i}"]`), { path: r.path, ext: (String(r.path).match(/\.([a-z0-9]+)$/i) || ["", ""])[1] }); });
  }

  function addRefToForm(ref) {
    if (!ref) return;
    const task = ($("task").value || "").trim();
    if (ref.kind === "image") {
      if (task === "ref2av") {
        const cur = splitLines($("refImagePaths").value);
        if (!cur.some((c) => normKey(c) === normKey(ref.path))) cur.push(ref.path);
        $("refImagePaths").value = cur.join("\n");
      } else if (["flf2v", "fl2av", "l2av"].includes(task)) {
        if (!$("imagePath").value.trim()) {
          $("imagePath").value = ref.path;
          updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
        } else {
          $("lastFramePath").value = ref.path;
          updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview");
        }
      } else {
        $("imagePath").value = ref.path;
        updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
      }
    } else if (ref.kind === "video") {
      if (task === "ref2av") {
        const cur = splitLines($("refVideoPaths").value);
        if (!cur.some((c) => normKey(c) === normKey(ref.path))) cur.push(ref.path);
        $("refVideoPaths").value = cur.join("\n");
      } else {
        toast("当前任务不支持参考视频：路径已复制，请在 ref2av 任务使用", true);
        copyText(ref.path);
        return;
      }
    } else if (ref.kind === "audio") {
      if (task === "ref2av") {
        const cur = splitLines($("refAudioPaths").value);
        if (!cur.some((c) => normKey(c) === normKey(ref.path))) cur.push(ref.path);
        $("refAudioPaths").value = cur.join("\n");
      } else if (task === "s2v") {
        $("audioPath").value = ref.path;
      } else {
        toast("当前任务不支持音频输入：路径已复制，请在 ref2av / s2v 任务使用", true);
        copyText(ref.path);
        return;
      }
    }
    onFormChanged();
    switchPage("generate");
    toast(`已加入当前生成：${ref.name}`);
  }

  // ---------- 资产中心：提示词 ----------
  function collectTempPrompts() {
    const seen = new Set();
    const out = [];
    const saved = (CONFIG && CONFIG.library && CONFIG.library.prompts) || [];
    const add = (text, title, task, negative, ts) => {
      const t = String(text || "").trim();
      if (!t) return;
      const key = t.slice(0, 120) + "|" + String(task || "");
      if (seen.has(key)) return;
      if (saved.some((p) => String(p.text || "").trim() === t)) return;
      seen.add(key);
      out.push({ id: "temp-" + out.length, title: title || t.replace(/\s+/g, " ").slice(0, 24), text: t, negative: negative || "", task: task || "", createdAt: ts || 0, temp: true });
    };
    ((QUEUE && QUEUE.tasks) || []).forEach((tk) => {
      const s = tk.snapshot || {};
      if (s.prompt) add(s.prompt, "", s.task || "", s.negativePrompt || "", tk.createdAt || 0);
    });
    out.sort((a, b) => (b.createdAt || 0) - (a.createdAt || 0));
    return out;
  }

  function openPromptSaveDialog() {
    const cur = ($("prompt").value || "").trim();
    $("promptSaveText").value = cur;
    $("promptSaveTitle").value = cur ? cur.replace(/\s+/g, " ").slice(0, 24) : "";
    $("promptSaveDialog").showModal();
  }

  async function confirmPromptSave() {
    const text = ($("promptSaveText").value || "").trim();
    if (!text) { toast("提示词内容为空，无法保存", true); return; }
    const title = ($("promptSaveTitle").value || "").trim() || text.replace(/\s+/g, " ").slice(0, 24);
    CONFIG.library = CONFIG.library || {};
    if (!Array.isArray(CONFIG.library.prompts)) CONFIG.library.prompts = [];
    CONFIG.library.prompts.unshift({
      id: "prm-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 6),
      title, text, negative: ($("negativePrompt").value || "").trim(), task: ($("task").value || "").trim(), createdAt: Date.now()
    });
    await saveConfigNow();
    $("promptSaveDialog").close();
    toast("已保存提示词到资产中心「提示词」");
    updateAssetCounts();
    if (currentPage === "assets" && ASSET_TAB === "prompts") renderAssetsPrompts();
  }

  function renderAssetsPrompts() {
    const box = $("assetPromptsList");
    if (!box) return;
    const q = ($("assetPromptSearch").value || "").trim().toLowerCase();
    const scope = $("assetPromptScope").value || "all";
    const saved = ((CONFIG.library && CONFIG.library.prompts) || []).map((p) => Object.assign({ temp: false }, p));
    const temps = collectTempPrompts();
    const all = saved.concat(temps);
    const taskSel = $("assetPromptTask");
    if (taskSel) {
      const curTask = taskSel.value || "all";
      const tasks = Array.from(new Set(all.map((p) => String(p.task || "").trim()).filter(Boolean))).sort();
      taskSel.innerHTML = '<option value="all">全部任务类型</option>' + tasks.map((t) => `<option value="${esc(t)}">${esc(t)}</option>`).join("");
      taskSel.value = (curTask === "all" || tasks.includes(curTask)) ? curTask : "all";
    }
    const taskFilter = taskSel ? taskSel.value : "all";
    let list = scope === "saved" ? saved : scope === "temp" ? temps : all;
    if (taskFilter !== "all") list = list.filter((p) => String(p.task || "").trim() === taskFilter);
    if (q) list = list.filter((p) => (String(p.text) + " " + String(p.title) + " " + String(p.task)).toLowerCase().includes(q));
    PROMPT_VIEW = list;
    $("assetPromptsEmpty").hidden = list.length > 0;
    $("assetPromptsMeta").textContent = `已保存 ${saved.length} 条 · 临时记录 ${temps.length} 条` + (q || taskFilter !== "all" ? ` · 筛选后 ${list.length} 条` : "");
    box.innerHTML = list.map((p) => {
      const picked = !p.temp && ASSET_SEL.prompts.has(p.id);
      const pickSlot = p.temp
        ? '<span class="prompt-check-slot" title="临时记录来自任务队列，清理队列后自动消失">·</span>'
        : `<label class="prompt-check-slot" title="选择此提示词"><input type="checkbox" data-prompt-check="${esc(p.id)}" aria-label="选择提示词 ${esc(p.title || p.text.slice(0, 24))}" ${picked ? "checked" : ""}></label>`;
      return `
      <div class="prompt-card ${picked ? "is-selected" : ""}" data-id="${esc(p.id)}">
        <div class="prompt-card-head">
          ${pickSlot}
          <b>${esc(p.title || "（未命名）")}</b>
          <span class="prompt-tag ${p.temp ? "" : "saved"}">${p.temp ? "临时记录" : "已保存"}</span>
          ${p.task ? `<span class="prompt-tag">${esc(p.task)}</span>` : ""}
          <span class="hint">${p.createdAt ? esc(fmtTime(p.createdAt)) : ""}</span>
        </div>
        <div class="prompt-text" data-i18n-skip>${esc(p.text)}</div>
        <div class="asset-actions">
          <button type="button" class="mini" data-prompt-act="apply" data-id="${esc(p.id)}">填入创作台</button>
          ${p.temp ? "" : `<button type="button" class="mini danger-mini" data-prompt-act="delete" data-id="${esc(p.id)}">删除</button>`}
        </div>
      </div>`;
    }).join("");
    syncPromptsBulkUI();
  }

  function applyPromptEntry(entry) {
    if (!entry) return;
    $("prompt").value = entry.text || "";
    const task = ($("task").value || "").trim();
    if (entry.negative && acceptsNegativePrompt(task, $("modelCls").value)) $("negativePrompt").value = entry.negative;
    switchPage("generate");
    onFormChanged();
    toast("已填入提示词");
  }

  // ---------- 资产中心：模型与配方 ----------
  function renderAssetModels() {
    const mdl = $("assetModelList");
    if (!mdl) return;
    const models = MODEL_DIRS || [];
    mdl.innerHTML = models.length
      ? models.map((m) => `<div class="asset-list-row"><span class="name" title="${esc(m.path)}">${esc(m.name)}</span><span class="meta">${esc(fmtSize(m.sizeBytes))}</span><button type="button" class="mini" data-asset-model-open="${esc(m.path)}">打开</button></div>`).join("")
      : '<div class="hint">尚未扫描到本地模型；到「模型库」设置模型根目录并扫描。</div>';
    const loras = LORA_FILES || [];
    if ($("assetLoraList")) $("assetLoraList").innerHTML = loras.length
      ? loras.slice(0, 80).map((f) => `<div class="asset-list-row"><span class="name" title="${esc(f.path)}">${esc(f.folder ? f.folder + "/" + f.name : f.name)}</span><span class="meta">${esc(fmtSize(f.sizeBytes))}</span></div>`).join("")
      : '<div class="hint">模型根目录下未扫描到 LoRA 文件（.safetensors / .pt / .bin）。</div>';
    const recipes = SKILLS || [];
    if ($("assetRecipeList")) $("assetRecipeList").innerHTML = recipes.length
      ? recipes.map((s, idx) => `<div class="asset-list-row"><span class="name" title="${esc(s.description || "")}">${esc(s.title || s.id)}</span><span class="meta" title="${esc(skillRecipeLine(s.recipe))}">${esc(skillRecipeLine(s.recipe))}</span><button type="button" class="mini" data-asset-recipe-apply="${idx}" ${s.hasRecipe ? "" : "disabled"}>套用</button></div>`).join("")
      : '<div class="hint">暂无技能配方；到「技能」新建或导入。</div>';
    if ($("assetModelStats")) $("assetModelStats").innerHTML = `<span>模型底座 <b>${models.length}</b></span><span>LoRA 文件 <b>${loras.length}</b></span><span>技能 / 配方 <b>${recipes.length}</b></span><span>作品 <b>${WORKS.length}</b></span>`;
  }

  // ---------- 素材库选择弹窗 ----------
  function openAssetPicker(target) {
    const cfg = PICK_TARGETS[target];
    if (!cfg) return;
    PICK_TARGET = target;
    PICK_SELECTED = new Set();
    $("assetPickTitle").textContent = `从素材库选择 · ${cfg.label}`;
    const kindText = cfg.kinds.map((k) => REF_KIND_LABEL[k] || k).join(" / ");
    $("assetPickHint").textContent = cfg.multi
      ? `只显示${kindText}类型素材；可多选，确认后累加写入（自动去重）。`
      : `只显示${kindText}类型素材；单选，确认后替换当前值。`;
    renderAssetPicker();
    $("assetPickDialog").showModal();
  }

  function renderAssetPicker() {
    const cfg = PICK_TARGETS[PICK_TARGET];
    if (!cfg) return;
    const refs = ((CONFIG.library && CONFIG.library.refs) || []).filter((r) => cfg.kinds.includes(r.kind));
    const body = $("assetPickBody");
    if (!refs.length) {
      body.innerHTML = `<div class="asset-pick-empty"><span>参考素材库中没有${cfg.kinds.map((k) => REF_KIND_LABEL[k]).join(" / ")}素材。<br>请先在资产中心导入参考素材。</span><button type="button" class="mini" data-pick-go-import="1">前往导入参考素材</button></div>`;
      $("assetPickConfirm").disabled = true;
      $("assetPickSummary").textContent = "已选 0 项";
      return;
    }
    $("assetPickConfirm").disabled = false;
    body.innerHTML = refs.map((r, i) => {
      const on = PICK_SELECTED.has(r.id);
      const thumb = r.kind === "image"
        ? `<span class="pick-thumb" data-pick-img="${i}">图片</span>`
        : `<span class="pick-thumb">${r.kind === "video" ? "▶ 视频" : "♪ 音频"}</span>`;
      return `<button type="button" class="pick-item ${on ? "selected" : ""}" data-pick-id="${esc(r.id)}" aria-pressed="${on ? "true" : "false"}">${thumb}<span class="pick-name">${esc(r.name)}</span><span class="pick-sub">${esc(REF_CAT_LABEL[r.category] || "其他")} · ${esc(r.path)}</span></button>`;
    }).join("");
    refs.forEach((r, i) => { if (r.kind === "image") loadThumbInto(document.querySelector(`[data-pick-img="${i}"]`), { path: r.path, ext: "image" }); });
    $("assetPickSummary").textContent = `已选 ${PICK_SELECTED.size} 项`;
  }

  function confirmAssetPick() {
    const cfg = PICK_TARGETS[PICK_TARGET];
    if (!cfg) return;
    const picked = ((CONFIG.library && CONFIG.library.refs) || []).filter((r) => PICK_SELECTED.has(r.id));
    if (!picked.length) { toast("请先勾选素材", true); return; }
    const paths = picked.map((r) => r.path);
    if (cfg.multi) {
      const el = $(PICK_TARGET);
      const cur = splitLines(el.value);
      for (const p of paths) if (!cur.some((c) => normKey(c) === normKey(p))) cur.push(p);
      el.value = cur.join("\n");
    } else {
      $(PICK_TARGET).value = paths[0];
      if (PICK_TARGET === "imagePath") updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
      if (PICK_TARGET === "lastFramePath") updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview");
    }
    $("assetPickDialog").close();
    onFormChanged();
    toast(`已从素材库${cfg.multi ? "添加" : "选择"} ${picked.length} 项`);
  }

  function bindEvents() {
    // 标题栏
    $("winMinBtn").addEventListener("click", () => invoke("winMinimize").catch(() => {}));
    $("winMaxBtn").addEventListener("click", toggleMaximize);
    $("winCloseBtn").addEventListener("click", openCloseConfirm);
    $("titleBar").addEventListener("dblclick", (ev) => {
      if (ev.target.closest(".tb-ctl") || ev.target.closest(".tb-version")) return;
      toggleMaximize();
    });
    window.addEventListener("resize", debounce(async () => {
      try { isMaximized = await invoke("winIsMaximized"); updateMaxButton(); } catch (e) {}
      applyTopbarHeight();
    }, 200));
    $("themeSeg").addEventListener("click", (ev) => {
      const btn = ev.target.closest("button[data-theme]");
      if (btn) setTheme(btn.dataset.theme);
    });
    $("tbAppVersion").addEventListener("click", showAbout);
    $("aboutCheckUpdateBtn").addEventListener("click", checkForUpdates);
    $("settingsCheckUpdateBtn").addEventListener("click", checkForUpdates);
    $("aboutInstallUpdateBtn").addEventListener("click", installUpdate);
    $("settingsInstallUpdateBtn").addEventListener("click", installUpdate);

    // 左侧导轨：折叠 / 硬件监控折叠 / 语言向上菜单
    $("railToggleBtn").addEventListener("click", toggleRail);
    $("hwDockToggle").addEventListener("click", toggleHwDock);
    document.addEventListener("visibilitychange", () => { if (!document.hidden) refreshHw(); });
    $("langBtn").addEventListener("click", () => {
      const menu = $("langMenu");
      if (menu && !menu.hidden) closeLangMenu(true);
      else renderLangMenu();
    });
    $("langMenu").addEventListener("click", (ev) => {
      const opt = ev.target.closest(".lang-opt[data-lang]");
      if (opt) setLanguage(opt.dataset.lang);
    });
    $("langMenu").addEventListener("keydown", (ev) => {
      const opts = Array.from($("langMenu").querySelectorAll(".lang-opt"));
      if (!opts.length) return;
      const idx = opts.indexOf(document.activeElement);
      if (ev.key === "ArrowDown") { ev.preventDefault(); opts[(idx + 1 + opts.length) % opts.length].focus(); }
      else if (ev.key === "ArrowUp") { ev.preventDefault(); opts[(idx - 1 + opts.length) % opts.length].focus(); }
      else if (ev.key === "Home") { ev.preventDefault(); opts[0].focus(); }
      else if (ev.key === "End") { ev.preventDefault(); opts[opts.length - 1].focus(); }
      else if (ev.key === "Escape") { ev.preventDefault(); closeLangMenu(true); }
      else if (ev.key === "Enter" || ev.key === " ") {
        const cur = document.activeElement;
        if (cur && cur.dataset && cur.dataset.lang) { ev.preventDefault(); setLanguage(cur.dataset.lang); }
      }
    });
    $("langSelect").addEventListener("change", () => setLanguage($("langSelect").value));
    document.addEventListener("click", (ev) => {
      const pref = $("langPref");
      if (pref && !pref.contains(ev.target)) closeLangMenu(false);
    });

    // 分段控件（role=radiogroup）方向键 / Home / End 键盘支持（UX-COMP-02）
    document.addEventListener("keydown", (ev) => {
      const grp = ev.target && ev.target.closest ? ev.target.closest('[role="radiogroup"]') : null;
      if (!grp) return;
      const btns = Array.from(grp.querySelectorAll('[role="radio"]'));
      if (!btns.length) return;
      const idx = btns.indexOf(ev.target.closest('[role="radio"]'));
      let next = -1;
      if (ev.key === "ArrowRight" || ev.key === "ArrowDown") next = (idx + 1 + btns.length) % btns.length;
      else if (ev.key === "ArrowLeft" || ev.key === "ArrowUp") next = (idx - 1 + btns.length) % btns.length;
      else if (ev.key === "Home") next = 0;
      else if (ev.key === "End") next = btns.length - 1;
      if (next >= 0) {
        ev.preventDefault();
        btns[next].focus();
        btns[next].click();
      }
    });

    // 应用自建确认框 & 关闭确认
    $("confirmCancelBtn").addEventListener("click", () => settleConfirm(false));
    $("confirmOkBtn").addEventListener("click", () => settleConfirm(true));
    $("confirmDialog").addEventListener("click", (ev) => { if (ev.target === $("confirmDialog")) settleConfirm(false); });
    $("confirmDialog").addEventListener("cancel", (ev) => { ev.preventDefault(); settleConfirm(false); });
    $("closeCancelBtn").addEventListener("click", () => { closeConfirmPending = false; $("closeConfirmDialog").close(); });
    $("closeTrayBtn").addEventListener("click", async () => {
      closeConfirmPending = false;
      $("closeConfirmDialog").close();
      await doMinimizeToTray();
    });
    $("closeQuitBtn").addEventListener("click", async () => {
      closeConfirmPending = false;
      $("closeConfirmDialog").close();
      await doQuitApp();
    });
    $("closeConfirmDialog").addEventListener("click", (ev) => {
      if (ev.target === $("closeConfirmDialog")) { closeConfirmPending = false; $("closeConfirmDialog").close(); }
    });
    $("closeConfirmDialog").addEventListener("cancel", () => { closeConfirmPending = false; });

    // 侧栏导航
    $("nav").addEventListener("click", (ev) => {
      const btn = ev.target.closest(".nav-item[data-page]");
      if (btn) switchPage(btn.dataset.page);
    });
    $("helpBtn").addEventListener("click", () => $("helpDialog").showModal());

    // 运行环境卡（位于「环境与设置」页）与左侧可点击状态入口
    $("recheckEnvBtn").addEventListener("click", rescanEnv);
    $("goEngineBtn").addEventListener("click", openSettingsEngine);
    $("sideStatus").addEventListener("click", () => switchPage("settings"));
    $("openEngineFromSettings").addEventListener("click", openSettingsEngine);
    $("openLxDirBtn").addEventListener("click", async () => {
      const dir = CONFIG.env.lightx2vDir || "";
      if (!dir) { toast("尚未设置 LightX2V 项目目录", true); switchPage("settings"); return; }
      try { await invoke("openPath", { path: dir }); } catch (e) { toast(String(e), true); }
    });

    // 任务类型由工作台左侧上下文列 #ctxTasks（或极简导航 #minNav）唯一提供，创作台不再重复任务标签

    // 表单输入
    const formIds = [
      "modelCls", "task", "modelPath", "configJson", "prompt", "negativePrompt",
      "imagePath", "lastFramePath", "audioPath", "outputDir", "outputName",
      "modelVariant", "extraArgs", "width", "height", "numFrames", "seed", "inferSteps",
      "refImagePaths", "refVideoPaths", "refAudioPaths",
      "videoPath", "seconds", "fps", "referenceGroups", "imageQuality", "srRatio"
    ];
    for (const id of formIds) {
      const el = $(id);
      if (!el) continue;
      el.addEventListener("input", () => {
        if (id === "task") {
          syncTaskTab();
          applyTaskVisibility();
          refreshConfigQuick();
        }
        if (id === "modelCls") applyTaskVisibility();
        if (id === "width" || id === "height") syncSizePreset();
        if (id === "numFrames") updateFramesHint();
        onFormChanged();
      });
      el.addEventListener("change", () => {
        if (id === "imagePath") updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
        if (id === "lastFramePath") updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview");
        if (id === "modelCls") {
          applyTaskVisibility();
          // 模型切换时，如果配置是空的或仍是上次自动建议的，则按新模型重新建议配置（不覆盖手工选择 / 技能套用）
          const curCfg = ($("configJson").value || "").trim();
          if (!curCfg || curCfg === LAST_AUTO_CONFIG) {
            const sug = suggestConfig(($("task").value || "").trim(), ($("modelCls").value || "").trim());
            if (sug) { $("configJson").value = sug; LAST_AUTO_CONFIG = sug; }
          }
          refreshConfigQuick();
          onFormChanged();
        }
      });
    }
    // 2.5 提示词：计数 / 双击空白或按钮打开放大编辑对话框
    $("prompt").addEventListener("input", updatePromptCount);
    $("prompt").addEventListener("dblclick", (ev) => {
      if (isPromptBlankDblClick($("prompt"), ev)) {
        ev.preventDefault();
        openPromptExpandDialog();
      }
    });
    updatePromptCount();
    $("expandPromptBtn").addEventListener("click", openPromptExpandDialog);
    $("promptExpandApply").addEventListener("click", applyPromptExpand);
    $("promptExpandArea").addEventListener("input", updatePromptExpandMeta);
    $("promptExpandDialog").addEventListener("keydown", (ev) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key === "Enter") {
        ev.preventDefault();
        ev.stopPropagation();
        applyPromptExpand();
      } else if (ev.key === "Escape") {
        ev.preventDefault();
        const d = $("promptExpandDialog");
        if (d && d.open) d.close("cancel");
      }
    });

    if ($("magiResolution")) $("magiResolution").addEventListener("change", onFormChanged);
    if ($("qwenResolution")) $("qwenResolution").addEventListener("input", onFormChanged);
    if ($("progressiveResolution")) $("progressiveResolution").addEventListener("change", onFormChanged);
    if ($("pickVideoBtn")) $("pickVideoBtn").addEventListener("click", async () => {
      const cur = $("videoPath").value.trim();
      const start = cur ? cur.replace(/[\\/][^\\/]*$/, "") : (CONFIG.env.lightx2vDir || "");
      try {
        const p = await invoke("pickFile", { title: "选择输入视频", start, kind: "video" });
        if (p) { $("videoPath").value = p; onFormChanged(); }
      } catch (e) { toast(String(e), true); }
    });
    if ($("clearVideoBtn")) $("clearVideoBtn").addEventListener("click", () => { $("videoPath").value = ""; onFormChanged(); });
    $("h3Variant").addEventListener("change", () => {
      const v = $("h3Variant").value;
      const curTask = ($("task").value || "").trim();
      if (v === "ref2av" && curTask !== "ref2av") {
        $("modelVariant").value = "ref2av";
        selectTaskTab("ref2av", true);
      } else if (v === "fl2av" && curTask === "ref2av") {
        $("modelVariant").value = "fl2av";
        selectTaskTab("t2av", true);
      } else {
        $("modelVariant").value = v;
        onFormChanged();
      }
    });

    // LoRA 列表
    $("addLoraBtn").addEventListener("click", async () => {
      const start = (CONFIG.env && CONFIG.env.modelsDir) || (CONFIG.env && CONFIG.env.lightx2vDir) || "";
      try {
        const files = await invoke("pickFiles", { title: "选择 LoRA 权重文件（可多选）", start, kind: "lora" });
        (files || []).forEach((p) => addLoraPath(p));
      } catch (e) { toast(String(e), true); }
    });
    $("loraQuick").addEventListener("change", () => {
      const v = $("loraQuick").value;
      $("loraQuick").value = "";
      if (v) { addLoraPath(v); refreshLoraQuick(); }
    });
    $("loraList").addEventListener("input", (ev) => {
      const inp = ev.target.closest("input[data-lora]");
      if (!inp) return;
      const idx = Number(inp.dataset.idx);
      const item = FORM_LORAS[idx];
      if (!item) return;
      if (inp.dataset.lora === "strength") {
        const n = Number(inp.value);
        item.strength = inp.value.trim() === "" || !Number.isFinite(n) ? 1.0 : n;
      } else if (inp.dataset.lora === "alpha") {
        if (inp.value.trim() === "") item.alpha = null;
        else {
          const n = Math.round(Number(inp.value));
          item.alpha = Number.isFinite(n) ? n : null;
        }
      }
      onFormChanged();
    });
    $("loraList").addEventListener("click", (ev) => {
      const btn = ev.target.closest("button[data-lora='remove']");
      if (!btn) return;
      const idx = Number(btn.dataset.idx);
      if (idx >= 0 && idx < FORM_LORAS.length) {
        FORM_LORAS.splice(idx, 1);
        renderLoras();
        refreshLoraQuick();
        onFormChanged();
      }
    });
    $("loraMode").addEventListener("change", onFormChanged);

    // ref2av 参考素材（多选文件 / 清空）
    const refPickers = [
      ["pickRefImagesBtn", "refImagePaths", "添加参考图片（可多选）", "image"],
      ["pickRefVideosBtn", "refVideoPaths", "添加参考视频（可多选）", "video"],
      ["pickRefAudiosBtn", "refAudioPaths", "添加参考音频（可多选）", "audio"]
    ];
    for (const [btnId, taId, title, kind] of refPickers) {
      $(btnId).addEventListener("click", async () => {
        const start = (CONFIG.env && CONFIG.env.lightx2vDir) || "";
        try {
          const files = await invoke("pickFiles", { title, start, kind });
          if (files && files.length) {
            const cur = splitLines($(taId).value);
            for (const f of files) if (!cur.some((c) => c.toLowerCase() === f.toLowerCase())) cur.push(f);
            $(taId).value = cur.join("\n");
            onFormChanged();
          }
        } catch (e) { toast(String(e), true); }
      });
    }
    $("clearRefImagesBtn").addEventListener("click", () => { $("refImagePaths").value = ""; onFormChanged(); });
    $("clearRefVideosBtn").addEventListener("click", () => { $("refVideoPaths").value = ""; onFormChanged(); });
    $("clearRefAudiosBtn").addEventListener("click", () => { $("refAudioPaths").value = ""; onFormChanged(); });
    $("prompt").addEventListener("keydown", (ev) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key === "Enter") {
        ev.preventDefault();
        if (!$("runBtn").disabled) $("runBtn").click();
      }
    });
    $("usePromptEnhancer").addEventListener("change", onFormChanged);
    $("sizePreset").addEventListener("change", () => {
      const v = $("sizePreset").value;
      if (v === "custom") return;
      const parts = v.split(",").map(Number);
      $("width").value = parts[0];
      $("height").value = parts[1];
      onFormChanged();
    });
    for (const id of ["width", "height"]) {
      $(id).addEventListener("blur", () => {
        const step = H3_TASKS.includes(($("task").value || "").trim()) ? 32 : 16;
        let v = Math.round(Number($(id).value) || 0);
        if (v > 0 && v % step !== 0) {
          v = Math.min(4096, Math.max(step, Math.round(v / step) * step));
          $(id).value = v;
          syncSizePreset();
          onFormChanged();
          toast(`宽高已对齐到 ${step} 的倍数`);
        }
      });
    }
    $("ratioRow").addEventListener("click", (ev) => {
      const btn = ev.target.closest(".ratio-btn[data-ratio]");
      if (!btn) return;
      $("aspectRatio").value = btn.dataset.ratio;
      syncRatioButtons();
      onFormChanged();
    });
    $("randSeedBtn").addEventListener("click", () => {
      $("seed").value = Math.floor(Math.random() * 4294967295);
      onFormChanged();
    });

    // 快速选择
    $("configQuick").addEventListener("change", () => {
      const v = $("configQuick").value;
      if (!v) return;
      $("configJson").value = v;
      LAST_AUTO_CONFIG = v;
      onFormChanged();
    });
    $("modelQuick").addEventListener("change", () => {
      const v = $("modelQuick").value;
      if (!v) return;
      $("modelPath").value = v;
      onFormChanged();
    });

    // 生成页选择器
    $("pickModelPathBtn").addEventListener("click", async () => {
      const start = $("modelPath").value.trim() || CONFIG.env.modelsDir || CONFIG.env.lightx2vDir || "";
      try {
        const p = await invoke("pickFolder", { title: "选择模型目录", start });
        if (p) { $("modelPath").value = p; onFormChanged(); }
      } catch (e) { toast(String(e), true); }
    });
    $("pickConfigBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFile", { title: "选择 config_json 配置文件", start: CONFIG.env.lightx2vDir || "", kind: "json" });
        if (p) {
          let v = p;
          const lx = (CONFIG.env.lightx2vDir || "").replace(/[\\/]+$/, "");
          if (lx && p.toLowerCase().startsWith(lx.toLowerCase() + "\\")) {
            v = p.slice(lx.length + 1).replace(/\\/g, "/");
          }
          $("configJson").value = v;
          onFormChanged();
        }
      } catch (e) { toast(String(e), true); }
    });
    $("pickOutputDirBtn").addEventListener("click", async () => {
      const start = $("outputDir").value.trim() || CONFIG.env.outputDir || "";
      try {
        const p = await invoke("pickFolder", { title: "选择输出目录", start });
        if (p) { $("outputDir").value = p; onFormChanged(); }
      } catch (e) { toast(String(e), true); }
    });
    $("pickImageBtn").addEventListener("click", async () => {
      const cur = $("imagePath").value.trim();
      const start = cur ? cur.replace(/[\\/][^\\/]*$/, "") : (CONFIG.env.lightx2vDir || "");
      try {
        const p = await invoke("pickFile", { title: "选择输入图片", start, kind: "image" });
        if (p) { $("imagePath").value = p; onFormChanged(); updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview"); }
      } catch (e) { toast(String(e), true); }
    });
    $("pickLastBtn").addEventListener("click", async () => {
      const cur = $("lastFramePath").value.trim();
      const start = cur ? cur.replace(/[\\/][^\\/]*$/, "") : (CONFIG.env.lightx2vDir || "");
      try {
        const p = await invoke("pickFile", { title: "选择尾帧图片", start, kind: "image" });
        if (p) { $("lastFramePath").value = p; onFormChanged(); updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview"); }
      } catch (e) { toast(String(e), true); }
    });
    $("pickAudioBtn").addEventListener("click", async () => {
      const cur = $("audioPath").value.trim();
      const start = cur ? cur.replace(/[\\/][^\\/]*$/, "") : (CONFIG.env.lightx2vDir || "");
      try {
        const p = await invoke("pickFile", { title: "选择音频文件", start, kind: "audio" });
        if (p) { $("audioPath").value = p; onFormChanged(); }
      } catch (e) { toast(String(e), true); }
    });
    $("clearImageBtn").addEventListener("click", () => { $("imagePath").value = ""; onFormChanged(); updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview"); });
    $("clearLastBtn").addEventListener("click", () => { $("lastFramePath").value = ""; onFormChanged(); updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview"); });
    $("clearAudioBtn").addEventListener("click", () => { $("audioPath").value = ""; onFormChanged(); });

    // 生成 / 队列操作
    $("copyCmdBtn").addEventListener("click", () => copyText($("cmdPreview").textContent));
    $("runBtn").addEventListener("click", () => startGenerate("runBtn"));
    $("minRunBtn").addEventListener("click", () => startGenerate("minRunBtn"));
    $("minStopBtn").addEventListener("click", () => $("stopBtn").click());
    $("enqueueBtn").addEventListener("click", () => withBusy("enqueueBtn", async () => {
      try {
        const task = await invoke("queueEnqueue", { req: currentRequest() });
        toast("已加入队列：" + task.name);
        refreshQueue();
        await saveConfigNow();
      } catch (e) { toast(String(e), true); }
    }));
    $("stopBtn").addEventListener("click", async () => {
      const ok = await askConfirm({ title: "停止当前任务", body: "正在运行的任务会被停止，已完成的部分输出保留。确定停止？", okText: "停止" });
      if (!ok) return;
      try { await invoke("stopRun"); toast("正在停止…"); } catch (e) { toast(String(e), true); }
    });
    $("clearRunLogBtn").addEventListener("click", () => resetBox($("runLog"), ""));
    $("goLogsBtn").addEventListener("click", () => switchPage("logs"));

    // 队列页
    $("queueRefreshBtn").addEventListener("click", refreshQueue);
    $("queueClearBtn").addEventListener("click", async () => {
      const finished = ((QUEUE && QUEUE.tasks) || []).filter((t) => !["queued", "running"].includes(t.status)).length;
      const ok = await askConfirm({
        title: "清理已结束任务",
        body: finished > 0 ? `将清理队列中 ${finished} 条已结束任务记录（不影响已生成的输出文件）。` : "队列中没有已结束的任务记录。",
        okText: "清理"
      });
      if (!ok) return;
      try { const n = await invoke("queueClearFinished"); toast(`已清理 ${n} 条已结束任务`); refreshQueue(); }
      catch (e) { toast(String(e), true); }
    });
    $("queueStopBtn").addEventListener("click", async () => {
      const ok = await askConfirm({ title: "停止当前任务", body: "正在运行的任务会被停止，已完成的部分输出保留。确定停止？", okText: "停止" });
      if (!ok) return;
      try { await invoke("stopRun"); toast("正在停止…"); } catch (e) { toast(String(e), true); }
    });
    $("queueList").addEventListener("click", onQueueActionClick);
    $("minQueueList").addEventListener("click", (ev) => {
      const btn = ev.target.closest("button[data-act]");
      if (btn && btn.dataset.act === "load" && $("minQueueDialog").open) $("minQueueDialog").close();
      onQueueActionClick(ev);
    });

    // --- 极简模式：任务导航 / 新手专业档 / 步骤锚点 / 队列抽屉 / 技能配方 / 极简设置 ---
    $("minNav").addEventListener("click", (ev) => {
      const taskBtn = ev.target.closest("[data-min-task]");
      if (taskBtn) {
        if (currentShell() !== "minimal") return;
        if (currentPage !== "generate") switchPage("generate", true);
        selectTaskTab(taskBtn.dataset.minTask, true);
        if ($("appScroll")) $("appScroll").scrollTop = 0;
        return;
      }
      const btn = ev.target.closest("button");
      if (!btn) return;
      if (btn.id === "minQueueBtn") openMinQueue();
      else if (btn.id === "minSkillsBtn") openMinSkills();
      else if (btn.id === "minHelpBtn") $("helpDialog").showModal();
      else if (btn.id === "minSetupBtn") switchPage("settings");
      else if (btn.id === "minMoreTasksBtn") goWorkbenchPage("generate");
    });
    $("minLevelSeg").addEventListener("click", (ev) => {
      const btn = ev.target.closest("[data-min-level]");
      if (btn) setMinLevel(btn.dataset.minLevel);
    });
    $("minSteps").addEventListener("click", (ev) => {
      const btn = ev.target.closest(".min-step");
      if (!btn) return;
      const idx = Number(btn.dataset.stepIdx);
      const card = minStepCards[idx];
      if (!card) return;
      setMinStepActive(idx);
      card.scrollIntoView({ behavior: "smooth", block: "start" });
    });
    $("appScroll").addEventListener("scroll", onMinScroll, { passive: true });
    $("minEnvPill").addEventListener("click", () => switchPage("settings"));
    $("settingsBackMinBtn").addEventListener("click", () => switchPage("generate"));
    $("minSideWorkbench").addEventListener("click", () => goWorkbenchPage("generate"));
    $("minHelpLink").addEventListener("click", () => $("helpDialog").showModal());
    $("minBlockedSwitchBtn").addEventListener("click", () => selectTaskTab("t2v", true));
    $("minBlockedWorkbenchBtn").addEventListener("click", () => goWorkbenchPage("generate"));
    $("minQueueRefreshBtn").addEventListener("click", async () => { await refreshQueue(); renderMinQueue(); });
    $("minQueueClearBtn").addEventListener("click", () => $("queueClearBtn").click());
    $("minQueueFullBtn").addEventListener("click", () => goWorkbenchPage("queue"));
    $("minSkillList").addEventListener("click", (ev) => {
      const btn = ev.target.closest("[data-min-skill]");
      if (!btn) return;
      const skill = (SKILLS || [])[Number(btn.dataset.minSkill)];
      if ($("minSkillsDialog").open) $("minSkillsDialog").close();
      if (skill) applySkill(skill);
    });
    $("minSkillsFullBtn").addEventListener("click", () => goWorkbenchPage("skills"));
    // 模型库页
    $("modelsRescanBtn").addEventListener("click", async () => { await rescanModels(); toast("模型目录与 Singularity V3 状态已重新检测"); });
    if ($("modelsCatalogRefreshBtn")) {
      $("modelsCatalogRefreshBtn").addEventListener("click", () => { refreshRepositoryCatalog(true); });
    }
    $("modelsOpenDirBtn").addEventListener("click", async () => {
      const dir = CONFIG.env.modelsDir || "";
      if (!dir) { toast("尚未设置模型根目录", true); switchPage("settings"); return; }
      try { await invoke("openPath", { path: dir }); } catch (e) { toast(String(e), true); }
    });
    $("singularityBanner").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("button[data-sing]");
      if (!btn || btn.disabled) return;
      const act = btn.dataset.sing;
      try {
        if (act === "prep") await startSingularityPrep(false);
        else if (act === "force") await startSingularityPrep(true);
        else if (act === "stop") { await invoke("stopRun"); toast("正在停止…"); }
        else if (act === "logs") switchPage("logs");
        else if (act === "settings") switchPage("settings");
        else if (act === "engine") openSettingsEngine();
        else if (act === "open") await openSingularityDir();
        else if (act === "download") await locateSingularityRow();
        else if (act === "base") locateBaseModelRow();
        else if (act === "generate") await goSingularityGenerate();
        else if (act === "recheck") {
          const preset = ((CATALOG_SNAPSHOT && Array.isArray(CATALOG_SNAPSHOT.presets)) ? CATALOG_SNAPSHOT.presets : []).find((p) => p && p.id === "minimax_h3_singularity_v3");
          if (!preset || !preset.cached) await refreshRepositoryCatalog(false);
          await refreshSingularityStatus();
          toast("已重新检测 Singularity V3 状态");
        }
      } catch (e) { toast(String(e), true); }
    });
    $("modelsList").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("button[data-act]");
      if (!btn) return;
      const path = btn.dataset.path;
      if (btn.dataset.act === "use") {
        $("modelPath").value = path;
        $("modelQuick").value = path;
        onFormChanged();
        switchPage("generate");
        toast("已设为 model_path");
      } else if (btn.dataset.act === "open") {
        try { await invoke("openPath", { path }); } catch (e) { toast(String(e), true); }
      }
    });
    if ($("dlConcurrencySel")) {
      $("dlConcurrencySel").addEventListener("change", async () => {
        const v = Math.max(1, Math.min(6, Math.round(Number($("dlConcurrencySel").value) || 3)));
        if (!CONFIG.ui) CONFIG.ui = {};
        CONFIG.ui.dlConcurrency = v;
        DL_CONCURRENCY = v;
        try {
          CONFIG = await invoke("saveConfig", { cfg: CONFIG });
          DL_CONCURRENCY = Math.max(1, Math.min(6, Math.round(Number(CONFIG.ui && CONFIG.ui.dlConcurrency) || v)));
          toast(`已设置同时下载 ${DL_CONCURRENCY} 个模型，排队任务会自动开始`);
        } catch (e) {
          toast("保存并发设置失败：" + String(e), true);
        }
        syncDlConcurrencyUI();
        renderDownloadQueue();
        renderCatalog();
      });
    }
    for (const boxId of ["modelsDownloads", "logsDownloads"]) {
      const box = $(boxId);
      if (!box) continue;
      box.addEventListener("click", async (ev) => {
        const btn = ev.target.closest("button[data-dl-act]");
        if (!btn || btn.disabled) return;
        const act = btn.dataset.dlAct;
        const jobId = btn.dataset.id;
        if (act === "pause") await pauseModelDownload(jobId);
        else if (act === "resume") await resumeModelDownload(jobId);
        else if (act === "remove") await removeModelDownload(jobId);
      });
    }
    $("modelCatalog").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("button[data-cat]");
      if (!btn || btn.disabled) return;
      const cat = btn.dataset.cat;
      if (cat === "pause") { pauseModelDownload(btn.dataset.id); return; }
      const item = MODEL_CATALOG[Number(btn.dataset.idx)];
      if (!item) return;
      if (cat === "copy") copyCatalogCommand(item, btn.dataset.idx);
      else if (cat === "dl") startModelDownload(item, Number(btn.dataset.idx));
      else if (cat === "prep") await startSingularityPrep(false);
      else if (cat === "force") await startSingularityPrep(true);
      else if (cat === "stop") {
        try { await invoke("stopRun"); toast("正在停止…"); } catch (e) { toast(String(e), true); }
      } else if (cat === "generate") {
        await goSingularityGenerate();
      } else if (cat === "base") {
        locateBaseModelRow();
      } else if (cat === "hf") invoke("openUrl", { url: "https://huggingface.co/" + item.hf }).catch((e) => toast(String(e), true));
      else if (cat === "ms") {
        const ms = item.ms === null ? null : (item.ms || item.hf);
        if (ms) invoke("openUrl", { url: "https://modelscope.cn/models/" + ms }).catch((e) => toast(String(e), true));
      }
    });

    // 技能页
    $("skillsRefreshBtn").addEventListener("click", () => refreshSkills(true));
    $("skillsOpenDirBtn").addEventListener("click", async () => {
      try { await invoke("openPath", { path: INFO.skillsDir || joinWin(INFO.dataDir, "skills") }); } catch (e) { toast(String(e), true); }
    });
    $("skillsNewBtn").addEventListener("click", openSkillNewDialog);
    $("skillsInstallUrlBtn").addEventListener("click", openSkillInstallUrlDialog);
    $("skillInstallUrlConfirm").addEventListener("click", () => withBusy("skillInstallUrlConfirm", installSkillFromUrl));
    $("skillInstallUrlInput").addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") { ev.preventDefault(); if (!$("skillInstallUrlConfirm").disabled) $("skillInstallUrlConfirm").click(); }
    });
    $("skillsImportZipBtn").addEventListener("click", async () => {
      try {
        const file = await invoke("pickFile", { title: "选择技能 ZIP 压缩包", start: INFO.skillsDir || "", kind: "zip" });
        if (!file) return;
        const res = await invoke("skillImportZip", { path: file });
        const n = (res.imported || []).length;
        const sk = (res.skipped || []).length;
        toast(`已从 ZIP 安装 ${n} 个技能${sk ? `，跳过 ${sk} 个` : ""}`, n === 0);
        await refreshSkills();
      } catch (e) { toast("ZIP 安装失败：" + String(e), true); }
    });
    $("skillsImportFolderBtn").addEventListener("click", async () => {
      try {
        const dir = await invoke("pickFolder", { title: "选择技能文件夹（含 SKILL.md，或其父目录）", start: INFO.skillsDir || "" });
        if (!dir) return;
        const res = await invoke("skillImportFolder", { path: dir });
        const n = (res.imported || []).length;
        const sk = (res.skipped || []).length;
        toast(`已导入 ${n} 个技能${sk ? `，跳过 ${sk} 个` : ""}`, n === 0);
        await refreshSkills();
      } catch (e) { toast("导入失败：" + String(e), true); }
    });
    $("skillsImportFileBtn").addEventListener("click", async () => {
      try {
        const file = await invoke("pickFile", { title: "选择技能导出文件（.skill.json）", start: INFO.skillsDir || "", kind: "skilljson" });
        if (!file) return;
        const s = await invoke("skillImportFile", { path: file });
        toast(`已导入技能：${s.title || s.id}`);
        await refreshSkills();
      } catch (e) { toast("导入失败：" + String(e), true); }
    });
    $("skillsList").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("button[data-skill]");
      if (!btn || btn.disabled) return;
      const skill = SKILLS[Number(btn.dataset.idx)];
      if (!skill) return;
      const act = btn.dataset.skill;
      if (act === "apply") applySkill(skill);
      else if (act === "view") viewSkill(skill);
      else if (act === "export") exportSkill(skill);
      else if (act === "delete") {
        const ok = await askConfirm({
          title: "删除技能",
          body: `将删除技能「${skill.title || skill.id}」：\n${skill.dir}\n（不可恢复）`,
          okText: "删除"
        });
        if (!ok) return;
        try {
          await invoke("skillDelete", { id: skill.id });
          toast(`已删除技能：${skill.title || skill.id}`);
          await refreshSkills();
        } catch (e) { toast("删除失败：" + String(e), true); }
      }
    });
    $("skillViewApplyBtn").addEventListener("click", () => {
      const skill = SKILLS[SKILL_VIEW_IDX];
      $("skillViewDialog").close();
      if (skill) applySkill(skill);
    });
    $("skillViewExportBtn").addEventListener("click", () => {
      const skill = SKILLS[SKILL_VIEW_IDX];
      if (skill) exportSkill(skill);
    });
    $("skillNewTitle").addEventListener("input", () => {
      if (!$("skillNewId").dataset.touched) $("skillNewId").value = slugifyJs($("skillNewTitle").value);
    });
    $("skillNewId").addEventListener("input", () => { $("skillNewId").dataset.touched = "1"; });
    $("skillNewCreateBtn").addEventListener("click", createSkillFromForm);

    // 引擎与运行环境（位于「环境与设置」页内）
    $("engineRecheckBtn").addEventListener("click", async () => {
      readEngineOptions();
      await rescanEnv();
      refreshEngineStatus(true);
    });
    $("engineOpenRuntimeBtn").addEventListener("click", async () => {
      const dir = (ENGINE_STATUS && ENGINE_STATUS.runtimeDir) || (CONFIG.env && CONFIG.env.runtimeDir) || INFO.dataDir;
      try { await invoke("openPath", { path: dir }); } catch (e) { toast(String(e), true); }
    });
    $("engineOpenLogBtn").addEventListener("click", async () => {
      const logPath = joinWin(INFO.logsDir, "install.log");
      try { await invoke("openPath", { path: logPath }); } catch (e) { toast("尚无安装日志（install.log 会在首次安装后生成）", true); }
    });
    $("engineClearLogBtn").addEventListener("click", () => resetBox($("installLog"), ""));
    $("engineInstallBtn").addEventListener("click", () => withBusy("engineInstallBtn", startEngineInstall));
    $("engineStopBtn").addEventListener("click", async () => {
      try { await invoke("engineInstallStop"); toast("正在停止安装…"); } catch (e) { toast(String(e), true); }
    });
    for (const id of ENG_FORM_IDS) {
      const el = $(id);
      if (!el) continue;
      const handler = () => {
        readEngineOptions();
        updateEngineFormVisibility();
        scheduleSave();
      };
      el.addEventListener("change", handler);
      if (el.tagName === "INPUT" && el.type === "text") el.addEventListener("input", handler);
    }
    $("engDeviceBackend").addEventListener("change", () => { refreshEngineStatus(false); });
    $("engPickEngineDirBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFolder", { title: "选择 LightX2V 引擎安装目录", start: $("engEngineDir").value.trim() || INFO.dataDir });
        if (p) { $("engEngineDir").value = p; readEngineOptions(); scheduleSave(); }
      } catch (e) { toast(String(e), true); }
    });
    $("engPickRuntimeDirBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFolder", { title: "选择运行环境目录（venv / 便携 Python）", start: $("engRuntimeDir").value.trim() || INFO.dataDir });
        if (p) { $("engRuntimeDir").value = p; readEngineOptions(); scheduleSave(); }
      } catch (e) { toast(String(e), true); }
    });
    $("engPickPythonBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFile", { title: "选择基础 Python 解释器（python.exe）", start: $("engBasePython").value.trim() || "", kind: "python" });
        if (p) { $("engBasePython").value = p; readEngineOptions(); scheduleSave(); }
      } catch (e) { toast(String(e), true); }
    });

    // 日志页
    $("logsRefreshBtn").addEventListener("click", refreshLogsPage);
    $("logsOpenDirBtn").addEventListener("click", async () => {
      try { await invoke("openPath", { path: INFO.logsDir }); } catch (e) { toast(String(e), true); }
    });
    $("logsClearBtn").addEventListener("click", async () => {
      const ok = await askConfirm({ title: "清空应用日志", body: "将清空 logs\\app.log 的全部内容（不影响任务日志 run-<任务ID>.log）。", okText: "清空" });
      if (!ok) return;
      try { await invoke("clearAppLog"); toast("应用日志已清空"); refreshLogsPage(); } catch (e) { toast(String(e), true); }
    });

    // 设置页
    $("saveSettingsBtn").addEventListener("click", () => withBusy("saveSettingsBtn", saveSettings));
    $("recheckSettingsBtn").addEventListener("click", rescanEnv);
    $("pickLxDirBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFolder", { title: "选择 LightX2V 项目目录（仓库根目录）", start: $("setLightx2vDir").value.trim() });
        if (p) { $("setLightx2vDir").value = p; }
      } catch (e) { toast(String(e), true); }
    });
    $("pickPythonBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFile", { title: "选择 python.exe", start: $("setPythonExe").value.trim(), kind: "python" });
        if (p) { $("setPythonExe").value = p; }
      } catch (e) { toast(String(e), true); }
    });
    $("pickModelsDirBtn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFolder", { title: "选择模型根目录", start: $("setModelsDir").value.trim() || $("setLightx2vDir").value.trim() });
        if (p) { $("setModelsDir").value = p; }
      } catch (e) { toast(String(e), true); }
    });
    $("pickOutputDir2Btn").addEventListener("click", async () => {
      try {
        const p = await invoke("pickFolder", { title: "选择默认输出目录", start: $("setOutputDir").value.trim() });
        if (p) { $("setOutputDir").value = p; }
      } catch (e) { toast(String(e), true); }
    });
    $("setDeviceBackend").addEventListener("change", () => {
      updateDeviceEnvLabels(true);
    });
    $("setCudaDevices").addEventListener("input", () => {
      const val = $("setCudaDevices").value.trim();
      const sel = $("setCudaSelect");
      sel.value = Array.from(sel.options).some((o) => o.value === val) ? val : "";
    });
    $("setCudaSelect").addEventListener("change", () => {
      if ($("setCudaSelect").value !== "") $("setCudaDevices").value = $("setCudaSelect").value;
    });
    $("openDataDirBtn").addEventListener("click", async () => {
      try { await invoke("openPath", { path: INFO.dataDir }); } catch (e) { toast(String(e), true); }
    });
    $("openConfigBtn").addEventListener("click", async () => {
      await saveConfigNow();
      try { await invoke("openPath", { path: INFO.configPath }); } catch (e) { toast(String(e), true); }
    });
    $("aboutBtn").addEventListener("click", showAbout);

    // 对话框
    document.querySelectorAll("[data-close]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const dlg = $(btn.dataset.close);
        if (dlg && dlg.open) dlg.close();
      });
    });
    document.querySelectorAll("dialog.dialog").forEach((dlg) => {
      dlg.addEventListener("click", (ev) => { if (ev.target === dlg) dlg.close(); });
    });
    // data-url 外链 / 邮件按钮（关于弹窗、设置「支持与打赏」等）：统一走 Rust openUrl
    document.addEventListener("click", (ev) => {
      const btn = ev.target.closest("button[data-url]");
      if (!btn || btn.disabled) return;
      invoke("openUrl", { url: btn.dataset.url }).catch((e) => toast(String(e), true));
    });

    // ---------- 全窗口拖放上传（UX-FLOW-07）：命中 drop 区优先，否则按当前标签解析默认目标 ----------
    const DROP_FIELD_MAP = {
      imageField: "imagePath",
      lastFrameField: "lastFramePath",
      audioField: "audioPath",
      videoPathField: "videoPath",
      refImageField: "refImagePaths",
      refVideoField: "refVideoPaths",
      refAudioField: "refAudioPaths"
    };
    const DROP_LABEL = {
      imagePath: "输入图片",
      lastFramePath: "尾帧图片",
      audioPath: "音频",
      videoPath: "输入视频",
      refImagePaths: "参考图片",
      refVideoPaths: "参考视频",
      refAudioPaths: "参考音频",
      refsImport: "参考素材库"
    };
    const IMG_RE = /\.(png|jpe?g|webp|bmp|gif)$/i;
    const VID_RE = /\.(mp4|mov|webm|mkv|avi)$/i;
    const AUD_RE = /\.(wav|mp3|flac|m4a|ogg)$/i;
    function dropKindOf(p) {
      if (IMG_RE.test(p)) return "image";
      if (VID_RE.test(p)) return "video";
      if (AUD_RE.test(p)) return "audio";
      return "";
    }
    function fieldVisible(id) {
      const el = $(id);
      if (!el) return false;
      const fld = el.closest(".field");
      return !fld || !fld.hidden;
    }
    function resolveDropTarget(files, zoneId) {
      if (zoneId) return { target: zoneId, kind: "zone" };
      const kinds = files.map((f) => dropKindOf(String(f.path || f.name || "")));
      if (kinds.some((k) => !k)) return { error: "不支持的文件类型（仅支持图片 / 视频 / 音频）" };
      const all = kinds.every((k) => k === kinds[0]) ? kinds[0] : "";
      if (!all) return { error: "一次拖入的文件类型不一致，请分类型拖入或使用「添加文件」" };
      // 打开中的模态框：素材库选择弹窗不接收拖放
      if (document.querySelector("dialog[open]")) return { error: "请先关闭当前弹窗再拖入文件" };
      if (currentPage === "assets" && ASSET_TAB === "refs") return { target: "refsImport", kind: all };
      if (currentPage === "generate") {
        const task = ($("task").value || "").trim();
        if (all === "image") {
          if (task === "ref2av" && fieldVisible("refImagePaths")) return { target: "refImagePaths", kind: all };
          if (["flf2v", "flf2av", "l2av"].includes(task) && fieldVisible("imagePath")) {
            if (!$("imagePath").value.trim()) return { target: "imagePath", kind: all };
            if (fieldVisible("lastFramePath")) return { target: "lastFramePath", kind: all };
          }
          if (fieldVisible("imagePath")) return { target: "imagePath", kind: all };
          if (fieldVisible("refImagePaths")) return { target: "refImagePaths", kind: all };
        } else if (all === "video" && fieldVisible("videoPath")) return { target: "videoPath", kind: all };
        else if (all === "video" && fieldVisible("refVideoPaths")) return { target: "refVideoPaths", kind: all };
        else if (all === "audio") {
          if (fieldVisible("audioPath")) return { target: "audioPath", kind: all };
          if (fieldVisible("refAudioPaths")) return { target: "refAudioPaths", kind: all };
        }
      }
      return { error: "当前页面没有可接收该文件的素材槽位；请切到创作台对应任务，或到「资产中心 · 参考素材」导入" };
    }
    async function applyDroppedFiles(files, zoneTarget) {
      const list = Array.from(files || []);
      if (!list.length) return;
      const zoneId = zoneTarget && DROP_FIELD_MAP[zoneTarget] ? DROP_FIELD_MAP[zoneTarget] : (zoneTarget || "");
      const res = resolveDropTarget(list, zoneId);
      if (res.error) { toast(res.error, true); return; }
      const target = res.target;
      const paths = list.map((f) => String(f.path || f.name || "")).filter(Boolean);
      if (!paths.length) { toast("无法读取拖入文件的路径", true); return; }
      if (target === "refsImport") {
        await addRefAssets(paths);
        return;
      }
      const label = DROP_LABEL[target] || target;
      if (target === "imagePath" || target === "lastFramePath" || target === "audioPath") {
        const need = target === "audioPath" ? "audio" : "image";
        if (dropKindOf(paths[0]) !== need) { toast(`「${label}」只接受${need === "audio" ? "音频" : "图片"}文件`, true); return; }
        $(target).value = paths[0];
        if (target === "imagePath") updateImagePreview("imagePath", "imagePreviewWrap", "imagePreview");
        if (target === "lastFramePath") updateImagePreview("lastFramePath", "lastPreviewWrap", "lastPreview");
        onFormChanged();
        toast(`已添加到 ${label}：${baseName(paths[0])}`);
        return;
      }
      const need = target === "refImagePaths" ? "image" : target === "refVideoPaths" ? "video" : "audio";
      const valid = paths.filter((p) => dropKindOf(p) === need);
      if (!valid.length) { toast(`「${label}」只接受${need === "image" ? "图片" : need === "video" ? "视频" : "音频"}文件`, true); return; }
      const el = $(target);
      const cur = splitLines(el.value);
      for (const p of valid) if (!cur.some((c) => normKey(c) === normKey(p))) cur.push(p);
      el.value = cur.join("\n");
      onFormChanged();
      toast(`已添加到 ${label}（${valid.length} 项）${valid.length < paths.length ? `，忽略 ${paths.length - valid.length} 个不匹配文件` : ""}`);
    }
    document.addEventListener("dragover", (ev) => {
      if (ev.dataTransfer && Array.from(ev.dataTransfer.types || []).includes("Files")) {
        ev.preventDefault();
        ev.dataTransfer.dropEffect = "copy";
      }
    });
    document.addEventListener("drop", (ev) => {
      const files = ev.dataTransfer && ev.dataTransfer.files;
      if (!files || !files.length) return;
      ev.preventDefault();
      const zone = ev.target && ev.target.closest ? ev.target.closest("#imageField, #lastFrameField, #audioField, #videoPathField, #refImageField, #refVideoField, #refAudioField") : null;
      applyDroppedFiles(files, zone ? zone.id : "");
    });

    // ---------- 2.0 双模式 / 资产中心 / 舞台 / 素材库 ----------
    $("shellSeg").addEventListener("click", (ev) => {
      const b = ev.target.closest("button[data-shell-btn]");
      if (b) setShellMode(b.dataset.shellBtn);
    });
    // 模式与主题切换唯一入口：左侧导轨偏好区 #shellSeg / #themeSeg（设置页不再重复外观设置）
    // 上下文列（随主标签切换的二级面板）统一事件委托
    $("ctxCol").addEventListener("click", (ev) => {
      const t = ev.target;
      if (!t || !t.closest) return;
      const bTask = t.closest("[data-ctx-task]");
      if (bTask) { switchPage("generate"); selectTaskTab(bTask.dataset.ctxTask, true); return; }
      const bRecipe = t.closest("[data-ctx-recipe]");
      if (bRecipe) { const sk = (SKILLS || []).find((s) => s.id === bRecipe.dataset.ctxRecipe); if (sk) applySkill(sk); return; }
      const bSkill = t.closest("[data-ctx-skill]");
      if (bSkill) { const sk = (SKILLS || [])[Number(bSkill.dataset.ctxSkill)]; if (sk) applySkill(sk); return; }
      if (t.closest("#ctxRecipesAll")) { switchPage("skills"); return; }
      const bTab = t.closest("[data-atab-jump]");
      if (bTab) {
        ASSET_TAB = bTab.dataset.atabJump;
        if (CONFIG) { CONFIG.ui.assetTab = ASSET_TAB; scheduleSave(); }
        switchPage("assets");
        return;
      }
      const bGo = t.closest("[data-goto-page]");
      if (bGo) { switchPage(bGo.dataset.gotoPage); return; }
      const bDl = t.closest("[data-ctx-dlsource]");
      if (bDl) { setDlSource(bDl.dataset.ctxDlsource); return; }
      const bScroll = t.closest("[data-ctx-scroll]");
      if (bScroll) { scrollCtxTarget(bScroll.dataset.ctxScroll); return; }
      const bAct = t.closest("[data-ctx-act]");
      if (bAct) { handleCtxAction(bAct.dataset.ctxAct); return; }
    });

    // 资产中心
    $("assetTabs").addEventListener("click", (ev) => {
      const b = ev.target.closest(".tab[data-atab]");
      if (b) setAssetTab(b.dataset.atab);
    });
    $("assetsBackBtn").addEventListener("click", () => switchPage("generate"));
    $("assetsOpenDirBtn").addEventListener("click", openOutputFolder);
    $("recentOpenDirBtn").addEventListener("click", openOutputFolder);
    $("recentAllBtn").addEventListener("click", () => { ASSET_TAB = "works"; switchPage("assets"); });
    $("assetsRefreshBtn").addEventListener("click", () => withBusy("assetsRefreshBtn", async () => {
      await refreshWorks();
      await refreshSkills();
      renderAssetsPage();
      toast("资产已刷新");
    }));
    $("assetWorksRefresh").addEventListener("click", async () => { await refreshWorks(); renderAssetsWorks(); toast("作品已刷新"); });
    $("assetWorksSelectAll").addEventListener("change", () => {
      const checked = $("assetWorksSelectAll").checked;
      for (const w of ASSET_WORK_VIEW) {
        const k = normKey(w.path);
        if (checked) ASSET_SEL.works.add(k); else ASSET_SEL.works.delete(k);
      }
      renderAssetsWorks();
    });
    $("assetWorksDeleteSel").addEventListener("click", () => deleteWorksByKeys(Array.from(ASSET_SEL.works)));
    $("assetWorksClearAll").addEventListener("click", clearAllWorks);
    $("assetWorksGrid").addEventListener("change", (ev) => {
      const cb = ev.target.closest("input[data-work-check]");
      if (!cb) return;
      const w = ASSET_WORK_VIEW[Number(cb.dataset.workCheck)];
      if (!w) return;
      const k = normKey(w.path);
      if (cb.checked) ASSET_SEL.works.add(k); else ASSET_SEL.works.delete(k);
      const card = cb.closest(".asset-card");
      if (card) card.classList.toggle("is-selected", cb.checked);
      syncWorksBulkUI();
    });
    for (const id of ["assetWorkSearch", "assetWorkKind", "assetWorkSort", "assetWorkStarred"]) {
      $(id).addEventListener("input", () => { WORK_PAGE = 1; renderAssetsWorks(); });
      $(id).addEventListener("change", () => { WORK_PAGE = 1; renderAssetsWorks(); });
    }
    $("assetWorksPrev").addEventListener("click", () => { if (WORK_PAGE > 1) { WORK_PAGE -= 1; renderAssetsWorks(); } });
    $("assetWorksNext").addEventListener("click", () => { WORK_PAGE += 1; renderAssetsWorks(); });
    $("assetWorksGrid").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("[data-work-act]");
      if (!btn) return;
      const w = ASSET_WORK_VIEW[Number(btn.dataset.idx)];
      if (w) await handleWorkAction(btn.dataset.workAct, w);
    });
    $("recentWorks").addEventListener("click", (ev) => {
      const btn = ev.target.closest("[data-recent]");
      if (!btn) return;
      const w = recentList()[Number(btn.dataset.recent)];
      if (w) setStageWork(w);
    });
    $("stageOpenBtn").addEventListener("click", () => {
      if (STAGE_WORK) invoke("openPath", { path: STAGE_WORK.path }).catch((e) => toast(String(e), true));
    });
    $("stageDirBtn").addEventListener("click", () => {
      if (STAGE_WORK) invoke("openPath", { path: STAGE_WORK.path.replace(/[\\/][^\\/]*$/, "") }).catch((e) => toast(String(e), true));
    });

    // 参考素材
    $("assetRefImport").addEventListener("click", async () => {
      try {
        const files = await invoke("pickFiles", { title: "选择参考素材（图片 / 视频 / 音频，可多选）", start: INFO.dataDir || "", kind: "" });
        if (files && files.length) await addRefAssets(files);
      } catch (e) { toast(String(e), true); }
    });
    $("assetRefsSelectAll").addEventListener("change", () => {
      const checked = $("assetRefsSelectAll").checked;
      for (const r of ASSET_REF_VIEW) {
        if (checked) ASSET_SEL.refs.add(r.id); else ASSET_SEL.refs.delete(r.id);
      }
      renderAssetsRefs();
    });
    $("assetRefsDeleteSel").addEventListener("click", () => removeRefsByIds(Array.from(ASSET_SEL.refs)));
    $("assetRefsClearAll").addEventListener("click", clearAllRefs);
    for (const id of ["assetRefSearch", "assetRefType", "assetRefCategory"]) {
      $(id).addEventListener("input", renderAssetsRefs);
      $(id).addEventListener("change", renderAssetsRefs);
    }
    $("assetRefsGrid").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("[data-ref-act]");
      if (!btn) return;
      const ref = ((CONFIG.library && CONFIG.library.refs) || []).find((r) => r.id === btn.dataset.id);
      if (!ref) return;
      const act = btn.dataset.refAct;
      if (act === "use") addRefToForm(ref);
      else if (act === "open") { try { await invoke("openPath", { path: ref.path }); } catch (e) { toast(String(e), true); } }
      else if (act === "remove") {
        const ok = await askConfirm({ title: "移除参考素材", body: `将从素材库移除「${ref.name}」（只移除登记，不删除原文件）。`, okText: "移除" });
        if (!ok) return;
        CONFIG.library.refs = CONFIG.library.refs.filter((r) => r.id !== ref.id);
        await saveConfigNow();
        renderAssetsRefs();
        updateAssetCounts();
        toast("已移除参考素材（不删除原文件）");
      }
    });
    $("assetRefsGrid").addEventListener("change", async (ev) => {
      const pick = ev.target.closest("input[data-ref-check]");
      if (pick) {
        const id = pick.dataset.refCheck;
        if (pick.checked) ASSET_SEL.refs.add(id); else ASSET_SEL.refs.delete(id);
        const card = pick.closest(".asset-card");
        if (card) card.classList.toggle("is-selected", pick.checked);
        syncRefsBulkUI();
        return;
      }
      const sel = ev.target.closest("select[data-ref-cat]");
      if (sel) {
        const ref = ((CONFIG.library && CONFIG.library.refs) || []).find((r) => r.id === sel.dataset.id);
        if (!ref) return;
        ref.category = sel.value;
        await saveConfigNow();
        renderAssetsRefs();
        return;
      }
      const note = ev.target.closest("input[data-ref-note]");
      if (note) {
        const ref = ((CONFIG.library && CONFIG.library.refs) || []).find((r) => r.id === note.dataset.refNote);
        if (!ref) return;
        ref.note = note.value.trim();
        await saveConfigNow();
        toast("已保存参考素材备注");
      }
    });

    // 提示词
    $("savePromptBtn").addEventListener("click", openPromptSaveDialog);
    $("assetPromptsSave").addEventListener("click", openPromptSaveDialog);
    $("openPromptLibBtn").addEventListener("click", () => { ASSET_TAB = "prompts"; switchPage("assets"); });
    $("promptSaveConfirm").addEventListener("click", confirmPromptSave);
    $("assetPromptsRefresh").addEventListener("click", renderAssetsPrompts);
    $("assetPromptsSelectAll").addEventListener("change", () => {
      const checked = $("assetPromptsSelectAll").checked;
      const savedIds = new Set(((CONFIG.library && CONFIG.library.prompts) || []).map((p) => p.id));
      for (const p of PROMPT_VIEW) {
        if (p.temp || !savedIds.has(p.id)) continue;
        if (checked) ASSET_SEL.prompts.add(p.id); else ASSET_SEL.prompts.delete(p.id);
      }
      renderAssetsPrompts();
    });
    $("assetPromptsDeleteSel").addEventListener("click", () => deletePromptsByIds(Array.from(ASSET_SEL.prompts)));
    $("assetPromptsClearAll").addEventListener("click", clearAllSavedPrompts);
    $("assetPromptsList").addEventListener("change", (ev) => {
      const cb = ev.target.closest("input[data-prompt-check]");
      if (!cb) return;
      const id = cb.dataset.promptCheck;
      if (cb.checked) ASSET_SEL.prompts.add(id); else ASSET_SEL.prompts.delete(id);
      const card = cb.closest(".prompt-card");
      if (card) card.classList.toggle("is-selected", cb.checked);
      syncPromptsBulkUI();
    });
    for (const id of ["assetPromptSearch", "assetPromptScope", "assetPromptTask"]) {
      $(id).addEventListener("input", renderAssetsPrompts);
      $(id).addEventListener("change", renderAssetsPrompts);
    }
    $("assetPromptsList").addEventListener("click", async (ev) => {
      const btn = ev.target.closest("[data-prompt-act]");
      if (!btn) return;
      const entry = PROMPT_VIEW.find((p) => p.id === btn.dataset.id);
      if (!entry) return;
      if (btn.dataset.promptAct === "apply") applyPromptEntry(entry);
      else if (btn.dataset.promptAct === "delete" && !entry.temp) {
        const ok = await askConfirm({ title: "删除提示词", body: `将删除已保存的提示词「${entry.title || entry.text.slice(0, 24)}」。`, okText: "删除" });
        if (!ok) return;
        CONFIG.library.prompts = (CONFIG.library.prompts || []).filter((p) => p.id !== entry.id);
        await saveConfigNow();
        renderAssetsPrompts();
        updateAssetCounts();
        toast("已删除提示词");
      }
    });

    // 模型与配方
    $("assetOpenModels").addEventListener("click", () => switchPage("models"));
    $("assetOpenSkills").addEventListener("click", () => switchPage("skills"));
    $("assetModelList").addEventListener("click", (ev) => {
      const b = ev.target.closest("[data-asset-model-open]");
      if (b) invoke("openPath", { path: b.dataset.assetModelOpen }).catch((e) => toast(String(e), true));
    });
    $("assetRecipeList").addEventListener("click", (ev) => {
      const b = ev.target.closest("[data-asset-recipe-apply]");
      if (!b) return;
      const sk = (SKILLS || [])[Number(b.dataset.assetRecipeApply)];
      if (sk) applySkill(sk);
    });

    // 素材库选择
    document.querySelectorAll("[data-assetpick]").forEach((b) => b.addEventListener("click", () => openAssetPicker(b.dataset.assetpick)));
    $("assetPickBody").addEventListener("click", (ev) => {
      if (ev.target.closest("[data-pick-go-import]")) {
        $("assetPickDialog").close();
        ASSET_TAB = "refs";
        if (CONFIG) { CONFIG.ui.assetTab = "refs"; scheduleSave(); }
        switchPage("assets");
        return;
      }
      const item = ev.target.closest(".pick-item[data-pick-id]");
      if (!item) return;
      const id = item.dataset.pickId;
      const cfg = PICK_TARGETS[PICK_TARGET];
      if (!cfg) return;
      if (!cfg.multi) {
        PICK_SELECTED.clear();
        // 单选槽位：只更新选中态，不重建整个网格（UX-FLOW-03）
        $("assetPickBody").querySelectorAll(".pick-item.selected").forEach((el) => {
          el.classList.remove("selected");
          el.setAttribute("aria-pressed", "false");
        });
      }
      if (PICK_SELECTED.has(id)) PICK_SELECTED.delete(id); else PICK_SELECTED.add(id);
      item.classList.toggle("selected", PICK_SELECTED.has(id));
      item.setAttribute("aria-pressed", PICK_SELECTED.has(id) ? "true" : "false");
      $("assetPickSummary").textContent = `已选 ${PICK_SELECTED.size} 项`;
    });
    $("assetPickConfirm").addEventListener("click", confirmAssetPick);
  }

  function applyStaticInfo() {
    document.title = `${INFO.appName} ${INFO.version}`;
    $("tbAppVersion").textContent = INFO.version;
    ["aboutUpdateCurrent", "settingsUpdateCurrent"].forEach((id) => {
      const el = $(id);
      if (el) el.textContent = INFO.version;
    });
    $("dataInfo").innerHTML = [
      kvRow("版本", esc(INFO.version)),
      kvRow("数据目录", `<span class="mono">${esc(INFO.dataDir)}</span>`),
      kvRow("配置文件", `<span class="mono">${esc(INFO.configPath)}</span>`),
      kvRow("队列文件", `<span class="mono">${esc(INFO.queuePath)}</span>`),
      kvRow("技能目录", `<span class="mono">${esc(INFO.skillsDir || "")}</span>`),
      kvRow("日志目录", `<span class="mono">${esc(INFO.logsDir)}</span>`),
      kvRow("输出目录", `<span class="mono">${esc(INFO.outputsDir)}</span>`)
    ].join("");
    $("modelClsList").innerHTML = MODEL_CLASSES.map((c) => `<option value="${esc(c)}"></option>`).join("");
    $("taskList").innerHTML = TASKS.map((c) => `<option value="${esc(c)}"></option>`).join("");
    $("outputDir").placeholder = `留空默认 outputs（${INFO.outputsDir || "outputs"}）`;
    if ($("settingsConfigNote")) $("settingsConfigNote").textContent = `配置保存在 ${baseName(INFO.configPath) || "LightX2V Studio.conf"}：${INFO.configPath}`;
  }

  // ---------------------------- 启动 ----------------------------
  async function setupEvents() {
    await listen("run-log", (ev) => onRunLog(ev.payload));
    await listen("run-state", (ev) => onRunState(ev.payload));
    await listen("prep-progress", (ev) => onPrepProgress(ev.payload));
    await listen("install-log", (ev) => onInstallLog(ev.payload));
    await listen("install-state", (ev) => onInstallState(ev.payload));
    await listen("update-progress", (ev) => onUpdateProgress(ev.payload));
    await listen("queue-updated", (ev) => {
      QUEUE = ev.payload || { tasks: [], current: null, queuedCount: 0, runningCount: 0 };
      renderQueue();
      updateActionState();
    });
    // 2.6.0：下载任务进度 / 状态（后端持久化到 download-tasks.json）；2.9.2：多任务并行 + 排队
    await listen("download-jobs", (ev) => {
      const prev = Array.isArray(DL_JOBS) ? DL_JOBS : [];
      const prevStatus = {};
      for (const j of prev) { if (j && j.id) prevStatus[j.id] = j.status; }
      DL_JOBS = (ev.payload && Array.isArray(ev.payload.jobs)) ? ev.payload.jobs : [];
      let needRescan = false;
      for (const j of DL_JOBS) {
        if (!j || !j.id) continue;
        const before = prevStatus[j.id];
        if (before && before !== j.status) {
          if (j.status === "completed") {
            needRescan = true;
            LAST_RESULT = { text: `✔ 模型下载完成：${j.title || j.repo || "模型"}`, cls: "ok" };
            toast(`模型下载完成：${j.title || j.repo || "模型"}`);
          } else if (j.status === "failed" && before === "running") {
            toast(`下载失败：${j.title || j.repo || "模型"} — ${j.error || "请查看运行日志"}`, true);
          }
        }
      }
      scheduleDownloadUiRender();
      if (needRescan) rescanModels();
    });
    // 关闭确认统一入口：系统 CloseRequested（Alt+F4 / 任务栏关闭）与托盘「退出」都会触发
    await listen("app-close-requested", () => openCloseConfirm());
    // 窗口从托盘恢复时刷新顶栏高度与任务栏进度
    await listen("window-shown", () => {
      applyTopbarHeight();
      LAST_TASKBAR = "";
      syncTaskbarProgress();
    });
  }

  async function boot() {
    const ready = await waitForTauri(6000);
    if (!ready) {
      $("bootStatus").textContent = "未检测到 Tauri 运行时：请通过 LightX2V Studio.exe 启动本界面。";
      return;
    }
    try {
      INFO = await invoke("getAppInfo");
      CONFIG = await invoke("loadConfig");
    } catch (e) {
      $("bootStatus").textContent = "初始化失败：" + String(e);
      return;
    }
    ensureConfigShape();
    syncDlConcurrencyUI();
    applyStaticInfo();
    setUpdateStatus(UPDATE_DEFAULT_STATUS);
    syncUpdateButtons();
    applyTheme(CONFIG.ui.theme);
    applyShell(CONFIG.ui.shellMode || "minimal", true);
    // 导轨折叠：已保存的偏好（localStorage 首帧镜像 → 配置）优先；首次运行在 ≤900px 窗口默认折叠（UX-LAYOUT-02）
    const savedRail = lsGet(LS_KEYS.rail);
    const railInit = savedRail !== null ? savedRail === "1" : (!!CONFIG.ui.railCollapsed || window.innerWidth <= 900);
    applyRail(railInit, { silent: true });
    initHwDock();
    if (!CONFIG.generate.outputDir) CONFIG.generate.outputDir = CONFIG.env.outputDir || INFO.outputsDir;
    applyFormToUI(CONFIG.generate);
    syncSettingsInputs();
    syncEngineForm();
    markDlSource();
    // 语言：动态语言列表 + 外挂 .json.br / .json 语言包（首屏前应用，避免闪中文）
    await initI18n();

    // 先注册事件监听，再展示界面
    await setupEvents();
    $("shell").hidden = false;
    $("bootStatus").hidden = true;
    applyTopbarHeight();
    bindEvents();
    await loadRepositoryCatalogCache();
    // 每次启动在线拉取仓库模型清单与预设（GitHub 优先，CNB 托底），不阻塞首屏，也不等后续环境扫描。
    refreshRepositoryCatalog(false).catch((e) => console.warn("catalog sync failed", e));
    startHwWatch();
    try { isMaximized = await invoke("winIsMaximized"); updateMaxButton(); } catch (e) {}

    currentPage = normalizePage(CONFIG.ui.page || "generate");
    // 极简模式只有创作台与完整环境与设置两个页面：其他历史页面在启动时回到创作台
    if (currentShell() === "minimal" && currentPage !== "generate" && currentPage !== "settings") currentPage = "generate";
    switchPage(currentPage, true);
    await rescanEnv();
    await refreshQueue();
    await refreshSkills();
    await restoreRunState();
    await refreshDownloadJobs();
    refreshDiskFree();
    await refreshWorks(true);
    refreshInstallState();
    updateActionState();
    schedulePreview();
    window.I18n.refresh();
  }

  if (document.readyState === "loading") {
    window.addEventListener("DOMContentLoaded", boot);
  } else {
    boot();
  }
})();