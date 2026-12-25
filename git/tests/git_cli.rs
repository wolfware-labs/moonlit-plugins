#![cfg(feature = "cli-e2e")]

//! Black-box: run the git plugin through `moonlit run` against a temp repo.

use std::fs;
use std::path::Path;

use assert_cmd::assert::Assert;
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

fn git_wasm_url() -> String {
    moonlit_plugin_test_support::component_url("git")
}

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

fn setup(dir: &Path) {
    let bare = dir.join("bare.git");
    fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "--bare"]);
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.email", "t@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    fs::write(dir.join("a.txt"), "1").unwrap();
    git(dir, &["add", "a.txt"]);
    git(dir, &["commit", "-m", "feat: first"]);
    git(dir, &["tag", "v1.0.0"]);
}

#[test]
fn moonlit_run_drives_git_plugin() {
    let dir = tempdir().unwrap();
    setup(dir.path());
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: git\n\
         \x20   url: {url}\n\
         \x20   permissions:\n\
         \x20     exec: [git]\n\
         \x20     filesystem: read-write\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: ctx\n\
         \x20     run: git.repo-context\n\
         \x20   - name: tag\n\
         \x20     run: git.latest-tag\n\
         \x20     config:\n\
         \x20       prefix: v\n\
         \x20   - name: commits\n\
         \x20     run: git.commits\n",
        url = git_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .success();
}

/// Runs `git.tag` for `#2.0.0`, with no message, under a global git config that signs every tag
/// with the SSH key at `key`. By default git drops a message that starts with `#`.
fn run_tag_step_signing_with(key: &Path, dir: &Path) -> Assert {
    let git_config = dir.join("signing.gitconfig");
    fs::write(
        &git_config,
        format!(
            "[user]\n\tname = Test\n\temail = t@example.com\n\tsigningKey = {key:?}\n\
             [gpg]\n\tformat = ssh\n\
             [commit]\n\tgpgSign = true\n\
             [tag]\n\tgpgSign = true\n"
        ),
    )
    .unwrap();
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: git\n\
         \x20   url: {url}\n\
         \x20   permissions:\n\
         \x20     exec: [git]\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: tag\n\
         \x20     run: git.tag\n\
         \x20     config:\n\
         \x20       tagName: '#2.0.0'\n",
        url = git_wasm_url()
    );
    fs::write(dir.join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", &git_config)
        .env("LC_ALL", "C")
        .env_remove("SSH_AUTH_SOCK")
        .assert()
}

#[test]
fn moonlit_run_signs_a_tag_without_a_message_when_git_signs_tags() {
    let dir = tempdir().unwrap();
    setup(dir.path());
    let key = dir.path().join("signing-key");
    let status = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status()
        .expect("ssh-keygen runs");
    assert!(status.success(), "ssh-keygen failed");

    run_tag_step_signing_with(&key, dir.path()).success();

    let tag = std::process::Command::new("git")
        .args(["cat-file", "tag", "#2.0.0"])
        .current_dir(dir.path())
        .output()
        .expect("git runs");
    let tag = String::from_utf8_lossy(&tag.stdout);
    assert!(
        tag.contains("\n\n#2.0.0\n-----BEGIN SSH SIGNATURE-----\n"),
        "{tag}"
    );
}

#[test]
fn moonlit_run_shows_why_git_could_not_sign_the_tag() {
    let dir = tempdir().unwrap();
    setup(dir.path());

    run_tag_step_signing_with(&dir.path().join("no-such-key"), dir.path())
        .failure()
        .stderr(contains("unable to sign the tag"));
}

#[test]
fn moonlit_run_latest_tag_takes_the_prefix_as_plain_text() {
    let dir = tempdir().unwrap();
    setup(dir.path());
    git(dir.path(), &["tag", "releaseXv9.9.9"]);
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: git\n\
         \x20   url: {url}\n\
         \x20   permissions:\n\
         \x20     exec: [git]\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: tag\n\
         \x20     run: git.latest-tag\n\
         \x20     config:\n\
         \x20       prefix: release.v\n",
        url = git_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .success()
        .stderr(contains("No matching tags found."));
}
