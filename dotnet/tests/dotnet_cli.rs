#![cfg(feature = "cli-e2e")]

//! `moonlit run` drives the dotnet plugin via a file:// ref. On Unix a stand-in
//! `dotnet` records the build and push commands. No test needs a .NET SDK.

use std::fs;

use assert_cmd::Command;
use predicates::str::contains;
use tempfile::tempdir;

/// Resolve the `moonlit` CLI binary: `$MOONLIT_BIN` if set, else `moonlit` on PATH.
/// These end-to-end tests drive the published CLI and are gated behind the
/// `cli-e2e` feature so a plain `cargo test` needs no external binary.
fn moonlit() -> Command {
    match std::env::var_os("MOONLIT_BIN") {
        Some(p) => Command::new(p),
        None => Command::new("moonlit"),
    }
}

fn wasm_url() -> String {
    moonlit_plugin_test_support::component_url("dotnet")
}

#[test]
fn moonlit_run_dotnet_build_missing_project_fails() {
    let dir = tempdir().unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: dotnet\n\
         \x20   url: {url}\n\
         \x20   permissions:\n\
         \x20     exec: [dotnet]\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: build\n\
         \x20     run: dotnet.build\n\
         \x20     config:\n\
         \x20       project: missing.csproj\n\
         \x20       version: 1.0.0\n",
        url = wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .failure()
        .stderr(contains("Project file not found at path:"));
}

#[cfg(unix)]
fn stand_in_dotnet(dir: &std::path::Path) -> std::ffi::OsString {
    // `install` copies the script, so this process never holds the executable open for
    // writing: a fork in a parallel test would then make it fail with "text file busy".
    let script = dir.join("fake-dotnet");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > argv\nprintf '%s' \"$NUGET_API_KEY\" > key\n",
    )
    .unwrap();
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    Command::new("install")
        .args(["-m", "755"])
        .arg(&script)
        .arg(bin.join("dotnet"))
        .assert()
        .success();
    let mut search = vec![bin];
    search.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    std::env::join_paths(search).unwrap()
}

#[cfg(unix)]
#[test]
fn moonlit_run_dotnet_build_accepts_a_full_version() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("App.csproj"), "<Project/>").unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: dotnet\n\
         \x20   url: {url}\n\
         \x20   permissions:\n\
         \x20     exec: [dotnet]\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: build\n\
         \x20     run: dotnet.build\n\
         \x20     config:\n\
         \x20       project: App.csproj\n\
         \x20       version: 1.0.0+sha-abc1234\n",
        url = wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .env("PATH", stand_in_dotnet(dir.path()))
        .env_remove("NUGET_API_KEY")
        .assert()
        .success();

    let argv = fs::read_to_string(dir.path().join("argv")).unwrap();
    assert!(argv.lines().any(|line| line == "-p:AssemblyVersion=1.0.0"));
    assert!(argv
        .lines()
        .any(|line| line == "-p:InformationalVersion=1.0.0+sha-abc1234"));
}

#[cfg(unix)]
#[test]
fn moonlit_run_dotnet_push_keeps_the_key_off_the_argv() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("App.1.0.0.nupkg"), "pkg").unwrap();

    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: dotnet\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     nugetApiKey: FAKE-KEY\n\
         \x20   permissions:\n\
         \x20     exec: [dotnet]\n\
         \x20     env: [NUGET_API_KEY]\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: push\n\
         \x20     run: dotnet.push\n\
         \x20     config:\n\
         \x20       package: App.1.0.0.nupkg\n",
        url = wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .env("PATH", stand_in_dotnet(dir.path()))
        .env_remove("NUGET_API_KEY")
        .assert()
        .success();

    let argv = fs::read_to_string(dir.path().join("argv")).unwrap();
    assert!(argv.starts_with("nuget\npush\n"), "got: {argv}");
    assert!(!argv.contains("FAKE-KEY"), "the key is on the argv: {argv}");
    assert_eq!(
        fs::read_to_string(dir.path().join("key")).unwrap(),
        "FAKE-KEY"
    );
}
