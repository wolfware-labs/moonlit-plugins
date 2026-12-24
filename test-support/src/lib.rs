//! Shared component lookups for the plugins' engine and CLI tests.
//!
//! The first lookup in each test process asks Cargo to bring the workspace's
//! WebAssembly components up to date with their sources. All lookups in that
//! process use the paths Cargo reports for that build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::Value;

/// Returns the `file://` URL of the component Cargo built for `lib`.
///
/// Use the library name (`slack` for the package `moonlit-plugin-slack`).
/// The first lookup in this test process builds the current sources and
/// records the paths Cargo reports.
///
/// # Panics
///
/// Panics if Cargo cannot build the components or reports none for `lib`.
pub fn component_url(lib: &str) -> String {
    format!("file://{}", component_path(lib).display())
}

/// Reads the component Cargo built for `lib` from the path it reports.
///
/// The first lookup in this test process builds the current sources and
/// records the paths Cargo reports.
///
/// # Panics
///
/// Panics if Cargo cannot build the components, reports none for `lib`,
/// or the component cannot be read.
pub fn component_bytes(lib: &str) -> Vec<u8> {
    let path = component_path(lib);
    std::fs::read(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

fn component_path(lib: &str) -> &'static Path {
    static COMPONENTS: OnceLock<Result<BTreeMap<String, PathBuf>, String>> = OnceLock::new();
    let components = COMPONENTS
        .get_or_init(build)
        .as_ref()
        .unwrap_or_else(|e| panic!("{e}"));

    // Cargo replaces dashes with underscores in artifact names.
    components.get(&lib.replace('-', "_")).unwrap_or_else(|| {
        let names = components
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        panic!("no component named {lib}; built: {names}")
    })
}

/// Build with `--workspace` so Cargo resolves the same features as the CI
/// build and can reuse its artifacts. Selecting a package with `-p` would
/// require its package name, which differs from the library name.
///
/// The compiler flags and wrappers of the outer run are not for this build:
/// `cargo llvm-cov` uses them to add coverage instrumentation, and this target
/// has no profiler runtime.
fn build() -> Result<BTreeMap<String, PathBuf>, String> {
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "build",
            "--workspace",
            "--target",
            "wasm32-wasip2",
            "--release",
            "--message-format=json-render-diagnostics",
        ])
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .current_dir(workspace_root())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("could not run cargo to build the components: {e}"))?;
    if !output.status.success() {
        return Err("building the components failed; cargo's output is above. \
             Is the target installed? rustup target add wasm32-wasip2"
            .to_owned());
    }
    Ok(components_in(&String::from_utf8_lossy(&output.stdout)))
}

fn components_in(messages: &str) -> BTreeMap<String, PathBuf> {
    messages
        .lines()
        .filter_map(|line| {
            let message: Value = serde_json::from_str(line).ok()?;
            if message["reason"] != "compiler-artifact" {
                return None;
            }
            let name = message["target"]["name"].as_str()?;
            let wasm = message["filenames"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|file| file.ends_with(".wasm"))?;
            Some((name.to_owned(), PathBuf::from(wasm)))
        })
        .collect()
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("test-support has a parent")
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_the_wasm_files_cargo_names() {
        let messages = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"serde"},"#,
            r#""filenames":["/t/deps/libserde.rlib","/t/deps/libserde.rmeta"]}"#,
            "\n",
            r#"{"reason":"build-script-executed","package_id":"serde"}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"semantic_release"},"#,
            r#""filenames":["/t/release/libsemantic_release.rlib","#,
            r#""/t/release/semantic_release.wasm"],"fresh":true}"#,
            "\na line a build script printed\n",
            r#"{"reason":"build-finished","success":true}"#,
        );

        assert_eq!(
            components_in(messages),
            BTreeMap::from([(
                "semantic_release".to_owned(),
                PathBuf::from("/t/release/semantic_release.wasm"),
            )])
        );
    }
}
