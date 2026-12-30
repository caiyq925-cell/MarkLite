<script lang="ts">
  import { onDestroy, onMount, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { getVersion } from "@tauri-apps/api/app";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import type { AppConfig, DocumentTab, Heading, ReadFileResult, RecentEntry } from "./lib/types";
  import type { AsideSpan } from "./lib/cm/types";
  import { pushRecent, timeAgo } from "./lib/recents";
  import { attachPreviewLinks } from "./lib/preview-links";
  import { attachCodeCopy } from "./lib/code-copy";
  import { attachTableTools, copyTable } from "./lib/table-tools";
  import { createEditor, type EditorHandle } from "./lib/editor";
  import { extractHeadings } from "./lib/toc";
  import { renderPreview } from "./lib/preview";
  import { scanAsides } from "./lib/cm/aside-mark";
  import { THEMES, ACCENTS, effectiveTheme, isDarkTheme, isTheme, accentForeground } from "./lib/theme";
  import appIconUrl from "./assets/app-icon.png";
  import FeishuPanel from "./lib/feishu/FeishuPanel.svelte";

  let tabs = $state<DocumentTab[]>([]);
  let activeId = $state<string | null>(null);
  let tocOpen = $state(false);
  let activeHeadingId = $state<string | null>(null);
  let tocPos = $state({ x: 8, y: 40 });
  let railRight = $state(24);
  let blockRemote = $state(false);
  let entityIntensity = $state<"aggressive" | "conservative">("aggressive");
  let entityBlacklist = $state<string[]>([]);
  let theme = $state("light");
  let followSystem = $state(true);
  let accent = $state<string | null>(null);
  let recents = $state<RecentEntry[]>([]);
  let systemDark = $state(
    typeof window !== "undefined" && window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  let errorText = $state<string | null>(null);
  // 应用版本号由 tauri.conf.json 决定，运行时读取，避免硬编码版本号发版后忘记同步
  let appVersion = $state("");
  let asidePanelOpen = $state(false);
  let asideEditId = $state<string | null>(null);
  let prompt = $state<null | {
    title: string;
    body: string;
    actions: { label: string; kind?: "primary" | "danger"; run: () => void | Promise<void> }[];
  }>(null);
  let previewHtml = $state("");
  let headings = $state<Heading[]>([]);
  let encodingHint = $state("");
  let previewHost: HTMLDivElement | undefined = $state();
  let editorHost: HTMLDivElement | undefined = $state();
  let editor: EditorHandle | null = null;
  let boundId: string | null = null;
  let previewedId: string | null = null;
  // 预览查找
  let previewFindOpen = $state(false);
  let previewFindQuery = $state("");
  let previewFindIndex = $state(-1);
  let previewFindCount = $state(0);
  let previewFindInputEl: HTMLInputElement | undefined = $state();
  let previewFindRaf = 0;
  let tocRailEl: HTMLDivElement | undefined = $state();
  let tocPanelEl: HTMLDivElement | undefined = $state();
  // 大纲侧栏：固定显示在预览区右侧，由圆点条顶部的按钮开合；不写入配置，每次启动默认收起
  let outlineOpen = $state(false);
  let outlineEl: HTMLElement | undefined = $state();
  let tocCloseTimer = 0;
  let dragging = false;
  let splitRatio = $state(0.5);
  let sourceVisible = $state(false);
  // 图表放大弹层
  let zoomOpen = $state(false);
  let zoomSvg = $state("");
  let zoomScale = $state(1);
  let zoomTitle = $state("");
  let panning = false;
  let panStart = { x: 0, y: 0 };
  // panOffset 参与 transform 渲染，必须是响应式状态，否则拖拽不会更新视图
  let panOffset = $state({ x: 0, y: 0 });
  let scrollUnlisten: (() => void) | null = null;
  let previewScrollUnlisten: (() => void) | null = null;
  let syncing = false;
  let syncTimer = 0;
  let unlistenDrag: UnlistenFn | undefined;
  let debounceHandle = 0;
  let unlistenOpen: UnlistenFn | undefined;
  let unlistenClose: UnlistenFn | undefined;
  let unlistenResized: UnlistenFn | undefined;
  let unlistenSystemTheme: (() => void) | null = null;
  let unlistenFileChanged: UnlistenFn | undefined;
  let maximized = $state(false);
  let feishuOpen = $state(false);

  function destroyEditor() {
    scrollUnlisten?.();
    scrollUnlisten = null;
    previewScrollUnlisten?.();
    previewScrollUnlisten = null;
    editor?.destroy();
    editor = null;
  }

  const active = $derived(tabs.find((t) => t.id === activeId) ?? null);
  const resolvedTheme = $derived(effectiveTheme(theme, followSystem, systemDark));
  const dark = $derived(isDarkTheme(resolvedTheme));
  const activeAsides = $derived(
    active && active.text.length < 200_000 ? scanAsides(active.text) : [],
  );

  // 应用主题与强调色到 <html>
  $effect(() => {
    const root = document.documentElement;
    root.dataset.theme = resolvedTheme;
    if (accent) {
      root.style.setProperty("--accent", accent);
      root.style.setProperty("--accent-fg", accentForeground(accent));
    } else {
      root.style.removeProperty("--accent");
      root.style.removeProperty("--accent-fg");
    }
  });

  function id(): string {
    return crypto.randomUUID();
  }

  function titleOf(path: string): string {
    return path.split(/[/\\]/).pop() || path;
  }

  function parentDir(path: string): string {
    const i = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
    return i >= 0 ? path.slice(0, i) : path;
  }

  function ellipsisPath(path: string): string {
    if (path.length <= 64) return path;
    return `${path.slice(0, 20)}…${path.slice(-36)}`;
  }

  async function setTitle() {
    const win = getCurrentWindow();
    if (!active) {
      await win.setTitle("MarkLite");
      return;
    }
    const star = active.dirty ? "*" : "";
    await win.setTitle(`MarkLite — ${star}${active.title}`);
  }

  async function persistConfig() {
    const win = getCurrentWindow();
    const pos = await win.outerPosition();
    const size = await win.innerSize();
    const maximized = await win.isMaximized();
    const cfg: AppConfig = {
      window: { x: pos.x, y: pos.y, w: size.width, h: size.height, maximized },
      splitRatio: 0.5,
      blockRemoteImages: blockRemote,
      entityIntensity,
      entityBlacklist,
      theme,
      followSystem,
      accent,
      recentFiles: recents,
    };
    await invoke("set_config", { config: cfg });
  }

  async function loadConfig() {
    try {
      const cfg = await invoke<AppConfig>("get_config");
      blockRemote = cfg.blockRemoteImages ?? false;
      entityIntensity = cfg.entityIntensity ?? "aggressive";
      entityBlacklist = cfg.entityBlacklist ?? [];
      theme = isTheme(cfg.theme) ? cfg.theme : "light";
      followSystem = cfg.followSystem ?? true;
      accent = cfg.accent ?? null;
      recents = cfg.recentFiles ?? [];
    } catch {
      /* keep defaults */
    }
  }

  function rememberRecent(path: string) {
    recents = pushRecent(recents, path);
    void persistConfig();
  }

  function clearRecentList() {
    recents = [];
    void persistConfig();
  }

  // 自身保存后短时间内的文件事件视为自己触发的，不提示
  let lastSelfSave = 0;
  const SELF_SAVE_WINDOW = 1500;

  function watchActiveFile(path: string) {
    if (!path) return;
    void invoke("watch_file", { path }).catch((e) => {
      console.warn("watch_file failed:", path, e);
    });
  }

  // 外部文件修改监听：文件变化时弹提示，用户确认后重新加载
  function onFileChanged(ev: { payload: string }) {
    const changedPath = ev.payload;
    if (!active) return;
    // 自己保存刚触发的文件事件不提示
    if (Date.now() - lastSelfSave < SELF_SAVE_WINDOW) return;
    // 规范化路径后比较（处理大小写、斜杠、尾部分隔符等差异）
    const normalize = (p: string) => p.toLowerCase().replace(/\\/g, "/").replace(/\/+$/, "");
    // 事件路径可能是临时文件名（如 note.md.tmp123），取文件名做前缀匹配
    const base = normalize(active.path).split("/").pop() ?? "";
    const evBase = normalize(changedPath).split("/").pop() ?? "";
    if (normalize(active.path) !== normalize(changedPath) && !evBase.startsWith(base + ".") && evBase !== base) {
      return;
    }
    // 已有未保存修改时仍提示，但强调重新加载会丢失本地改动
    const dirty = active.dirty;
    prompt = {
      title: "文件已更新",
      body: dirty
        ? `${titleOf(active.path)} 已被外部修改。当前有未保存的改动，重新加载将丢失这些改动，是否继续？`
        : `${titleOf(active.path)} 已被外部修改，是否重新加载？`,
      actions: [
        {
          label: dirty ? "重新加载（丢弃本地改动）" : "重新加载",
          kind: "primary",
          run: async () => {
            prompt = null;
            await openPath(active.path, true);
          },
        },
        { label: "忽略", run: () => { prompt = null; } },
      ],
    };
  }

  async function openPath(path: string, force = false) {
    const canonHint = path;
    const existing = tabs.find((t) => t.path === canonHint || t.path.toLowerCase() === path.toLowerCase());
    if (existing && !force) {
      activeId = existing.id;
      return;
    }
    try {
      const result = await invoke<ReadFileResult>("read_file", { path, force });
      const found = tabs.find((t) => t.path === result.path);
      if (found) {
        // force=true 时是外部修改后重新加载：用新内容覆盖当前标签，重置 dirty 状态
        if (force) {
          tabs = tabs.map((t) =>
            t.id === found.id
              ? {
                  ...t,
                  text: result.text,
                  lastSavedText: result.text,
                  encoding: result.encoding,
                  bom: result.bom,
                  newline: result.newline,
                  dirty: false,
                  size: result.size,
                }
              : t,
          );
          void refreshPreview();
        }
        activeId = found.id;
        return;
      }
      const tab: DocumentTab = {
        id: id(),
        path: result.path,
        title: titleOf(result.path),
        text: result.text,
        lastSavedText: result.text,
        encoding: result.encoding,
        bom: result.bom,
        newline: result.newline,
        dirty: false,
        size: result.size,
        readonlyPlain: force && result.size > 10 * 1024 * 1024,
      };
      tabs = [...tabs, tab];
      activeId = tab.id;
      encodingHint =
        result.encoding === "gbk" ? "已按 GBK 打开，保存将写 UTF-8" : result.bom ? "UTF-8 BOM" : "UTF-8";
      await invoke("set_asset_root", { dir: parentDir(result.path) });
      rememberRecent(result.path);
      watchActiveFile(result.path);
    } catch (e) {
      const msg = String(e);
      if (msg.includes("文件过大") || msg.toLowerCase().includes("file too large")) {
        prompt = {
          title: "文件过大",
          body: `${titleOf(path)} 超过 10 MiB。是否仍以纯文本只读方式打开？`,
          actions: [
            { label: "取消", run: () => { prompt = null; } },
            {
              label: "只读打开",
              kind: "primary",
              run: async () => {
                prompt = null;
                await openPath(path, true);
              },
            },
          ],
        };
        return;
      }
      errorText = msg;
    }
  }

  async function chooseOpen() {
    try {
      const paths = await invoke<string[]>("pick_open");
      for (const p of paths) await openPath(p);
    } catch (e) {
      errorText = String(e);
    }
  }

  async function saveActive(saveAs = false) {
    if (!active) return;
    let path = active.path;
    if (saveAs) {
      const picked = await invoke<string | null>("pick_save", { defaultPath: active.title });
      if (!picked) return;
      path = picked;
    }
    try {
      await invoke("write_file", {
        path,
        text: active.text,
        bom: active.bom,
        newline: active.newline,
      });
      tabs = tabs.map((t) =>
        t.id === active.id
          ? {
              ...t,
              path,
              title: titleOf(path),
              lastSavedText: t.text,
              dirty: false,
              encoding: "utf-8",
            }
          : t,
      );
      encodingHint = active.bom ? "UTF-8 BOM" : "UTF-8";
      await invoke("set_asset_root", { dir: parentDir(path) });
      if (saveAs) rememberRecent(path);
      // 记录自己保存时间，避免文件事件回环提示"文件被外部修改"
      lastSelfSave = Date.now();
      // 另存为后路径可能变化，重新监听新文件
      watchActiveFile(path);
    } catch (e) {
      errorText = String(e);
    }
  }

  function requestClose(tab: DocumentTab) {
    if (!tab.dirty) {
      closeTab(tab.id);
      return;
    }
    prompt = {
      title: "未保存的更改",
      body: `${tab.title} 有未保存的更改，是否保存？`,
      actions: [
        {
          label: "取消",
          run: () => {
            prompt = null;
          },
        },
        {
          label: "不保存",
          kind: "danger",
          run: () => {
            prompt = null;
            closeTab(tab.id);
          },
        },
        {
          label: "保存",
          kind: "primary",
          run: async () => {
            prompt = null;
            activeId = tab.id;
            await saveActive(false);
            const latest = tabs.find((t) => t.id === tab.id);
            if (latest && !latest.dirty) closeTab(tab.id);
          },
        },
      ],
    };
  }

  function closeTab(tid: string) {
    const idx = tabs.findIndex((t) => t.id === tid);
    const nextTab = tabs[idx + 1];
    const prevTab = tabs[idx - 1];
    tabs = tabs.filter((t) => t.id !== tid);
    if (activeId === tid) {
      activeId = nextTab?.id ?? prevTab?.id ?? null;
    }
  }

  // 「+」回到首页：已打开的标签保留在 tab 栏（含未保存状态），仅取消激活显示首页
  function goHome() {
    activeId = null;
  }

  async function closeWindowFlow(): Promise<boolean> {
    while (tabs.some((t) => t.dirty)) {
      const dirty = tabs.find((t) => t.dirty)!;
      const ok = await new Promise<boolean>((resolve) => {
        prompt = {
          title: "未保存的更改",
          body: `${dirty.title} 有未保存的更改，是否保存？`,
          actions: [
            {
              label: "取消",
              run: () => {
                prompt = null;
                resolve(false);
              },
            },
            {
              label: "不保存",
              kind: "danger",
              run: () => {
                prompt = null;
                closeTab(dirty.id);
                resolve(true);
              },
            },
            {
              label: "保存",
              kind: "primary",
              run: async () => {
                prompt = null;
                activeId = dirty.id;
                await saveActive(false);
                const latest = tabs.find((t) => t.id === dirty.id);
                if (latest && !latest.dirty) closeTab(dirty.id);
                resolve(!(latest && latest.dirty));
              },
            },
          ],
        };
      });
      if (!ok) return false;
    }
    return true;
  }

  function onText(text: string) {
    if (!active) return;
    tabs = tabs.map((t) =>
      t.id === active.id ? { ...t, text, dirty: text !== t.lastSavedText } : t,
    );
    // 大文件拉长防抖，避免 markdown-it 渲染频繁阻塞主线程
    const delay = text.length > 200_000 ? 800 : 300;
    window.clearTimeout(debounceHandle);
    debounceHandle = window.setTimeout(() => refreshPreview(), delay);
  }

  async function refreshPreview() {
    if (!active) {
      previewHtml = "";
      return;
    }
    if (active.readonlyPlain) {
      previewHtml = `<pre>${active.text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")}</pre>`;
      return;
    }
    try {
      previewHtml = await renderPreview(active.text, {
        docDir: parentDir(active.path),
        blockRemote,
        dark,
      });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      const esc = msg.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
      previewHtml = `<pre class="math-error">预览渲染失败：${esc}</pre>`;
    }
  }

  function jumpHeading(h: Heading) {
    activeHeadingId = h.id;
    lockSync();
    editor?.scrollToLine(h.sourceLine + 1);
    scrollPreviewToHeading(h);
  }

  // ── 预览查找 ─────────────────────────────────────────────────────────
  const PREVIEW_FIND_MARK = "ml-find-hit";
  const PREVIEW_FIND_ACTIVE = "ml-find-current";

  function openPreviewFind() {
    previewFindOpen = true;
    previewFindQuery = "";
    previewFindIndex = -1;
    previewFindCount = 0;
    // 等一帧让输入框渲染后聚焦
    requestAnimationFrame(() => previewFindInputEl?.focus());
  }

  function closePreviewFind() {
    previewFindOpen = false;
    previewFindQuery = "";
    previewFindIndex = -1;
    previewFindCount = 0;
    clearPreviewFindMarks();
  }

  // 清除全部高亮标记
  function clearPreviewFindMarks() {
    const host = getPreviewHost();
    if (!host) return;
    const marks = host.querySelectorAll(`.${PREVIEW_FIND_MARK}`);
    marks.forEach((m) => {
      const parent = m.parentNode;
      if (!parent) return;
      parent.replaceChild(document.createTextNode(m.textContent ?? ""), m);
      parent.normalize();
    });
  }

  // 用 TreeWalker 遍历文本节点做大小写不敏感匹配，<mark> 包裹
  function runPreviewFind(query: string) {
    const host = getPreviewHost();
    if (!host) {
      previewFindCount = 0;
      previewFindIndex = -1;
      return;
    }
    clearPreviewFindMarks();
    const q = query.trim();
    if (!q) {
      previewFindCount = 0;
      previewFindIndex = -1;
      return;
    }
    const lower = q.toLowerCase();
    const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        // 跳过已被清空的空白节点和脚本/样式
        if (!node.nodeValue || !node.nodeValue.trim()) return NodeFilter.FILTER_REJECT;
        if ((node.parentElement?.closest("script,style")) != null) return NodeFilter.FILTER_REJECT;
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    let count = 0;
    let firstFound = false;
    const textNodes: Text[] = [];
    while (walker.nextNode()) textNodes.push(walker.currentNode as Text);
    for (const node of textNodes) {
      const text = node.nodeValue ?? "";
      let idx = text.toLowerCase().indexOf(lower);
      if (idx === -1) continue;
      firstFound = true;
      const frag = document.createDocumentFragment();
      let pos = 0;
      while (idx !== -1) {
        if (idx > pos) frag.appendChild(document.createTextNode(text.slice(pos, idx)));
        const mark = document.createElement("mark");
        mark.className = PREVIEW_FIND_MARK;
        mark.textContent = text.slice(idx, idx + q.length);
        frag.appendChild(mark);
        pos = idx + q.length;
        idx = text.toLowerCase().indexOf(lower, pos);
        count++;
      }
      if (pos < text.length) frag.appendChild(document.createTextNode(text.slice(pos)));
      node.parentNode?.replaceChild(frag, node);
    }
    previewFindCount = count;
    previewFindIndex = firstFound && count > 0 ? 0 : -1;
    markCurrentPreviewFind(previewFindIndex);
  }

  // 高亮当前匹配项并滚动到可视区域（手动计算 scrollTop，规避 WebView2 嵌套滚动容器中
  // scrollIntoView 静默失效的问题）
  // index 显式传入，避免函数内部隐式读取 $state(previewFindIndex)——
  // 若在 $effect 中被调用，隐式读取会把 previewFindIndex 变成 effect 的依赖。
  function markCurrentPreviewFind(index: number) {
    const host = getPreviewHost();
    if (!host) return;
    const marks = host.querySelectorAll(`.${PREVIEW_FIND_MARK}`);
    marks.forEach((m, i) => {
      m.classList.toggle(PREVIEW_FIND_ACTIVE, i === index);
    });
    const current = marks[index] as HTMLElement | undefined;
    if (!current) return;
    const hostRect = host.getBoundingClientRect();
    const elRect = current.getBoundingClientRect();
    // 让当前匹配项滚动到可视区垂直居中附近
    const target = host.scrollTop + (elRect.top - hostRect.top) - host.clientHeight / 2 + elRect.height / 2;
    host.scrollTop = Math.max(0, target);
  }

  // 输入变化时重置到第一个匹配
  // 注意：不能依赖 bind:value 的 previewFindQuery（Svelte5 中 oninput 触发时可能还是旧值），
  // 必须从 event.target 直接取最新输入
  function onPreviewFindInput(e: Event) {
    const input = e.target as HTMLInputElement;
    previewFindQuery = input.value;
    // 用 rAF 延迟到当前帧渲染完成后再执行查找，避免与 $effect 的 innerHTML 重置竞争
    cancelAnimationFrame(previewFindRaf);
    previewFindRaf = requestAnimationFrame(() => {
      runPreviewFind(input.value);
    });
  }

  // 上/下一个匹配
  function stepPreviewFind(dir: 1 | -1) {
    if (!previewFindCount) return;
    previewFindIndex = (previewFindIndex + dir + previewFindCount) % previewFindCount;
    markCurrentPreviewFind(previewFindIndex);
  }

  function onPreviewFindKeydown(e: KeyboardEvent) {
    if (e.key === "Enter") {
      e.preventDefault();
      stepPreviewFind(e.shiftKey ? -1 : 1);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      stepPreviewFind(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      stepPreviewFind(-1);
    } else if (e.key === "Escape") {
      e.preventDefault();
      closePreviewFind();
    }
  }

  // 同步锁：主动滚动后短暂锁定，避免两个方向的 scroll 事件互相触发（回声）
  function lockSync() {
    syncing = true;
    window.clearTimeout(syncTimer);
    syncTimer = window.setTimeout(() => {
      syncing = false;
    }, 160);
  }

  function getPreviewHost(): HTMLElement | null {
    return document.getElementById("pane-preview")?.querySelector<HTMLElement>(".preview-host") ?? null;
  }

  // 按 id 在预览内容里找元素：id 可能含空格、点号等 CSS 选择器特殊字符，用属性比较而非选择器。
  // 精确匹配优先，找不到时退化为大小写不敏感匹配（#My-Section 对应 id=my-section）
  function findPreviewElementById(id: string): HTMLElement | null {
    const host = getPreviewHost();
    if (!host) return null;
    const scope = host.querySelector<HTMLElement>(".preview-content") ?? host;
    const lower = id.toLowerCase();
    let ciMatch: HTMLElement | null = null;
    for (const el of scope.querySelectorAll<HTMLElement>("[id]")) {
      if (el.id === id) return el;
      if (!ciMatch && el.id.toLowerCase() === lower) ciMatch = el;
    }
    return ciMatch;
  }

  // 滚动预览到指定元素（直接设置 scrollTop，避免 scrollIntoView 在嵌套滚动容器中失效）
  function scrollPreviewToElement(el: HTMLElement) {
    const host = getPreviewHost();
    if (!host) return;
    const target = el.getBoundingClientRect().top - host.getBoundingClientRect().top + host.scrollTop;
    host.scrollTop = target;
    // 兜底：若 scrollTop 赋值未生效（某些 WebView2 嵌套滚动场景），改用 scrollIntoView
    if (Math.abs(host.scrollTop - target) > 2) {
      el.scrollIntoView({ block: "start", behavior: "auto" });
    }
  }

  function scrollPreviewToHeading(h: Heading) {
    const el = findPreviewElementById(h.id);
    if (!el) return;
    scrollPreviewToElement(el);
  }

  // 预览内的 #锚点跳转。命中标题时同时同步源码；脚注等非标题锚点只滚动预览
  function jumpToAnchor(fragment: string) {
    if (!fragment) {
      const host = getPreviewHost();
      if (host) host.scrollTop = 0;
      return;
    }
    const heading =
      headings.find((h) => h.id === fragment) ??
      headings.find((h) => h.id.toLowerCase() === fragment.toLowerCase());
    if (heading) {
      jumpHeading(heading);
      return;
    }
    const el = findPreviewElementById(fragment);
    if (!el) return;
    lockSync();
    scrollPreviewToElement(el);
  }

  // 预览区链接点击：WebView 的默认行为（锚点只滚 document、外部链接导航离开应用）在这里都不对，
  // 锚点、外部链接、相对路径的 md 分别交给对应处理器（逻辑在 lib/preview-links.ts）
  function previewLinkActions() {
    return {
      docPath: () => active?.path ?? null,
      onAnchor: jumpToAnchor,
      onExternal: (url: string) => {
        void openUrl(url);
      },
      onFile: (path: string) => {
        void openPath(path);
      },
    };
  }

  // 根据源码滚动位置，找到视口顶部最近的标题
  function headingAtSourceTop(): Heading | null {
    if (!editor) return null;
    const view = editor.view;
    if (!view.state.doc.length) return null;
    const topLine = view.state.doc.lineAt(
      view.lineBlockAtHeight(view.scrollDOM.scrollTop).from,
    ).number;
    let current: Heading | null = null;
    for (const h of headings) {
      if (h.sourceLine + 1 > topLine) break;
      current = h;
    }
    return current;
  }

  // 根据预览滚动位置，找到视口顶部最近的标题
  function headingAtPreviewTop(): Heading | null {
    const host = getPreviewHost();
    if (!host) return null;
    const scrollTop = host.scrollTop;
    const hostRect = host.getBoundingClientRect();
    let current: Heading | null = null;
    for (const h of headings) {
      const el = document.getElementById(h.id);
      if (!el || !host.contains(el)) continue;
      const top = el.getBoundingClientRect().top - hostRect.top + scrollTop;
      if (top <= scrollTop + 48) current = h;
      else break;
    }
    return current;
  }

  const TOC_PANEL_WIDTH = 260;

  // ── 旁注面板 ─────────────────────────────────────────────────────────
  let asidePanelX = $state(0);
  let asidePanelY = $state(0);

  function openAsidePanel(span: AsideSpan, x: number, y: number) {
    asideEditId = `${span.from}-${span.to}`;
    asidePanelX = x;
    asidePanelY = y;
    asidePanelOpen = true;
  }

  function closeAsidePanel() {
    asidePanelOpen = false;
    asideEditId = null;
  }

  function updateAsideContent(newContent: string) {
    if (!active || asideEditId === null) return;
    const [fromStr, toStr] = asideEditId.split("-");
    const from = parseInt(fromStr, 10);
    const to = parseInt(toStr, 10);
    const text = active.text;
    const before = text.slice(0, from);
    const after = text.slice(to);
    const updated = `${before}??${newContent}??${after}`;
    tabs = tabs.map((t) =>
      t.id === active.id ? { ...t, text: updated, dirty: updated !== t.lastSavedText } : t,
    );
  }

  function deleteAside() {
    if (!active || asideEditId === null) return;
    const [fromStr, toStr] = asideEditId.split("-");
    const from = parseInt(fromStr, 10);
    const to = parseInt(toStr, 10);
    const text = active.text;
    const before = text.slice(0, from);
    const after = text.slice(to);
    const updated = `${before}${after}`;
    tabs = tabs.map((t) =>
      t.id === active.id ? { ...t, text: updated, dirty: updated !== t.lastSavedText } : t,
    );
    closeAsidePanel();
  }

  // 编辑器点击：检测 aside 并弹出面板
  function onEditorClick(e: MouseEvent) {
    if (!editor || !active) return;
    const pos = editor.view.posAtCoords({ x: e.clientX, y: e.clientY });
    if (pos === null) return;
    const spans = scanAsides(active.text);
    const span = spans.find((s) => pos >= s.from && pos <= s.to);
    if (!span) return;
    const rect = editor.view.dom.getBoundingClientRect();
    openAsidePanel(span, rect.right + 8, e.clientY);
  }

  // 分栏拖拽
  function onSplitMouseDown(e: MouseEvent) {
    dragging = true;
    e.preventDefault();
  }
  function onSplitMouseMove(e: MouseEvent) {
    if (!dragging) return;
    const paneLeft = document.getElementById("pane-editor");
    const paneRight = document.getElementById("pane-preview");
    if (!paneLeft || !paneRight) return;
    const totalW = paneLeft.offsetWidth + 6 + paneRight.offsetWidth;
    if (totalW === 0) return;
    const leftRect = paneLeft.getBoundingClientRect();
    const ratio = Math.min(0.8, Math.max(0.2, (e.clientX - leftRect.left) / totalW));
    paneLeft.style.flex = `${ratio} 1 0`;
    paneRight.style.flex = `${1 - ratio} 1 0`;
    splitRatio = ratio;
  }
  function onSplitMouseUp() {
    dragging = false;
  }

  // ── 图表放大 ─────────────────────────────────────────────────────────
  function openZoom(svg: string, title: string) {
    zoomSvg = svg;
    zoomTitle = title;
    zoomScale = 1;
    panOffset = { x: 0, y: 0 };
    panning = false;
    zoomOpen = true;
  }

  function closeZoom() {
    zoomOpen = false;
    zoomSvg = "";
    zoomScale = 1;
    panOffset = { x: 0, y: 0 };
  }

  function zoomBy(factor: number) {
    zoomScale = Math.min(10, Math.max(0.5, zoomScale * factor));
  }

  function onZoomWheel(e: WheelEvent) {
    e.preventDefault();
    zoomBy(e.deltaY < 0 ? 1.1 : 0.9);
  }

  let zoomSvgWrapEl: HTMLDivElement | undefined = $state();

  function onZoomPointerDown(e: PointerEvent) {
    panning = true;
    panStart = { x: e.clientX - panOffset.x, y: e.clientY - panOffset.y };
    // 指针捕获：快速拖动时鼠标即使移出元素区域，事件仍持续送达
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function onZoomPointerMove(e: PointerEvent) {
    if (!panning) return;
    panOffset = { x: e.clientX - panStart.x, y: e.clientY - panStart.y };
  }

  function onZoomPointerUp(e: PointerEvent) {
    panning = false;
    try {
      (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
    } catch {
      /* pointer already released */
    }
  }

  // ── 表格放大 ─────────────────────────────────────────────────────────
  // 与图表放大共用 .zoom-backdrop / .zoom-container 外壳，但表格按字号放大：
  // 放大后表格按面板宽度重新排布、单元格自动换行，靠上下滚动查看，不做等比缩放和拖动。
  const TABLE_ZOOM_FONT = 16; // 预览区表格是 13px
  const TABLE_ZOOM_MIN = 12;
  const TABLE_ZOOM_MAX = 40;
  let tableZoomOpen = $state(false);
  let tableZoomHtml = $state("");
  let tableZoomFont = $state(TABLE_ZOOM_FONT);
  let tableZoomCopyState = $state<"idle" | "copied" | "failed">("idle");
  let tableZoomEl: HTMLDivElement | undefined = $state();
  let tableZoomReturnFocus: HTMLElement | null = null;
  let tableZoomCopyTimer: number | undefined;

  function openTableZoom(table: HTMLTableElement, btn: HTMLElement) {
    tableZoomHtml = table.outerHTML;
    tableZoomFont = TABLE_ZOOM_FONT;
    tableZoomCopyState = "idle";
    tableZoomReturnFocus = btn;
    tableZoomOpen = true;
  }

  function closeTableZoom() {
    tableZoomOpen = false;
    tableZoomHtml = "";
    window.clearTimeout(tableZoomCopyTimer);
    tableZoomCopyState = "idle";
    tableZoomReturnFocus?.focus({ preventScroll: true });
    tableZoomReturnFocus = null;
  }

  function stepTableZoomFont(delta: number) {
    tableZoomFont = Math.min(TABLE_ZOOM_MAX, Math.max(TABLE_ZOOM_MIN, tableZoomFont + delta));
  }

  async function copyZoomedTable() {
    // 弹层里的表格由 {@html} 渲染，从同一份 HTML 重建一个游离节点来生成两种格式
    const tpl = document.createElement("template");
    tpl.innerHTML = tableZoomHtml;
    const table = tpl.content.querySelector("table");
    const ok = table ? await copyTable(table) : false;
    tableZoomCopyState = ok ? "copied" : "failed";
    window.clearTimeout(tableZoomCopyTimer);
    tableZoomCopyTimer = window.setTimeout(() => (tableZoomCopyState = "idle"), 2000);
  }

  // 点击预览区：捕获图表放大按钮
  function onPreviewPointerDown(e: PointerEvent) {
    // 点击预览区时让它获得焦点，使 Ctrl+F 能识别焦点在预览（查找预览内容）
    const host = getPreviewHost();
    if (host && host !== document.activeElement) {
      host.focus({ preventScroll: true });
    }
    const target = e.target as HTMLElement;
    const btn = target.closest(".mermaid-magnifier");
    if (!btn) return;
    // 用 closest 找最近的 .mermaid-svg 容器（比 parentElement 更稳健）
    const container = (btn as HTMLElement).closest(".mermaid-svg") as HTMLElement | null;
    if (!container) return;
    // :scope > svg 只选直接子级，避免匹配放大按钮自身的图标 <svg>
    const svgEl = container.querySelector(":scope > svg");
    const svg = svgEl?.outerHTML;
    if (!svg || svg.length < 20) return;
    e.preventDefault();
    e.stopPropagation();
    openZoom(svg, "图表");
  }

  // 胶囊避开编辑器原生滚动条：滚动条宽度 = offsetWidth - clientWidth
  function updateRailPos() {
    if (!editor) return;
    const sb = editor.view.scrollDOM.offsetWidth - editor.view.scrollDOM.clientWidth;
    railRight = Math.max(20, sb + 6);
  }

  function positionToc() {
    if (!tocRailEl) return;
    const rect = tocRailEl.getBoundingClientRect();
    const x = Math.max(8, rect.left - TOC_PANEL_WIDTH - 8);
    const cy = Math.min(window.innerHeight - 140, Math.max(140, rect.top + rect.height / 2));
    tocPos = { x, y: cy };
  }

  function openTocFromRail() {
    window.clearTimeout(tocCloseTimer);
    if (!tocOpen) positionToc();
    tocOpen = true;
  }

  function scheduleTocClose() {
    window.clearTimeout(tocCloseTimer);
    tocCloseTimer = window.setTimeout(() => {
      tocOpen = false;
    }, 300);
  }

  function cancelTocClose() {
    window.clearTimeout(tocCloseTimer);
  }

  function toggleOutline() {
    outlineOpen = !outlineOpen;
    // 侧栏展开后圆点条隐藏，悬停弹出的浮层也随之关闭
    window.clearTimeout(tocCloseTimer);
    tocOpen = false;
  }

  function onTocPointerDown(e: PointerEvent) {
    if (!tocOpen) return;
    const target = e.target as Node;
    if (tocPanelEl?.contains(target)) return;
    if (tocRailEl?.contains(target)) return;
    tocOpen = false;
  }

  function onTocResize() {
    updateRailPos();
    if (tocOpen) positionToc();
  }

  // 源码滚动：更新大纲高亮 + 同步滚动预览
  function onSourceScroll() {
    const h = headingAtSourceTop();
    activeHeadingId = h?.id ?? null;
    if (syncing) return;
    if (h) {
      lockSync();
      scrollPreviewToHeading(h);
    }
  }

  // 预览滚动：同步滚动源码
  function onPreviewScroll() {
    if (syncing) return;
    const h = headingAtPreviewTop();
    if (h) {
      lockSync();
      editor?.scrollToLine(h.sourceLine + 1);
      activeHeadingId = h.id;
    }
  }

  // 预览内容更新：用 $effect 确保 DOM 已挂载后再设 innerHTML
  // 注意：用 untrack 包裹预览查找相关状态，effect 只响应 previewHtml 变化，
  // 否则每次输入都会触发 innerHTML 重置，抹掉刚打上的查找高亮
  $effect(() => {
    void previewHtml;
    const panePreview = document.getElementById("pane-preview");
    if (panePreview && previewHtml) {
      const el = panePreview.querySelector<HTMLElement>(".preview-content");
      if (el) el.innerHTML = previewHtml;
      // 内容重渲染后，若有激活的查找则重新执行，否则清空状态
      // 注意：runPreviewFind 内部的 markCurrentPreviewFind 会读取 previewFindIndex，
      // 必须用 untrack 包裹，否则 previewFindIndex 会变成 effect 的依赖——
      // 用户按 Enter/上下键切换匹配时，stepPreviewFind 修改 previewFindIndex 会触发
      // 本 effect 重跑，重置 innerHTML 并把索引拉回 0，导致永远停在第一个结果。
      const findOpen = untrack(() => previewFindOpen);
      const query = untrack(() => previewFindQuery);
      if (findOpen && query.trim()) {
        untrack(() => runPreviewFind(query));
      } else {
        previewFindCount = 0;
        previewFindIndex = -1;
      }
    }
  });

  // 预览滚动监听：previewHost 变化时绑定，预览滚动同步源码
  $effect(() => {
    const host = previewHost;
    if (!host) return;
    host.addEventListener("scroll", onPreviewScroll, { passive: true });
    host.addEventListener("pointerdown", onPreviewPointerDown);
    const detachLinks = attachPreviewLinks(host, previewLinkActions());
    const detachCodeCopy = attachCodeCopy(host);
    const detachTableTools = attachTableTools(host, openTableZoom);
    previewScrollUnlisten = () => {
      host.removeEventListener("scroll", onPreviewScroll);
      host.removeEventListener("pointerdown", onPreviewPointerDown);
      detachLinks();
      detachCodeCopy();
      detachTableTools();
    };
    return () => {
      previewScrollUnlisten?.();
      previewScrollUnlisten = null;
    };
  });

  // 表格放大弹层：打开时把焦点移进弹层（Esc 关闭不依赖焦点落在哪里），
  // 表格里的链接沿用预览区的点击处理，避免 WebView 被默认导航带走
  $effect(() => {
    const el = tableZoomEl;
    if (!tableZoomOpen || !el) return;
    el.focus({ preventScroll: true });
    return attachPreviewLinks(el, previewLinkActions());
  });

  // 高亮项变化时，保证弹层内当前标题可见
  $effect(() => {
    if (!tocOpen || !activeHeadingId || !tocPanelEl) return;
    tocPanelEl.querySelector<HTMLElement>(".toc-item.active")?.scrollIntoView({ block: "nearest" });
  });

  // 大纲侧栏同理
  $effect(() => {
    if (!outlineOpen || !activeHeadingId || !outlineEl) return;
    outlineEl.querySelector<HTMLElement>(".toc-item.active")?.scrollIntoView({ block: "nearest" });
  });

  function nextTab() {
    if (!tabs.length) return;
    const i = tabs.findIndex((t) => t.id === activeId);
    activeId = tabs[(i + 1) % tabs.length].id;
  }

  async function printPreview() {
    window.print();
  }

  function minimizeWindow() {
    void getCurrentWindow().minimize();
  }

  function toggleMaximizeWindow() {
    void getCurrentWindow().toggleMaximize();
  }

  // 走 close() 以触发 onCloseRequested 的未保存检查流程
  function closeWindow() {
    void getCurrentWindow().close();
  }

  function onZoomMouseDown(e: MouseEvent) {
    e.preventDefault();
  }

  function onZoomMouseMove(e: MouseEvent) {
    e.preventDefault();
  }

  function onZoomMouseUp() {
    // no-op
  }

  function onKey(e: KeyboardEvent) {
    const ctrl = e.ctrlKey || e.metaKey;
    if (e.key === "Escape" && tableZoomOpen) {
      closeTableZoom();
      return;
    }
    if (e.key === "Escape" && outlineOpen) {
      outlineOpen = false;
      return;
    }
    if (e.key === "Escape" && tocOpen) {
      cancelTocClose();
      tocOpen = false;
      return;
    }
    if (ctrl && e.key.toLowerCase() === "o") {
      e.preventDefault();
      void chooseOpen();
    } else if (ctrl && e.shiftKey && e.key.toLowerCase() === "s") {
      e.preventDefault();
      void saveActive(true);
    } else if (ctrl && e.key.toLowerCase() === "s") {
      e.preventDefault();
      void saveActive(false);
    } else if (ctrl && e.key.toLowerCase() === "w") {
      e.preventDefault();
      if (active) requestClose(active);
    } else if (ctrl && e.key === "Tab") {
      e.preventDefault();
      nextTab();
    } else if (ctrl && e.key.toLowerCase() === "f") {
      e.preventDefault();
      // 焦点在预览区时查找预览内容，否则查找编辑器
      const host = getPreviewHost();
      const focusInPreview = host?.contains(document.activeElement) ?? false;
      if (focusInPreview) {
        editor?.closeFind();
        openPreviewFind();
      } else {
        closePreviewFind();
        editor?.openFind();
      }
    }
  }

  $effect(() => {
    void active;
    void setTitle();
  });

  $effect(() => {
    const tabId = activeId;
    const tab = tabs.find((t) => t.id === tabId) ?? null;
    if (!tab) {
      destroyEditor();
      boundId = null;
      previewedId = null;
      headings = [];
      tocOpen = false;
      previewHtml = "";
      return;
    }
    encodingHint =
      tab.encoding === "gbk" ? "已按 GBK 打开，保存将写 UTF-8" : tab.bom ? "UTF-8 BOM" : "UTF-8";
    headings = extractHeadings(tab.text);
    void invoke("set_asset_root", { dir: parentDir(tab.path) });

    // 预览不依赖源码面板：关闭源码时 editorHost 不存在，切换标签页仍需刷新预览。
    // 用 previewedId 去重，避免本 effect 因 tabs 数组更新（每次按键）而重复渲染。
    if (previewedId !== tab.id) {
      previewedId = tab.id;
      void refreshPreview();
    }

    if (!editorHost) return;
    if (boundId === tab.id) {
      if (editor && editor.view.dom.parentElement !== editorHost) {
        editorHost.appendChild(editor.view.dom);
        editor.view.requestMeasure();
      }
      return;
    }
    if (!editor) {
      editor = createEditor(editorHost, tab.text, onText, tab.readonlyPlain, entityIntensity, entityBlacklist, (payload) => {
        const el = document.getElementById("status-info");
        if (el) el.textContent = payload.rawSnippet || "";
      });
      // 源码滚动时同步预览 + 高亮（只在真正滚动时触发，避免光标移动/编辑时预览跳动）
      scrollUnlisten = () => {};
      editor.view.scrollDOM.addEventListener("scroll", onSourceScroll, { passive: true });
    } else {
      editor.setText(tab.text, tab.readonlyPlain);
    }
    boundId = tab.id;
    updateRailPos();
  });

  onMount(async () => {
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onTocPointerDown);
    window.addEventListener("resize", onTocResize);
    window.addEventListener("mousemove", onSplitMouseMove);
    window.addEventListener("mouseup", onSplitMouseUp);
    const mql = window.matchMedia("(prefers-color-scheme: dark)");
    systemDark = mql.matches;
    const onSystemTheme = (e: MediaQueryListEvent) => {
      systemDark = e.matches;
    };
    mql.addEventListener("change", onSystemTheme);
    unlistenSystemTheme = () => mql.removeEventListener("change", onSystemTheme);
    await loadConfig();
    try {
      appVersion = await getVersion();
    } catch {
      /* web preview 下没有 Tauri API */
    }
    try {
      const argv = await invoke<string[]>("get_argv");
      for (const a of argv) {
        if (/\.(md|markdown|mdown)$/i.test(a)) await openPath(a);
      }
    } catch {
      /* web preview */
    }
    unlistenOpen = await listen<string[]>("open-files", async (ev) => {
      for (const p of ev.payload ?? []) await openPath(p);
    });
    unlistenFileChanged = await listen<string>("file-changed", onFileChanged);
    const win = getCurrentWindow();
    try {
      maximized = await win.isMaximized();
      unlistenResized = await win.onResized(async () => {
        maximized = await getCurrentWindow().isMaximized();
      });
    } catch {
      /* web preview */
    }
    // 文件拖放：使用 Tauri 原生事件，避免与窗口拖动冲突
    unlistenDrag = await win.onDragDropEvent(async (event) => {
      if (event.payload.type === "drop") {
        for (const p of event.payload.paths) await openPath(p);
      }
    });
    unlistenClose = await win.onCloseRequested(async (event) => {
      event.preventDefault();
      const ok = await closeWindowFlow();
      if (!ok) return;
      try {
        await persistConfig();
      } catch {
        /* ignore */
      }
      try {
        await invoke("exit_app");
      } catch {
        try {
          await win.destroy();
        } catch {
          /* ignore */
        }
      }
    });
  });

  onDestroy(() => {
    window.removeEventListener("keydown", onKey);
    window.removeEventListener("pointerdown", onTocPointerDown);
    window.removeEventListener("resize", onTocResize);
    window.removeEventListener("mousemove", onSplitMouseMove);
    window.removeEventListener("mouseup", onSplitMouseUp);
    window.clearTimeout(tocCloseTimer);
    unlistenOpen?.();
    unlistenFileChanged?.();
    unlistenClose?.();
    unlistenResized?.();
    unlistenDrag?.();
    unlistenSystemTheme?.();
    destroyEditor();
  });
</script>

{#snippet iconList()}
  <svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16"/></svg>
{/snippet}

<div class="shell" role="application">
  <header class="titlebar" data-tauri-drag-region="deep">
    <div class="tb-left">
      <img class="brand-logo" src={appIconUrl} alt="" draggable="false" />
      <span class="brand-name">MarkLite</span>
    </div>

    <div class="menus">
    <div class="menu">
      <button type="button">文件</button>
      <div class="menu-panel">
        <button type="button" onclick={() => void chooseOpen()}>打开<kbd>Ctrl+O</kbd></button>
        <button type="button" disabled={!active} onclick={() => void saveActive(false)}>保存<kbd>Ctrl+S</kbd></button>
        <button type="button" disabled={!active} onclick={() => void saveActive(true)}>另存为<kbd>Ctrl+Shift+S</kbd></button>
        <button type="button" disabled={!active} onclick={() => void printPreview()}>打印</button>
      </div>
    </div>
    <div class="menu">
      <button type="button">视图</button>
      <div class="menu-panel">
        <button type="button" onclick="{() => asidePanelOpen = !asidePanelOpen}">
          旁注面板 {asidePanelOpen ? '✓' : ''}
        </button>
        <button type="button" onclick={() => blockRemote = !blockRemote}>
          {blockRemote ? "允许远程图片" : "阻止远程图片"}
        </button>
        <button type="button" onclick={() => entityIntensity = entityIntensity === "aggressive" ? "conservative" : "aggressive"}>
          实体着色: {entityIntensity === "aggressive" ? "激进" : "保守"}
        </button>
      </div>
    </div>
    <div class="menu">
      <button type="button">主题</button>
      <div class="menu-panel">
        {#each THEMES as t (t.id)}
          <button type="button" class:active={!followSystem && theme === t.id}
            onclick={() => { theme = t.id; followSystem = false; }}>
            <span>{!followSystem && theme === t.id ? "✓ " : ""}{t.name}</span>
          </button>
        {/each}
        <button type="button" class:active={followSystem} onclick={() => (followSystem = true)}>
          <span>{followSystem ? "✓ " : ""}跟随系统</span>
        </button>
        <div class="menu-sep"></div>
        <div class="menu-label">强调色</div>
        <div class="accent-row">
          {#each ACCENTS as a (a.value)}
            <button type="button" class="accent-swatch" class:selected={accent === a.value} title={a.name}
              style={`background:${a.value}`}
              onclick={() => (accent = accent === a.value ? null : a.value)}></button>
          {/each}
        </div>
      </div>
    </div>
    <div class="menu">
      <button type="button">帮助</button>
      <div class="menu-panel">
        <button type="button" onclick={() => { errorText = `MarkLite ${appVersion || "—"} — 离线 Markdown 阅读与轻编辑`; }}>关于</button>
      </div>
    </div>
    </div>

    <div class="tb-right">
      <button type="button" class="code-toggle feishu-entry" class:active={feishuOpen} title="飞书文档转 Markdown" aria-pressed={feishuOpen} onclick={() => (feishuOpen = !feishuOpen)}>
        飞书转换
      </button>
      <button type="button" class="code-toggle" class:active={sourceVisible} title={sourceVisible ? "隐藏源码" : "显示源码"} onclick={() => sourceVisible = !sourceVisible}>
        源码
      </button>
      <div class="tb-spacer"></div>
      <div class="win-controls">
        <button type="button" title="最小化" onclick={minimizeWindow}>
          <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M1 5.5h8" stroke="currentColor" stroke-width="1" /></svg>
        </button>
        <button type="button" title={maximized ? "还原" : "最大化"} onclick={toggleMaximizeWindow}>
          {#if maximized}
            <svg viewBox="0 0 10 10" aria-hidden="true">
              <rect x="1" y="3" width="6" height="6" fill="none" stroke="currentColor" stroke-width="1" />
              <path d="M3.5 3V1h5.5v5.5H7" fill="none" stroke="currentColor" stroke-width="1" />
            </svg>
          {:else}
            <svg viewBox="0 0 10 10" aria-hidden="true">
              <rect x="1" y="1" width="8" height="8" fill="none" stroke="currentColor" stroke-width="1" />
            </svg>
          {/if}
        </button>
        <button type="button" class="close" title="关闭" onclick={closeWindow}>
          <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M1 1l8 8M9 1L1 9" stroke="currentColor" stroke-width="1" /></svg>
        </button>
      </div>
    </div>
  </header>

  <div class="tabs">
    {#each tabs as tab (tab.id)}
      <div class="tab" class:active={tab.id === activeId}>
        <button type="button" onclick={() => (activeId = tab.id)}>
          {tab.dirty ? "*" : ""}{tab.title}
        </button>
        <button class="close" type="button" aria-label="关闭" onclick={() => requestClose(tab)}>×</button>
      </div>
    {/each}
    <button class="tab-add" type="button" title="打开历史文件（首页）" onclick={goHome}>+</button>
  </div>

  {#if !active}
    <div class="empty">
      <h1>MarkLite</h1>
      <p>打开本地 Markdown 文档，或把文件拖到此窗口。</p>
      <button class="primary" type="button" onclick={() => void chooseOpen()}>打开文件</button>
      {#if recents.length > 0}
        <div class="recents">
          <div class="recents-head">
            <span>最近打开</span>
            <button type="button" class="recents-clear" onclick={clearRecentList}>清空记录</button>
          </div>
          <div class="recents-list">
            {#each recents as r (r.path)}
              <button type="button" class="recent-item" title={r.path} onclick={() => void openPath(r.path)}>
                <span class="recent-top">
                  <span class="recent-name">{titleOf(r.path)}</span>
                  <span class="recent-time">{timeAgo(r.lastOpened)}</span>
                </span>
                <span class="recent-path">{r.path}</span>
              </button>
            {/each}
          </div>
        </div>
      {/if}
    </div>
  {:else}
      <div class="workspace">
      <div class="panes">
        {#if sourceVisible}
        <div id="pane-editor" class="pane pane-editor">
          <div class="pane-label"><span class="pane-label-text">源码</span></div>
          <div class="editor-host" bind:this={editorHost} onclick={onEditorClick}></div>
        </div>
        <div class="split" onmousedown={onSplitMouseDown}></div>
        {/if}
        {#if asidePanelOpen}
        <div class="pane pane-aside" style="width: 240px">
          <div class="pane-label">
            <span class="pane-label-text">旁注</span>
            <button type="button" class="aside-new" title="新建旁注" onclick={() => editor?.insertAside()}>+ 新建</button>
            <button type="button" class="aside-close" onclick={closeAsidePanel}>×</button>
          </div>
          <div class="aside-list">
            {#if activeAsides.length === 0}
              <div class="aside-empty">
                当前文档还没有旁注。<br />选中文字后点「+ 新建」，或在源码中写入 <code>??旁注??</code>。
              </div>
            {:else}
            {#each activeAsides as a (a.from + "-" + a.to)}
              <div class="aside-item" onclick={() => openAsidePanel(a, 0, 0)}>
                <div class="aside-line">第 {editor?.view.state.doc.lineAt(a.from).number ?? 1} 行</div>
                <div class="aside-preview">{a.content.slice(0, 60)}{a.content.length > 60 ? "…" : ""}</div>
              </div>
            {/each}
            {/if}
          </div>
        </div>
        {/if}
        <div id="pane-preview" class="pane pane-preview">
          <div class="pane-label"><span class="pane-label-text">预览</span></div>
          {#if previewFindOpen}
            <div class="preview-findbar">
              <input
                bind:this={previewFindInputEl}
                type="text"
                placeholder="在预览中查找…"
                value={previewFindQuery}
                oninput={onPreviewFindInput}
                onkeydown={onPreviewFindKeydown}
              />
              <span class="preview-find-count">
                {previewFindCount > 0 ? `${previewFindIndex + 1}/${previewFindCount}` : "0/0"}
              </span>
              <button type="button" title="上一个 (Shift+Enter)" onclick={() => stepPreviewFind(-1)}>↑</button>
              <button type="button" title="下一个 (Enter)" onclick={() => stepPreviewFind(1)}>↓</button>
              <button type="button" title="关闭 (Esc)" onclick={closePreviewFind}>×</button>
            </div>
          {/if}
          <div class="preview-body" class:outline-open={outlineOpen && headings.length > 0}>
            <div class="preview-host" tabindex="-1" bind:this={previewHost}><div class="preview-content"></div></div>
            {#if outlineOpen && headings.length > 0}
              <aside class="outline-pane" bind:this={outlineEl} aria-label="大纲侧栏">
                <div class="outline-header">
                  <button
                    class="outline-toggle"
                    type="button"
                    title="收起大纲"
                    aria-label="收起大纲"
                    aria-pressed="true"
                    onclick={() => (outlineOpen = false)}
                  >{@render iconList()}</button>
                  <h2>大纲</h2>
                  <button class="toc-close" type="button" title="收起大纲" onclick={() => (outlineOpen = false)}>×</button>
                </div>
                <div class="outline-body">
                  {#each headings as h (h.id)}
                    <button
                      class="toc-item"
                      class:active={h.id === activeHeadingId}
                      type="button"
                      style="padding-left:{8 + (h.level - 1) * 12}px"
                      title={h.text}
                      onclick={() => jumpHeading(h)}
                    >
                      {h.text}
                    </button>
                  {/each}
                </div>
              </aside>
            {/if}
          </div>
        </div>
      </div>
    </div>
  {/if}

  {#if active && headings.length > 0 && !outlineOpen}
    <div
      class="toc-rail"
      bind:this={tocRailEl}
      style="right:{railRight}px"
      role="navigation"
      aria-label="大纲导航"
      onmouseleave={scheduleTocClose}
    >
      <button
        class="rail-toggle"
        type="button"
        title="展开大纲"
        aria-label="展开大纲"
        aria-pressed="false"
        onclick={toggleOutline}
      >{@render iconList()}</button>
      <div class="rail-dots" role="presentation" onmouseenter={openTocFromRail}>
        {#each headings as h (h.id)}
          <button
            type="button"
            class="rail-dot"
            class:active={h.id === activeHeadingId}
            title={h.text}
            onclick={() => jumpHeading(h)}
          ></button>
        {/each}
      </div>
    </div>
  {/if}

  {#if tocOpen && active && !outlineOpen}
    <div
      class="toc-popup"
      bind:this={tocPanelEl}
      style="left:{tocPos.x}px; top:{tocPos.y}px"
      role="navigation"
      aria-label="大纲面板"
      onmouseenter={cancelTocClose}
      onmouseleave={scheduleTocClose}
    >
      <div class="toc-header">
        <h2>大纲</h2>
        <button class="toc-close" type="button" title="关闭大纲" onclick={() => (tocOpen = false)}>×</button>
      </div>
      <div class="toc-body">
        {#each headings as h (h.id)}
          <button
            class="toc-item"
            class:active={h.id === activeHeadingId}
            type="button"
            style="padding-left:{8 + (h.level - 1) * 12}px"
            title={h.text}
            onclick={() => jumpHeading(h)}
          >
            {h.text}
          </button>
        {:else}
          <p>没有标题</p>
        {/each}
      </div>
    </div>
  {/if}

  <div class="status">
    <span class="path" title={active?.path ?? ""}>{active ? ellipsisPath(active.path) : "未打开文档"}</span>
    <span>{encodingHint}</span>
    <span id="status-info"></span>
    <span>{active ? `${active.text.length} 字符` : ""}</span>
  </div>
</div>

{#if prompt}
  <div class="dialog-backdrop">
    <div class="dialog" role="dialog" aria-modal="true">
      <h2>{prompt.title}</h2>
      <p>{prompt.body}</p>
      <div class="dialog-actions">
        {#each prompt.actions as a}
          <button class={a.kind === "primary" ? "primary" : a.kind === "danger" ? "danger" : ""} type="button" onclick={() => void a.run()}>
            {a.label}
          </button>
        {/each}
      </div>
    </div>
  </div>
{/if}

  {#if errorText}
  <div class="dialog-backdrop">
    <div class="dialog" role="alertdialog">
      <h2>提示</h2>
      <p>{errorText}</p>
      <div class="dialog-actions">
        <button class="primary" type="button" onclick={() => (errorText = null)}>确定</button>
      </div>
    </div>
  </div>
  {/if}

  {#if zoomOpen}
    <div
      class="zoom-backdrop"
      onclick={(e) => { if (e.target === e.currentTarget) closeZoom(); }}
      onwheel={onZoomWheel}
    >
      <div class="zoom-container" onclick={(e) => e.stopPropagation()}>
        <div class="zoom-header">
          <span class="zoom-title">{zoomTitle}</span>
          <span class="zoom-scale">{Math.round(zoomScale * 100)}%</span>
          <div class="zoom-actions">
            <button type="button" title="缩小" onclick={() => zoomBy(0.8)}>−</button>
            <button type="button" title="放大" onclick={() => zoomBy(1.25)}>+</button>
            <button type="button" title="重置" onclick={() => { zoomScale = 1; panOffset = { x: 0, y: 0 }; }}>⟳</button>
            <button type="button" title="关闭" onclick={closeZoom}>×</button>
          </div>
        </div>
        <div
          class="zoom-svg-wrap"
          bind:this={zoomSvgWrapEl}
          onpointerdown={onZoomPointerDown}
          onpointermove={onZoomPointerMove}
          onpointerup={onZoomPointerUp}
        >
          <div
            class="zoom-svg-inner"
            style={`transform: translate(${panOffset.x}px, ${panOffset.y}px) scale(${zoomScale});`}
          >{@html zoomSvg}</div>
        </div>
      </div>
    </div>
  {/if}

  {#if tableZoomOpen}
    <!-- 点击暗色背景关闭；Esc 由窗口级按键处理负责 -->
    <div
      class="zoom-backdrop"
      role="presentation"
      onclick={(e) => { if (e.target === e.currentTarget) closeTableZoom(); }}
    >
      <div
        class="zoom-container"
        role="dialog"
        aria-modal="true"
        aria-label="表格放大"
        tabindex="-1"
        bind:this={tableZoomEl}
      >
        <div class="zoom-header">
          <span class="zoom-title">表格</span>
          <span class="zoom-scale">{tableZoomFont}px</span>
          <div class="zoom-actions">
            <button type="button" title="缩小" onclick={() => stepTableZoomFont(-2)} disabled={tableZoomFont <= TABLE_ZOOM_MIN}>−</button>
            <button type="button" title="放大" onclick={() => stepTableZoomFont(2)} disabled={tableZoomFont >= TABLE_ZOOM_MAX}>+</button>
            <button type="button" title="重置" onclick={() => (tableZoomFont = TABLE_ZOOM_FONT)}>⟳</button>
            <button
              type="button"
              class="zoom-copy"
              title="复制表格"
              class:copied={tableZoomCopyState === "copied"}
              class:failed={tableZoomCopyState === "failed"}
              onclick={copyZoomedTable}
            >{tableZoomCopyState === "copied" ? "已复制" : tableZoomCopyState === "failed" ? "复制失败" : "复制"}</button>
            <button type="button" title="关闭 (Esc)" onclick={closeTableZoom}>×</button>
          </div>
        </div>
        <div class="zoom-table-wrap" style={`--zoom-font: ${tableZoomFont}px`}>
          <div class="zoom-table-inner">{@html tableZoomHtml}</div>
        </div>
      </div>
    </div>
  {/if}

  {#if asidePanelOpen && asideEditId && active}
    {@const currentAside = activeAsides.find(a => `${a.from}-${a.to}` === asideEditId)}
    {#if currentAside}
    <div class="aside-editor-popup" style="left:{asidePanelX}px; top:{asidePanelY}px">
      <div class="aside-editor-header">
        <span>第 {editor?.view.state.doc.lineAt(currentAside.from).number ?? 1} 行</span>
        <button type="button" class="aside-close" onclick={closeAsidePanel}>×</button>
      </div>
      <textarea
        class="aside-editor-textarea"
        value={currentAside.content}
        oninput={(e) => updateAsideContent((e.target as HTMLTextAreaElement).value)}
      ></textarea>
      <div class="aside-editor-actions">
        <button type="button" class="danger" onclick={deleteAside}>删除</button>
        <button type="button" class="primary" onclick={closeAsidePanel}>完成</button>
      </div>
    </div>
    {/if}
  {/if}


{#if feishuOpen}
  <FeishuPanel onClose={() => (feishuOpen = false)} onOpenFile={async (path) => { feishuOpen = false; await openPath(path); }} />
{/if}
