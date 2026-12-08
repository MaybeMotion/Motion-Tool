//! motion-app.json (read by MotionHub and the release packager) must describe this build.

#[test]
fn motion_app_json_matches_cargo() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../motion-app.json");
    let text = std::fs::read_to_string(path).expect("motion-app.json next to the workspace Cargo.toml");
    let m: serde_json::Value = serde_json::from_str(&text).expect("motion-app.json is valid JSON");
    assert_eq!(m["schema"], 1);
    assert_eq!(m["id"], "motion-tool");
    assert_eq!(m["version"], env!("CARGO_PKG_VERSION"), "bump motion-app.json with Cargo.toml");
    assert_eq!(m["executable"], "MotionTool.exe");
    assert!(m["process_names"].as_array().unwrap().iter().any(|p| p == "MotionTool.exe"));
    assert!(m["homepage"].as_str().unwrap().starts_with("https://github.com/"));
    let accent = m["accent"].as_str().unwrap();
    assert!(accent.len() == 7 && accent.starts_with('#') && u32::from_str_radix(&accent[1..], 16).is_ok());
}

#[test]
fn bootstrap_points_at_the_manifest_homepage() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{root}/motion-app.json")).unwrap()).unwrap();
    let boot = std::fs::read_to_string(format!("{root}/tools/bootstrap.ps1")).unwrap();
    let home = m["homepage"].as_str().unwrap();
    assert!(boot.contains(&format!("{home}/releases/latest/download")), "bootstrap.ps1 downloads from {home}");
    // `$Profile` is a PowerShell automatic variable: the parameter must not be called that.
    assert!(!boot.to_lowercase().contains("[string]$profile"));
}
