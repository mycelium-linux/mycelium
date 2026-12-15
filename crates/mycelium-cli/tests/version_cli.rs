// SPDX-License-Identifier: MIT OR Apache-2.0
//! Regression for the canonical side-effect-free installer probe.
//!
//! The bootstrap must be able to identify the actual compiled binary without
//! creating a home, touching the socket, or starting a daemon.

use std::process::Command;

#[test]
fn version_is_side_effect_free() {
    let exe = env!("CARGO_BIN_EXE_mycelium");
    let marker = std::env::temp_dir().join(format!(
        "mycelium-version-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let home = marker.join("home");
    let socket = marker.join("myceliumd.sock");

    let output = Command::new(exe)
        .arg("--version")
        .env("MYCELIUM_HOME", &home)
        .env("MYCELIUM_SOCKET", &socket)
        .output()
        .expect("run mycelium --version");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "version wrote stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8");
    assert!(
        stdout.starts_with(concat!(
            "mycelium ",
            env!("CARGO_PKG_VERSION"),
            " protocol "
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("iroh-sync={}", cfg!(feature = "iroh-sync"))),
        "{stdout}"
    );
    assert!(
        !marker.exists(),
        "--version created state at {}",
        marker.display()
    );
}
