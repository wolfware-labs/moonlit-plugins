//! A component left in the target directory by an earlier build must never
//! reach a test.

use std::fs;
use std::path::Path;

/// The only test in this file, on purpose: the helper builds once per process,
/// so a second test could trigger that build before the stand-in is in place.
#[test]
fn a_component_left_by_an_earlier_build_is_replaced() {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("the tmp directory sits in the target directory");
    let artifact = target.join("wasm32-wasip2/release/slack.wasm");
    fs::create_dir_all(artifact.parent().expect("the artifact has a parent"))
        .expect("the artifact directory is created");
    // Cargo hard-links the artifact to its copy in `deps/`: unlink it first, or
    // the write would change that copy too.
    if artifact.exists() {
        fs::remove_file(&artifact).expect("the built component is unlinked");
    }
    fs::write(&artifact, b"left by an earlier build").expect("the stand-in is written");

    let bytes = moonlit_plugin_test_support::component_bytes("slack");

    assert!(
        bytes.starts_with(b"\0asm"),
        "the test got the component that was already there"
    );
    assert_eq!(
        fs::read(&artifact).expect("the artifact is readable"),
        bytes,
        "the component was read from another target directory"
    );
}
