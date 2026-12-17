# format-forge GUI

`format-forge` 的 Windows x64 桌面界面，首版 GUI `0.1.0`。GUI 位于 `gui/`，与命令行版本共用转换内核，但拥有独立的 Cargo 工程、前端资源、测试与发布工作流。完整功能、限制与验收标准以仓库根目录 `SPEC.md` 为准。

## 简体中文

### 运行前提与 WebView2

- 支持 Windows 10 22H2 或 Windows 11 x64。
- 必须已安装 Microsoft Edge WebView2 Runtime。安装版和便携版都不下载、不内置运行时，也不会联网获取运行时。
- 运行时不需要预先安装 CLI、系统 FFmpeg/ffprobe、Node.js 或 npm，也不需要网络连接。音视频引擎已嵌入程序，在需要转码时才释放到系统临时区的私有目录。
- 首次启动固定为简体中文，可在“设置”中切换为 English；切换立即生效并保存，重启后恢复上次选择。
- 安装版使用 NSIS 当前用户安装，不需要管理员权限；便携版是单个可直接双击的 exe，不需要解压或旁置资源。

如果创建 WebView 失败（通常是缺少 WebView2 Runtime），程序会用原生消息框显示启动失败指引并正常退出，不会白屏，也不会尝试联网。此时请管理员按以下步骤离线安装：

1. 在一台可联网的 Windows 计算机上，从 Microsoft 官方渠道获取 **Microsoft Edge WebView2 Runtime Evergreen Standalone Installer（x64）** 离线安装包，或使用组织已批准的离线分发包。保存并校验文件来源与摘要。
2. 通过可移动介质或其他离线方式复制到目标计算机。
3. 在目标计算机上以管理员身份打开命令提示符或终端，运行安装包，例如：

   ```text
   MicrosoftEdgeWebView2RuntimeInstallerX64.exe /silent /install
   ```

   也可以由管理员直接运行安装包界面完成安装。等待安装结束后重新启动 `format-forge`。
4. 若目标计算机已安装 WebView2 Runtime，无需重复安装。若离线安装仍失败，请检查管理员权限、系统更新状态和组织的软件分发策略。

程序本身不提供运行时下载、自动更新或联网绕过。

### 离线本机转换范围

所有转换都在本机完成，不提供账户、上传、遥测、历史库、编辑器、预览器、后台托盘、任务续传或跨平台打包。只接收本地盘符绝对路径下的普通文件；不接收目录，不执行命令行版本的目录递归，也不接受链接、设备路径、UNC/网络盘、管道和其他特殊文件。

同一窗口一次只处理一个批次的同一个板块，批内共享参数；多选文件视为多次单文件任务，PDF 合并除外。

| 板块 | 接收的扩展名 | 可选目标或操作 | 无记忆时 |
| --- | --- | --- | --- |
| 图片转换 | png、jpg、jpeg、webp、gif、bmp、tiff、tif、avif | png、jpg、webp、gif、bmp、tiff、avif | jpg |
| 音频转换 | mp3、wav、flac、ogg、m4a、aac、opus | mp3、wav、flac、ogg、m4a、aac、opus | mp3 |
| 视频转换 | mp4、mkv、webm、mov、avi | mp4、mkv、webm、mov、avi | mp4 |
| PDF 工具 | pdf | 合并、拆分、旋转、提取、压缩（输出 pdf） | 合并 |

- 图片输入别名 `jpeg`、`tif` 分别归一为 `jpg`、`tiff`；允许同格式重编码。GIF、动画 WebP、APNG 取首个显示帧，TIFF 取第一页，AVIF 取静态主图；只输出一张静图。
- 音频和视频严格按板块收件，不提供从视频抽取音轨的跨类操作。音频支持码率选项；视频提供“移除声音”选项。音视频不另设大小或时长上限，但固定引擎不承诺支持任意编码。
- PDF 只收普通未加密文档，空密码加密也拒绝。合并限 2–64 份；拆分每份限 200 页；其他操作和合并的单项限制以 `SPEC.md` 为准。PDF 操作会丢弃书签、注释、交互表单、附件、脚本和签名。
- 图片单项输入上限为 64 MiB，输入和输出每边最多 16384 像素，总像素各不超过 40000000；PDF 单份输入上限为 128 MiB。达到上限可使用，超出会保留该行并按项失败。
- 音视频转码要求系统临时区可写、可执行并能容纳一份引擎。引擎初始化失败只影响需要转码的项目。
- 输出不覆盖源文件或已有目标；重名、冲突、已有目标、路径非法和超额均按 `SPEC.md` 的规则预览、跳过或失败。预览不会创建文件。

### 使用方式

1. 双击安装后的 `format-forge`，或直接双击便携版 exe。启动后进入首页，选择“图片转换”“音频转换”“视频转换”或“PDF 工具”。
2. 在板块工作页点击“添加文件”，或把文件拖入工作页。首页不接收拖入文件，请先选择板块。系统未收文件会逐个列出原因，不会静默切换板块或拆批。
3. 选择目标格式或 PDF 操作，填写对应参数。共享参数非法时整批不会开始。PDF 合并可调整文件顺序；拆分、旋转、提取和压缩按各自控件填写。
4. 选择导出位置（与原文件同目录或指定文件夹），设置批名前缀、后缀和单文件覆盖名称，核对逐行完整目标预览以及重名、冲突和上限提示。
5. 点击“开始处理”。队列固定使用两个工作线程；图片和 PDF 显示不固定时长的忙碌状态，音视频显示真实媒体进度且仅音视频项可取消。运行中不能切换板块、增删文件、修改参数或重复启动，但设置中仍可切换语言。
6. 任务结束后查看每行状态、原因和建议。只有存在成功项时“打开导出文件夹”才可用；可逐个打开所有成功目录。合并、拆分等特殊输出按界面显示的目录和文件说明查看。
7. 完成后可点击“新一批”清空输入回同板块，或点击“继续编辑”保留列表和参数后重新预检。运行中请求关闭会提示“继续处理”或“完成后退出”。

设置保存在当前用户的 `%LOCALAPPDATA%\format-forge\settings.json`，包括语言、各板块默认目标或 PDF 操作、导出位置和批量命名前后缀；不保存源文件列表、任务结果、单改名和参数值。

### 独立构建与发布入口

GUI 是独立 Cargo 工程 `gui/src-tauri`，不是根仓库 workspace 的成员，直接依赖根包 `format-forge = "=0.1.0"`。构建和发布不修改 CLI 源码、根 `Cargo.toml`、根 `Cargo.lock`、根 `build.rs`、原有测试、`ffmpeg.lock`、引擎构建与核验脚本或现有 CLI 发布工作流。

固定工具链与依赖：

- Rust `1.100.1`、edition `2024`、`x86_64-pc-windows-msvc`。
- Node.js `24.22.1`、npm `10.9.4`。
- 依赖版本和特性严格按 `SPEC.md` §7.2 及已提交的 `gui/src-tauri/Cargo.toml`、`gui/package.json` 执行。`gui/src-tauri/Cargo.lock` 与 `gui/package-lock.json` 由协调者生成并提交，禁止手写、修改或重新生成；之后一律使用 `--locked` 和 `npm ci`。
- 前端不使用框架、打包器、本地 HTTP 服务器或运行时 Node。音视频引擎只通过根 crate 的嵌入机制链接一次，GUI 不复制引擎构建、释放或版本探测逻辑。

本地构建前，先按 `SPEC.md` §8.2 在原仓库根目录使用原有脚本构建并核验引擎（MSYS2 UCRT64）：

```bash
export TARGET=x86_64-pc-windows-msvc
export PATH="$(cygpath -u "$USERPROFILE")/.cargo/bin:$PATH"
bash scripts/build-ffmpeg.sh
bash scripts/verify-ffmpeg.sh
cargo test --locked --target "$TARGET"
cargo build --locked --release --target "$TARGET"
```

随后在具备 MSVC 和 NASM 的 PowerShell 中执行 GUI 检查、测试、打包和冒烟（位于 `gui/`）：

```powershell
$target = 'x86_64-pc-windows-msvc'
Set-Location gui
npm ci --no-audit --no-fund
node ci/check.mjs
cargo fmt --manifest-path src-tauri/Cargo.toml --package format-forge-gui -- --check
cargo test --manifest-path src-tauri/Cargo.toml --locked --target $target
npm run tauri -- build --target $target --bundles nsis -- --locked
./ci/package.ps1 -Target $target
./ci/smoke.ps1 -Target $target
```

入口说明：

- `gui/ci/check.mjs`：检查行数封顶与语言包等门禁。
- `gui/ci/package.ps1`：从 `gui/src-tauri/target/<target>/release/` 收集安装包和便携版，生成固定命名资产、摘要与合规归档。
- `gui/ci/smoke.ps1` 与 `gui/ci/smoke.mjs`：对安装版和便携版实际窗口执行自动冒烟，并调用 `gui/src-tauri/tests/reopen.rs` 的忽略集成测试。
- `.github/workflows/gui-release.yml`：唯一 GUI 发布工作流，只由 `workflow_dispatch` 和匹配 `gui-v*` 的标签触发。手动构建只上传 Actions artifacts；标签需匹配 GUI Cargo、`package.json` 和 `tauri.conf.json` 版本。发布 job 仅在受保护环境 `gui-release` 审批后运行，创建独立 GUI Release，不覆盖 CLI Release，也不设置为 latest。
- 发布资产固定为 `format-forge-gui-<version>-x86_64-pc-windows-msvc-setup.exe`、`format-forge-gui-<version>-x86_64-pc-windows-msvc-portable.exe`、`format-forge-gui-<version>-THIRD_PARTY_NOTICES.txt`、`format-forge-gui-<version>-legal-and-sources.tar.gz` 及各自 `.sha256`。除非另行授权，否则不签名，发布说明应如实标明。

## English

### Prerequisites and WebView2

- Supports Windows 10 22H2 or Windows 11 x64.
- Microsoft Edge WebView2 Runtime must already be installed. Neither the installer nor the portable package downloads or bundles the runtime, and neither fetches it over the network.
- No CLI, system FFmpeg/ffprobe, Node.js, npm, or network connection is required at runtime. The media engine is embedded in the application and is extracted to a private directory under the system temp area only when transcoding is needed.
- The first launch is always Simplified Chinese. English can be selected in Settings; the change applies immediately, is saved, and is restored on the next launch.
- The installer uses an NSIS per-user installation and does not require administrator rights. The portable edition is a single executable that can be double-clicked directly; no extraction or side-by-side resources are needed.

If WebView creation fails, usually because the WebView2 Runtime is missing, the application shows native startup guidance in a message box and exits normally. It does not show a blank window or attempt a network download. Ask an administrator to install the runtime offline:

1. On a Windows computer with internet access, obtain the **Microsoft Edge WebView2 Runtime Evergreen Standalone Installer (x64)** from Microsoft's official channel, or use an organization-approved offline package. Save it and verify its source and checksum.
2. Copy it to the target computer using removable media or another offline method.
3. On the target computer, open an elevated Command Prompt or terminal as administrator and run the installer, for example:

   ```text
   MicrosoftEdgeWebView2RuntimeInstallerX64.exe /silent /install
   ```

   The administrator may also run the installer UI directly. Wait for installation to finish, then start `format-forge` again.
4. If WebView2 Runtime is already installed, no installation is needed. If offline installation still fails, check administrator permissions, Windows Update state, and organizational software-distribution policies.

The application itself provides no runtime download, automatic update, or network workaround.

### Offline local conversion scope

All conversion runs locally. There are no accounts, uploads, telemetry, history library, editor, previewer, background tray, task resume, or cross-platform packaging. Only ordinary files at absolute local drive paths are accepted; directories are not accepted, CLI-style directory recursion is not performed, and links, device paths, UNC/network drives, pipes, and other special files are rejected.

One window processes one batch for one section with shared batch parameters. Multi-selection is handled as repeated single-file tasks, except for PDF merge.

| Section | Accepted extensions | Targets or operations | Default |
| --- | --- | --- | --- |
| Image conversion | png, jpg, jpeg, webp, gif, bmp, tiff, tif, avif | png, jpg, webp, gif, bmp, tiff, avif | jpg |
| Audio conversion | mp3, wav, flac, ogg, m4a, aac, opus | mp3, wav, flac, ogg, m4a, aac, opus | mp3 |
| Video conversion | mp4, mkv, webm, mov, avi | mp4, mkv, webm, mov, avi | mp4 |
| PDF tools | pdf | Merge, Split, Rotate, Extract, Compress (PDF output) | Merge |

- Image aliases `jpeg` and `tif` normalize to `jpg` and `tiff`; same-format re-encoding is allowed. GIF, animated WebP, and APNG use their first displayed frame, TIFF uses its first page, and AVIF uses its still primary image; output is always one still image.
- Audio and video are strictly separated; there is no cross-section extraction of audio from video. Audio exposes bitrate choices; video exposes a mute option. Audio/video have no separate size or duration cap, but the fixed engine does not guarantee every codec.
- PDF tools accept only ordinary unencrypted PDFs; encrypted PDFs are rejected even when the password is empty. Merge is limited to 2–64 files; Split is limited to 200 pages per source; other limits follow `SPEC.md`. PDF operations discard bookmarks, comments, interactive forms, attachments, scripts, and signatures.
- Image input is limited to 64 MiB per file, with input and output each limited to 16384 pixels per side and 40000000 pixels overall. PDF input is limited to 128 MiB per file. Exact limits are allowed; exceeding them keeps the row and fails that item.
- Audio/video transcoding requires a writable, executable system temp area with room for one engine. Engine initialization failures affect only items that need transcoding.
- Outputs never overwrite source files or existing targets. Name conflicts, collisions, existing targets, invalid paths, and limit violations are previewed, skipped, or failed according to `SPEC.md`. Preview does not create any file.

### How to use

1. Double-click the installed `format-forge`, or double-click the portable executable directly. The home page opens; choose Image conversion, Audio conversion, Video conversion, or PDF tools.
2. On the section page, click Add files or drop files onto the work page. The home page does not accept drops; select a section first. Rejected files are listed individually with reasons, without silently switching sections or splitting the batch.
3. Choose the target format or PDF operation and enter its parameters. If shared parameters are invalid, the batch does not start. PDF Merge allows reordering; Split, Rotate, Extract, and Compress provide their own controls.
4. Choose the export location (same folder as source or a specified folder), set the batch prefix, suffix, and per-item name override, and review each full output preview together with duplicate, collision, and limit warnings.
5. Click Start. The queue uses two worker threads. Images and PDFs show an indeterminate busy state; audio/video show real media progress and only audio/video items can be cancelled. While running, section changes, file changes, parameter changes, and repeated starts are locked; the language can still be changed in Settings.
6. After completion, review each row's state, reason, and suggested action. Open output folder is enabled only when at least one item succeeded; it opens all successful output folders one by one. Special outputs such as merge and split follow the directory and file descriptions shown in the UI.
7. Click New batch to clear inputs within the same section, or Continue editing to keep the list and parameters and revalidate without automatically rerunning. Closing during a run offers Continue processing or Exit after completion.

Settings are stored in the current user's `%LOCALAPPDATA%\format-forge\settings.json` and contain language, per-section default target or PDF operation, export location, and batch prefix/suffix. They do not store source lists, task results, per-item overrides, or parameter values.

### Independent build and release entry points

The GUI is an independent Cargo project at `gui/src-tauri`, not a member of the root workspace. It depends directly on the root package `format-forge = "=0.1.0"`. GUI builds and releases do not modify CLI source, the root `Cargo.toml`, root `Cargo.lock`, root `build.rs`, existing tests, `ffmpeg.lock`, the engine build/verification scripts, or the existing CLI release workflow.

Fixed toolchain and dependencies:

- Rust `1.100.1`, edition `2024`, `x86_64-pc-windows-msvc`.
- Node.js `24.22.1`, npm `10.9.4`.
- Dependency versions and features strictly follow `SPEC.md` §7.2 and the committed `gui/src-tauri/Cargo.toml` and `gui/package.json`. `gui/src-tauri/Cargo.lock` and `gui/package-lock.json` are generated and committed by the coordinator; do not hand-write, edit, or regenerate them. Always use `--locked` and `npm ci` afterward.
- The frontend uses no framework, bundler, local HTTP server, or runtime Node. The media engine is linked once through the root crate's embedding mechanism; the GUI does not duplicate engine building, extraction, or version-detection logic.

Before a local GUI build, build and verify the engine at the original repository root using the original scripts as specified in `SPEC.md` §8.2 (MSYS2 UCRT64):

```bash
export TARGET=x86_64-pc-windows-msvc
export PATH="$(cygpath -u "$USERPROFILE")/.cargo/bin:$PATH"
bash scripts/build-ffmpeg.sh
bash scripts/verify-ffmpeg.sh
cargo test --locked --target "$TARGET"
cargo build --locked --release --target "$TARGET"
```

Then run GUI checks, tests, packaging, and smoke tests from PowerShell with MSVC and NASM available (from `gui/`):

```powershell
$target = 'x86_64-pc-windows-msvc'
Set-Location gui
npm ci --no-audit --no-fund
node ci/check.mjs
cargo fmt --manifest-path src-tauri/Cargo.toml --package format-forge-gui -- --check
cargo test --manifest-path src-tauri/Cargo.toml --locked --target $target
npm run tauri -- build --target $target --bundles nsis -- --locked
./ci/package.ps1 -Target $target
./ci/smoke.ps1 -Target $target
```

Entry points:

- `gui/ci/check.mjs`: checks the line-count ceiling, locales, and related gates.
- `gui/ci/package.ps1`: collects the installer and portable executable from `gui/src-tauri/target/<target>/release/`, then produces the fixed-named assets, checksums, and compliance archive.
- `gui/ci/smoke.ps1` and `gui/ci/smoke.mjs`: run automated smoke tests against real windows for both the installer and portable builds, and invoke the ignored integration test in `gui/src-tauri/tests/reopen.rs`.
- `.github/workflows/gui-release.yml`: the only GUI release workflow, triggered only by `workflow_dispatch` and tags matching `gui-v*`. Manual builds upload Actions artifacts only. A tag build must match the versions in GUI Cargo, `package.json`, and `tauri.conf.json`. The release job runs only after approval in the protected environment `gui-release`, publishes a separate GUI Release, never overwrites a CLI Release, and never sets it as latest.
- Release assets are fixed as `format-forge-gui-<version>-x86_64-pc-windows-msvc-setup.exe`, `format-forge-gui-<version>-x86_64-pc-windows-msvc-portable.exe`, `format-forge-gui-<version>-THIRD_PARTY_NOTICES.txt`, `format-forge-gui-<version>-legal-and-sources.tar.gz`, each with a matching `.sha256`. Unless separately authorized, builds are unsigned, and release notes must state that fact.
