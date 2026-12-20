//! The view set of this build.
//!
//! The program maintains a chosen subset of the views in `views/`, fixed when
//! it is built and the same in both modes, so that one view's cost is the full
//! set against the set without it (user decision of 2026-12-14). The Cargo
//! features `view-v2` and its siblings, all on by default, select the set. The
//! native circuit is generated for the same set (`generate.sh --views`), and the
//! reconstructed circuit takes the same features; `Pipeline::new` refuses a
//! view circuit that holds another set. The checks, the transcripts, and the
//! report follow [`built`].
//!
//! A further view is one more entry here, in `Cargo.toml`, in `views/`, and in
//! `merged_index_p::mip_views::MipView` with its circuit.

#[cfg(not(any(
    feature = "view-v2",
    feature = "view-v9",
    feature = "view-v14",
    feature = "view-v16",
    feature = "view-v17",
    feature = "view-v19",
    feature = "view-v20"
)))]
compile_error!("the program maintains at least one view: enable `view-v14` or a sibling");

/// A view of `views/`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum View {
    V2,
    V9,
    V14,
    V16,
    V17,
    V19,
    V20,
}

impl View {
    /// Every view, in the order of the report and the transcripts.
    pub const ALL: [View; 7] = [
        View::V2,
        View::V9,
        View::V14,
        View::V16,
        View::V17,
        View::V19,
        View::V20,
    ];

    /// The view's name in SQL and in the catalog.
    pub const fn name(self) -> &'static str {
        match self {
            View::V2 => "V2",
            View::V9 => "V9",
            View::V14 => "V14",
            View::V16 => "V16",
            View::V17 => "V17",
            View::V19 => "V19",
            View::V20 => "V20",
        }
    }

    /// Whether this build maintains the view (its Cargo feature is on).
    pub const fn is_built(self) -> bool {
        match self {
            View::V2 => cfg!(feature = "view-v2"),
            View::V9 => cfg!(feature = "view-v9"),
            View::V14 => cfg!(feature = "view-v14"),
            View::V16 => cfg!(feature = "view-v16"),
            View::V17 => cfg!(feature = "view-v17"),
            View::V19 => cfg!(feature = "view-v19"),
            View::V20 => cfg!(feature = "view-v20"),
        }
    }
}

/// The views of this build.
pub fn built() -> impl Iterator<Item = View> {
    View::ALL.into_iter().filter(|view| view.is_built())
}

/// The names of the views of this build.
pub fn names() -> Vec<&'static str> {
    built().map(View::name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_view_has_its_sql_file() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("views");
        for view in View::ALL {
            let path = directory.join(format!("{}.sql", view.name()));
            let sql = std::fs::read_to_string(&path).unwrap();
            let definition = format!("CREATE MATERIALIZED VIEW {} AS", view.name());
            assert_eq!(sql.matches("CREATE ").count(), 1, "{}", path.display());
            assert!(sql.contains(&definition), "{}", path.display());
        }
    }
}
