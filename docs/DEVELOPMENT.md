# 开发与构建

本文面向希望从源码运行、测试或发布 Codex Account Hub 的开发者。

## 技术栈

- Tauri 2
- React 19 + TypeScript
- Rust 2024 edition
- Vite
- Windows DPAPI 与 Win32 API

## 环境要求

- Windows 10 或 Windows 11 x64
- Node.js 22 或更高版本
- Rust stable 与 Cargo
- 已安装并可正常运行的 Codex 桌面端或 Codex CLI

## 安装依赖

```powershell
npm install
```

## 启动开发版

```powershell
npm run desktop:dev
```

首次运行需要编译 Rust 和 Tauri 依赖，耗时会明显长于后续启动。

仅启动 Vite 页面无法使用 Tauri IPC，也不会读取真实账号数据：

```powershell
npm run dev
```

## 测试

```powershell
npm test
npm run check
cargo test --manifest-path src-tauri/Cargo.toml
```

Rust 测试默认跳过五项依赖真实安装环境的检查。以下两项使用空的临时 Codex Home 验证本机 CLI 能力和 App Server 初始化。其余三项只读检查真实桌面进程、可见主窗口和正在运行的任务。需要 Codex 正在执行一条本地任务且主窗口可见，不会发送按键或执行切换。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --lib installed_cli_capabilities -- --ignored --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --lib isolated_runtime_handshake -- --ignored --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --lib codex_desktop:: -- --ignored --nocapture
```

v0.8.0 新增旧索引升级与重试、重复添加、同工作区不同用户、重新登录冲突、只读配置、隔离目录清理和条件回滚测试。界面回归覆盖只读提示、待核验账号、退出超时二次确认及离线选择。

账号恢复测试使用独立临时目录和假凭据，覆盖当前账号重新授权、授权后切换往返、外部换号、错误账号拒绝覆盖、主认证缺失或损坏恢复，以及缓存身份校验。

0.7 的故障测试还覆盖事务中断、加密写回失败后的重试、遗留进程保护、登录取消与超时。子进程测试仅启动隐藏的测试 PowerShell 等待进程，不执行真实 Codex 登录或重启。界面回归覆盖取消后解锁、保存阶段禁止取消、启动恢复提示和重启重试不重复切换。

0.7.2 额外启动测试父进程并强制终止，验证 Job Object 能回收直接子进程且不影响无关进程；覆盖 PID 创建时间/路径不匹配、其他管理器仍存活、结束已核验残留进程，以及旧版 PID 记录兼容。

另有生产前端的浏览器回归测试，使用虚拟 Tauri IPC 和假数据，不启动真实 Tauri 或读取用户认证：

```powershell
npm run test:ui
```

运行浏览器回归需要额外可用的 Playwright 模块，默认使用本机 Microsoft Edge。可设置 `PLAYWRIGHT_MODULE` 为已安装 Playwright 的模块目录，设置 `TEST_BROWSER_CHANNEL` 选择其他已安装浏览器渠道。测试构建仅保存在内存中，不覆盖正式 `dist/`，运行结束自动关闭浏览器和本机测试服务器。

### 悬浮窗验证

浏览器回归同时构建看板与悬浮窗入口，覆盖设置失败回滚、脱敏摘要、外部换号后的定向刷新、单击与双击、拖动、失焦收起和两种尺寸的布局。默认 Rust 测试覆盖位置计算、缩放、设置读写及权限清单。

以下可选测试在 Windows 上通过 WebView2 加载编译后的 `hud.html`。先构建前端，再用 Tauri 的本地资源协议运行。测试使用临时配置目录、隐藏窗口和模拟额度，不运行主应用的启动逻辑，也不读取 Codex 账号。

```powershell
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml --features tauri/custom-protocol --lib packaged_hud_ipc -- --ignored
```

手工验收时，先确认无悬浮窗设置的新装和升级环境都默认开启迷你悬浮球，首次关闭主窗口时显示引导，最小化仍保留在任务栏。分别验证以下操作。

- 点“知道了”或引导上的 × 后保留悬浮球，重启后不再显示引导。
- 右键选择“暂时隐藏”后可从托盘恢复。从引导或右键菜单关闭功能后，重启仍保持关闭，可在“设置 → 悬浮窗”重新开启。
- 升级保留已有开关和样式。验证重复唤起管理器、跨屏拖动及拔掉副屏后的窗口位置，以及主窗口隐藏后额度刷新和更新提醒的行为。

### 其他测试

v0.9.0 的 Rust 生产解析器和 Node 探针共用 `test/fixtures/usage-multi.json`。该样例只包含虚构数据。浏览器回归还验证附加额度、最小窗口布局、诊断、托盘、提醒阈值与恢复去重。测试拦截通知命令，不会向 Windows 发送真实通知。

发布前可在测试机安装 NSIS 包，确认任务栏区域显示当前账号摘要，并验证开启和关闭系统提醒的效果。开发进程的应用标识和安装后的快捷方式可能不同。

## 构建 Windows 安装包

```powershell
# PowerShell 7，在仓库根目录执行
./scripts/package-windows.ps1
```

脚本检查版本一致性，调用 Tauri 构建，核对主程序和 NSIS 安装包的 Windows 版本资源，并在安装包旁写入 SHA-256 文件。`-VerifyOnly` 跳过编译，核对已有产物并重新生成校验文件。

构建结果：

```text
src-tauri/target/release/codex-account-hub.exe
src-tauri/target/release/bundle/nsis/Codex Account Hub_<version>_x64-setup.exe
```

NSIS 使用当前用户安装模式，不需要管理员权限。

## Windows 签名与发布

需要签名时，在受信任的 Windows 构建机上配置当前用户证书存储中的代码签名证书与私钥。按 [Tauri Windows 签名文档](https://v2.tauri.app/distribute/sign/windows/) 设置证书指纹和证书提供商的 HTTPS 时间戳地址。脚本不导入、导出或上传私钥。

```powershell
./scripts/package-windows.ps1 -Sign -Thumbprint $env:HUB_SIGN_THUMBPRINT -TimestampUrl $env:HUB_TIMESTAMP_URL
```

签名模式要求主程序和安装包均有匹配指纹的有效签名和时间戳，校验失败时中止。默认构建不签名。签名会改变文件摘要，发布时须使用同一次构建的安装包和校验文件。

`.github/workflows/windows.yml` 在 PR、推送 `v*` 标签或手动触发时执行 Windows 测试。单独推送 `main` 不会触发构建。CI 用模拟 IPC 和 Edge 跑完整界面回归，构建后在干净的托管运行器上执行静默安装、版本检查、同版本覆盖安装和卸载。覆盖安装使用 `/P /UPDATE` 并检查应用数据目录中的测试文件是否保留。跨版本升级和自动重启仍需要在测试机上验证。本地构建脚本不会安装或卸载应用。

## 一键发版

新发版时，在 `main` 上完成版本修改、更新说明、测试和提交，确认工作区干净后从仓库根目录运行。脚本会锁定这次提交，推送代码和版本标签，触发 GitHub Actions。**开始等待构建后，可以继续编辑、提交下一版或切换分支。** PowerShell 若禁止运行 `npm.ps1`，将下表中的 `npm` 换成 `npm.cmd`。

| 命令 | 行为 |
| --- | --- |
| `npm run release -- --check` | 仅在本地检查分支、工作区、仓库地址、版本、更新说明和已有标签，不联网 |
| `npm run release` | 创建并核对草稿，在终端输入 `y` 或 `yes` 后发布为最新正式版。按回车、拒绝或无交互终端时保留草稿 |
| `npm run release -- --draft` | 生成并核对草稿后停止 |
| `npm run release -- --yes` | 所有校验通过后直接发布为最新正式版，无需确认 |
| `npm run release -- --resume v1.4.2` | 从指定远端标签继续，确认后发布。请换成实际标签。可在末尾加 `--draft` 或 `--yes` |

首次使用请确认 Git 可推送到 `lm10rm/codex-account-hub`，安装 GitHub CLI 并运行 `gh auth login`。需要仓库写入权限、读取 Actions 构建产物和发布 Release 的权限。脚本优先使用 PATH 中的 `gh`，也支持本机已有的 `src-tauri/target/tooling/gh_2.108.0_windows_amd64/bin/gh.exe`。签名密钥仍由 CI 使用，配置见下节。

脚本从锁定的提交读取 `package.json`，核对 npm、Cargo、Tauri 和 `docs/releases/vX.Y.Z.md`，只等待同一标签、同一提交的 Windows 工作流。CI 验签成功后，脚本下载该次构建产物和草稿的四个附件，逐字节比对，再检查 SHA-256、更新说明、版本、签名文件和下载地址。确认后会再次核对远端标签、构建编号和重跑次数、发布状态及草稿，确保发布的仍是刚刚核验的版本。

标签推送成功后，若中断、断网或保留了草稿，用 `--resume vX.Y.Z` 续发。可在任意分支运行，工作区有修改也可以。续发从远端标签指向的提交读取版本和说明，不切换分支、不推送代码或标签、不重新触发构建。标签尚未推送时，请在原提交上重新运行普通发版命令。

构建失败时先在 Actions 查看原因，若为临时故障可手动重跑该次构建后续发。需要改代码时请使用新版本号。脚本会拒绝覆盖同名标签、重复发布或将旧版设为最新。若 CI 产物已过期或草稿缺失，脚本会停止。

## 应用内更新

v1.4.0 起使用 [Tauri Updater](https://v2.tauri.app/plugin/updater/) 和 GitHub Releases。应用内更新签名独立于 Windows Authenticode。必须先完成可选的 Windows 签名，再对最终安装包生成更新签名。

1. 在 `docs/releases/vX.Y.Z.md` 中写本版更新说明。更新弹窗支持 Markdown 段落、列表、加粗和代码等排版，链接和图片只显示文字。v1.4.2 及更早的客户端仍按纯文本显示，建议首段用一句话概括变化。缺省时显示版本和平台。修改 GitHub 草稿正文不会自动修改更新清单。
2. 首次使用 CI 前，在 GitHub Actions 的仓库 Secrets 配置 `TAURI_SIGNING_PRIVATE_KEY`，其内容须为与 `src-tauri/tauri.conf.json` 中公钥匹配的 Tauri 私钥。如有签名密码，同时设置 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。只有推送版本标签的签名步骤会使用它们。请限制标签推送权限，妥善保留独立的加密备份。丢失私钥后原有客户端无法信任新密钥。
3. 推送与项目版本完全相符的 `vX.Y.Z` 标签。CI 在只读构建任务中签名并通过本机回环服务测试下载、验签和篡改拦截，随后由独立写入任务生成未发布的草稿。缺少密钥或验签失败会中止发布。
4. 人工核对安装包、`.exe.sha256`、`.exe.sig` 和 `latest.json` 四份附件后，将草稿发布为最新正式版。不要单独替换或重命名任何附件。版本清单地址为 `https://github.com/lm10rm/codex-account-hub/releases/latest/download/latest.json`。

本机可用 PowerShell 7 生成相同的四份附件。下列命令不会安装或发布应用。

```powershell
./scripts/package-windows.ps1
./scripts/prepare-update.ps1 -LocalKey
```

`-LocalKey` 从当前 Windows 用户的 `$HOME/.tauri/codex-account-hub.key.dpapi` 读取 DPAPI 加密的私钥。这个文件绑定本机用户，无法直接用作 GitHub Secret。省略开关时脚本使用上述环境变量。发布附件位于 `src-tauri/target/updates/vX.Y.Z/`。签名验证测试使用本地临时 HTTP 服务，不会启动安装包。首次手动安装 v1.4.0 后，才可从应用内升级到后续版本。

## App Server 协议探针

探针用于检查本机 Codex App Server 返回的账号和额度结构。输出经过字段白名单处理，不会打印 token 或完整账号 ID。

```powershell
npm run probe -- --codex-home "C:\Users\你的用户名\.codex"
```

也可以显式指定 Codex 可执行文件：

```powershell
npm run probe -- --codex "C:\path\to\codex.exe" --codex-home "C:\Users\你的用户名\.codex"
```

## 主要目录

```text
src/
  App.tsx                 React 界面与 Tauri IPC 调用
  styles.css              深浅主题与组件样式
  types.ts                前后端共享数据类型
  organize.ts             过滤、排序和历史裁剪
  useOrganizer.ts         分组、历史记录及本地持久化
  Panels.tsx              设置、分组管理和趋势图
  Updates.tsx             更新确认、下载进度、取消及重试
  core/                   Node 协议探针核心

src-tauri/src/
  app_server.rs           Codex App Server JSON-RPC
  quota.rs                多组额度、窗口与模型映射
  runtime.rs              Codex 与 Codex Home 发现
  vault.rs                DPAPI 账号保险库与安全切换
  login.rs                登录生命周期与取消
  recovery.rs             加密事务及临时认证恢复
  child_process.rs        Windows 子进程托管和身份核验
  codex_desktop.rs        Codex 桌面进程关闭与重启
  compatibility.rs        认证存储、配置及提交锁
  identity.rs             用户、工作区及登录会话一致性
  auth_file.rs            Windows 认证文件访问控制
  updates.rs              稳定版检查、更新包验证及安装
  lib.rs                  Tauri commands 与操作互斥
```

## 发布检查

1. 更新 package、Cargo 与 Tauri 配置中的版本号。
2. 运行全部测试和生产构建。
3. 确认源码与 Git 历史中不存在真实邮箱、JWT、OAuth token、auth.json 或 DPAPI 密文。
4. 构建 NSIS 安装包。
5. 在测试机验证升级、安装卸载、登录切换和通知。确认使用测试账号并事先保存任务。
6. 运行 `npm run release`，核对提交、更新说明和草稿校验结果，再决定是否公开发布。需要手动操作时按上面的应用内更新步骤执行。

架构和安全边界分别见 [ARCHITECTURE.md](ARCHITECTURE.md) 与 [../SECURITY.md](../SECURITY.md)。
