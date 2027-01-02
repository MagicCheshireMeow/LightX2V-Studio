# LightX2V Studio

<p align="center">
  <img src="assets/logo.png" width="112" alt="LightX2V Studio logo" />
</p>

[![Release](https://img.shields.io/badge/Release-v2.11.0-2563EB)](https://github.com/MagicCheshireMeow/LightX2V-Studio/releases)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-10B981)](#下载与运行)
[![Engine](https://img.shields.io/badge/Engine-ModelTC%2FLightX2V-111827)](https://github.com/ModelTC/LightX2V)

LightX2V Studio 是一个面向 **LightX2V** 的轻量级 Windows 桌面工作台，使用 **Rust + Tauri 2** 构建，界面由纯静态前端组成，单文件即可运行。

它既可以调用你本机已有的 LightX2V 环境，也可以在应用内一键下载引擎、创建独立 Python 虚拟环境并安装 PyTorch 与 LightX2V 依赖，所有内容都保存在应用自己的数据目录，不会修改系统 Python。

> 当前版本：**2.11.0**（Windows x64）

![极简模式 · 新手档](screenshots/01-minimal-beginner-light.png)

## 功能特性

- **双界面模式**：极简模式面向少量、快速出片；工作台模式提供完整参数、任务队列、资产与引擎管理。
- **丰富的生成任务**：支持 T2V、I2V、FLF2V、S2V、T2I、I2I 等基础任务，以及 MiniMax-H3 / MAGI-2 音视频、参考生成、视频超分等进阶任务。
- **模型库**：可用模型清单不再写死进程序，统一维护在仓库 `models/index.json`（当前 30 个推荐模型），软件每次启动在线拉取（GitHub 优先，CNB 托底），也可在模型库页点击「刷新清单」手动更新；每项标注下载体积与建议预留空间。下载源统一在左侧「模型库分区 › 下载源」选择，支持「自动探测」（默认）、HuggingFace、hf-mirror、ModelScope。自动探测会在开始下载或复制命令时，根据模型是否有可用的 ModelScope 官方仓库（带 `include` 过滤条件时跳过）并并发检测各源连通延迟自动选择，全部不可达时回退 hf-mirror；实际下载源会锁定到任务并在队列中显示为「自动探测 → 实际源」，旧配置中默认的 hf-mirror 会一次性迁移为自动探测。支持多任务并行下载（「同时下载」1–6 个可调，超出自动排队），模型库页与运行日志页均提供下载任务队列，实时显示每个任务相对完整模型的整体百分比进度（以 HF `Fetching N files` / ModelScope `Downloading: n/N` 整仓汇总条为准，单文件进度不再让进度条回退，运行中只增不减，退出码 0 才到 100%）与当前文件 / 字节详情，支持暂停、取消排队、继续续传、重试、移除及退出后自动续传；HuggingFace / hf-mirror 下载启用 `--format human` 进度输出，ModelScope 展示其真实仓库名；点击「复制命令」时会按当前 Python 环境实际安装的 `huggingface_hub` 版本自动选择新版 / 旧版 CLI 模块（旧版 0.x 不带 `--format human`）。
- **在线预设目录**：Singularity V3 等引擎预设不再内嵌到 exe，统一放在仓库 `presets/` 目录并由 `presets/index.json` 清单索引（含文件大小与 SHA-256）；软件启动 / 刷新时在线拉取，校验通过后自动写入引擎 `configs/` 目标路径。GitHub 不可用、超时、慢速或校验失败时自动切换 CNB 托底；离线时保留上次有效缓存，首次离线无缓存则在界面提示重新拉取。
- **独立运行环境**：应用内完成引擎下载、虚拟环境创建、PyTorch 与 LightX2V 依赖安装；支持 NVIDIA CUDA、Intel XPU、ROCm、CPU 等后端配置。
- **精简 exe + 按需精简 Python**：主程序不内嵌 Python 运行时（约 4.8 MB，Release 使用 fat LTO 优化）；安装引擎且本机没有可用 Python 3.10–3.12 时，自动从 Releases 按需下载经过裁剪的 CPython 3.12.16 Windows x64 运行时（约 9.5 MB 压缩包），大小与 SHA-256 校验后解压到 `runtime\python`，支持 `curl -C -` 断点续传（GitHub 默认、CNB 备用、gh-proxy 兜底）。
- **LoRA 与快捷配方**：支持多个 LoRA、强度与 alpha 配置，可将常用参数保存为快捷配方或提示词。
- **资产中心**：统一管理生成作品、参考素材、提示词与模型配方，支持批量选择、删除与清空。
- **技能库**：内置 5 个示例技能，支持从 ZIP 压缩包、GitHub 仓库、raw `SKILL.md` 或 `.skill.json` 链接安装。
- **任务队列与日志**：队列调度、停止 / 重试 / 删除、命令预览、运行日志与作品侧车元数据。
- **原生桌面体验**：系统托盘、单实例、关闭确认、Windows 原生任务栏进度、浅色 / 深色 / 跟随系统主题。
- **左侧硬件监控**：侧栏内置可折叠的 GPU / VRAM / CPU / RAM 实时读数（约 3 秒刷新，页面不可见时暂停）；GPU 利用率与专用显存通过 Windows 原生 PDH + DXGI 采集，兼容 NVIDIA / AMD / Intel 等多厂商显卡（NVIDIA 额外通过 `nvidia-smi` 补充温度 / 功耗），折叠状态会自动记住，侧栏收起时只保留迷你 GPU 读数。
- **任务专属介绍**：创作台顶部说明随 14 种任务类型（T2V / I2V / FLF2V / S2V / T2I / I2I / T2AV / I2AV / L2AV / FL2AV / REF2AV / REFA2V / REFA2AV / SR）自动切换，显示该任务的用途、输入与适用模型说明。
- **最小窗口尺寸**：锁定最小窗口 960×820，避免侧栏导航被硬件监控卡片或偏好区遮挡。
- **多语言**：简体中文、English、繁體中文（外挂语言包由 Releases 提供，放在 `locales\` 目录）。
- **反馈与建议**：设置页「支持与打赏」与「关于」弹窗直接提供项目 [GitHub](https://github.com/MagicCheshireMeow/LightX2V-Studio) 与 [CNB](https://cnb.cool/MagicCheshireMeow/LightX2V-Studio) 仓库链接，点击即可打开反馈。
- **软件自动更新**：在设置页的「数据与关于」或「关于」弹窗中点击「检查更新」即可从 GitHub Releases（默认更新源）获取最新版本、更新说明与安装按钮；GitHub 连接不上、不可用或下载失败时自动改用 CNB Releases 备用源。确认后下载并校验 `SHA256SUMS.txt`，自动退出、替换当前 exe 并重启，本地 exe 文件名保持不变。

## 界面截图

| 工作台 · 深色 | 模型库 · 体积 / 预留与续传 |
| --- | --- |
| ![工作台 · 深色](screenshots/24-workbench-tabs-dark.png) | ![模型库 · 体积与续传](screenshots/31-models-size-resume.png) |

| 模型库 · 在线清单与预设（实机） | 模型库 · English 界面（在线清单） |
| --- | --- |
| ![模型库 · 在线清单与预设](screenshots/35-models-online-catalog.png) | ![模型库 · English](screenshots/36-models-online-catalog-en.png) |

| 环境与设置 · 引擎 | 环境与设置 · 精简 Python 按需运行时 |
| --- | --- |
| ![环境与设置 · 引擎](screenshots/30-settings-engine-light.png) | ![环境与设置 · 精简 Python](screenshots/32-settings-embedded-python.png) |

| 左侧硬件监控（展开） | 左侧硬件监控（折叠） |
| --- | --- |
| ![左侧硬件监控展开](screenshots/09-workbench-generate-light.png) | ![左侧硬件监控折叠](screenshots/33-workbench-hw-dock-collapsed.png) |

| 关于 · GitHub / CNB 反馈链接 | 支持与打赏 · 反馈与打赏 |
| --- | --- |
| ![关于 · GitHub / CNB 反馈](screenshots/16-about-dialog-light.png) | ![支持与打赏](screenshots/15-settings-support-light.png) |

| 任务专属介绍（首尾帧音视频 FL2AV） | 左侧硬件监控（2.9.1 布局） |
| --- | --- |
| ![任务专属介绍](screenshots/34-workbench-task-intro-fl2av.png) | ![左侧硬件监控](screenshots/09-workbench-generate-light.png) |

## 运行要求

- Windows 10 1809+ 或 Windows 11（x64）
- Microsoft Edge WebView2 Runtime（Windows 11 自带）
- 运行时不需要安装 Node.js 或 Python
- 真实模型推理需要支持的显卡、驱动以及足够的磁盘空间；模型权重不随应用分发

## 下载与运行

构建产物不提交到源码仓库，统一发布在 [GitHub Releases](https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/latest)（默认源），并同步镜像到 [CNB Releases](https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases)（备用源）。

| Release 资产 | 大小 | 说明 |
| --- | --- | --- |
| `LightX2V.Studio.exe` | 4,838,912 B | Windows x64 主程序（单文件，可直接运行；上传时文件名 `LightX2V Studio.exe` 中的空格会被 GitHub 规范化为 `.`） |
| `en.json.br` | 38,003 B | English 语言包 |
| `zh-TW.json.br` | 32,451 B | 繁體中文语言包 |
| `python312-runtime-3.12.16-trimA-v1.tar.xz` | 9,980,896 B | 精简版 CPython 3.12.16 运行时归档（安装引擎时按需下载，已核实裁剪清单） |
| `python312-runtime.json` | 1,631 B | 运行时归档构建清单 |
| `SHA256SUMS.txt` | 440 B | 所有资产的 SHA-256 校验值 |

GitHub Releases 下载页中主程序显示为 `LightX2V.Studio.exe`（GitHub 会把资产名中的空格转换为 `.`）。下载后可以直接运行，也可以重命名为 `LightX2V Studio.exe`；把需要的语言包放到同目录的 `locales\` 下：

```text
LightX2V Studio/
├── LightX2V Studio.exe
└── locales/
    ├── en.json.br            # 英文语言包
    └── zh-TW.json.br         # 繁体中文语言包
```

简体中文已内置于主程序，无需额外语言包。双击 `LightX2V Studio.exe` 即可运行，首次运行时应用会在自身目录创建配置、日志、输出与技能目录，便携模式下配置保存在同目录的 `LightX2V Studio.conf`（TOML）；若当前目录不可写，则回退到 `%APPDATA%\LightX2V Studio`。

## 在线模型清单与预设目录

软件不在 exe 内硬编码可用模型列表，也不内嵌 Singularity V3 等引擎预设，改为从仓库在线维护：

```text
models/index.json                        # 可用模型清单（schema=1，含每个模型的仓库、体积、预留空间、说明）
presets/index.json                       # 预设清单（schema=1，含 id、name、file、target、size、sha256）
presets/minimax_h3_singularity_v3.json   # 预设文件本体
```

- 软件每次启动先读取 `<数据目录>/catalog/` 本地缓存立即渲染，再在后台在线拉取最新清单与预设；模型库页「刷新清单」可随时手动更新。
- 所有在线拉取统一遵循 **GitHub 优先、CNB 托底**：GitHub 不可用、慢速、超时或内容校验失败时自动切换到 CNB；清单与预设均校验 schema、安全相对路径、文件大小与 SHA-256，校验不通过不会覆盖本地有效缓存。
- 预设下载保存在 `<数据目录>/catalog/presets/`，启动 / 刷新后自动写入已配置引擎目录的 `target` 路径（如 `configs/minimax_h3/minimax_h3_singularity_v3.json`）；离线时仍可使用已验证缓存。
- 首次离线且无缓存时，模型库会显示在线获取失败原因并保留「刷新清单」入口，Singularity 准备区会提示先在线获取预设，不再宣称内置预设可用。

### 精简 Python 运行时（按需下载）

主程序**不再内嵌** Python 运行时，保持约 4.8 MB 的精简体积。只有当你在「环境与设置 › 引擎与运行环境」安装引擎、且本机没有可用的 Python 3.10–3.12 时，应用才会按需下载 `python312-runtime-3.12.16-trimA-v1.tar.xz`（9,980,896 B，固定 SHA-256 校验）：

- 下载源顺序为 GitHub Releases（默认）→ CNB Releases（备用）→ gh-proxy 镜像兜底。
- 下载到 `<运行环境目录>\downloads\` 并记录 `.url` 来源标记，使用 `curl -C -` 断点续传；停止安装或退出应用后分片保留，下次安装 / 启动自动续传。
- 大小与 SHA-256 校验通过后解压到 `<运行环境目录>\python`，清理归档并校验 Python 3.12.16。
- 你也可以在设置中手动指定已有的 Python 3.10–3.12，或把该归档预先放到 `<运行环境目录>\downloads\` 下离线复用。

`LightX2V.Studio.exe` 的 SHA-256：

```text
BEEC4D5F59EC93CF7F36F46E7FB9A1C71020B9271DD0EB2B401BEDA2E0134E79
```

## 软件内自动更新

打开「关于」弹窗或在设置页查看「数据与关于」区域的「软件更新」框：

1. 点击「检查更新」，默认从 GitHub Releases 读取最新版本、更新说明与主程序资产；GitHub 连接不上或不可用时自动改用 CNB Releases 备用源。如果已是最新版本会直接提示当前版本。
2. 发现新版本后点击「下载并更新」，确认后应用会显示下载进度，并在下载完成后校验文件大小与 `SHA256SUMS.txt` 中的 SHA-256。
3. 校验通过后，应用会启动一个隐藏的替换脚本、自动退出，由脚本把当前 exe 替换为新版本并重新启动；**当前 exe 的文件名与所在目录保持不变**（例如 `D:\LightX2V Studio\LightX2V Studio.exe`），备份文件为同目录的 `.old`。
4. 更新需要当前 exe 所在目录可写；如果自动更新失败，应用会保留旧版本并显示错误，也可以从 Releases 页手动下载覆盖。下载失败时会保留已下载部分并在重新尝试时使用 `curl -C -` 续传；GitHub 下载失败时会自动尝试 CNB 备用资产，最后再尝试 `gh-proxy.com` 镜像。

自动更新按资产名匹配 `LightX2V Studio.exe` 或 `LightX2V.Studio.exe`（大小写不敏感），因此 Release 资产名被 GitHub 规范化后仍可正常识别。

## 从源码构建

### 环境准备

- Rust stable（≥ 1.77.2）
- MSVC Build Tools 与 Windows SDK
- WebView2 SDK（通常随 Windows SDK / Visual Studio 安装）
- Node.js 18+（可选，仅用于重新生成 Brotli 语言包）
- Python 3（可选，仅用于重新生成 i18n 源字典；构建本身不依赖）

### 构建步骤

```powershell
git clone https://github.com/MagicCheshireMeow/LightX2V-Studio.git
cd LightX2V-Studio
powershell -ExecutionPolicy Bypass -File .\build.ps1
```

`build.ps1` 会：

1. 如果缺少 `src-tauri\resources\python312-runtime.tar.xz`，自动从 Release 下载 `python312-runtime-3.12.16-trimA-v1.tar.xz` 并校验大小与 SHA-256（仅用于本地单元测试校验，不编入 exe）；
2. 执行 `cargo test --lib` 与 `cargo build --release --features custom-protocol`；
3. 将生成的 exe 复制到 `dist\LightX2V Studio.exe`；如果本机安装了 Node.js，还会重新压缩 `dist\locales\*.json.br`。

跳过测试：

```powershell
powershell -ExecutionPolicy Bypass -File .\build.ps1 -SkipTests
```

也可以手动准备好运行时归档后直接调用 Cargo：

```powershell
# 将 Release 中的 python312-runtime-3.12.16-trimA-v1.tar.xz
# 放到 src-tauri\resources\python312-runtime.tar.xz 并校验 SHA-256
cd src-tauri
cargo test --lib
cargo build --release --features custom-protocol
```

## 项目结构

```text
.
├── frontend/                   # 静态界面（HTML / CSS / JS / SVG）
├── src-tauri/                  # Rust 后端与 Tauri 配置
│   ├── src/                    # 配置、引擎安装、队列、技能、资产等模块
│   ├── resources/              # 精简 Python 运行时清单（归档仅本地测试用，不编入 exe）
│   ├── scripts/                # Python 运行时裁剪、Singularity 预处理脚本
│   ├── icons/                  # 应用图标
│   ├── capabilities/           # Tauri 权限配置
│   ├── Cargo.toml
│   ├── Cargo.lock
│   └── tauri.conf.json
├── assets/                     # README 展示图（不编入 exe）
├── locales/                    # 语言源词典（zh-CN 内嵌，en / zh-TW 外挂压缩）
├── screenshots/                # README 展示截图
├── tools/                      # 语言包压缩辅助脚本
├── build.ps1                   # 一键构建脚本（自动获取并校验运行时归档）
└── README.md
```

`dist/` 与 `src-tauri/resources/python312-runtime.tar.xz` 属于构建产物，已加入 `.gitignore`，不提交到仓库。

## 配置与数据目录

应用优先使用便携模式，数据放在 exe 同目录：

| 路径 | 说明 |
| --- | --- |
| `LightX2V Studio.conf` | 应用配置（TOML） |
| `logs/` | 运行日志 |
| `outputs/` | 默认生成输出 |
| `skills/` | 技能文件 |
| `runtime/` | 独立运行环境、按需下载的精简 Python 与下载缓存 |

如果 exe 所在目录不可写，应用会改用 `%APPDATA%\LightX2V Studio`。

## 注意事项与限制

- 按需下载的 Python 运行时仅包含 CPython 3.12.16 解释器与标准库，不包含 PyTorch 或 LightX2V 第三方依赖；这些依赖在安装引擎时按所选后端安装到独立虚拟环境。
- 运行时解压使用 Windows 自带的 `tar.exe`（需支持 `.xz`，Windows 10 1803+ 与 Windows 11 自带）。
- 模型权重与 PyTorch / LightX2V 依赖包不随仓库或 Release 分发，需要联网下载或手动指定本地路径；引擎源码由安装流程下载。
- 本仓库当前主要面向 Windows；macOS / Linux 未做运行验证。
- 生成的模型内容和第三方模型行为由对应上游项目及其许可协议约束。

## 打赏支持

如果这个项目对你有帮助，欢迎使用支付宝或微信扫码打赏，支持项目持续迭代改进~

<p align="center">
  <img src="frontend/assets/pay-qr.svg" alt="打赏二维码" width="220" height="220">
</p>

## 相关项目

- [LightX2V](https://github.com/ModelTC/LightX2V) —— 上游推理引擎
- [Tauri 2](https://tauri.app/) —— 桌面应用框架
