<script lang="ts">
  import { onMount } from "svelte";
  import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
  import {
    convertFeishuDocument,
    deleteFeishuDocument,
    deleteFeishuVersion,
    getFeishuAuthStatus,
    getFeishuOverview,
    logoutFeishu,
    normalizeFeishuError,
    pickFeishuOutputDir,
    pollFeishuAuth,
    setFeishuOutputDir,
    startFeishuAuth,
  } from "./api";
  import type { AuthPollResult, AuthPrompt, ConversionMode, ConversionRecord, Overview } from "./types";

  interface HistoryGroup {
    documentId: string;
    title: string;
    url: string;
    latestAt: number;
    latestId: string;
    records: ConversionRecord[];
  }

  interface TreeContextMenu {
    x: number;
    y: number;
    group: HistoryGroup;
    item: ConversionRecord | null;
  }

  interface DeleteTarget {
    kind: "version" | "document";
    group: HistoryGroup;
    item: ConversionRecord | null;
  }

  const HISTORY_PAGE_SIZE = 5;

  let {
    onClose,
    onOpenFile,
  }: {
    onClose: () => void;
    onOpenFile: (path: string) => void | Promise<void>;
  } = $props();

  let overview = $state<Overview | null>(null);
  let authorized = $state(false);
  let checking = $state(true);
  let authBusy = $state(false);
  let authPrompt = $state<AuthPrompt | null>(null);
  let activeSessionId = $state("");
  let authError = $state<string | null>(null);
  let url = $state("");
  let converting = $state(false);
  let elapsedSeconds = $state(0);
  let convertError = $state<string | null>(null);
  let lastResult = $state<ConversionRecord | null>(null);
  let changingDir = $state(false);
  let conversionMode = $state<ConversionMode>("new_version");
  let searchQuery = $state("");
  let page = $state(1);
  let collapsedDocuments = $state<Record<string, boolean>>({});
  let expandedWarnings = $state<Record<string, boolean>>({});
  let contextMenu = $state<TreeContextMenu | null>(null);
  let deleteTarget = $state<DeleteTarget | null>(null);
  let deletingKey = $state<string | null>(null);
  let historyError = $state<string | null>(null);

  const groupedHistory = $derived.by<HistoryGroup[]>(() => {
    const grouped = new Map<string, ConversionRecord[]>();
    for (const record of overview?.history ?? []) {
      const list = grouped.get(record.documentId) ?? [];
      list.push(record);
      grouped.set(record.documentId, list);
    }
    return Array.from(grouped.entries())
      .map(([documentId, records]) => {
        const sorted = [...records].sort((a, b) => b.versionNo - a.versionNo);
        const latest = sorted[0];
        return {
          documentId,
          title: latest.title,
          url: latest.url,
          latestAt: Math.max(...records.map((r) => r.convertedAt)),
          latestId: latest.id,
          records: sorted,
        };
      })
      .sort((a, b) => b.latestAt - a.latestAt);
  });
  const filteredGroups = $derived.by<HistoryGroup[]>(() => {
    const query = searchQuery.trim().toLocaleLowerCase();
    if (!query) return groupedHistory;
    return groupedHistory.filter((group) =>
      group.title.toLocaleLowerCase().includes(query) || group.url.toLocaleLowerCase().includes(query),
    );
  });
  const totalPages = $derived(Math.max(1, Math.ceil(filteredGroups.length / HISTORY_PAGE_SIZE)));
  const pagedGroups = $derived(filteredGroups.slice((page - 1) * HISTORY_PAGE_SIZE, page * HISTORY_PAGE_SIZE));

  $effect(() => {
    if (page > totalPages) page = totalPages;
    if (page < 1) page = 1;
  });

  let disposed = false;
  let pollTimer: ReturnType<typeof setTimeout> | undefined;
  let elapsedTimer: ReturnType<typeof setInterval> | undefined;

  function clearPollTimer() {
    if (pollTimer !== undefined) {
      clearTimeout(pollTimer);
      pollTimer = undefined;
    }
  }

  function stopElapsedTimer() {
    if (elapsedTimer !== undefined) {
      clearInterval(elapsedTimer);
      elapsedTimer = undefined;
    }
  }

  function schedulePoll(delay: number) {
    clearPollTimer();
    if (disposed || !activeSessionId) return;
    pollTimer = setTimeout(() => void pollAuth(activeSessionId), Math.max(1500, delay));
  }

  function applyAuthResult(result: AuthPollResult) {
    if (result.status === "authorized") {
      clearPollTimer();
      authorized = true;
      authPrompt = null;
      activeSessionId = "";
      authError = null;
      authBusy = false;
      return;
    }
    if (result.sessionId) activeSessionId = result.sessionId;
    if (result.status === "qr" && result.prompt) {
      authorized = false;
      authPrompt = result.prompt;
      authError = null;
      schedulePoll(result.retryAfterMs ?? result.prompt.intervalSeconds * 1000);
      return;
    }
    if (result.status === "pending") {
      schedulePoll(result.retryAfterMs ?? 5000);
      return;
    }
    authPrompt = null;
    authBusy = false;
    authError = result.message || "授权未完成，请重新获取二维码";
  }

  async function pollAuth(sessionId: string) {
    if (disposed || sessionId !== activeSessionId) return;
    try {
      const result = await pollFeishuAuth(sessionId);
      if (!disposed) applyAuthResult(result);
    } catch (error) {
      if (disposed) return;
      authError = normalizeFeishuError(error).message;
      authPrompt = null;
      authBusy = false;
    }
  }

  async function beginAuth(force = false) {
    clearPollTimer();
    authBusy = true;
    authError = null;
    authPrompt = null;
    activeSessionId = "";
    try {
      const result = await startFeishuAuth(force);
      if (disposed) return;
      applyAuthResult(result);
    } catch (error) {
      if (disposed) return;
      authBusy = false;
      authError = normalizeFeishuError(error).message;
    }
  }

  async function refreshOverview() {
    overview = await getFeishuOverview();
  }

  async function initialize() {
    checking = true;
    try {
      const [ov, status] = await Promise.all([getFeishuOverview(), getFeishuAuthStatus()]);
      if (disposed) return;
      overview = ov;
      authorized = status.authorized;
      checking = false;
      if (!authorized) await beginAuth(false);
    } catch (error) {
      if (disposed) return;
      checking = false;
      authError = normalizeFeishuError(error).message;
    }
  }

  async function convert() {
    if (converting) return;
    const input = url.trim();
    if (!input) {
      convertError = "请先粘贴飞书文档链接";
      return;
    }
    convertError = null;
    lastResult = null;
    converting = true;
    elapsedSeconds = 0;
    const started = Date.now();
    stopElapsedTimer();
    elapsedTimer = setInterval(() => {
      elapsedSeconds = Math.floor((Date.now() - started) / 1000);
    }, 500);
    try {
      const result = await convertFeishuDocument(input, conversionMode);
      if (disposed) return;
      lastResult = result.record;
      searchQuery = "";
      page = 1;
      contextMenu = null;
      deleteTarget = null;
      await refreshOverview();
    } catch (error) {
      if (disposed) return;
      const err = normalizeFeishuError(error);
      convertError = err.message;
      if (err.needAuth && (err.code === "auth_required" || err.code === "auth_expired")) {
        authorized = false;
        await beginAuth(true);
      }
    } finally {
      converting = false;
      stopElapsedTimer();
    }
  }

  async function chooseOutputDir() {
    if (changingDir) return;
    changingDir = true;
    try {
      const selected = await pickFeishuOutputDir();
      if (selected) overview = await setFeishuOutputDir(selected);
    } catch (error) {
      convertError = normalizeFeishuError(error).message;
    } finally {
      changingDir = false;
    }
  }

  async function resetOutputDir() {
    if (changingDir) return;
    changingDir = true;
    try {
      overview = await setFeishuOutputDir(null);
    } catch (error) {
      convertError = normalizeFeishuError(error).message;
    } finally {
      changingDir = false;
    }
  }

  async function logout() {
    clearPollTimer();
    try {
      await logoutFeishu();
    } catch (error) {
      authError = normalizeFeishuError(error).message;
    }
    authorized = false;
    lastResult = null;
    await beginAuth(false);
  }

  function toggleDocument(documentId: string) {
    collapsedDocuments = {
      ...collapsedDocuments,
      [documentId]: !collapsedDocuments[documentId],
    };
  }

  function toggleWarnings(recordId: string) {
    expandedWarnings = {
      ...expandedWarnings,
      [recordId]: !expandedWarnings[recordId],
    };
  }

  function openTreeMenu(event: MouseEvent, group: HistoryGroup, item: ConversionRecord | null) {
    event.preventDefault();
    event.stopPropagation();
    const width = 220;
    const height = item ? 126 : 138;
    contextMenu = {
      x: Math.max(8, Math.min(event.clientX, window.innerWidth - width - 8)),
      y: Math.max(8, Math.min(event.clientY, window.innerHeight - height - 8)),
      group,
      item,
    };
  }

  async function openContextFolder() {
    const menu = contextMenu;
    contextMenu = null;
    if (!menu) return;
    const target = menu.item?.outputPath ?? menu.group.records[0]?.outputPath;
    if (!target) return;
    historyError = null;
    try {
      await revealItemInDir(target);
    } catch (error) {
      historyError = `无法打开所在文件夹：${normalizeFeishuError(error).message}`;
    }
  }

  function requestDelete(group: HistoryGroup, item: ConversionRecord | null) {
    contextMenu = null;
    historyError = null;
    deleteTarget = { kind: item ? "version" : "document", group, item };
  }

  async function confirmDelete() {
    const target = deleteTarget;
    if (!target || deletingKey) return;
    const key = target.kind === "version" && target.item ? target.item.id : `document:${target.group.documentId}`;
    deletingKey = key;
    historyError = null;
    try {
      if (target.kind === "version" && target.item) {
        overview = await deleteFeishuVersion(target.item.id);
        if (lastResult?.id === target.item.id) lastResult = null;
      } else {
        overview = await deleteFeishuDocument(target.group.documentId);
        if (lastResult?.documentId === target.group.documentId) lastResult = null;
      }
      deleteTarget = null;
    } catch (error) {
      historyError = normalizeFeishuError(error).message;
    } finally {
      deletingKey = null;
    }
  }

  function updateSearch(value: string) {
    searchQuery = value;
    page = 1;
    contextMenu = null;
    deleteTarget = null;
    historyError = null;
  }

  function authHeading(): string {
    if (authPrompt) {
      return "请用飞书扫码，授权本人账号";
    }
    return authBusy ? "正在准备个人授权二维码…" : "飞书个人授权";
  }

  function shortPath(path: string): string {
    return path.length > 72 ? `${path.slice(0, 24)}…${path.slice(-44)}` : path;
  }

  function sizeText(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
  }

  onMount(() => {
    void initialize();
    return () => {
      disposed = true;
      clearPollTimer();
      stopElapsedTimer();
    };
  });
</script>

<svelte:window
  onpointerdown={() => (contextMenu = null)}
  onkeydown={(event) => {
    if (event.key === "Escape") {
      contextMenu = null;
      if (!deletingKey) deleteTarget = null;
    }
  }}
/>

<section class="feishu-screen" aria-label="飞书文档转换">
  <header class="screen-head">
    <div class="head-copy">
      <span class="eyebrow">MARKLITE · 飞书导入</span>
      <h1>把飞书文档转为 Markdown</h1>
    </div>
    <div class="head-actions">
      {#if authorized}
        <span class="status-pill ok"><i></i>个人账号已授权</span>
        <button type="button" class="ghost" onclick={() => void beginAuth(true)} disabled={authBusy}>重新扫码</button>
        <button type="button" class="ghost" onclick={() => void logout()}>退出授权</button>
      {/if}
      <button type="button" class="ghost close" onclick={onClose} aria-label="关闭飞书导入">返回编辑器</button>
    </div>
  </header>

  <div class="screen-scroll">
    <main class="screen-body">
      {#if checking}
        <div class="loading-card"><span class="spinner"></span>正在检查个人授权状态…</div>
      {:else if !authorized}
        <section class="auth-card">
          <div class="auth-copy">
            <span class="step">01 · 个人扫码授权</span>
            <h2>{authHeading()}</h2>
            <p>授权只代表你本人，不能代替同事读取文档。换了电脑或换了账号，需要各自扫码。</p>
            {#if authPrompt}
              <ul class="auth-tips">
                <li>打开手机飞书，扫描右侧二维码。</li>
                <li>在飞书页面确认授权；完成后这里会自动继续。</li>
                <li>若提示无权访问某篇文档，请确认文档已授权给本人，或重新扫码切换有权限的账号。</li>
              </ul>
              <div class="qr-meta">二维码约 {Math.ceil(authPrompt.expiresIn / 60)} 分钟内有效</div>
            {:else if authBusy}
              <div class="inline-loading"><span class="spinner"></span>正在连接飞书授权服务…</div>
            {/if}
            {#if authError}
              <div class="notice error">{authError}</div>
            {/if}
            {#if !authPrompt && !authBusy}
              <button type="button" class="primary" onclick={() => void beginAuth(true)}>重新获取二维码</button>
            {/if}
          </div>
          <div class="qr-area">
            {#if authPrompt}
              <div class="qr-frame" aria-label="飞书授权二维码">{@html authPrompt.qrSvg}</div>
              <button type="button" class="link-button" onclick={() => void openUrl(authPrompt!.verificationUrl)}>也可以在浏览器打开授权页面</button>
              <div class="waiting"><span class="spinner small"></span>等待扫码确认…</div>
            {:else}
              <div class="qr-placeholder"><span class="spinner"></span></div>
            {/if}
          </div>
        </section>
      {:else}
        <section class="convert-card">
          <div class="card-title-row">
            <div>
              <span class="step">02 · 转换文档</span>
              <h2>粘贴飞书文档链接</h2>
            </div>
            <span class="model-note">仅在点击转换时联网</span>
          </div>
          <div class="url-row">
            <input
              type="url"
              bind:value={url}
              placeholder="https://xxx.feishu.cn/docx/..."
              autocomplete="off"
              spellcheck="false"
              disabled={converting}
              onkeydown={(event) => { if (event.key === "Enter" && !event.isComposing) void convert(); }}
              aria-label="飞书文档链接"
            />
            <button type="button" class="primary convert-button" onclick={() => void convert()} disabled={converting || !url.trim()}>
              {#if converting}<span class="spinner small light"></span>转换中 {elapsedSeconds}s{:else}转换为 Markdown{/if}
            </button>
          </div>
          <div class="mode-row">
            <span class="dir-label">同一链接再次转换</span>
            <div class="mode-switch" role="radiogroup" aria-label="同一链接的版本保存方式">
              <button
                type="button"
                role="radio"
                aria-checked={conversionMode === "new_version"}
                class:selected={conversionMode === "new_version"}
                disabled={converting}
                onclick={() => (conversionMode = "new_version")}
              >新建版本</button>
              <button
                type="button"
                role="radio"
                aria-checked={conversionMode === "overwrite_latest"}
                class:selected={conversionMode === "overwrite_latest"}
                disabled={converting}
                onclick={() => (conversionMode = "overwrite_latest")}
              >覆盖最新版本</button>
            </div>
            <span class="mode-hint">{conversionMode === "new_version" ? "保留已有文件，新版本追加时间戳" : "替换最新版本的文件，并清理它原来的图片目录"}</span>
          </div>
          <div class="dir-row">
            <span class="dir-label">保存到</span>
            <span class="dir-value" title={overview?.outputDir ?? ""}>{overview?.outputDir ?? "正在读取保存目录…"}</span>
            <button type="button" class="text-button" onclick={() => void chooseOutputDir()} disabled={changingDir}>选择文件夹</button>
            {#if overview?.customOutputDir}
              <button type="button" class="text-button muted" onclick={() => void resetOutputDir()} disabled={changingDir}>恢复默认</button>
            {/if}
          </div>
          {#if converting}
            <div class="progress-panel">
              <div class="progress-track"><div class="progress-indeterminate"></div></div>
              <span>正在读取文档、转换内容并保存… 已用时 {elapsedSeconds} 秒</span>
            </div>
          {/if}
          {#if convertError}
            <div class="notice error">{convertError}</div>
          {/if}
          {#if lastResult}
            <div class="success-panel">
              <div class="success-mark">✓</div>
              <div class="success-copy">
                <strong>《{lastResult.title}》已转换</strong>
                <span>第 {lastResult.versionNo} 版 · {sizeText(lastResult.bytes)} · {lastResult.imageCount} 张图片</span>
                <code title={lastResult.outputPath}>{lastResult.outputPath}</code>
                {#if lastResult.warnings.length > 0}
                  <details>
                    <summary>{lastResult.warnings.length} 条转换提示</summary>
                    <ul>{#each lastResult.warnings as warning}<li>{warning}</li>{/each}</ul>
                  </details>
                {/if}
              </div>
              <button type="button" class="primary small" onclick={() => void onOpenFile(lastResult!.outputPath)}>在 MarkLite 打开</button>
            </div>
          {/if}
        </section>
      {/if}

      <section class="history-card">
        <div class="history-head">
          <div>
            <span class="step">历史记录</span>
            <h2>转换历史</h2>
          </div>
          <span class="history-count"><span>{groupedHistory.length} 个链接 · {overview?.history.length ?? 0} 个版本</span><small>仅保存在本机</small></span>
        </div>
        {#if !overview || overview.history.length === 0}
          <div class="history-empty">
            <div class="empty-glyph">MD</div>
            <strong>还没有转换记录</strong>
            <span>成功转换后，文档标题、版本、时间和保存位置会显示在这里。</span>
          </div>
        {:else}
          <div class="history-toolbar">
            <label class="search-box">
              <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7" fill="none" stroke="currentColor" stroke-width="2"/><path d="m16.5 16.5 4 4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>
              <input
                type="search"
                value={searchQuery}
                oninput={(event) => updateSearch((event.currentTarget as HTMLInputElement).value)}
                placeholder="按文件名或链接搜索文档…"
                autocomplete="off"
                spellcheck="false"
                aria-label="搜索转换历史"
              />
              {#if searchQuery}
                <button type="button" class="search-clear" onclick={() => updateSearch("")} aria-label="清空搜索">×</button>
              {/if}
            </label>
            <span class="search-result">{searchQuery.trim() ? `找到 ${filteredGroups.length} 个链接` : `每页 ${HISTORY_PAGE_SIZE} 个链接`}</span>
            <span class="tree-hint">单击目录展开或收起 · 双击版本打开 · 右键更多</span>
          </div>
          {#if historyError}
            <div class="notice error">{historyError}</div>
          {/if}
          {#if filteredGroups.length === 0}
            <div class="history-empty search-empty">
              <div class="empty-glyph">?</div>
              <strong>没有找到匹配的文档</strong>
              <span>可以换一个文件名关键词，或清空搜索查看全部链接。</span>
              <button type="button" class="text-button" onclick={() => updateSearch("")}>清空搜索</button>
            </div>
          {:else}
            <div class="history-list">
              <div class="history-tree" role="tree" aria-label="按链接分组的转换历史">
                {#each pagedGroups as group (group.documentId)}
                  {@const expanded = !collapsedDocuments[group.documentId]}
                  <section class="tree-folder" class:collapsed={!expanded}>
                    <div
                      class="tree-folder-row"
                      role="treeitem"
                      aria-expanded={expanded}
                      tabindex="0"
                      title="单击展开或收起；右键打开文件夹或删除"
                      onclick={() => toggleDocument(group.documentId)}
                      onkeydown={(event) => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); toggleDocument(group.documentId); } }}
                      oncontextmenu={(event) => openTreeMenu(event, group, null)}
                    >
                      <span class="tree-chevron" aria-hidden="true">{expanded ? "▾" : "▸"}</span>
                      <svg class="folder-icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M3.5 7.2c0-1 .8-1.8 1.8-1.8h4l2 2h7.4c1 0 1.8.8 1.8 1.8v8.1c0 1-.8 1.8-1.8 1.8H5.3c-1 0-1.8-.8-1.8-1.8V7.2Z" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/></svg>
                      <div class="folder-main">
                        <div class="folder-title-row">
                          <strong title={group.title}>{group.title}</strong>
                          <span class="folder-count">{group.records.length} 个版本</span>
                        </div>
                        <div class="folder-url" title={group.url}>{group.url}</div>
                      </div>
                    </div>
                    {#if expanded}
                      <div class="tree-children" role="group">
                        {#each group.records as item (item.id)}
                          <div
                            class="tree-version-row"
                            class:selected={lastResult?.id === item.id}
                            role="treeitem"
                            tabindex="0"
                            title="双击在 MarkLite 中打开；右键打开文件夹或删除"
                            ondblclick={() => void onOpenFile(item.outputPath)}
                            onkeydown={(event) => { if (event.key === "Enter") { event.preventDefault(); void onOpenFile(item.outputPath); } }}
                            oncontextmenu={(event) => openTreeMenu(event, group, item)}
                          >
                            <span class="tree-branch" aria-hidden="true"></span>
                            <div class="version-copy">
                              <div class="version-primary">
                                <span class="version-date">{item.convertedAtText}</span>
                                {#if item.id === group.latestId}<span class="latest-label">最新</span>{/if}
                                <span class="version-number">第 {item.versionNo} 版</span>
                              </div>
                              <div class="version-sub">
                                <span>{sizeText(item.bytes)}</span>
                                {#if item.imageCount > 0}<span>{item.imageCount} 张图片</span>{/if}
                                {#if item.warnings.length > 0}
                                  <button
                                    type="button"
                                    class="warn-toggle"
                                    class:open={expandedWarnings[item.id]}
                                    aria-expanded={expandedWarnings[item.id] === true}
                                    title="点击展开或收起转换提示"
                                    onclick={(event) => { event.stopPropagation(); toggleWarnings(item.id); }}
                                    ondblclick={(event) => event.stopPropagation()}
                                  >{item.warnings.length} 条提示 <span aria-hidden="true">{expandedWarnings[item.id] ? "▴" : "▾"}</span></button>
                                {/if}
                              </div>
                              {#if item.warnings.length > 0 && expandedWarnings[item.id]}
                                <ul class="tree-warning-list">
                                  {#each item.warnings as warning}<li>{warning}</li>{/each}
                                </ul>
                              {/if}
                            </div>
                          </div>
                        {/each}
                      </div>
                    {/if}
                  </section>
                {/each}
              </div>
            </div>
            <footer class="history-pagination">
              <span>共 {filteredGroups.length} 个链接 · 每页最多 {HISTORY_PAGE_SIZE} 个</span>
              <div class="pager">
                <button type="button" disabled={page <= 1} onclick={() => (page -= 1)}>上一页</button>
                <strong>第 {page} / {totalPages} 页</strong>
                <button type="button" disabled={page >= totalPages} onclick={() => (page += 1)}>下一页</button>
              </div>
            </footer>
          {/if}
        {/if}
      </section>
    </main>
  </div>

  {#if contextMenu}
    <div
      class="tree-context-menu"
      role="menu"
      style={`left:${contextMenu.x}px; top:${contextMenu.y}px;`}
      onpointerdown={(event) => event.stopPropagation()}
      oncontextmenu={(event) => event.preventDefault()}
    >
      <div class="context-title">
        {contextMenu.item ? `第 ${contextMenu.item.versionNo} 版 · ${contextMenu.item.convertedAtText}` : "文档链接目录"}
      </div>
      <button type="button" role="menuitem" onclick={() => void openContextFolder()}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3.5 7.2c0-1 .8-1.8 1.8-1.8h4l2 2h7.4c1 0 1.8.8 1.8 1.8v8.1c0 1-.8 1.8-1.8 1.8H5.3c-1 0-1.8-.8-1.8-1.8V7.2Z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/></svg>
        打开所在文件夹
      </button>
      <button type="button" role="menuitem" class="context-danger" onclick={() => requestDelete(contextMenu!.group, contextMenu!.item)}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M9 7V4h6v3m-8 0 1 13h8l1-13M10 11v5m4-5v5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>
        {contextMenu.item ? "删除此版本" : "删除整个链接"}
      </button>
    </div>
  {/if}

  {#if deleteTarget}
    <div
      class="delete-backdrop"
      role="presentation"
      onpointerdown={(event) => { if (event.target === event.currentTarget && !deletingKey) deleteTarget = null; }}
    >
      <div class="delete-dialog" role="alertdialog" aria-modal="true" aria-labelledby="delete-dialog-title">
        <span class="step">删除确认</span>
        <h3 id="delete-dialog-title">{deleteTarget.kind === "version" ? `删除第 ${deleteTarget.item?.versionNo} 版？` : "删除整个链接及所有版本？"}</h3>
        <p>
          {#if deleteTarget.kind === "version"}
            将永久删除这个版本的本地 Markdown 文件、同名图片目录和历史记录，其他版本会保留。
          {:else}
            将永久删除「{deleteTarget.group.title}」下的 {deleteTarget.group.records.length} 个版本，以及全部本地 Markdown 文件和同名图片目录。
          {/if}
        </p>
        <code title={deleteTarget.kind === "version" ? deleteTarget.item?.outputPath : deleteTarget.group.url}>
          {deleteTarget.kind === "version" ? deleteTarget.item?.outputPath : `${deleteTarget.group.title} · ${deleteTarget.group.url}`}
        </code>
        <div class="delete-dialog-actions">
          <button type="button" class="ghost" disabled={deletingKey !== null} onclick={() => (deleteTarget = null)}>取消</button>
          <button type="button" class="danger-solid" disabled={deletingKey !== null} onclick={() => void confirmDelete()}>
            {deletingKey ? "正在删除…" : deleteTarget.kind === "version" ? "删除此版本" : "删除全部版本"}
          </button>
        </div>
      </div>
    </div>
  {/if}
</section>

<style>
  .feishu-screen {
    position: fixed;
    inset: 40px 0 0 0;
    z-index: 45;
    display: flex;
    flex-direction: column;
    background:
      radial-gradient(circle at 12% 0%, color-mix(in srgb, var(--accent) 13%, transparent), transparent 34%),
      var(--bg);
    color: var(--text);
  }
  .screen-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    min-height: 46px;
    padding: 7px 24px;
    border-bottom: 1px solid var(--border);
    background: color-mix(in srgb, var(--bg) 88%, transparent);
    flex-shrink: 0;
  }
  .eyebrow, .step {
    color: var(--accent);
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.12em;
    text-transform: uppercase;
  }
  .head-copy { display: flex; align-items: center; gap: 12px; min-width: 0; }
  .head-copy .eyebrow { padding: 2px 7px; border: 1px solid color-mix(in srgb, var(--accent) 32%, var(--border)); border-radius: 999px; white-space: nowrap; letter-spacing: 0.08em; font-size: 10px; }
  .screen-head h1 { margin: 0; font-size: 19px; line-height: 1.3; color: var(--text); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .head-actions { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; justify-content: flex-end; }
  .head-actions .ghost { padding: 5px 9px; font-size: 11px; }
  .status-pill {
    display: inline-flex; align-items: center; gap: 7px; padding: 5px 10px;
    border-radius: 999px; border: 1px solid var(--border); padding: 4px 9px; font-size: 11px; white-space: nowrap;
  }
  .status-pill i { width: 7px; height: 7px; border-radius: 50%; background: #2e9d68; box-shadow: 0 0 0 3px color-mix(in srgb, #2e9d68 18%, transparent); }
  .ghost, .open-button, .text-button {
    border: 1px solid var(--border); padding: 6px 11px; font-size: 12px; color: var(--text);
  }
  .ghost:hover, .open-button:hover { background: var(--bg-elev); border-color: color-mix(in srgb, var(--accent) 45%, var(--border)); }
  .ghost.close { color: var(--muted); }
  .ghost:disabled, .text-button:disabled { opacity: 0.5; cursor: default; }
  .screen-scroll { overflow: hidden; flex: 1; min-height: 0; }
  .screen-body {
    height: 100%; min-height: 0; box-sizing: border-box; padding: 20px 24px 24px;
    display: grid; grid-template-columns: minmax(320px, 370px) minmax(0, 1fr);
    grid-template-areas: "history main"; gap: 18px; overflow: hidden;
  }
  .screen-body > .loading-card, .screen-body > .auth-card, .screen-body > .convert-card {
    grid-area: main; width: 100%; box-sizing: border-box; align-self: start;
    max-height: 100%; overflow-y: auto;
  }
  .loading-card {
    display: flex; align-items: center; justify-content: center; gap: 12px; min-height: 170px;
    background: var(--bg-elev); border: 1px solid var(--border); border-radius: 14px; color: var(--muted);
  }
  .auth-card, .convert-card, .history-card {
    background: color-mix(in srgb, var(--bg-elev) 72%, var(--bg));
    border: 1px solid var(--border); border-radius: 16px; box-shadow: var(--shadow);
  }
  .auth-card { display: grid; grid-template-columns: minmax(0, 1fr) 310px; gap: 32px; align-items: center; padding: 30px 34px; }
  .auth-copy h2, .convert-card h2, .history-head h2 { margin: 7px 0 8px; color: var(--text); font-size: 19px; line-height: 1.35; }
  .auth-copy p { margin: 0; color: var(--muted); line-height: 1.75; font-size: 14px; max-width: 560px; }
  .auth-tips { margin: 18px 0 10px; padding-left: 20px; color: var(--text); font-size: 13px; line-height: 1.9; }
  .qr-meta { color: var(--muted); font-size: 12px; }
  .qr-area { display: flex; flex-direction: column; align-items: center; gap: 10px; }
  .qr-frame {
    background: #fff; padding: 12px; border-radius: 14px; border: 1px solid var(--border);
    box-shadow: 0 8px 22px rgb(0 0 0 / 9%); width: 272px; height: 272px; box-sizing: border-box;
  }
  .qr-frame :global(svg) { display: block; width: 100%; height: 100%; }
  .qr-placeholder { width: 272px; height: 272px; display: grid; place-items: center; border: 1px dashed var(--border); border-radius: 14px; }
  .link-button { border: 0; color: var(--accent); font-size: 12px; padding: 4px 8px; }
  .link-button:hover { text-decoration: underline; background: transparent; }
  .waiting, .inline-loading { display: flex; align-items: center; gap: 8px; color: var(--muted); font-size: 12px; }
  .inline-loading { margin-top: 16px; }
  .spinner {
    width: 18px; height: 18px; border: 2px solid color-mix(in srgb, var(--text) 18%, transparent);
    border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; display: inline-block; flex-shrink: 0;
  }
  .spinner.small { width: 13px; height: 13px; border-width: 2px; }
  .spinner.light { border-color: rgb(255 255 255 / 38%); border-top-color: #fff; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .convert-card { padding: 26px 30px 28px; }
  .card-title-row, .history-head { display: flex; justify-content: space-between; align-items: flex-start; gap: 16px; }
  .model-note, .history-count { color: var(--muted); font-size: 12px; padding-top: 5px; white-space: nowrap; }
  .history-count { display: flex; flex-direction: column; align-items: flex-end; gap: 2px; white-space: normal; }
  .history-count small { font-size: 10px; opacity: 0.82; }
  .url-row { display: flex; gap: 10px; margin-top: 18px; }
  .url-row input {
    flex: 1; min-width: 0; height: 42px; padding: 0 14px; border-radius: 9px; border: 1px solid var(--border);
    background: var(--bg); color: var(--text); outline: none; box-sizing: border-box; font-size: 14px;
  }
  .url-row input:focus { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 14%, transparent); }
  .primary {
    background: var(--accent); color: var(--accent-fg); border: 1px solid var(--accent); padding: 8px 16px;
    font-weight: 600; border-radius: 8px;
  }
  .primary:hover { background: color-mix(in srgb, var(--accent) 88%, #000); }
  .primary:disabled { opacity: 0.52; cursor: default; }
  .convert-button { height: 42px; min-width: 170px; display: inline-flex; align-items: center; justify-content: center; gap: 8px; }
  .primary.small, .open-button { white-space: nowrap; align-self: center; }
  .mode-row { display: flex; align-items: center; flex-wrap: wrap; gap: 8px 10px; margin-top: 14px; font-size: 12px; }
  .mode-switch { display: inline-flex; gap: 2px; padding: 2px; background: var(--bg); border: 1px solid var(--border); border-radius: 8px; }
  .mode-switch button { padding: 4px 10px; border: 0; border-radius: 6px; color: var(--muted); font-size: 12px; }
  .mode-switch button.selected { background: var(--accent); color: var(--accent-fg); font-weight: 600; }
  .mode-switch button:disabled { opacity: 0.55; cursor: default; }
  .mode-hint { color: var(--muted); }
  .dir-row { display: flex; align-items: center; gap: 10px; margin-top: 14px; font-size: 12px; min-width: 0; }
  .dir-label { color: var(--muted); flex-shrink: 0; }
  .dir-value { color: var(--muted); flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .text-button { border-color: transparent; color: var(--accent); padding: 4px 7px; flex-shrink: 0; }
  .text-button:hover { background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .text-button.muted { color: var(--muted); }
  .progress-panel { margin-top: 17px; padding: 12px 14px; background: var(--bg); border: 1px solid var(--border); border-radius: 10px; color: var(--muted); font-size: 12px; }
  .progress-panel span { display: block; margin-top: 9px; }
  .progress-track { height: 4px; background: color-mix(in srgb, var(--text) 9%, transparent); border-radius: 999px; overflow: hidden; }
  .progress-indeterminate { width: 34%; height: 100%; border-radius: inherit; background: var(--accent); animation: slide 1.15s ease-in-out infinite; }
  @keyframes slide { from { transform: translateX(-110%); } to { transform: translateX(320%); } }
  .notice { margin-top: 16px; border-radius: 9px; padding: 10px 12px; font-size: 13px; line-height: 1.65; white-space: pre-wrap; }
  .notice.error { background: color-mix(in srgb, var(--danger) 10%, transparent); border: 1px solid color-mix(in srgb, var(--danger) 34%, transparent); color: var(--text); }
  .success-panel {
    display: flex; align-items: flex-start; gap: 13px; margin-top: 18px; padding: 16px;
    background: color-mix(in srgb, #2e9d68 9%, var(--bg)); border: 1px solid color-mix(in srgb, #2e9d68 32%, var(--border)); border-radius: 11px;
  }
  .success-mark { width: 28px; height: 28px; display: grid; place-items: center; flex-shrink: 0; border-radius: 50%; background: #2e9d68; color: #fff; font-weight: 700; }
  .success-copy { display: flex; flex: 1; min-width: 0; flex-direction: column; gap: 5px; font-size: 12px; color: var(--muted); }
  .success-copy strong { color: var(--text); font-size: 14px; }
  .success-copy code { font-family: Consolas, monospace; overflow-wrap: anywhere; user-select: text; }
  .success-copy details { margin-top: 4px; }
  .success-copy summary { cursor: pointer; color: var(--accent); }
  .success-copy ul { margin: 6px 0 0; padding-left: 18px; line-height: 1.65; }
  .history-card {
    grid-area: history; align-self: stretch; height: 100%; min-height: 0; box-sizing: border-box;
    padding: 20px 16px 16px; display: flex; flex-direction: column; overflow: hidden;
  }
  .history-head { align-items: flex-start; margin-bottom: 12px; flex-shrink: 0; }
  .history-head h2 { margin-bottom: 0; }
  .history-head .history-count { padding-top: 8px; text-align: right; line-height: 1.45; }
  .history-empty { flex: 1; min-height: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 6px; padding: 30px 12px 22px; color: var(--muted); font-size: 12px; text-align: center; border-top: 1px solid var(--border); }
  .history-empty strong { color: var(--text); font-size: 14px; }
  .empty-glyph { width: 44px; height: 50px; display: grid; place-items: center; border: 1px solid var(--border); border-radius: 7px; background: var(--bg); color: var(--accent); font: 700 12px Consolas, monospace; margin-bottom: 5px; }
  .history-toolbar { display: flex; flex-direction: column; align-items: stretch; gap: 7px; padding-top: 12px; margin-bottom: 12px; border-top: 1px solid var(--border); flex-shrink: 0; }
  .search-box { flex: 1; min-width: 0; height: 36px; display: flex; align-items: center; gap: 8px; padding: 0 10px; background: var(--bg); border: 1px solid var(--border); border-radius: 9px; color: var(--muted); }
  .search-box:focus-within { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 14%, transparent); }
  .search-box svg { width: 16px; height: 16px; flex-shrink: 0; }
  .search-box input { flex: 1; min-width: 0; height: 100%; border: 0; outline: 0; background: transparent; color: var(--text); font-size: 13px; }
  .search-box input::-webkit-search-cancel-button { display: none; }
  .search-clear { border: 0; padding: 2px 5px; color: var(--muted); font-size: 16px; line-height: 1; }
  .search-result { align-self: flex-start; color: var(--muted); font-size: 11px; white-space: nowrap; }
  .tree-hint { color: var(--muted); font-size: 10px; line-height: 1.45; opacity: 0.86; }
  .search-empty { border-top: 0; }
  .history-list { flex: 1; min-height: 0; overflow-y: auto; padding-right: 2px; }
  .history-tree { display: flex; flex-direction: column; gap: 2px; }
  .tree-folder { flex-shrink: 0; }
  .tree-folder-row { display: flex; align-items: flex-start; gap: 6px; padding: 8px 7px; border-radius: 8px; cursor: pointer; user-select: none; color: var(--text); }
  .tree-folder-row:hover { background: color-mix(in srgb, var(--text) 6%, transparent); }
  .tree-folder-row:focus-visible, .tree-version-row:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  .tree-chevron { width: 12px; flex-shrink: 0; color: var(--muted); font-size: 11px; line-height: 20px; text-align: center; }
  .folder-icon { width: 18px; height: 18px; margin-top: 1px; flex-shrink: 0; color: var(--accent); }
  .folder-main { flex: 1; min-width: 0; }
  .folder-title-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .folder-title-row strong { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); font-size: 13px; line-height: 1.45; }
  .folder-count { flex-shrink: 0; padding: 1px 6px; border-radius: 999px; background: color-mix(in srgb, var(--text) 7%, transparent); color: var(--muted); font-size: 9px; }
  .folder-url { margin-top: 2px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); font: 10px Consolas, monospace; }
  .tree-children { margin-left: 12px; padding: 1px 0 5px 13px; border-left: 1px solid color-mix(in srgb, var(--text) 18%, transparent); display: flex; flex-direction: column; gap: 1px; }
  .tree-version-row { position: relative; display: flex; align-items: flex-start; gap: 6px; padding: 7px 8px 7px 4px; border-radius: 7px; cursor: default; }
  .tree-version-row:hover { background: color-mix(in srgb, var(--text) 5%, transparent); }
  .tree-version-row.selected { background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .tree-branch { position: absolute; left: -13px; top: 17px; width: 11px; height: 1px; background: color-mix(in srgb, var(--text) 18%, transparent); }
  .version-copy { min-width: 0; flex: 1; }
  .version-primary { display: flex; align-items: center; flex-wrap: wrap; gap: 5px 6px; }
  .version-date { color: var(--text); font-size: 12px; font-weight: 600; line-height: 1.45; }
  .latest-label { padding: 1px 6px; border: 1px solid color-mix(in srgb, #2e9d68 35%, var(--border)); border-radius: 999px; background: color-mix(in srgb, #2e9d68 11%, transparent); color: #2e9d68; font-size: 9px; font-weight: 700; line-height: 1.4; }
  .version-number { margin-left: auto; color: var(--muted); font-size: 10px; white-space: nowrap; }
  .version-sub { display: flex; flex-wrap: wrap; gap: 3px 8px; margin-top: 3px; color: var(--muted); font-size: 10px; }
  .warn-toggle { padding: 0; border: 0; border-radius: 0; background: transparent; color: #b06b16; font-size: 10px; line-height: inherit; cursor: pointer; }
  .warn-toggle:hover { background: transparent; text-decoration: underline; }
  .warn-toggle span { display: inline-block; font-size: 8px; }
  .tree-warning-list { margin: 5px 0 1px; padding: 6px 8px 6px 22px; border-left: 3px solid #b06b16; background: color-mix(in srgb, #b06b16 7%, transparent); color: var(--text); line-height: 1.6; font-size: 11px; }
  .tree-warning-list li + li { margin-top: 4px; }
  .history-pagination { display: flex; align-items: stretch; flex-direction: column; gap: 8px; margin-top: 10px; padding-top: 12px; border-top: 1px solid var(--border); color: var(--muted); font-size: 11px; flex-shrink: 0; }
  .pager { display: flex; align-items: center; justify-content: space-between; gap: 9px; }
  .pager strong { color: var(--text); font-size: 12px; white-space: nowrap; }
  .pager button { border: 1px solid var(--border); padding: 5px 10px; font-size: 11px; }
  .pager button:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  .pager button:disabled { opacity: 0.4; cursor: default; }
  .tree-context-menu { position: fixed; z-index: 210; width: 212px; padding: 5px; border: 1px solid var(--border); border-radius: 9px; background: var(--bg-elev); box-shadow: var(--float-shadow); }
  .context-title { padding: 5px 8px 6px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); font-size: 10px; border-bottom: 1px solid var(--border); margin-bottom: 3px; }
  .tree-context-menu button { width: 100%; display: flex; align-items: center; gap: 8px; padding: 7px 8px; border: 0; border-radius: 6px; color: var(--text); font-size: 12px; text-align: left; }
  .tree-context-menu button:hover { background: color-mix(in srgb, var(--accent) 12%, transparent); }
  .tree-context-menu button svg { width: 16px; height: 16px; flex-shrink: 0; }
  .tree-context-menu .context-danger { color: var(--danger); }
  .tree-context-menu .context-danger:hover { background: color-mix(in srgb, var(--danger) 10%, transparent); }
  .delete-backdrop { position: fixed; inset: 0; z-index: 220; display: grid; place-items: center; padding: 20px; background: rgb(0 0 0 / 48%); }
  .delete-dialog { width: min(470px, 100%); box-sizing: border-box; padding: 24px; border: 1px solid var(--border); border-radius: 14px; background: var(--bg-elev); box-shadow: var(--float-shadow); }
  .delete-dialog h3 { margin: 7px 0 9px; color: var(--text); font-size: 18px; }
  .delete-dialog p { margin: 0; color: var(--muted); font-size: 13px; line-height: 1.75; }
  .delete-dialog code { display: block; margin-top: 12px; padding: 9px 10px; border: 1px solid var(--border); border-radius: 7px; background: var(--bg); color: var(--muted); font: 11px Consolas, monospace; overflow-wrap: anywhere; }
  .delete-dialog-actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 18px; }
  .danger-solid { border: 1px solid var(--danger); border-radius: 7px; background: var(--danger); color: var(--danger-fg); padding: 7px 13px; font-weight: 600; }
  .danger-solid:disabled { opacity: 0.6; cursor: default; }
  @media (max-width: 980px) {
    .screen-scroll { overflow: auto; }
    .screen-body { height: auto; min-height: 100%; display: flex; flex-direction: column; padding: 18px 20px 32px; overflow: visible; }
    .screen-body > .loading-card, .screen-body > .auth-card, .screen-body > .convert-card { order: 1; max-height: none; overflow: visible; }
    .history-card { order: 2; height: auto; max-height: 620px; }
    .history-list { min-height: 120px; }
  }
  @media (max-width: 780px) {
    .screen-head { align-items: center; padding: 8px 16px; flex-wrap: wrap; }
    .head-copy { flex: 1; }
    .auth-card { grid-template-columns: 1fr; padding: 24px; }
    .qr-area { order: -1; }
    .url-row { flex-direction: column; }
    .convert-button { width: 100%; }
    .dir-row { flex-wrap: wrap; }
    .dir-value { flex-basis: calc(100% - 55px); }
    .model-note { display: none; }
  }
</style>
