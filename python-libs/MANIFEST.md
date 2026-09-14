# python-libs MANIFEST（第六轮 0.6.0 · r6-python）

> 本目录是 **编译期冻结** 的第三方纯 Python 库源码（`py_freeze!` 只收录 `.py`）。
> `data/` 存放非 `.py` 数据文件（由 `build.rs` 生成 `EMBEDDED_DATA` 索引，运行期经
> `__mcp_embedded_data__` 懒查表取用）；`LICENSES/` 为逐库许可证原文。
>
> 生成：`shared/tmp/r6py/vendor_all.py` + `make_manifest.py`（wheel sha256 为下载原件口径）。

- 发行包：**48**；
  - **wheel 口径（下表逐行合计）**：`.py` 文件 **855**、源码 **10,479,743 B**；
  - **磁盘口径（`python-libs/` 实际入冻结）**：`.py` 文件 **854**、源码 **10,463,709 B**
    （实测 `find python-libs -name "*.py"` 计数与字节合计。与 wheel 口径的差值**精确闭合**：
    10,479,743 − 删除的 `xlrd-2.0.2.data/scripts/runxlrd.py` 16,060 − xlwt 两文件编码归一化净变化（−26，
    即 97,384→97,415 与 5,033→5,028）= **10,463,709**）;
  - 数据文件合计 **707,693 B**（3 个，`include_bytes!` 原样计入）。

## 逐库清单

| 库 | 版本 | 许可证（metadata） | wheel sha256（前 16） | .py | 源码 B | 数据 B | LICENSE 文件 |
|---|---|---|---|---|---|---|---|
| aiofiles | 25.1.0 | Apache-2.0 | `abe311e527c86295` | 10 | 24,919 | 0 | aiofiles-25.1.0-LICENSE, aiofiles-25.1.0-NOTICE |
| anyio | 4.9.0 | MIT | `9f76d541cad6e36a` | 40 | 388,304 | 0 | anyio-4.9.0-LICENSE |
| arrow | 1.4.0 | License :: OSI Approved :: Apache Software License | `749f0769958ebdc7` | 10 | 285,360 | 0 | arrow-1.4.0-LICENSE |
| beautifulsoup4 | 4.15.0 | MIT License | `d6f88de62e1d4e38` | 15 | 397,324 | 0 | beautifulsoup4-4.15.0-AUTHORS, beautifulsoup4-4.15.0-LICENSE |
| certifi | 2026.7.22 | MPL-2.0 | `62f22742b58a1a33` | 5 | 4,198 | 240,216 | certifi-2026.7.22-LICENSE |
| charset-normalizer | 3.5.1 | MIT | `3617ac3cfd8b9888` | 12 | 198,247 | 0 | charset-normalizer-3.5.1-LICENSE |
| colorama | 0.4.6 | License :: OSI Approved :: BSD License | `4f1d9991f5acc0ca` | 13 | 57,543 | 0 | colorama-0.4.6-LICENSE.txt |
| croniter | 6.2.4 | MIT | `8ef3d544107a5c05` | 10 | 213,576 | 0 | croniter-6.2.4-LICENSE |
| h11 | 0.16.0 | MIT | `63cf8bbe7522de3b` | 11 | 93,117 | 0 | h11-0.16.0-LICENSE.txt |
| html5lib | 1.1 | MIT License | `0d78f8fde1c230e9` | 33 | 484,446 | 0 | html5lib-1.1-LICENSE |
| httpcore | 1.0.9 | BSD-3-Clause | `2d400746a40668fc` | 31 | 261,935 | 0 | httpcore-1.0.9-LICENSE.md |
| httpx | 0.28.1 | BSD-3-Clause | `d909fcccc110f8c7` | 23 | 284,396 | 0 | httpx-0.28.1-LICENSE.md |
| humanize | 4.16.0 | MIT | `353eb2f34c09d098` | 7 | 47,596 | 0 | humanize-4.16.0-LICENCE |
| idna | 3.19 | BSD-3-Clause | `815e7be7a7806d54` | 10 | 325,223 | 0 | idna-3.19-LICENSE.md |
| json5 | 0.15.0 | Files: Everything except for the benchmarks/*.json files. | `56636a30c0e8a466` | 7 | 81,918 | 0 | json5-0.15.0-LICENSE |
| loguru | 0.7.3 | License :: OSI Approved :: MIT License | `31a33c10c8e1e104` | 19 | 189,537 | 0 | （wheel 未带，见下） |
| markdown | 3.10.3 | BSD-3-Clause | `fa6c92a00a4a3c98` | 33 | 334,018 | 0 | markdown-3.10.3-LICENSE.md |
| mistune | 3.3.4 | BSD-3-Clause | `ee015381e955e370` | 38 | 194,144 | 0 | mistune-3.3.4-LICENSE |
| packaging | 26.3 | Apache-2.0 OR BSD-2-Clause | `d7193f7c8e4e93f4` | 22 | 481,499 | 0 | packaging-26.3-LICENSE, packaging-26.3-LICENSE.APACHE, packaging-26.3-LICENSE.BSD |
| prettytable | 3.18.0 | BSD-3-Clause | `b3346e0e6f791808` | 5 | 128,110 | 0 | prettytable-3.18.0-LICENSE |
| PyJWT | 2.14.0 | MIT | `ad0cef71c756a56e` | 12 | 112,497 | 0 | PyJWT-2.14.0-AUTHORS.rst, PyJWT-2.14.0-LICENSE |
| pyotp | 2.10.0 | MIT | `1df2f6a1bcc3bb07` | 8 | 18,683 | 0 | pyotp-2.10.0-LICENSE |
| pyparsing | 2.4.7 | MIT License | `ef9d7589ef3c200a` | 1 | 273,365 | 0 | pyparsing-2.4.7-LICENSE |
| python-dateutil | 2.9.0.post0 | Dual License | `a8b2bc7bffae2822` | 18 | 271,736 | 156,400 | python-dateutil-2.9.0.post0-LICENSE |
| python-dotenv | 1.2.3 | BSD-3-Clause | `904552145e8bfed2` | 8 | 32,493 | 0 | python-dotenv-1.2.3-LICENSE |
| python-slugify | 9.0.0 | MIT | `b1180fb0fd6b3590` | 5 | 16,360 | 0 | python-slugify-9.0.0-LICENSE |
| PyYAML | 6.0.3 | MIT | `5fcd34e47f6e0b79` | 18 | 218,908 | 0 | PyYAML-6.0.3-LICENSE |
| qrcode | 8.2 | BSD | `16e64e0716c14960` | 34 | 112,573 | 0 | qrcode-8.2-LICENSE |
| requests | 2.34.2 | Apache-2.0 | `2a0d60c172f83ac6` | 19 | 217,284 | 0 | requests-2.34.2-LICENSE, requests-2.34.2-NOTICE |
| shortuuid | 1.0.13 | BSD-3-Clause | `a482a497300b49b4` | 5 | 15,066 | 0 | （wheel 未带，见下） |
| six | 1.17.0 | MIT | `4721f391ed90541f` | 1 | 34,703 | 0 | six-1.17.0-LICENSE |
| sniffio | 1.3.1 | MIT OR Apache-2.0 | `2f6da418d1f1e0fd` | 5 | 5,325 | 0 | sniffio-1.3.1-LICENSE, sniffio-1.3.1-LICENSE.APACHE2, sniffio-1.3.1-LICENSE.MIT |
| soupsieve | 2.9.2 | MIT | `8089a26fd974ca7a` | 7 | 137,533 | 0 | soupsieve-2.9.2-LICENSE.md |
| sqlparse | 0.6.0 | License :: OSI Approved :: BSD License | `b861c0288ce2fa56` | 21 | 144,693 | 0 | sqlparse-0.6.0-AUTHORS, sqlparse-0.6.0-LICENSE |
| tabulate | 0.10.0 | MIT | `f0b0622e567335c8` | 1 | 108,269 | 0 | tabulate-0.10.0-LICENSE |
| text-unidecode | 1.3 | Artistic License | `1311f10e8b895935` | 1 | 484 | 311,077 | text-unidecode-1.3-LICENSE.txt |
| toml | 0.10.2 | MIT | `806143ae5bfb6a3c` | 5 | 50,660 | 0 | toml-0.10.2-LICENSE |
| tomli | 2.4.1 | MIT | `52c8ef851d9a240f` | 4 | 31,334 | 0 | tomli-2.4.1-LICENSE |
| tomlkit | 0.15.1 | MIT | `177a05aece5a8ca5` | 12 | 202,020 | 0 | tomlkit-0.15.1-LICENSE |
| typing_extensions | 4.16.0 | PSF-2.0 | `481caa481374e813` | 1 | 165,012 | 0 | typing_extensions-4.16.0-LICENSE |
| unidecode | 1.4.0 | GPL | `c3c7606c27503ad8` | 193 | 856,657 | 0 | unidecode-1.4.0-LICENSE |
| urllib3 | 1.26.20 | MIT | `0ed14ccfbf1c30a9` | 39 | 398,123 | 0 | urllib3-1.26.20-LICENSE.txt |
| wcwidth | 0.8.3 | MIT | `d5b73dba6158a595` | 47 | 1,761,022 | 0 | wcwidth-0.8.3-LICENSE |
| webencodings | 0.6.1 | License :: OSI Approved :: BSD License | `7fab6269c8bf237c` | 3 | 22,699 | 0 | webencodings-0.6.1-LICENSE |
| win32-setctime | 1.2.0 | MIT license | `95d644c4e708aba8` | 2 | 2,409 | 0 | win32-setctime-1.2.0-LICENSE |
| xlrd | 2.0.2 | BSD | `ea762c3d29f4cca4` | 11 | 375,215 | 0 | xlrd-2.0.2-LICENSE |
| xlwt | 1.3.0 | BSD | `a082260524678ba4` | 19 | 395,517 | 0 | （wheel 未带，见下） |
| xmltodict | 1.0.4 | MIT | `a4a00d300b0e1c59` | 1 | 23,693 | 0 | xmltodict-1.0.4-LICENSE |

## 数据文件（`data/`，层 1 内嵌表 + 层 2 物化）

| 键（= 内嵌相对路径） | 字节 | 用途 |
|---|---|---|
| `certifi/cacert.pem` | 240,216 | 层 2：Rust 侧物化到系统临时目录，`certifi.where()` 重定向（只被 ssl 的 Rust 侧读取） |
| `dateutil/zoneinfo/dateutil-zoneinfo.tar.gz` | 156,400 | 层 1：`pkgutil.get_data`（gettz） |
| `text_unidecode/data.bin` | 311,077 | 层 1：import 期 `pkgutil.get_data` |

## 依赖补全（非 A1/A2 清单内，但为清单内库可用所必需）

- `win32-setctime 1.2.0`（MIT）：`loguru` 在 Windows 上 **import 期** 强制 `import win32_setctime`
  （`loguru/_ctime_functions.py:57` 模块级调用）——批 0 补充 POC 实测：缺它则 `import loguru` 失败。
- `wcwidth 0.8.3`（MIT）：`prettytable` 的导入期依赖（方案 A1 表已含）。
- `soupsieve`/`charset_normalizer`/`idna`/`urllib3`/`certifi` 等：各库声明的运行时依赖（方案 A1/A2 表已含）。

## 已排除（批 0 补充 POC 实测后的处置；结果回填方案 §3.6）

| 库 | 处置 | 实测依据 |
|---|---|---|
| `click 8.5.0` | **POC ✗ → 不 vendor**（对 D1a 清单的 1 处偏差，见 done 报告） | `click/_compat.py:518` 在 Windows 上**模块级**导入 `_winconsole` → `ctypes.pythonapi.PyObject_GetBuffer` 在 RustPython 下解析失败（`_sys.dllhandle` 不可用）⇒ `ValueError: Library not found`；且 `import httpx` 在 fs 模式因 `httpx/_main.py:8 import click` 逃过 `except ImportError` 而连带失败（sandbox 模式反而正常）。移除后 httpx 两模式均通过 |
| `typer 0.27.2` | 不 vendor（原为「待 POC」） | 依赖 click ⇒ 同根因失败 |
| `sympy 1.14.0` | 不 vendor（原为「待 POC」） | `threading.local` 子类化不可用（`AttributeError: '_global_parameters' object has no attribute '_local__impl'`），与 `rich` 同根因 |
| `feedparser 6.0.14` | 不 vendor（原为「待 POC」） | 缺 `sgmllib3k`（PyPI 仅 sdist）；本机无 Python 层安装路径可补 |
| `chardet` | 不 vendor（D4 拍板） | 改 `charset-normalizer`（MIT、无数据文件） |
| `pytz` | 不 vendor（方案 §3.3 层 3） | 时区数据全为二进制 + Python 层 open，冻结通道不可达；`dateutil tz` 已覆盖 |

## 已知限制（batch 3 E2E 实测）

| 库 | 模式 | 现象 | 归因 |
|---|---|---|---|
| `aiofiles` | sandbox | `import aiofiles` 失败（`aiofiles.tempfile` → `asyncio` → `asyncio.base_events:25 import subprocess`） | **既有** stdlib 限制：sandbox 的 meta_path 拦截器使 `import asyncio` 在 sandbox 模式失败（0.5.0 基线复现一致）。fs 模式正常 |
| `loguru` | sandbox | `loguru` →（Windows）`win32_setctime` → `import ctypes` 被 sandbox 拦截 | sandbox 拦截面既定（ctypes 属被拦模块）。fs 模式正常；本库在 Windows 上必须 win32-setctime（已补全入清单） |
| `anyio` | sandbox | `anyio._core._subprocesses → import subprocess` 被拦（`asyncio` 链条同因） | 同 aiofiles：sandbox 拦 `subprocess` 的直接后果。fs 模式正常 |
| `dotenv` | sandbox | `dotenv.main._walk_to_root:322 if not os.path.exists(path)` 需要"起始目录是否存在"的真实答案 | **固有代价**（P1-1b 判定）：sandbox 谓词返回 `False` 与抛 `OSError` 都会失败 ⇒ 必须进 sandbox 不可用清单。fs 模式正常 |

> **sandbox 不可用清单（终态）**：`anyio` / `aiofiles` / `loguru` / `dotenv`（+ 未 vendor 的 `click`）。
> 其余 **44 个发行包**在 **fs 与 sandbox 两模式均可用**（E2E 矩阵共 43 个条目——`bs4`+`soupsieve`
> 合为一条——112 次执行，见
> `shared/archive/round6-python-recon/e2e-frozen-v2.json`）。`arrow` 曾因修正轮 1 的
> "sandbox 谓词抛错"短暂不可用，修正轮 2 改为**返回 `False`** 后恢复（本行即该判定的依据）。

## vendoring 期删除（1 项）

`xlrd-2.0.2.data/scripts/runxlrd.py`（wheel 的 `.data/scripts` CLI 脚本，非运行期模块）已删除：
`py_freeze!` 会把目录下任意 `.py` 编成冻结模块，该文件会产生不可导入的伪模块名。
因此本目录 `.py` 文件数 = **854**（**MANIFEST 表体 wheel 口径** 855 − 本项 1；`vendor.jsonl` 是
POC 前快照（49 行 / 878 文件，含 click 17 与 anyio 4.15.1 46），**不作终态索引**）。


## vendoring 期归一化（唯一源码改动，R14/授权口径）

`py_freeze!` 以 **严格 UTF-8** 读取 `.py`（`rustpython-derive-impl::compile_dir` → `fs::read_to_string`）。
以下文件上游为 legacy 单字节编码，vendoring 时**按声明的编码解码并改写为 UTF-8**，
coding 声明同步改写为 `utf-8`（语义与字节内容等价，仅编码形态改变）：

| 文件 | 原声明 | 改后 | 字节 before → after |
|---|---|---|---|
| `xlwt/BIFFRecords.py` | cp1252 | utf-8 | 97,384 → 97,415 |
| `xlwt/UnicodeUtils.py` | windows-1252 | utf-8 | 5,033 → 5,028 |

## 已知限制（批 0 补充 POC 实测）

- `click 8.5.0`：**已按批 0 POC 结果从 vendored 清单排除**（`已排除` 节；Leader 追认 2026-09-13）。
  根因：`click/_compat.py:518` 在 Windows 模块级导入 `_winconsole`，后者导入期访问
  `ctypes.pythonapi.PyObject_GetBuffer`，而 RustPython 的 `ctypes.pythonapi` 因 `_sys.dllhandle`
  不可用而解析失败 → `ValueError: Library not found`；且 vendor 后会连带 `httpx`（`httpx/_main.py:8`）
  在 fs 模式失败。`LICENSES/click-8.5.0-LICENSE.txt` 保留为排除项溯源。
- `humanize`：locale `.mo` 不随冻结（层 3），**英文默认**可用，非英文 `activate()` 不生效。
- `pytz`：不装（时区数据为二进制 + Python 层 open，层 3 不可达；`dateutil tz` 已覆盖）。
- `chardet`：按 D4 砍除，改 `charset-normalizer`（MIT、无数据文件）。
