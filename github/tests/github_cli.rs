#![cfg(feature = "cli-e2e")]

//! Black-box: run the github plugin through `moonlit run` via a file:// ref.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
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

fn github_wasm_url() -> String {
    moonlit_plugin_test_support::component_url("github")
}

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn moonlit_run_drives_github_write_variables() {
    let dir = tempdir().unwrap();
    let out_file = dir.path().join("gh_output");
    fs::write(&out_file, "").unwrap();

    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: github\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         \x20   permissions:\n\
         \x20     exec: [sh]\n\
         \x20     env: [\"*\"]\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: vars\n\
         \x20     run: github.write-variables\n\
         \x20     config:\n\
         \x20       output:\n\
         \x20         version: 1.2.3\n",
        url = github_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .env("GITHUB_OUTPUT", &out_file)
        .assert()
        .success();

    let written = fs::read_to_string(&out_file).unwrap();
    assert!(written.contains("version=1.2.3\n"), "got: {written}");
}

/// Run `commit-files` in a new repository whose origin is `origin`. The
/// repository has no commit, so an accepted origin stops at the HEAD lookup,
/// before any request.
fn commit_files_with_origin(origin: &str) -> assert_cmd::assert::Assert {
    let dir = tempdir().unwrap();
    git(dir.path(), &["init"]);
    git(dir.path(), &["remote", "add", "origin", origin]);
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: github\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         \x20   permissions:\n\
         \x20     exec: [git]\n\
         \x20     filesystem: read-only\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: commit\n\
         \x20     run: github.commit-files\n\
         \x20     config:\n\
         \x20       branch: main\n\
         \x20       message: demo\n\
         \x20       files: [release.yml]\n",
        url = github_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();
    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
}

#[test]
fn moonlit_run_accepts_a_repository_name_with_a_dot() {
    commit_files_with_origin("https://github.com/socketio/socket.io.git")
        .failure()
        .stderr(predicates::str::contains(
            "Cannot resolve the local HEAD commit.",
        ));
}

#[test]
fn moonlit_run_refuses_github_com_in_the_path_of_another_host() {
    commit_files_with_origin("https://example.com/github.com/o/r.git")
        .failure()
        .stderr(predicates::str::contains("Not a valid GitHub URL."));
}

/// Regression: `plugin inspect` must describe a plugin whose config validation
/// rejects the empty config. It used to `init({})`, so `PluginConfig::validate`
/// failed with a token error. github requires a token, so it is the guard here.
#[test]
fn inspect_succeeds_for_required_config_plugin() {
    moonlit()
        .args(["plugin", "inspect", &github_wasm_url()])
        .assert()
        .success()
        .stdout(predicates::str::contains("github"))
        .stdout(predicates::str::contains("related-items"))
        .stdout(predicates::str::contains("create-release"))
        .stdout(predicates::str::contains("write-variables"));
}

#[test]
fn moonlit_run_refuses_a_key_with_a_line_break() {
    let dir = tempdir().unwrap();
    let out_file = dir.path().join("gh_output");
    fs::write(&out_file, "").unwrap();

    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: github\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         \x20   permissions:\n\
         \x20     exec: [sh]\n\
         \x20     env: [\"*\"]\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: vars\n\
         \x20     run: github.write-variables\n\
         \x20     config:\n\
         \x20       output:\n\
         \x20         \"bad\\nPATH\": /evil\n",
        url = github_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .env("GITHUB_OUTPUT", &out_file)
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "Release failed: Invalid variable name 'bad\\nPATH'",
        ));

    assert_eq!(fs::read_to_string(&out_file).unwrap(), "");
}

/// The step finds nothing here, and `create-release` must be able to read its lists. It then
/// stops at the missing name, before any request.
#[test]
fn moonlit_run_hands_empty_related_items_to_create_release() {
    let dir = tempdir().unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: github\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: related\n\
         \x20     run: github.related-items\n\
         \x20     config:\n\
         \x20       commits: []\n\
         \x20   - name: publish\n\
         \x20     run: github.create-release\n\
         \x20     config:\n\
         \x20       tag: v1.0.0\n\
         \x20       body: notes\n\
         \x20       pullRequests: $(output:related:pullRequests)\n\
         \x20       issues: $(output:related:issues)\n",
        url = github_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .failure()
        .stderr(predicates::str::contains("Release name is required."));
}
