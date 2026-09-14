# Windows 7 Compatibility Guide

> [简体中文](Rust-Win7-Compatibility-Guide-zh.md)
> **Goal:** make a Rust project (MSVC toolchain) run natively on Windows 7 SP1 — no compatibility shims, no per-machine CRT install. C/C++ and other languages: see §7. **Audience:** engineers who also need to give *direction* to other Win7 projects — mechanisms are explained, not only recipes.
> **Verified 2026-09-13.** Versions, URLs, checksums and commands were re-checked on that date; external claims carry links, consolidated in §8.3.

## 0. TL;DR & Scope

**One sentence:** a modern binary fails on Windows 7 in one or more of three independent ways — it imports CRT DLLs a bare Win7 does not have (layer 1), it imports Win32 exports Win7 does not have (layer 2), or its PE header demands a newer subsystem version than Win7's loader accepts (layer 3). Each layer has its own fix; fixing one never fixes the others.

| # | Layer | Typical loader message (before `main()`) | Fix | Details |
|---|-------|------------------------------------------|-----|---------|
| 1 | CRT (UCRT / VCRUNTIME) | `… api-ms-win-crt-runtime-l1-1-0.dll is missing …` | VC-LTL5 | §1.2, §1.5, §3 |
| 2 | Win32 exports (Win8+) | `The procedure entry point … could not be located in KERNEL32.dll` | YY-Thunks | §1.3, §1.5, §3 |
| 3 | PE subsystem version | `… is not a valid Win32 application`, or a silent refusal | link arg or PE rewrite | §1.4, §4.2, §6.2 |
| — | Machine prerequisites (not a build layer) | HTTPS/TLS handshake failures against modern endpoints | OS update + registry, or app-side flags | §6.5 |

**Applies to:** MSVC desktop/service/CLI builds (`*-windows-msvc`), Windows 7 SP1 x64/x86, when depending on the system `msvcrt.dll` is acceptable. Everything is written for *any* Rust project; §7 extends the model to C/C++ and other languages.
**Not covered:** Windows XP/Vista (same model, lower target tiers — pointer in §7.2), UWP/Store apps, builds that need ASan or heap debugging (VC-LTL5 refuses them), and C/C++ code that needs the `.utf8` locale under `msvcrt` (VC-LTL known limitation).

**Minimal path** (about 15 minutes; full commands in §3, pass criteria in §4):
1. `rustup update nightly` + `rustup component add rust-src --toolchain nightly` (§3.1)
2. Place VC-LTL5's release libs and YY-Thunks' Win7 `.obj` under `your_project/assets/` (§3.2)
3. Emit the link directives from `build.rs` when `TARGET` contains `win7` (§3.3)
4. `cargo +nightly build -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc --release` (§3.4)
5. `YY.Depends.Analyzer.exe your_app.exe /Target:6.1.7600 /IgnoreReady` — an empty report is a pass (§4.1)
6. Smoke-test on a real Windows 7 SP1 machine (§4.3)

## 1. Why Binaries Fail on Windows 7 — Three Layers

### 1.1 The failure model

All three failures happen **at load time**, before `main()` runs — which is why they look identical to end users ("the program does not start") and completely different in a debugger:

| When | Typical message | Layer |
|------|-----------------|-------|
| Loader | `The program can't start because api-ms-win-crt-runtime-l1-1-0.dll is missing` | 1 — CRT DLLs |
| Loader | `The procedure entry point GetSystemTimePreciseAsFileTime could not be located in KERNEL32.dll` | 2 — export missing |
| Loader | `… is not a valid Win32 application`, or a silent refusal | 3 — subsystem version |
| After `main` | One feature crashes or silently degrades | usually 2 — dynamic lookup with no fallback |

The layers are **independent**: replacing the CRT never creates a missing export, and stubbing APIs never lowers a subsystem requirement. Debug by layer, not by symptom — §4 maps each check to the layer it proves.

### 1.2 Layer 1 — the CRT: `api-ms-win-crt-*` and `VCRUNTIME140*`

The Universal CRT (UCRT) has been an OS component only since Windows 10 / Server 2016. On Windows 7 it arrives through Windows Update (KB2999226, later KB3118401) or the redistributable, which **requires SP1**. App-local deployment is supported but not recommended, with two limits: Windows 10+ always prefers the system copy, and on pre-Win8 systems `ucrtbase.dll` must sit next to the *main* executable, because the API-set forwarder cannot find it in a plugin directory ([MS Learn](https://learn.microsoft.com/en-us/cpp/windows/universal-crt-deployment)).

MSVC's default dynamic CRT (`/MD`) links the UCRT API-set import libraries into every image, so the import table names `api-ms-win-crt-runtime-l1-1-0.dll`, `api-ms-win-crt-stdio-l1-1-0.dll`, …, plus `VCRUNTIME140.dll` — none of which exist in a bare Win7 `System32`. Rust `std` itself depends on them (`_set_app_type`, `__stdio_common_vfprintf`, `__acrt_iob_func`, …).

> **API Set, carefully — the most common misread.** API-set forwarding (`api-ms-win-*`) has existed **since Windows 7**: system sets such as `api-ms-win-core-*` and `api-ms-win-security-*` resolve to real DLLs and are perfectly normal on Win7. Only two families are compatibility problems: `api-ms-win-crt-*` (UCRT-specific) and `VCRUNTIME140*`. Every check in this guide targets exactly those two — never "all `api-ms-win-*`".

### 1.3 Layer 2 — the Win32 export surface

Here the DLL **exists** and simply lacks the export. Linking succeeds (the import library came from a newer SDK) and the loader dies while resolving the import table — again before `main()`. That asymmetry is the point: **layer 2 is an import/load-time problem, not a compile-time one**.

| API (examples) | First OS | Typical consumers |
|---|---|---|
| `GetSystemTimePreciseAsFileTime` | Win8 | timestamp code; crates that bind `kernel32` directly |
| `WaitOnAddress` / `WakeByAddressSingle` | Win8 | sync primitives inside async runtimes |
| `ProcessPrng` | Win8 | randomness and crypto crates |
| `GetHostNameW` | Win8 | networking crates |
| `SetThreadDescription` / `GetTempPath2W` | Win10 1607 / Win11 | diagnostics and temp-path code |

- **Verify the OS tier; do not trust memory.** `GetQueuedCompletionStatusEx` is a **Vista** API and `PdhAddEnglishCounterW` already exists in Vista/Win7 — both are Win7-safe.
- **Prove it offline** with the per-OS export database shipped inside both YY-Thunks packages: `grep -c "=PdhAddEnglishCounterW$" Config/x64/6.1.7600.txt` (a count > 0 means Windows 7 already exports it; run it beside `YY.Depends.Analyzer.exe`).

### 1.4 The win7 target: tier-3, `-Z build-std`, `panic_abort`

Since Rust 1.78, the default `*-pc-windows-*` targets raise their minimum OS to Windows 10 ([release notes](https://blog.rust-lang.org/2024/05/02/Rust-1.78.0/)). The replacement is a **tier-3** target family — `x86_64-win7-windows-msvc` / `i686-win7-windows-msvc`, `vendor = "win7"` — for which the Rust project provides **no official builds** ([platform support](https://doc.rust-lang.org/nightly/rustc/platform-support.html)). Using them without compiling `std` yourself silently links the host's (modern-Windows) std — exactly the failure you are trying to prevent.

- **`-Z build-std` requirements** ([Cargo book](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#build-std)): the `rust-src` component, nightly cargo *and* rustc, and the flag on **every** cargo invocation (`build`, `check`, `test`, IDE runs). Pin a nightly for releases: tier-3 targets get no upstream CI, so a later nightly can regress.
- **What the target actually buys.** `std` contains `#[cfg(target_vendor = "win7")]` branches that avoid static Win8+ imports — they resolve at runtime and fall back (`ProcessPrng` → `RtlGenRandom`, `WaitOnAddress` → a thread-parking fallback, precise time → `GetSystemTimeAsFileTime`). Those APIs then **do not appear in the import table**. The target does **not** change CRT linking (still dynamic — layer 1 still needs VC-LTL5), and third-party crates still statically import Win8+ APIs — that is YY-Thunks' job.
- **Why `panic_abort`.** On MSVC, panic unwinding is C++ exceptions: `_CxxThrowException` plus the personality routine `__CxxFrameHandler3`, which lives **in the CRT**. `panic_abort` removes that CRT dependency (smaller, simpler import surface); the trade-off is that `catch_unwind` no longer catches. Usually fine for CLIs and services; evaluate it for library-grade code.

### 1.5 What the two fixes actually do

**VC-LTL5 (layer 1)** puts *replacement libraries carrying the same names as the SDK's* (`ucrt.lib`, `libucrt.lib`, `vcruntime.lib`, `libvcruntime.lib`) into the linker's search path. They are not import stubs — they are custom builds from UCRT/VCRUNTIME sources **hosted on `msvcrt.dll`**, so the final image dynamically depends on the `msvcrt.dll` that every Windows since 2000 ships. In the officially characterized 6.0.6000.0 (Vista) tier, VCRT coverage is 100% and UCRT 97.676% — a residual symbol gap surfaces as **`LNK2001` at link time**, not as a runtime crash ([VC-LTL5](https://github.com/Chuyu-Team/VC-LTL5)).

**YY-Thunks (layer 2)** is an object file that, for every supported API, defines both an implementation — it first `LoadLibrary`+`GetProcAddress`-forwards to the real function on newer systems and falls back otherwise — **and the `__imp_<fn>` IAT slot** that a `dllimport` call resolves to ([YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks)). It works because of linker semantics: an **object file is always pulled in**, while an **import library is an archive** whose members are pulled only while symbols remain undefined — so the thunk wins as long as its `.obj` is on the link command. `/NODEFAULTLIB:kernel32.lib` plus a re-added `kernel32.lib` is *ordering insurance* (§3.3). The same object covers Rust `raw-dylib` imports (x86 via `_imp_<fn>`, x64 via the regular `__imp_<fn>`).

| Layer | Fix | The fix does **not** touch |
|-------|-----|----------------------------|
| 1 CRT | VC-LTL5 replacement libs → system `msvcrt.dll` | Win8+ API imports, subsystem version, machine prerequisites |
| 2 API | YY-Thunks object (implementations + IAT slots) | third-party DLLs' own imports, runtime lookups without fallback, missing CRT DLLs |
| 3 Subsystem | `/SUBSYSTEM:…` link arg and/or PE-header rewrite | everything else |

## 2. Choosing an Approach

Pick by how much control you have over the target machines and how much build complexity you accept:

| Path | What it is | Cost / limits |
|------|------------|----------------|
| **A. VC-LTL5 v5.3.1 + YY-Thunks v1.2.2** (recommended) | Build-time fix; the binary needs nothing but the system `msvcrt.dll` | Two binary assets vendored or fetched per build; practical for MSVC toolchains; the link-order details in §3.3 |
| **B. `vc-ltl` crate + YY-Thunks** | The same two layers, with VC-LTL arriving as a Cargo dependency ([crates.io](https://crates.io/crates/vc-ltl), 5.3.1) | Fewer files in the repo, but a build-time dependency; you still add YY-Thunks yourself |
| **C. Ship nothing; require UCRT on the machine** | Users install KB2999226/KB3118401 and the VC++ redistributable | Needs Win7 **SP1** plus admin rights; workable for a controlled fleet, not for "download and run" |
| **D. Implement the compat layer yourself** | `#[cfg]` fallbacks and dynamic lookups in your own code (what `std` does internally) | Full control, no third-party binaries; per-API work, and it cannot fix third-party crates' static imports |
| **E. Change the requirement** | Run the workload on a newer OS (VM, remote, container host) | The only option that removes the problem class; pick it when Win7 is a soft constraint |

- **The `vc-ltl` crate** (official, same version) performs the layer-1 wiring in its own build script — the least-effort Rust integration when a build dependency is acceptable. The direct integration in §3 keeps both layers as repo assets (reproducible, offline) at the price of two directories to vendor.
- **Partial measures.** The win7 target alone fixes layer 2 only for `std`'s own calls: third-party crates still import Win8+ APIs, so a dependency-heavy application still fails. Two community wrappers exist — `oldwin` (crates.io 0.1.3, last updated 2024-12-25; bundles an old thunk set; not recommended) and [felixmaker/thunk](https://github.com/felixmaker/thunk) (packages VC-LTL5 + YY-Thunks behind an extra CLI build dependency; this guide's direct integration does not rely on it). Whatever you choose, **measure first** (§4).

## 3. Quick Start (Rust, MSVC)

### 3.1 Prerequisites

- **Nightly Rust with the `rust-src` component** — the hard prerequisite of `-Z build-std` (§1.4): `rustup toolchain install nightly` then `rustup component add rust-src --toolchain nightly`. Keep the component in step with the toolchain, and pin a nightly (`nightly-YYYY-MM-DD`) for releases — tier-3 targets have no upstream CI guarantee (§1.4).
- **An MSVC toolchain** (`link.exe`, e.g. Visual Studio Build Tools) — required by the `*-win7-windows-msvc` targets.
- **NASM on `PATH`** for 32-bit builds (`i686-win7-windows-msvc` under `-Z build-std`), and **7-Zip** for `VC-LTL-Binary.7z` (a 7z archive, not a zip).

### 3.2 Get and place the assets

Both packages come from [Chuyu-Team](https://github.com/Chuyu-Team); verify each download against the checksums in §8.1.

**VC-LTL5 v5.3.1 — asset `VC-LTL-Binary.7z`** ([GitHub Release](https://github.com/Chuyu-Team/VC-LTL5/releases/download/v5.3.1/VC-LTL-Binary.7z)). Extract it — the archive root holds `config/` and `TargetPlatform/` (the `VC-LTL-Binary/` prefix below assumes 7-Zip's default "extract to folder name") — then copy the release-tier libs for each architecture you ship:

```text
VC-LTL-Binary/TargetPlatform/6.0.6000.0/lib/x64/    -> your_project/assets/vc-ltl/x64/
VC-LTL-Binary/TargetPlatform/6.0.6000.0/lib/Win32/  -> your_project/assets/vc-ltl/x86/
```

Each directory contributes exactly four files — `libucrt.lib`, `libvcruntime.lib`, `ucrt.lib`, `vcruntime.lib` (the package also contains `*d.lib` debug variants and `.pdb` files; skip them). "6.0.6000.0" is the Vista-era CRT tier: there is no 6.1.7600 tier, and this one is the officially characterized tier for Win7 (VCRT 100%, UCRT 97.676% — residue appears as `LNK2001`, §1.5).

**YY-Thunks v1.2.2 — asset `YY-Thunks-Objs.zip`** ([GitHub Release](https://github.com/Chuyu-Team/YY-Thunks/releases/download/v1.2.2/YY-Thunks-Objs.zip)); the `YY-Thunks-Lib.zip` package is only needed for the lib route (§6.3). Copy `objs/x64/YY_Thunks_for_Win7.obj` to `your_project/assets/yy-thunks/YY_Thunks_for_Win7.obj` and the same-named file from `objs/x86/` to `your_project/assets/yy-thunks/YY_Thunks_for_Win7_x86.obj`. `_for_Win7` means "target = Win7": every API added after Win7 is covered. Both packages also contain `YY.Depends.Analyzer.exe` and its databases — when you copy the analyzer out, copy `Config/` **and** `objs/` beside it, or its diagnostics silently degrade (§4.1). The VC-LTL release libs are ~16–18 MB per architecture (v5.3.1: 18,051,022 B x64 / 16,355,592 B Win32; sizes vary by release) and the two objects ~2 MB each: small enough to commit (reproducible, offline builds); if you prefer a bootstrap download instead, keep it deterministic — a missing asset must fail the build loudly (the linker does: `LNK1181`).

### 3.3 Wire up `build.rs`

```rust
// build.rs — emit the Win7 link directives only for win7 targets
fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("win7") {
        let (arch, obj) = if target.contains("x86_64") {
            ("x64", "YY_Thunks_for_Win7.obj")
        } else {
            ("x86", "YY_Thunks_for_Win7_x86.obj")
        };
        println!("cargo:rustc-link-search=native=assets/vc-ltl/{arch}");   // layer 1
        println!("cargo:rustc-link-search=native=assets/yy-thunks");       // layer 2
        println!("cargo:rustc-link-arg={obj}");
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:kernel32.lib");       // ordering
        println!("cargo:rustc-link-arg=kernel32.lib");                     //   insurance
    }
}
```

- **Gate on the target; rely on the search order.** Without `target.contains("win7")`, ordinary Windows builds would silently link the Vista-tier CRT; `rustc-link-search` becomes `-LIBPATH` ahead of the SDK's search order — that is what makes the replacement libs win over the SDK's same-named ones.
- **The object must be on the link line** (`cargo:rustc-link-arg`), not merely referenced; and never write a bare `/NODEFAULTLIB` — it would also strip the `/DEFAULTLIB` directives that CRT inputs rely on. Only the kernel32-scoped form above is intended.
- **The subsystem version is optional here** (`/SUBSYSTEM:CONSOLE,6.01` as an extra link arg): if your linker default already produces `6.x` — it usually does — leave it off rather than fight the toolchain, but verify it (§4.2).

### 3.4 Build

```bash
# 64-bit release
cargo +nightly build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
# 32-bit (needs NASM on PATH)
cargo +nightly build --release -Z build-std=std,panic_abort --target i686-win7-windows-msvc
```

The first build compiles the entire standard library (10+ minutes on a laptop; later builds hit Cargo's cache — cache `target/` in CI). Every command must carry `-Z build-std=std,panic_abort` **and** `--target` (§1.4); a `cargo test` without them silently tests a different (non-win7) std. No `.cargo/config.toml` changes are required — the stock MSVC linker is used and the wiring lives in `build.rs` (§6.3 for LLD):

```toml
[target.x86_64-win7-windows-msvc]
# (same for i686) nothing else required — wiring lives in build.rs (§3.3)
```

## 4. Verification & Pass Criteria

### 4.1 The Analyzer (first choice)

`YY.Depends.Analyzer` reads your PE's static import table and diffs every entry against a per-OS export database:

```bash
# Git Bash / MSYS: the env prefix stops MSYS from rewriting the /Target: switches (pitfall 3)
MSYS_NO_PATHCONV=1 YY.Depends.Analyzer.exe target/x86_64-win7-windows-msvc/release/your_app.exe \
    /Target:6.1.7600 /IgnoreReady /ReportView:Table

# cmd.exe, single line (no MSYS conversion)
YY.Depends.Analyzer.exe target\x86_64-win7-windows-msvc\release\your_app.exe /Target:6.1.7600 /IgnoreReady /ReportView:Table
```

- `/Target:6.1.7600` selects the Windows 7 SP1 database; `/IgnoreReady` skips APIs YY-Thunks already covers; `/ReportView:{Table|CheckBox}` picks the layout; the report is written **next to the analyzed file**.

| Report content | Meaning |
|---|---|
| Empty (only the `# Report By …` title line) | **Pass** — no static-import gap against Win7 |
| `[x]` / `Yes` | the entry is covered by YY-Thunks |
| `No` + "found in `X.dll`" | the export exists elsewhere (classic `msvcrt.dll`, `ntdll.dll`) — inspect, usually fine |
| `not spuuorted <path>` | the `Config/` database was not found — the run is degraded, **not** a pass |

Three silent operational pitfalls:
1. **`Config/` and `objs/` must sit beside the analyzer** — a missing database does not error out (the report gets `not spuuorted <path>` and the run continues), and without `objs/{x64,x86}/YY_Thunks_for_*.obj` the `/IgnoreReady` switch silently becomes a no-op.
2. **Analyze single files when you can, and know where reports land** — folder analysis warns about same-named files (dependency analysis may be wrong), and the report is always written next to the analyzed file, so running inside a read-only toolchain directory fails or litters.
3. **From Git Bash / MSYS, disable path conversion** — run `MSYS_NO_PATHCONV=1 YY.Depends.Analyzer.exe <windows-path> /Target:6.1.7600 /IgnoreReady` (or set `MSYS2_ARG_CONV_EXCL='*'`); otherwise MSYS rewrites the `/Target:`-style switches to `C:/Program Files/Git/…` and the analyzer exits with its usage text (observed: rc=87; with the prefix, rc=0 and a normal report). The input must be a Windows-style path — convert an MSYS path first (`cygpath -w /c/…`).

**Boundary:** the analyzer sees only the **static import table** — not runtime `GetProcAddress`, not third-party DLLs' own imports, not the subsystem version, not machine prerequisites. An empty report is *necessary but not sufficient*; §4.3 maps each check to what it proves.

### 4.2 `objdump` (layers 1 and 3, without the analyzer)

Git for Windows ships no `objdump`; use w64devkit, MSYS2 binutils, or `llvm-objdump`. All three checks:

```bash
objdump -p your_app.exe | grep -i "DLL Name"                                        # where the CRT comes from
objdump -p your_app.exe | grep -iE "VCRUNTIME140|api-ms-win-crt-"                   # must print nothing
objdump -p your_app.exe | grep -iE "MajorSubsystemVersion|MinorSubsystemVersion"    # must be <= 6.1
```

- The reverse criterion is deliberately narrow (§1.2): `api-ms-win-core-*` and other system API sets are normal on Win7; only `api-ms-win-crt-*` and `VCRUNTIME140*` signal a missed layer-1 fix.
- The subsystem version lives in the PE optional header at **PE-signature + 0x48/+0x4A** (same offset in PE32 and PE32+, unlike other optional-header fields); values ≤ 6.1 load on Win7, while 10.0 (inherited from a prebuilt object or a `/SUBSYSTEM:…,10.0` argument) is refused even when every import exists. **PowerShell fallback:** `$b=[IO.File]::ReadAllBytes("your_app.exe"); $o=[BitConverter]::ToInt32($b,0x3C); '{0}.{1}' -f [BitConverter]::ToUInt16($b,$o+72), [BitConverter]::ToUInt16($b,$o+74)` prints e.g. `6.1`.

### 4.3 Runtime smoke test and pass criteria

Static checks cannot see the machine. On a real Windows 7 SP1 system (a VM is fine): it launches — no "DLL missing" (layer 1), no "entry point" (layer 2), no "not a valid Win32 application" (layer 3); exercise the features that load third-party DLLs, use HTTPS, or enumerate hardware; check Event Viewer → Application for loader errors — `STATUS_DLL_NOT_FOUND` (0xC0000135) and `STATUS_ENTRYPOINT_NOT_FOUND` (0xC0000139) name layer 1 vs layer 2.

| Check | Pass line | Proves | Does not prove |
|---|---|---|---|
| Analyzer `/Target:6.1.7600` | empty report | no static-import gap in the image | dynamic lookups, prebuilt DLLs, subsystem version, prerequisites |
| Import grep | no `api-ms-win-crt-*` / `VCRUNTIME140*` | layer 1 fixed | layers 2 and 3, prerequisites |
| Subsystem version | ≤ 6.1 | layer 3 fixed | layers 1 and 2 |
| Win7 SP1 smoke test | launches, core features work | all layers end to end, plus machine prerequisites | anything you did not exercise |

The essence: **verification is a diff between your image's static import surface and the target OS's export set**. Everything outside that surface (a dynamically resolved symbol, a DLL loaded at runtime, a registry prerequisite) must be named explicitly in release notes instead of assumed green.

### 4.4 Release checklist

1. `rust-src` matches the pinned nightly; every cargo invocation carries `-Z build-std` and `--target`.
2. `build.rs` injects both layers only when the target is a win7 target (§3.3).
3. `assets/vc-ltl/{x64,x86}` holds exactly the four release `.lib` files per architecture.
4. `assets/yy-thunks` holds the correct `.obj` per architecture.
5. Release build uses the win7 triple and `panic_abort` (§3.4).
6. Analyzer report (`/Target:6.1.7600 /IgnoreReady`) is empty.
7. Import grep shows no `api-ms-win-crt-*` / `VCRUNTIME140*`; subsystem version ≤ 6.1.
8. Prebuilt third-party DLLs: subsystem version normalized; payload hash checked at load time (§6.2).
9. Smoke test on Win7 SP1, including the HTTPS/TLS paths (§6.5).
10. VC-LTL5 (EPL-2.0) and YY-Thunks (MIT) notices included in the distribution (§8.1).
11. CI carries the same flags, or the release notes say "Win7 build not covered in CI".
12. Re-verify versions against §8.1 whenever you refresh the assets.

## 5. Pitfalls & Boundaries

### 5.1 Failures and their causes

| Symptom | Stage / layer | What to do |
|---|---|---|
| `LNK1181: cannot open input file 'YY_Thunks_for_Win7.obj'` | link | asset missing, misnamed for the architecture, or wrong path (§3.2–§3.3) |
| `LNK2001: unresolved external symbol` | link | a symbol neither layer provides: (a) a genuine gap of the 6.0.6000.0 tier (§1.5); (b) C++ libraries pulling MSVC-specific runtime pieces — try a no-exceptions equivalent; (c) C code linked with a different CRT model (§6.1) |
| At runtime: `api-ms-win-crt-*` missing | load / layer 1 | the VC-LTL search path was not effective (§5.2) |
| At runtime: "procedure entry point" | load / layer 2 | the thunks are not intercepting (§5.2) |

### 5.2 When the injections seem ineffective

Check, in order: ① `assets/vc-ltl/{x64,x86}/` holds the four `.lib` files and `build.rs` emits the search path for the **matching** architecture; ② force the build script to re-run (`touch build.rs`) so a stale link line is not being reused; ③ `assets/yy-thunks/` holds the right `.obj`, and the link args include it *plus* the `/NODEFAULTLIB:kernel32.lib` + `kernel32.lib` pair (§3.3).

### 5.3 Runtime degradation that is not a missing export

Some crates behave differently on Win7 for reasons other than imports — API semantics, permissions, or an internal fallback. If the analyzer shows zero gaps but a feature still misbehaves, do not chase the thunk layer: gate on the OS version and degrade gracefully. Use `RtlGetVersion` (not `GetVersionEx`, which compatibility shims can lie to):

```rust
#[cfg(windows)]
fn is_windows_10_or_later() -> bool {
    // Read the real version through RtlGetVersion (RTL_OSVERSIONINFOW):
    // true only for major version >= 10 — false on Win7/8/8.1.
}
```

Call sites then keep full functionality on modern systems and take a reduced path on Win7 (fewer hardware collectors, disabled optional features, explicit "unsupported on this OS" results).

### 5.4 Look-alikes that are not replacements

| Common idea | Why it does not replace the layers |
|---|---|
| "Just statically link the CRT (`+crt-static`)" | changes only where CRT code lives; layer 2 is untouched (§6.4) |
| "YY-Thunks will fix the third-party DLL too" | no — a DLL's imports are fixed when it is built (§6.2) |
| "The analyzer says zero, so we are done" | it sees static imports only (§4.3) |
| "Switch to LLD / `rust-lld`" | with the obj route LLD reports duplicate symbols (§6.3) |
| "Use a blanket `/NODEFAULTLIB`" | it also strips the `/DEFAULTLIB` directives CRT inputs rely on; only the kernel32-scoped form in §3.3 is intended |

## 6. Advanced Topics

### 6.1 Native C/C++ dependencies compiled by your build

C sources compiled into the binary by build scripts (the `cc` crate, e.g. vendored `libz-sys`-style or `libgit2-sys`-style crates) go through the same MSVC toolchain link, so **the VC-LTL search path and the YY-Thunks object cover them too** — no extra step:

- **Do not flip only the C part to `/MT`.** Rust links its CRT dynamically by default; static-CRT C objects inside a dynamic-CRT image mix two CRT models and duplicate state. Keep the C dependencies on the image's CRT selection — the same-named replacement libraries still take over their UCRT symbol resolution (§7.1 explains how a *pure* C/C++ project should choose).
- Extra import libraries the C code requests (`winhttp.lib`, `crypt32.lib`, `rpcrt4.lib`, …) resolve normally — those DLLs exist on Win7; verify the result like any other binary (§4).
- If a dependency hard-codes its own CRT choice (`#pragma comment(lib, …)`, its own CMake cache), fix that in the dependency's configuration rather than patching the final link.

### 6.2 Precompiled third-party DLLs

If your app loads a DLL built elsewhere (a renderer, codec, or vendor SDK), none of the above touches it — the thunk object only fixes *your* image's imports. Treat the DLL as its own compatibility project:

1. **Normalize its PE subsystem version before shipping.** Newer upstream builds declare 10.0 and Win7 refuses the module even when every import exists. Rewrite the version pair to 6.1 as a build step: locate the optional header through `e_lfanew` and patch the two `u16` fields at PE-signature + 0x48/+0x4A (the same offset in both PE32 and PE32+, §4.2) instead of assuming a fixed file offset; make the rewrite idempotent, and read the file back to confirm. Any checksum you record must be of the **post-rewrite** bytes.
2. **Verify the payload at load time, not only at download time.** Store the DLL (or its compressed form) together with a hard-coded SHA-256 of the exact shipped bytes, re-hash every time it is extracted or reused, and treat a mismatch as a hard failure naming the expected value — a partial write, a stale copy, or tampering all look like "a valid DLL" to the loader.
3. **Attribute failures to the DLL.** Keep it behind a feature/target gate, load it lazily, keep an in-process fallback, and record which backend served a result, so a crash or degraded result points at the payload rather than at your code.

### 6.3 DLL projects, and the linker choice

A Rust `cdylib` adds one decision from the YY-Thunks Readme: it recommends a custom entry point (`DllMainCRTStartupForYY_Thunks`, selected with `/alternatename` on the obj route and `-ENTRY:…` on the lib route), because `thread_local` initialization otherwise depends on the CRT startup path — the Readme documents crashes on XP-era systems without it. For a Win7-only DLL this is not verified here: test `thread_local` explicitly before shipping. The linker choice is a related dependency: the **obj route assumes the MSVC linker** (rustc's default on `*-windows-msvc`), because LLD resolves objects/archives differently and reports **duplicate symbols** for the YY-Thunks object. If you must use LLD (`-Zlinker-features=+lld`, `-Clinker=rust-lld`), switch to the **lib route** (`YY-Thunks-Lib.zip`: `-LIBPATH` ahead of the Windows SDK plus `-SUBSYSTEM:…`) and re-run §4 — a selection dependency, not a drop-in optimization.

### 6.4 `+crt-static`

`-C target-feature=+crt-static` embeds the UCRT into your binary and removes the "CRT DLL" symptom — a real, supported configuration, but **not a replacement** for the two-layer approach:

1. **It does not address layer 2.** Win7 failures are dominated by static imports of Win8+ Win32 APIs; where the CRT code lives changes nothing about `GetSystemTimePreciseAsFileTime` being imported by a crate.
2. **Multi-module architectures collide with it.** Every module carrying its own CRT can exhaust the FLS (fiber-local storage) index budget — the limitation VC-LTL5 was designed to avoid.
3. **Its OS support surface is policy-bound.** Static UCRT availability follows Microsoft's UCRT strategy (the Vista–8.1 line is based on the Win10 1607 UCRT; redistributables require Win7 SP1), and this configuration is outside this guide's verified scope.

Use it only when your architecture is a single binary and layer 1 is your only problem; the two-layer recipe remains the verified default.

### 6.5 The machine prerequisite: TLS 1.2

Windows 7 SP1 ships TLS 1.0 enabled; TLS 1.1/1.2 are supported but **disabled by default** in the system stack (Schannel/WinHTTP) until **KB3140245** is installed and `DefaultSecureProtocols` (DWORD, e.g. `0x00000A00` for TLS 1.1+1.2) is set under both `HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\WinHttp` and the `\Wow6432Node\` twin for 32-bit processes. Alternatively, enable the protocols from the application via `WINHTTP_OPTION_SECURE_PROTOCOLS` (WinHTTP) or the Schannel flags instead of relying on the registry value ([KB3140245](https://support.microsoft.com/en-us/help/3140245/update-to-enable-tls-1-1-and-tls-1-2-as-a-default-secure-protocols-in)).

Boundaries: no TLS 1.3 and missing modern cipher suites leave some endpoints unreachable even after the update; the update only affects the *system* TLS stack (applications embedding their own TLS library do not depend on it); and this is a deployment prerequisite — no build flag fixes it, and the analyzer cannot see it (§4.3).

## 7. Non-Rust Projects (C/C++ and Others)

### 7.1 C/C++ with MSVC

VC-LTL5 is the same concept for C/C++ projects; its Readme documents four official integration shapes:

| Shape | Typical use |
|---|---|
| NuGet package | Visual Studio projects |
| Property sheet (`VC-LTL helper for Visual Studio.props`) | hand-rolled VS builds (the helper records `HKCU\Code\VC-LTL`) |
| CMake / qmake / nmake helpers | non-VS build systems |
| Manual: `-LIBPATH` ahead of the SDK plus the four libraries | fully manual or portable builds |

- **For a pure C/C++ project, follow the official `/MT` guidance.** The VC-LTL5 Readme asks for `/MT` (compiler-level static CRT) at several points; the replacement libraries then take over CRT symbol resolution at link time.
- **YY-Thunks**: add the `.obj` to the link (MSVC `link.exe`; LLD reports duplicate symbols) or take the lib route (`-LIBPATH` above the Windows SDK plus `-SUBSYSTEM:…,<version>`). DLL projects also need the custom entry point (§6.3).
- **Set the subsystem version explicitly** — `Linker → System → Minimum Required Version` (e.g. `6.01`) — the C/C++ counterpart of the Rust `/SUBSYSTEM` link arg; leaving it to the SDK default is how layer-3 failures appear.

> v5.3.1 behavior change: the VC-LTL NuGet package no longer pulls in YY-Thunks automatically, so old-system support must add YY-Thunks explicitly.

### 7.2 MinGW, .NET NativeAOT, and other ecosystems

The three-layer model still applies where the tools differ. **MinGW and other compilers:** YY-Thunks supports arbitrary toolchains with MSVC-compatible linking (obj/lib route), while VC-LTL5 is MSVC-oriented; MinGW runtimes have their own CRT story, so layer 1 needs an equivalent solution from that ecosystem — audit with the same import and subsystem checks (§4.2). **.NET NativeAOT:** set `SupportedOSPlatformVersion` to the lowest OS you support, and add the YY-Thunks package for missing exports (the YY-Thunks Readme has the example). **Other languages** — decision flow, in order: ① identify the failing layer from the produced binary (§4.2); ② check whether the toolchain can state a minimum OS version (answers layer 3); ③ check whether the CRT can be replaced (VC-LTL style) or statically linked (layer 1) and whether the ecosystem offers missing-export replacement (layer 2). For **Windows XP/Vista**, both vendor projects document lower targets — YY-Thunks ships `_for_WinXP` / `_for_Vista` (and an x86 `_for_Win2K`) objects, and VC-LTL5 has 5.1.2600.0 / 5.2.3790.0 tiers — with different subsystem versions and SDK floors. That is the same model with different tier choices; it is outside this guide's verification.

## 8. Appendix: Versions, Licenses, Sources

### 8.1 Versions, checksums, licenses

| Component | Version (released) | Asset | Official SHA-256 | Size |
|---|---|---|---|---|
| VC-LTL5 | v5.3.1 (2025-12-12) | `VC-LTL-Binary.7z` | `7a18799ed3aa84a225610a5447a56bc534c5c98ccb8dec05caba0e3f633431ad` | 18,657,123 B |
| YY-Thunks | v1.2.2 (2026-07-20) | `YY-Thunks-Objs.zip` | `518ed7ef4825e8a41997fbccfa2c8090cf31a6038fd51520a2e49886f947f9fc` | 14,108,378 B |
| YY-Thunks | v1.2.2 | `YY-Thunks-Lib.zip` (lib route only) | `ffe4d9c1b6bb53225ee2af1cac7b36bce90bb1f33ae65f9ba523debcb33ce6ab` | 126,729,319 B |

All values re-checked on **2026-09-13** against the GitHub release metadata (`digest` fields — upstream's own hashes, not locally recomputed). Download links and extraction steps are in §3.2; verify after download:

```bash
sha256sum VC-LTL-Binary.7z                    # Git Bash / Linux / macOS
certutil -hashfile VC-LTL-Binary.7z SHA256    # Windows cmd
```

**Licenses:** VC-LTL5 is **EPL-2.0** (Eclipse Public License 2.0 — not MIT, a common mislabel); YY-Thunks is **MIT**. Both are by [Chuyu-Team](https://github.com/Chuyu-Team); if you vendor their libraries/objects and ship binaries that include them, keep their license texts and attributions in your distribution — both licenses permit commercial redistribution with notice.

### 8.2 Glossary

| Term | Meaning |
|---|---|
| UCRT (Universal CRT) | Windows' shared C runtime; an OS component only since Win10, an add-on for Win7 |
| VCRUNTIME | The C++ runtime support DLL (`VCRUNTIME140.dll` family) |
| API set (`api-ms-win-*`) | Loader-level name forwarding present since Win7; only `api-ms-win-crt-*` is UCRT-specific |
| Subsystem version | PE header field declaring the minimum OS the image requires |
| thunk | A small forwarding shim that substitutes for an API |
| IAT (import address table) | Where the loader writes resolved import addresses |
| Delayed import / fallback | Resolve the API at runtime; use a substitute implementation when absent |
| CRT replacement library | The VC-LTL style of library: same-named static libraries hosted on `msvcrt.dll` |
| tier-3 target | A Rust target with no official builds; you compile `std` yourself |
| Link order | The sequence in which the linker consumes objects and archives; decides who wins a symbol |
| Cross-toolchain | Building for a target whose toolchain differs from the host's (relevant to §7.2) |

### 8.3 Sources (accessed 2026-09-13)

- Microsoft Learn — [Universal CRT deployment](https://learn.microsoft.com/en-us/cpp/windows/universal-crt-deployment): UCRT as an OS component since Win10, KB2999226/KB3118401, SP1 requirement, app-local limits.
- Rust — [release notes 1.78.0](https://blog.rust-lang.org/2024/05/02/Rust-1.78.0/) and [platform support](https://doc.rust-lang.org/nightly/rustc/platform-support.html): Windows 10 minimum for the default targets; tier-3 status of `*-win7-windows-msvc`; i686 alignment footnote.
- Cargo book — [`-Z build-std`](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#build-std): the three requirements (`rust-src`, nightly, every invocation).
- [VC-LTL5](https://github.com/Chuyu-Team/VC-LTL5) ([release v5.3.1](https://github.com/Chuyu-Team/VC-LTL5/releases/tag/v5.3.1)): replacement-library mechanics, coverage table (97.676% / 100%), integration shapes, `/MT` guidance, EPL-2.0 license, and the v5.3.1 note that NuGet no longer depends on YY-Thunks.
- [YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks) ([release v1.2.2](https://github.com/Chuyu-Team/YY-Thunks/releases/tag/v1.2.2)): object/lib routes, the LLD duplicate-symbol note, the DLL entry point, and the per-OS export database used in §1.3.
- Microsoft — [PE format, optional-header fields](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format) and [KB3140245](https://support.microsoft.com/en-us/help/3140245/update-to-enable-tls-1-1-and-tls-1-2-as-a-default-secure-protocols-in): subsystem version semantics; TLS 1.1/1.2 as default secure protocols.
- Community — [felixmaker/thunk](https://github.com/felixmaker/thunk) (wrapper automating VC-LTL5 + YY-Thunks for Rust; external build dependency, not required here), crates.io [`vc-ltl`](https://crates.io/crates/vc-ltl) and [`oldwin`](https://crates.io/crates/oldwin) (5.3.1 / 0.1.3), and [w64devkit](https://github.com/skeeto/w64devkit) (a portable `objdump` for §4.2).
