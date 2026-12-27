# Humfolio 后续 TODO 清单

> 基线对照：[01-产品需求.md](docs/01-产品需求.md)（`HUMFOLIO-PRD v1.3`）与 [02-技术实现.md](docs/02-技术实现.md)（`HUMFOLIO-TECH v1.3`）  
> 更新日期：2026-12-27

本清单遵循 `HR-01 / HR-05 / HR-06 / I-10` 原则，明确区分**已完成的自动化工程闭环**与**仍需推进的深化开发、外部资源授权、跨平台真机验收及真人盲测项**。

---

## 1. 当前工作包状态总览

| 工作包 | 状态 | 说明 |
| --- | --- | --- |
| `WP-01` `humfolio-core` | `done` | 纯 Rust 核心、`T-C01–T-C05` 与 7 语目录全绿，零平台依赖 |
| `WP-02` `humfolio-project` | `done` | `redb` 事务、原子落盘、双状态机、幂等队列、`T-A01–T-A06` 全绿 |
| `WP-04` `humfolio-media` | `done` | Symphonia WAV/MP3/M4A 解码、脉冲零群延迟、50 MiB/600 s 限流、`NO_VOICE` 全绿 |
| `WP-06` 声学疑点与节拍量化 | `done` | 4 类疑点、50–180 BPM/拍号/弱起/DP 量化、`BeatMap` 留出残差 QC 全绿 |
| `WP-07` `humfolio-audio` | `partial (real-device pending)` | 无锁 SPSC 回调（实测远低于 25% 预算）、CPAL `AudioPlayer / AudioRecorder`、220 ms 短对比已落地；**待双平台物理声卡 30 分钟长稳与 20 轮热拔插验收** |
| `WP-08 / 09 / 10` 桌面闭环与导出 | `done (core E2E)` | 四步 Dioxus Desktop UI、DP 和声与局部重编、RustySynth/内置合成、PDF/MusicXML/MIDI/24-bit WAV 及 `A01–A07` 自动化段全绿 |
| `WP-03` UI 框架同场对照 | `blocked (real-device)` | 已交付 `wp03_bench`（30 s P95 `0.051 ms`、120 s P95 `0.065 ms`）与 `humfolio-egui-probe`；**待在 Windows 11 x64 与 macOS M2 干净真机上完成 60 Hz 实际呈现帧间隔对照** |
| `WP-05` 真实 ONNX 识别模型接入 | `blocked (weights & license)` | 已交付 `tract-onnx` 适配、OS 子进程工作器 `humfolio_infer_worker` 及宿主 `SubprocessWorkerClient` 集成闭环、`mir_eval` 评分器与许可拦截门禁；**待接入真实权重并解决 `CC-BY-NC-SA-4.0` 授权** |
| `WP-11 / 12 / 13` 离线打包与真机验收 | `blocked (real-device)` | 已交付 `scripts/audit_release.sh`、离线字体目录支持与 WebView 白名单拦截；**待补齐签名安装包、离线字体/SF2 随包资源及三平台真机验收** |
| `WP-14` 授权终审与真人盲测 | `blocked (human-study)` | 待完成 240 段清唱数据集、24 人任务、7 语言母语任务与法务终审 |

---

## 2. 优先级 P0：公开发布前硬阻断项（Escalation）

### 2.1 第三方模型权重、音源与字体授权（`HR-05 / D5`）
- [ ] **识别模型权重定案**：`GAME v1.0.3` 与 `SOME` 公开权重为 `CC BY-NC-SA 4.0`，不得直接用于商业分发；需确认合规可分发权重或使用获授权素材自训，冻结 SHA-256 并写入 SBOM。
- [ ] **真实模型数值对齐**：启用 `--features onnx-tract`（及按需新增 `ort` feature 对照）跑通 5 s / 30 s / 120 s 与纯静音样本，确认相对官方参考脚本 F1 降幅 `≤ 0.005`（`02 §4`）。
- [ ] **离线随包字体与可选 SF2 音源**：选定合规开源字体（拉丁 / CJK / 泰文 / 乐谱符号，如 Noto + Leland/Bravura）随包放至资源目录并传入 `export_staff_pdf_with_fonts`；如需替代内置合成器，选定合规开源 SF2 传入 `Sf2Bank` 并完成盲听与长音测试。
- [ ] **发布前名称与注册表复核（`D1`）**：正式发布前复核 `humfolio` 在 crates.io、GitHub、App Store 与 Microsoft Store 的可用性。

### 2.2 跨平台真机实测与打包（`WP-03 / WP-11 / WP-12 / WP-13`）
- [ ] **Windows 11 x64（MSVC + WebView2 + WASAPI）真机验证**：
  - [ ] 构建 MSVC release 包并用 `dumpbin /DEPENDENTS` 核查动态库与 WebView2 运行库缺失离线修复路径。
  - [ ] 与 `humfolio-egui-probe` 同场对照 30 s / 120 s 工程（输入到呈现 P95 `≤ 50 ms`、帧间隔 P95 `≤ 33.3 ms`）。
  - [ ] 连续录放 30 分钟零欠载/零丢帧 + 20 轮 USB 麦克风热拔插与默认设备切换恢复（`T-P01`）。
  - [ ] 长路径、100% / 150% / 200% DPI 缩放、中文/日韩/泰文 IME 组合输入与读屏焦点测试（`A07`）。
- [ ] **macOS arm64（Apple M2 / 16 GB / WKWebView / CoreAudio）真机验证**：
  - [ ] 生成签名与公证 `.app / .dmg` 离线安装包，在无开发环境干净机断网安装、升级并打开旧版本工程。
  - [ ] 麦克风权限授权与撤销、蓝牙/有线耳机切换、合盖休眠恢复 20 轮（`T-P01`）。
  - [ ] 测量 `K6`（30 段 × 30 s × 3 次热启动 P95：初谱 `≤ 15 s`、首段伴奏 `≤ 5 s`）与 120 s 全进程树峰值 RSS `≤ 2 GiB`。
- [ ] **后续平台验证**：Ubuntu 24.04 LTS（WebKitGTK + ALSA / PipeWire + X11/Wayland）与 Intel Mac `x86_64` 单独构建与峰值内存报告。

### 2.3 外部软件回读与真人盲测（`WP-14`）
- [ ] **独立软件回读**：用 MuseScore 打开导出的 MusicXML 验证小节、休止、弱起与跨行延音；用独立 DAW 音序器回读标准 MIDI 验证 5 轨起点与同音再起；用真实 iOS / Android 手机录制的 44.1 / 48 kHz VBR M4A 校准首尾编码延迟。
- [ ] **240 段原创清唱盲测集（`K2a / K2b / K5`）**：开发集 20 人 + 盲测集 20 人（每人 3 稳拍 + 3 自由速度，按演唱者隔离），双人独立标注 + 第三人裁定 + 创作者确认意图谱；调用 `humfolio_infer::evaluator` 输出 `K2a / K2b` 95% 置信区间。
- [ ] **24 人独立成稿与伴奏盲听（`K1 / K4`）**：至少 12 名不会读五线谱，10 分钟限时任务；达标 `K1 ≥ 18/24`（不读谱组 `≥ 70%`）与 `K4 ≥ 18/24`。
- [ ] **7 语言跨文化真人测试（`K8`）**：每种语言 5 名日常使用者（至少 3 名不依赖读谱），逐语言报告分子、分母与误解原话（每组 `≥ 4/5`），完成母语文案审校。

---

## 3. 优先级 P1：桌面交互体验深化（本地可持续迭代）

以下为在现有可用闭环基础上进一步向 [03-交互原型.md](docs/03-交互原型.md) 对齐的精细体验打磨项：
- [x] **接入 `[workspace.lints]` 严格门禁（`ohmyrust`）**：全部 9 个 crate 已接入 `[lints] workspace = true`，`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo machete`、`cargo deny check` 与 `ohmyrust audit --strict` 均为 0 错误；已升级 `ringbuf 0.5.3`、`quick-xml 0.41`、`tract-onnx 0.23.12`/`time 0.3.55` 修复可升级的安全公告，`deny.toml` 对剩余第三方 UI 传递项记录了许可证白名单与具名 RustSec 例外；CI 已接入 `ohmyrust gate --strict --receipt`。
- [x] **独立 OS 子进程宿主客户端与桌面混音/和弦/版本管理闭环**：
  - [x] `humfolio-infer` 交付共享 64 KiB IPC 协议与 `SubprocessWorkerClient`（含真实 `humfolio_infer_worker` 子进程端到端集成测试）。
  - [x] 编曲页落地备选和弦一键切换（`swap_bar_chord` 仅重算目标小节、外部事件冻结）、分轨独立音量增减/静音持久化（全静音拦截纯伴奏 WAV 报 `AUDIO_ALL_MUTED`，MIDI 仍可导出）、收藏版本管理及 `v1 / v2` 锁定旋律一键切换。
  - [x] 录入页落地麦克风输入设备选择器、1 小节预备拍开关、实时 RMS 电平柱与起止微调；全局补齐 `Space` 播停、`⌘/Ctrl+Z`（含 `Shift` 重做）、`←/→` 切音、`Esc` 关弹窗及 `aria-current="step"`。
- [ ] **品牌 Logo 生成与图标集成（Nano Banana 3）**：当前 `gemini-nano-banana-3` 服务端返回容量不足（`HTTP 503 UNAVAILABLE`）；待服务端恢复后生成 1024×1024 精致应用图标落盘至 `assets/humfolio-logo.png`，并集成至 Dioxus 窗口图标、顶部栏及 `README.md`。
- [ ] **异步非阻塞分析/渲染进度弹窗**：将 `AppController` 中的重计算任务迁至后台线程 + `JobDialog` 进度条与中途取消按钮，保证长录音分析期间 UI 零卡顿。
- [ ] **波形与谱面直接指针交互**：在 `InputPage` 波形上支持鼠标拖动起止选区手柄与 `0.1 s` 精细微调；在 `PitchRoll / Staff` SVG 上直接点击音符块选中、点击休止插入音符、拖动音块先展示局部预览松手再提交一次 `ApplyEdits`。
- [ ] **7 语言 × 4 页 × 7 档宽度自动化视觉回归**：补齐完整读屏标签与 320–1280 px WebView 自动化截图/溢出回归。
- [ ] **改拍号/改调号冲突预览与自由速度补拍引导**：
  - [ ] 改拍号/改调号/第一强拍重排差异预览弹窗与重叠冲突二选一（“缩短前音” / “放弃这处重排”）。
  - [ ] `FollowVocal` 对齐异常时，标出存疑乐句并弹出“点出下一句第一拍”补拍引导，调用 `UpdateBeatMap` 仅重算相邻固定锚点区间。
- [ ] **实时播放游标平滑联动**：在 `humfolio-desktop` 以高频轻量定时器订阅 `AudioPlayer::current_frame_48k()`，单层平滑驱动谱面与波形播放竖线，支持播放中无断音切换风格与音源。

---

## 4. 优先级 P2：首发达标后的演进项（`01 §2` 明确延后）

首版达标 `A01–A07` 与 `K1–K8` 前**禁止提前开工**（`HR-08`）：
- 复合拍号（6/8 等）、超过 120 s 长录音分段、更多编曲风格与配器密度档位；
- iOS / Android 移动端外壳预研（复用 `humfolio-core`）；
- 混音拆分、多声部合唱、实时跟弹、自动填词与云端协作。
