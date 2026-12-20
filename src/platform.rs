//! Cross-platform OS integration helpers (Windows, macOS, Linux).

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Spawns a launcher process and reaps it on a detached thread so repeated "open" calls cannot
/// accumulate zombie children on Unix.
#[cfg(all(unix, not(target_os = "windows")))]
fn spawn_detached(cmd: &mut Command) {
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// Opens a local directory in the operating system's default file manager.
pub fn open_in_file_manager(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        spawn_detached(Command::new("open").arg(path));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        spawn_detached(Command::new("xdg-open").arg(path));
    }
}

/// Opens the OS file manager with `path` selected/highlighted inside its containing folder.
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        // Explorer's own command-line parser is picky: `/select,` and the quoted path must reach
        // it as one unmodified raw argument. `Command::arg` adds its own quoting for paths with
        // spaces, which makes Explorer open a folder instead of selecting the file, so use
        // `raw_arg` and pass the quotes explicitly. Also make relative configured download paths
        // absolute first.
        let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        if full.is_file() {
            // Reject quotes/control chars so the path cannot break out of the `/select,"..."`
            // raw argument and alter Explorer's command-line parsing.
            let display = full.display().to_string();
            if !display.contains('"') && !display.chars().any(char::is_control) {
                let arg = format!("/select,\"{display}\"");
                let _ = Command::new("explorer").raw_arg(arg).spawn();
            }
        } else if let Some(parent) = full.parent().filter(|p| p.is_dir()) {
            let _ = Command::new("explorer").arg(parent).spawn();
        }
    }
    #[cfg(target_os = "macos")]
    {
        spawn_detached(Command::new("open").arg("-R").arg(path));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let parent = path.parent().unwrap_or(path);
        spawn_detached(Command::new("xdg-open").arg(parent));
    }
}

/// Validates whether an external URL is a clean HTTP/HTTPS web URL safe to pass to OS launchers.
#[must_use]
pub fn is_safe_web_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    matches!(parsed.scheme(), "https" | "http")
        && parsed.has_host()
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

/// Opens a web URL in the operating system's default browser (restricted to HTTP/HTTPS).
pub fn open_url(url: &str) {
    if !is_safe_web_url(url) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        // Invoke url.dll directly without `cmd.exe` so `&`, `|`, `^`, and `%` in query
        // strings stay intact.
        let _ = Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        spawn_detached(Command::new("open").arg(url));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        spawn_detached(Command::new("xdg-open").arg(url));
    }
}

fn run_cmd_utf8_with_timeout(mut cmd: Command, timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;

    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        const MAX_KEEP: usize = 256 * 1024;
        let mut buf = Vec::with_capacity(64 * 1024);
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() < MAX_KEEP {
                        let keep = n.min(MAX_KEEP - buf.len());
                        buf.extend_from_slice(&chunk[..keep]);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        buf
    });

    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().unwrap_or_default();
                if status.success() {
                    return Some(String::from_utf8_lossy(&bytes).into_owned());
                }
                return None;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    }
}

/// Enumerates installed system font families with proper UTF-8 encoding (must be called off the
/// UI thread). Filters out icon/symbol webfonts so only readable text fonts appear.
#[must_use]
pub fn list_system_fonts() -> Vec<String> {
    let mut set = BTreeSet::new();

    #[cfg(target_os = "windows")]
    {
        // Query Windows GDI/DirectWrite installed font families via .NET with explicit UTF-8 stdout
        // (avoids GBK/CP936 mojibake from `reg.exe` on Chinese Windows).
        let ps_cmd = "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                      Add-Type -AssemblyName System.Drawing; \
                      (New-Object System.Drawing.Text.InstalledFontCollection).Families | \
                      ForEach-Object { $_.Name }";
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_cmd])
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(text) = run_cmd_utf8_with_timeout(cmd, std::time::Duration::from_secs(5)) {
            for name in parse_font_family_lines(&text) {
                set.insert(name);
            }
        }
        if set.is_empty() {
            for fallback in [
                "Microsoft YaHei UI",
                "Microsoft YaHei",
                "Segoe UI",
                "SimSun",
                "Arial",
            ] {
                set.insert(fallback.to_string());
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = Command::new("fc-list");
        cmd.args([":", "family"]);
        if let Some(text) = run_cmd_utf8_with_timeout(cmd, std::time::Duration::from_secs(5)) {
            for line in text.lines() {
                for part in line.split(',') {
                    if let Some(name) = normalize_font_name(part) {
                        set.insert(name.to_string());
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        if set.is_empty() {
            for fallback in [
                "PingFang SC",
                "Hiragino Sans GB",
                "Helvetica Neue",
                "SF Pro",
                "Menlo",
            ] {
                set.insert(fallback.to_string());
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if set.is_empty() {
            for fallback in [
                "Noto Sans",
                "Noto Sans CJK SC",
                "DejaVu Sans",
                "Liberation Sans",
                "WenQuanYi Micro Hei",
            ] {
                set.insert(fallback.to_string());
            }
        }
    }

    set.into_iter().collect()
}

fn normalize_font_name(raw: &str) -> Option<&str> {
    const SKIP_EXACT: &[&str] = &[
        "Marlett",
        "Symbol",
        "Webdings",
        "Wingdings",
        "Wingdings 2",
        "Wingdings 3",
        "HoloLens MDL2 Assets",
        "Segoe MDL2 Assets",
        "Segoe Fluent Icons",
        "Segoe UI Emoji",
        "Segoe UI Historic",
        "Segoe UI Symbol",
    ];
    const SKIP_SUBSTRINGS: &[&str] = &[
        "webfont",
        "fontawesome",
        "font awesome",
        "materialdesignicons",
        "material icons",
        "remixicon",
        "phosphor",
        "icomoon",
        "codicon",
        "octicon",
        "mdl2 assets",
    ];

    let name = raw.trim().trim_start_matches('\u{feff}');
    if name.is_empty()
        || name.starts_with('@')
        || name.starts_with('.')
        || name.contains('\u{fffd}')
    {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if SKIP_EXACT.iter().any(|s| s.eq_ignore_ascii_case(name))
        || SKIP_SUBSTRINGS.iter().any(|sub| lower.contains(sub))
    {
        return None;
    }
    Some(name)
}

/// Filters and deduplicates newline-separated UTF-8 font family names, dropping icon/symbol fonts
/// and invalid/replacement-character entries.
#[cfg(any(target_os = "windows", test))]
#[must_use]
pub fn parse_font_family_lines(output: &str) -> Vec<String> {
    let mut families = BTreeSet::new();
    for raw in output.lines() {
        if let Some(name) = normalize_font_name(raw) {
            families.insert(name.to_string());
        }
    }
    families.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_font_family_lines_filters_icons_and_keeps_cjk() {
        let sample = "\
Microsoft YaHei
微软雅黑
LXGW WenKai Mono
Sarasa Gothic SC
Wingdings
fontawesome6-regular-webfont-6.7.2
materialdesignicons6-webfont-6.9.96
phosphor-1.3.0
remixicon-2.5.0
@SimSun
bad\u{fffd}font
";
        let got = parse_font_family_lines(sample);
        assert_eq!(
            got,
            vec![
                "LXGW WenKai Mono".to_string(),
                "Microsoft YaHei".to_string(),
                "Sarasa Gothic SC".to_string(),
                "微软雅黑".to_string(),
            ]
        );
    }

    #[test]
    fn test_list_system_fonts_has_no_mojibake_or_icon_fonts() {
        let fonts = list_system_fonts();
        assert!(!fonts.is_empty(), "should discover installed system fonts");
        for f in &fonts {
            assert!(
                !f.contains('\u{fffd}'),
                "font name contains replacement char (mojibake): {f:?}"
            );
            assert!(
                !f.to_ascii_lowercase().contains("webfont"),
                "icon webfont should be filtered out: {f:?}"
            );
        }
    }

    #[test]
    fn test_is_safe_web_url_rejects_malformed_or_non_http() {
        assert!(is_safe_web_url("https://passport.bilibili.com/login"));
        assert!(is_safe_web_url("http://www.bilibili.com/video/BV1x"));
        assert!(!is_safe_web_url("https://"));
        assert!(!is_safe_web_url("https://www.bilibili.com/foo bar"));
        assert!(!is_safe_web_url("https://user@www.bilibili.com/"));
        assert!(!is_safe_web_url("https://www.bilibili.com/\nfoo"));
        assert!(!is_safe_web_url("file:///C:/Windows/win.ini"));
        assert!(!is_safe_web_url("javascript:alert(1)"));
    }
}
