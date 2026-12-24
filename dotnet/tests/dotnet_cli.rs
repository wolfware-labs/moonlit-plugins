#![cfg(feature = "cli-e2e")]

//! Black-box: `moonlit run` drives the dotnet plugin via a file:// ref. No test needs a
//! .NET SDK: `build` fails on a missing project before any `dotnet` spawn, and `push`
//! runs a stand-in `dotnet` that records its arguments and the key variable.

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
#[test]
fn moonlit_run_dotnet_push_keeps_the_key_off_the_argv() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("App.1.0.0.nupkg"), "pkg").unwrap();

    // `install` copies the script, so this process never holds the executable open for
    // writing: a fork in a parallel test would then make it fail with "text file busy".
    let script = dir.path().join("fake-dotnet");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > argv\nprintf '%s' \"$NUGET_API_KEY\" > key\n",
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    Command::new("install")
        .args(["-m", "755"])
        .arg(&script)
        .arg(bin.join("dotnet"))
        .assert()
        .success();
    let mut search = vec![bin];
    search.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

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
        .env("PATH", std::env::join_paths(search).unwrap())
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
