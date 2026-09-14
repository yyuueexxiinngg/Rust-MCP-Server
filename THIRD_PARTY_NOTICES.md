# 第三方许可证声明 / Third-Party Notices

本仓库包含源自下列第三方项目的内容，其版权与许可证声明如下。本文件按各组件的许可证要求列出第三方组件与归属，并随软件的所有副本与实质性部分一并保留相应的「版权声明」与「许可证全文」。

## Kimi Code 0.41.0

- 项目：Kimi Code 0.41.0
- 来源路径：`packages/agent-core/src/tools/builtin/web/`
- 许可证：MIT License
- 版权：Copyright (c) 2026 Moonshot AI

### 涉及本仓库的文件

| 本仓库文件 | 涉及内容 | 性质 |
|------------|----------|------|
| `src/mcp/tools/web_search.rs` | 搜索错误分类的四个前缀文案（`Search timed out:`、`Search failed (network):`、`Search failed (authentication):`、`Search failed:`） | 与 Kimi Code `web-search.ts` 中 `classifySearchError` 的文案逐字相同；该文件头部已附 MIT 声明 |
| `src/mcp/tools/web_fetch.rs` | `extract_mode=text` 对 `text/plain`、`text/markdown` 响应原样返回（passthrough）的设计思路 | 设计思路借鉴，未逐字复制代码或文案 |
| `src/mcp/tools/web_fetch.rs` | 重定向安全跟随：手动逐跳跟随 + 每跳全量 SSRF 重校验 + 每跳按该跳解析出的地址重新 pinning；状态集 `{301,302,303,307,308}`；超额文案 `Too many redirects (limit <N>) while fetching '<url>'` | 算法结构与状态集参照 Kimi Code `packages/agent-core/src/tools/providers/local-fetch-url.ts:275-311`（其跳数上限为 10，本仓库取 5）；错误文案与 Kimi 的 `Too many redirects while fetching "<url>" (limit <N>).` 为同义改写（语序与标点不同），按字符串粒度记录于此 |
| `src/mcp/tools/mod.rs`、`src/mcp/handler.rs`、`src/web/handlers.rs`、`src/web/static/script.js`（工具描述文案） | 工具描述文案（TOOLS / handler / WebUI usage / i18n）参考 Kimi Code `web-search.md`、`fetch-url.md` 改写；含少量近逐字短语（如 `short summaries, not full page content`、`the few URLs you actually need`） | 改写借鉴，非逐字整段复制（短功能短语） |

## Rust 依赖（Rust dependencies）

- `dom_smoothie` 0.18.1（crates.io）— 许可证：MIT License，Copyright (c) 2024 Mykola Humanov；项目主页：https://github.com/niklak/dom_smoothie
  - 用途：`src/mcp/tools/web_fetch.rs` 的 `extract_mode=text` 正文抽取（Readability 移植）；`Cargo.toml` 声明 `dom_smoothie = "0.18"`（锁定 0.18.1）。
  - 传递依赖许可证面（`cargo metadata` 全树 60 包复核）：MIT 系（`dom_query`/`gjson`/`html-escape` 等）、MIT OR Apache-2.0（`html5ever` 等）、Apache-2.0、Zlib、`(MIT OR Apache-2.0) AND Unicode-3.0`、MPL-2.0（`cssparser` / `cssparser-macros` / `dtoa-short` / `selectors`——四项均无 Exhibit B 应用性声明，按 MPL-2.0 §3.3 Secondary License 路径与 GPL-3.0 兼容），全树无 `-sys`/`cc`/`bindgen`（纯 Rust）。详见 `shared/reviews/webpair-p2-scheme-review.md` §2.1。

## PDFium（内嵌二进制资产 / Embedded binary asset）

- 项目：PDFium（Chromium PDF 引擎），通过 [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) 预编译发行版获取
- 发行标签：`chromium/7881`（非 V8 构建），下载地址 `https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F7881`
- 许可证：`Apache-2.0 OR BSD-3-Clause (+ third party licenses)`（见上游仓库 `LICENSE`）
- 用途：`Office` 工具 `operation="read", read_mode="images"`（`file_type="pdf"`）的页渲染引擎——DLL 以 zstd 压缩体内嵌于 exe，首次使用时解压到当前用户私有临时目录 `<系统临时目录>/rust-mcp-server-pdfium/<arch>-<sha256 前 12 位>/pdfium.dll` 并按绝对路径动态装入
- 本仓库文件：`assets/pdfium/x64/pdfium.dll.zst`、`assets/pdfium/x86/pdfium.dll.zst`（入库）；同目录 `pdfium.dll` 为构建期工作文件（未入库，可由 `.zst` 还原）

### 完整性哈希（哈希锚点 / hash anchors）

| 架构 | 上游原件 SHA256（来源溯源） | 改写后 SHA256（嵌入体期望值） | 载荷大小 |
|------|------------------------------|-------------------------------|----------|
| x64 | `79d4676b656cfb1abcea88f9ade3b4b0826c5200382db5f4ec72a636c598c118` | `83681e0d11dbfd88f10a2af36b7298451ffacc0ed88405a86502df74caa93d7d` | 7,211,520 B |
| x86 | `6c6a1efa0079a01395ae88c01b1f976223ee4d4018c4e5c077903d5f768e95e4` | `55a6e3c9256fd7248edab57b6d59126cbebf2ebf9e9fccbbe088961e94d07013` | 6,710,272 B |

### 修改说明（Modification notice）

- 上游 DLL 的 PE 头「最低子系统版本」为 `10.0`（Windows 10），Windows 7 加载器可能据此拒绝加载。构建期（`build.rs`）将其改写为 `6.1`（Windows 7），**仅改动 PE OptionalHeader 中 MajorSubsystemVersion/MinorSubsystemVersion 共 4 个字节**（偏移 `e_lfanew + 72`；7881 两个架构均为 `0xC0`），文件大小不变；上游 DLL 未签名（Security Directory 为空）且 CheckSum 为 0，故改写不破坏签名或校验和。除这 4 字节外，DLL 内容与上游完全一致。
- 构建期与每次装入（含缓存命中）都会重新校验 SHA256（期望值 = 上表「改写后」哈希，由 `build.rs` 生成并在构建期以硬编码哨兵复核），不匹配即拒绝加载或直接使构建失败。

## Windows 7 Compatibility Assets

| Component | Version in repository | License | Upstream |
|---|---|---|---|
| VC-LTL5 (`assets/vc-ltl/{x64,x86}/*.lib`) | v5.3.1 | Eclipse Public License 2.0 (EPL-2.0) | https://github.com/Chuyu-Team/VC-LTL5 （LICENSE 在仓库根） |
| YY-Thunks (`assets/yy-thunks/*.obj`) | v1.2.2 | MIT | https://github.com/Chuyu-Team/YY-Thunks （LICENSE 随 `YY-Thunks-Objs.zip` / `YY-Thunks-Lib.zip` 分发） |

## MIT License 全文

```text
MIT License

Copyright (c) 2026 Moonshot AI

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
