//! The view set of this build (user decision of 2026-12-14).
//!
//! The program maintains a chosen subset of `q3.sql`'s views, fixed when it is built and the same
//! in both modes, so that one view's cost is the full set against the set without it. The Cargo
//! features `view-v3`, `view-v12`, `view-v4`, `view-v10`, `view-v5`, `view-v18`, `view-v7`, `view-v8`, `view-v22`, `view-v13` and `view-v21` (all on by
//! default) select
//! the set. Native's circuit is generated from the same subset (`generate.sh --views`, which records it as
//! `q3_view_circuit::VIEWS`), and the reconstructed circuit and the COL scan are built from the
//! same features, so a build whose parts disagree does not compile. Everything else, from the
//! reference checks to the transcripts and the report, follows [`built`].
//!
//! A further view is one more entry here, in `Cargo.toml`, in `q3.sql`, and in the circuit and
//! scan crates ([`merged_index_col::col_views::ColView`], `q3-trie-view-circuit`).

use std::collections::BTreeMap;

use super::Reference;

#[cfg(not(any(
    feature = "view-v3",
    feature = "view-v12",
    feature = "view-v4",
    feature = "view-v10",
    feature = "view-v5",
    feature = "view-v18",
    feature = "view-v7",
    feature = "view-v8",
    feature = "view-v22",
    feature = "view-v13",
    feature = "view-v21"
)))]
compile_error!(
    "the program maintains at least one view: enable `view-v3`, `view-v12`, `view-v4`, `view-v10`, \
     `view-v5`, `view-v18`, `view-v7`, `view-v8`, `view-v22`, `view-v13` or `view-v21`"
);

/// A view of `q3.sql`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum View {
    V3,
    V12,
    V4,
    V10,
    V5,
    V18,
    V7,
    V8,
    V22,
    V13,
    V21,
}

impl View {
    /// Every view, in the order of `q3.sql`, which is the order of the report and the
    /// transcripts.
    pub(crate) const ALL: [View; 11] = [
        View::V3,
        View::V12,
        View::V4,
        View::V10,
        View::V5,
        View::V18,
        View::V7,
        View::V8,
        View::V22,
        View::V13,
        View::V21,
    ];

    /// The view's name in `q3.sql` and in the catalog.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            View::V3 => "V3",
            View::V12 => "V12",
            View::V4 => "V4",
            View::V10 => "V10",
            View::V5 => "V5",
            View::V18 => "V18",
            View::V7 => "V7",
            View::V8 => "V8",
            View::V22 => "V22",
            View::V13 => "V13",
            View::V21 => "V21",
        }
    }

    /// Whether this build maintains the view (its Cargo feature is on).
    pub(crate) const fn is_built(self) -> bool {
        match self {
            View::V3 => cfg!(feature = "view-v3"),
            View::V12 => cfg!(feature = "view-v12"),
            View::V4 => cfg!(feature = "view-v4"),
            View::V10 => cfg!(feature = "view-v10"),
            View::V5 => cfg!(feature = "view-v5"),
            View::V18 => cfg!(feature = "view-v18"),
            View::V7 => cfg!(feature = "view-v7"),
            View::V8 => cfg!(feature = "view-v8"),
            View::V22 => cfg!(feature = "view-v22"),
            View::V13 => cfg!(feature = "view-v13"),
            View::V21 => cfg!(feature = "view-v21"),
        }
    }
}

/// The views of this build, in `q3.sql`'s order.
pub(crate) fn built() -> impl Iterator<Item = View> + Clone {
    View::ALL.into_iter().filter(|view| view.is_built())
}

/// The names of the views of this build, in `q3.sql`'s order: the catalog's output views.
pub(crate) fn names() -> Vec<&'static str> {
    built().map(View::name).collect()
}

/// `evaluate(reference)` if this build maintains `view`, else an empty map: the independent full
/// join of a view that is not built is not computed, and no check reads it.
pub(crate) fn evaluate_built<Row>(
    view: View,
    reference: &Reference,
    evaluate: fn(&Reference) -> BTreeMap<Row, i64>,
) -> BTreeMap<Row, i64> {
    if view.is_built() {
        evaluate(reference)
    } else {
        BTreeMap::new()
    }
}

/// Whether two strings are equal; `==` on `str` is not a `const fn`.
#[cfg(any(test, not(feature = "merged-index")))]
const fn same_name(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut position = 0;
    while position < left.len() {
        if left[position] != right[position] {
            return false;
        }
        position += 1;
    }
    true
}

/// Whether `names` is exactly the set of views of this build, in any order and without
/// repeats. A `const fn`, so that the native build refuses to compile against a generated
/// circuit of another set.
#[cfg(any(test, not(feature = "merged-index")))]
pub(crate) const fn names_are_the_built_set(names: &[&str]) -> bool {
    let mut count_built = 0;
    let mut position = 0;
    while position < View::ALL.len() {
        let view = View::ALL[position];
        let mut listed = false;
        let mut candidate = 0;
        while candidate < names.len() {
            if same_name(names[candidate], view.name()) {
                listed = true;
            }
            candidate += 1;
        }
        if listed != view.is_built() {
            return false;
        }
        if view.is_built() {
            count_built += 1;
        }
        position += 1;
    }
    // A name outside `ALL`, or a repeated one, makes the counts differ.
    names.len() == count_built
}

// The native build links the circuit that `generate.sh` wrote. It records its views as
// `q3_view_circuit::VIEWS`; a stale circuit of another set fails here, not in a measurement.
#[cfg(not(feature = "merged-index"))]
const _: () = assert!(
    names_are_the_built_set(q3_view_circuit::VIEWS),
    "q3-view-circuit was generated for another view set than this build's features: rerun \
     `generate.sh --views LIST` with the list of the enabled `view-*` features"
);

// The reconstructed build gets its set from the same features, forwarded to the circuit and the
// scan; a broken forwarding fails here.
#[cfg(feature = "merged-index")]
const _: () = {
    let mut position = 0;
    while position < View::ALL.len() {
        let view = View::ALL[position];
        assert!(
            view.is_built() == q3_trie_view_circuit::VIEWS.contains_name(view.name()),
            "the `view-*` features of col-ivm and of q3-trie-view-circuit differ"
        );
        position += 1;
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q3_sql_defines_exactly_the_views_of_the_enum() {
        // `views.py` reads the same file to filter it, so its names are the canonical list.
        let sql = include_str!("../q3.sql");
        let defined: Vec<&str> = sql
            .lines()
            .filter_map(|line| line.strip_prefix("CREATE MATERIALIZED VIEW "))
            .filter_map(|rest| rest.split_whitespace().next())
            .collect();
        let listed: Vec<&str> = View::ALL.into_iter().map(View::name).collect();
        assert_eq!(defined, listed);
    }

    #[test]
    fn the_built_set_is_the_enabled_features_in_file_order() {
        let enabled: Vec<&str> = [
            (cfg!(feature = "view-v3"), "V3"),
            (cfg!(feature = "view-v12"), "V12"),
            (cfg!(feature = "view-v4"), "V4"),
            (cfg!(feature = "view-v10"), "V10"),
            (cfg!(feature = "view-v5"), "V5"),
            (cfg!(feature = "view-v18"), "V18"),
            (cfg!(feature = "view-v7"), "V7"),
            (cfg!(feature = "view-v8"), "V8"),
            (cfg!(feature = "view-v22"), "V22"),
            (cfg!(feature = "view-v13"), "V13"),
            (cfg!(feature = "view-v21"), "V21"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
        assert_eq!(names(), enabled);
        assert!(!names().is_empty());
    }

    #[test]
    fn a_generated_set_matches_only_the_built_set() {
        let built = names();
        assert!(names_are_the_built_set(&built));
        // The order of the list does not matter.
        let reversed: Vec<&str> = built.iter().rev().copied().collect();
        assert!(names_are_the_built_set(&reversed));
        // A missing view, an extra one, an unknown one, and a repeated one do.
        for view in View::ALL {
            let other: Vec<&str> = if view.is_built() {
                built
                    .iter()
                    .copied()
                    .filter(|name| *name != view.name())
                    .collect()
            } else {
                built.iter().copied().chain([view.name()]).collect()
            };
            assert!(!names_are_the_built_set(&other), "{other:?}");
        }
        assert!(!names_are_the_built_set(&[]));
        assert!(!names_are_the_built_set(&["V3", "V12", "V4", "V10", "V99"]));
        let repeated: Vec<&str> = built.iter().copied().chain(built.iter().copied()).collect();
        assert!(!names_are_the_built_set(&repeated));
    }

    #[test]
    fn a_view_outside_the_set_is_not_evaluated() {
        fn must_not_run(_: &Reference) -> BTreeMap<crate::Q4Row, i64> {
            panic!("evaluated a view outside the set");
        }
        for view in View::ALL.into_iter().filter(|view| !view.is_built()) {
            assert!(evaluate_built(view, &Reference::default(), must_not_run).is_empty());
        }
        // A view of the set is evaluated.
        let evaluated = BTreeMap::from([(1, 1)]);
        assert_eq!(
            evaluate_built(
                View::ALL.into_iter().find(|view| view.is_built()).unwrap(),
                &Reference::default(),
                |_| BTreeMap::from([(1, 1)])
            ),
            evaluated
        );
    }

    /// The compile-time check, repeated at run time for its failure message's sake: the native
    /// circuit that `generate.sh` wrote maintains this build's views.
    #[cfg(not(feature = "merged-index"))]
    #[test]
    fn the_generated_circuit_records_this_builds_views() {
        assert!(names_are_the_built_set(q3_view_circuit::VIEWS));
    }

    #[test]
    fn an_image_of_another_view_set_is_refused() {
        let wanted = crate::ImageSettings::of(&crate::Config::default());
        assert_eq!(wanted.views, names());
        wanted.check_against(&wanted).unwrap();
        let other_sets: [Vec<String>; 3] = [
            wanted.views.iter().skip(1).cloned().collect(),
            wanted
                .views
                .iter()
                .cloned()
                .chain(["V99".to_owned()])
                .collect(),
            vec!["V99".to_owned()],
        ];
        for views in other_sets {
            let image = crate::ImageSettings {
                views,
                ..wanted.clone()
            };
            let error = image.check_against(&wanted).unwrap_err().to_string();
            assert!(error.contains("the image holds the views"), "{error}");
        }
        // Another setting of the same views is refused too, with the general message.
        let image = crate::ImageSettings {
            workers: wanted.workers + 1,
            ..wanted.clone()
        };
        let error = image.check_against(&wanted).unwrap_err().to_string();
        assert!(error.contains("the image was written with"), "{error}");
    }
}
