<p align="center">
  <img src="assets/humfolio-logo.png" alt="Humfolio Logo" width="160" />
</p>

<h1 align="center">Humfolio</h1>

**把一段哼唱做成可以带走的音乐。** Humfolio 是离线运行的 Rust 桌面应用，无需账户。

1. **哼唱**。录下 5 到 120 秒的旋律，或导入 WAV、MP3、M4A。先听原声，满意后生成主旋律。默认从哼唱估算速度，也可以在录音设置里连续点按四次指定速度，或跟随预备拍录制。
2. **主旋律**。点选音符，调整音高和时长、拆分，或与前后音合并。按住 Shift 点击另一音符可连续选中整段，对照原声试听后再合并。合并保留最前面的音高，填满中间的休止，后面的音符不移动，可一步撤销。按住 Shift 点击音高图的空白处可插入音符。
3. **编曲**。选择钢琴抒情、轻流行、民谣吉他或弦乐抒情，指定主旋律乐器和伴奏层次后生成编曲。试听整曲或单独听伴奏，按需调整各轨音量。
4. **导出**。默认保存与整曲试听一致的 48 kHz、24-bit 立体声 WAV，包含乐器主旋律与伴奏，不含哼唱原声。其他选项包括纯伴奏、对齐后的原声混音、PDF、MusicXML 和 MIDI。

---

## 1. 核心特性与不变量

- **本地离线与隐私优先**：免账户、默认不开网络端口、禁止 WebView 远程导航；音频、旋律、文件名与歌词不出本机，临时会话退出即清、异常启动自动补清。
- **主旋律不可变保护（I-01）**：锁定 `Melody` 后永久只读；换风格、固定小节、局部重编、切版与导出前均逐音核对 `(eventId, pitch, onsetTick, durationTick)`，异常即拦截（`MELODY_CHANGED`）。
- **纯伴奏隔离与跟唱降级（I-04 / I-05）**：纯伴奏总线硬拦截原声与示范轨；`BeatMap` 残差超过 `100 ms` 或逆序时自动禁用同步跟唱与原声混音，完整保留按谱匀速编配与符号导出。
- **7 语言文化中立体验**：首轮内置 `简体中文 / English / Español / 日本語 / 한국어 / Bahasa Indonesia / ไทย`，全局统一品牌 `Humfolio`，界面偏好与工程修订严格隔离；任何视图下打印与 PDF 恒为标准五线谱。

---

## 2. 架构与 Workspace 目录

```mermaid
flowchart LR
    UI["humfolio-desktop<br/>(Dioxus Desktop 0.7)"] -->|命令| PRJ["humfolio-project<br/>(redb 事务 · 幂等 · 状态机)"]
    UI -->|录放与时钟| AUD["humfolio-audio<br/>(CPAL · 无锁 SPSC)"]
    PRJ --> CORE["humfolio-core<br/>(纯 Rust 领域核心 · 零平台依赖)"]
    PRJ --> MEDIA["humfolio-media<br/>(Symphonia · 48 kHz 归一化)"]
    PRJ --> INF["humfolio-infer<br/>(YIN / tract-onnx · OS 子进程)"]
    PRJ --> SYN["humfolio-synth<br/>(RustySynth SF2 / 内置离线合成)"]
    PRJ --> SCR["humfolio-score<br/>(SVG/PDF · MusicXML · MIDI · WAV)"]
```

| 路径 | 职责 |
| --- | --- |
| `crates/humfolio-core` | 纯 Rust 领域模型、`EditOp` 与 ≥100 步撤销栈、跨小节延音拆分、旋律守卫、声学疑点与节拍量化、整句和声 DP 与局部重编、7 语言目录（零平台/UI/IO 依赖） |
| `crates/humfolio-project` | OS `<data_dir>` 磁盘布局、同卷 `.tmp + fsync + rename` 原子写入、`redb` 事务索引与删除墓碑、项目/任务双状态机、`(projectId, requestId)` 幂等与 `baseRev` 乐观锁 |
| `crates/humfolio-media` | WAV / MP3 / M4A（AAC-LC）容器探测与 Symphonia 解码（可选隔离 FFmpeg 兜底）、零群延迟 48 kHz 重采样、反相防抵消、50 MiB / 600 s 限流与 `NO_VOICE` 质检 |
| `crates/humfolio-infer` | `Transcriber` 协议、内置 YIN 转谱器、`onnx-tract`（`tract-onnx`）适配、独立 OS 子进程工作器 `humfolio_infer_worker` 与宿主客户端 `SubprocessWorkerClient`、`mir_eval` K2a/K2b 评分器与 `HR-05` 许可红线门禁 |
| `crates/humfolio-audio` | CPAL 原生录放流（`AudioPlayer` / `AudioRecorder`）、无锁 SPSC 环形缓冲与 25% 回调预算监测、耳机预备拍总线、常规播放与 220 ms 短对比互斥时钟 |
| `crates/humfolio-synth` | `RustySynth` SF2 与内置零外部许可离线多轨合成器、响度限制、纯伴奏总线硬守卫（`I-05`） |
| `crates/humfolio-score` | 同源五线谱/音高图矢量 SVG、`svg2pdf` PDF（支持离线字体目录）、MusicXML 4.0（`divisions=480`, `tie/tied` + 独立回读）、MIDI Type 1（`480 PPQ` + `midly` 回读）、48 kHz / 24-bit / stereo WAV |
| `crates/humfolio-desktop` | Dioxus Desktop `0.7.10` 四步离线桌面应用（WebView 本地白名单导航拦截、`rfd` 原生文件框、实时录音反馈与选段滑杆微调、后台异步 `JobDialog` 进度与取消、SVG 点选/插入与实时播放游标、改拍号/改调号冲突二选一、`FollowVocal` 补拍对齐、备选和弦切换、分轨混音、收藏与 `v1/v2` 版本切换、快捷键、作品库与隐私诊断预览）及 `wp03_bench` 基准 |
| `crates/humfolio-egui-probe` | `WP-03` 框架同场对照的 `egui + eframe` 校谱页对照应用（复用同一 `humfolio-core` 数据集） |
| `docs/` | 完整规范文档：[01-产品需求.md](docs/01-产品需求.md)、[02-技术实现.md](docs/02-技术实现.md)、[03-交互原型.md](docs/03-交互原型.md) 与单文件交互原型 [prototype/index.html](docs/prototype/index.html) |
| `scripts/audit_release.sh` | 发布前一键回归、特性核验、`clippy` 严检、`humfolio-core` 纯度审计、release 动态库检查与性能基准脚本 |

---

## 3. 快速开始

前置要求：Rust 工具链 `1.100.1`（见 [rust-toolchain.toml](rust-toolchain.toml)）。

### 3.1 启动桌面应用（Dioxus Desktop）

```sh
cargo run --release -p humfolio-desktop --bin humfolio-desktop
```

在 macOS 上，这条命令会生成并打开本地签名的 `target/release/Humfolio.app`。首次点击「开始录音」时，请允许 Humfolio 使用麦克风。以后也可以直接打开这个应用。直接运行 `target/release/humfolio-desktop` 时，macOS 可能把麦克风请求归给启动它的终端，导致录音无声。

如果电平条始终不动，请在「系统设置 → 隐私与安全性 → 麦克风」中检查 Humfolio 的权限，再到「录音设置」刷新设备并选择内建麦克风。全静音的重录会保留上一段音频。

### 3.2 运行全套自动化测试与审计

```sh
# 1. 全工作区单元/契约/端到端测试
cargo test --workspace

# 2. 含 tract-onnx 可选特性的编译验证
cargo check -p humfolio-infer --features onnx-tract

# 3. 严格静态检查与交付门禁（[workspace.lints] + cargo-deny + machete + ohmyrust）
cargo install --locked ohmyrust cargo-deny cargo-machete  # 首次安装
ohmyrust gate --strict --receipt

# 4. 完整发布审计（测试 + 核心纯度 + release 构建 + 动态库检查 + WP-03 SVG 基准）
bash scripts/audit_release.sh
```

`ohmyrust gate --strict --receipt`（上游：[agnogad/ohmyrust](https://github.com/agnogad/ohmyrust)）依次执行
`fmt`、`clippy`、测试、静态审计、`cargo deny` 与 `cargo machete`，并在 `.ohmyrust/receipt.json`
写入可审计回执。全部 9 个 crate 通过 `[lints] workspace = true` 继承根 `[workspace.lints]`；
项目豁免及策略见 `.ohmyrust/project.json` / `deny.toml`，项目级 agent 指南位于
`.agents/skills/ohmyrust/`。CI 在 `.github/workflows/ci.yml` 运行同一严格门禁并上传回执。

### 3.3 启动 WP-03 框架对照探针与网页原型

```sh
# WP-03 egui 同校谱页对照应用
cargo run --release -p humfolio-egui-probe

# WP-03 可见区 SVG 渲染基准（30 s / 120 s）
cargo run --release -p humfolio-desktop --bin wp03_bench

# 交互参照单文件网页原型（仅作行为参照，非桌面正式版）
python3 -m http.server 8765 --bind 127.0.0.1 --directory docs/prototype
```

---

## 4. 规范文档与外部发布门禁

- 产品需求与发布门禁：[docs/01-产品需求.md](docs/01-产品需求.md)
- 架构、默认决策（`D1–D10`）、Schema、状态机与工作包清单：[docs/02-技术实现.md](docs/02-技术实现.md)
- 原型行为、原型-桌面差异防坑表与走查脚本：[docs/03-交互原型.md](docs/03-交互原型.md)

全部本地可完成的 P1 工程项已落地并通过严格门禁；以下为公开发布前仍需外部条件与真人验证的 `P0 / P2` 边界（遵循 `HR-01 / HR-05 / HR-06 / HR-08`）：

- **P0 授权与模型权重**：`GAME v1.0.3 / SOME` 公开权重为 `CC-BY-NC-SA-4.0`，不得直接商业分发；正式发布前须定案合规权重与随包开源字体/SF2、冻结 SHA-256 并写入 SBOM，且复核各商店与注册表名称可用性（`D1`）。
- **P0 跨平台真机验收**：Windows 11 x64（MSVC / WebView2 / WASAPI）、macOS arm64（Apple M2 签名公证 `.app/.dmg`）及后续 Ubuntu 24.04 LTS 上的 30 分钟长稳、20 轮热拔插、`WP-03` 实测帧间隔与 `K6` / 峰值 RSS。
- **P0 外部软件回读与真人盲测**：MuseScore / DAW 回读、手机实录 VBR M4A 校准、240 段原创清唱盲测集（`K2a / K2b / K5`）、24 人成稿盲测（`K1 / K4`）及 7 语言母语真人测试（`K8`）。
- **P2 首发达标后演进项**：复合拍号、超过 120 s 长录音分段、更多编曲风格与移动端外壳预研（`A01–A07` 与 `K1–K8` 达标前不开工）。
