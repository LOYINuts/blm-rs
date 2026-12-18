# blm-rs

<p align="center">
  <img src="assets/icon.png" width="96" height="96" alt="blm-rs" />
</p>

blm-rs 是一个用 Rust 编写的非官方 B 站桌面音乐播放器，界面使用 [CPUI](https://crates.io/crates/cpui)，音频解码基于 Symphonia 与 Rodio。目标是提供一个启动快、占用低、适合长时间挂在后台听歌的本地客户端。

> **非官方声明**：blm-rs 是第三方开源项目，与哔哩哔哩（Bilibili）官方无任何关联、合作或授权关系；“Bilibili / 哔哩哔哩”及相关标识归其权利人所有。本项目通过 B 站公开的网页接口访问内容，使用前请自行遵守 B 站用户协议及当地法律法规。

## 功能

### 找歌与播放

支持 B 站音乐中心的热歌榜、原创榜（可查看往期）、音乐频道推荐流和音乐区热门，也可以直接搜索或粘贴 `BV`、`av`、`b23.tv` 链接，包含多 P 视频的分 P 选择。

在线播放采用内存流式缓冲，不会往硬盘堆积音频缓存；支持 B 站分段 DASH、Hi-Res FLAC、AAC、MP3、Ogg Vorbis 和 WebM 封装，提供 4 档音质切换与 10 段均衡器。需要离线保存时可以手动下载单曲并随时取消，下载管理页会列出本地文件的音质、时长和占用空间，支持直接播放、在文件夹中定位、删除确认以及自定义下载目录。

### 收藏夹与歌单

未登录时可以导入 B 站的公开收藏夹（支持链接、`fid`、`ml`、UID）。扫码登录后，可以把 B 站收藏夹关联为同步歌单，在本地增删曲目会同步到 B 站；也支持把本地歌单导出为 B 站收藏夹，或备份为 JSON 文件。本地歌单里，“我喜欢的音乐”会固定显示在列表顶部。

### 歌词

播放时会自动提取歌名和歌手，从 LRCLIB 与 NetEase 检索同步歌词并合并双语结果。支持 ±0.5 秒微调、手动换源、全文浏览，以及可置顶和锁定的无边框桌面悬浮歌词。

### 桌面体验

支持置顶迷你播放器、系统托盘和全局快捷键：`Space` 播放/暂停、`Ctrl+[/]` 上一首/下一首、`Ctrl+M` 静音、`Ctrl+F` 搜索、`Ctrl+L` 桌面歌词、`Ctrl+Shift+M` 迷你模式、`Ctrl+,` 设置（macOS 使用 `Cmd`）。

界面提供 6 套浅色/深色主题、字号与系统字体设置，以及中英文切换。安装版的数据保存在系统应用目录；便携版在程序旁存在 `blm-data/`，或带有 `.portable` / `portable` 标记且目录可写时启用，所有数据都会保存在程序旁。Windows 便携版的 `auth.json` 会绑定当前系统用户加密，换机使用需要重新扫码登录。

## 从源码构建

- **Windows**：使用 `stable-x86_64-pc-windows-gnu` 工具链和 MinGW（例如 `scoop install mingw`），不需要安装 Visual Studio。
- **Linux（Debian / Ubuntu）**：需要安装音频和桌面开发库：
  ```bash
  sudo apt install libasound2-dev libgtk-3-dev libayatana-appindicator3-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libx11-xcb-dev libssl-dev pkg-config
  ```
- **macOS**：安装 Xcode Command Line Tools 即可。

克隆后先运行初始化脚本，启用仓库里的 Git 钩子和提交模板：

```powershell
.\scripts\setup.ps1
```

Linux / macOS 使用 `bash scripts/setup.sh`。

本地检查脚本会执行格式化检查、Clippy 和测试；需要手动运行时可以执行 `cargo build --locked --release`：

```powershell
.\scripts\check.ps1
```

Linux / macOS 使用 `bash scripts/check.sh`。CI 会在 Linux x64 上运行格式化、Clippy 和测试，在 Windows GNU 上验证构建，在 macOS（Intel runner 交叉检查）上执行 `cargo check`，并运行 `cargo audit` 安全检查。

需要联调真实 B 站接口和音频解码时：

```powershell
cargo test --locked test_live_bilibili_pipeline -- --ignored --nocapture
```

## 隐私与网络请求

- blm-rs 不含遥测、统计或自动更新，也不会主动上传本地歌单、播放历史或日志。
- 联网请求包括：B 站 API 与 CDN（榜单、搜索、播放流、收藏夹、下载）、LRCLIB 与网易云音乐（仅发送曲名 / 歌手等歌词检索词）、封面图片 CDN。
- 登录 Cookie 仅保存在本地：Windows 使用当前用户级 DPAPI 加密；macOS 使用系统钥匙串（Keychain）；Linux 使用 Secret Service（GNOME Keyring / KWallet 等）。系统钥匙串不可用时，会回退到数据目录下 `0600` 权限的 `auth.json`（目录权限 `0700`）并在启动时提示；钥匙串恢复后会自动迁移。退出登录会删除凭据。DPAPI 与系统钥匙串凭据均绑定当前用户环境，换机需要重新登录。
- 日志仅写入本地数据目录并自动轮转。

## 开源协议与第三方声明

blm-rs 以 [GPL-3.0-only](LICENSE) 授权。第三方组件的版权声明与许可信息见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)，完整许可文本位于 `licenses/` 目录（包括 Apache-2.0、MPL-2.0、Unicode-3.0 以及汇总的 `third-party-crates.txt`）。

下载的音频、封面与歌词等内容版权归原作者与平台所有，请仅用于个人合法用途，不要二次分发或用于商业用途。
