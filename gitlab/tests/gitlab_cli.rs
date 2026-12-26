#![cfg(feature = "cli-e2e")]

//! Black-box: run the gitlab plugin through `moonlit run` via a file:// ref.

use std::fs;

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

fn gitlab_wasm_url() -> String {
    moonlit_plugin_test_support::component_url("gitlab")
}

#[test]
fn moonlit_run_drives_gitlab_write_variables() {
    let dir = tempdir().unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: gitlab\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         \x20   permissions:\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: vars\n\
         \x20     run: gitlab.write-variables\n\
         \x20     config:\n\
         \x20       output:\n\
         \x20         version: 1.2.3\n",
        url = gitlab_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .success();

    // write-variables wrote moonlit.env into the working dir (no env var, no exec needed).
    let written = fs::read_to_string(dir.path().join("moonlit.env")).unwrap();
    assert!(written.contains("version=1.2.3\n"), "got: {written}");
}

#[test]
fn moonlit_run_escapes_a_refused_key() {
    let dir = tempdir().unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: gitlab\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         \x20   permissions:\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: vars\n\
         \x20     run: gitlab.write-variables\n\
         \x20     config:\n\
         \x20       output:\n\
         \x20         \"bad\\nkey\": x\n",
        url = gitlab_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), &yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "Invalid variable name 'bad\\nkey'",
        ));

    assert!(!dir.path().join("moonlit.env").exists());
}

/// The step finds nothing here, and `create-release` must be able to read its lists. It then
/// stops at the missing name, before any request.
#[test]
fn moonlit_run_hands_empty_related_items_to_create_release() {
    let dir = tempdir().unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: gitlab\n\
         \x20   url: {url}\n\
         \x20   config:\n\
         \x20     token: dummy\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: related\n\
         \x20     run: gitlab.related-items\n\
         \x20     config:\n\
         \x20       commits: []\n\
         \x20   - name: publish\n\
         \x20     run: gitlab.create-release\n\
         \x20     config:\n\
         \x20       tag: v1.0.0\n\
         \x20       body: notes\n\
         \x20       mergeRequests: $(output:related:mrs)\n\
         \x20       issues: $(output:related:issues)\n",
        url = gitlab_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .failure()
        .stderr(predicates::str::contains("Release name is required."));
}
