//! Build script that embeds `assets/app.rc` (`assets/icon.ico`) into the Windows executable
//! using GNU `windres` so Explorer, shortcuts, and the Taskbar show the custom blm-rs icon.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") else {
        return;
    };
    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let manifest_dir = PathBuf::from(manifest_dir);
    let rc_path = manifest_dir.join("assets").join("app.rc");
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    if !rc_path.exists() || !ico_path.exists() {
        return;
    }

    let out_dir = PathBuf::from(out_dir);
    let obj_path = out_dir.join("blm_app_icon.o");

    let status = Command::new("windres")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj_path)
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", obj_path.display());
        }
        Ok(s) => {
            println!("cargo:warning=windres exited with {s}; skipping .exe icon embedding");
        }
        Err(e) => {
            println!("cargo:warning=windres not available ({e}); skipping .exe icon embedding");
        }
    }
}
