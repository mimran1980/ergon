//! Fetch the pinned Aeron release jars and compile `ClusterLauncher` against
//! them.
//!
//! `scripts/fetch-aeron-jars.sh` downloads the release `.upstream-pins` names
//! (and `ERGON_AERON_VERSION`'s, when set to another pinned one) and fails the
//! build on a missing download or a checksum mismatch. The JDK is `$JAVA_HOME`
//! when set, else `javac` on `PATH`. `ClusterLauncher` is compiled for Java 17
//! (`--release 17`), as Aeron's own classes are, so it runs on any JDK from 17
//! up whichever JDK compiled it.
#![allow(clippy::all, clippy::pedantic, clippy::nursery, clippy::restriction)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let root = manifest_dir.join("..");
    let pins = fs::read_to_string(root.join(".upstream-pins"))?;
    let pinned = pins
        .lines()
        .find_map(|line| line.strip_prefix("aeron="))
        .ok_or("no aeron= line in .upstream-pins")?
        .trim()
        .to_owned();
    // The release the cluster runs on: the compatibility job names an older one.
    let version = std::env::var("ERGON_AERON_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| pinned.clone());

    let jars = root.join("target").join("aeron-jars");
    fetch(&root, &pinned);
    if version != pinned {
        fetch(&root, &version);
    }
    let dir = jars.join(&version);
    let sources = jars
        .join(&pinned)
        .join(format!("aeron-all-{pinned}-sources.jar"));
    println!("cargo::rustc-env=HARNESS_AERON_VERSION={version}");
    println!("cargo::rustc-env=HARNESS_AERON_JARS_DIR={}", dir.display());
    // Always the pinned release: the shipped JVM settings are written for it.
    println!(
        "cargo::rustc-env=HARNESS_AERON_SOURCES_JAR={}",
        sources.display()
    );

    let java_out = PathBuf::from(std::env::var("OUT_DIR")?).join("test-harness-java");
    compile_test_harness_java(&manifest_dir, &dir, &version, &java_out);

    println!("cargo::rerun-if-changed=src/test_support/java/ClusterLauncher.java");
    println!("cargo::rerun-if-changed=../.upstream-pins");
    println!("cargo::rerun-if-changed=../scripts/fetch-aeron-jars.sh");
    println!("cargo::rerun-if-changed={}", dir.display());
    println!("cargo::rerun-if-changed={}", jars.join(&pinned).display());
    println!("cargo::rerun-if-env-changed=ERGON_AERON_VERSION");
    println!("cargo::rerun-if-env-changed=JAVA_HOME");
    Ok(())
}

fn fetch(root: &Path, version: &str) {
    let status = Command::new("bash")
        .arg(root.join("scripts").join("fetch-aeron-jars.sh"))
        .arg(version)
        // The script's test overrides must not move the jars from where the
        // harness looks for them.
        .env_remove("AERON_JARS_DEST")
        .env_remove("AERON_PINS_FILE")
        .status()
        .unwrap_or_else(|e| panic!("failed to run scripts/fetch-aeron-jars.sh: {e}"));
    if !status.success() {
        panic!("scripts/fetch-aeron-jars.sh {version} failed ({status}); see its message above");
    }
}

fn compile_test_harness_java(manifest_dir: &Path, jars: &Path, version: &str, java_out: &Path) {
    let java_src = manifest_dir
        .join("src")
        .join("test_support")
        .join("java")
        .join("ClusterLauncher.java");
    let cp = std::env::join_paths(
        ["aeron-all", "aeron-cluster", "aeron-samples"]
            .map(|artifact| jars.join(format!("{artifact}-{version}.jar"))),
    )
    .expect("Java classpath entries must be valid paths");
    eprintln!("Compiling ClusterLauncher into {}", java_out.display());
    let _ = fs::create_dir_all(java_out);
    let javac = match std::env::var_os("JAVA_HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join("bin").join("javac"),
        _ => PathBuf::from("javac"),
    };
    let status = Command::new(&javac)
        .args(["--release", "17", "-encoding", "UTF-8", "-cp"])
        .arg(&cp)
        .arg("-d")
        .arg(java_out)
        .arg(&java_src)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to run {}: {e}: set JAVA_HOME to a JDK 25 (17 or newer)",
                javac.display()
            )
        });
    if !status.success() {
        panic!(
            "{} failed to compile ClusterLauncher ({status}); `release version 17 not \
             supported` above means a JDK older than 17: set JAVA_HOME to a JDK 25 (17 or newer)",
            javac.display()
        );
    }
}
