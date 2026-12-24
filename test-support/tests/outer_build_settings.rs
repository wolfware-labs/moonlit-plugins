//! The compiler settings of the outer test run must not reach the components.

use std::env;

/// The only test in this file, on purpose: the helper builds once per process,
/// and these variables are process-wide.
#[test]
fn compiler_settings_of_the_test_run_do_not_reach_the_components() {
    // A build that kept any of these would fail.
    for wrapper in ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
        env::set_var(wrapper, "no-such-wrapper");
    }
    for flags in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
    ] {
        env::set_var(flags, "--no-such-flag");
    }

    let bytes = moonlit_plugin_test_support::component_bytes("slack");

    assert!(
        bytes.starts_with(b"\0asm"),
        "the build produced no component"
    );
}
