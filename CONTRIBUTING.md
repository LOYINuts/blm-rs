# Contributing

## Setup

- Rust 2024（Windows 使用 `stable-x86_64-pc-windows-gnu` + MinGW，Linux 需安装 README 列出的 ALSA/GTK/XKB/SSL 开发包，macOS 使用默认稳定工具链）。
- 克隆后启用仓库本地 Git 钩子与提交模板：

```powershell
git config core.hooksPath .githooks
git config commit.template .gitmessage
```

## Checks

提 PR 前确保以下检查全部通过：

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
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
- **Scopes**: `ui`, `audio`, `bili`, `lyrics`, `storage`, `i18n`, `platform`, `packaging`, `ci`, `docs`, `deps`
