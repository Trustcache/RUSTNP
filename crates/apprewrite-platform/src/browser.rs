//! Browser-package selection for the Android external-URL helper.
//!
//! No JNI or Android calls live here: Android collects resolver package names
//! and this module selects an eligible package, unit-tested on the host.
//! The shipped NPGo app is excluded because its generic `http`/`https` VIEW
//! filters captured SSO in testing. Normal sign-in uses the in-app WebView.

/// This port's own package. Opening the URL in ourselves would loop.
pub const SELF_PACKAGE: &str = "com.apprewrite.npgo";
/// The shipped NPGo app. Its generic VIEW filters make it ineligible.
pub const NPGO_PACKAGE: &str = "sg.edu.np.npgo";

/// Documented browser preference order (`PackageManager` package names). The
/// order is a fixed deployment preference, not the resolver's ordering.
pub const BROWSER_PRIORITY: &[&str] = &[
    "com.android.chrome",
    "com.brave.browser",
    "com.microsoft.emmx",
    "org.mozilla.firefox",
    "com.sec.android.app.sbrowser",
    "com.zte.nubrowser",
    "com.android.browser",
];

/// Error returned when no resolved or fallback browser can be started.
pub const NO_BROWSER_MESSAGE: &str = "No browser available";

/// Packages tried explicitly via `Intent.setPackage` when no resolver is
/// selected or Android reports no activity for the selected package.
pub fn fallback_packages() -> &'static [&'static str] {
    BROWSER_PRIORITY
}

/// Where the URL may be sent, as a pure decision over package names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserTarget<'a> {
    /// Set `Intent.setPackage` to this package before `startActivity`.
    Package(&'a str),
    /// Nothing eligible in the resolver list. Android tries explicit fallback
    /// packages rather than offering a chooser that could include excluded apps.
    Unavailable,
}

fn is_excluded(package: &str) -> bool {
    package == SELF_PACKAGE || package == NPGO_PACKAGE
}

/// Choose a package for the external URL.
///
/// `candidates` is the output of `queryIntentActivities` (in resolver order).
/// `default_package` is the `resolveActivity(..., MATCH_DEFAULT_ONLY)` result,
/// consulted only when no preferred browser appears in `candidates`. Among
/// other eligible candidates, use the system default if present, otherwise
/// the first candidate. With no eligible candidates, return `Unavailable`.
pub fn browser_target<'a>(
    candidates: &[&'a str],
    default_package: Option<&'a str>,
) -> BrowserTarget<'a> {
    let eligible: Vec<&'a str> = candidates
        .iter()
        .copied()
        .filter(|package| !is_excluded(package))
        .collect();

    for browser in BROWSER_PRIORITY {
        if let Some(found) = eligible.iter().copied().find(|package| package == browser) {
            return BrowserTarget::Package(found);
        }
    }

    if let Some(default) = default_package
        && !is_excluded(default)
        && eligible.contains(&default)
    {
        return BrowserTarget::Package(default);
    }

    match eligible.first() {
        Some(package) => BrowserTarget::Package(package),
        None => BrowserTarget::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_packages_start_with_chrome_and_exclude_self_and_npgo() {
        let packages = fallback_packages();
        assert_eq!(packages.first().copied(), Some("com.android.chrome"));
        assert_eq!(packages.len(), 7);
        assert!(packages.iter().all(|package| !is_excluded(package)));
        assert!(packages.contains(&"com.microsoft.emmx"));
        assert!(packages.contains(&"com.android.browser"));
    }

    #[test]
    fn prefers_chrome_even_when_it_is_not_the_first_resolver() {
        let candidates = [
            NPGO_PACKAGE,
            "com.example.reader",
            "com.android.chrome",
            "org.mozilla.firefox",
        ];
        assert_eq!(
            browser_target(&candidates, None),
            BrowserTarget::Package("com.android.chrome")
        );
    }

    #[test]
    fn excludes_self_and_apprewrite_from_priority_and_fallback() {
        let candidates = [
            SELF_PACKAGE,
            NPGO_PACKAGE,
            "com.brave.browser",
            "com.example.reader",
        ];
        assert_eq!(
            browser_target(&candidates, Some(NPGO_PACKAGE)),
            BrowserTarget::Package("com.brave.browser")
        );
    }

    #[test]
    fn falls_back_through_the_documented_browser_list() {
        for browser in BROWSER_PRIORITY {
            let candidates = [NPGO_PACKAGE, browser, "com.example.reader"];
            assert_eq!(
                browser_target(&candidates, None),
                BrowserTarget::Package(browser)
            );
        }
    }

    #[test]
    fn prefers_default_resolver_among_unknown_browsers() {
        let candidates = [
            "com.example.first",
            "com.apprewrite.npgo",
            "com.example.second",
        ];
        assert_eq!(
            browser_target(&candidates, Some("com.example.second")),
            BrowserTarget::Package("com.example.second")
        );
    }

    #[test]
    fn ignores_default_when_excluded_or_not_a_resolver() {
        let candidates = ["com.example.first", "com.example.second"];
        assert_eq!(
            browser_target(&candidates, Some(NPGO_PACKAGE)),
            BrowserTarget::Package("com.example.first")
        );
        assert_eq!(
            browser_target(&candidates, Some(SELF_PACKAGE)),
            BrowserTarget::Package("com.example.first")
        );
        assert_eq!(
            browser_target(&candidates, Some("com.example.absent")),
            BrowserTarget::Package("com.example.first")
        );
        assert_eq!(
            browser_target(&candidates, None),
            BrowserTarget::Package("com.example.first")
        );
    }

    #[test]
    fn no_browser_when_only_self_or_apprewrite_are_resolvers() {
        assert_eq!(
            browser_target(&[SELF_PACKAGE, NPGO_PACKAGE], None),
            BrowserTarget::Unavailable
        );
        assert_eq!(
            browser_target(&[SELF_PACKAGE, NPGO_PACKAGE], Some(NPGO_PACKAGE)),
            BrowserTarget::Unavailable
        );
        assert_eq!(
            browser_target(&[NPGO_PACKAGE], Some(SELF_PACKAGE)),
            BrowserTarget::Unavailable
        );
    }

    #[test]
    fn chooser_or_error_path_is_unavailable_when_nothing_can_be_selected() {
        // No eligible resolver: Android can still try explicit packages,
        // but must not offer a chooser that could re-select NPGo.
        assert_eq!(browser_target(&[], None), BrowserTarget::Unavailable);
        assert_eq!(NO_BROWSER_MESSAGE, "No browser available");
    }
}
