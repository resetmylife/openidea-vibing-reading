// 回归测试：跨窗口共享书的加载链路（web/index.html 的真实函数，非复制逻辑）。
// 运行：node tests/share.test.js
// 覆盖维护者提出的两处 P2：
//   1) EPUB 跨窗口加载后仍保持 kind=epub 与原始 bookKey（进度 key 不变）
//   2) 重组 buffer 按解码后字节精确分配，无尾部 NUL；单块/多块往返字节完全一致
const fs = require("fs");
const vm = require("vm");
const path = require("path");
const assert = require("assert");

const html = fs.readFileSync(path.join(__dirname, "..", "web", "index.html"), "utf8");
const m = html.match(/<script>([\s\S]*?)<\/script>/);
assert(m, "index.html 内联脚本未找到");

// ---- 最小 DOM / 桥接 mock ----
function makeEl() {
  const base = {
    style: {},
    classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
    children: [],
    dataset: {},
    value: "", innerHTML: "", textContent: "",
    disabled: false, hidden: false, checked: false,
    addEventListener() {}, removeEventListener() {},
    appendChild(c) { this.children.push(c); return c; },
    removeChild() {}, insertBefore(c) { return c; },
    setAttribute() {}, getAttribute() { return null; }, removeAttribute() {},
    querySelector() { return makeEl(); }, querySelectorAll() { return []; },
    focus() {}, blur() {}, click() {}, select() {}, scrollIntoView() {},
    getBoundingClientRect() { return { width: 900, height: 600, top: 0, left: 0 }; },
  };
  return new Proxy(base, {
    get(t, k) {
      if (k in t) return t[k];
      if (typeof k === "symbol") return undefined;
      return () => {};
    },
    set(t, k, v) { t[k] = v; return true; },
  });
}

const elements = new Map();
let onMessage = null;
const sent = [];
const sandbox = {
  console,
  TextDecoder, TextEncoder,  // 浏览器原生，node vm 沙箱需显式注入
  btoa: (s) => Buffer.from(s, "binary").toString("base64"),
  atob: (s) => Buffer.from(s, "base64").toString("binary"),
  setTimeout: (fn) => { try { fn(); } catch (_) {} return 0; },
  clearTimeout() {},
  setInterval: () => 0,
  clearInterval() {},
  requestAnimationFrame: (fn) => { try { fn(0); } catch (_) {} return 0; },
  cancelAnimationFrame() {},
  document: {
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, makeEl());
      return elements.get(id);
    },
    createElement() { return makeEl(); },
    documentElement: { style: {} },
    body: makeEl(),
    querySelector() { return makeEl(); },
    addEventListener() {},
  },
  window: {
    addEventListener() {},
    openidea: {
      onMessage(cb) { onMessage = cb; },
      postMessage(msg) { sent.push(msg); },
      document: { size: async () => 0, name: "book", readRange: async () => [] },
      openFile: async () => null,
    },
  },
};
vm.createContext(sandbox);
vm.runInContext(m[1], sandbox, { filename: "index.html" });
assert(onMessage, "wasm 回复回调未注册");

// 捕获 finishPull -> loadBook 的参数；屏蔽无关 DOM 副作用。
let captured = null;
sandbox.loadBook = (file) => { captured = file; return Promise.resolve(); };
sandbox.showLoading = () => {};
sandbox.showWelcome = () => {};

// 驱动一次共享书拉取：book-meta 回复可乱序，book-chunk 按索引回填。
function pull(key, chunks, name, kind, parts) {
  captured = null;
  sandbox.pullSharedBook(key);
  onMessage(`book-meta|${chunks}|${name}|${kind}`);
  const order = parts.map((_, i) => i).reverse(); // 逆序发送，验证按索引回填
  for (const i of order) onMessage(`book-chunk|${i}|${parts[i]}`);
  assert(captured, "loadBook 未被调用");
  return captured;
}

function fill(size) {
  const src = new Uint8Array(size);
  let x = 0x1234567;
  for (let i = 0; i < size; i++) { x = (x * 1103515245 + 12345) & 0x7fffffff; src[i] = x & 0xff; }
  return src;
}
function split(src, n) {
  const step = Math.ceil(src.length / n);
  const parts = [];
  for (let i = 0; i < src.length; i += step) {
    parts.push(sandbox.bytesToBase64(src.subarray(i, Math.min(src.length, i + step))));
  }
  assert.strictEqual(parts.length, n, `分块数应为 ${n}`);
  return parts;
}
function assertBytesEqual(actual, expected, label) {
  assert.strictEqual(actual.length, expected.length, `${label}: 长度不符（尾部 NUL?）`);
  for (let i = 0; i < expected.length; i++) {
    if (actual[i] !== expected[i]) {
      assert.fail(`${label}: 第 ${i} 字节不符 ${actual[i]} != ${expected[i]}`);
    }
  }
}

// --- 1) EPUB 跨窗口加载/恢复回归（用仓库真实样书 sample-book.epub 的字节）---
// 显示标题 "sample-book" 不带 .epub 后缀，且与原 key 不同。
// 真实 EPUB 解析依赖 IDE 的 DOMParser（node 沙箱无法完整模拟），此处聚焦 bug 根因：
// finishPull 必须把原始 kind/key 传给 loadBook，否则 loadBook 只能按显示标题
// 的扩展名判类型（把 EPUB 当 TXT）并用错误的 key 恢复进度。
{
  const epub = fs.readFileSync(path.join(__dirname, "..", "samples", "sample-book.epub"));
  const src = new Uint8Array(epub);
  const key = "sample-book.epub";
  const got = pull(key, 2, "sample-book", "epub", split(src, 2));
  assert.strictEqual(got.key, key, "EPUB 原始 bookKey 应保留（进度 key 不变）");
  assert.strictEqual(got.kind, "epub", "EPUB 类型应保留（不能被当 TXT）");
  assertBytesEqual(got.bytes, src, "真实样书 EPUB 跨窗口往返");
  console.log("PASS: 真实 sample-book.epub 字节跨窗口保留 kind 与原 bookKey");
}

// --- 2) base64 往返字节精确（单块 / 多块，含 15–20MiB TXT）---
const cases = [
  { size: 32, chunks: 1, label: "32B 单块" },
  { size: 15 * 1024 * 1024 + 7, chunks: 1, label: "15MiB+7 单块" },
  { size: 15 * 1024 * 1024 + 7, chunks: 5, label: "15MiB+7 五块" },
  { size: 19 * 1024 * 1024 + 123, chunks: 5, label: "19MiB+123 五块（乱序）" },
];
for (const c of cases) {
  const src = fill(c.size);
  const got = pull("big.txt", c.chunks, "big", "txt", split(src, c.chunks));
  assert.strictEqual(got.kind, "txt", `${c.label}: kind`);
  assertBytesEqual(got.bytes, src, c.label);
  console.log(`PASS: ${c.label} 字节完全相等（${got.bytes.length} 字节）`);
}

console.log("\n所有共享书回归测试通过");
