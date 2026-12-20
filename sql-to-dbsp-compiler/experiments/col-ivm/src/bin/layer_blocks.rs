//! Bytes of every layer file in a storage directory, by block type and level.
//!
//! Usage: `layer_blocks STORAGE_DIR`
//!
//! Prints one JSON line per run file (`w<worker>-<uuid>.feldera`) directly in `STORAGE_DIR`, in
//! name order:
//! `{"file": name, "size": bytes, "blocks": BlockBytes}`, where `blocks` is
//! `dbsp::storage::file::block_stats::layer_file_block_bytes` (data and index blocks per level,
//! with their rows; the filter; the trailer; unreferenced bytes). It reads the files and writes
//! nothing. `image_space.py` attributes the lines to the traces of an image's checkpoint.
//!
//! The tests also pin the serialized size of one item of each native trace of the view circuit
//! (`archived_items_have_the_sizes_the_space_model_uses`), the bytes per row that
//! MEASUREMENT.md's disk-space model multiplies by the rows.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use dbsp::storage::file::block_stats::layer_file_block_bytes;
use serde_json::json;

/// Whether `name` is a run file, `w<worker>-<uuid>.feldera`; the checkpoint catalog
/// (`checkpoints.feldera`) is not a layer file.
fn is_run_file(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".feldera") else {
        return false;
    };
    let Some((worker, rest)) = stem.split_once('-') else {
        return false;
    };
    worker.len() > 1
        && worker.starts_with('w')
        && worker[1..].bytes().all(|b| b.is_ascii_digit())
        && !rest.is_empty()
}

fn layer_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory).with_context(|| format!("read {}", directory.display()))? {
        let path = entry?.path();
        let is_run = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_run_file);
        if path.is_file() && is_run {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, directory] = args.as_slice() else {
        bail!("usage: layer_blocks STORAGE_DIR");
    };
    for path in layer_files(Path::new(directory))? {
        let size = path.metadata()?.len();
        let blocks = layer_file_block_bytes(&path)
            .with_context(|| format!("read the blocks of {}", path.display()))?;
        ensure!(
            blocks.total() == size,
            "{}: block bytes sum to {} but the file has {size} bytes",
            path.display(),
            blocks.total()
        );
        let name = path.file_name().unwrap().to_string_lossy();
        println!("{}", json!({"file": name, "size": size, "blocks": blocks}));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use dbsp::storage::file::to_bytes;
    use dbsp::trace::DbspSerializer;
    use dbsp::utils::{Tup0, Tup1, Tup2, Tup3, Tup4, Tup5, Tup6};
    use feldera_sqllib::{Date, SqlDecimal, SqlString};

    use super::is_run_file;

    /// Bytes of `item` as DBSP serializes it into a layer file.
    fn serialized<T>(item: &T) -> usize
    where
        T: for<'a> rkyv::Serialize<DbspSerializer<'a>>,
    {
        to_bytes(item).unwrap().len()
    }

    fn string(length: usize) -> SqlString {
        SqlString::from("x".repeat(length).as_str())
    }

    /// One item of each native trace of the view circuit (`q3-view-circuit/src/lib.rs`), as the
    /// key level stores it (`(key, ())`) and the value level (`(value, weight)`), with strings
    /// of the dbgen average lengths. A string of up to 15 bytes is stored inline, so these
    /// sizes hold for every dbgen value of those columns. In the version 28 image the measured
    /// value levels average 64.5, 40.4, 32.3, 24.2, 32.3, 24.2 and 8.0 bytes per row: these
    /// sizes plus block padding (MEASUREMENT.md, "Disk space at version 28").
    #[test]
    fn archived_items_have_the_sizes_the_space_model_uses() {
        let weight: i64 = 1;
        let date = Date::from_days(9000);
        let price = SqlDecimal::<15, 2>::default();
        let discount = SqlDecimal::<4, 2>::default();
        // Keys: an order key, as every trace keyed by one column stores it.
        assert_eq!(serialized(&(Tup1::new(7i64), ())), 8);
        // `Lineitem` by `l_orderkey`, `V3`'s columns: the two decimals are 16 bytes each,
        // aligned to 16.
        assert_eq!(
            serialized(&(Tup4::new(3i32, price, discount, date), weight)),
            64
        );
        // `J`, `Orders ⋈ Customer` by `o_orderkey`: `(c_custkey, c_mktsegment, o_orderdate,
        // o_shippriority)`.
        assert_eq!(
            serialized(&(Tup4::new(7i64, string(9), date, 0i32), weight)),
            40
        );
        // `s10`, `Orders` by `o_orderkey`: `(o_orderpriority, o_orderdate)`.
        assert_eq!(serialized(&(Tup2::new(string(8), date), weight)), 32);
        // `Orders` by `o_custkey`: `(o_orderkey, o_orderdate, o_shippriority)`.
        assert_eq!(serialized(&(Tup3::new(7i64, date, 0i32), weight)), 24);
        // σ(`Lineitem`) by `l_orderkey`: `(l_linenumber, l_receiptdate, l_shipmode)`.
        assert_eq!(serialized(&(Tup3::new(3i32, date, string(4)), weight)), 32);
        // `Customer` by `c_custkey`: `(c_mktsegment)`.
        assert_eq!(serialized(&(Tup1::new(string(9)), weight)), 24);
        // `D`, the orders with a late line: a unit value and its weight.
        assert_eq!(serialized(&(Tup0::new(), weight)), 8);
        // The aggregate's input integral: a key-only row whose weight is the late-line count.
        assert_eq!(serialized(&(Tup1::new(7i64), weight)), 16);

        // `V10`'s traces (version 29), in the order of the plan. Its strings are the dbgen
        // averages: `c_name` 18 bytes, `c_address` 25, `c_phone` 15, `c_comment` 73, `n_name` 8;
        // a string over 15 bytes is stored out of line, so those sizes depend on the length.
        //
        // σ(`Lineitem`) by `l_orderkey`: `(l_linenumber, l_extendedprice, l_discount)`.
        assert_eq!(serialized(&(Tup3::new(3i32, price, discount), weight)), 64);
        // `Nation` by `n_nationkey`: `(n_name)`.
        assert_eq!(serialized(&(Tup1::new(string(8)), weight)), 24);
        // `Customer` by `c_nationkey`, read only by the delta term of Nation, so excluded from the
        // size comparisons: `(c_custkey, c_name, c_address, c_phone, c_acctbal, c_comment)`.
        assert_eq!(
            serialized(&(
                Tup6::new(7i64, string(18), string(25), string(15), price, string(73)),
                weight
            )),
            240
        );
        // `LO = σ(L) ⋈ O` by `o_custkey`: `(l_linenumber, l_extendedprice, l_discount,
        // o_orderkey, o_orderdate)`.
        assert_eq!(
            serialized(&(Tup5::new(3i32, price, discount, 7i64, date), weight)),
            64
        );
        // `NC = N ⋈ C` by `c_custkey`: `(c_name, c_address, c_phone, c_acctbal, c_comment,
        // n_name)`.
        assert_eq!(
            serialized(&(
                Tup6::new(
                    string(18),
                    string(25),
                    string(15),
                    price,
                    string(73),
                    string(8)
                ),
                weight
            )),
            240
        );
    }

    #[test]
    fn only_run_files_are_layer_files() {
        assert!(is_run_file(
            "w0-01a25c6f-dbd8-7483-8fb5-a19b1b8e403a.feldera"
        ));
        assert!(is_run_file("w12-x.feldera"));
        assert!(!is_run_file("checkpoints.feldera"));
        assert!(!is_run_file("w-x.feldera"));
        assert!(!is_run_file("wx-y.feldera"));
        assert!(!is_run_file("w0-.feldera"));
        assert!(!is_run_file("w0-x.dat"));
    }
}
