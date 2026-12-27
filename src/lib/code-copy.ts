/**
 * 预览区代码块"复制"按钮的点击委托。
 *
 * 按钮由 preview.ts 的 wrapCodeBlocks 注入，本身不挂任何事件；
 * 这里在预览宿主上做委托：点击 .code-copy 时把同容器 <pre> 的代码以纯文本写入剪贴板。
 */
import { flashCopyResult, writeClipboard } from "./clipboard";

/** 复制按钮所在 .code-block 里的代码；成功返回 true */
export async function copyCodeBlock(btn: HTMLElement): Promise<boolean> {
  const pre = btn.closest(".code-block")?.querySelector("pre");
  if (!pre) return false;
  const code = pre.querySelector("code");
  // markdown-it 渲染出的 code 末尾带一个换行，复制时去掉
  const plain = (code?.textContent ?? pre.textContent ?? "").replace(/\n$/, "");
  return writeClipboard(plain);
}

/** 在预览宿主上挂复制按钮的点击委托，返回解绑函数 */
export function attachCodeCopy(host: HTMLElement): () => void {
  const onClick = (e: MouseEvent) => {
    const btn = (e.target as Element | null)?.closest?.<HTMLElement>(".code-copy");
    if (!btn || !host.contains(btn)) return;
    e.preventDefault();
    void copyCodeBlock(btn).then((ok) => flashCopyResult(btn, ok));
  };
  host.addEventListener("click", onClick);
  return () => host.removeEventListener("click", onClick);
}
