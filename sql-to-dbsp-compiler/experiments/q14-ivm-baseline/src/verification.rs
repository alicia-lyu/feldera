//! Deterministic verification of both builds: a transcript of general-delta
//! transactions, each checked against the in-memory reference; `verify.sh`
//! compares the two builds' transcripts byte for byte. A proptest runs random
//! general changes against the reference.

use std::collections::BTreeMap;

use anyhow::Result;
use dbsp::circuit::CircuitConfig;
#[cfg(feature = "merged-index")]
use dbsp::trace::merged_index::Pass;
use proptest::prelude::*;
use serde_json::{json, Value};

use crate::data::{Change, Line, Nation, Order, Part, Partsupp, Reference, Region, Supplier};
use crate::pipeline::Pipeline;
use crate::views;

/// A part of Q19's first arm: `SM BOX` of the arm's largest size. Its name
/// follows its type, so a part that is retyped changes in V20 too.
fn part(key: i64, part_type: &str) -> Part {
    Part {
        key,
        name: format!("{part_type} {key}"),
        manufacturer: format!("Manufacturer#{key}"),
        brand: format!("Brand#{key}"),
        part_type: part_type.into(),
        size: 5,
        container: "SM BOX".into(),
    }
}

/// A part of `container` and `size`.
fn packed_part(key: i64, part_type: &str, container: &str, size: i32) -> Part {
    Part {
        size,
        container: container.into(),
        ..part(key, part_type)
    }
}

/// A part of `brand`; two parts of one brand and type are in one group of V16.
fn branded_part(key: i64, part_type: &str, brand: &str) -> Part {
    Part {
        brand: brand.into(),
        ..part(key, part_type)
    }
}

/// Regions 1 and 2, which the first transaction loads and nothing changes.
fn regions() -> Vec<(Region, bool)> {
    inserted([(1, "EUROPE"), (2, "ASIA")].map(|(key, name)| Region {
        key,
        name: name.into(),
        comment: "region".into(),
    }))
}

/// Nations 1 to 3, loaded with the regions. The region of nation 3 does not exist.
fn nations() -> Vec<(Nation, bool)> {
    let rows = [(1, "FRANCE", 1), (2, "CHINA", 2), (3, "ATLANTIS", 3)];
    inserted(rows.map(|(key, name, region_key)| Nation {
        key,
        name: name.into(),
        region_key,
        comment: "nation".into(),
    }))
}

/// A supplier of nation 1.
fn supplier(key: i64, comment: &str) -> Supplier {
    Supplier {
        key,
        name: format!("Supplier#{key}"),
        address: "address".into(),
        nation_key: 1,
        phone: "phone".into(),
        balance_cents: 100,
        comment: comment.into(),
    }
}

/// `supplier`, moved to another nation.
fn of_nation(supplier: Supplier, nation_key: i64) -> Supplier {
    Supplier {
        nation_key,
        ..supplier
    }
}

/// A comment that V16 looks for.
const COMPLAINTS: &str = "loud Customer, many Complaints";

fn partsupp(part_key: i64, supplier_key: i64, available: i32) -> Partsupp {
    Partsupp {
        part_key,
        supplier_key,
        available,
        cost_cents: 100 * supplier_key + i64::from(available),
    }
}

/// An order of `day` in March 1996.
fn order(key: i64, day: u32) -> Order {
    Order {
        key,
        customer_key: 1,
        status: "O".into(),
        total_cents: 100,
        date: format!("1996-03-{day:02}"),
        priority: "1-URGENT".into(),
        clerk: "clerk".into(),
        ship_priority: 0,
        comment: "order".into(),
    }
}

/// A line item that V19 keeps.
fn line(order_key: i64, number: i32, part_key: i64, supplier_key: i64) -> Line {
    Line {
        order_key,
        number,
        part_key,
        supplier_key,
        quantity_hundredths: 100 * i64::from(number),
        price_cents: 100 * order_key + i64::from(number),
        discount_hundredths: 4,
        ship_date: "1996-03-13".into(),
        ship_instruction: "DELIVER IN PERSON".into(),
        ship_mode: "AIR".into(),
    }
}

/// `line` of another quantity, in whole units.
fn of_quantity(line: Line, quantity: i64) -> Line {
    Line {
        quantity_hundredths: 100 * quantity,
        ..line
    }
}

/// `line` with another ship instruction and ship mode.
fn shipped(line: Line, instruction: &str, mode: &str) -> Line {
    Line {
        ship_instruction: instruction.into(),
        ship_mode: mode.into(),
        ..line
    }
}

fn inserted<T>(rows: impl IntoIterator<Item = T>) -> Vec<(T, bool)> {
    rows.into_iter().map(|row| (row, true)).collect()
}

fn deleted<T>(rows: impl IntoIterator<Item = T>) -> Vec<(T, bool)> {
    rows.into_iter().map(|row| (row, false)).collect()
}

/// One transaction of a transcript: its name, its change, and whether the
/// circuits run it in a step for each table.
type Fixture = (&'static str, Change, bool);

/// Every kind of general change, each in its own transaction. An insertion of
/// an existing primary key replaces the row (an upsert).
fn general_fixtures() -> Vec<Fixture> {
    vec![
        (
            "load",
            Change {
                regions: regions(),
                nations: nations(),
                parts: inserted([part(1, "A"), part(2, "B"), part(3, "C"), part(4, "D")]),
                // No supplier exists yet, so none has a complaint, and V2 is empty.
                suppliers: Vec::new(),
                partsupps: inserted([
                    partsupp(1, 10, 5),
                    partsupp(1, 20, 5),
                    partsupp(2, 10, 5),
                    partsupp(3, 10, 5),
                ]),
                // Orders 103 and later do not exist yet.
                orders: inserted((99..=102).map(|key| order(key, 1))),
                // Part 1's second supplier carries a smaller orderkey; part 9
                // does not exist yet, so its line joins nothing.
                lines: inserted([
                    line(100, 1, 1, 10),
                    line(100, 2, 1, 10),
                    line(99, 1, 1, 20),
                    line(101, 1, 2, 10),
                    line(102, 1, 3, 10),
                    line(103, 1, 9, 10),
                ]),
            },
            false,
        ),
        ("empty", Change::default(), false),
        (
            "retype-a-part",
            Change {
                parts: inserted([part(1, "AA")]),
                ..Change::default()
            },
            false,
        ),
        (
            "move-lines-between-parts-and-suppliers",
            Change {
                lines: inserted([
                    line(101, 1, 3, 10),
                    line(102, 1, 3, 20),
                    line(104, 1, 1, 20),
                ]),
                ..Change::default()
            },
            true,
        ),
        (
            "delete-a-part-keep-its-lines",
            Change {
                parts: deleted([part(3, "C")]),
                ..Change::default()
            },
            false,
        ),
        (
            "insert-a-part-for-waiting-lines",
            Change {
                parts: inserted([part(9, "I")]),
                ..Change::default()
            },
            false,
        ),
        (
            "partsupp-only",
            Change {
                partsupps: [
                    (partsupp(1, 10, 6), true),
                    (partsupp(2, 10, 5), false),
                    (partsupp(4, 30, 1), true),
                ]
                .into(),
                ..Change::default()
            },
            false,
        ),
        (
            "part-returns-with-a-new-type-and-a-line",
            Change {
                parts: inserted([part(3, "CC")]),
                lines: inserted([line(105, 1, 3, 10)]),
                ..Change::default()
            },
            true,
        ),
        (
            "delete-lines-and-a-part",
            Change {
                parts: deleted([part(4, "D")]),
                lines: deleted([line(100, 1, 1, 10), line(103, 1, 9, 10)]),
                ..Change::default()
            },
            false,
        ),
        ("empty-in-steps", Change::default(), true),
        // The rest only V19 tells apart. Line (99, 1) of part 1
        // leaves V19 by its mode; (104, 1) stays, by the other air mode; and a
        // line outside V19 arrives.
        (
            "lines-cross-the-line-predicate",
            Change {
                lines: inserted([
                    shipped(line(99, 1, 1, 20), "DELIVER IN PERSON", "TRUCK"),
                    shipped(line(104, 1, 1, 20), "DELIVER IN PERSON", "AIR REG"),
                    shipped(line(106, 1, 1, 10), "NONE", "AIR"),
                ]),
                ..Change::default()
            },
            false,
        ),
        // Parts change their size and container, which V19 keeps for the
        // residual query: part 1 leaves its arm by its size, part 2 changes
        // arm, and part 3 leaves every arm by its container.
        (
            "parts-change-their-package",
            Change {
                parts: inserted([
                    packed_part(1, "AA", "SM BOX", 6),
                    packed_part(2, "B", "LG PKG", 15),
                    packed_part(3, "CC", "JUMBO PKG", 5),
                ]),
                ..Change::default()
            },
            false,
        ),
        // Part 1 changes its container, a column of V19, while line (99, 1)
        // returns by its mode and (106, 1) changes outside V19. Part 3 changes
        // its type and container, and gains a line that passes.
        (
            "both-sides-cross-at-once",
            Change {
                parts: inserted([
                    packed_part(1, "AA", "MED BAG", 6),
                    packed_part(3, "CC", "JUMBO PKG", 6),
                ]),
                lines: inserted([
                    line(99, 1, 1, 20),
                    shipped(line(106, 1, 1, 10), "NONE", "AIR REG"),
                    line(107, 1, 3, 10),
                ]),
                ..Change::default()
            },
            true,
        ),
        // The rest only V20 tells apart. Part 2 is renamed, and nothing else of
        // it changes, while its supplier returns; supplies of absent part 8 wait.
        (
            "rename-a-part-and-supply-an-absent-one",
            Change {
                parts: inserted([Part {
                    name: "renamed".into(),
                    ..packed_part(2, "B", "LG PKG", 15)
                }]),
                partsupps: inserted([partsupp(2, 10, 7), partsupp(8, 10, 1), partsupp(8, 20, 2)]),
                ..Change::default()
            },
            true,
        ),
        // Part 8 arrives while one of its supplies changes, one goes, and one
        // joins them; part 1 goes while one of its supplies changes and the
        // other stays.
        (
            "parts-and-their-supplies-change-at-once",
            Change {
                parts: [
                    (part(8, "H"), true),
                    (packed_part(1, "AA", "MED BAG", 6), false),
                ]
                .into(),
                partsupps: [
                    (partsupp(8, 10, 3), true),
                    (partsupp(8, 20, 2), false),
                    (partsupp(8, 30, 4), true),
                    (partsupp(1, 10, 9), true),
                ]
                .into(),
                ..Change::default()
            },
            false,
        ),
        // The rest only V17 tells apart. Part 2 gets lines of 1.00 and of 50.00,
        // so the light ones are below a fifth of its average.
        (
            "a-heavy-line-brings-light-ones-in",
            Change {
                lines: inserted([
                    line(110, 1, 2, 10),
                    line(111, 1, 2, 20),
                    of_quantity(line(112, 1, 2, 10), 50),
                ]),
                ..Change::default()
            },
            false,
        ),
        // Only the average changes, so the light lines leave and nothing else of
        // them does; then they return with the heavy line, one of them heavier.
        (
            "the-average-falls",
            Change {
                lines: inserted([of_quantity(line(112, 1, 2, 10), 3)]),
                ..Change::default()
            },
            false,
        ),
        (
            "the-average-rises-and-a-line-outgrows-it",
            Change {
                lines: inserted([
                    of_quantity(line(112, 1, 2, 10), 50),
                    of_quantity(line(111, 1, 2, 20), 40),
                ]),
                ..Change::default()
            },
            true,
        ),
        // Part 2 changes container; then it goes while the heavy line moves to
        // part 8, whose own line is light; then it returns.
        (
            "a-part-changes-under-its-average",
            Change {
                parts: inserted([packed_part(2, "B", "WRAP JAR", 15)]),
                ..Change::default()
            },
            false,
        ),
        (
            "a-part-goes-and-its-heavy-line-moves",
            Change {
                parts: deleted([part(2, "B")]),
                lines: inserted([of_quantity(line(112, 1, 8, 10), 50), line(113, 1, 8, 10)]),
                ..Change::default()
            },
            true,
        ),
        (
            "the-part-returns-to-its-average",
            Change {
                parts: inserted([part(2, "BB")]),
                ..Change::default()
            },
            false,
        ),
        // The rest only V16 tells apart. Suppliers arrive for supplies that wait:
        // 10 supplies parts 2, 3 and 8, and 20 and 30 have complaints.
        (
            "suppliers-arrive-some-with-complaints",
            Change {
                suppliers: inserted([
                    supplier(10, "Complaints about a Customer"),
                    supplier(20, COMPLAINTS),
                    supplier(30, COMPLAINTS),
                ]),
                ..Change::default()
            },
            false,
        ),
        // Parts 20 and 21 are one group. Supplier 10 supplies both and counts
        // once, 30 does not count, and 40 does not exist.
        (
            "two-parts-of-a-group",
            Change {
                parts: inserted([branded_part(20, "T", "B"), branded_part(21, "T", "B")]),
                partsupps: inserted([
                    partsupp(20, 10, 1),
                    partsupp(20, 30, 1),
                    partsupp(21, 10, 1),
                    partsupp(21, 40, 1),
                ]),
                ..Change::default()
            },
            true,
        ),
        // One of supplier 10's two supplies goes, so it still counts; 30's
        // complaint is withdrawn, so it counts; and 40 arrives with one.
        (
            "complaints-come-and-go",
            Change {
                suppliers: inserted([
                    supplier(30, "quiet Customer"),
                    supplier(40, COMPLAINTS),
                    supplier(10, "another comment without one"),
                ]),
                partsupps: deleted([partsupp(20, 10, 1)]),
                ..Change::default()
            },
            true,
        ),
        // Every table of V16 changes at once. Supplier 40 goes, and its supply
        // counts again; 30 complains while it gains a supply; 50 arrives with a
        // complaint and a supply; and part 20 leaves the group.
        (
            "suppliers-supplies-and-a-part-change-at-once",
            Change {
                suppliers: [
                    (supplier(40, COMPLAINTS), false),
                    (supplier(30, COMPLAINTS), true),
                    (supplier(50, COMPLAINTS), true),
                ]
                .into(),
                parts: inserted([branded_part(20, "U", "B")]),
                partsupps: inserted([
                    partsupp(21, 30, 1),
                    partsupp(21, 50, 1),
                    partsupp(20, 10, 1),
                ]),
                ..Change::default()
            },
            true,
        ),
        // Only Supplier changes. Both complaints are withdrawn, so each group with
        // a supply of 30 or 50 gains a supplier; then part 20's group loses both of
        // its suppliers, and so its row.
        (
            "suppliers-only",
            Change {
                suppliers: inserted([supplier(30, "quiet"), supplier(50, "quiet")]),
                ..Change::default()
            },
            false,
        ),
        (
            "a-group-loses-its-last-supplier",
            Change {
                suppliers: inserted([supplier(30, COMPLAINTS), supplier(10, COMPLAINTS)]),
                ..Change::default()
            },
            false,
        ),
        // The rest only V2 tells apart. Supplier 10 moves to a nation of another
        // region, 30 to one whose region does not exist, and 50 to one that does
        // not exist itself.
        (
            "suppliers-move-to-other-nations",
            Change {
                suppliers: inserted([
                    of_nation(supplier(10, COMPLAINTS), 2),
                    of_nation(supplier(30, COMPLAINTS), 3),
                    of_nation(supplier(50, "quiet"), 4),
                ]),
                ..Change::default()
            },
            false,
        ),
        // A supply changes its cost and nothing else, and a part its manufacturer.
        (
            "a-cost-and-a-manufacturer-change",
            Change {
                parts: inserted([Part {
                    manufacturer: "another".into(),
                    ..branded_part(21, "T", "B")
                }]),
                partsupps: inserted([Partsupp {
                    cost_cents: 7,
                    ..partsupp(20, 10, 1)
                }]),
                ..Change::default()
            },
            false,
        ),
        // Every table of V2 that may change does. Supplier 30 returns to a nation
        // with a region while one of its supplies changes its cost; 10 changes its
        // balance while its part is retyped; and 50, still nowhere, goes.
        (
            "suppliers-return-while-their-supplies-change",
            Change {
                suppliers: [
                    (of_nation(supplier(30, "quiet"), 2), true),
                    (
                        Supplier {
                            balance_cents: -5,
                            ..of_nation(supplier(10, COMPLAINTS), 2)
                        },
                        true,
                    ),
                    (supplier(50, "quiet"), false),
                ]
                .into(),
                parts: inserted([branded_part(20, "V", "B")]),
                partsupps: inserted([partsupp(21, 30, 9)]),
                ..Change::default()
            },
            true,
        ),
        // The rest only V9 tells apart. Supplier 10 sells parts 2, 3 and 8, and their
        // lines wait for their orders, but for line (101, 1), whose order was loaded.
        (
            "orders-arrive-for-waiting-lines",
            Change {
                orders: inserted([105, 107, 110, 112].map(|key| order(key, 2))),
                ..Change::default()
            },
            false,
        ),
        // Line (110, 1) moves to another part's supply, (113, 1) changes its quantity
        // while its order arrives, and (112, 1) changes only its discount. Order 101
        // changes its date, and 105 a column that V9 does not read.
        (
            "lines-and-their-orders-change",
            Change {
                orders: inserted([
                    order(113, 3),
                    order(101, 4),
                    Order {
                        comment: "another".into(),
                        ..order(105, 2)
                    },
                ]),
                lines: inserted([
                    line(110, 1, 8, 30),
                    of_quantity(line(113, 1, 8, 10), 2),
                    Line {
                        discount_hundredths: 7,
                        ..line(112, 1, 8, 10)
                    },
                ]),
                ..Change::default()
            },
            false,
        ),
        // Part 8 is renamed while one of its supplies changes its cost, and one of that
        // supply's lines its quantity.
        (
            "a-part-its-supply-and-its-line-change-at-once",
            Change {
                parts: inserted([Part {
                    name: "renamed".into(),
                    ..part(8, "H")
                }]),
                partsupps: inserted([Partsupp {
                    cost_cents: 11,
                    ..partsupp(8, 10, 3)
                }]),
                lines: inserted([of_quantity(line(112, 1, 8, 10), 49)]),
                ..Change::default()
            },
            true,
        ),
        // The lines of supply (3, 10) and of order 112 stay, and leave V9.
        (
            "a-supply-and-an-order-go-while-their-lines-stay",
            Change {
                partsupps: deleted([partsupp(3, 10, 5)]),
                orders: deleted([order(112, 2)]),
                ..Change::default()
            },
            false,
        ),
        // Every table of V9 that may change does. The supply returns at another cost, its
        // part with another name, and the order with another date; supplier 10 moves to
        // another nation; line (105, 1) goes; and (107, 1) moves to a supply that arrives
        // with it, and for which line (102, 1) has waited.
        (
            "every-table-of-v9-changes-at-once",
            Change {
                suppliers: inserted([of_nation(supplier(10, "quiet"), 1)]),
                parts: inserted([Part {
                    name: "renamed too".into(),
                    ..packed_part(3, "CC", "JUMBO PKG", 6)
                }]),
                partsupps: inserted([partsupp(3, 10, 8), partsupp(3, 20, 1)]),
                orders: inserted([order(112, 5)]),
                lines: [(line(105, 1, 3, 10), false), (line(107, 1, 3, 20), true)].into(),
                ..Change::default()
            },
            true,
        ),
        // As RF1 and RF2 do: an order comes or goes with its lines.
        (
            "orders-come-and-go-with-their-lines",
            Change {
                orders: [
                    (order(113, 3), false),
                    (order(101, 4), false),
                    (order(120, 6), true),
                ]
                .into(),
                lines: [
                    (line(113, 1, 8, 10), false),
                    (line(101, 1, 3, 10), false),
                    (line(120, 1, 3, 10), true),
                    (line(120, 2, 8, 30), true),
                    (line(120, 3, 8, 99), true),
                ]
                .into(),
                ..Change::default()
            },
            false,
        ),
    ]
}

/// The configuration in tests: one worker, small splitter chunks,
/// memory-backed state.
fn config() -> CircuitConfig {
    CircuitConfig::with_workers(1).with_splitter_chunk_size_records(8)
}

/// Runs `fixtures` through a fresh pipeline. After each, the committed change of
/// every view and the materialized view must equal the reference's. Returns the
/// transcript: each transaction's changes and views, one entry per built view,
/// so that the transcript of a subset of the views is the full one without the
/// others' entries.
fn replay(pipeline: &mut Pipeline, fixtures: Vec<Fixture>) -> Result<Vec<Value>> {
    pipeline.enable_contract_check();
    let mut reference = Reference::default();
    let mut transcript = Vec::new();
    for (name, change, stepped) in fixtures {
        let before = reference.evaluate();
        reference.apply(&change);
        let after = reference.evaluate();

        pipeline.transact(change, stepped)?;
        let (delta, rows) = pipeline.view_output()?;
        assert_eq!(delta, after.since(&before), "{name}: changes of the views");
        assert_eq!(rows, after, "{name}: the views");
        let views: serde_json::Map<_, _> = views::built()
            .map(|view| {
                let entry = json!({"delta": delta.json(view), "view": rows.json(view)});
                (view.name().to_owned(), entry)
            })
            .collect();
        transcript.push(json!({"transaction": name, "views": views}));
    }
    Ok(transcript)
}

/// Writes a transcript to the file that `variable` names, if it is set. The
/// native and reconstructed builds' transcripts must be byte-identical.
fn write_transcript(variable: &str, transcript: &[Value]) -> Result<()> {
    if let Some(path) = std::env::var_os(variable) {
        std::fs::write(path, serde_json::to_vec_pretty(transcript)?)?;
    }
    Ok(())
}

#[test]
fn general_transcript() -> Result<()> {
    let transcript = replay(&mut Pipeline::new(config())?, general_fixtures())?;
    assert_eq!(transcript.len(), general_fixtures().len());
    write_transcript("Q14_GENERAL_TRANSCRIPT", &transcript)
}

/// Every constant of Q19, against the reference's own copy of V19's predicate:
/// each container that dbgen writes at the sizes around every arm's bounds,
/// which V19 keeps whatever they are, and each ship instruction with each ship
/// mode, `AIR REG` included, which dbgen does not write. The second transaction
/// moves every part to the next size.
#[test]
fn every_constant_of_v19_matches_the_reference() -> Result<()> {
    const SIZES: [i32; 10] = [-1, 0, 1, 2, 5, 6, 10, 11, 15, 16];
    let containers = || {
        ["SM", "MED", "LG", "JUMBO", "WRAP"]
            .into_iter()
            .flat_map(|size| {
                ["CASE", "BOX", "BAG", "JAR", "PKG", "PACK", "CAN", "DRUM"]
                    .map(|kind| format!("{size} {kind}"))
            })
    };
    let parts = |shift: usize| {
        let packings = containers().flat_map(|container| {
            (0..SIZES.len()).map(move |i| (container.clone(), SIZES[(i + shift) % SIZES.len()]))
        });
        inserted(
            (1..)
                .zip(packings)
                .map(|(key, (container, size))| packed_part(key, "A", &container, size)),
        )
    };

    // One line that V19 keeps for each part, and every kind of line for a part that
    // V19 keeps.
    let mut lines: Vec<Line> = (1..=parts(0).len() as i64)
        .map(|part_key| line(part_key, 1, part_key, 1))
        .collect();
    let kept_part = 0;
    let instructions = [
        "DELIVER IN PERSON",
        "COLLECT COD",
        "NONE",
        "TAKE BACK RETURN",
    ];
    let modes = [
        "AIR", "AIR REG", "REG AIR", "FOB", "MAIL", "RAIL", "SHIP", "TRUCK",
    ];
    for instruction in instructions {
        for mode in modes {
            let line = line(1_000 + lines.len() as i64, 1, kept_part, 1);
            lines.push(shipped(line, instruction, mode));
        }
    }

    let mut first = parts(0);
    first.push((part(kept_part, "A"), true));
    let fixtures = vec![
        (
            "every-constant",
            Change {
                parts: first,
                lines: inserted(lines),
                ..Change::default()
            },
            false,
        ),
        (
            "every-part-changes-size",
            Change {
                parts: parts(1),
                ..Change::default()
            },
            false,
        ),
    ];
    replay(&mut Pipeline::new(config())?, fixtures)?;
    Ok(())
}

/// V17 compares with the average cut to hundredths, as the native circuit computes
/// it. Lines of 2.00, 14.00 and 14.01 average 10.00333.., whose fifth is above
/// 2.00; cut to 10.00, its fifth is 2.00, and the line of 2.00 stays out. An
/// average of 10.01 takes it in.
#[test]
fn v17_cuts_the_average_to_hundredths() -> Result<()> {
    let line_of = |number, quantity_hundredths| Line {
        quantity_hundredths,
        ..line(1, number, 1, 10)
    };
    let fixtures = vec![
        (
            "a-cut-average-keeps-the-line-out",
            Change {
                parts: inserted([part(1, "A")]),
                lines: inserted([line_of(1, 200), line_of(2, 1_400), line_of(3, 1_401)]),
                ..Change::default()
            },
            false,
        ),
        (
            "one-more-hundredth-takes-it-in",
            Change {
                lines: inserted([line_of(3, 1_403)]),
                ..Change::default()
            },
            false,
        ),
    ];
    let mut reference = Reference::default();
    let small_lines: Vec<usize> = fixtures
        .iter()
        .map(|(_, change, _)| {
            reference.apply(change);
            reference.evaluate().v17.len()
        })
        .collect();
    let built = usize::from(views::View::V17.is_built());
    assert_eq!(small_lines, [0, built]);
    replay(&mut Pipeline::new(config())?, fixtures)?;
    Ok(())
}

/// Each fixture for V16, V2 or V9 changes its view: one that another's edit emptied
/// would test nothing. V9 starts with the one line whose order was loaded.
#[test]
fn the_fixtures_of_a_view_change_it() {
    use views::View;
    let first_fixtures = BTreeMap::from([
        ("suppliers-arrive-some-with-complaints", View::V16),
        ("suppliers-move-to-other-nations", View::V2),
        ("orders-arrive-for-waiting-lines", View::V9),
    ]);
    let mut reference = Reference::default();
    let mut view = None;
    let mut fixtures_of = BTreeMap::new();
    let mut sizes_of_v9 = Vec::new();
    for (name, change, _) in general_fixtures() {
        let before = reference.evaluate();
        reference.apply(&change);
        let after = reference.evaluate();
        view = first_fixtures.get(name).copied().or(view);
        let Some(view) = view.filter(|view| view.is_built()) else {
            continue;
        };
        assert!(!after.since(&before).weights(view).is_empty(), "{name}");
        *fixtures_of.entry(view.name()).or_insert(0) += 1;
        if view == View::V9 {
            sizes_of_v9.extend([before.v9.len(), after.v9.len()]);
        }
    }
    let wanted = [(View::V16, 6), (View::V2, 3), (View::V9, 6)]
        .into_iter()
        .filter(|(view, _)| view.is_built())
        .map(|(view, fixtures)| (view.name(), fixtures));
    assert_eq!(fixtures_of, wanted.collect::<BTreeMap<_, _>>());
    if View::V9.is_built() {
        sizes_of_v9.dedup();
        assert_eq!(sizes_of_v9, [1, 5, 6, 2, 6]);
    }
}

/// The base circuit's net delta: an upsert is a deletion of the old row and an
/// insertion of the new one, and a deletion carries the whole row.
#[test]
fn the_net_delta_has_whole_rows_for_upserts_and_deletions() -> Result<()> {
    let mut pipeline = Pipeline::new(config())?;
    pipeline.transact(
        Change {
            suppliers: inserted([supplier(10, "old"), supplier(20, "gone")]),
            parts: inserted([part(1, "A")]),
            orders: inserted([order(100, 1), order(101, 1)]),
            lines: inserted([line(100, 1, 1, 10)]),
            ..Change::default()
        },
        false,
    )?;
    let net_delta = pipeline
        .transact(
            Change {
                suppliers: [
                    (supplier(10, "new"), true),
                    (supplier(20, "any text"), false),
                ]
                .into(),
                parts: inserted([part(1, "B")]),
                orders: [(order(100, 2), true), (order(101, 9), false)].into(),
                lines: deleted([Line {
                    // A deletion by key: the other columns do not matter.
                    part_key: 0,
                    supplier_key: 0,
                    ..line(100, 1, 1, 10)
                }]),
                ..Change::default()
            },
            false,
        )?
        .net_delta;
    let mut suppliers = net_delta.suppliers;
    suppliers.sort();
    assert_eq!(
        suppliers,
        [
            (supplier(10, "new"), true),
            (supplier(10, "old"), false),
            (supplier(20, "gone"), false),
        ]
    );
    let mut parts = net_delta.parts;
    parts.sort();
    assert_eq!(parts, [(part(1, "A"), false), (part(1, "B"), true)]);
    let mut orders = net_delta.orders;
    orders.sort();
    assert_eq!(
        orders,
        [
            (order(100, 1), false),
            (order(100, 2), true),
            (order(101, 1), false),
        ]
    );
    assert_eq!(net_delta.lines, [(line(100, 1, 1, 10), false)]);
    Ok(())
}

/// RF2's rows: the orders that exist among the keys, and the line items of every key,
/// whether or not the order exists. The lookup works with the snapshots that the base
/// eviction took and without them.
#[test]
fn orders_and_lines_finds_the_rows_of_the_keys_that_exist() -> Result<()> {
    for evict_base in [false, true] {
        let mut pipeline = Pipeline::new(config())?;
        pipeline.set_evict_base(evict_base);
        let change = Change {
            orders: inserted([order(1, 1), order(2, 2), order(5, 3)]),
            lines: inserted([
                line(1, 1, 1, 10),
                line(1, 2, 2, 10),
                line(3, 1, 1, 10),
                line(5, 1, 1, 10),
            ]),
            ..Change::default()
        };
        pipeline.transact(change, false)?;
        let (orders, lines) = pipeline.orders_and_lines(&[0, 1, 2, 3, 4, 9].into())?;
        assert_eq!(orders, [order(1, 1), order(2, 2)]);
        assert_eq!(
            lines,
            [line(1, 1, 1, 10), line(1, 2, 2, 10), line(3, 1, 1, 10)]
        );
    }
    Ok(())
}

/// Nation and Region load in the first transactions, before any order, supply or line item.
/// A later change of either is refused before a circuit sees it, so the pipeline goes
/// on as if nothing had been asked.
#[test]
fn nation_and_region_are_refused_after_the_load() -> Result<()> {
    let unchanging = || Change {
        regions: regions(),
        nations: nations(),
        ..Change::default()
    };
    let placed_order = || Change {
        orders: inserted([order(100, 1)]),
        ..Change::default()
    };
    let supply = || Change {
        partsupps: inserted([partsupp(1, 10, 5)]),
        ..Change::default()
    };
    let shipment = || Change {
        lines: inserted([line(100, 1, 1, 10)]),
        ..Change::default()
    };
    let refused = |pipeline: &mut Pipeline, change: Change| {
        let error = pipeline.transact(change, false).err().unwrap().to_string();
        assert!(error.contains("assumed unchanging"), "{error}");
    };
    for first in [unchanging(), placed_order(), supply(), shipment()] {
        let mut pipeline = Pipeline::new(config())?;
        // Other tables leave them open.
        let parts = Change {
            parts: inserted([part(1, "A")]),
            suppliers: inserted([supplier(10, "quiet")]),
            ..Change::default()
        };
        pipeline.transact(parts, false)?;
        pipeline.transact(first, false)?;
        for late in [
            Change {
                regions: regions(),
                ..Change::default()
            },
            Change {
                nations: deleted([nations().remove(0).0]),
                ..supply()
            },
        ] {
            refused(&mut pipeline, late);
        }
        let net_delta = pipeline.transact(Change::default(), false)?.net_delta;
        assert_eq!(net_delta.len(), 0);
    }
    Ok(())
}

/// The scan session's two passes give the same transcript.
#[cfg(feature = "merged-index")]
#[test]
fn the_transcript_does_not_depend_on_the_pass() -> Result<()> {
    let mut transcripts = Vec::new();
    for pass in [Pass::Seek, Pass::Step] {
        let mut pipeline = Pipeline::new(config())?;
        pipeline.set_session_pass(pass);
        transcripts.push(serde_json::to_vec(&replay(
            &mut pipeline,
            general_fixtures(),
        )?)?);
    }
    assert_eq!(transcripts[0], transcripts[1]);
    Ok(())
}

/// One random state of small tables: the fixtures' nations and regions, the same in
/// every state; 2 suppliers, each absent or with a comment that V16 looks for or not,
/// in any nation, or in one that does not exist; 4 parts (each absent or of 2 types and 2
/// sizes, a column of V19), all of one brand, so that they share groups of
/// V16; Partsupp rows over the 2 suppliers; 3 orders, each absent or of one of 2 dates;
/// and 6 line items of them, each absent or on a random part and supplier, by air or by
/// truck, light or heavy, and of one of 2 discounts.
fn arbitrary_state() -> impl Strategy<Value = Reference> {
    let suppliers = prop::collection::vec(prop::option::of((any::<bool>(), 1..=4i64)), 2);
    let parts = prop::collection::vec(prop::option::of((0..2usize, 5..=6i32)), 4);
    let partsupps = prop::collection::vec(prop::option::of(0..2i32), 8);
    let line_slot = (
        0..4i64,
        0..2i64,
        any::<bool>(),
        prop::sample::select(vec![1, 9, 50]),
        prop::sample::select(vec![4, 7]),
    );
    let lines = prop::collection::vec(prop::option::of(line_slot), 6);
    let orders = prop::collection::vec(prop::option::of(1..=2u32), 3);
    let tables = (suppliers, parts, partsupps, lines, orders);
    tables.prop_map(|(suppliers, parts, partsupps, lines, orders)| {
        let mut state = Reference::default();
        let mut change = Change {
            regions: regions(),
            nations: nations(),
            ..Change::default()
        };
        for (key, supplied) in suppliers.into_iter().enumerate() {
            if let Some((complains, nation_key)) = supplied {
                let comment = if complains { COMPLAINTS } else { "quiet" };
                let supplier = of_nation(supplier(key as i64, comment), nation_key);
                change.suppliers.push((supplier, true));
            }
        }
        for (key, part_type) in parts.into_iter().enumerate() {
            if let Some((part_type, size)) = part_type {
                let part = Part {
                    size,
                    ..branded_part(key as i64, ["A", "B"][part_type], "Brand#1")
                };
                change.parts.push((part, true));
            }
        }
        for (slot, available) in partsupps.into_iter().enumerate() {
            if let Some(available) = available {
                let (part_key, supplier_key) = (slot as i64 / 2, slot as i64 % 2);
                change
                    .partsupps
                    .push((partsupp(part_key, supplier_key, available), true));
            }
        }
        // The orderkeys of the line items, below.
        for (key, day) in (8..).zip(orders) {
            if let Some(day) = day {
                change.orders.push((order(key, day), true));
            }
        }
        for (slot, owner) in lines.into_iter().enumerate() {
            if let Some((part_key, supplier_key, by_air, quantity, discount)) = owner {
                // Orderkeys fall as `slot` rises, so a later supplier's line
                // can carry a smaller orderkey.
                let order_key = 10 - slot as i64 / 2;
                let line = Line {
                    discount_hundredths: discount,
                    ..line(order_key, slot as i32 % 2, part_key, supplier_key)
                };
                let line = of_quantity(line, quantity);
                let mode = if by_air { "AIR" } else { "TRUCK" };
                change
                    .lines
                    .push((shipped(line, "DELIVER IN PERSON", mode), true));
            }
        }
        state.apply(&change);
        state
    })
}

/// The change from `before` to `after`: upserts of the new and changed rows,
/// deletions of the rest.
fn change_between(before: &Reference, after: &Reference) -> Change {
    fn rows<K: Ord, T: Clone + PartialEq>(
        before: &BTreeMap<K, T>,
        after: &BTreeMap<K, T>,
    ) -> Vec<(T, bool)> {
        let upserts = after
            .iter()
            .filter(|&(key, row)| before.get(key) != Some(row))
            .map(|(_, row)| (row.clone(), true));
        let deletions = before
            .iter()
            .filter(|(key, _)| !after.contains_key(key))
            .map(|(_, row)| (row.clone(), false));
        upserts.chain(deletions).collect()
    }
    Change {
        regions: rows(&before.regions, &after.regions),
        nations: rows(&before.nations, &after.nations),
        suppliers: rows(&before.suppliers, &after.suppliers),
        parts: rows(&before.parts, &after.parts),
        partsupps: rows(&before.partsupps, &after.partsupps),
        orders: rows(&before.orders, &after.orders),
        lines: rows(&before.lines, &after.lines),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    /// Random sequences of table states: each transaction is the general
    /// change between two of them, in one step or in one for each table.
    #[test]
    fn random_general_changes_match_the_reference(
        states in prop::collection::vec(arbitrary_state(), 1..6),
        stepped in any::<bool>(),
    ) {
        let mut before = Reference::default();
        let fixtures = states
            .iter()
            .map(|after| {
                let change = change_between(&before, after);
                before = after.clone();
                ("random", change, stepped)
            })
            .collect();
        let mut pipeline = Pipeline::new(config()).map_err(|e| TestCaseError::fail(e.to_string()))?;
        replay(&mut pipeline, fixtures).map_err(|e| TestCaseError::fail(e.to_string()))?;
    }
}
