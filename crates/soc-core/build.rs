use std::fs;
use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=SOC_GIT_COMMIT");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    if let Ok(head) = fs::read_to_string("../../.git/HEAD")
        && let Some(ref_path) = head.trim().strip_prefix("ref: ")
    {
        let full_ref = format!("../../.git/{ref_path}");
        if Path::new(&full_ref).exists() {
            println!("cargo:rerun-if-changed={full_ref}");
        }
    }

    let commit = std::env::var("SOC_GIT_COMMIT")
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
    println!("cargo:rustc-env=SOC_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=SOC_BUILD_PROFILE={profile}");
}
