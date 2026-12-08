use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=TH_GIT_COMMIT");
    println!("cargo:rerun-if-changed=../../.git/HEAD");

    let commit = std::env::var("TH_GIT_COMMIT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            Command::new("git")
                .args(["rev-parse", "--short=12", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());

    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=TH_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=TH_BUILD_PROFILE={profile}");
}
