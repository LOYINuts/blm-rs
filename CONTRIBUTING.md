# Contributing

## Setup

- Rust 2024（Windows 使用 `stable-x86_64-pc-windows-gnu` + MinGW，Linux 需安装 README 列出的 ALSA/GTK/XKB/SSL 开发包，macOS 使用默认稳定工具链）。
- 克隆后运行初始化脚本，启用仓库本地 Git 钩子与提交模板：

```powershell
.\scripts\setup.ps1
```

Linux / macOS：

```bash
bash scripts/setup.sh
```

脚本等价于：

```powershell
git config core.hooksPath .githooks
git config commit.template .gitmessage
```

## Checks

提 PR 前运行统一检查脚本：

```powershell
.\scripts\check.ps1
```

Linux / macOS：

```bash
bash scripts/check.sh
```

脚本会依次执行：

```powershell
git diff --check
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

CI 在 Linux x64 上执行格式化、Clippy 与测试，在 Windows GNU 上验证构建，在 macOS Apple Silicon 上执行 `cargo check`，并运行 `cargo audit` 安全检查。

## Branch & Pull Request Workflow

- `main` 受保护：禁止直接 push、force push 和删除，要求通过 PR 合并。
- 从 `main` 创建短生命周期分支，例如 `feat/download-manager`、`fix/seek-crash`、`chore/workflow-hardening`。
- 使用 PR 模板填写变更说明与验证结果；CI 检查通过后优先使用 **Squash and merge**，如果提交已经按逻辑拆分且都符合 Conventional Commits，也可以使用 **Rebase and merge**，保持 `main` 为线性历史。
- PR 标题与提交信息使用 Conventional Commits；每个 PR 尽量只包含一个逻辑变更。
- GitHub Ruleset 与仓库合并设置可通过管理员账号执行：

```powershell
gh auth login
.\scripts\configure-github.ps1
```

## Code Rules

- 不要在 CPUI UI 线程做网络请求、磁盘读写或音视频解码，异步任务统一放到 `AppState::rt` 并通过 `AsyncEvent` 回传。
- 不要在代码里硬编码界面文案，统一写进 `locales/en-US/app.ftl` 和 `locales/zh-CN/app.ftl`（`cargo test` 中的 `translations_are_complete` 会自动校验键值与变量一致）。
- 保持 Windows GNU 工具链可编译，不引入仅 MSVC 支持的 C/C++ 依赖。
- 更新图标直接替换 `assets/icon.png` 和 `assets/icon.ico`，不要提交生成脚本。

## Adding a Translation

1. 复制 `locales/en-US/app.ftl` 到 `locales/<bcp47-tag>/app.ftl`（如 `locales/ja-JP/app.ftl`）。
2. 翻译文案，保持 `{ $var }` 占位符和复数分支不变。
3. 在 `src/i18n.rs` 注册新语言（`translations()`、`AppLanguage`、`available_languages()`，如需自定义播放量格式则同步更新 `play_count_msg`），最后跑 `cargo test` 验证。

## Commit Format

遵循 [Conventional Commits 1.0.0](https://www.conventionalcommits.org/)（标题 ≤ 72 字符、不加句号、一次提交只做一件事）：

```text
<type>(<scope>): <imperative lowercase summary>
```

- **Types**: `feat`, `fix`, `refactor`, `perf`, `docs`, `test`, `build`, `ci`, `chore`, `style`, `revert`
- **Scopes**: `ui`, `audio`, `bili`, `covers`, `lyrics`, `storage`, `state`, `i18n`, `platform`, `logging`, `models`, `packaging`, `ci`, `docs`, `deps`

## Release

- 发布版本与 `Cargo.toml` 的 `version` 保持一致。
- 更新文案与依赖后，确保 `main` 上所有 CI 检查通过，并创建/推送 annotated tag：

```powershell
git tag -a v0.1.0 -m "Release v0.1.0"
git push origin v0.1.0
```

- 推送 `v*` 标签后由 GitHub Actions 自动构建 Windows/Linux/macOS 产物，生成 `SHA256SUMS.txt`，并通过 GitHub Releases 自动生成发布说明。
- 发布说明统一使用 GitHub Release Notes，不再维护单独的变更日志文件。
