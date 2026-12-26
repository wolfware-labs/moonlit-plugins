#![cfg(feature = "cli-e2e")]

//! Black-box: run the git plugin through `moonlit run` against a temp repo.

use std::fs;
use std::path::{Path, PathBuf};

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

/// Runs `git.tag` with `config`, a YAML flow mapping, under a global git config that signs every
/// tag with the SSH key at `key`.
fn run_tag_step_signing_with(key: &Path, dir: &Path, config: &str) -> Assert {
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
         \x20     config: {config}\n",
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

/// Creates an SSH key without a passphrase in `dir` and returns its path.
fn signing_key(dir: &Path) -> PathBuf {
    let key = dir.join("signing-key");
    let status = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status()
        .expect("ssh-keygen runs");
    assert!(status.success(), "ssh-keygen failed");
    key
}

/// The whole message stored in the signed tag `name`, without its signature.
fn signed_message(dir: &Path, name: &str) -> String {
    let output = std::process::Command::new("git")
        .args(["cat-file", "tag", name])
        .current_dir(dir)
        .output()
        .expect("git runs");
    let tag = String::from_utf8(output.stdout).expect("UTF-8");
    let (_, body) = tag.split_once("\n\n").expect("a header, then the message");
    let (message, _) = body
        .split_once("-----BEGIN SSH SIGNATURE-----")
        .expect("a signature");
    message.to_string()
}

#[test]
fn moonlit_run_signs_a_tag_without_a_message_when_git_signs_tags() {
    let dir = tempdir().unwrap();
    setup(dir.path());
    let key = signing_key(dir.path());

    run_tag_step_signing_with(&key, dir.path(), "{ tagName: '#2.0.0' }").success();

    // By default git drops a line that starts with `#`.
    assert_eq!(signed_message(dir.path(), "#2.0.0"), "#2.0.0\n");
}

#[test]
fn moonlit_run_keeps_every_line_of_a_tag_message() {
    let dir = tempdir().unwrap();
    setup(dir.path());
    let key = signing_key(dir.path());

    let config = r#"{ tagName: v2.0.0, message: "before\n# Added\nafter" }"#;
    run_tag_step_signing_with(&key, dir.path(), config).success();

    assert_eq!(
        signed_message(dir.path(), "v2.0.0"),
        "before\n# Added\nafter\n"
    );
}

#[test]
fn moonlit_run_shows_why_git_could_not_sign_the_tag() {
    let dir = tempdir().unwrap();
    setup(dir.path());

    run_tag_step_signing_with(
        &dir.path().join("no-such-key"),
        dir.path(),
        "{ tagName: '#2.0.0' }",
    )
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

#[test]
fn moonlit_run_commits_ignores_the_tag_of_an_earlier_latest_tag_step() {
    let dir = tempdir().unwrap();
    setup(dir.path());
    let yaml = format!(
        "name: demo\n\
         plugins:\n\
         \x20 - name: git\n\
         \x20   url: {url}\n\
         \x20   permissions:\n\
         \x20     exec: [git]\n\
         stages:\n\
         \x20 release:\n\
         \x20   - name: first\n\
         \x20     run: git.latest-tag\n\
         \x20     config:\n\
         \x20       prefix: v\n\
         \x20   - name: second\n\
         \x20     run: git.latest-tag\n\
         \x20     config:\n\
         \x20       prefix: other-\n\
         \x20   - name: commits\n\
         \x20     run: git.commits\n\
         \x20   - name: mark\n\
         \x20     run: git.tag\n\
         \x20     config:\n\
         \x20       tagName: count-$(output:commits:count)\n",
        url = git_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .success();

    // The only commit is the one tagged v1.0.0: starting after that tag gives 0.
    git(dir.path(), &["rev-parse", "--verify", "count-1"]);
}

/// No tag matches, so each expression below must give an empty value, not its own last word.
#[test]
fn moonlit_run_reads_no_value_from_a_latest_tag_step_that_finds_no_tag() {
    let dir = tempdir().unwrap();
    setup(dir.path());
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
         \x20       prefix: other-\n\
         \x20   - name: commits\n\
         \x20     run: git.commits\n\
         \x20     config:\n\
         \x20       sinceSha: $(output:tag:commitSha)\n\
         \x20       since: $(output:tag:fullName)\n\
         \x20   - name: mark\n\
         \x20     run: git.tag\n\
         \x20     config:\n\
         \x20       tagName: count-$(output:commits:count)$(output:tag:name)\n",
        url = git_wasm_url()
    );
    fs::write(dir.path().join("release.yml"), yaml).unwrap();

    moonlit()
        .args(["run", "--output", "plain", "-w"])
        .arg(dir.path())
        .assert()
        .success();

    git(dir.path(), &["rev-parse", "--verify", "count-1"]);
}
