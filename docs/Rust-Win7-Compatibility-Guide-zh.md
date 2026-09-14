# Windows 7 兼容性指南

> [English version](Rust-Win7-Compatibility-Guide.md)
> **目标：** 让 Rust 项目（MSVC 工具链）在 Windows 7 SP1 上原生运行——不用兼容垫片，也不要求目标机器安装 CRT。C/C++ 等其它语言见 §7。**读者：** 还需要为其它 Win7 项目给出*方向性指导*的工程师——本文解释机制，而不只给配方。
> **核验日期 2026-09-13。** 版本、URL、校验和与命令均在该日复核；外部结论带链接，来源汇总于 §8.3。

## 0. TL;DR 与适用范围

**一句话：** 现代二进制在 Windows 7 上失败，原因是一个或多个**互相独立**的三层问题——导入了裸 Win7 没有的 CRT DLL（第 1 层）、导入了 Win7 没有的 Win32 导出（第 2 层），或 PE 头要求的子系统版本高于 Win7 加载器可接受者（第 3 层）。每层有各自的修复手段；修好一层从不会顺带修好另一层。

| # | 层次 | 典型加载器报错（在 `main()` 之前） | 修复 | 详情 |
|---|------|------------------------------------|------|------|
| 1 | CRT（UCRT / VCRUNTIME） | `… api-ms-win-crt-runtime-l1-1-0.dll is missing …` | VC-LTL5 | §1.2、§1.5、§3 |
| 2 | Win32 导出（Win8+） | `The procedure entry point … could not be located in KERNEL32.dll` | YY-Thunks | §1.3、§1.5、§3 |
| 3 | PE 子系统版本 | `… is not a valid Win32 application`，或静默拒绝 | 链接参数或 PE 改写 | §1.4、§4.2、§6.2 |
| — | 机器侧前置（不属构建层） | 对现代端点的 HTTPS/TLS 握手失败 | 系统更新 + 注册表，或应用内开关 | §6.5 |

**适用：** MSVC 桌面/服务/CLI 构建（`*-windows-msvc`）、Windows 7 SP1 x64/x86，且可以接受依赖系统自带的 `msvcrt.dll`。一切内容面向*任意* Rust 项目；§7 把同一模型延伸到 C/C++ 与其它语言。
**不适用：** Windows XP/Vista（同一模型、需换更低目标档——指针见 §7.2）、UWP/Store 应用、需要 ASan 或堆调试的构建（VC-LTL5 明确不支持它们），以及在 `msvcrt` 下需要 `.utf8` 区域设置的 C/C++ 代码（VC-LTL 已知限制）。

**最小路径**（约 15 分钟；完整命令见 §3，通过判据见 §4）：
1. `rustup update nightly` + `rustup component add rust-src --toolchain nightly`（§3.1）
2. 把 VC-LTL5 的 release 库与 YY-Thunks 的 Win7 `.obj` 放到 `your_project/assets/`（§3.2）
3. 在 `TARGET` 含 `win7` 时从 `build.rs` 发出链接指令（§3.3）
4. `cargo +nightly build -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc --release`（§3.4）
5. `YY.Depends.Analyzer.exe your_app.exe /Target:6.1.7600 /IgnoreReady`——报告为空即通过（§4.1）
6. 在真实的 Windows 7 SP1 机器上冒烟（§4.3）

## 1. 为什么二进制在 Windows 7 上失败——三层

### 1.1 失败模型

三类失败全部发生在**加载期**、`main()` 运行之前——这也解释了为什么终端用户看到的都一样（"程序起不来"），而在调试器里却完全不同：

| 时机 | 典型报错 | 层次 |
|------|----------|------|
| 加载器 | `The program can't start because api-ms-win-crt-runtime-l1-1-0.dll is missing` | 1——缺 CRT DLL |
| 加载器 | `The procedure entry point GetSystemTimePreciseAsFileTime could not be located in KERNEL32.dll` | 2——缺导出 |
| 加载器 | `… is not a valid Win32 application`，或静默拒绝 | 3——子系统版本 |
| `main` 之后 | 某个功能崩溃或静默降级 | 通常是 2——动态解析且没有回退 |

各层**互相独立**：替换 CRT 永远不会凭空造出缺失的导出，给 API 打桩也永远不会把子系统版本要求降下来。按层排查，而不是按症状——§4 给出"每项检查证明哪一层"的对照。

### 1.2 第 1 层——CRT：`api-ms-win-crt-*` 与 `VCRUNTIME140*`

通用 C 运行库（UCRT）自 Windows 10 / Server 2016 起才是操作系统组件。在 Windows 7 上，它经由 Windows Update（首发 KB2999226，后为 KB3118401）或可再发行包提供，且**要求 SP1**。应用本地（app-local）部署受支持但不推荐，有两条限制：Windows 10+ 永远优先使用系统副本；Windows 8 以前的系统上 `ucrtbase.dll` 必须与*主*可执行文件同目录，因为 API 集转发器在插件目录里找不到它（[MS Learn](https://learn.microsoft.com/en-us/cpp/windows/universal-crt-deployment)）。

MSVC 默认的动态 CRT（`/MD`）会把 UCRT 的 API 集导入库链进每个镜像，于是导入表里出现 `api-ms-win-crt-runtime-l1-1-0.dll`、`api-ms-win-crt-stdio-l1-1-0.dll`、…，以及 `VCRUNTIME140.dll`——这些名字在裸 Win7 的 `System32` 里都不存在。Rust `std` 自身也依赖它们（`_set_app_type`、`__stdio_common_vfprintf`、`__acrt_iob_func` 等）。

> **API 集之辨——最常见的误判。** API 集转发（`api-ms-win-*`）**自 Windows 7 起就存在**：`api-ms-win-core-*`、`api-ms-win-security-*` 等系统 API 集会解析到真实 DLL，在 Win7 上完全正常。真正的兼容性问题只有两族：`api-ms-win-crt-*`（UCRT 专属）与 `VCRUNTIME140*`。本文所有检查都只针对这两者——绝不是"所有 `api-ms-win-*`"。

### 1.3 第 2 层——Win32 导出面

这里的形态不同：DLL **存在**，只是缺那个导出。链接能过（导入库来自更新的 SDK），加载器在解析导入表时死掉——同样在 `main()` 之前。这个不对称才是要点：**第 2 层是导入/加载期问题，不是编译期问题**。

| API（示例） | 最低 OS | 典型使用方 |
|---|---|---|
| `GetSystemTimePreciseAsFileTime` | Win8 | 时间戳代码；直接绑定 `kernel32` 的 crate |
| `WaitOnAddress` / `WakeByAddressSingle` | Win8 | 异步运行时的同步原语 |
| `ProcessPrng` | Win8 | 随机数与加密类 crate |
| `GetHostNameW` | Win8 | 网络类 crate |
| `SetThreadDescription` / `GetTempPath2W` | Win10 1607 / Win11 | 诊断与临时路径代码 |

- **核实 OS 档位，别信记忆。** `GetQueuedCompletionStatusEx` 是 **Vista** API，`PdhAddEnglishCounterW` 在 Vista/Win7 上早已存在——两者都 Win7 安全。
- **离线自证**：两个 YY-Thunks 包内都带逐 OS 的导出数据库：`grep -c "=PdhAddEnglishCounterW$" Config/x64/6.1.7600.txt`（计数 > 0 即 Windows 7 已导出该 API；在 `YY.Depends.Analyzer.exe` 旁运行）。

### 1.4 win7 目标：tier-3、`-Z build-std`、`panic_abort`

自 Rust 1.78 起，默认 `*-pc-windows-*` 目标把最低系统提到 Windows 10（[发布说明](https://blog.rust-lang.org/2024/05/02/Rust-1.78.0/)）。替代者是 **tier-3** 目标族——`x86_64-win7-windows-msvc` / `i686-win7-windows-msvc`，`vendor = "win7"`——Rust 项目**不提供官方构建**（[平台支持](https://doc.rust-lang.org/nightly/rustc/platform-support.html)）。不自行编译 `std` 而直接使用它们，会静默链上宿主（现代 Windows）的 std——正是你想避免的失败。

- **`-Z build-std` 的三条要求**（[Cargo 文档](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#build-std)）：`rust-src` 组件、nightly cargo *与* rustc、以及**每次** cargo 调用都带上该标志（`build`、`check`、`test`、IDE 运行）。发布构建请锁定 nightly：tier-3 目标没有上游 CI，之后的 nightly 可能回归。
- **该目标真正买到的**：`std` 内有一套 `#[cfg(target_vendor = "win7")]` 分支，避开静态 Win8+ 导入——它们在运行期解析并带回退（`ProcessPrng` → `RtlGenRandom`、`WaitOnAddress` → 线程阻塞回退、精确时间 → `GetSystemTimeAsFileTime`）。这些 API 因而**不进入导入表**。该目标**不**改变 CRT 链接方式（仍是动态——第 1 层仍需要 VC-LTL5），且第三方 crate 仍会静态导入 Win8+ API——那是 YY-Thunks 的职责。
- **为什么用 `panic_abort`**：MSVC 上 panic 展开走 C++ 异常：`_CxxThrowException` 加个性例程 `__CxxFrameHandler3`——后者**在 CRT 里**。`panic_abort` 去掉这条 CRT 依赖（导入面更小、更简单）；代价是 `catch_unwind` 不再捕获。CLI 与服务通常可接受；库级代码需评估。

### 1.5 两个修复到底做了什么

**VC-LTL5（第 1 层）** 把*与 SDK 同名的替换库*（`ucrt.lib`、`libucrt.lib`、`vcruntime.lib`、`libvcruntime.lib`）放进链接器搜索路径。它们不是导入桩——而是基于 UCRT/VCRUNTIME 源码的定制构建、**以 `msvcrt.dll` 为宿主依赖**，最终镜像因此动态依赖 2000 年以来每个 Windows 都自带的 `msvcrt.dll`。在官方标定的 6.0.6000.0（Vista）档上，VCRT 覆盖 100%、UCRT 97.676%——残下的符号缺口以**链接期 `LNK2001`** 暴露，而不是运行期崩溃（[VC-LTL5](https://github.com/Chuyu-Team/VC-LTL5)）。

**YY-Thunks（第 2 层）** 是一个目标文件（obj）：它为每个受支持的 API 同时定义**实现**（先 `LoadLibrary`+`GetProcAddress` 转发到新系统上的真身，找不到就回退）与 `dllimport` 调用所解析的 **`__imp_<fn>` IAT 槽**（[YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks)）。之所以成立，靠的是链接器语义：**目标文件必被纳入**，而**导入库是档案（archive）**、只有在符号仍未定义时才拉取其成员——只要 `.obj` 出现在链接命令里，桩就赢。`/NODEFAULTLIB:kernel32.lib` 再加回 `kernel32.lib` 是*顺序保险*（§3.3）。同一个 obj 也覆盖 Rust 的 `raw-dylib` 导入（x86 经 `_imp_<fn>`，x64 走常规 `__imp_<fn>`）。

| 层次 | 修复 | 修复**不**触及 |
|------|------|----------------|
| 1 CRT | VC-LTL5 替换库 → 系统 `msvcrt.dll` | Win8+ API 导入、子系统版本、机器侧前置 |
| 2 API | YY-Thunks obj（实现 + IAT 槽） | 第三方 DLL 自身的导入、无回退的运行期查找、缺失的 CRT DLL |
| 3 子系统 | `/SUBSYSTEM:…` 链接参数与/或 PE 头改写 | 其它一切 |

## 2. 方案选型

按"你对目标机器的控制力"与"能接受的构建复杂度"来选：

| 路径 | 是什么 | 代价 / 限制 |
|------|--------|-------------|
| **A. VC-LTL5 v5.3.1 + YY-Thunks v1.2.2**（推荐） | 构建期修复；二进制除系统 `msvcrt.dll` 外别无所求 | 每次构建要带两份二进制资产（入库或拉取）；对 MSVC 工具链切实可行；链接顺序细节见 §3.3 |
| **B. `vc-ltl` crate + YY-Thunks** | 同样两层，VC-LTL 以 Cargo 依赖形式出现（[crates.io](https://crates.io/crates/vc-ltl)，5.3.1） | 仓库里文件更少，但多一个构建期依赖；YY-Thunks 仍要自己加 |
| **C. 什么都不带，要求机器上有 UCRT** | 用户自行安装 KB2999226/KB3118401 与 VC++ 可再发行包 | 需要 Win7 **SP1** 与管理员权限；适合可控的内网机群，不适合"下载即用" |
| **D. 自己实现兼容层** | 在自己的代码里用 `#[cfg]` 回退与动态查找（`std` 内部就是这么做的） | 完全可控、无第三方二进制；逐 API 的工作量，且修不了第三方 crate 的静态导入 |
| **E. 改需求** | 把负载放到更新的系统上（虚拟机、远程、容器宿主） | 唯一能消灭整类问题的选项；当 Win7 只是软约束时选它 |

- **`vc-ltl` crate**（官方、同版本）在自己的构建脚本里完成第 1 层接线——可以接受构建依赖时最省事的 Rust 集成。§3 的直接集成把两层都作为仓库资产保留（可复现、离线），代价是要入库两个目录。
- **部分措施。** 只用 win7 目标只修好 `std` 自身调用的第 2 层：第三方 crate 仍导入 Win8+ API，依赖一多的应用照样失败。社区有两个封装——`oldwin`（crates.io 0.1.3、最后更新 2024-12-25；捆绑的 thunk 集较旧；不推荐）与 [felixmaker/thunk](https://github.com/felixmaker/thunk)（把 VC-LTL5 + YY-Thunks 打包在一个额外 CLI 构建依赖后面；本文的直接集成不依赖它）。无论选什么，**先测量**（§4）。

## 3. 快速上手（Rust，MSVC）

### 3.1 前置条件

- **带 `rust-src` 组件的 nightly Rust**——`-Z build-std` 的硬前置（§1.4）：`rustup toolchain install nightly`，然后 `rustup component add rust-src --toolchain nightly`。组件要与工具链保持同步；发布请锁定 nightly（`nightly-YYYY-MM-DD`）——tier-3 目标没有上游 CI 保证（§1.4）。
- **MSVC 工具链**（`link.exe`，如 Visual Studio Build Tools）——`*-win7-windows-msvc` 目标所需。
- **PATH 上有 NASM**（32 位构建：`i686-win7-windows-msvc` 配 `-Z build-std`），以及 **7-Zip**（打开 `VC-LTL-Binary.7z`——7z 归档，不是 zip）。

### 3.2 获取并放置资产

两个包都来自 [Chuyu-Team](https://github.com/Chuyu-Team)；下载后请对照 §8.1 的校验和核验。

**VC-LTL5 v5.3.1——资产 `VC-LTL-Binary.7z`**（[GitHub Release](https://github.com/Chuyu-Team/VC-LTL5/releases/download/v5.3.1/VC-LTL-Binary.7z)）。解压它——归档根目录是 `config/` 与 `TargetPlatform/`（下文的 `VC-LTL-Binary/` 前缀假定 7-Zip 默认的"解压到同名文件夹"）——然后为每个要发布的架构拷贝 release 档库：

```text
VC-LTL-Binary/TargetPlatform/6.0.6000.0/lib/x64/    -> your_project/assets/vc-ltl/x64/
VC-LTL-Binary/TargetPlatform/6.0.6000.0/lib/Win32/  -> your_project/assets/vc-ltl/x86/
```

每个目录恰好贡献四个文件——`libucrt.lib`、`libvcruntime.lib`、`ucrt.lib`、`vcruntime.lib`（包里还有 `*d.lib` 调试变体与 `.pdb` 文件；跳过它们）。"6.0.6000.0" 是 Vista 时代的 CRT 档：不存在 6.1.7600 档，而这一档是官方标定的 Win7 档（VCRT 100%、UCRT 97.676%——残缺口以 `LNK2001` 暴露，§1.5）。

**YY-Thunks v1.2.2——资产 `YY-Thunks-Objs.zip`**（[GitHub Release](https://github.com/Chuyu-Team/YY-Thunks/releases/download/v1.2.2/YY-Thunks-Objs.zip)）；`YY-Thunks-Lib.zip` 只有走 lib 路线才需要（§6.3）。把 `objs/x64/YY_Thunks_for_Win7.obj` 拷到 `your_project/assets/yy-thunks/YY_Thunks_for_Win7.obj`，把 `objs/x86/` 里的同名文件拷到 `your_project/assets/yy-thunks/YY_Thunks_for_Win7_x86.obj`。`_for_Win7` 意为"目标 = Win7"：Win7 之后新增的每个 API 都被覆盖。两个包都含 `YY.Depends.Analyzer.exe` 与其数据库——把分析器拷出来时，务必把 `Config/` **与** `objs/` 一起放在它旁边，否则其诊断能力会静默退化（§4.1）。VC-LTL release 库每架构约 16–18 MB（v5.3.1：x64 18,051,022 B / Win32 16,355,592 B；随版本变化），两个 obj 各约 2 MB：小到可以入库（可复现、离线构建）；若改用引导脚本下载，请保持确定性——资产缺失必须让构建大声失败（链接器会：`LNK1181`）。

### 3.3 接线 `build.rs`

```rust
// build.rs —— 仅在 win7 目标下发出 Win7 链接指令
fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("win7") {
        let (arch, obj) = if target.contains("x86_64") {
            ("x64", "YY_Thunks_for_Win7.obj")
        } else {
            ("x86", "YY_Thunks_for_Win7_x86.obj")
        };
        println!("cargo:rustc-link-search=native=assets/vc-ltl/{arch}");   // 第 1 层
        println!("cargo:rustc-link-search=native=assets/yy-thunks");       // 第 2 层
        println!("cargo:rustc-link-arg={obj}");
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:kernel32.lib");       // 顺序
        println!("cargo:rustc-link-arg=kernel32.lib");                     //   保险
    }
}
```

- **按目标收口，靠搜索顺序取胜。** 没有 `target.contains("win7")`，普通 Windows 构建会静默链上 Vista 档 CRT；`rustc-link-search` 会变成 `-LIBPATH` 并排在 SDK 搜索顺序之前——这正是同名替换库赢过 SDK 同名库的原因。
- **obj 必须在链接命令行上**（`cargo:rustc-link-arg`），不只是"被引用"；也永远不要写裸的 `/NODEFAULTLIB`——它会把 CRT 输入所依赖的 `/DEFAULTLIB` 指令一并剥掉。只有上文 kernel32 作用域那一种形态是本文所指。
- **子系统版本在这里是可选的**（作为额外链接参数 `/SUBSYSTEM:CONSOLE,6.01`）：若你的链接器默认已产出 `6.x`——通常是——就别跟工具链较劲，但要核验它（§4.2）。

### 3.4 构建

```bash
# 64 位发布
cargo +nightly build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
# 32 位（需 PATH 上有 NASM）
cargo +nightly build --release -Z build-std=std,panic_abort --target i686-win7-windows-msvc
```

首次构建会编译整个标准库（笔记本上 10 分钟起步；后续构建命中 Cargo 缓存——CI 里缓存 `target/`）。每条命令都必须带 `-Z build-std=std,panic_abort` **与** `--target`（§1.4）；不带它们的 `cargo test` 会静默测试另一套（非 win7）std。`.cargo/config.toml` 无需任何改动——用的就是原装 MSVC 链接器，接线都在 `build.rs`（LLD 见 §6.3）：

```toml
[target.x86_64-win7-windows-msvc]
# （i686 同理）其余无需配置——接线在 build.rs（§3.3）
```

## 4. 验证与通过判据

### 4.1 首选：YY.Depends.Analyzer

`YY.Depends.Analyzer` 读取 PE 的静态导入表，把每一条与逐 OS 导出数据库比对：

```bash
# Git Bash / MSYS：环境变量前缀阻止 MSYS 改写 /Target: 开关（坑 3）
MSYS_NO_PATHCONV=1 YY.Depends.Analyzer.exe target/x86_64-win7-windows-msvc/release/your_app.exe \
    /Target:6.1.7600 /IgnoreReady /ReportView:Table

# cmd.exe 单行（无 MSYS 转换）
YY.Depends.Analyzer.exe target\x86_64-win7-windows-msvc\release\your_app.exe /Target:6.1.7600 /IgnoreReady /ReportView:Table
```

- `/Target:6.1.7600` 选定 Windows 7 SP1 数据库；`/IgnoreReady` 跳过 YY-Thunks 已覆盖的 API；`/ReportView:{Table|CheckBox}` 选布局；报告写在**被分析文件旁边**。

| 报告内容 | 含义 |
|---|---|
| 空（只有 `# Report By …` 标题行） | **通过**——对 Win7 无静态导入缺口 |
| `[x]` / `Yes` | 该条目由 YY-Thunks 覆盖 |
| `No` + "found in `X.dll`" | 该导出存在于别处（经典 `msvcrt.dll`、`ntdll.dll`）——需查看，通常没问题 |
| `not spuuorted <path>` | 未找到 `Config/` 数据库——本次运行已退化，**不是**通过 |

三条静默操作坑：
1. **`Config/` 与 `objs/` 必须与分析器同目录**——数据库缺失不会报错（报告里写 `not spuuorted <path>` 后继续跑），而缺 `objs/{x64,x86}/YY_Thunks_for_*.obj` 时，`/IgnoreReady` 会静默变成空操作。
2. **尽量分析单个文件，并知道报告落哪**——对文件夹分析时若有同名文件会告警（依赖分析可能出错），而报告永远写在被分析文件旁，因此在只读工具链目录里跑会失败或写脏。
3. **在 Git Bash / MSYS 下禁用路径转换**——用 `MSYS_NO_PATHCONV=1 YY.Depends.Analyzer.exe <windows-path> /Target:6.1.7600 /IgnoreReady` 运行（或设 `MSYS2_ARG_CONV_EXCL='*'`）；否则 MSYS 会把 `/Target:` 样式开关改写成 `C:/Program Files/Git/…`，分析器打印用法后退出（实测：rc=87；加前缀后 rc=0 并出正常报告）。输入路径：绝对 MSYS 风格路径（`/c/…`）需先 `cygpath -w` 转换；相对 POSIX 路径实测亦可。

**边界：** 分析器只看**静态导入表**——不看运行期 `GetProcAddress`、不看第三方 DLL 自身的导入、不看子系统版本、不看机器侧前置。空报告*必要但不充分*；§4.3 给出"每项检查证明什么"。

### 4.2 objdump（不依赖分析器，覆盖第 1、3 层）

Git for Windows 不自带 `objdump`；用 w64devkit、MSYS2 binutils 或 `llvm-objdump`。三项检查：

```bash
objdump -p your_app.exe | grep -i "DLL Name"                                        # CRT 从哪来
objdump -p your_app.exe | grep -iE "VCRUNTIME140|api-ms-win-crt-"                   # 必须无输出
objdump -p your_app.exe | grep -iE "MajorSubsystemVersion|MinorSubsystemVersion"    # 必须 <= 6.1
```

- 反判据刻意收窄（§1.2）：`api-ms-win-core-*` 等系统 API 集在 Win7 正常；只有 `api-ms-win-crt-*` 与 `VCRUNTIME140*` 意味着第 1 层没修好。
- 子系统版本位于 PE 可选头 **PE 签名 + 0x48/+0x4A** 处（PE32 与 PE32+ 同偏移，这点不同于其它可选头字段）；≤ 6.1 才能在 Win7 加载，而 10.0（继承自某个预编译 obj，或来自 `/SUBSYSTEM:…,10.0` 参数）即使每个导入都存在也会被拒。**PowerShell 兜底：** `$b=[IO.File]::ReadAllBytes("your_app.exe"); $o=[BitConverter]::ToInt32($b,0x3C); '{0}.{1}' -f [BitConverter]::ToUInt16($b,$o+72), [BitConverter]::ToUInt16($b,$o+74)` 打印如 `6.1`。

### 4.3 实机冒烟与判据汇总

静态检查看不到机器。在真实 Windows 7 SP1 系统上（虚拟机即可）：它能启动——无"DLL missing"（第 1 层）、无"entry point"（第 2 层）、无"not a valid Win32 application"（第 3 层）；操练会加载第三方 DLL、走 HTTPS、枚举硬件的功能；查事件查看器 → 应用程序日志里的加载器错误——`STATUS_DLL_NOT_FOUND`（0xC0000135）与 `STATUS_ENTRYPOINT_NOT_FOUND`（0xC0000139）分别对应第 1 层与第 2 层。

| 检查 | 通过线 | 证明 | 不能证明 |
|------|--------|------|----------|
| Analyzer `/Target:6.1.7600` | 报告为空 | 镜像无静态导入缺口 | 动态查找、预编译 DLL、子系统版本、前置 |
| 导入 grep | 无 `api-ms-win-crt-*` / `VCRUNTIME140*` | 第 1 层已修 | 第 2、3 层与前置 |
| 子系统版本 | ≤ 6.1 | 第 3 层已修 | 第 1、2 层 |
| Win7 SP1 实机冒烟 | 能启动、核心功能可用 | 端到端全层 + 机器侧前置 | 任何你没操练到的部分 |

本质：**验证是"你的镜像静态导入面"与"目标 OS 导出集合"之间的差分**。不在这张面上的东西（运行期解析出的符号、运行期加载的 DLL、注册表前置）必须在发布说明里被明确点名，而不是想当然地标绿。

### 4.4 发布清单

1. `rust-src` 与锁定的 nightly 匹配；每次 cargo 调用都带 `-Z build-std` 与 `--target`。
2. `build.rs` 仅在 win7 目标下注入两层（§3.3）。
3. `assets/vc-ltl/{x64,x86}` 每架构恰有四个 release `.lib` 文件。
4. `assets/yy-thunks` 有对应架构的正确 `.obj`。
5. 发布构建使用 win7 三元组与 `panic_abort`（§3.4）。
6. Analyzer 报告（`/Target:6.1.7600 /IgnoreReady`）为空。
7. 导入 grep 无 `api-ms-win-crt-*` / `VCRUNTIME140*`；子系统版本 ≤ 6.1。
8. 预编译第三方 DLL：子系统版本已归一；载荷哈希在加载时核验（§6.2）。
9. 在 Win7 SP1 冒烟，含 HTTPS/TLS 路径（§6.5）。
10. 分发物中保留 VC-LTL5（EPL-2.0）与 YY-Thunks（MIT）声明（§8.1）。
11. CI 带同样标志，或在发布说明里写明"Win7 构建未纳入 CI"。
12. 每次刷新资产后，对照 §8.1 重新核验版本。

## 5. 坑与边界

### 5.1 故障与成因

| 症状 | 阶段 / 层次 | 怎么办 |
|---|---|---|
| `LNK1181: cannot open input file 'YY_Thunks_for_Win7.obj'` | 链接 | 资产缺失、按架构改名改错，或路径不对（§3.2–§3.3） |
| `LNK2001: unresolved external symbol` | 链接 | 两层都没提供的符号：(a) 6.0.6000.0 档的真实缺口（§1.5）；(b) C++ 库带出 MSVC 专有运行期部件——试试无异常等价物；(c) C 代码用不同 CRT 模型链接（§6.1） |
| 运行期：缺 `api-ms-win-crt-*` | 加载 / 第 1 层 | VC-LTL 搜索路径没生效（§5.2） |
| 运行期："procedure entry point" | 加载 / 第 2 层 | thunk 没有接管（§5.2） |

### 5.2 注入似乎没生效时

按序检查：① `assets/vc-ltl/{x64,x86}/` 里有那四个 `.lib`，且 `build.rs` 为**匹配的**架构发出搜索路径；② 强制构建脚本重跑（`touch build.rs`），别复用陈旧的链接行；③ `assets/yy-thunks/` 里的 `.obj` 正确，且链接参数包含它*以及* `/NODEFAULTLIB:kernel32.lib` + `kernel32.lib` 对（§3.3）。

### 5.3 不是缺导出的运行期退化

有些 crate 在 Win7 上的行为差异与导入无关——API 语义、权限，或内部回退。若分析器显示零缺口但功能仍然异常，别去追 thunk 层：按 OS 版本设闸并优雅降级。用 `RtlGetVersion`（不要 `GetVersionEx`，兼容垫片可能对它撒谎）：

```rust
#[cfg(windows)]
fn is_windows_10_or_later() -> bool {
    // 通过 RtlGetVersion（RTL_OSVERSIONINFOW）读取真实版本：
    // 仅在主版本 >= 10 时为 true——Win7/8/8.1 上为 false。
}
```

调用点于是在现代系统上保留完整功能，在 Win7 上走精简路径（更少的硬件采集器、关闭可选特性、明确返回"此 OS 不支持"）。

### 5.4 看似能替代、实则不能的路径

| 常见想法 | 为什么替代不了那几层 |
|---|---|
| "静态链接 CRT 就行了（`+crt-static`）" | 只改变 CRT 代码放哪里；第 2 层纹丝不动（§6.4） |
| "YY-Thunks 也能修第三方 DLL" | 不能——DLL 的导入在它被构建时就定死了（§6.2） |
| "分析器零条目，收工" | 它只看静态导入（§4.3） |
| "换 LLD / `rust-lld`" | obj 路线下 LLD 会报重复符号（§6.3） |
| "用一揽子 `/NODEFAULTLIB`" | 它会把 CRT 输入所依赖的 `/DEFAULTLIB` 指令一并剥掉；本文只指 §3.3 的 kernel32 作用域形态 |

## 6. 进阶话题

### 6.1 构建脚本编译的原生 C/C++ 依赖

由构建脚本编译进二进制的 C 源码（`cc` crate，例如 vendored `libz-sys` 式或 `libgit2-sys` 式 crate）走同一条 MSVC 工具链链接，因此 **VC-LTL 搜索路径与 YY-Thunks obj 同样覆盖它们**——无需额外步骤：

- **不要把 C 部分单独切到 `/MT`。** Rust 默认动态链接 CRT；动态 CRT 镜像里塞进静态 CRT 的 C 对象会混用两种 CRT 模型并复制状态。让 C 依赖保持与镜像一致的 CRT 选择——同名替换库仍会接管它们的 UCRT 符号解析（§7.1 说明*纯* C/C++ 项目应如何选）。
- C 代码请求的额外导入库（`winhttp.lib`、`crypt32.lib`、`rpcrt4.lib` 等）正常解析——这些 DLL 在 Win7 上存在；像其它二进制一样验证结果（§4）。
- 若某依赖硬编码了自己的 CRT 选择（`#pragma comment(lib, …)`、自带 CMake cache），在依赖的配置里修，而不是去打最终链接的补丁。

### 6.2 预编译的第三方 DLL

若你的应用加载别处构建的 DLL（渲染器、编解码器或厂商 SDK），上述手段都碰不到它——thunk obj 只修*你自己的*镜像导入。把该 DLL 当作一个独立的兼容性项目：

1. **发布前归一的 PE 子系统版本。** 较新的上游构建会声明 10.0，即使每个导入都存在，Win7 也会拒绝加载该模块。把版本对改写到 6.1 作为构建步骤：经 `e_lfanew` 定位可选头、补丁 **PE 签名 + 0x48/+0x4A** 的两个 `u16`（PE32 与 PE32+ 同偏移，§4.2），而不是假定固定文件偏移；改写要幂等，并读回文件确认。你记录的任何校验和都必须是**改写后**字节的。
2. **在加载时核验载荷，而不只在下载时。** 把 DLL（或其压缩形态）与"精确发布字节的 SHA-256"一起存放，每次解出或复用时重新哈希，不匹配即硬失败并给出期望值——部分写入、旧版本副本、盘上篡改在加载器眼里都"是合法 DLL"。
3. **把失败归因到该 DLL。** 把它放在特性/目标闸后面、惰性加载、保留进程内回退，并记录本次实际由哪个后端提供服务，这样崩溃或降级结果指向的是载荷而不是你的代码。

### 6.3 DLL 项目与链接器选择

Rust `cdylib` 多一个来自 YY-Thunks Readme 的决策：它建议自定义入口（`DllMainCRTStartupForYY_Thunks`——obj 路线用 `/alternatename`、lib 路线用 `-ENTRY:…` 选择），因为 `thread_local` 的初始化否则会依赖 CRT 启动路径——Readme 记录了没有它时 XP 时代系统上的崩溃。面向 Win7-only 的 DLL，本文未验证这点：发布前请显式测试 `thread_local`。链接器选择是相关依赖：**obj 路线假定 MSVC 链接器**（rustc 在 `*-windows-msvc` 上的默认），因为 LLD 解析对象/档案的方式不同，会对 YY-Thunks obj 报**重复符号**。若必须用 LLD（`-Zlinker-features=+lld`、`-Clinker=rust-lld`），改走 **lib 路线**（`YY-Thunks-Lib.zip`：`-LIBPATH` 排在 Windows SDK 之前，外加 `-SUBSYSTEM:…`）并重跑 §4——这是选型依赖，不是随手可换的优化。

### 6.4 `+crt-static`

`-C target-feature=+crt-static` 把 UCRT 嵌进二进制、消掉"CRT DLL"症状——是真实且受支持的配置，但**不能替代**双层方案：

1. **它不解决第 2 层。** Win7 失败主要来自对 Win8+ Win32 API 的静态导入；CRT 代码放在哪里，不改变某个 crate 导入 `GetSystemTimePreciseAsFileTime` 这一事实。
2. **多模块架构会与它冲突。** 每个模块各带一份 CRT 可能耗尽 FLS（纤程局部存储）索引预算——恰是 VC-LTL5 设计来规避的限制。
3. **它的 OS 支持面受政策约束。** 静态 UCRT 的可用性跟随微软的 UCRT 策略（Vista–8.1 一档基于 Win10 1607 的 UCRT；可再发行包要求 Win7 SP1），且该配置在本文验证范围之外。

只有当你的架构是单二进制、且第 1 层是唯一问题时才用它；双层配方仍是经过验证的默认答案。

### 6.5 机器侧前置：TLS 1.2

Windows 7 SP1 默认启用 TLS 1.0；TLS 1.1/1.2 受支持，但在系统栈（Schannel/WinHTTP）里**默认关闭**，直到安装 **KB3140245** 并在两处设置 `DefaultSecureProtocols`（DWORD，如 `0x00000A00` 表示 TLS 1.1+1.2）：`HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\WinHttp` 与 32 位进程用的 `\Wow6432Node\` 同名路径。另一种做法是由应用自己启用协议（WinHTTP 的 `WINHTTP_OPTION_SECURE_PROTOCOLS` 或 Schannel 相应开关），而不依赖注册表值（[KB3140245](https://support.microsoft.com/en-us/help/3140245/update-to-enable-tls-1-1-and-tls-1-2-as-a-default-secure-protocols-in)）。

边界：没有 TLS 1.3、缺少现代密码套件——少数端点在打补丁后仍然不可达；该更新只作用于*系统* TLS 栈（自带 TLS 库的应用不依赖它）；且这是部署前置——没有任何构建开关能修它，分析器也看不到它（§4.3）。

## 7. 非 Rust 项目（C/C++ 等）

### 7.1 MSVC 下的 C/C++

对 C/C++ 项目，VC-LTL5 是同一概念；其 Readme 记录四种官方接入形态：

| 形态 | 典型用法 |
|---|---|
| NuGet 包 | Visual Studio 工程 |
| 属性表（`VC-LTL helper for Visual Studio.props`） | 手工 VS 构建（辅助脚本写 `HKCU\Code\VC-LTL`） |
| CMake / qmake / nmake 助手 | 非 VS 构建系统 |
| 手工：`-LIBPATH` 排在 SDK 之前 + 四个库 | 全手工或可移植构建 |

- **纯 C/C++ 项目请遵循官方 `/MT` 口径。** VC-LTL5 Readme 在多处要求 `/MT`（编译器级静态 CRT）；随后由同名替换库在链接期接管 CRT 符号解析。
- **YY-Thunks**：把 `.obj` 加进链接（MSVC `link.exe`；LLD 会报重复符号）或走 lib 路线（`-LIBPATH` 排在 Windows SDK 之前，外加 `-SUBSYSTEM:…,<version>`）。DLL 项目还需要自定义入口（§6.3）。
- **显式设置子系统版本**——`Linker → System → Minimum Required Version`（如 `6.01`）——这是 Rust `/SUBSYSTEM` 链接参数的 C/C++ 对应物；把它留给 SDK 默认值，正是第 3 层失败出现的方式。

> v5.3.1 行为变更：VC-LTL 的 NuGet 包不再自动带上 YY-Thunks，老系统支持必须显式加入 YY-Thunks。

### 7.2 MinGW、.NET NativeAOT 与其它生态

工具不同，但三层模型依然适用。**MinGW 及其它编译器：** YY-Thunks 支持任意工具链（obj/lib 路线要求与 MSVC 兼容的链接），VC-LTL5 则以 MSVC 为主；MinGW 运行时自带自己的 CRT 方案，第 1 层需要从该生态找等价解——用同样的导入与子系统检查审计结果（§4.2）。**.NET NativeAOT：** 把 `SupportedOSPlatformVersion` 设为你支持的最低 OS，并为缺失导出加入 YY-Thunks 包（YY-Thunks Readme 有示例）。**其它语言**——按序决策：① 从产物二进制定位失败层（§4.2）；② 看该工具链能否声明最低 OS 版本（回答第 3 层）；③ 看 CRT 能否被替换（VC-LTL 式）或静态链接（第 1 层）、该生态有没有"缺失导出替代"能力（第 2 层）。**Windows XP/Vista**：两个上游都记录了更低目标档——YY-Thunks 提供 `_for_WinXP` / `_for_Vista`（x86 另有 `_for_Win2K`）obj，VC-LTL5 有 5.1.2600.0 / 5.2.3790.0 档——子系统版本与 SDK 下限各不相同。同一模型、不同档位选择；不在本文验证范围。

## 8. 附录：版本、许可证、来源

### 8.1 版本、校验和、许可证

| 组件 | 版本（发布日） | 资产 | 官方 SHA-256 | 大小 |
|---|---|---|---|---|
| VC-LTL5 | v5.3.1（2025-12-12） | `VC-LTL-Binary.7z` | `7a18799ed3aa84a225610a5447a56bc534c5c98ccb8dec05caba0e3f633431ad` | 18,657,123 B |
| YY-Thunks | v1.2.2（2026-07-20） | `YY-Thunks-Objs.zip` | `518ed7ef4825e8a41997fbccfa2c8090cf31a6038fd51520a2e49886f947f9fc` | 14,108,378 B |
| YY-Thunks | v1.2.2 | `YY-Thunks-Lib.zip`（仅 lib 路线） | `ffe4d9c1b6bb53225ee2af1cac7b36bce90bb1f33ae65f9ba523debcb33ce6ab` | 126,729,319 B |

所有值于 **2026-09-13** 对照 GitHub release 元数据复核（`digest` 字段——上游自己的哈希，非本地重算）。下载链接与解压步骤在 §3.2；下载后核验：

```bash
sha256sum VC-LTL-Binary.7z                    # Git Bash / Linux / macOS
certutil -hashfile VC-LTL-Binary.7z SHA256    # Windows cmd
```

**许可证：** VC-LTL5 是 **EPL-2.0**（Eclipse Public License 2.0——不是 MIT，这是常见误标）；YY-Thunks 是 **MIT**。两者均由 [Chuyu-Team](https://github.com/Chuyu-Team) 维护；若你把它们的库/obj 入库并在分发物中包含它们，请在分发中保留其许可证文本与署名——两个许可证都允许商业再分发，但要求保留声明。

### 8.2 术语表

| 术语 | 含义 |
|---|---|
| UCRT（Universal CRT，通用 C 运行库） | Windows 的共享 C 运行库；自 Win10 起才是 OS 组件，对 Win7 是附加件 |
| VCRUNTIME | C++ 运行库支撑 DLL（`VCRUNTIME140.dll` 家族） |
| API 集（`api-ms-win-*`） | 加载器层面的名称转发，自 Win7 起存在；只有 `api-ms-win-crt-*` 是 UCRT 专属 |
| 子系统版本 | PE 头中声明镜像最低 OS 的字段 |
| thunk（转发桩） | 代替某个 API 的小型转发垫片 |
| IAT（导入地址表） | 加载器写入解析后导入地址之处 |
| 延迟导入 / 回退实现 | 运行期解析该 API；缺失时换用替代实现 |
| CRT 替换库（VC-LTL 式） | 与 SDK 同名的静态库、以 `msvcrt.dll` 为宿主依赖 |
| tier-3 目标（无官方构建） | Rust 目标中无官方构建的一档；`std` 需自行编译 |
| 链接顺序 | 链接器消费对象与档案的先后；决定符号由谁胜出 |
| 交叉工具链 | 面向与宿主不同工具链的目标做构建（与 §7.2 相关） |

### 8.3 来源（访问日期 2026-09-13）

- Microsoft Learn——[Universal CRT deployment](https://learn.microsoft.com/en-us/cpp/windows/universal-crt-deployment)：UCRT 自 Win10 起为 OS 组件、KB2999226/KB3118401、SP1 要求、app-local 限制。
- Rust——[1.78.0 发布说明](https://blog.rust-lang.org/2024/05/02/Rust-1.78.0/) 与 [平台支持](https://doc.rust-lang.org/nightly/rustc/platform-support.html)：默认目标的最低系统为 Windows 10；`*-win7-windows-msvc` 的 tier-3 状态；i686 对齐脚注。
- Cargo 文档——[`-Z build-std`](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#build-std)：三条要求（`rust-src`、nightly、每次调用都带）。
- [VC-LTL5](https://github.com/Chuyu-Team/VC-LTL5)（[release v5.3.1](https://github.com/Chuyu-Team/VC-LTL5/releases/tag/v5.3.1)）：替换库机制、覆盖率表（97.676% / 100%）、接入形态、`/MT` 口径、EPL-2.0 许可证，以及 v5.3.1 起 NuGet 不再依赖 YY-Thunks 的说明。
- [YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks)（[release v1.2.2](https://github.com/Chuyu-Team/YY-Thunks/releases/tag/v1.2.2)）：obj/lib 两条路线、LLD 重复符号提醒、DLL 入口点，以及 §1.3 用到的逐 OS 导出数据库。
- Microsoft——[PE format, optional-header fields](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format) 与 [KB3140245](https://support.microsoft.com/en-us/help/3140245/update-to-enable-tls-1-1-and-tls-1-2-as-a-default-secure-protocols-in)：子系统版本语义；TLS 1.1/1.2 默认安全协议。
- 社区——[felixmaker/thunk](https://github.com/felixmaker/thunk)（为 Rust 自动化 VC-LTL5 + YY-Thunks 的封装；外部构建依赖，本文不要求）、crates.io 的 [`vc-ltl`](https://crates.io/crates/vc-ltl) 与 [`oldwin`](https://crates.io/crates/oldwin)（5.3.1 / 0.1.3），以及 [w64devkit](https://github.com/skeeto/w64devkit)（§4.2 可用的便携 `objdump`）。
