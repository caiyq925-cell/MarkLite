import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (p: string) => `asset://localhost/${encodeURIComponent(p)}`,
}));

import { attachCodeCopy, copyCodeBlock } from "./code-copy";
import { renderPreview } from "./preview";

function stubClipboard(): { write: ReturnType<typeof vi.fn>; writeText: ReturnType<typeof vi.fn> } {
  const stub = {
    write: vi.fn().mockResolvedValue(undefined),
    writeText: vi.fn().mockResolvedValue(undefined),
  };
  Object.defineProperty(navigator, "clipboard", { value: stub, configurable: true });
  return stub;
}

function clickBtn(btn: Element): void {
  btn.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, button: 0 }));
}

function mountPreview(html: string): HTMLElement {
  document.body.innerHTML = `<div class="preview-host"><div class="preview-content"></div></div>`;
  const host = document.querySelector<HTMLElement>(".preview-host")!;
  host.querySelector<HTMLElement>(".preview-content")!.innerHTML = html;
  return host;
}

describe("renderPreview 注入复制按钮", () => {
  it("代码块被 .code-block 包裹并带 .code-copy 按钮", async () => {
    const html = await renderPreview("```js\nconst x = 1;\n```\n", {
      docDir: null,
      blockRemote: true,
      dark: false,
    });
    expect(html).toContain('<div class="code-block"><pre><code');
    expect(html).toContain('<button class="code-copy"');
  });

  it("普通段落不包装", async () => {
    const html = await renderPreview("just a paragraph\n", {
      docDir: null,
      blockRemote: true,
      dark: false,
    });
    expect(html).not.toContain("code-block");
  });
});

describe("代码块复制", () => {
  beforeEach(() => {
    // 即使环境支持富文本写入，代码块也只写纯文本
    vi.stubGlobal("ClipboardItem", class {});
  });

  it("点击按钮只写入纯文本，不带富文本", async () => {
    const clip = stubClipboard();
    const host = mountPreview(
      await renderPreview("```js\nconst x = 1;\nconst y = 2;\n```\n", {
        docDir: null,
        blockRemote: true,
        dark: false,
      }),
    );
    attachCodeCopy(host);
    clickBtn(host.querySelector(".code-copy")!);
    await vi.waitFor(() => expect(clip.writeText).toHaveBeenCalledWith("const x = 1;\nconst y = 2;"));
    expect(clip.write).not.toHaveBeenCalled();
    // 点击后按钮进入"已复制"反馈态
    await vi.waitFor(() =>
      expect(host.querySelector(".code-copy")!.classList.contains("copied")).toBe(true),
    );
  });

  it("复制内容是代码原文，不受查找高亮影响", async () => {
    const clip = stubClipboard();
    document.body.innerHTML = `<div class="code-block"><pre><code>foo <mark class="preview-find-hit">bar</mark> baz</code></pre><button class="code-copy" type="button"></button></div>`;
    const btn = document.querySelector<HTMLElement>(".code-copy")!;
    const ok = await copyCodeBlock(btn);
    expect(ok).toBe(true);
    expect(clip.writeText).toHaveBeenCalledWith("foo bar baz");
    expect(clip.write).not.toHaveBeenCalled();
  });

  it("写入失败时按钮旁显示「复制失败」，不进入已复制状态", async () => {
    const clip = stubClipboard();
    clip.writeText.mockRejectedValue(new Error("denied"));
    const host = mountPreview(
      `<div class="code-block"><pre><code>x</code></pre><button class="code-copy" type="button"><span class="copy-hint"></span></button></div>`,
    );
    attachCodeCopy(host);
    const btn = host.querySelector<HTMLElement>(".code-copy")!;
    clickBtn(btn);
    await vi.waitFor(() => expect(btn.classList.contains("copy-failed")).toBe(true));
    expect(btn.querySelector(".copy-hint")!.textContent).toBe("复制失败");
    expect(btn.classList.contains("copied")).toBe(false);
  });

  it("反馈状态过一会儿自动恢复", async () => {
    vi.useFakeTimers();
    try {
      stubClipboard();
      document.body.innerHTML = `<div class="code-block"><pre><code>x</code></pre><button class="code-copy" type="button"><span class="copy-hint"></span></button></div>`;
      const btn = document.querySelector<HTMLElement>(".code-copy")!;
      const block = document.querySelector<HTMLElement>(".code-block")!;
      attachCodeCopy(block);

      clickBtn(btn);
      await vi.advanceTimersByTimeAsync(0);
      expect(btn.classList.contains("copied")).toBe(true);
      await vi.advanceTimersByTimeAsync(1700);
      expect(btn.classList.contains("copied")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("按钮不在 .code-block 内时不复制", async () => {
    const clip = stubClipboard();
    document.body.innerHTML = `<div><button class="code-copy" type="button"></button></div>`;
    const btn = document.querySelector<HTMLElement>(".code-copy")!;
    expect(await copyCodeBlock(btn)).toBe(false);
    expect(clip.write).not.toHaveBeenCalled();
    expect(clip.writeText).not.toHaveBeenCalled();
  });

  it("点击委托只响应 .code-copy，解绑后失效", async () => {
    const clip = stubClipboard();
    const host = mountPreview(
      await renderPreview("一段说明文字\n\n```\nhello\n```\n", {
        docDir: null,
        blockRemote: true,
        dark: false,
      }),
    );
    const detach = attachCodeCopy(host);

    clickBtn(host.querySelector(".preview-content p")!);
    expect(clip.writeText).not.toHaveBeenCalled();

    clickBtn(host.querySelector(".code-copy")!);
    await vi.waitFor(() => expect(clip.writeText).toHaveBeenCalledTimes(1));

    detach();
    clickBtn(host.querySelector(".code-copy")!);
    // 等一拍微任务，确认没有新增调用
    await new Promise((r) => setTimeout(r, 0));
    expect(clip.writeText).toHaveBeenCalledTimes(1);
  });
});
