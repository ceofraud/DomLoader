//! Embeds `assets/icon.ico` as the `DomLoader.exe` resource icon (Explorer,
//! taskbar, Alt+Tab) and names the exe for Task Manager and the firewall
//! prompt; winresource would otherwise show the crate name. Also stamps the
//! commit being built, for the About window.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../assets/icon.ico")
            .set("FileDescription", "DomLoader")
            .set("ProductName", "DomLoader")
            .set("OriginalFilename", "DomLoader.exe")
            .compile()
            .expect("failed to embed assets/icon.ico into the exe resources");
    }

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    println!(
        "cargo:rustc-env=DOMLOADER_BUILD={}",
        git_commit(Path::new(&manifest_dir))
    );
    seven_zip(Path::new(&manifest_dir));
}

/// Points the app at the 7-Zip build in vendor/7zip/ for the target being
/// built (`DOMLOADER_7ZIP_DIR`, its version in `DOMLOADER_7ZIP_VERSION`)
/// and sets `cfg(sevenzip)`, which embeds it. A target without one (or a
/// checkout without vendor/) builds without extracting.
fn seven_zip(manifest_dir: &Path) {
    println!("cargo::rustc-check-cfg=cfg(sevenzip)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let (folder, files): (&str, &[&str]) = match (os.as_str(), arch.as_str()) {
        ("macos", "aarch64") => ("macos-arm64", &["7zz"]),
        ("macos", "x86_64") => ("macos-x64", &["7zz"]),
        ("linux", "aarch64") => ("linux-arm64", &["7zz"]),
        ("linux", "x86_64") => ("linux-x64", &["7zz"]),
        ("windows", "x86_64") => ("windows-x64", &["7z.exe", "7z.dll"]),
        _ => return,
    };
    let vendor = manifest_dir.join("../../vendor/7zip");
    let version_file = vendor.join("VERSION");
    let dir = vendor.join(folder);
    // only the files that exist, as in `git_commit`: Cargo reruns the
    // script on every build while a watched file is missing
    let watched = std::iter::once(version_file.clone()).chain(files.iter().map(|f| dir.join(f)));
    for path in watched.filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let Ok(version) = std::fs::read_to_string(&version_file) else {
        return;
    };
    if !files.iter().all(|f| dir.join(f).is_file()) {
        return;
    }
    // forward slashes: the path goes into include_bytes! via concat!
    let dir = dir.to_string_lossy().replace('\\', "/");
    println!("cargo:rustc-env=DOMLOADER_7ZIP_DIR={dir}");
    println!("cargo:rustc-env=DOMLOADER_7ZIP_VERSION={}", version.trim());
    println!("cargo:rustc-cfg=sevenzip");
}

/// The short id of the commit checked out at `dir`, or "unknown" when there
/// is no git (or no repository) to ask — a source tarball still builds.
/// Watches HEAD, its reflog and the ref it points at, so a new commit or a
/// branch switch re-stamps the binary without a clean build. Only files
/// that exist are watched: Cargo reruns the script on every build while a
/// watched file is missing, and a packed ref (after `git gc`, or in a
/// fresh clone) has no loose file — the reflog still sees its commits.
fn git_commit(dir: &Path) -> String {
    let git = |args: &[&str]| -> Option<String> {
        // safe.directory: the container builds (run.sh, deploy_all.sh)
        // bind-mount a checkout owned by another uid, which git otherwise
        // refuses to read.
        let out = Command::new("git")
            .args(["-c", "safe.directory=*"])
            .args(args)
            .current_dir(dir)
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };

    let mut watched = vec![
        "HEAD".to_owned(),
        "logs/HEAD".to_owned(),
        "packed-refs".to_owned(),
    ];
    watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for name in watched {
        // --git-path, not the git dir joined by hand: in a linked worktree
        // HEAD is per-worktree but refs/ and packed-refs are shared.
        if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
            let path = dir.join(path);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_owned())
}
