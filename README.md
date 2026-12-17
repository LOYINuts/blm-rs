# blm-rs

<p align="center">
  <img src="assets/icon.png" width="96" height="96" alt="blm-rs" />
</p>

一个轻量的 Bilibili 桌面音乐播放器，用 Rust 和 [CPUI](https://crates.io/crates/cpui) 写给只想安安静静听 B 站音乐的人。

## 你能用它做什么

- **找歌与听歌**：浏览 B 站热歌榜 / 原创榜（可翻看往期）、音乐频道推荐流、音乐区热门，或者直接搜索、粘贴 `BV` / `av` / `b23.tv` 链接播放单 P 或多 P 合集。
- **收藏夹与歌单**：不用登录也能导入 B 站公开收藏夹（链接 / `fid` / `ml` / `UID`）；手机扫码登录后可把自己的收藏夹关联为同步歌单（本地加减曲目同步到 B 站），或把本地歌单导出成 B 站收藏夹，也支持 JSON 备份。
- **音质与下载管理**：内置纯 Rust 音频引擎（`Symphonia 0.6` + `Rodio 0.23`），支持 B 站分段 DASH、Hi-Res FLAC、4 档音质切换与 10 段均衡器。在线播放走内存流式缓冲（不往硬盘堆积音频缓存）；需要离线保存时可手动下载单曲并随时取消，下载管理页集中列出本地文件（占用空间、音质、时长），支持直接本地播放（离线可用）、全部播放、在文件夹中定位、删除确认，以及自定义下载目录。
- **歌词与桌面字幕**：自动提取歌名和歌手检索同步 LRC 歌词，支持 ±0.5s 微调、手动换源、全文浏览和可置顶锁定的无边框桌面悬浮歌词。
- **挂后台听歌**：支持置顶迷你播放器、系统托盘和全局快捷键（`Space` 播放/暂停、`Ctrl+[/]` 上/下一首、`Ctrl+M` 静音、`Ctrl+F` 搜索、`Ctrl+L` 桌面歌词、`Ctrl+Shift+M` 迷你模式、`Ctrl+,` 设置；macOS 为 `Cmd`）。
- **外观与便携**：6 套浅色/深色主题、字号与系统字体可调、内置中英文切换。安装版数据存放在系统应用目录；便携版（程序旁已有 `blm-data/` 目录，或带有 `.portable` / `portable` 标记，且目标目录可写）则全部存在程序旁的 `blm-data/`（Windows 下 `auth.json` 会绑定当前系统用户加密，便携版换机使用时需重新扫码登录）。

## 从源码构建

- **Windows**：使用 `stable-x86_64-pc-windows-gnu` 工具链和 MinGW（如 `scoop install mingw`），无需安装 Visual Studio。
- **Linux（Debian / Ubuntu）**：需先安装系统音频与界面开发库：
  ```bash
  sudo apt install libasound2-dev libgtk-3-dev libayatana-appindicator3-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libx11-xcb-dev libssl-dev pkg-config
  ```
- **macOS**：安装 Xcode Command Line Tools 即可。

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

如需跑真实 B 站接口和音频解码的联调测试：

```powershell
cargo test test_live_bilibili_pipeline -- --ignored --nocapture
```

## 打包发布

Windows 安装包使用 CPUI 推荐的 [`cargo-packager`](https://cpui.io/zh-cn/guides/distribution/)（`cargo install cargo-packager --locked`），Linux 便携包与 macOS `.app`/`.dmg` 由脚本直接生成：

```powershell
# Windows（生成 NSIS 安装包与便携版 ZIP）
.\packaging\windows\build-packages.ps1

# Linux（便携 tar.gz） / macOS（.dmg）
bash packaging/linux/build-linux.sh 0.1.0
bash packaging/macos/build-macos.sh 0.1.0
```

也可以直接用 `cargo packager --release --formats nsis`（Windows）或 `deb,appimage`（Linux；`deb` 元数据已配置）打包。推送 `v*` 标签会由 [release.yml](.github/workflows/release.yml) 自动构建三平台产物。

替换应用图标只需覆盖 `assets/icon.png` 与 `assets/icon.ico` 后重新编译。

## 文档与许可

- [架构说明](docs/ARCHITECTURE.md) · [贡献指南](CONTRIBUTING.md)
- 开源协议：[GPL-3.0-only](LICENSE)
