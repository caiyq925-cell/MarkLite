/**
 * 预览区表格的「复制 / 放大」按钮。
 *
 * 按钮由 preview.ts 的 wrapTables 注入到每个表格的 .table-block 容器里，本身不挂事件；
 * 这里在预览宿主上做点击委托：
 * - .table-copy  把表格写入剪贴板，同时带两种格式——
 *                text/html 是真正的 <table>，粘到 Word / WPS / Excel 保持表格；
 *                text/plain 是 Markdown 表格源码，粘到文本环境、AI 对话、Markdown 编辑器可还原成表格。
 * - .table-zoom  交给回调打开放大弹层（弹层状态在 App.svelte）。
 */
import { flashCopyResult, writeClipboard } from "./clipboard";
import { ICON_CHECK, ICON_COPY, ICON_ZOOM } from "./preview-icons";

export const TABLE_TOOLS =
  `<div class="table-tools">` +
  `<button class="table-copy" type="button" title="复制表格" aria-label="复制表格">${ICON_COPY}${ICON_CHECK}` +
  `<span class="copy-hint" aria-live="polite"></span></button>` +
  `<button class="table-zoom" type="button" title="放大表格" aria-label="放大表格">${ICON_ZOOM}</button>` +
  `</div>`;

/**
 * 把每个顶层 <table> 包进 .table-block 并注入复制/放大按钮。
 * 用开闭标签计数匹配：嵌套表格随外层一起被包裹，只有最外层带按钮。
 */
export function wrapTables(html: string): string {
  let out = "";
  let cursor = 0;
  let depth = 0;
  for (const m of html.matchAll(/<table\b[^>]*>|<\/table\s*>/gi)) {
    const start = m.index;
    if (m[0][1] !== "/") {
      if (depth === 0) {
        out += html.slice(cursor, start) + `<div class="table-block">`;
        cursor = start;
      }
      depth++;
    } else if (depth > 0) {
      depth--;
      if (depth === 0) {
        const end = start + m[0].length;
        out += html.slice(cursor, end) + TABLE_TOOLS + `</div>`;
        cursor = end;
      }
    }
  }
  return out + html.slice(cursor);
}

type Align = "left" | "center" | "right";

type Slot = { cell: HTMLTableCellElement | null; spanned: boolean };

const EMPTY_SLOT: Slot = { cell: null, spanned: false };

/**
 * 把表格展开成「行 × 列」的格子网格。
 * HTML 表格允许合并单元格，Markdown 不支持：colspan 多出来的位置记为 spanned，
 * rowspan 延伸到下面几行的位置沿用上方那个单元格并记为 spanned，生成 Markdown 时留空。
 */
function layoutTable(table: HTMLTableElement): Slot[][] {
  const grid: Slot[][] = [];
  // 每一列还被上方 rowspan 占着几行，以及占着的是哪个单元格
  const remaining: number[] = [];
  const occupant: (HTMLTableCellElement | null)[] = [];
  for (const row of Array.from(table.rows)) {
    const slots: Slot[] = [];
    let col = 0;
    for (const cell of Array.from(row.cells)) {
      while (remaining[col] > 0) col++;
      const colSpan = Math.max(1, cell.colSpan);
      const rowSpan = Math.max(1, cell.rowSpan);
      for (let k = 0; k < colSpan; k++) {
        slots[col + k] = { cell, spanned: k > 0 };
        // 记满 rowSpan 行：本行结束时统一减 1，剩下的就是它还要往下占的行数
        if (rowSpan > 1) {
          remaining[col + k] = rowSpan;
          occupant[col + k] = cell;
        }
      }
      col += colSpan;
    }
    const width = Math.max(slots.length, remaining.length);
    const line: Slot[] = [];
    for (let c = 0; c < width; c++) {
      line.push(
        slots[c] ??
          (remaining[c] > 0 && occupant[c] ? { cell: occupant[c], spanned: true } : EMPTY_SLOT),
      );
      if (remaining[c] > 0) remaining[c]--;
    }
    grid.push(line);
  }
  return grid;
}

function alignOf(cell: HTMLTableCellElement | null): Align | null {
  // markdown-it 把 GFM 对齐写成内联 style，手写 HTML 表格可能是 align 属性
  const align = (cell?.style.textAlign || cell?.getAttribute("align") || "").toLowerCase();
  return align === "left" || align === "center" || align === "right" ? align : null;
}

function delimiter(align: Align | null): string {
  if (align === "center") return ":---:";
  if (align === "right") return "---:";
  if (align === "left") return ":---";
  return "---";
}

/** 单元格转 Markdown：竖线转义；<br> 还原成字面量（GFM 单元格里不能真实换行） */
function cellToMarkdown(cell: HTMLTableCellElement): string {
  const clone = cell.cloneNode(true) as HTMLElement;
  const BR = "\u0000";
  clone.querySelectorAll("br").forEach((br) => br.replaceWith(BR));
  return (clone.textContent ?? "")
    .replace(/\s+/g, " ")
    .trim()
    .split(BR)
    .join("<br>")
    .replace(/\|/g, "\\|");
}

/** 表格转 Markdown 表格源码；第一行当表头（GFM 表格必须有表头），对齐方式取自表头单元格 */
export function tableToMarkdown(table: HTMLTableElement): string {
  const grid = layoutTable(table);
  if (!grid.length) return "";
  const width = Math.max(...grid.map((line) => line.length));
  const fmt = (cells: string[]) => `| ${cells.join(" | ")} |`;
  const lines = grid.map((line) =>
    fmt(
      Array.from({ length: width }, (_, c) => {
        const slot = line[c] ?? EMPTY_SLOT;
        return slot.cell && !slot.spanned ? cellToMarkdown(slot.cell) : "";
      }),
    ),
  );
  const head = grid[0];
  lines.splice(
    1,
    0,
    fmt(Array.from({ length: width }, (_, c) => delimiter(alignOf(head[c]?.cell ?? null)))),
  );
  return lines.join("\n");
}

/** 复制用的 HTML：克隆表格并剥掉预览查找的 mark 高亮；不带预览区样式，粘过去用目标程序默认表格样式 */
export function tableToHtml(table: HTMLTableElement): string {
  const clone = table.cloneNode(true) as HTMLElement;
  clone.querySelectorAll("mark").forEach((m) => m.replaceWith(...m.childNodes));
  return clone.outerHTML;
}

/** 把表格以 HTML + Markdown 两种格式写入剪贴板；成功返回 true */
export function copyTable(table: HTMLTableElement): Promise<boolean> {
  return writeClipboard(tableToMarkdown(table), tableToHtml(table));
}

/** 在预览宿主上挂表格按钮的点击委托，放大按钮交给 onZoom；返回解绑函数 */
export function attachTableTools(
  host: HTMLElement,
  onZoom: (table: HTMLTableElement, btn: HTMLElement) => void,
): () => void {
  const onClick = (e: MouseEvent) => {
    const target = e.target as Element | null;
    const copyBtn = target?.closest?.<HTMLElement>(".table-copy");
    const zoomBtn = target?.closest?.<HTMLElement>(".table-zoom");
    const btn = copyBtn ?? zoomBtn;
    if (!btn || !host.contains(btn)) return;
    const table = btn.closest(".table-block")?.querySelector<HTMLTableElement>(":scope > table");
    if (!table) return;
    e.preventDefault();
    if (copyBtn) {
      void copyTable(table).then((ok) => flashCopyResult(copyBtn, ok));
    } else {
      onZoom(table, zoomBtn!);
    }
  };
  host.addEventListener("click", onClick);
  return () => host.removeEventListener("click", onClick);
}
