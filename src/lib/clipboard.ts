/**
 * 预览区复制功能（代码块、表格）共用的剪贴板写入与按钮反馈。
 */

const COPIED_RESET_MS = 1600;
const FAILED_RESET_MS = 2000;
const timers = new WeakMap<HTMLElement, number>();

type WriteData = Parameters<Clipboard["write"]>[0];

/**
 * 以 ClipboardItem 写入富文本剪贴板。
 * Chromium 各版本对 write() 参数的接受范围不同：新版要求可迭代的 ClipboardItem 序列，
 * 旧版只接受单个 ClipboardItem——先按序列写，遇到 TypeError 再按旧写法重试。
 */
async function writeRichClipboard(item: ClipboardItem): Promise<void> {
  try {
    await navigator.clipboard.write([item] as unknown as WriteData);
  } catch (err) {
    if (!(err instanceof TypeError)) throw err;
    await navigator.clipboard.write(item as unknown as WriteData);
  }
}

/**
 * 写入剪贴板。plain 必填；再传入 html 且环境支持时同时写入富文本
 * （粘到 Word/WPS/Excel 等保留结构），富文本写入失败则降级为只写纯文本。
 */
export async function writeClipboard(plain: string, html?: string): Promise<boolean> {
  if (html && typeof ClipboardItem !== "undefined" && navigator.clipboard?.write) {
    try {
      const item = new ClipboardItem({
        "text/plain": new Blob([plain], { type: "text/plain" }),
        "text/html": new Blob([html], { type: "text/html" }),
      });
      await writeRichClipboard(item);
      return true;
    } catch {
      /* 富文本写入失败（权限/不支持）时降级为纯文本 */
    }
  }
  try {
    await navigator.clipboard.writeText(plain);
    return true;
  } catch {
    return false;
  }
}

/**
 * 复制按钮点击后的反馈：成功时图标变对勾，失败时在按钮旁显示「复制失败」；
 * 一段时间后自动恢复。按钮里需带一个 .copy-hint 占位节点。
 */
export function flashCopyResult(btn: HTMLElement, ok: boolean): void {
  window.clearTimeout(timers.get(btn));
  const hint = btn.querySelector<HTMLElement>(".copy-hint");
  btn.classList.remove("copied", "copy-failed");
  if (hint) hint.textContent = ok ? "" : "复制失败";
  // 强制重排，连续点击时过渡能重新触发
  void btn.offsetWidth;
  btn.classList.add(ok ? "copied" : "copy-failed");
  timers.set(
    btn,
    window.setTimeout(() => {
      btn.classList.remove("copied", "copy-failed");
      if (hint) hint.textContent = "";
      timers.delete(btn);
    }, ok ? COPIED_RESET_MS : FAILED_RESET_MS),
  );
}
