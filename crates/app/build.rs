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
