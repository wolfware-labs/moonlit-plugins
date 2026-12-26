//! .NET version-string derivation shared by `build` and `pack`. Formulas match 1.x:
//! `override ?? version.split('+')[0]` etc., with a whitespace-blank guard. One differs:
//! see [`assembly_or_file_version`].

/// Text before the first `-` or `+` (strip prerelease and build metadata): `1.2.3-rc.1+sha` ->
/// `1.2.3`.
fn version_core(v: &str) -> &str {
    v.split(['-', '+']).next().unwrap_or(v)
}
/// First `+`-delimited segment (strip build metadata): `1.2.3+sha` -> `1.2.3`.
fn strip_metadata(v: &str) -> &str {
    v.split('+').next().unwrap_or(v)
}
/// 1.x `IsNullOrWhiteSpace` guard: a whitespace-only derived value is treated as absent.
fn non_blank(s: String) -> Option<String> {
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

/// AssemblyVersion / FileVersion: explicit override if present, else version minus
/// prerelease and build metadata. 1.x cut only at the first `-`, so `1.0.0+sha-abc1234` gave
/// `1.0.0+sha`, which the compiler refuses (CS7034).
pub fn assembly_or_file_version(over: &Option<String>, version: &Option<String>) -> Option<String> {
    over.clone()
        .or_else(|| version.as_ref().map(|v| version_core(v).to_string()))
        .and_then(non_blank)
}

/// InformationalVersion: override if present, else the full version (no stripping).
pub fn informational_version(over: &Option<String>, version: &Option<String>) -> Option<String> {
    over.clone().or_else(|| version.clone()).and_then(non_blank)
}

/// PackageVersion: override if present, else version minus build metadata.
pub fn package_version(over: &Option<String>, version: &Option<String>) -> Option<String> {
    over.clone()
        .or_else(|| version.as_ref().map(|v| strip_metadata(v).to_string()))
        .and_then(non_blank)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> Option<String> {
        Some(x.to_string())
    }

    #[test]
    fn version_core_ends_at_the_first_hyphen_or_plus() {
        for (version, core) in [
            ("1.2.3", "1.2.3"),
            ("1.2.3-rc-2.1", "1.2.3"),
            ("1.2.3+sha-abc1234", "1.2.3"),
            ("1.2.3-rc.1+sha", "1.2.3"),
            ("+sha", ""),
        ] {
            assert_eq!(version_core(version), core, "{version}");
        }
    }

    #[test]
    fn assembly_strips_prerelease_from_version() {
        assert_eq!(
            assembly_or_file_version(&None, &s("1.2.3-rc.1")),
            s("1.2.3")
        );
    }

    #[test]
    fn assembly_strips_prerelease_and_build_metadata() {
        for version in [
            "1.2.3+sha-abc1234",
            "1.2.3-rc.1+sha-abc1234",
            "1.2.3+20261225",
        ] {
            assert_eq!(
                assembly_or_file_version(&None, &s(version)),
                s("1.2.3"),
                "{version}"
            );
        }
    }

    #[test]
    fn assembly_none_when_the_version_is_only_metadata() {
        assert_eq!(assembly_or_file_version(&None, &s("+sha-abc1234")), None);
    }

    #[test]
    fn assembly_override_used_verbatim_without_split() {
        assert_eq!(
            assembly_or_file_version(&s("9.9.9-beta"), &s("1.2.3")),
            s("9.9.9-beta")
        );
    }

    #[test]
    fn assembly_none_when_no_version_and_no_override() {
        assert_eq!(assembly_or_file_version(&None, &None), None);
    }

    #[test]
    fn blank_override_is_rejected() {
        assert_eq!(assembly_or_file_version(&s("   "), &s("1.2.3")), None);
    }

    #[test]
    fn informational_uses_full_version() {
        assert_eq!(
            informational_version(&None, &s("1.2.3-rc.1+abc")),
            s("1.2.3-rc.1+abc")
        );
    }

    #[test]
    fn package_strips_build_metadata() {
        assert_eq!(package_version(&None, &s("1.2.3+sha.deadbeef")), s("1.2.3"));
    }
}
