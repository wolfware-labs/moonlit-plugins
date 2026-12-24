//! A lookup of a name no plugin has must say so and list the built components.

/// An integration test and not a unit test: the lookup builds the components,
/// and the coverage job runs the unit tests without them.
#[test]
#[should_panic(expected = "no component named no-such; built: ")]
fn an_unknown_component_is_reported_by_name() {
    moonlit_plugin_test_support::component_url("no-such");
}
