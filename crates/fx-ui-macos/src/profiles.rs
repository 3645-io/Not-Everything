//! The Exclude tab's Add a Profile menu: Not-Everything's own short lists
//! of patterns, one click each, for what usually clutters a search.
//! Seven, as the Settings board draws them: JavaScript, Python, Rust,
//! Xcode, Version control, NAS (the Synology and QNAP clutter folders) and
//! Caches. A profile adds its patterns to the list, skipping any already
//! there; a check mark shows a profile whose patterns are all in the list.
//! Every pattern is valid by the syntax of [`crate::pattern_text`].

#![forbid(unsafe_code)]

/// A profile: a name and its patterns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The name in the menu.
    pub name: &'static str,
    /// The patterns it adds, in order.
    pub patterns: &'static [&'static str],
}

impl Profile {
    /// The patterns as the menu hints them: names without the trailing
    /// `/`, comma separated ("node_modules, .next, .turbo").
    pub fn hint(&self) -> String {
        self.patterns
            .iter()
            .map(|p| p.strip_suffix('/').unwrap_or(p))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Whether every pattern of the profile is in `list`.
    pub fn is_added(&self, list: &[String]) -> bool {
        self.patterns.iter().all(|p| list.iter().any(|q| q == p))
    }

    /// `list` with this profile's patterns that were missing added at the
    /// end.
    pub fn added_to(&self, list: &[String]) -> Vec<String> {
        let mut next = list.to_vec();
        for p in self.patterns {
            if !next.iter().any(|q| q == p) {
                next.push((*p).to_owned());
            }
        }
        next
    }
}

/// The seven profiles, in the menu's order.
pub const PROFILES: [Profile; 7] = [
    Profile {
        name: "JavaScript",
        patterns: &["node_modules/", ".next/", ".turbo/", ".parcel-cache/"],
    },
    Profile {
        name: "Python",
        patterns: &["__pycache__/", ".venv/", ".pytest_cache/", ".mypy_cache/"],
    },
    Profile {
        name: "Rust",
        patterns: &["target/"],
    },
    Profile {
        name: "Xcode",
        patterns: &["DerivedData/", "xcuserdata/", ".build/"],
    },
    Profile {
        name: "Version control",
        patterns: &[".git/", ".svn/", ".hg/"],
    },
    Profile {
        name: "NAS",
        patterns: &["@eaDir/", "#recycle/", "@Recycle/", ".snapshot/"],
    },
    Profile {
        name: "Caches",
        patterns: &["Caches/", ".cache/"],
    },
];
