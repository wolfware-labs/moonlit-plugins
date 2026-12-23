//! A failed component build must reach every lookup as a build failure.

use std::env;
use std::panic::{catch_unwind, UnwindSafe};

/// The only test in this file, on purpose: the helper builds once per process
/// with the cargo that `CARGO` names, and this test replaces that variable.
#[test]
fn every_lookup_reports_a_failed_build() {
    env::set_var("CARGO", "false");
    let first = failure(|| moonlit_plugin_test_support::component_bytes("slack"));
    // Running the build again would now fail with another message.
    env::set_var("CARGO", "no-such-cargo");
    let second = failure(|| moonlit_plugin_test_support::component_url("slack"));

    assert!(
        first.starts_with("building the components failed"),
        "the lookup failed with another message: {first}"
    );
    assert_eq!(second, first, "the second lookup reported another failure");
}

/// The panic message of a lookup that must fail.
fn failure<T>(lookup: impl FnOnce() -> T + UnwindSafe) -> String {
    let payload = match catch_unwind(lookup) {
        Ok(_) => panic!("the lookup succeeded without a build"),
        Err(payload) => payload,
    };
    *payload
        .downcast::<String>()
        .expect("the panic carries a formatted message")
}
