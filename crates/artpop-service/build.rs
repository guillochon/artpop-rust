//! Record the checkout revision when available. Packagers building from
//! exported sources can supply ARTPOP_BUILD_REVISION explicitly.
use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    println!("cargo:rerun-if-env-changed=ARTPOP_BUILD_REVISION");
    if std::env::var_os("ARTPOP_BUILD_REVISION").is_some() || !Path::new("../../.git").exists() {
        return;
    }
    for name in [Some("HEAD".to_string()), git(&["symbolic-ref", "-q", "HEAD"])].into_iter().flatten() {
        if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(sha) = git(&["rev-parse", "--verify", "HEAD"]) {
        println!("cargo:rustc-env=ARTPOP_BUILD_REVISION={sha}");
    }
}
