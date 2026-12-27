import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (p: string) => `asset://localhost/${encodeURIComponent(p)}`,
}));

import {
  attachTableTools,
  copyTable,
  tableToHtml,
  tableToMarkdown,
  wrapTables,
} from "./table-tools";
import { renderMarkdown, renderPreview } from "./preview";

class FakeClipboardItem {
  constructor(public data: Record<string, Blob>) {}
  getType(type: string): Blob {
    const blob = this.data[type];
    if (!blob) throw new Error(`no data for ${type}`);
    return blob;
  }
}

function stubClipboard(): { write: ReturnType<typeof vi.fn>; writeText: ReturnType<typeof vi.fn> } {
  const stub = {
    write: vi.fn().mockResolvedValue(undefined),
    writeText: vi.fn().mockResolvedValue(undefined),
  };
  Object.defineProperty(navigator, "clipboard", { value: stub, configurable: true });
  return stub;
}

function blobText(item: FakeClipboardItem, type: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onload = () => resolve(fr.result as string);
    fr.onerror = () => reject(fr.error);
    fr.readAsText(item.getType(type));
  });
}

/** 第 n 次 write() 传进去的 ClipboardItem（新写法是序列，旧写法是单个） */
function written(clip: { write: ReturnType<typeof vi.fn> }, call = 0): FakeClipboardItem {
  const arg = clip.write.mock.calls[call][0] as FakeClipboardItem | FakeClipboardItem[];
  return Array.isArray(arg) ? arg[0] : arg;
}

/** 把 HTML 片段解析成游离节点（和弹层里重建表格的方式一致） */
function parse<T extends Element>(html: string): T {
  const tpl = document.createElement("template");
  tpl.innerHTML = html;
  return tpl.content.firstElementChild as T;
}

function click(elm: Element): void {
  elm.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, button: 0 }));
}

/** 渲染一个 Markdown 表格并解析成游离节点（和弹层里重建表格的方式一致） */
function mdTable(src: string): HTMLTableElement {
  return parse(renderMarkdown(src).match(/<table>[\s\S]*?<\/table>/)![0]);
}

describe("wrapTables", () => {
  it("把表格包进 .table-block 并注入复制/放大按钮", async () => {
    const html = await renderPreview("| A | B |\n| --- | --- |\n| 1 | 2 |\n", {
      docDir: null,
      blockRemote: true,
      dark: false,
    });
    expect(html).toContain('<div class="table-block"><table>');
    expect(html).toContain('<div class="table-tools"><button class="table-copy"');
    expect(html).toContain('<button class="table-zoom"');
    // 按钮在表格之后、容器闭合之前
    expect(html.trimEnd()).toMatch(/<\/table><div class="table-tools">[\s\S]*<\/div><\/div>$/);
  });

  it("没有表格时原样返回", () => {
    expect(wrapTables("<p>a</p><pre><code>&lt;table&gt;</code></pre>")).toBe(
      "<p>a</p><pre><code>&lt;table&gt;</code></pre>",
    );
  });

  it("多个表格各自包裹，文字不丢", () => {
    const out = wrapTables("<p>x</p><table><tr><td>1</td></tr></table><p>y</p><table><tr><td>2</td></tr></table><p>z</p>");
    expect(out.match(/class="table-block"/g)).toHaveLength(2);
    expect(out).toContain("<p>x</p>");
    expect(out).toContain("<p>y</p>");
    expect(out).toContain("<p>z</p>");
    expect(out).toContain("<td>1</td>");
    expect(out).toContain("<td>2</td>");
  });

  it("嵌套表格只包最外层一次", () => {
    const out = wrapTables("<table><tr><td><table><tr><td>in</td></tr></table></td></tr></table>");
    expect(out.match(/class="table-block"/g)).toHaveLength(1);
    expect(out.match(/class="table-tools"/g)).toHaveLength(1);
    expect(out.startsWith('<div class="table-block"><table>')).toBe(true);
    // 按钮跟在最外层表格之后，而不是内层表格之后
    expect(out).toContain('</table></td></tr></table><div class="table-tools">');
  });
});

describe("tableToMarkdown", () => {
  it("GFM 表格还原成带对齐的 Markdown 源码", () => {
    const table = mdTable("| 左 | 中 | 右 | 默认 |\n| :-- | :-: | --: | --- |\n| 1 | 2 | 3 | 4 |");
    expect(tableToMarkdown(table)).toBe(
      ["| 左 | 中 | 右 | 默认 |", "| :--- | :---: | ---: | --- |", "| 1 | 2 | 3 | 4 |"].join("\n"),
    );
  });

  it("单元格里的竖线转义，<br> 保留，行内标记取纯文本", () => {
    const table = mdTable("| a | b |\n| --- | --- |\n| x \\| y | **粗**<br>换行 |");
    expect(tableToMarkdown(table)).toBe(
      ["| a | b |", "| --- | --- |", "| x \\| y | 粗<br>换行 |"].join("\n"),
    );
  });

  it("行内代码等查找高亮不影响内容", () => {
    const table = parse<HTMLTableElement>(
      "<table><thead><tr><th>a</th></tr></thead><tbody><tr><td>fo<mark>o</mark></td></tr></tbody></table>",
    );
    expect(tableToMarkdown(table)).toBe("| a |\n| --- |\n| foo |");
  });

  it("没有表头的 HTML 表格把第一行当表头", () => {
    const table = parse<HTMLTableElement>(
      "<table><tr><td>名</td><td>值</td></tr><tr><td>a</td><td>1</td></tr></table>",
    );
    expect(tableToMarkdown(table)).toBe("| 名 | 值 |\n| --- | --- |\n| a | 1 |");
  });

  it("缺格子的行补空，保证每行列数一致", () => {
    const table = parse<HTMLTableElement>(
      "<table><thead><tr><th>a</th><th>b</th><th>c</th></tr></thead><tbody><tr><td>1</td></tr></tbody></table>",
    );
    expect(tableToMarkdown(table)).toBe("| a | b | c |\n| --- | --- | --- |\n| 1 |  |  |");
  });

  it("合并单元格（colspan / rowspan）的位置留空，不串列", () => {
    const table = parse<HTMLTableElement>(
      "<table>" +
        "<tr><td colspan=\"2\">ab</td><td>c</td></tr>" +
        "<tr><td rowspan=\"2\">x</td><td>y</td><td>z</td></tr>" +
        "<tr><td>y2</td><td>z2</td></tr>" +
        "</table>",
    );
    expect(tableToMarkdown(table)).toBe(
      ["| ab |  | c |", "| --- | --- | --- |", "| x | y | z |", "|  | y2 | z2 |"].join("\n"),
    );
  });

  it("手写 HTML 的 align 属性也能识别", () => {
    const table = parse<HTMLTableElement>(
      "<table><tr><th align=\"right\">a</th></tr><tr><td>1</td></tr></table>",
    );
    expect(tableToMarkdown(table)).toBe("| a |\n| ---: |\n| 1 |");
  });

  it("空表格返回空串", () => {
    expect(tableToMarkdown(parse("<table></table>"))).toBe("");
  });
});

describe("复制表格", () => {
  beforeEach(() => {
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
  });

  it("同时写入 HTML 表格和 Markdown 源码两种格式", async () => {
    const clip = stubClipboard();
    const table = mdTable("| 名称 | 数量 |\n| --- | ---: |\n| 苹果 | 3 |");
    expect(await copyTable(table)).toBe(true);
    expect(clip.write).toHaveBeenCalledTimes(1);
    // 先按序列写（新版 Chromium 只接受可迭代的 ClipboardItem）
    expect(Array.isArray(clip.write.mock.calls[0][0])).toBe(true);
    const item = written(clip);
    expect(await blobText(item, "text/plain")).toBe(
      "| 名称 | 数量 |\n| --- | ---: |\n| 苹果 | 3 |",
    );
    const html = await blobText(item, "text/html");
    expect(html).toContain("<table>");
    expect(html).toContain("<td>苹果</td>");
    expect(html).not.toContain("table-tools");
  });

  it("HTML 里剥掉预览查找的 mark 高亮", async () => {
    const clip = stubClipboard();
    const table = parse<HTMLTableElement>(
      "<table><thead><tr><th>a</th></tr></thead><tbody><tr><td>fo<mark class=\"preview-find-hit\">o</mark></td></tr></tbody></table>",
    );
    await copyTable(table);
    const html = await blobText(written(clip), "text/html");
    expect(html).toContain("<td>foo</td>");
    expect(html).not.toContain("<mark");
  });

  it("旧版内核拒绝序列写法时，回退成单个 ClipboardItem 再写一次", async () => {
    const clip = stubClipboard();
    clip.write
      .mockRejectedValueOnce(new TypeError("parameter 1 is not of type 'ClipboardItem'"))
      .mockResolvedValueOnce(undefined);
    expect(await copyTable(mdTable("| a |\n| --- |\n| 1 |"))).toBe(true);
    expect(clip.write).toHaveBeenCalledTimes(2);
    expect(Array.isArray(clip.write.mock.calls[1][0])).toBe(false);
    expect(clip.writeText).not.toHaveBeenCalled();
  });

  it("两种写法都被拒绝时降级为只写 Markdown 纯文本", async () => {
    const clip = stubClipboard();
    clip.write.mockRejectedValue(new TypeError("no rich text"));
    expect(await copyTable(mdTable("| a |\n| --- |\n| 1 |"))).toBe(true);
    expect(clip.write).toHaveBeenCalledTimes(2);
    expect(clip.writeText).toHaveBeenCalledWith("| a |\n| --- |\n| 1 |");
  });

  it("不支持 ClipboardItem 时降级为只写 Markdown 纯文本", async () => {
    vi.stubGlobal("ClipboardItem", undefined);
    const clip = stubClipboard();
    expect(await copyTable(mdTable("| a |\n| --- |\n| 1 |"))).toBe(true);
    expect(clip.write).not.toHaveBeenCalled();
    expect(clip.writeText).toHaveBeenCalledWith("| a |\n| --- |\n| 1 |");
  });

  it("写入失败返回 false", async () => {
    const clip = stubClipboard();
    clip.write.mockRejectedValue(new Error("rich failed"));
    clip.writeText.mockRejectedValue(new Error("denied"));
    expect(await copyTable(mdTable("| a |\n| --- |\n| 1 |"))).toBe(false);
  });
});

describe("attachTableTools", () => {
  beforeEach(() => {
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
  });

  function mount(): { host: HTMLElement; tools: HTMLElement } {
    document.body.innerHTML = `<div class="preview-host"><div class="preview-content">${wrapTables(
      renderMarkdown("| a | b |\n| --- | --- |\n| 1 | 2 |"),
    )}</div></div>`;
    const host = document.querySelector<HTMLElement>(".preview-host")!;
    return { host, tools: host.querySelector<HTMLElement>(".table-tools")! };
  }

  it("点击复制按钮复制所在表格并进入已复制状态", async () => {
    const clip = stubClipboard();
    const { host, tools } = mount();
    attachTableTools(host, () => {});
    click(tools.querySelector(".table-copy")!);
    await vi.waitFor(() => expect(clip.write).toHaveBeenCalledTimes(1));
    expect(await blobText(written(clip), "text/plain")).toBe(
      "| a | b |\n| --- | --- |\n| 1 | 2 |",
    );
    await vi.waitFor(() => expect(tools.querySelector(".table-copy")!.classList.contains("copied")).toBe(true));
  });

  it("复制失败时显示提示并保持工具条可见的反馈类", async () => {
    const clip = stubClipboard();
    clip.write.mockRejectedValue(new Error("x"));
    clip.writeText.mockRejectedValue(new Error("denied"));
    const { host, tools } = mount();
    attachTableTools(host, () => {});
    click(tools.querySelector(".table-copy")!);
    await vi.waitFor(() => expect(tools.querySelector(".table-copy")!.classList.contains("copy-failed")).toBe(true));
    expect(tools.querySelector(".copy-hint")!.textContent).toBe("复制失败");
  });

  it("点击放大按钮把表格和按钮交给回调", () => {
    const clip = stubClipboard();
    const { host, tools } = mount();
    const onZoom = vi.fn();
    attachTableTools(host, onZoom);
    click(tools.querySelector(".table-zoom")!);
    expect(onZoom).toHaveBeenCalledTimes(1);
    expect(onZoom.mock.calls[0][0]).toBe(host.querySelector("table"));
    expect(onZoom.mock.calls[0][1]).toBe(tools.querySelector(".table-zoom"));
    expect(clip.write).not.toHaveBeenCalled();
    expect(clip.writeText).not.toHaveBeenCalled();
  });

  it("点表格本身不触发，解绑后失效", async () => {
    const clip = stubClipboard();
    const { host, tools } = mount();
    const onZoom = vi.fn();
    const detach = attachTableTools(host, onZoom);

    click(host.querySelector("td")!);
    await new Promise((r) => setTimeout(r, 0));
    expect(clip.write).not.toHaveBeenCalled();
    expect(onZoom).not.toHaveBeenCalled();

    detach();
    click(tools.querySelector(".table-zoom")!);
    click(tools.querySelector(".table-copy")!);
    await new Promise((r) => setTimeout(r, 0));
    expect(onZoom).not.toHaveBeenCalled();
    expect(clip.write).not.toHaveBeenCalled();
  });
});

describe("tableToHtml", () => {
  it("输出干净的表格 HTML", () => {
    const table = mdTable("| a |\n| --- |\n| 1 |");
    expect(tableToHtml(table)).toMatch(/^<table>[\s\S]*<td>1<\/td>[\s\S]*<\/table>$/);
  });
});
