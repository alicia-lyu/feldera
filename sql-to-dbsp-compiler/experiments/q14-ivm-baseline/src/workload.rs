//! The driver's inputs: dbgen's base files, loaded in transactions of a
//! bounded size, and the refreshes, read into memory before any of them runs.
//!
//! RF1 inserts the orders of `orders.tbl.uN` and their line items, of
//! `lineitem.tbl.uN`. RF2 deletes the orders that `delete.N` names, with every line
//! item of theirs. Of the views, only V9 reads Orders; the base circuit holds it for
//! every view set.
//!
//! TPC-H's refreshes leave the other tables alone. A refresh may also replace rows of
//! Supplier, Part and Partsupp (`Upserts`), in the same transaction or on its own;
//! `update_tables.py` writes such files.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::data::{
    delete_order_key, Change, Line, Nation, Order, Part, Partsupp, Region, Supplier,
};

/// dbgen's base files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseFiles {
    pub region: PathBuf,
    pub nation: PathBuf,
    pub supplier: PathBuf,
    pub part: PathBuf,
    pub partsupp: PathBuf,
    pub orders: PathBuf,
    pub lineitem: PathBuf,
}

/// Loads the base files in transactions of at most `batch` rows: the suppliers,
/// the parts, the Partsupp rows, the orders, then the line items. The first transaction also
/// holds all of Region and Nation, whatever `batch` is, since `Pipeline::transact`
/// refuses them in a later one. MI_P needs no owner for a row,
/// so a transaction may cut anywhere. Returns the number of rows.
pub fn load(
    files: &BaseFiles,
    batch: usize,
    transact: impl FnMut(Change) -> Result<()>,
) -> Result<usize> {
    if batch == 0 {
        bail!("the load batch must be positive");
    }
    let mut loader = Loader {
        batch,
        pending: Change {
            regions: inserted(rows(&files.region, Region::from_tbl)?),
            nations: inserted(rows(&files.nation, Nation::from_tbl)?),
            ..Change::default()
        },
        rows: 0,
        transact,
    };
    loader.rows = loader.pending.len();
    loader.file(&files.supplier, Supplier::from_tbl, |change| {
        &mut change.suppliers
    })?;
    loader.file(&files.part, Part::from_tbl, |change| &mut change.parts)?;
    loader.file(&files.partsupp, Partsupp::from_tbl, |change| {
        &mut change.partsupps
    })?;
    loader.file(&files.orders, Order::from_tbl, |change| &mut change.orders)?;
    loader.file(&files.lineitem, Line::from_tbl, |change| &mut change.lines)?;
    loader.flush()?;
    Ok(loader.rows)
}

fn inserted<T>(rows: Vec<T>) -> Vec<(T, bool)> {
    rows.into_iter().map(|row| (row, true)).collect()
}

struct Loader<F> {
    batch: usize,
    pending: Change,
    rows: usize,
    transact: F,
}

impl<F: FnMut(Change) -> Result<()>> Loader<F> {
    fn file<T>(
        &mut self,
        path: &Path,
        parse: impl Fn(&str) -> Result<T>,
        rows_of: impl Fn(&mut Change) -> &mut Vec<(T, bool)>,
    ) -> Result<()> {
        for_each_row(path, parse, |row| {
            rows_of(&mut self.pending).push((row, true));
            self.rows += 1;
            if self.pending.len() >= self.batch {
                self.flush()?;
            }
            Ok(())
        })
    }

    fn flush(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        (self.transact)(std::mem::take(&mut self.pending))
    }
}

/// Calls `visit` on each row of a dbgen file, in file order.
fn for_each_row<T>(
    path: &Path,
    parse: impl Fn(&str) -> Result<T>,
    mut visit: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    for (number, text) in BufReader::new(file).lines().enumerate() {
        let row = parse(&text?).with_context(|| format!("{}:{}", path.display(), number + 1))?;
        visit(row)?;
    }
    Ok(())
}

fn rows<T>(path: &Path, parse: impl Fn(&str) -> Result<T>) -> Result<Vec<T>> {
    let mut rows = Vec::new();
    for_each_row(path, parse, |row| {
        rows.push(row);
        Ok(())
    })?;
    Ok(rows)
}

/// One item of a refresh list, a JSON array in execution order. RF1 and RF2 have
/// the format of the Q3 experiment's lists, so that one `prepare_inputs.py` output
/// serves both; a Q3 list that cuts refreshes into transactions is refused. The
/// files of the other tables have dbgen's formats.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshItem {
    rf1_orders: Option<PathBuf>,
    rf1_lines: Option<PathBuf>,
    rf2: Option<PathBuf>,
    suppliers: Option<PathBuf>,
    parts: Option<PathBuf>,
    partsupps: Option<PathBuf>,
}

impl RefreshItem {
    /// Reads the files the item names, relative to `directory`.
    fn read(self, directory: &Path) -> Result<Refresh> {
        let orders = match (self.rf1_orders, self.rf1_lines, self.rf2) {
            (Some(orders), Some(lines), None) => Some(OrderRefresh::Rf1(
                rows(&directory.join(orders), Order::from_tbl)?,
                rows(&directory.join(lines), Line::from_tbl)?,
            )),
            (None, None, Some(keys)) => Some(OrderRefresh::Rf2(
                rows(&directory.join(keys), delete_order_key)?
                    .into_iter()
                    .collect(),
            )),
            (None, None, None) => None,
            _ => bail!("needs either rf1_orders and rf1_lines, or rf2"),
        };
        if orders.is_none()
            && self.suppliers.is_none()
            && self.parts.is_none()
            && self.partsupps.is_none()
        {
            bail!("names no file");
        }
        Ok(Refresh {
            orders,
            upserts: Upserts {
                suppliers: optional_rows(directory, self.suppliers, Supplier::from_tbl)?,
                parts: optional_rows(directory, self.parts, Part::from_tbl)?,
                partsupps: optional_rows(directory, self.partsupps, Partsupp::from_tbl)?,
            },
        })
    }
}

/// The rows of `file` in `directory`; none if there is no file.
fn optional_rows<T>(
    directory: &Path,
    file: Option<PathBuf>,
    parse: impl Fn(&str) -> Result<T>,
) -> Result<Vec<T>> {
    file.map_or(Ok(Vec::new()), |file| rows(&directory.join(file), parse))
}

/// A refresh, one transaction, read into memory so that running it reads no file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refresh {
    /// TPC-H's part of the refresh; `None` if it changes no order.
    pub orders: Option<OrderRefresh>,
    pub upserts: Upserts,
}

/// One of TPC-H's two refresh functions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OrderRefresh {
    /// RF1: the orders to insert, and their line items.
    Rf1(Vec<Order>, Vec<Line>),
    /// RF2: the keys of the orders to delete, with their line items. The rows are
    /// found when the refresh runs, in the base tables' state at that time.
    Rf2(BTreeSet<i64>),
}

/// Whole rows of the tables that TPC-H's refreshes leave alone. Each replaces the
/// row with its primary key, or is new.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Upserts {
    pub suppliers: Vec<Supplier>,
    pub parts: Vec<Part>,
    pub partsupps: Vec<Partsupp>,
}

impl Upserts {
    /// The upserts as a change, which leaves the other tables alone.
    pub fn into_change(self) -> Change {
        Change {
            suppliers: inserted(self.suppliers),
            parts: inserted(self.parts),
            partsupps: inserted(self.partsupps),
            ..Change::default()
        }
    }
}

impl Refresh {
    /// The refresh function's name, whether or not upserts go with it; `update` for
    /// upserts alone.
    pub fn phase(&self) -> &'static str {
        match self.orders {
            Some(OrderRefresh::Rf1(..)) => "rf1",
            Some(OrderRefresh::Rf2(_)) => "rf2",
            None => "update",
        }
    }
}

/// Reads the refresh list at `path` and every file it names. Relative paths
/// resolve against the list's directory.
pub fn read_refreshes(path: &Path) -> Result<Vec<Refresh>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let items: Vec<RefreshItem> = serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("reading the refresh list {}", path.display()))?;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    items
        .into_iter()
        .enumerate()
        .map(|(number, item)| {
            item.read(directory)
                .with_context(|| format!("refresh {}", number + 1))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: &str = "1|r|x|\n2|r|x|\n";
    const NATION: &str = "1|n|1|x|\n2|n|2|x|\n";
    const SUPPLIER: &str = "10|n|a|1|p|1.00|x|\n";
    const PART: &str = "1|n|m|b|TYPE A|1|c|1.00|x|\n2|n|m|b|TYPE B|1|c|1.00|x|\n";
    const PARTSUPP: &str = "1|10|5|1.00|x|\n2|10|5|1.00|x|\n";

    fn order(key: i64) -> String {
        format!("{key}|1|O|1.00|1996-01-01|2-HIGH|clerk|0|c|\n")
    }

    fn line(order: i64, number: i32, part: i64) -> String {
        format!("{order}|{part}|10|{number}|1|10.00|0.05|0.01|N|O|1996-01-02|d|d|i|m|c|\n")
    }

    fn write(directory: &Path, name: &str, text: &str) -> PathBuf {
        let path = directory.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn base_files(directory: &Path) -> BaseFiles {
        let lines: String = (1..=3).map(|order| line(order, 1, order % 2 + 1)).collect();
        BaseFiles {
            region: write(directory, "region.tbl", REGION),
            nation: write(directory, "nation.tbl", NATION),
            supplier: write(directory, "supplier.tbl", SUPPLIER),
            part: write(directory, "part.tbl", PART),
            partsupp: write(directory, "partsupp.tbl", PARTSUPP),
            orders: write(directory, "orders.tbl", &(order(1) + &order(2))),
            lineitem: write(directory, "lineitem.tbl", &lines),
        }
    }

    #[test]
    fn loading_cuts_every_file_into_bounded_transactions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut transactions = Vec::new();
        let rows = load(&base_files(directory.path()), 3, |change| {
            transactions.push(change);
            Ok(())
        })?;
        assert_eq!(rows, 14);
        assert_eq!(
            transactions.iter().map(Change::len).collect::<Vec<_>>(),
            [5, 3, 3, 3]
        );
        // The first transaction holds all of Region and Nation, past the bound, and
        // the supplier; the second the parts and a Partsupp row; the third another, and
        // the orders.
        assert_eq!(transactions[0].regions.len(), 2);
        assert_eq!(transactions[0].nations.len(), 2);
        assert_eq!(transactions[0].suppliers.len(), 1);
        assert_eq!(transactions[1].parts.len(), 2);
        assert_eq!(transactions[1].partsupps.len(), 1);
        assert_eq!(transactions[2].orders.len(), 2);
        assert_eq!(transactions[3].lines.len(), 3);
        assert!(load(&base_files(directory.path()), 0, |_| Ok(())).is_err());
        Ok(())
    }

    #[test]
    fn loading_names_the_bad_row() {
        let directory = tempfile::tempdir().unwrap();
        let files = base_files(directory.path());
        write(
            directory.path(),
            "partsupp.tbl",
            "1|10|5|1.00|x|\n1|20|five|1.00|x|\n",
        );
        let error = load(&files, 10, |_| Ok(())).unwrap_err();
        assert!(format!("{error:#}").contains("partsupp.tbl:2"), "{error:#}");
    }

    #[test]
    fn a_refresh_list_reads_rf1_and_rf2_relative_to_itself() -> Result<()> {
        let directory = tempfile::tempdir()?;
        write(directory.path(), "orders.tbl.u1", &order(9));
        write(directory.path(), "lineitem.tbl.u1", &line(9, 1, 1));
        write(directory.path(), "delete.1", "1|\n3|\n1|\n");
        let list = write(
            directory.path(),
            "list.json",
            r#"[{"rf1_orders": "orders.tbl.u1", "rf1_lines": "lineitem.tbl.u1"},
                {"rf2": "delete.1"}]"#,
        );
        let refreshes = read_refreshes(&list)?;
        assert_eq!(refreshes.len(), 2);
        assert!(matches!(
            &refreshes[0].orders,
            Some(OrderRefresh::Rf1(orders, lines)) if orders.len() == 1 && lines.len() == 1
        ));
        assert_eq!(refreshes[1].orders, Some(OrderRefresh::Rf2([1, 3].into())));
        for refresh in &refreshes {
            assert_eq!(refresh.upserts, Upserts::default());
        }
        Ok(())
    }

    #[test]
    fn a_refresh_takes_upserts_beside_the_orders_or_alone() -> Result<()> {
        let directory = tempfile::tempdir()?;
        write(directory.path(), "delete.1", "1|\n");
        write(directory.path(), "suppliers.1", SUPPLIER);
        write(directory.path(), "parts.1", PART);
        write(directory.path(), "partsupps.1", PARTSUPP);
        let list = write(
            directory.path(),
            "list.json",
            r#"[{"rf2": "delete.1", "suppliers": "suppliers.1", "parts": "parts.1",
                 "partsupps": "partsupps.1"},
                {"parts": "parts.1"}]"#,
        );
        let refreshes = read_refreshes(&list)?;
        assert_eq!(
            refreshes.iter().map(Refresh::phase).collect::<Vec<_>>(),
            ["rf2", "update"]
        );
        let changes: Vec<_> = refreshes
            .into_iter()
            .map(|refresh| refresh.upserts.into_change())
            .collect();
        assert_eq!(changes[0].suppliers.len(), 1);
        assert_eq!(changes[0].parts.len(), 2);
        assert_eq!(changes[0].partsupps.len(), 2);
        assert_eq!(changes[0].len(), 5);
        assert_eq!(changes[1].parts, changes[0].parts);
        assert_eq!(changes[1].len(), 2);
        assert!(changes[1].parts.iter().all(|(_, insert)| *insert));
        Ok(())
    }

    #[test]
    fn a_refresh_list_refuses_what_q14_cannot_run() -> Result<()> {
        let directory = tempfile::tempdir()?;
        write(directory.path(), "delete.1", "1|\n");
        write(directory.path(), "orders.tbl.u1", &order(9));
        write(directory.path(), "lineitem.tbl.u1", &line(9, 1, 1));
        for (name, text) in [
            ("neither.json", r#"[{}]"#),
            (
                "both.json",
                r#"[{"rf1_orders": "orders.tbl.u1", "rf1_lines": "lineitem.tbl.u1", "rf2": "delete.1"}]"#,
            ),
            ("no-orders.json", r#"[{"rf1_lines": "lineitem.tbl.u1"}]"#),
            ("no-lines.json", r#"[{"rf1_orders": "orders.tbl.u1"}]"#),
            (
                "cut.json",
                r#"[{"rf2": "delete.1", "transaction_orders": [1]}]"#,
            ),
            ("missing.json", r#"[{"rf2": "delete.2"}]"#),
            (
                "missing-part.json",
                r#"[{"rf2": "delete.1", "parts": "parts.2"}]"#,
            ),
            (
                "wrong-table.json",
                r#"[{"rf2": "delete.1", "parts": "orders.tbl.u1", "suppliers": "delete.1"}]"#,
            ),
        ] {
            let list = write(directory.path(), name, text);
            assert!(read_refreshes(&list).is_err(), "{name}");
        }
        Ok(())
    }
}
