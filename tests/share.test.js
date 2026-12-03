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
    clientWidth: 900, clientHeight: 600,   // 供 layout/virtualPaginate 使用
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
const longTimers = [];   // 长延时（兜底）回调：不立即执行，交给用例按需触发
const sandbox = {
  console,
  TextDecoder, TextEncoder,  // 浏览器原生，node vm 沙箱需显式注入
  btoa: (s) => Buffer.from(s, "binary").toString("base64"),
  atob: (s) => Buffer.from(s, "base64").toString("binary"),
  // 短延时（让出一帧）立即执行，长延时（1200/1500ms 兜底）收集起来，
  // 否则兜底会同步触发，测不出"等 restore 再渲染"的行为。
  setTimeout: (fn, ms) => {
    if (!ms || ms <= 100) { try { fn(); } catch (_) {} }
    else longTimers.push(fn);
    return 0;
  },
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
// 保留原始实现，后面的首屏渲染回归测试要用真实 loadBook。
const realLoadBook = sandbox.loadBook;
const realShowLoading = sandbox.showLoading;
const realShowWelcome = sandbox.showWelcome;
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

// --- 3) 换书竞态回归：旧书在途的 restore 回复必须被丢弃 ---
// 复现用户报的"新书导入后页码 1 ↔ 9058 来回跳"：旧书轮询发出的 restore
// 回复在换书后才到达，旧实现会把它当成新书的恢复位置，随后新书回复又拉回。
{
  vm.runInContext(`
    state.book = { kind:'txt', title:'新书', chapters:[
      { title:'第0章', lines:['第一行','第二行'] },
      { title:'第967章', lines:['旧书内容片段'] }
    ]};
    state.bookKey = 'new.txt';
    state.chapter = 0; state.page = 0; state.pages = 1;
    state.restoring = true; state.applyingRemote = false;
    state.lastLocalNavAt = 0; state.saved.clear(); state.pageCache = null;
  `, sandbox);

  // 旧书（old.txt）的在途回复：key 不匹配，必须整条忽略
  onMessage("restore|old.txt|1|9058");
  assert.strictEqual(vm.runInContext("state.chapter", sandbox), 0, "旧书回复不得改章节");
  assert.strictEqual(vm.runInContext("state.page", sandbox), 0, "旧书回复不得改页码");
  assert.strictEqual(vm.runInContext("state.restoring", sandbox), true, "旧书回复不得解除恢复等待");

  // 新书自己的回复：正常应用并结束等待
  onMessage("restore|new.txt|1|0");
  assert.strictEqual(vm.runInContext("state.chapter", sandbox), 1, "新书回复应生效");
  assert.strictEqual(vm.runInContext("state.restoring", sandbox), false, "新书回复应结束恢复等待");
  console.log("PASS: 换书后旧书在途 restore 回复被丢弃，页码不再来回跳");
}

// --- 4) 换书后分页缓存不得复用上一本书 ---
{
  assert.strictEqual(
    vm.runInContext("state.pageCache && state.pageCache.book", sandbox),
    "new.txt", "分页缓存应记录当前书 key");
  vm.runInContext(`
    state.book = { kind:'txt', title:'另一本', chapters:[{ title:'c', lines:['x'] }] };
    state.bookKey = 'other.txt'; state.chapter = 0; state.page = 0;
    layout(true);   // 保留旧缓存，验证书 key 校验会使其失效并重算
  `, sandbox);
  assert.strictEqual(
    vm.runInContext("state.pageCache.book", sandbox),
    "other.txt", "换书后必须重算分页，不能复用旧书缓存");
  console.log("PASS: 换书后分页缓存按书身份失效");
}

// --- 5) 打开书先等存档，再一次性渲染到恢复页 ---
// 回归用户报的"打开项目后阅读界面没有直接指到进度、有延时"：旧实现先
// openChapter(0) 渲染第 1 页并隐藏遮罩，等 restore 回复到了才跳，观感是
// 先停在第一页、过一会儿才跳到存档页。现在必须等回复到位再渲染。
(async () => {
  sandbox.loadBook = realLoadBook;
  sandbox.showLoading = realShowLoading;
  sandbox.showWelcome = realShowWelcome;

  const lines = [];
  for (let i = 0; i < 400; i++) lines.push("第 " + i + " 行正文，用来填满多页以验证恢复页码。");
  const bytes = new TextEncoder().encode(lines.join("\n"));

  vm.runInContext(`
    state.book = null; state.bookKey = ''; state.chapter = 0; state.page = 0;
    state.pages = 0; state.saved.clear(); state.pageCache = null;
    state.restoring = false; state.firstRenderPending = false;
    state.sharedKey = ''; state.rawBytes = null; state.applyingRemote = false;
  `, sandbox);
  sent.length = 0;
  elements.get("pages").innerHTML = "";   // 清掉前面用例残留的正文
  elements.get("overlay").style.display = "";

  await sandbox.loadBook({ name: "novel.txt", bytes });

  const overlay = elements.get("overlay");
  const pages = elements.get("pages");
  assert.strictEqual(vm.runInContext("state.firstRenderPending", sandbox), true,
    "解析完成后应停在等待状态，不立即渲染");
  assert.notStrictEqual(overlay.style.display, "none", "恢复前不得隐藏遮罩（否则会看到第 1 页）");
  assert.strictEqual(pages.innerHTML, "", "恢复前不得渲染正文");
  assert(!sent.some(x => x.startsWith("progress|")), "恢复前不得写 progress（会用第 1 页覆盖存档）");

  // wasm 回复存档位置：第 0 章第 2 页
  onMessage("restore|novel.txt|0|2");

  assert.strictEqual(vm.runInContext("state.firstRenderPending", sandbox), false, "收到回复后应结束等待");
  assert.strictEqual(vm.runInContext("state.page", sandbox), 2, "应直接渲染存档页，而不是第 1 页");
  assert.strictEqual(overlay.style.display, "none", "恢复完成后应隐藏遮罩");
  assert(pages.innerHTML.length > 0, "恢复完成后应渲染出正文");
  assert(!sent.some(x => x.startsWith("progress|")), "首屏渲染不得回写 progress");

  // 连通 Rust 回复与页面处理：Rust 侧 restore_reply_carries_the_requested_book_key
  // 保证回复格式为 restore|<book>|<chapter>|<page>；页面按第 2 段过滤。
  // 旧格式（无 book key，restore|0|5）必须被整条忽略，不得当成本书存档。
  const pageBefore = vm.runInContext("state.page", sandbox);
  onMessage("restore|0|5");
  assert.strictEqual(vm.runInContext("state.page", sandbox), pageBefore, "旧格式回复（无 book key）必须被忽略");
  assert.strictEqual(vm.runInContext("state.restoring", sandbox), false, "旧格式回复不得重新进入恢复等待");
  console.log("PASS: 页面只接受 restore|<book>|<ch>|<pg> 格式（与 Rust 回复一致）");
  console.log("PASS: 打开书先等 restore，再直接渲染到存档页（不再先闪第 1 页）");

  // --- 6) 启动时没有共享书 → 立即回落欢迎页，不干等兜底超时 ---
  let welcomed = 0;
  sandbox.showWelcome = () => { welcomed++; };
  vm.runInContext("bootAwaitBook = true", sandbox);
  onMessage("book-current|");
  assert.strictEqual(welcomed, 1, "无共享书应立即显示欢迎页");
  assert.strictEqual(vm.runInContext("bootAwaitBook", sandbox), false, "启动等待应结束");
  console.log("PASS: 启动无共享书时立即回落欢迎页");

  console.log("\n所有共享书回归测试通过");
})();
