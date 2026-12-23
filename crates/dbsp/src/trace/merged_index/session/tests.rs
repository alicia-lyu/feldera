use std::collections::{BTreeMap, BTreeSet};

use proptest::{
    collection::{btree_set, vec},
    prelude::*,
    test_runner::{Config, TestCaseError, TestRunner},
};

use super::*;
use crate::trace::{
    RunReads,
    merged_index::{
        ColumnRef, Domain, FoldedKey, KeyEncoder, KeyTrie, Node, Payload, Placement,
        run_merge::tests::{reads_of, snapshot},
    },
    test::run_in_circuit_with_storage,
};

/// One stored row: folded key, payload bytes, and weight.
type Row = (Vec<u8>, Vec<u8>, ZWeight);

/// One run of `Old`, and whether it is stored in a file.
type OldRun = (Vec<Row>, bool);

/// What one pass over a touched group saw: the folded key of every position
/// in order (those of `Old` and those only `Dlt` holds), and the decoded
/// entries of the positions that the test kept, `Old`'s and `Dlt`'s apart.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Visited {
    group: Vec<u8>,
    positions: Vec<Vec<u8>>,
    kept: Vec<(Vec<u8>, Vec<(u8, ZWeight)>)>,
    kept_dlt: Vec<(Vec<u8>, Vec<(u8, ZWeight)>)>,
}

/// The decoded entries of `Dlt`, ascending by key.
type DltEntries = Vec<DecodedEntry<u8>>;

const PASSES: [Pass; 2] = [Pass::Seek, Pass::Step];

// ---- Fixture tries ----

const fn column(relation: &'static str, column: &'static str) -> ColumnRef {
    ColumnRef { relation, column }
}

const fn placement(relation: &'static str) -> Placement {
    Placement {
        relation,
        via: &[],
        payload: Payload::All,
    }
}

const fn leaf(domain: &'static str, placements: &'static [Placement]) -> Node {
    Node {
        domain,
        placements,
        children: &[],
    }
}

/// Two levels of one-byte domains: ids 1 (`A` at `a`) and 2 (`B` at `a.b`).
const TWO_LEVELS: KeyTrie = KeyTrie {
    name: "TwoLevels",
    domains: &[
        Domain {
            name: "a",
            columns: &[column("A", "a"), column("B", "a")],
            width: 1,
        },
        Domain {
            name: "b",
            columns: &[column("B", "b")],
            width: 1,
        },
    ],
    children: &[Node {
        domain: "a",
        placements: &[placement("A")],
        children: &[leaf("b", &[placement("B")])],
    }],
};

/// A two-byte root, two placements at the root node (ids 1 and 2), and a
/// branch below it: `A`, `A2` at `a`; `B` at `a.b` (3) with `C` at `a.b.c`
/// (4); `D` at `a.e` (5).
const BRANCHING: KeyTrie = KeyTrie {
    name: "Branching",
    domains: &[
        Domain {
            name: "a",
            columns: &[
                column("A", "a"),
                column("A2", "a"),
                column("B", "a"),
                column("C", "a"),
                column("D", "a"),
            ],
            width: 2,
        },
        Domain {
            name: "b",
            columns: &[column("B", "b"), column("C", "b")],
            width: 1,
        },
        Domain {
            name: "c",
            columns: &[column("C", "c")],
            width: 1,
        },
        Domain {
            name: "e",
            columns: &[column("D", "e")],
            width: 1,
        },
    ],
    children: &[Node {
        domain: "a",
        placements: &[placement("A"), placement("A2")],
        children: &[
            Node {
                domain: "b",
                placements: &[placement("B")],
                children: &[leaf("c", &[placement("C")])],
            },
            leaf("e", &[placement("D")]),
        ],
    }],
};

/// Like [`TWO_LEVELS`], but the root node has no placement, so no key ends at
/// the root node.
const NO_ROOT_ENTRY: KeyTrie = KeyTrie {
    name: "NoRootEntry",
    domains: &[
        Domain {
            name: "a",
            columns: &[column("B", "a")],
            width: 1,
        },
        Domain {
            name: "b",
            columns: &[column("B", "b")],
            width: 1,
        },
    ],
    children: &[Node {
        domain: "a",
        placements: &[],
        children: &[leaf("b", &[placement("B")])],
    }],
};

const TRIES: [KeyTrie; 3] = [TWO_LEVELS, BRANCHING, NO_ROOT_ENTRY];

// ---- Fixture definitions ----

/// Defines a test index over `$trie`. Its key is the folded bytes themselves,
/// and its payload is the first stored byte, whatever the stream. The session
/// never folds or unfolds, so `fold` and `unfold` only copy bytes.
macro_rules! test_definition {
    ($name:ident, $trie:expr) => {
        struct $name;

        impl MergedIndexDefinition for $name {
            type Key = Vec<u8>;
            type Payload = u8;

            const TRIE: KeyTrie = $trie;

            fn fold(key: &Vec<u8>) -> FoldedKey {
                FoldedKey(key.clone())
            }

            fn unfold(bytes: &[u8]) -> Result<Vec<u8>, String> {
                Ok(bytes.to_vec())
            }

            fn decode_payload(_stream_id: u8, bytes: &[u8]) -> Result<u8, String> {
                first_byte(bytes)
            }
        }
    };
}

fn first_byte(bytes: &[u8]) -> Result<u8, String> {
    bytes
        .first()
        .copied()
        .ok_or_else(|| "empty payload".to_string())
}

test_definition!(TwoLevelsIndex, TWO_LEVELS);
test_definition!(BranchingIndex, BRANCHING);
test_definition!(NoRootEntryIndex, NO_ROOT_ENTRY);

/// [`TWO_LEVELS`] again, but only stream 1 has a payload type: the decoder
/// keys on the stream id.
struct StreamOneIndex;

impl MergedIndexDefinition for StreamOneIndex {
    type Key = Vec<u8>;
    type Payload = u8;

    const TRIE: KeyTrie = TWO_LEVELS;

    fn fold(key: &Vec<u8>) -> FoldedKey {
        FoldedKey(key.clone())
    }

    fn unfold(bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(bytes.to_vec())
    }

    fn decode_payload(stream_id: u8, bytes: &[u8]) -> Result<u8, String> {
        match stream_id {
            1 => first_byte(bytes),
            _ => Err(format!("unknown stream {stream_id}")),
        }
    }
}

// ---- Helpers ----

/// The folded key of placement `A` of [`TWO_LEVELS`].
fn a_key(a: u8) -> Vec<u8> {
    KeyEncoder::new().field(1, &a).finish(1).as_bytes().to_vec()
}

/// The folded key of placement `B` of [`TWO_LEVELS`].
fn b_key(a: u8, b: u8) -> Vec<u8> {
    KeyEncoder::new()
        .field(1, &a)
        .field(2, &b)
        .finish(2)
        .as_bytes()
        .to_vec()
}

fn row(key: Vec<u8>, payload: u8, weight: ZWeight) -> Row {
    (key, vec![payload], weight)
}

/// The folded key of the group of `a` in [`TWO_LEVELS`]: the tag and value of
/// the root domain.
fn group_of(a: u8) -> Vec<u8> {
    KeyEncoder::new().field(1, &a).prefix()
}

/// [`run_session_with`] over a `Dlt` with no entry.
fn run_session<D: MergedIndexDefinition<Payload = u8>>(
    old: &SpineSnapshot<MergedIndexBatch>,
    touched: &[Vec<u8>],
    pass: Pass,
    keep: impl Fn(&[u8]) -> bool,
) -> Result<(Vec<Visited>, SessionCounts), String> {
    run_session_with::<D>(old, &[], touched, pass, keep)
}

/// Runs a session over `old`, the decoded entries of `Dlt`, and the touched
/// groups. At each position of a group it reads and decodes the payload of
/// exactly the keys that `keep` accepts, and steps on. Returns what it saw in
/// each group.
fn run_session_with<D: MergedIndexDefinition<Payload = u8>>(
    old: &SpineSnapshot<MergedIndexBatch>,
    dlt: &[DecodedEntry<u8>],
    touched: &[Vec<u8>],
    pass: Pass,
    keep: impl Fn(&[u8]) -> bool,
) -> Result<(Vec<Visited>, SessionCounts), String> {
    run_session_with_readahead::<D>(old, dlt, touched, pass, keep, 0)
}

/// [`run_session_with`] with the session's read-ahead window set to `window`.
fn run_session_with_readahead<D: MergedIndexDefinition<Payload = u8>>(
    old: &SpineSnapshot<MergedIndexBatch>,
    dlt: &[DecodedEntry<u8>],
    touched: &[Vec<u8>],
    pass: Pass,
    keep: impl Fn(&[u8]) -> bool,
    window: usize,
) -> Result<(Vec<Visited>, SessionCounts), String> {
    let mut session = ScanSession::<D>::with_readahead(old, dlt, touched, pass, window);
    let mut visited = Vec::new();
    while let Some(group) = session.next_group() {
        let mut seen = Visited {
            group: group.to_vec(),
            positions: Vec::new(),
            kept: Vec::new(),
            kept_dlt: Vec::new(),
        };
        while let Some(key) = session.key() {
            let key = key.to_vec();
            // What the session shows of `Dlt` without reading `Old`.
            let shown: Vec<(u8, ZWeight)> = session.dlt_values().to_vec();
            if keep(&key) {
                let decoded = session.take_and_decode()?;
                let taken: Vec<(u8, ZWeight)> = decoded
                    .dlt
                    .iter()
                    .map(|(payload, weight)| (**payload, *weight))
                    .collect();
                assert_eq!(taken, shown, "take hands over what dlt_values showed");
                if session.in_dlt() {
                    seen.kept_dlt.push((key.clone(), taken));
                }
                seen.kept.push((key.clone(), decoded.old));
            }
            seen.positions.push(key);
            session.step();
        }
        visited.push(seen);
    }
    Ok((visited, session.counts()))
}

/// Keeps the keys of the streams in `streams`.
fn of_streams(streams: &[u8]) -> impl Fn(&[u8]) -> bool {
    let streams: BTreeSet<u8> = streams.iter().copied().collect();
    move |key| key.last().is_some_and(|id| streams.contains(id))
}

// ---- The reference: consolidated brute force ----

/// The consolidated entries of each key across `runs`: payload bytes (as the
/// test's decoded byte) with their weights summed, zero sums dropped. A run
/// consolidates its own duplicates first, as `build_batch` does. Also returns
/// every key that some run still holds: those are the positions.
fn consolidate(runs: &[OldRun]) -> (BTreeMap<Vec<u8>, Vec<(u8, ZWeight)>>, BTreeSet<Vec<u8>>) {
    let mut sums: BTreeMap<(Vec<u8>, u8), ZWeight> = BTreeMap::new();
    let mut positions = BTreeSet::new();
    for (rows, _) in runs {
        let mut within_run: BTreeMap<(Vec<u8>, u8), ZWeight> = BTreeMap::new();
        for (key, payload, weight) in rows {
            *within_run.entry((key.clone(), payload[0])).or_insert(0) += weight;
        }
        for ((key, payload), weight) in within_run {
            if weight != 0 {
                positions.insert(key.clone());
                *sums.entry((key, payload)).or_insert(0) += weight;
            }
        }
    }
    let mut entries: BTreeMap<Vec<u8>, Vec<(u8, ZWeight)>> = BTreeMap::new();
    for ((key, payload), weight) in sums {
        if weight != 0 {
            entries.entry(key).or_default().push((payload, weight));
        }
    }
    (entries, positions)
}

/// What a scan must see: in each touched group, every key of `Old` or of `Dlt`
/// under it in order, and the consolidated entries of `Old` at the keys that
/// `keep` accepts, with `Dlt`'s entries there apart. A kept key whose entries
/// all cancel is kept with no entry.
fn reference(
    old_runs: &[OldRun],
    dlt: &DltEntries,
    touched: &[Vec<u8>],
    keep: &dyn Fn(&[u8]) -> bool,
) -> Vec<Visited> {
    let (entries, mut positions) = consolidate(old_runs);
    positions.extend(dlt.iter().map(|entry| entry.folded.clone()));
    touched
        .iter()
        .map(|group| {
            let positions: Vec<Vec<u8>> = positions
                .iter()
                .filter(|key| key.starts_with(group))
                .cloned()
                .collect();
            let kept = positions
                .iter()
                .filter(|key| keep(key))
                .map(|key| (key.clone(), entries.get(key).cloned().unwrap_or_default()))
                .collect();
            let kept_dlt = dlt
                .iter()
                .filter(|entry| entry.folded.starts_with(group) && keep(&entry.folded))
                .map(|entry| (entry.folded.clone(), entry.values.clone()))
                .collect();
            Visited {
                group: group.clone(),
                positions,
                kept,
                kept_dlt,
            }
        })
        .collect()
}

// ---- Random cases ----

/// A row before it is folded: which placement, which value in each domain on
/// its path, and the payload and weight.
#[derive(Clone, Debug)]
struct RawRow {
    placement: usize,
    picks: [usize; 3],
    payload: u8,
    weight: ZWeight,
}

fn raw_row() -> impl Strategy<Value = RawRow> {
    (
        0usize..8,
        (0usize..2, 0usize..3, 0usize..3).prop_map(|(root, child, leaf)| [root, child, leaf]),
        0u8..3,
        prop_oneof![-2i64..=-1, 1i64..=2],
    )
        .prop_map(|(placement, picks, payload, weight)| RawRow {
            placement,
            picks,
            payload,
            weight,
        })
}

/// Values near the boundaries of a domain's bytes, so that a prefix's
/// successor must carry: `0xFF` and `0xFFFF` appear in every domain.
fn pick_value(width: usize, pick: usize) -> u64 {
    const NARROW: [u64; 4] = [0, 1, 254, 255];
    const WIDE: [u64; 4] = [0, 0x00FF, 0x0100, 0xFFFF];
    match width {
        1 => NARROW[pick % 4],
        2 => WIDE[pick % 4],
        _ => unreachable!("the fixtures use widths 1 and 2"),
    }
}

/// Folds `raw` into a row of a placement of `trie`, with `KeyEncoder`.
fn fold(trie: &KeyTrie, raw: &RawRow) -> Row {
    let placements = trie.placements();
    let placed = &placements[raw.placement % placements.len()];
    let mut encoder = KeyEncoder::new();
    for (depth, domain) in placed.path.iter().enumerate() {
        let tag = trie.domain_tag(domain).unwrap();
        let width = trie
            .domains
            .iter()
            .find(|candidate| candidate.name == *domain)
            .unwrap()
            .width;
        let value = pick_value(width, raw.picks[depth]);
        encoder = match width {
            1 => encoder.field(tag, &(value as u8)),
            _ => encoder.field(tag, &(value as u16)),
        };
    }
    let key = encoder.finish(placed.id).as_bytes().to_vec();
    (key, vec![raw.payload], raw.weight)
}

#[derive(Clone, Debug)]
struct Case {
    trie: usize,
    old_runs: Vec<(Vec<RawRow>, bool)>,
    /// Rows whose groups are the touched groups.
    touching: Vec<RawRow>,
    kept_streams: BTreeSet<u8>,
}

fn case() -> impl Strategy<Value = Case> {
    (
        0..TRIES.len(),
        vec((vec(raw_row(), 0..10), any::<bool>()), 0..4),
        vec(raw_row(), 0..8),
        btree_set(1u8..=5, 0..6),
    )
        .prop_map(|(trie, old_runs, touching, kept_streams)| Case {
            trie,
            old_runs,
            touching,
            kept_streams,
        })
}

/// Runs `case` over the definition that its trie index names.
fn check_case(case: &Case) -> Result<(), TestCaseError> {
    match case.trie {
        0 => check_case_of::<TwoLevelsIndex>(case),
        1 => check_case_of::<BranchingIndex>(case),
        2 => check_case_of::<NoRootEntryIndex>(case),
        other => unreachable!("trie index {other} is out of range"),
    }
}

/// Both passes visit every key of each touched group, of `Old` or of `Dlt`, and
/// decode exactly the kept entries of `Old`, as the reference does; `Dlt`'s
/// values come apart and cost no decode.
fn check_case_of<D: MergedIndexDefinition<Payload = u8>>(case: &Case) -> Result<(), TestCaseError> {
    let trie = &D::TRIE;
    let old_runs: Vec<OldRun> = case
        .old_runs
        .iter()
        .map(|(rows, in_file)| (rows.iter().map(|raw| fold(trie, raw)).collect(), *in_file))
        .collect();
    let group_width = 1 + trie.root_width();
    let touched: Vec<Vec<u8>> = case
        .touching
        .iter()
        .map(|raw| fold(trie, raw).0[..group_width].to_vec())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    // `Dlt` holds the touching rows, decoded: each key once, with its values
    // summed per payload, in key order.
    let mut dlt_sums: BTreeMap<Vec<u8>, BTreeMap<u8, ZWeight>> = BTreeMap::new();
    for raw in &case.touching {
        let (key, payload, weight) = fold(trie, raw);
        *dlt_sums
            .entry(key)
            .or_default()
            .entry(payload[0])
            .or_insert(0) += weight;
    }
    let dlt: DltEntries = dlt_sums
        .into_iter()
        .map(|(folded, sums)| DecodedEntry {
            folded,
            values: sums
                .into_iter()
                .filter(|&(_, weight)| weight != 0)
                .collect(),
        })
        .filter(|entry| !entry.values.is_empty())
        .collect();

    let old = snapshot::<Vec<u8>>(&old_runs);
    let kept_streams: Vec<u8> = case.kept_streams.iter().copied().collect();
    let expected = reference(&old_runs, &dlt, &touched, &of_streams(&kept_streams));
    let kept_payloads: usize = expected
        .iter()
        .flat_map(|visited| visited.kept.iter().map(|(_, entries)| entries.len()))
        .sum();

    for pass in PASSES {
        let (visited, counts) =
            run_session_with::<D>(&old, &dlt, &touched, pass, of_streams(&kept_streams))
                .map_err(TestCaseError::fail)?;
        prop_assert_eq!(&visited, &expected, "pass {:?}", pass);

        // One decode per kept payload; a cancelled value is never decoded.
        prop_assert_eq!(counts.groups, touched.len() as u64);
        prop_assert_eq!(counts.payload_decodes_old, kept_payloads as u64);
        // `Old`'s run cursors, and `Dlt`'s decoded entries.
        prop_assert_eq!(counts.cursor_opens, 2);
        if pass == Pass::Step {
            prop_assert_eq!(counts.logical_seeks, 0);
        }
    }
    Ok(())
}

#[test]
fn both_passes_scan_the_touched_groups_as_the_brute_force_reference_does() {
    run_in_circuit_with_storage(|| {
        let mut runner = TestRunner::new(Config::with_cases(400));
        runner
            .run(&case(), |case| check_case(&case))
            .unwrap_or_else(|failure| panic!("{failure}"));
    });
}

// ---- Counters and passes on worked layouts ----

/// Six groups of two keys each, `A(v)` then `B(v, 1)`.
fn six_groups() -> Vec<Row> {
    (1..=6)
        .flat_map(|v| [row(a_key(v), v, 1), row(b_key(v, 1), v, 1)])
        .collect()
}

#[test]
fn positions_nobody_keeps_and_the_group_end_cost_no_value_weight_or_payload_decode() {
    run_in_circuit_with_storage(|| {
        // Old: A(1), B(1,1), A(2), B(2,1). Group 1 is touched, and the test
        // keeps only stream 1 (A).
        let old = snapshot(&[(
            vec![
                row(a_key(1), 1, 1),
                row(b_key(1, 1), 1, 1),
                row(a_key(2), 2, 1),
                row(b_key(2, 1), 2, 1),
            ],
            true,
        )]);
        for pass in PASSES {
            let ((visited, counts), reads) = reads_of(|| {
                run_session::<TwoLevelsIndex>(&old, &[group_of(1)], pass, of_streams(&[1])).unwrap()
            });
            assert_eq!(visited.len(), 1);
            assert_eq!(visited[0].positions, [a_key(1), b_key(1, 1)]);
            assert_eq!(visited[0].kept, [(a_key(1), vec![(1, 1)])]);

            // Positions: A(1) at open, B(1,1), and A(2), which ends the group.
            // Each costs a key decode. Only A(1) is taken, so one value, one
            // weight, and one payload are decoded. `Dlt` has no entry, so its
            // decoded source reads no memory run.
            assert_eq!(counts.positions, 3, "{pass:?}");
            assert_eq!(counts.payload_decodes_old, 1);
            assert_eq!(counts.logical_steps, 2);
            assert_eq!(
                reads,
                RunReads {
                    key_decodes: 3,
                    value_decodes: 1,
                    weight_decodes: 1,
                    ..RunReads::default()
                },
                "{pass:?}"
            );
        }
    });
}

/// `Old` is `six_groups`; groups 2 and 5 are touched. Positions in order: A1
/// B1 A2 B2 A3 B3 A4 B4 A5 B5 A6 B6 (a letter for the stream, a digit for the
/// group). The test keeps stream 1.
#[test]
fn seeking_and_stepping_pass_untouched_groups_with_the_same_outputs() {
    run_in_circuit_with_storage(|| {
        let old = snapshot(&[(six_groups(), true)]);
        let touched = [group_of(2), group_of(5)];
        let mut outputs = Vec::new();
        let mut measured = Vec::new();
        for pass in PASSES {
            let ((visited, counts), reads) = reads_of(|| {
                run_session::<TwoLevelsIndex>(&old, &touched, pass, of_streams(&[1])).unwrap()
            });
            outputs.push(visited);
            measured.push((counts, reads));
        }
        assert!(outputs.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(outputs[0].len(), 2);

        // Seek. Open on A1 (1 position). Group 2: the seek lands on A2
        // (position 2); the scan takes A2, steps to B2 (3) and A3 (4), which
        // ends the group. Group 5: the seek from A3 lands on A5 (5); the scan
        // steps to B5 (6) and A6 (7). Two seeks, four steps, seven positions
        // with a key decode each, two payloads.
        let (counts, reads) = &measured[0];
        assert_eq!(counts.groups, 2);
        // `Old`'s run cursors, and `Dlt`'s decoded entries (here none).
        assert_eq!(counts.cursor_opens, 2);
        assert_eq!(counts.logical_seeks, 2);
        assert_eq!(counts.logical_steps, 4);
        assert_eq!(counts.positions, 7);
        assert_eq!(counts.payload_decodes_old, 2);
        assert_eq!(
            *reads,
            RunReads {
                seeks: 2,
                key_decodes: 7,
                value_decodes: 2,
                weight_decodes: 2,
                ..RunReads::default()
            }
        );

        // Step. Group 2 steps A1, B1 to reach A2 (2 steps), then 2 steps end
        // the group. Group 5 steps A3, B3, A4, B4 to reach A5 (4 steps), then
        // 2. Ten steps, eleven positions, no seek.
        let (counts, reads) = &measured[1];
        assert_eq!(counts.logical_seeks, 0);
        assert_eq!((counts.logical_steps, counts.positions), (10, 11));
        assert_eq!(
            *reads,
            RunReads {
                key_decodes: 11,
                value_decodes: 2,
                weight_decodes: 2,
                ..RunReads::default()
            }
        );
    });
}

#[test]
fn a_group_is_scanned_contiguously_with_no_skip() {
    run_in_circuit_with_storage(|| {
        // Group 1 holds A(1) and three B entries, and nobody keeps any B.
        // The scan still reads a key at each of the five positions (the four
        // of the group and the one that ends it): skipping what nobody
        // requests is a deferred refinement.
        let old = snapshot(&[(
            vec![
                row(a_key(1), 1, 1),
                row(b_key(1, 1), 1, 1),
                row(b_key(1, 2), 1, 1),
                row(b_key(1, 3), 1, 1),
                row(a_key(2), 1, 1),
            ],
            true,
        )]);
        for pass in PASSES {
            let ((visited, counts), reads) = reads_of(|| {
                run_session::<TwoLevelsIndex>(&old, &[group_of(1)], pass, of_streams(&[1])).unwrap()
            });
            assert_eq!(visited[0].positions.len(), 4);
            assert_eq!((counts.logical_steps, counts.positions), (4, 5), "{pass:?}");
            assert_eq!(reads.key_decodes, 5);
            assert_eq!(reads.value_decodes, 1);
        }
    });
}

#[test]
fn a_taken_position_is_taken_once() {
    let old = snapshot(&[(vec![row(a_key(1), 7, 3)], false)]);
    let touched = [group_of(1)];
    let mut session = ScanSession::<TwoLevelsIndex>::new(&old, &[], &touched, Pass::Seek);
    assert_eq!(session.next_group(), Some(group_of(1).as_slice()));
    let first = session.take_and_decode().unwrap();
    assert_eq!((first.old, first.dlt.len()), (vec![(7, 3)], 0));
    let second = session.take_and_decode().unwrap();
    assert_eq!((second.old, second.dlt.len()), (vec![], 0));
    assert_eq!(session.counts().payload_decodes_old, 1);
    session.step();
    assert_eq!(session.key(), None);
    assert!(session.next_group().is_none());
}

#[test]
fn nothing_is_read_outside_the_touched_groups_and_an_empty_list_touches_no_group() {
    let old = snapshot(&[(six_groups(), false)]);
    let mut session = ScanSession::<TwoLevelsIndex>::new(&old, &[], &[], Pass::Seek);
    assert!(session.next_group().is_none());
    assert_eq!(session.key(), None);
    assert!(session.take_and_decode().is_err());
    assert_eq!(session.counts().groups, 0);

    // A group past the end of `Old` is entered and holds no position.
    let touched = [group_of(9)];
    for pass in PASSES {
        let (visited, counts) =
            run_session::<TwoLevelsIndex>(&old, &touched, pass, of_streams(&[1, 2])).unwrap();
        assert_eq!(visited[0].positions, Vec::<Vec<u8>>::new());
        assert_eq!(counts.groups, 1);
        assert_eq!(counts.payload_decodes_old, 0);
    }
}

// ---- Dlt as a source of the scan ----

fn decoded(folded: Vec<u8>, values: &[(u8, ZWeight)]) -> DecodedEntry<u8> {
    DecodedEntry {
        folded,
        values: values.to_vec(),
    }
}

/// `Old` is A(1), B(1,1), B(1,3), A(2). `Dlt` replaces A(1) (a pair), inserts
/// B(1,2) between Old's two B entries, and inserts B(1,4) and A(3), which `Old`
/// has no neighbour for. The scan of group 1 visits the keys of both sources in
/// key order, tells which source holds each, and hands `Old`'s and `Dlt`'s
/// values over apart.
#[test]
fn dlt_keys_interleave_with_olds_and_values_come_apart() {
    run_in_circuit_with_storage(|| {
        let old = snapshot(&[(
            vec![
                row(a_key(1), 1, 1),
                row(b_key(1, 1), 11, 1),
                row(b_key(1, 3), 13, 1),
                row(a_key(2), 2, 1),
            ],
            true,
        )]);
        let dlt = vec![
            decoded(a_key(1), &[(1, -1), (5, 1)]),
            decoded(b_key(1, 2), &[(12, 1)]),
            decoded(b_key(1, 4), &[(14, 1)]),
            decoded(a_key(3), &[(3, 1)]),
        ];
        for pass in PASSES {
            let touched = [group_of(1)];
            let mut session = ScanSession::<TwoLevelsIndex>::new(&old, &dlt, &touched, pass);
            assert_eq!(session.next_group(), Some(group_of(1).as_slice()));
            // (key, in Old, in Dlt, Old's values, Dlt's values)
            let mut seen = Vec::new();
            while let Some(key) = session.key() {
                let key = key.to_vec();
                let (in_old, in_dlt) = (session.in_old(), session.in_dlt());
                let decoded = session.take_and_decode().unwrap();
                let dlt_values: Vec<(u8, ZWeight)> = decoded
                    .dlt
                    .iter()
                    .map(|(payload, weight)| (**payload, *weight))
                    .collect();
                seen.push((key, in_old, in_dlt, decoded.old, dlt_values));
                session.step();
            }
            assert_eq!(
                seen,
                vec![
                    (a_key(1), true, true, vec![(1, 1)], vec![(1, -1), (5, 1)]),
                    (b_key(1, 1), true, false, vec![(11, 1)], vec![]),
                    (b_key(1, 2), false, true, vec![], vec![(12, 1)]),
                    (b_key(1, 3), true, false, vec![(13, 1)], vec![]),
                    (b_key(1, 4), false, true, vec![], vec![(14, 1)]),
                ],
                "{pass:?}"
            );
            let counts = session.counts();
            // Old's payloads are decoded where Old holds a key: A(1), B(1,1),
            // B(1,3). Dlt's were decoded before the session and cost nothing.
            assert_eq!(counts.payload_decodes_old, 3, "{pass:?}");
            // Positions: A(1) (both sources) at the seek, then B(1,1), B(1,2),
            // B(1,3), B(1,4), and A(2), which ends the group; two of them hold
            // `Dlt`'s entry alone.
            assert_eq!(counts.positions, 6, "{pass:?}");
            assert_eq!(counts.logical_steps, 5, "{pass:?}");
            assert_eq!(counts.cursor_opens, 2);
        }
    });
}

/// A touched group that `Old` lacks entirely is a group of `Dlt`'s keys alone,
/// and a seek that moves only `Dlt`'s source counts as a move.
#[test]
fn a_group_only_dlt_holds_is_scanned_and_its_positions_are_counted() {
    let old = snapshot(&[(vec![row(a_key(1), 1, 1), row(a_key(9), 9, 1)], false)]);
    let dlt = vec![
        decoded(a_key(5), &[(5, 1)]),
        decoded(b_key(5, 1), &[(51, 2)]),
    ];
    for pass in PASSES {
        let (visited, counts) = run_session_with::<TwoLevelsIndex>(
            &old,
            &dlt,
            &[group_of(5)],
            pass,
            of_streams(&[1, 2]),
        )
        .unwrap();
        assert_eq!(visited[0].positions, [a_key(5), b_key(5, 1)]);
        assert_eq!(visited[0].kept, [(a_key(5), vec![]), (b_key(5, 1), vec![])]);
        assert_eq!(
            visited[0].kept_dlt,
            [(a_key(5), vec![(5, 1)]), (b_key(5, 1), vec![(51, 2)])]
        );
        assert_eq!(counts.payload_decodes_old, 0);
        // Positions: A(1) at the opening, then (by the seek, or the step past
        // A(1)) `Dlt`'s A(5), then B(5,1), and A(9), which ends the group.
        assert_eq!(counts.positions, 4, "{pass:?}");
    }
}

// ---- Errors ----

#[test]
fn a_malformed_old_key_is_an_error() {
    // [1, 1, 5, 5] has no terminator before the id.
    let old = snapshot(&[(vec![row(vec![1, 1, 5, 5], 1, 1)], false)]);
    let error = run_session::<TwoLevelsIndex>(&old, &[group_of(1)], Pass::Seek, |_| true)
        .err()
        .unwrap();
    assert!(error.contains("malformed folded key"), "{error}");
}

#[test]
fn a_decode_error_stops_the_session() {
    // The old payload is empty, which the decoder rejects.
    let old = snapshot(&[(vec![(a_key(1), Vec::<u8>::new(), 1)], false)]);
    let result = run_session::<TwoLevelsIndex>(&old, &[group_of(1)], Pass::Seek, |_| true);
    assert_eq!(result.err(), Some("empty payload".to_string()));
}

#[test]
fn the_decoder_is_chosen_by_the_stream_id() {
    // A(1) is stream 1 and B(1, 1) is stream 2, which the definition cannot
    // decode. Keeping stream 1 alone never reaches that decoder.
    let old = snapshot(&[(vec![row(a_key(1), 1, 1), row(b_key(1, 1), 1, 1)], false)]);
    let touched = [group_of(1)];
    let (visited, _) =
        run_session::<StreamOneIndex>(&old, &touched, Pass::Seek, of_streams(&[1])).unwrap();
    assert_eq!(visited[0].kept.len(), 1);

    let error =
        run_session::<StreamOneIndex>(&old, &touched, Pass::Seek, of_streams(&[1, 2])).unwrap_err();
    assert_eq!(error, "unknown stream 2");
}

/// A position's net weight in `Old` is read without a payload decode: summed over the runs, and
/// zero where they cancel. A later `decoded` at the same position decodes the payloads once, as a
/// first `decoded` would have, with `Dlt`'s values there.
#[test]
fn old_weight_sums_the_runs_without_a_decode_and_decoded_still_works_after_it() {
    use super::super::reader::Position;

    let old = snapshot(&[
        (vec![row(a_key(1), 7, 2), row(a_key(2), 5, 1)], false),
        (vec![row(a_key(1), 8, 1), row(a_key(2), 5, -1)], false),
    ]);
    let dlt = [decoded(a_key(1), &[(9, 1)])];
    let touched = [group_of(1), group_of(2)];
    let mut session = ScanSession::<TwoLevelsIndex>::new(&old, &dlt, &touched, Pass::Seek);

    // A(1): two payloads of weights 2 and 1.
    assert!(session.next_group().is_some());
    {
        let mut position = Position::at(&mut session);
        assert_eq!(position.old_weight().unwrap(), 3);
        assert_eq!(
            position.old_weight().unwrap(),
            3,
            "a second read gives the same"
        );
    }
    assert_eq!(session.counts().payload_decodes_old, 0);
    session.step();

    // A(2): the runs cancel, so the weight is zero and nothing remains to decode.
    assert!(session.next_group().is_some());
    {
        let mut position = Position::at(&mut session);
        assert_eq!(position.old_weight().unwrap(), 0);
        assert_eq!(position.decoded().unwrap().old, vec![]);
    }
    assert_eq!(session.counts().payload_decodes_old, 0);

    // Decoding after the weight read: the same as decoding first, counted once.
    let mut session = ScanSession::<TwoLevelsIndex>::new(&old, &dlt, &touched, Pass::Seek);
    assert!(session.next_group().is_some());
    let mut position = Position::at(&mut session);
    position.old_weight().unwrap();
    let decoded_after = position.decoded().unwrap();
    assert_eq!(decoded_after.old, vec![(7, 2), (8, 1)]);
    assert_eq!(decoded_after.dlt, vec![(&9, 1)]);
    assert_eq!(position.old_weight().unwrap(), 3);
    drop(position);
    assert_eq!(session.counts().payload_decodes_old, 2);
}

// ---- Read-ahead ----

/// The rows of the groups `groups` of [`TWO_LEVELS`]: the A row, and `B_ROWS`
/// B rows each, in all enough rows for many blocks of a file run.
fn wide_groups(groups: std::ops::Range<u8>) -> Vec<Row> {
    const B_ROWS: u8 = 250;
    groups
        .flat_map(|a| {
            std::iter::once(row(a_key(a), a, 1))
                .chain((0..B_ROWS).map(move |b| row(b_key(a, b), b, 1)))
        })
        .collect()
}

/// Empties the buffer cache of every file run of `old`, so that its next read
/// reaches the device.
fn evict_file_runs(old: &SpineSnapshot<MergedIndexBatch>) {
    use crate::trace::Batch as _;
    let files = old
        .batches()
        .iter()
        .filter_map(|run| run.file_reader())
        .map(|file| file.file_id())
        .collect();
    crate::Runtime::buffer_cache()
        .expect("a runtime with storage has a buffer cache")
        .evict_files(&files);
}

/// A session reads the same positions, entries and counts, and makes the same
/// cursor reads, with or without a read-ahead; the read-ahead only asks the
/// device for the blocks of the touched groups ahead of its cursors. A group
/// that a run does not hold, and a run outside every touched group, request no
/// blocks.
#[test]
fn a_session_with_read_ahead_reads_what_one_without_reads() {
    run_in_circuit_with_storage(|| {
        let runs = vec![
            (wide_groups(0..60), true),
            // Holds only some groups: the others are absent from this run.
            (wide_groups(10..30), true),
            (vec![row(a_key(21), 9, 1), row(b_key(21, 3), 9, 1)], false),
        ];
        let old = snapshot(&runs);
        let touched: Vec<Vec<u8>> = [3, 4, 20, 21, 22, 40, 59].map(group_of).to_vec();

        for pass in PASSES {
            let mut results = Vec::new();
            for window in [0, 1, 4] {
                evict_file_runs(&old);
                let (result, reads) = reads_of(|| {
                    run_session_with_readahead::<TwoLevelsIndex>(
                        &old,
                        &[],
                        &touched,
                        pass,
                        of_streams(&[1, 2]),
                        window,
                    )
                    .unwrap()
                });
                results.push((window, result, reads));
            }
            let (_, plain, plain_reads) = &results[0];
            assert_eq!(plain_reads.prefetch_blocks, 0, "{pass:?}: window 0 is off");
            for (window, result, reads) in &results[1..] {
                assert_eq!(result, plain, "{pass:?}, window {window}");
                assert!(
                    reads.prefetch_blocks > 0,
                    "{pass:?}, window {window}: a cold scan asks for blocks"
                );
                // Every cursor read is the same; only the prefetch counters differ.
                let without_prefetch = RunReads {
                    prefetch_blocks: 0,
                    prefetch_waits: 0,
                    prefetch_wait_ns: 0,
                    ..*reads
                };
                let plain_without_prefetch = RunReads {
                    prefetch_blocks: 0,
                    prefetch_waits: 0,
                    prefetch_wait_ns: 0,
                    ..*plain_reads
                };
                assert_eq!(
                    without_prefetch, plain_without_prefetch,
                    "{pass:?}, window {window}"
                );
            }
        }
    });
}

#[test]
fn a_run_that_holds_none_of_the_touched_groups_requests_no_blocks() {
    run_in_circuit_with_storage(|| {
        // The run holds groups 40 to 59; the touched group, 5, is below its
        // smallest key, so its key range rules the run out before any block.
        let old = snapshot(&[(wide_groups(40..60), true)]);
        for pass in PASSES {
            evict_file_runs(&old);
            let (_, reads) = reads_of(|| {
                run_session_with_readahead::<TwoLevelsIndex>(
                    &old,
                    &[],
                    &[group_of(5)],
                    pass,
                    of_streams(&[1, 2]),
                    4,
                )
                .unwrap()
            });
            assert_eq!(reads.prefetch_blocks, 0, "{pass:?}");
        }
    });
}
