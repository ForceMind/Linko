#![cfg(target_os = "macos")]

use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

#[test]
fn hosted_mac_background_cursor_hides_preserves_focus_and_restores_after_exit() {
    if !["GITHUB_ACTIONS", "RUNNER_ENVIRONMENT", "RUNNER_OS"]
        .into_iter()
        .zip(["true", "github-hosted", "macOS"])
        .all(|(name, value)| std::env::var(name).as_deref() == Ok(value))
    {
        println!("Mac cursor ownership probe requires a hosted macOS GitHub Actions desktop");
        return;
    }

    let driver = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/run_mac_background_cursor.py");
    let output = Command::new("python3")
        .arg(driver)
        .output()
        .expect("run the isolated Mac cursor probe");
    // Direct output preserves the native observations even on a successful test.
    io::stdout().lock().write_all(&output.stdout).unwrap();
    io::stderr().lock().write_all(&output.stderr).unwrap();
    assert!(output.status.success(), "isolated Mac cursor probe failed");
}
