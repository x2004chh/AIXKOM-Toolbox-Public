# Rust 依赖许可原文

本目录由 `migration/l11b/collect_rust_licenses.py` 离线生成（L11b-1），不要手改；依赖变化时重跑脚本。

- Cargo.lock SHA-256：`CC0450D53051C7B7341C2D2EF29F9775FEAF9B878CDB449DEFCA0A4E03155074`
- 工具链：`cargo 1.100.1 (3acc79c0c 2026-11-05)`，目标 `x86_64-pc-windows-msvc`
- 依赖图：`cargo tree --offline --locked -e normal,build --target x86_64-pc-windows-msvc -p <制品>`；“链接”取自 `-e normal,no-proc-macro`，其余为“构建期”（build 脚本依赖与过程宏及其依赖）。不含 dev-dependencies。
- 原文来源：`cargo metadata` 给出的 `manifest_path` 所在目录（本机 registry 缓存），文件逐字节复制，未改写。
- 目录名为 `<name>-<version>/`；`INDEX.json` 记录 name、version、license、license_file、source、各制品中的角色（linked / build-time）、复制的文件名及 SHA-256。

主 EXE 统计时额外启用特性 `release-bundle`（未启用 `test-doubles`）。L11a 将增加的 `release-bundle` 特性按设计只切换内部 crate、不新增第三方依赖；L11c 须用 `--host-features release-bundle` 重跑并与本目录比对。

## 统计

| 制品 | 第三方包 | 链接进二进制 | 仅构建期 | 第一方 crate |
|---|---|---|---|---|
| `aixkom-toolbox-rustdev` | 327 | 245 | 82 | 51 |
| `liveclip-asr-worker` | 28 | 18 | 10 | 1 |

两个制品合计不同的第三方包 327 个，已复制原文的包 319 个，文件 586 个。

### `aixkom-toolbox-rustdev` 许可表达式分布

| 表达式 | 链接 | 构建期 |
|---|---|---|
| `MIT OR Apache-2.0` | 123 | 35 |
| `MIT` | 38 | 23 |
| `Apache-2.0 OR MIT` | 20 | 11 |
| `Unicode-3.0` | 15 | 3 |
| `MIT/Apache-2.0` | 6 | 3 |
| `Unlicense OR MIT` | 5 | 1 |
| `MPL-2.0` | 1 | 4 |
| `MIT OR Apache-2.0 OR Zlib` | 3 | 1 |
| `Apache-2.0` | 3 | 0 |
| `BSD-3-Clause` | 3 | 0 |
| `Apache-2.0 OR ISC OR MIT` | 2 | 0 |
| `BSD-2-Clause` | 2 | 0 |
| `BSD-3-Clause OR Apache-2.0` | 2 | 0 |
| `BSL-1.0` | 2 | 0 |
| `CC0-1.0 OR MIT-0 OR Apache-2.0` | 2 | 0 |
| `ISC` | 2 | 0 |
| `MIT OR Zlib OR Apache-2.0` | 2 | 0 |
| `Unlicense/MIT` | 2 | 0 |
| `Zlib` | 2 | 0 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 | 0 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 0 | 1 |
| `0BSD OR MIT OR Apache-2.0` | 1 | 0 |
| `Apache-2.0 / MIT` | 1 | 0 |
| `Apache-2.0 AND ISC` | 1 | 0 |
| `Apache-2.0 AND MIT` | 1 | 0 |
| `Apache-2.0 OR BSL-1.0` | 1 | 0 |
| `BSD-3-Clause AND MIT` | 1 | 0 |
| `BSD-3-Clause/MIT` | 1 | 0 |
| `CDLA-Permissive-2.0` | 1 | 0 |
| `Zlib OR Apache-2.0 OR MIT` | 1 | 0 |

### `liveclip-asr-worker` 许可表达式分布

| 表达式 | 链接 | 构建期 |
|---|---|---|
| `MIT OR Apache-2.0` | 12 | 8 |
| `Apache-2.0 OR MIT` | 2 | 0 |
| `MIT` | 2 | 0 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 0 | 1 |
| `MIT/Apache-2.0` | 0 | 1 |
| `Unlicense OR MIT` | 1 | 0 |
| `Zlib` | 1 | 0 |

## 需要注意的包

### copyleft（必选，无法选择其他许可）

- `cssparser 0.38.0`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time
- `cssparser-macros 0.7.1`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time
- `dtoa-short 0.3.5`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time
- `option-ext 0.2.0`：`MPL-2.0`；aixkom-toolbox-rustdev=linked
- `selectors 0.41.0`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time；无原文的标识：MPL-2.0

### copyleft（表达式中有可选替代）

无。

### 不常见许可或带 WITH 例外

- `cssparser 0.38.0`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time
- `cssparser-macros 0.7.1`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time
- `dtoa-short 0.3.5`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time
- `option-ext 0.2.0`：`MPL-2.0`；aixkom-toolbox-rustdev=linked
- `selectors 0.41.0`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time；无原文的标识：MPL-2.0
- `webpki-roots 1.0.12`：`CDLA-Permissive-2.0`；aixkom-toolbox-rustdev=linked

### 缓存中缺许可原文

- `alloc-stdlib 0.3.0`：`BSD-3-Clause`；aixkom-toolbox-rustdev=linked；无原文的标识：BSD-3-Clause
- `clipboard-win 5.5.0`：`BSL-1.0`；aixkom-toolbox-rustdev=linked；无原文的标识：BSL-1.0
- `libwebp-sys 0.9.6`：`MIT`；aixkom-toolbox-rustdev=linked；无原文的标识：MIT
- `selectors 0.41.0`：`MPL-2.0`；aixkom-toolbox-rustdev=build-time；无原文的标识：MPL-2.0
- `tauri-plugin 2.8.0`：`Apache-2.0 OR MIT`；aixkom-toolbox-rustdev=build-time；无原文的标识：Apache-2.0, MIT
- `turbojpeg-sys 1.2.0`：`Unlicense OR MIT`；aixkom-toolbox-rustdev=linked；无原文的标识：MIT, Unlicense
- `unicode-casefold 0.2.0`：`MIT/Apache-2.0`；aixkom-toolbox-rustdev=linked；无原文的标识：Apache-2.0, MIT
- `webview2-com 0.39.1`：`MIT`；aixkom-toolbox-rustdev=linked；无原文的标识：MIT
- `webview2-com-macros 0.8.1`：`MIT`；aixkom-toolbox-rustdev=build-time；无原文的标识：MIT
- `webview2-com-sys 0.39.1`：`MIT`；aixkom-toolbox-rustdev=linked；无原文的标识：MIT

### license 字段为空且无 license-file

无。

### 只有 license-file

无。

### license-file 指向的文件不存在

无。

### Apache-2.0 且带 NOTICE

无。

### 已有原文不能覆盖表达式（需补原文或人工核对）

无。

### 含特征库未收录的许可标识，需人工核对原文

- `webpki-roots 1.0.12`：`CDLA-Permissive-2.0`；aixkom-toolbox-rustdev=linked

### 非 crates.io 来源

无。

### registry 缓存中缺源码目录

无。

## 内嵌原生代码或预编译库的包

下列包含 C/C++/汇编源码、预编译库或声明 `links`。子目录中的许可类文件以 `scope=bundled-native` 复制到同一目录（保留相对路径），不计入 crate 自身许可表达式的覆盖判断。“条件目录”指只在对应特性启用时才编译、本次未复制的子目录。

| 包 | 主 EXE | worker | links | C/汇编文件 | 预编译库 | 子目录许可文件 | 条件目录（未复制） |
|---|---|---|---|---|---|---|---|
| `freetype-sys-nopng 0.24.0` | linked | — | freetype | 490 | — | freetype2/LICENSE.TXT<br>freetype2/docs/FTL.TXT<br>freetype2/docs/GPLv2.TXT | — |
| `libsqlite3-sys 0.41.0` | linked | — | sqlite3 | 6 | — | — | — |
| `libwebp-sys 0.9.6` | linked | — | — | 207 | — | vendor/AUTHORS<br>vendor/COPYING<br>vendor/PATENTS | — |
| `ring 0.17.14` | linked | — | ring_core_0_17_14_ | 135 | pregenerated/aes-gcm-avx2-x86_64-nasm.o<br>pregenerated/aesni-gcm-x86_64-nasm.o<br>pregenerated/aesni-x86-win32n.o<br>pregenerated/aesni-x86_64-nasm.o<br>pregenerated/chacha-x86-win32n.o<br>pregenerated/chacha-x86_64-nasm.o<br>pregenerated/chacha20_poly1305_x86_64-nasm.o<br>pregenerated/ghash-x86-win32n.o<br>pregenerated/ghash-x86_64-nasm.o<br>pregenerated/p256-x86_64-asm-nasm.o<br>pregenerated/sha256-x86_64-nasm.o<br>pregenerated/sha512-x86_64-nasm.o<br>pregenerated/vpaes-x86-win32n.o<br>pregenerated/vpaes-x86_64-nasm.o<br>pregenerated/x86-mont-win32n.o<br>pregenerated/x86_64-mont-nasm.o<br>pregenerated/x86_64-mont5-nasm.o | src/polyfill/once_cell/LICENSE-APACHE<br>src/polyfill/once_cell/LICENSE-MIT<br>third_party/fiat/LICENSE | — |
| `turbojpeg-sys 1.2.0` | linked | — | turbojpeg | 288 | — | libjpeg-turbo/LICENSE.md<br>libjpeg-turbo/README.ijg<br>libjpeg-turbo/release/License.rtf | — |
| `vswhom-sys 0.1.3` | build-time | — | — | 1 | — | — | — |
| `webview2-com-sys 0.39.1` | linked | — | — | 0 | arm64/WebView2Loader.dll<br>arm64/WebView2Loader.dll.lib<br>arm64/WebView2LoaderStatic.lib<br>x64/WebView2Loader.dll<br>x64/WebView2Loader.dll.lib<br>x64/WebView2LoaderStatic.lib<br>x86/WebView2Loader.dll<br>x86/WebView2Loader.dll.lib<br>x86/WebView2LoaderStatic.lib | — | — |
| `windows_x86_64_msvc 0.53.1` | linked | — | — | 0 | lib/windows.0.53.0.lib | — | — |

## 只在测试特性或 dev 边下才引入的包

- `aixkom-toolbox-rustdev` dev 边（-e normal,build,dev）：新增第三方 0 个；这些包不在上表，也不复制原文。
- `aixkom-toolbox-rustdev` --features test-doubles：新增第三方 0 个；这些包不在上表，也不复制原文。
- `aixkom-toolbox-rustdev` --features live-source/loopback-fixture：新增第三方 0 个；这些包不在上表，也不复制原文。
- `liveclip-asr-worker` dev 边（-e normal,build,dev）：新增第三方 2 个（`windows-link 0.2.1`, `windows-sys 0.61.2`）；这些包不在上表，也不复制原文。

## 全表

| 包 | 版本 | 许可 | 主 EXE | worker | 文件 |
|---|---|---|---|---|---|
| `adler2` | 2.0.1 | `0BSD OR MIT OR Apache-2.0` | linked | — | LICENSE-0BSD、LICENSE-APACHE、LICENSE-MIT |
| `aho-corasick` | 1.1.5 | `Unlicense OR MIT` | linked | — | COPYING、LICENSE-MIT、UNLICENSE |
| `alloc-no-stdlib` | 3.0.0 | `BSD-3-Clause` | linked | — | LICENSE |
| `alloc-stdlib` | 0.3.0 | `BSD-3-Clause` | linked | — | **缺** |
| `anyhow` | 1.0.105 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `arboard` | 3.7.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE.txt、LICENSE-MIT.txt |
| `atomic-waker` | 1.1.2 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE-THIRD-PARTY |
| `autocfg` | 1.5.1 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `base64` | 0.22.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `base64` | 0.23.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `bit-set` | 0.11.1 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `bit-vec` | 0.10.2 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `bitflags` | 2.13.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `block-buffer` | 0.10.4 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `block-buffer` | 0.12.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `brotli` | 9.1.5 | `BSD-3-Clause AND MIT` | linked | — | LICENSE.BSD-3-Clause、LICENSE.MIT |
| `brotli-decompressor` | 6.4.2 | `BSD-3-Clause/MIT` | linked | — | LICENSE |
| `bumpalo` | 3.20.4 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `bytemuck` | 1.25.2 | `Zlib OR Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE-ZLIB |
| `byteorder` | 1.5.1 | `Unlicense OR MIT` | build-time | — | COPYING、LICENSE-MIT、UNLICENSE |
| `byteorder-lite` | 0.1.0 | `Unlicense OR MIT` | linked | — | LICENSE-MIT、UNLICENSE |
| `bytes` | 1.12.2 | `MIT` | linked | — | LICENSE |
| `camino` | 1.2.6 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `cargo-platform` | 0.3.3 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `cargo_metadata` | 0.23.1 | `MIT` | build-time | — | LICENSE-MIT |
| `cargo_toml` | 1.0.1 | `Apache-2.0 OR MIT` | build-time | — | LICENSE |
| `cc` | 1.14.0 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `cfb` | 0.14.0 | `MIT` | linked | — | LICENSE |
| `cfg-if` | 1.0.5 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `chrono` | 0.4.46 | `MIT OR Apache-2.0` | linked | — | LICENSE.txt |
| `clipboard-win` | 5.5.0 | `BSL-1.0` | linked | — | **缺** |
| `cmake` | 0.1.58 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `color_quant` | 1.1.0 | `MIT` | linked | — | LICENSE |
| `const-oid` | 0.10.3 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `constant_time_eq` | 0.6.2 | `CC0-1.0 OR MIT-0 OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-CC0、LICENSE-MIT0 |
| `cookie` | 0.18.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `cpufeatures` | 0.2.17 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `cpufeatures` | 0.3.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `crc32fast` | 1.5.6 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `crossbeam-channel` | 0.5.17 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE-THIRD-PARTY |
| `crossbeam-utils` | 0.8.23 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `crypto-common` | 0.1.7 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `crypto-common` | 0.2.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `cssparser` | 0.38.0 | `MPL-2.0` | build-time | — | LICENSE |
| `cssparser-macros` | 0.7.1 | `MPL-2.0` | build-time | — | LICENSE |
| `ctor` | 1.0.14 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `darling` | 0.24.1 | `MIT` | build-time | — | LICENSE |
| `darling_core` | 0.24.1 | `MIT` | build-time | — | LICENSE |
| `darling_macro` | 0.24.1 | `MIT` | build-time | — | LICENSE |
| `deranged` | 0.5.9 | `MIT OR Apache-2.0` | linked | — | LICENSE-Apache、LICENSE-MIT |
| `derive_more` | 2.1.1 | `MIT` | build-time | — | LICENSE |
| `derive_more-impl` | 2.1.1 | `MIT` | build-time | — | LICENSE |
| `digest` | 0.10.7 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `digest` | 0.11.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `dirs` | 7.0.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `dirs-sys` | 0.5.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `displaydoc` | 0.2.7 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `dom_query` | 0.30.0 | `MIT` | build-time | — | LICENSE |
| `dpi` | 0.1.2 | `Apache-2.0 AND MIT` | linked | — | LICENSE、LICENSE-LIBM-MIT |
| `dtoa` | 1.0.11 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `dtoa-short` | 0.3.5 | `MPL-2.0` | build-time | — | LICENSE |
| `dunce` | 1.0.5 | `CC0-1.0 OR MIT-0 OR Apache-2.0` | linked | — | LICENSE |
| `dyn-clone` | 1.0.20 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `embed-resource` | 3.0.12 | `MIT` | build-time | — | LICENSE |
| `encoding_rs` | 0.8.35 | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | linked | — | COPYRIGHT、LICENSE-APACHE、LICENSE-MIT、LICENSE-WHATWG |
| `equivalent` | 1.0.3 | `Apache-2.0 OR MIT` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `erased-serde` | 0.4.11 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `error-code` | 3.4.0 | `BSL-1.0` | linked | — | LICENSE |
| `fallible-iterator` | 0.3.0 | `MIT/Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `fallible-streaming-iterator` | 0.1.9 | `MIT/Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `fastrand` | 2.5.0 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `fdeflate` | 0.3.7 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `find-msvc-tools` | 0.1.18 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `flate2` | 1.1.11 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `fnv` | 1.0.7 | `Apache-2.0 / MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `foldhash` | 0.2.0 | `Zlib` | linked | linked | LICENSE |
| `form_urlencoded` | 1.2.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `freetype-sys-nopng` | 0.24.0 | `MIT` | linked | — | LICENSE、freetype2/docs/FTL.TXT、freetype2/docs/GPLv2.TXT、freetype2/LICENSE.TXT |
| `futures-channel` | 0.3.34 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `futures-core` | 0.3.34 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `futures-io` | 0.3.34 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `futures-sink` | 0.3.34 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `futures-task` | 0.3.34 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `futures-util` | 0.3.34 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `generic-array` | 0.14.7 | `MIT` | linked | linked | LICENSE |
| `getrandom` | 0.2.17 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `getrandom` | 0.3.4 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `getrandom` | 0.4.4 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `gif` | 0.14.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `glob` | 0.3.4 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `hashbrown` | 0.12.3 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `hashbrown` | 0.17.2 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `hashlink` | 0.12.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `heck` | 0.5.0 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `hmac` | 0.12.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `html-escape` | 0.2.15 | `MIT` | linked | — | LICENSE |
| `html5ever` | 0.40.1 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `http` | 1.6.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `http-body` | 1.1.0 | `MIT` | linked | — | LICENSE |
| `http-body-util` | 0.1.5 | `MIT` | linked | — | LICENSE |
| `httparse` | 1.10.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `httpdate` | 1.0.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `hybrid-array` | 0.4.16 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `hyper` | 1.13.1 | `MIT` | linked | — | LICENSE |
| `hyper-rustls` | 0.27.10 | `Apache-2.0 OR ISC OR MIT` | linked | — | LICENSE-APACHE、LICENSE-ISC、LICENSE-MIT |
| `hyper-util` | 0.1.22 | `MIT` | linked | — | LICENSE |
| `ico` | 0.6.0 | `MIT` | build-time | — | LICENSE |
| `icu_collections` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `icu_locale_core` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `icu_normalizer` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `icu_normalizer_data` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `icu_properties` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `icu_properties_data` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `icu_provider` | 2.4.0 | `Unicode-3.0` | linked | — | LICENSE |
| `ident_case` | 1.0.1 | `MIT/Apache-2.0` | build-time | — | LICENSE |
| `idna` | 1.1.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `idna_adapter` | 1.2.2 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `image` | 0.25.10 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `image-webp` | 0.2.5 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `indexmap` | 1.9.3 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `indexmap` | 2.14.2 | `Apache-2.0 OR MIT` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `infer` | 0.22.0 | `MIT` | linked | — | LICENSE |
| `ipnet` | 2.12.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `itoa` | 1.0.19 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `jobserver` | 0.1.35 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `json-patch` | 5.0.0 | `MIT/Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `jsonptr` | 0.8.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `kamadak-exif` | 0.6.2 | `BSD-2-Clause` | linked | — | LICENSE |
| `keyboard-types` | 0.8.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `libc` | 0.2.191 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `libsqlite3-sys` | 0.41.0 | `MIT` | linked | — | LICENSE |
| `libwebp-sys` | 0.9.6 | `MIT` | linked | — | vendor/AUTHORS、vendor/COPYING、vendor/PATENTS |
| `litemap` | 0.8.3 | `Unicode-3.0` | linked | — | LICENSE |
| `lock_api` | 0.4.14 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `log` | 0.4.35 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `markup5ever` | 0.40.0 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `memchr` | 2.8.4 | `Unlicense OR MIT` | linked | linked | COPYING、LICENSE-MIT、UNLICENSE |
| `mime` | 0.3.18 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `miniz_oxide` | 0.8.9 | `MIT OR Zlib OR Apache-2.0` | linked | — | LICENSE、LICENSE-APACHE.md、LICENSE-MIT.md、LICENSE-ZLIB.md |
| `miniz_oxide` | 0.9.1 | `MIT OR Zlib OR Apache-2.0` | linked | — | LICENSE、LICENSE-APACHE.md、LICENSE-MIT.md、LICENSE-ZLIB.md |
| `mio` | 1.2.5 | `MIT` | linked | — | LICENSE |
| `moxcms` | 0.8.1 | `BSD-3-Clause OR Apache-2.0` | linked | — | LICENSE-APACHE.md、LICENSE.md |
| `muda` | 0.22.2 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE.spdx |
| `mutate_once` | 0.1.2 | `BSD-2-Clause` | linked | — | LICENSE |
| `new_debug_unreachable` | 1.0.6 | `MIT` | build-time | — | LICENSE-MIT |
| `num-bigint` | 0.4.8 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `num-conv` | 0.2.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-Apache、LICENSE-MIT |
| `num-integer` | 0.1.47 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `num-traits` | 0.2.19 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `once_cell` | 1.21.4 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `option-ext` | 0.2.0 | `MPL-2.0` | linked | — | LICENSE.txt |
| `parking_lot` | 0.12.5 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `parking_lot_core` | 0.9.12 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `percent-encoding` | 2.3.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `phf` | 0.14.0 | `MIT` | linked | — | LICENSE |
| `phf_codegen` | 0.14.0 | `MIT` | build-time | — | LICENSE |
| `phf_generator` | 0.14.0 | `MIT` | build-time | — | LICENSE |
| `phf_macros` | 0.14.0 | `MIT` | build-time | — | LICENSE |
| `phf_shared` | 0.14.0 | `MIT` | linked | — | LICENSE |
| `pin-project-lite` | 0.2.19 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `pkg-config` | 0.3.34 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `plist` | 1.10.5 | `MIT` | linked | — | LICENCE |
| `png` | 0.18.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `potential_utf` | 0.1.6 | `Unicode-3.0` | linked | — | LICENSE |
| `powerfmt` | 0.2.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-Apache、LICENSE-MIT |
| `precomputed-hash` | 0.1.1 | `MIT` | build-time | — | LICENSE |
| `proc-macro2` | 1.0.107 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `pxfm` | 0.1.30 | `BSD-3-Clause OR Apache-2.0` | linked | — | LICENSE-APACHE.md、LICENSE.md |
| `quick-error` | 2.0.1 | `MIT/Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `quick-xml` | 0.42.0 | `MIT` | linked | — | LICENSE-MIT.md |
| `quote` | 1.0.47 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `raw-window-handle` | 0.6.2 | `MIT OR Apache-2.0 OR Zlib` | linked | — | LICENSE-APACHE.md、LICENSE-MIT.md、LICENSE-ZLIB.md |
| `regex` | 1.13.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `regex-automata` | 0.4.19 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `regex-syntax` | 0.8.12 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `reqwest` | 0.12.28 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `rfd` | 0.16.1 | `MIT` | linked | — | LICENSE |
| `ring` | 0.17.14 | `Apache-2.0 AND ISC` | linked | — | LICENSE、LICENSE-BoringSSL、LICENSE-other-bits、src/polyfill/once_cell/LICENSE-APACHE、src/polyfill/once_cell/LICENSE-MIT、third_party/fiat/LICENSE |
| `rusqlite` | 0.44.0 | `MIT` | linked | — | LICENSE |
| `rustc-hash` | 2.1.4 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `rustc_version` | 0.4.1 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `rustls` | 0.23.48 | `Apache-2.0 OR ISC OR MIT` | linked | — | LICENSE-APACHE、LICENSE-ISC、LICENSE-MIT |
| `rustls-pki-types` | 1.16.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `rustls-webpki` | 0.103.17 | `ISC` | linked | — | LICENSE |
| `rustversion` | 1.0.23 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `ryu` | 1.0.23 | `Apache-2.0 OR BSL-1.0` | linked | — | LICENSE-APACHE、LICENSE-BOOST |
| `same-file` | 1.0.6 | `Unlicense/MIT` | linked | — | COPYING、LICENSE-MIT、UNLICENSE |
| `schemars` | 0.8.22 | `MIT` | build-time | — | LICENSE |
| `schemars_derive` | 0.8.22 | `MIT` | build-time | — | LICENSE |
| `scopeguard` | 1.2.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `selectors` | 0.41.0 | `MPL-2.0` | build-time | — | **缺** |
| `semver` | 1.0.28 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `serde` | 1.0.230 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `serde-untagged` | 0.1.9 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `serde_core` | 1.0.230 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `serde_derive` | 1.0.230 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `serde_derive_internals` | 0.29.1 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `serde_json` | 1.0.157 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `serde_repr` | 0.1.21 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `serde_spanned` | 1.1.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `serde_urlencoded` | 0.7.1 | `MIT/Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `serde_with` | 3.25.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `serde_with_macros` | 3.25.0 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `serialize-to-javascript` | 0.1.2 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `serialize-to-javascript-impl` | 0.1.2 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `servo_arc` | 0.5.0 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `sha2` | 0.10.9 | `MIT OR Apache-2.0` | linked | linked | LICENSE-APACHE、LICENSE-MIT |
| `sha2` | 0.11.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `shlex` | 2.0.1 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `simd-adler32` | 0.3.10 | `MIT` | linked | — | LICENSE.md |
| `siphasher` | 1.0.5 | `MIT OR Apache-2.0` | linked | — | COPYING、LICENSE-APACHE、LICENSE-MIT |
| `slab` | 0.4.12 | `MIT` | linked | — | LICENSE |
| `smallvec` | 1.16.6 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `socket2` | 0.6.5 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `softbuffer` | 0.4.8 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `stable_deref_trait` | 1.2.1 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `static_vcruntime` | 3.0.0 | `MIT OR Apache-2.0 OR Zlib` | build-time | — | LICENSE、LICENSE-APACHE、LICENSE-MIT、LICENSE-ZLIB |
| `string_cache` | 0.11.0 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `string_cache_codegen` | 0.11.2 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `strsim` | 0.11.1 | `MIT` | build-time | — | LICENSE |
| `subtle` | 2.6.1 | `BSD-3-Clause` | linked | — | LICENSE |
| `syn` | 2.0.119 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `syn` | 3.0.10 | `MIT OR Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `sync_wrapper` | 1.0.3 | `Apache-2.0` | linked | — | LICENSE |
| `synstructure` | 0.14.0 | `MIT` | build-time | — | LICENSE |
| `tao` | 0.38.0 | `Apache-2.0` | linked | — | LICENSE、LICENSE.spdx |
| `tauri` | 2.13.0 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-build` | 2.8.0 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-codegen` | 2.8.0 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-macros` | 2.8.0 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-plugin` | 2.8.0 | `Apache-2.0 OR MIT` | build-time | — | **缺** |
| `tauri-plugin-single-instance` | 2.5.5 | `Apache-2.0 OR MIT` | linked | — | LICENSE.spdx、LICENSE_APACHE-2.0、LICENSE_MIT |
| `tauri-runtime` | 2.13.0 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-runtime-wry` | 2.13.0 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-utils` | 2.11.0 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE-2.0、LICENSE-MIT |
| `tauri-winres` | 0.3.7 | `MIT` | build-time | — | LICENSE |
| `tempfile` | 3.27.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `tendril` | 0.5.1 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `thiserror` | 2.0.21 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `thiserror-impl` | 2.0.21 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `time` | 0.3.55 | `MIT OR Apache-2.0` | linked | — | LICENSE-Apache、LICENSE-MIT |
| `time-core` | 0.1.9 | `MIT OR Apache-2.0` | linked | — | LICENSE-Apache、LICENSE-MIT |
| `time-macros` | 0.2.32 | `MIT OR Apache-2.0` | build-time | — | LICENSE-Apache、LICENSE-MIT |
| `tinystr` | 0.8.5 | `Unicode-3.0` | linked | — | LICENSE |
| `tokio` | 1.54.1 | `MIT` | linked | — | LICENSE |
| `tokio-rustls` | 0.26.6 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `toml` | 1.2.3+spec-1.1.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `toml_datetime` | 1.1.3+spec-1.1.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `toml_parser` | 1.1.7+spec-1.1.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `toml_writer` | 1.2.0+spec-1.1.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `tower` | 0.5.3 | `MIT` | linked | — | LICENSE |
| `tower-http` | 0.6.11 | `MIT` | linked | — | LICENSE |
| `tower-layer` | 0.3.3 | `MIT` | linked | — | LICENSE |
| `tower-service` | 0.3.3 | `MIT` | linked | — | LICENSE |
| `tracing` | 0.1.44 | `MIT` | linked | — | LICENSE |
| `tracing-attributes` | 0.1.31 | `MIT` | build-time | — | LICENSE |
| `tracing-core` | 0.1.36 | `MIT` | linked | — | LICENSE |
| `try-lock` | 0.2.5 | `MIT` | linked | — | LICENSE |
| `turbojpeg-sys` | 1.2.0 | `Unlicense OR MIT` | linked | — | libjpeg-turbo/LICENSE.md、libjpeg-turbo/README.ijg、libjpeg-turbo/release/License.rtf |
| `typed-path` | 0.13.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `typeid` | 1.0.3 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `typenum` | 1.20.1 | `MIT OR Apache-2.0` | linked | linked | LICENSE、LICENSE-APACHE、LICENSE-MIT |
| `unicode-casefold` | 0.2.0 | `MIT/Apache-2.0` | linked | — | **缺** |
| `unicode-ident` | 1.0.27 | `(MIT OR Apache-2.0) AND Unicode-3.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT、LICENSE-UNICODE |
| `unicode-segmentation` | 1.14.0 | `MIT OR Apache-2.0` | linked | — | COPYRIGHT、LICENSE-APACHE、LICENSE-MIT |
| `untrusted` | 0.9.0 | `ISC` | linked | — | LICENSE.txt |
| `url` | 2.5.9 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `urlpattern` | 0.6.0 | `MIT` | linked | — | LICENSE |
| `utf8_iter` | 1.1.0 | `Apache-2.0 OR MIT` | linked | — | COPYRIGHT、LICENSE-APACHE、LICENSE-MIT |
| `utf_types` | 1.0.0 | `Apache-2.0 OR MIT` | linked | — | COPYRIGHT、LICENSE-APACHE、LICENSE-MIT |
| `uuid` | 1.29.3 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `vcpkg` | 0.2.15 | `MIT/Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `version_check` | 0.9.5 | `MIT/Apache-2.0` | build-time | build-time | LICENSE-APACHE、LICENSE-MIT |
| `vswhom` | 0.1.0 | `MIT` | build-time | — | LICENSE |
| `vswhom-sys` | 0.1.3 | `MIT` | build-time | — | LICENSE |
| `walkdir` | 2.5.1 | `Unlicense/MIT` | linked | — | COPYING、LICENSE-MIT、UNLICENSE |
| `want` | 0.3.2 | `MIT` | linked | — | LICENSE |
| `web-time` | 1.1.0 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `web_atoms` | 0.3.0 | `MIT OR Apache-2.0` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `webp` | 0.3.1 | `MIT OR Apache-2.0` | linked | — | COPYRIGHT、LICENSE-APACHE、LICENSE-MIT |
| `webpki-roots` | 1.0.12 | `CDLA-Permissive-2.0` | linked | — | LICENSE |
| `webview2-com` | 0.39.1 | `MIT` | linked | — | **缺** |
| `webview2-com-macros` | 0.8.1 | `MIT` | build-time | — | **缺** |
| `webview2-com-sys` | 0.39.1 | `MIT` | linked | — | **缺** |
| `weezl` | 0.1.12 | `MIT OR Apache-2.0` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `winapi-util` | 0.1.11 | `Unlicense OR MIT` | linked | — | COPYING、LICENSE-MIT、UNLICENSE |
| `window-vibrancy` | 0.8.1 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE.spdx |
| `windows` | 0.62.2 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-collections` | 0.3.2 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-core` | 0.62.2 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-future` | 0.3.2 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-implement` | 0.60.2 | `MIT OR Apache-2.0` | build-time | — | license-apache-2.0、license-mit |
| `windows-interface` | 0.59.3 | `MIT OR Apache-2.0` | build-time | — | license-apache-2.0、license-mit |
| `windows-link` | 0.101.0 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-link` | 0.2.1 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-numerics` | 0.3.1 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-registry` | 0.101.0 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-result` | 0.101.0 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-result` | 0.4.1 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-strings` | 0.101.0 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-strings` | 0.5.1 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-sys` | 0.101.0 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-sys` | 0.60.2 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-sys` | 0.61.2 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-targets` | 0.53.5 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-threading` | 0.2.1 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows-version` | 0.1.7 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `windows_x86_64_msvc` | 0.53.1 | `MIT OR Apache-2.0` | linked | — | license-apache-2.0、license-mit |
| `winnow` | 1.0.5 | `MIT` | linked | — | LICENSE-MIT |
| `winreg` | 0.56.0 | `MIT` | linked | — | LICENSE |
| `writeable` | 0.6.4 | `Unicode-3.0` | linked | — | LICENSE |
| `wry` | 0.58.2 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE.spdx |
| `yoke` | 0.8.4 | `Unicode-3.0` | linked | — | LICENSE |
| `yoke-derive` | 0.8.4 | `Unicode-3.0` | build-time | — | LICENSE |
| `zerofrom` | 0.1.8 | `Unicode-3.0` | linked | — | LICENSE |
| `zerofrom-derive` | 0.1.8 | `Unicode-3.0` | build-time | — | LICENSE |
| `zeroize` | 1.9.2 | `Apache-2.0 OR MIT` | linked | — | LICENSE-APACHE、LICENSE-MIT |
| `zeroize_derive` | 1.5.0 | `Apache-2.0 OR MIT` | build-time | — | LICENSE-APACHE、LICENSE-MIT |
| `zerotrie` | 0.2.5 | `Unicode-3.0` | linked | — | LICENSE |
| `zerovec` | 0.11.9 | `Unicode-3.0` | linked | — | LICENSE |
| `zerovec-derive` | 0.11.7 | `Unicode-3.0` | build-time | — | LICENSE |
| `zip` | 9.10.1 | `MIT` | linked | — | LICENSE |
| `zlib-rs` | 0.6.9 | `Zlib` | linked | — | LICENSE |
| `zmij` | 1.0.23 | `MIT` | linked | linked | LICENSE-MIT |
| `zopfli` | 0.8.4 | `Apache-2.0` | linked | — | COPYING |
| `zune-core` | 0.5.4 | `MIT OR Apache-2.0 OR Zlib` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE-ZLIB |
| `zune-jpeg` | 0.5.15 | `MIT OR Apache-2.0 OR Zlib` | linked | — | LICENSE-APACHE、LICENSE-MIT、LICENSE-ZLIB |
