use std::collections::{BTreeMap, BTreeSet};

use proptest::{collection::vec, prelude::*};

use super::*;
use crate::{
    dynamic::DowncastTrait,
    trace::{
        BatchReader as DynamicBatchReader, Cursor,
        merged_index::{
            ColumnRef, Domain, FoldedKey, KeyDecoder, KeyEncoder, KeyTrie, MergedIndexBatch, Node,
            Pass, Payload, Placement, SessionCounts,
            run_merge::tests::{memory_run, snapshot},
        },
    },
    utils::{Tup2, Tup3},
};

// ---- Fixture: two one-byte levels, `A` at `a` (id 1) and `B` at `a.b` (id 2) ----

const A: u8 = 1;
const B: u8 = 2;

const TRIE: KeyTrie = KeyTrie {
    name: "Pairs",
    domains: &[
        Domain {
            name: "a",
            columns: &[
                ColumnRef {
                    relation: "A",
                    column: "a",
                },
                ColumnRef {
                    relation: "B",
                    column: "a",
                },
            ],
            width: 1,
        },
        Domain {
            name: "b",
            columns: &[ColumnRef {
                relation: "B",
                column: "b",
            }],
            width: 1,
        },
    ],
    children: &[Node {
        domain: "a",
        placements: &[Placement {
            relation: "A",
            via: &[],
            payload: Payload::All,
        }],
        children: &[Node {
            domain: "b",
            placements: &[Placement {
                relation: "B",
                via: &[],
                payload: Payload::All,
            }],
            children: &[],
        }],
    }],
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Key {
    A(u8),
    B(u8, u8),
}

/// An index of `A` and `B` whose payload is one stored byte.
struct Pairs;

impl MergedIndexDefinition for Pairs {
    type Key = Key;
    type Payload = u8;

    const TRIE: KeyTrie = TRIE;

    fn fold(key: &Key) -> FoldedKey {
        match key {
            Key::A(a) => KeyEncoder::new().field(1, a).finish(A),
            Key::B(a, b) => KeyEncoder::new().field(1, a).field(2, b).finish(B),
        }
    }

    fn unfold(bytes: &[u8]) -> Result<Key, String> {
        let (id, mut fields) = KeyDecoder::new(bytes)?;
        let a = fields.field(1)?;
        let key = match id {
            A => Key::A(a),
            B => Key::B(a, fields.field(2)?),
            _ => return Err(format!("unknown stream {id}")),
        };
        fields.finish()?;
        Ok(key)
    }

    fn decode_payload(_stream_id: u8, bytes: &[u8]) -> Result<u8, String> {
        bytes
            .first()
            .copied()
            .ok_or_else(|| "empty payload".to_string())
    }
}

// ---- Four readers, one of each static plan the Q3 circuit uses ----

/// Like `O⁻`: the `B` rows of the groups that `A` entries of `Dlt` touch, `(a, (b, p))`.
struct BByA;

impl ReaderDefinition for BByA {
    type Index = Pairs;
    type Key = u8;
    type Val = Tup2<u8, u8>;
    type Class = JoinPartner;
    type DeltaKey = u8;
    type DeltaVal = u8;
    const PARTNER_STREAM: Option<u8> = Some(B);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A);

    fn unfold(key: &Key, payload: &u8) -> Result<(u8, Tup2<u8, u8>), String> {
        match key {
            Key::B(a, b) => Ok((*a, Tup2(*b, *payload))),
            other => Err(format!("expected a B key, found {other:?}")),
        }
    }

    fn unfold_delta(key: &Key, payload: &u8) -> Result<(u8, u8), String> {
        match key {
            Key::A(a) => Ok((*a, *payload)),
            other => Err(format!("expected an A key, found {other:?}")),
        }
    }
}

/// Like `C⁺`: the `A` rows of the groups that `B` entries of `Dlt` touch, `(a, p)`, after
/// the transaction: `Old`'s rows and `Dlt`'s.
struct AFromB;

impl ReaderDefinition for AFromB {
    type Index = Pairs;
    type Key = u8;
    type Val = u8;
    type Class = JoinPartner;
    type DeltaKey = u8;
    type DeltaVal = Tup2<u8, u8>;
    const PARTNER_STREAM: Option<u8> = Some(A);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(B);

    fn unfold(key: &Key, payload: &u8) -> Result<(u8, u8), String> {
        match key {
            Key::A(a) => Ok((*a, *payload)),
            other => Err(format!("expected an A key, found {other:?}")),
        }
    }

    fn unfold_delta(key: &Key, payload: &u8) -> Result<(u8, Tup2<u8, u8>), String> {
        match key {
            Key::B(a, b) => Ok((*a, Tup2(*b, *payload))),
            other => Err(format!("expected a B key, found {other:?}")),
        }
    }
}

/// Like `L⁻`: the `B` rows at the `(a, b)` nodes that a join requested.
struct BAtPath;

impl ReaderDefinition for BAtPath {
    type Index = Pairs;
    type Key = Tup2<u8, u8>;
    type Val = u8;
    type Class = JoinPartner;
    type DeltaKey = Tup2<u8, u8>;
    type DeltaVal = u8;
    const PARTNER_STREAM: Option<u8> = Some(B);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;

    fn unfold(key: &Key, payload: &u8) -> Result<(Tup2<u8, u8>, u8), String> {
        match key {
            Key::B(a, b) => Ok((Tup2(*a, *b), *payload)),
            other => Err(format!("expected a B key, found {other:?}")),
        }
    }
}

/// Like `J⁺`: no stored partner, driven by the `B` entries of `Dlt` at the `(a, b)` node.
struct DerivedAtPath;

impl ReaderDefinition for DerivedAtPath {
    type Index = Pairs;
    type Key = Tup2<u8, u8>;
    type Val = u8;
    type Class = JoinPartner;
    type DeltaKey = Tup2<u8, u8>;
    type DeltaVal = u8;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(B);

    fn unfold_delta(key: &Key, payload: &u8) -> Result<(Tup2<u8, u8>, u8), String> {
        match key {
            Key::B(a, b) => Ok((Tup2(*a, *b), *payload)),
            other => Err(format!("expected a B key, found {other:?}")),
        }
    }
}

/// Like Q12's `O⁺`: driven by the `B` entries of `Dlt` at the `(a, b)` node, but a row asks
/// for its partner only if its payload is even (the stand-in for a predicate on the driving
/// row, which native evaluates below the join).
struct EvenPayloadsAtPath;

impl ReaderDefinition for EvenPayloadsAtPath {
    type Index = Pairs;
    type Key = Tup2<u8, u8>;
    type Val = u8;
    type Class = JoinPartner;
    type DeltaKey = Tup2<u8, u8>;
    type DeltaVal = u8;
    const PARTNER_STREAM: Option<u8> = Some(A);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(B);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_key: &Tup2<u8, u8>, payload: &u8) -> bool {
        payload % 2 == 0
    }

    fn unfold(key: &Key, payload: &u8) -> Result<(Tup2<u8, u8>, u8), String> {
        match key {
            Key::A(a) => Ok((Tup2(*a, 0), *payload)),
            other => Err(format!("expected an A key, found {other:?}")),
        }
    }

    fn unfold_delta(key: &Key, payload: &u8) -> Result<(Tup2<u8, u8>, u8), String> {
        match key {
            Key::B(a, b) => Ok((Tup2(*a, *b), *payload)),
            other => Err(format!("expected a B key, found {other:?}")),
        }
    }
}

/// Reverses the order of the keys: its driving delta must be refused.
struct Reversing;

impl ReaderDefinition for Reversing {
    type Index = Pairs;
    type Key = u8;
    type Val = u8;
    type Class = JoinPartner;
    type DeltaKey = u8;
    type DeltaVal = u8;
    const PARTNER_STREAM: Option<u8> = Some(A);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A);

    fn unfold(key: &Key, payload: &u8) -> Result<(u8, u8), String> {
        match key {
            Key::A(a) => Ok((u8::MAX - *a, *payload)),
            other => Err(format!("expected an A key, found {other:?}")),
        }
    }

    fn unfold_delta(key: &Key, payload: &u8) -> Result<(u8, u8), String> {
        Self::unfold(key, payload)
    }
}

type Row = (Vec<u8>, Vec<u8>, ZWeight);

fn row(key: Key, payload: u8, weight: ZWeight) -> Row {
    (Pairs::fold(&key).as_bytes().to_vec(), vec![payload], weight)
}

fn group_of(a: u8) -> Vec<u8> {
    KeyEncoder::new().field(1, &a).prefix()
}

fn path_of(a: u8, b: u8) -> Vec<u8> {
    KeyEncoder::new().field(1, &a).field(2, &b).prefix()
}

/// What the readers hold after one transaction.
struct Collected {
    b_by_a: Reader<BByA>,
    a_from_b: Reader<AFromB>,
    b_at_path: Reader<BAtPath>,
    derived: Reader<DerivedAtPath>,
    /// The driving deltas, which the readers do not own.
    delta_b_by_a: Delta<BByA>,
    delta_a_from_b: Delta<AFromB>,
    delta_derived: Delta<DerivedAtPath>,
    touched: Vec<Vec<u8>>,
    counts: SessionCounts,
}

/// Captures `dlt`, scans the touched groups of `old` and `dlt` once, routes each
/// position to the three stored readers, and then builds the driving deltas from the
/// decoded entries. `b_at_path` has no driving stream, so the test asks for the
/// `(a, b)` nodes that `requested_paths` lists.
fn collect_all(
    old: &[Vec<Row>],
    dlt: &[Row],
    requested_paths: &[(u8, u8)],
    pass: Pass,
) -> Result<Collected, String> {
    let old = snapshot::<Vec<u8>>(
        &old.iter()
            .map(|rows| (rows.clone(), false))
            .collect::<Vec<_>>(),
    );
    let dlt: MergedIndexBatch = memory_run(dlt);
    let mut b_by_a = Reader::<BByA>::new()?;
    let mut a_from_b = Reader::<AFromB>::new()?;
    let mut b_at_path = Reader::<BAtPath>::new()?;
    let mut derived = Reader::<DerivedAtPath>::new()?;
    for &(a, b) in requested_paths {
        b_at_path.request(&path_of(a, b))?;
    }

    let mut delta_b_by_a = Delta::<BByA>::new()?;
    let mut delta_a_from_b = Delta::<AFromB>::new()?;
    let mut delta_derived = Delta::<DerivedAtPath>::new()?;
    // `b_at_path` is driven by a join: requests only, and no delta to build.
    let captured = capture(
        &dlt,
        &mut [&mut b_by_a, &mut a_from_b, &mut b_at_path, &mut derived],
    )?;
    let mut session = ScanSession::<Pairs>::new(&old, &captured.decoded, &captured.touched, pass);
    while session.next_group().is_some() {
        while session.key().is_some() {
            {
                let mut position = Position::at(&mut session);
                route(
                    &mut position,
                    &mut [&mut b_by_a, &mut a_from_b, &mut b_at_path],
                )?;
            }
            session.step();
        }
    }
    let mut counts = session.counts();
    drop(session);
    counts.payload_decodes_dlt = captured.payload_decodes_dlt;
    build_deltas(
        captured.decoded,
        &mut [&mut delta_b_by_a, &mut delta_a_from_b, &mut delta_derived],
    )?;
    b_by_a.seal_partner()?;
    a_from_b.seal_partner()?;
    b_at_path.seal_partner()?;
    derived.seal_partner()?;
    Ok(Collected {
        b_by_a,
        a_from_b,
        b_at_path,
        derived,
        delta_b_by_a,
        delta_a_from_b,
        delta_derived,
        touched: captured.touched,
        counts,
    })
}

/// The rows of a batch or snapshot, with their weights, as its cursor yields them.
fn rows<K: DBData, V: DBData>(batch: &impl DynamicBatchReader<Time = ()>) -> Vec<(K, V, ZWeight)> {
    let mut cursor = batch.cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        while cursor.val_valid() {
            rows.push((
                cursor.key().downcast_checked::<K>().clone(),
                cursor.val().downcast_checked::<V>().clone(),
                *cursor.weight().downcast_checked::<ZWeight>(),
            ));
            cursor.step_val();
        }
        cursor.step_key();
    }
    rows
}

fn partner_rows<R: ReaderDefinition<Class = JoinPartner>>(
    reader: &Reader<R>,
) -> Vec<(R::Key, R::Val, ZWeight)> {
    rows(reader.partner().unwrap().inner())
}

fn requests_of<R: ReaderDefinition>(reader: &Reader<R>) -> Vec<Vec<u8>> {
    reader.requests().iter().map(<[u8]>::to_vec).collect()
}

// ---- Requests ----

#[test]
fn requests_move_forward_and_refuse_to_go_back() {
    let mut requests = Requests::default();
    for prefix in [[1, 2], [1, 2], [1, 5], [3, 0]] {
        requests.push(&prefix).unwrap();
    }
    // A repeat of the last request is ignored; going back is an error.
    assert_eq!(requests.len(), 3);
    assert!(requests.push(&[2, 0]).unwrap_err().contains("goes back"));

    // Group-level questions and path-level questions interleave in key order.
    assert!(!requests.has(&[0, 9]));
    assert!(requests.has_below(&[1]));
    assert!(requests.has(&[1, 2]));
    assert!(!requests.has(&[1, 3]));
    assert!(requests.has(&[1, 5]));
    assert!(!requests.has_below(&[2]));
    assert!(requests.has_below(&[3]));
    assert!(!requests.has_below(&[4]));
    assert!(requests.contains(&[1, 5]));
    assert!(!requests.contains(&[2, 0]));
    assert!(Requests::default().is_empty());
}

// ---- RowBuilder ----

/// One entry of `rows`, then its end.
fn entry(
    builder: &mut RowBuilder<JoinPartner, u8, i64>,
    rows: &[(u8, i64, ZWeight)],
) -> Result<(), String> {
    for &(key, value, weight) in rows {
        builder.push(key, value, weight)?;
    }
    builder.end_entry()
}

#[test]
fn a_row_builder_reorders_the_rows_of_one_entry_into_typed_order() {
    // Packed integers are little-endian, so the byte order of `256` (`00 01`) is below that of
    // `1` (`01 00`): `Dlt`'s `-old` (256) arrives before its `+new` (1), against the typed order.
    let mut builder = RowBuilder::<JoinPartner, u8, i64>::new();
    entry(&mut builder, &[(7, 256, -1), (7, 1, 1)]).unwrap();
    let batch = builder.finish().unwrap();
    assert_eq!(
        rows::<u8, i64>(batch.inner()),
        vec![(7, 1, 1), (7, 256, -1)]
    );
}

#[test]
fn an_old_row_replaced_by_a_dlt_pair_consolidates_to_the_new_row() {
    // `Old` has c5 (+1); `Dlt` has -c5 and +c5': three rows of one entry.
    let mut builder = RowBuilder::<JoinPartner, u8, i64>::new();
    entry(&mut builder, &[(5, 10, 1), (5, 10, -1), (5, 11, 1)]).unwrap();
    // A later entry of the same key, and then another key, in ascending order.
    entry(&mut builder, &[(5, 12, 2)]).unwrap();
    entry(&mut builder, &[(6, 1, 1)]).unwrap();
    // An entry whose rows all cancel leaves nothing, not even its key.
    entry(&mut builder, &[(8, 1, 1), (8, 1, -1)]).unwrap();
    entry(&mut builder, &[(9, 1, 1)]).unwrap();
    let batch = builder.finish().unwrap();
    assert_eq!(
        rows::<u8, i64>(batch.inner()),
        vec![(5, 11, 1), (5, 12, 2), (6, 1, 1), (9, 1, 1)]
    );
}

#[test]
fn a_row_builder_refuses_rows_of_different_entries_out_of_order() {
    let mut builder = RowBuilder::<JoinPartner, u8, i64>::new();
    entry(&mut builder, &[(5, 3, 1)]).unwrap();
    // A smaller key, a smaller value of the same key, and the same row again.
    for (key, value) in [(4, 1), (5, 2), (5, 3)] {
        let mut builder = RowBuilder::<JoinPartner, u8, i64>::new();
        entry(&mut builder, &[(5, 3, 1)]).unwrap();
        let error = entry(&mut builder, &[(key, value, 1)]).unwrap_err();
        assert!(error.contains("ascending order across entries"), "{error}");
    }
    // No sort rescues it: the earlier entry's rows were already pushed.
    entry(&mut builder, &[(5, 4, 1)]).unwrap();
}

#[test]
fn a_row_builder_refuses_more_than_three_rows_in_one_entry() {
    let mut builder = RowBuilder::<JoinPartner, u8, i64>::new();
    for value in 0..MAX_ROWS_PER_ENTRY as i64 {
        builder.push(1, value, 1).unwrap();
    }
    let error = builder.push(1, 99, 1).unwrap_err();
    assert!(error.contains("more than 3 rows"), "{error}");
}

#[test]
fn a_reader_checks_its_definition_against_the_trie() {
    // The widths follow from the trie: one tag and one value byte per field.
    assert_eq!(Reader::<BByA>::new().unwrap().request_width(), 2);
    assert_eq!(Reader::<AFromB>::new().unwrap().request_width(), 2);
    assert_eq!(Reader::<BAtPath>::new().unwrap().request_width(), 4);
    assert_eq!(Reader::<DerivedAtPath>::new().unwrap().request_width(), 4);

    /// A request node deeper than the stream's path.
    struct TooDeep;
    impl ReaderDefinition for TooDeep {
        type Index = Pairs;
        type Key = u8;
        type Val = u8;
        type Class = JoinPartner;
        type DeltaKey = u8;
        type DeltaVal = u8;
        const PARTNER_STREAM: Option<u8> = Some(A);
        const STATE: PartnerState = PartnerState::Before;
        const REQUEST_DEPTH: usize = 2;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    }
    assert!(
        Reader::<TooDeep>::new()
            .err()
            .unwrap()
            .contains("fewer than")
    );

    /// A stream the trie does not have.
    struct NoSuchStream;
    impl ReaderDefinition for NoSuchStream {
        type Index = Pairs;
        type Key = u8;
        type Val = u8;
        type Class = JoinPartner;
        type DeltaKey = u8;
        type DeltaVal = u8;
        const PARTNER_STREAM: Option<u8> = Some(9);
        const STATE: PartnerState = PartnerState::Before;
        const REQUEST_DEPTH: usize = 1;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    }
    assert!(
        Reader::<NoSuchStream>::new()
            .err()
            .unwrap()
            .contains("no stream 9")
    );
}

// ---- Driving deltas and requests ----

#[test]
fn stream_driven_readers_take_their_driving_deltas_and_requests_from_dlt() {
    let old = vec![vec![
        row(Key::A(1), 10, 1),
        row(Key::B(1, 1), 20, 1),
        row(Key::A(2), 11, 1),
        row(Key::B(2, 1), 23, 1),
    ]];
    // Replace `A(1)`'s payload and insert `B(3, 1)`; group 2 is untouched.
    let dlt = vec![
        row(Key::A(1), 10, -1),
        row(Key::A(1), 12, 1),
        row(Key::B(3, 1), 30, 1),
    ];
    let collected = collect_all(&old, &dlt, &[], Pass::Seek).unwrap();

    assert_eq!(collected.touched, [group_of(1), group_of(3)]);
    // `BByA` is driven by the `A` entries: group 1. `AFromB` by the `B` entries: group 3.
    assert_eq!(requests_of(&collected.b_by_a), [group_of(1)]);
    assert_eq!(requests_of(&collected.a_from_b), [group_of(3)]);
    assert_eq!(requests_of(&collected.derived), [path_of(3, 1)]);
    assert!(requests_of(&collected.b_at_path).is_empty());

    // Each driving delta is the `Dlt` batch of its stream, unfolded.
    let delta_a = collected.delta_b_by_a.into_batch().unwrap();
    assert_eq!(
        rows::<u8, u8>(delta_a.inner()),
        vec![(1, 10, -1), (1, 12, 1)]
    );
    let delta_b = collected.delta_a_from_b.into_batch().unwrap();
    assert_eq!(
        rows::<u8, Tup2<u8, u8>>(delta_b.inner()),
        vec![(3, Tup2(1, 30), 1)]
    );
    let delta_path = collected.delta_derived.into_batch().unwrap();
    assert_eq!(
        rows::<Tup2<u8, u8>, u8>(delta_path.inner()),
        vec![(Tup2(3, 1), 30, 1)]
    );
    // A join's driving delta holds no batch.
    assert!(Delta::<BAtPath>::new().err().unwrap().contains("is a join"));

    // The partner batches hold only the requested slice. `BByA` requests
    // group 1: its `B` row. `AFromB` requests group 3: `Old` has no `A(3)`.
    assert_eq!(partner_rows(&collected.b_by_a), vec![(1, Tup2(1, 20), 1)]);
    assert!(partner_rows(&collected.a_from_b).is_empty());
    // The `B(2, 1)` of the untouched group 2 is in no reader.
}

#[test]
fn an_entry_outside_every_request_is_dropped_unread() {
    let old = vec![vec![
        row(Key::A(1), 10, 1),
        row(Key::B(1, 1), 20, 1),
        row(Key::B(1, 2), 21, 1),
    ]];
    // `Dlt` touches group 1 through an `A` entry only. `BAtPath` requests
    // `(1, 2)` alone.
    let dlt = vec![row(Key::A(1), 11, 1)];
    let collected = collect_all(&old, &dlt, &[(1, 2)], Pass::Seek).unwrap();

    // `A(1)` is requested by nobody (`AFromB` is driven by `B` entries), and
    // of the two `B` entries only the requested `(1, 2)` and group 1's `B`
    // rows for `BByA` are kept: `BByA` keeps both, `BAtPath` only `(1, 2)`.
    assert!(partner_rows(&collected.a_from_b).is_empty());
    assert_eq!(
        partner_rows(&collected.b_by_a),
        vec![(1, Tup2(1, 20), 1), (1, Tup2(2, 21), 1)]
    );
    assert_eq!(
        partner_rows(&collected.b_at_path),
        vec![(Tup2(1, 2), 21, 1)]
    );
    // Payloads read: `B(1,1)` and `B(1,2)` for `BByA`, with `B(1,2)` shared by
    // `BAtPath`: two decodes, not three. `A(1)` is read by nobody.
    assert_eq!(collected.counts.payload_decodes_old, 2);
    // `Dlt`'s one entry drives `BByA`: one decode.
    assert_eq!(collected.counts.payload_decodes_dlt, 1);
}

#[test]
fn no_driving_change_means_no_rows_and_no_payload_read() {
    let old = vec![vec![row(Key::A(1), 10, 1), row(Key::B(1, 1), 20, 1)]];
    for pass in [Pass::Seek, Pass::Step] {
        let collected = collect_all(&old, &[], &[], pass).unwrap();
        assert!(collected.touched.is_empty());
        assert!(partner_rows(&collected.b_by_a).is_empty());
        assert!(partner_rows(&collected.a_from_b).is_empty());
        assert!(requests_of(&collected.b_by_a).is_empty());
        assert!(rows::<u8, u8>(collected.delta_b_by_a.into_batch().unwrap().inner()).is_empty());
        assert_eq!(collected.counts.groups, 0);
        assert_eq!(collected.counts.payload_decodes_old, 0);
        assert_eq!(collected.counts.payload_decodes_dlt, 0);
    }
}

#[test]
fn a_dlt_entry_nobody_drives_costs_no_decode() {
    // Only `BAtPath` has no driving stream; with `Dlt` entries of `A` and `B`,
    // each entry is decoded once if some reader drives it.
    let dlt = vec![row(Key::A(1), 10, 1), row(Key::B(1, 1), 20, 1)];
    let collected = collect_all(&[], &dlt, &[], Pass::Seek).unwrap();
    // `A(1)` drives `BByA`; `B(1,1)` drives `AFromB` and `DerivedAtPath`
    // (two readers, one decode).
    assert_eq!(collected.counts.payload_decodes_dlt, 2);
}

#[test]
fn a_request_filter_drops_the_entries_whose_rows_all_fail_it() {
    // Group 1 holds four `B` entries of `Dlt`: an odd row, an even row, a mixed pair
    // (`-22`, `+23`: one passes), and an odd pair. Only the passing entries request their group.
    let dlt = vec![
        row(Key::B(1, 1), 21, 1),
        row(Key::B(1, 2), 20, 1),
        row(Key::B(1, 3), 22, -1),
        row(Key::B(1, 3), 23, 1),
        row(Key::B(1, 4), 25, -1),
        row(Key::B(1, 4), 27, 1),
        row(Key::B(2, 1), 31, 1),
    ];
    let dlt: MergedIndexBatch = memory_run(&dlt);
    let mut filtered = Reader::<EvenPayloadsAtPath>::new().unwrap();
    let mut unfiltered = Reader::<DerivedAtPath>::new().unwrap();
    let captured = capture(&dlt, &mut [&mut filtered, &mut unfiltered]).unwrap();

    // The filtered reader requests group 1 once, through two entries; group 2's only entry
    // fails. The unfiltered reader requests every entry's node.
    assert_eq!(requests_of(&filtered), [group_of(1)]);
    assert_eq!(
        filtered.counts(),
        ReaderCounts {
            requests: 1,
            entries_filtered: 3,
            ..ReaderCounts::default()
        }
    );
    assert_eq!(
        requests_of(&unfiltered),
        [
            path_of(1, 1),
            path_of(1, 2),
            path_of(1, 3),
            path_of(1, 4),
            path_of(2, 1)
        ]
    );
    assert_eq!(unfiltered.counts().entries_filtered, 0);

    // The filter drops requests, not rows: the driving delta keeps every row.
    let mut delta = Delta::<EvenPayloadsAtPath>::new().unwrap();
    build_deltas(captured.decoded, &mut [&mut delta]).unwrap();
    assert_eq!(
        rows::<Tup2<u8, u8>, u8>(delta.into_batch().unwrap().inner()).len(),
        7
    );
}

#[test]
fn a_reader_counts_the_keys_it_kept_and_the_values_it_took() {
    let old = vec![vec![
        row(Key::A(1), 10, 1),
        row(Key::B(1, 1), 20, 1),
        row(Key::B(1, 2), 21, 1),
    ]];
    // `Dlt` replaces `A(1)`: `BByA` (driven by `A`) keeps both `B` entries of group 1, one
    // value each. `AFromB` has no request, so it keeps nothing.
    let dlt = vec![row(Key::A(1), 10, -1), row(Key::A(1), 12, 1)];
    let collected = collect_all(&old, &dlt, &[], Pass::Seek).unwrap();
    assert_eq!(
        collected.b_by_a.counts(),
        ReaderCounts {
            requests: 1,
            entries_filtered: 0,
            keys_kept: 2,
            values_taken: 2,
        }
    );
    assert_eq!(collected.a_from_b.counts(), ReaderCounts::default());
}

#[test]
fn a_delta_row_conversion_that_goes_back_is_an_error() {
    let dlt: MergedIndexBatch = memory_run(&[row(Key::A(1), 1, 1), row(Key::A(2), 1, 1)]);
    let mut reversing = Reader::<Reversing>::new().unwrap();
    let mut delta = Delta::<Reversing>::new().unwrap();
    // The capture only decodes and notes requests; the delta is built after the scan.
    let captured = capture(&dlt, &mut [&mut reversing]).unwrap();
    let error = build_deltas(captured.decoded, &mut [&mut delta]).unwrap_err();
    assert!(error.contains("ascending order"), "{error}");
}

#[test]
fn a_conversion_error_stops_the_collection() {
    // A reader that converts the wrong stream's entries.
    struct Wrong;
    impl ReaderDefinition for Wrong {
        type Index = Pairs;
        type Key = Tup2<u8, u8>;
        type Val = u8;
        type Class = JoinPartner;
        type DeltaKey = Tup2<u8, u8>;
        type DeltaVal = u8;
        const PARTNER_STREAM: Option<u8> = Some(A);
        const STATE: PartnerState = PartnerState::Before;
        const REQUEST_DEPTH: usize = 1;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A);

        fn unfold(key: &Key, payload: &u8) -> Result<(Tup2<u8, u8>, u8), String> {
            BAtPath::unfold(key, payload)
        }

        fn unfold_delta(key: &Key, payload: &u8) -> Result<(Tup2<u8, u8>, u8), String> {
            BAtPath::unfold(key, payload)
        }
    }
    let dlt: MergedIndexBatch = memory_run(&[row(Key::A(1), 1, 1)]);
    let mut wrong = Reader::<Wrong>::new().unwrap();
    let mut delta = Delta::<Wrong>::new().unwrap();
    let captured = capture(&dlt, &mut [&mut wrong]).unwrap();
    let error = build_deltas(captured.decoded, &mut [&mut delta]).unwrap_err();
    assert!(error.contains("expected a B key"), "{error}");
}

#[test]
fn a_derived_reader_takes_the_rows_the_routing_builds() {
    let mut derived = Reader::<DerivedAtPath>::new().unwrap();
    derived.push_row(Tup2(1, 2), 5, 3).unwrap();
    derived.push_row(Tup2(1, 2), 4, 1).unwrap();
    derived.end_entry().unwrap();
    derived.push_ordered_row(Tup2(2, 0), 1, 1).unwrap();
    assert!(derived.partner().is_err());
    derived.seal_partner().unwrap();
    assert_eq!(
        partner_rows(&derived),
        vec![(Tup2(1, 2), 4, 1), (Tup2(1, 2), 5, 3), (Tup2(2, 0), 1, 1)]
    );
    // A sealed reader takes no more rows.
    assert!(derived.push_row(Tup2(3, 0), 1, 1).is_err());
}

/// The accumulator of a SQL `SUM` with two counts, as an aggregate's input integral weighs a key.
type Sums = Tup3<ZWeight, ZWeight, ZWeight>;

/// Like Q18's `S⁺`: an aggregate's input integral, built by the hook, at the `a` node.
struct SumsAtA;

impl ReaderDefinition for SumsAtA {
    type Index = Pairs;
    type Key = u8;
    type Val = ();
    type Class = AggregateInput<Sums>;
    type DeltaKey = u8;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    const REQUEST_PATH_STREAM: Option<u8> = Some(A);
}

/// The key-only records of a sealed aggregate input, with their weights.
fn sums_of(reader: &SealedReader<SumsAtA>) -> Vec<(u8, Sums)> {
    let partner = reader.partner();
    let mut cursor = partner.inner().cursor();
    let mut records = Vec::new();
    while cursor.key_valid() {
        records.push((
            *cursor.key().downcast_checked::<u8>(),
            cursor.weight().downcast_checked::<Sums>().clone(),
        ));
        cursor.step_key();
    }
    records
}

#[test]
fn an_aggregate_input_reader_builds_native_key_only_records_with_a_tuple_weight() {
    let mut reader = Reader::<SumsAtA>::new().unwrap();
    // One entry holds both rows of key 1, which sum to nothing; key 2's rows sum to one record.
    reader.push_row(1, (), Tup3(5, 1, 1)).unwrap();
    reader.push_row(1, (), Tup3(-5, -1, -1)).unwrap();
    reader.end_entry().unwrap();
    reader.push_row(2, (), Tup3(7, 2, 2)).unwrap();
    reader.push_row(2, (), Tup3(1, 0, 0)).unwrap();
    reader.end_entry().unwrap();
    reader.push_row(3, (), Tup3(0, 1, 0)).unwrap();
    reader.end_entry().unwrap();
    let sealed = reader.into_sealed().unwrap();
    assert_eq!(
        sums_of(&sealed),
        vec![(2, Tup3(8, 2, 2)), (3, Tup3(0, 1, 0))]
    );
}

#[test]
fn an_aggregate_input_reader_refuses_rows_out_of_order_and_stored_entries() {
    let mut reader = Reader::<SumsAtA>::new().unwrap();
    reader.push_ordered_row(2, (), Tup3(1, 1, 1)).unwrap();
    reader.push_row(1, (), Tup3(1, 1, 1)).unwrap();
    assert!(reader.end_entry().is_err());

    // The index's entries carry a `ZWeight`, which has no meaning as a tuple weight, so a class
    // of hook-built rows refuses it.
    assert!(<AggregateInput<Sums> as ReaderClass<u8, ()>>::weight_of_index_entry(1).is_err());
    assert_eq!(
        <JoinPartner as ReaderClass<u8, u8>>::weight_of_index_entry(3),
        Ok(3)
    );
}

fn sealed_rows<R: ReaderDefinition<Class = JoinPartner>>(
    reader: &SealedReader<R>,
) -> Vec<(R::Key, R::Val, ZWeight)> {
    rows(reader.partner().inner())
}

/// Fails to compile unless `T` can be shared between threads.
fn assert_sync<T: Sync>() {}

#[test]
fn a_sealed_reader_keeps_its_requests_and_partner_and_is_sync() {
    assert_sync::<SealedReader<DerivedAtPath>>();

    let mut derived = Reader::<DerivedAtPath>::new().unwrap();
    derived.request(&[1, 2]).unwrap();
    derived.request(&[1, 3]).unwrap();
    derived.push_ordered_row(Tup2(1, 2), 5, 3).unwrap();
    derived.push_ordered_row(Tup2(2, 0), 1, 1).unwrap();
    // The partner batch is still open, and `into_sealed` seals it.
    let sealed = derived.into_sealed().unwrap();
    assert_eq!(
        sealed.requests().iter().collect::<Vec<_>>(),
        vec![&[1u8, 2][..], &[1, 3][..]]
    );
    assert!(sealed.requests().contains(&[1, 3]));
    assert!(!sealed.requests().contains(&[9]));
    assert_eq!(
        sealed_rows(&sealed),
        vec![(Tup2(1, 2), 5, 3), (Tup2(2, 0), 1, 1)]
    );

    // A reader that was already sealed passes through unchanged.
    let mut already = Reader::<DerivedAtPath>::new().unwrap();
    already.push_ordered_row(Tup2(1, 2), 5, 3).unwrap();
    already.seal_partner().unwrap();
    assert_eq!(
        sealed_rows(&already.into_sealed().unwrap()),
        vec![(Tup2(1, 2), 5, 3)]
    );
}

// ---- Before and after readers ----

/// `Old` has `A(1)`, `A(2)`, and `B(1, 1)`. `Dlt` replaces `A(1)`, inserts `A(3)` and
/// the `B` rows that request groups 1 to 3 of `AFromB`, and an `A` entry that
/// drives `BByA` at groups 1 and 3. The after reader `AFromB` holds `Old`'s rows
/// and `Dlt`'s (a replaced row consolidates to the new one, and a key only `Dlt`
/// holds is a position of its own). The before reader `BByA` holds `Old`'s `B`
/// rows only: it never sees a row of `Dlt`.
#[test]
fn an_after_reader_holds_olds_rows_and_dlts_and_a_before_reader_olds_alone() {
    let old = vec![vec![
        row(Key::A(1), 10, 1),
        row(Key::B(1, 1), 11, 1),
        row(Key::A(2), 20, 1),
    ]];
    let dlt = vec![
        row(Key::A(1), 10, -1),
        row(Key::A(1), 12, 1),
        row(Key::B(1, 2), 14, 1),
        row(Key::B(2, 1), 21, 1),
        row(Key::A(3), 30, 1),
        row(Key::B(3, 1), 31, 1),
    ];
    for pass in [Pass::Seek, Pass::Step] {
        let collected = collect_all(&old, &dlt, &[], pass).unwrap();
        assert_eq!(
            requests_of(&collected.a_from_b),
            [group_of(1), group_of(2), group_of(3)]
        );
        assert_eq!(
            partner_rows(&collected.a_from_b),
            vec![(1, 12, 1), (2, 20, 1), (3, 30, 1)],
            "{pass:?}"
        );
        // Groups 1 and 3 have `A` entries in `Dlt`; group 1 alone has a `B` row in `Old`.
        assert_eq!(requests_of(&collected.b_by_a), [group_of(1), group_of(3)]);
        assert_eq!(
            partner_rows(&collected.b_by_a),
            vec![(1, Tup2(1, 11), 1)],
            "{pass:?}"
        );
        // `Old`'s payloads decoded: A(1), A(2) for the after reader and B(1,1) for the
        // before reader. `Dlt`'s: every entry here is driven or read after, once each.
        assert_eq!(collected.counts.payload_decodes_old, 3, "{pass:?}");
        assert_eq!(collected.counts.payload_decodes_dlt, 6, "{pass:?}");
    }
}

/// An after reader keeps a key that only `Dlt` holds, and a `Dlt` weight that
/// cancels `Old`'s leaves no row.
#[test]
fn an_after_row_that_dlt_cancels_leaves_nothing_and_a_dlt_only_row_is_kept() {
    let old = vec![vec![row(Key::A(1), 10, 1)]];
    let dlt = vec![
        row(Key::A(1), 10, -1),
        row(Key::B(1, 1), 5, 1),
        row(Key::B(2, 1), 6, 1),
        row(Key::A(2), 20, 2),
    ];
    let collected = collect_all(&old, &dlt, &[], Pass::Seek).unwrap();
    assert_eq!(partner_rows(&collected.a_from_b), vec![(2, 20, 2)]);
}

// ---- Against a brute force ----

/// The summed weight of each `(key, payload)` over `runs`, zero sums dropped.
fn consolidate<'a>(runs: impl IntoIterator<Item = &'a Vec<Row>>) -> BTreeMap<(Key, u8), ZWeight> {
    let mut sums = BTreeMap::<(Vec<u8>, u8), ZWeight>::new();
    for (key, payload, weight) in runs.into_iter().flatten() {
        *sums.entry((key.clone(), payload[0])).or_default() += weight;
    }
    sums.into_iter()
        .filter(|(_, weight)| *weight != 0)
        .map(|((key, payload), weight)| ((Pairs::unfold(&key).unwrap(), payload), weight))
        .collect()
}

fn group_value(key: &Key) -> u8 {
    match key {
        Key::A(a) | Key::B(a, _) => *a,
    }
}

fn summed<K: DBData, V: DBData>(rows: Vec<(K, V, ZWeight)>) -> BTreeMap<(K, V), ZWeight> {
    let mut sums = BTreeMap::new();
    for (k, v, weight) in rows {
        *sums.entry((k, v)).or_default() += weight;
    }
    sums.retain(|_, weight| *weight != 0);
    sums
}

fn raw_key() -> impl Strategy<Value = Key> {
    prop_oneof![
        (0u8..4).prop_map(Key::A),
        (0u8..4, 0u8..3).prop_map(|(a, b)| Key::B(a, b)),
    ]
}

/// A logical `Old` (each key holds one payload with weight 1 or 2), split at random into two
/// runs, and a `Dlt` that replaces, deletes, or inserts some keys: for each changed key, `-old`
/// if it has one and `+new` if it gets one. A folded key then yields at most three rows (its `Old`
/// row and `Dlt`'s pair), as the index guarantees.
fn old_runs_and_dlt() -> impl Strategy<Value = (Vec<Vec<Row>>, Vec<Row>)> {
    let old = proptest::collection::btree_map(raw_key(), (0u8..3, 1i64..=2, any::<bool>()), 0..10);
    let changes = proptest::collection::btree_map(raw_key(), proptest::option::of(0u8..3), 0..8);
    (old, changes).prop_map(|(old, changes)| {
        let mut runs = vec![Vec::new(), Vec::new()];
        for (key, (payload, weight, second)) in &old {
            runs[usize::from(*second)].push(row(key.clone(), *payload, *weight));
        }
        let mut dlt = Vec::new();
        for (key, new) in changes {
            if let Some((payload, weight, _)) = old.get(&key) {
                dlt.push(row(key.clone(), *payload, -*weight));
            }
            if let Some(payload) = new {
                dlt.push(row(key, payload, 1));
            }
        }
        (runs, dlt)
    })
}

proptest! {
    /// Every reader's requests, driving delta, and partner batch equal what a
    /// brute force over the consolidated `Old` and `Dlt` gives, whatever the
    /// split of `Old` into runs and the pass.
    #[test]
    fn readers_match_a_brute_force(
        (old, dlt) in old_runs_and_dlt(),
        paths in vec((0u8..4, 0u8..3), 0..4),
        step_pass in any::<bool>(),
    ) {
        let mut paths = paths;
        paths.sort_unstable();
        paths.dedup();
        let pass = if step_pass { Pass::Step } else { Pass::Seek };
        let collected = collect_all(&old, &dlt, &paths, pass).unwrap();
        let old_entries = consolidate(&old);
        let dlt_entries = consolidate([&dlt]);

        let touched: BTreeSet<u8> = dlt_entries.keys().map(|(key, _)| group_value(key)).collect();
        prop_assert_eq!(
            collected.touched.clone(),
            touched.iter().map(|a| group_of(*a)).collect::<Vec<_>>()
        );

        // `BByA`: driven by `A` entries; keeps `B` rows of the groups they touch.
        let a_groups: BTreeSet<u8> = dlt_entries
            .keys()
            .filter(|(key, _)| matches!(key, Key::A(_)))
            .map(|(key, _)| group_value(key))
            .collect();
        prop_assert_eq!(
            requests_of(&collected.b_by_a),
            a_groups.iter().map(|a| group_of(*a)).collect::<Vec<_>>()
        );
        let expected_b_by_a: Vec<_> = old_entries
            .iter()
            .filter_map(|((key, payload), weight)| match key {
                Key::B(a, b) if a_groups.contains(a) => Some((*a, Tup2(*b, *payload), *weight)),
                _ => None,
            })
            .collect();
        prop_assert_eq!(summed(partner_rows(&collected.b_by_a)), summed(expected_b_by_a));
        let expected_delta_a: Vec<_> = dlt_entries
            .iter()
            .filter_map(|((key, payload), weight)| match key {
                Key::A(a) => Some((*a, *payload, *weight)),
                _ => None,
            })
            .collect();
        prop_assert_eq!(
            summed(rows::<u8, u8>(collected.delta_b_by_a.into_batch().unwrap().inner())),
            summed(expected_delta_a)
        );

        // `AFromB`: driven by `B` entries; keeps `A` rows of the groups they touch.
        let b_groups: BTreeSet<u8> = dlt_entries
            .keys()
            .filter(|(key, _)| matches!(key, Key::B(..)))
            .map(|(key, _)| group_value(key))
            .collect();
        prop_assert_eq!(
            requests_of(&collected.a_from_b),
            b_groups.iter().map(|a| group_of(*a)).collect::<Vec<_>>()
        );
        // `AFromB` reads the after state: `Old`'s rows and `Dlt`'s, summed.
        let expected_a_from_b: Vec<_> = old_entries
            .iter()
            .chain(dlt_entries.iter())
            .filter_map(|((key, payload), weight)| match key {
                Key::A(a) if b_groups.contains(a) => Some((*a, *payload, *weight)),
                _ => None,
            })
            .collect();
        prop_assert_eq!(summed(partner_rows(&collected.a_from_b)), summed(expected_a_from_b));

        // `BAtPath`: the requested `(a, b)` nodes, kept only in touched groups.
        let expected_b_at_path: Vec<_> = old_entries
            .iter()
            .filter_map(|((key, payload), weight)| match key {
                Key::B(a, b) if touched.contains(a) && paths.contains(&(*a, *b)) => {
                    Some((Tup2(*a, *b), *payload, *weight))
                }
                _ => None,
            })
            .collect();
        prop_assert_eq!(summed(partner_rows(&collected.b_at_path)), summed(expected_b_at_path));

        // `DerivedAtPath`: requests at the `(a, b)` node of each `B` entry.
        let b_paths: BTreeSet<(u8, u8)> = dlt_entries
            .keys()
            .filter_map(|(key, _)| match key {
                Key::B(a, b) => Some((*a, *b)),
                Key::A(_) => None,
            })
            .collect();
        prop_assert_eq!(
            requests_of(&collected.derived),
            b_paths.iter().map(|(a, b)| path_of(*a, *b)).collect::<Vec<_>>()
        );
    }
}

// ---- Shared readers: one partner side, several request sources ----

mod shared_readers {
    use super::*;
    use crate::trace::merged_index::{
        PartnerDefinition, RequestSource, SealedSharedReader, SharedReader, SourceCounts,
        require_requested,
    };

    /// The partner side of every reader here is `BByA`'s: the `B` rows of the groups requested,
    /// before the transaction, at the group node. The readers below differ in the request side.
    ///
    /// A reader driven by the `A` entries whose payload is even. Its driving rows are `(a, p)`.
    struct EvenBByA;

    impl ReaderDefinition for EvenBByA {
        type Index = Pairs;
        type Key = u8;
        type Val = Tup2<u8, u8>;
        type Class = JoinPartner;
        type DeltaKey = u8;
        type DeltaVal = u8;
        const PARTNER_STREAM: Option<u8> = Some(B);
        const STATE: PartnerState = PartnerState::Before;
        const REQUEST_DEPTH: usize = 1;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A);
        const FILTERS_REQUESTS: bool = true;

        fn requests_row(_key: &u8, payload: &u8) -> bool {
            payload.is_multiple_of(2)
        }

        fn unfold(key: &Key, payload: &u8) -> Result<(u8, Tup2<u8, u8>), String> {
            BByA::unfold(key, payload)
        }

        fn unfold_delta(key: &Key, payload: &u8) -> Result<(u8, u8), String> {
            <BByA as ReaderDefinition>::unfold_delta(key, payload)
        }
    }

    /// The same, for odd payloads, and with different driving rows, `(a, (p, p))`.
    struct OddBByA;

    impl ReaderDefinition for OddBByA {
        type Index = Pairs;
        type Key = u8;
        type Val = Tup2<u8, u8>;
        type Class = JoinPartner;
        type DeltaKey = u8;
        type DeltaVal = Tup2<u8, u8>;
        const PARTNER_STREAM: Option<u8> = Some(B);
        const STATE: PartnerState = PartnerState::Before;
        const REQUEST_DEPTH: usize = 1;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A);
        const FILTERS_REQUESTS: bool = true;

        fn requests_row(_key: &u8, value: &Tup2<u8, u8>) -> bool {
            value.0 % 2 == 1
        }

        fn unfold(key: &Key, payload: &u8) -> Result<(u8, Tup2<u8, u8>), String> {
            BByA::unfold(key, payload)
        }

        fn unfold_delta(key: &Key, payload: &u8) -> Result<(u8, Tup2<u8, u8>), String> {
            <BByA as ReaderDefinition>::unfold_delta(key, payload).map(|(a, p)| (a, Tup2(p, p)))
        }
    }

    /// `OddBByA`'s request side alone, implemented directly: no partner side, so it is no
    /// `ReaderDefinition`.
    struct OddA;

    impl RequestSource for OddA {
        type Index = Pairs;
        type DeltaKey = u8;
        type DeltaVal = Tup2<u8, u8>;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A);
        const FILTERS_REQUESTS: bool = true;

        fn requests_row(_key: &u8, value: &Tup2<u8, u8>) -> bool {
            value.0 % 2 == 1
        }

        fn unfold_delta(key: &Key, payload: &u8) -> Result<(u8, Tup2<u8, u8>), String> {
            <OddBByA as ReaderDefinition>::unfold_delta(key, payload)
        }
    }

    /// A source whose requests the hook computes during the scan.
    struct HookRequests;

    impl RequestSource for HookRequests {
        type Index = Pairs;
        type DeltaKey = u8;
        type DeltaVal = u8;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    }

    /// `old`'s rows in groups 1 to 5: `A(a)` holds `10 + a`, and `B(a, 1)` and `B(a, 2)` hold
    /// `20 + a` and `30 + a`.
    fn five_groups() -> Vec<Vec<Row>> {
        let mut rows = Vec::new();
        for a in 1..=5 {
            rows.push(row(Key::A(a), 10 + a, 1));
            rows.push(row(Key::B(a, 1), 20 + a, 1));
            rows.push(row(Key::B(a, 2), 30 + a, 1));
        }
        vec![rows]
    }

    /// `Dlt`'s `A` entries: group 1 gets an even payload, group 2 an odd one, group 3 replaces
    /// the odd payload 13 by the even 4 (an entry that both filters pass), and group 4 gets an
    /// odd payload. Group 5 is untouched.
    fn mixed_parity_dlt() -> Vec<Row> {
        vec![
            row(Key::A(1), 2, 1),
            row(Key::A(2), 3, 1),
            row(Key::A(3), 13, -1),
            row(Key::A(3), 4, 1),
            row(Key::A(4), 7, 1),
        ]
    }

    /// Scans the touched groups of `old` and `dlt` once, routing each position to `readers`.
    fn route_all(
        old: &[Vec<Row>],
        captured: &Captured<u8>,
        readers: &mut [&mut dyn StoredReader<Pairs>],
        pass: Pass,
    ) -> Result<(), String> {
        let old = snapshot::<Vec<u8>>(
            &old.iter()
                .map(|rows| (rows.clone(), false))
                .collect::<Vec<_>>(),
        );
        let mut session =
            ScanSession::<Pairs>::new(&old, &captured.decoded, &captured.touched, pass);
        while session.next_group().is_some() {
            while session.key().is_some() {
                route(&mut Position::at(&mut session), readers)?;
                session.step();
            }
        }
        Ok(())
    }

    /// Captures `dlt` for the sources of `shared`, then routes the scan to it, and seals its
    /// partner batch. The hook's requests, if any, are pushed by the caller beforehand.
    fn scan_shared<P: PartnerDefinition<Index = Pairs>>(
        old: &[Vec<Row>],
        dlt: &[Row],
        shared: &mut SharedReader<P>,
        pass: Pass,
    ) -> Result<Captured<u8>, String> {
        let dlt: MergedIndexBatch = memory_run(dlt);
        let mut sources: Vec<&mut dyn DeltaReader<Pairs>> = shared
            .sources_mut()
            .iter_mut()
            .map(|source| source as &mut dyn DeltaReader<Pairs>)
            .collect();
        let captured = capture(&dlt, &mut sources)?;
        route_all(old, &captured, &mut [&mut *shared], pass)?;
        shared.seal_partner()?;
        Ok(captured)
    }

    /// The same for one ordinary reader.
    fn scan_reader<R: ReaderDefinition<Index = Pairs>>(
        old: &[Vec<Row>],
        dlt: &[Row],
        reader: &mut Reader<R>,
        pass: Pass,
    ) -> Result<Captured<u8>, String> {
        let dlt: MergedIndexBatch = memory_run(dlt);
        let captured = capture(&dlt, &mut [&mut *reader])?;
        route_all(old, &captured, &mut [&mut *reader], pass)?;
        reader.seal_partner()?;
        Ok(captured)
    }

    /// A shared reader with the even source (a blanket-implemented `ReaderDefinition`) and the odd
    /// source (implemented directly), and the two readers that it replaces. Checks that it keeps
    /// the union of what the two keep, and that each source asks for what its reader asks for.
    fn assert_shared_matches_separate(old: &[Vec<Row>], dlt: &[Row], pass: Pass) {
        let mut even = Reader::<EvenBByA>::new().unwrap();
        let mut odd = Reader::<OddBByA>::new().unwrap();
        scan_reader(old, dlt, &mut even, pass).unwrap();
        scan_reader(old, dlt, &mut odd, pass).unwrap();

        let mut shared = SharedReader::<EvenBByA>::new().unwrap();
        let even_id = shared.add_source::<EvenBByA>().unwrap();
        let odd_id = shared.add_source::<OddA>().unwrap();
        let captured = scan_shared(old, dlt, &mut shared, pass).unwrap();

        // Each source asks for what its separate reader asks for, and counts the same.
        assert_eq!(
            shared.source(even_id).requests().iter().collect::<Vec<_>>(),
            even.requests().iter().collect::<Vec<_>>()
        );
        assert_eq!(
            shared.source(odd_id).requests().iter().collect::<Vec<_>>(),
            odd.requests().iter().collect::<Vec<_>>()
        );
        assert_eq!(
            shared.source_counts(even_id),
            SourceCounts {
                requests: even.counts().requests,
                entries_filtered: even.counts().entries_filtered
            }
        );
        assert_eq!(
            shared.source_counts(odd_id),
            SourceCounts {
                requests: odd.counts().requests,
                entries_filtered: odd.counts().entries_filtered
            }
        );

        // The reader keeps the union of the rows the two keep.
        let mut union = summed(partner_rows(&even));
        union.extend(summed(partner_rows(&odd)));
        let shared_rows = summed(rows::<u8, Tup2<u8, u8>>(shared.partner().unwrap().inner()));
        assert_eq!(shared_rows, union, "{pass:?}");

        // The shared counts: distinct requests of the union, the filtered entries of both.
        let counts = shared.counts();
        let mut requested: BTreeSet<Vec<u8>> = requests_of(&even).into_iter().collect();
        requested.extend(requests_of(&odd));
        assert_eq!(counts.requests, requested.len() as u64);
        assert_eq!(
            counts.entries_filtered,
            even.counts().entries_filtered + odd.counts().entries_filtered
        );

        // The driving deltas keep their own row types, and the request filters drop no row.
        let mut delta_even = Delta::<EvenBByA>::new().unwrap();
        let mut delta_odd = Delta::<OddA>::new().unwrap();
        build_deltas(captured.decoded, &mut [&mut delta_even, &mut delta_odd]).unwrap();
        let even_rows = rows::<u8, u8>(delta_even.into_batch().unwrap().inner());
        let odd_rows = rows::<u8, Tup2<u8, u8>>(delta_odd.into_batch().unwrap().inner());
        assert_eq!(
            even_rows,
            odd_rows
                .into_iter()
                .map(|(a, Tup2(payload, _), weight)| (a, payload, weight))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_shared_reader_with_two_stream_sources_keeps_the_union_of_two_readers() {
        let old = five_groups();
        let dlt = mixed_parity_dlt();
        for pass in [Pass::Seek, Pass::Step] {
            assert_shared_matches_separate(&old, &dlt, pass);
        }

        // Spelled out: the even source asks for groups 1 and 3, the odd one for 2, 3, and 4.
        let mut shared = SharedReader::<EvenBByA>::new().unwrap();
        let even = shared.add_source::<EvenBByA>().unwrap();
        let odd = shared.add_source::<OddA>().unwrap();
        scan_shared(&old, &dlt, &mut shared, Pass::Seek).unwrap();
        let requests = |id| {
            shared
                .source(id)
                .requests()
                .iter()
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>()
        };
        assert_eq!(requests(even), [group_of(1), group_of(3)]);
        assert_eq!(requests(odd), [group_of(2), group_of(3), group_of(4)]);
        // Group 3 is asked for twice and copied once: four distinct requests, and the eight `B`
        // rows of groups 1 to 4 (two keys each) are the reader's keys and values.
        assert_eq!(
            shared.counts(),
            ReaderCounts {
                requests: 4,
                entries_filtered: 3,
                keys_kept: 8,
                values_taken: 8,
            }
        );
        assert_eq!(
            shared.source_counts(even),
            SourceCounts {
                requests: 2,
                entries_filtered: 2
            }
        );
        assert_eq!(
            shared.source_counts(odd),
            SourceCounts {
                requests: 3,
                entries_filtered: 1
            }
        );
    }

    proptest! {
        #[test]
        fn a_shared_reader_matches_its_separate_readers(
            (old, dlt) in old_runs_and_dlt(),
            step_pass in any::<bool>(),
        ) {
            let pass = if step_pass { Pass::Step } else { Pass::Seek };
            assert_shared_matches_separate(&old, &dlt, pass);
        }
    }

    #[test]
    fn a_stream_source_and_a_join_source_are_answered_as_a_union() {
        let old = five_groups();
        // Group 1: an odd entry, which the even source does not request. Group 3: an even entry.
        // Group 5: a `B` entry that drives nothing, so the scan visits the group.
        let dlt = vec![
            row(Key::A(1), 3, 1),
            row(Key::A(3), 4, 1),
            row(Key::B(5, 3), 9, 1),
        ];
        let mut shared = SharedReader::<EvenBByA>::new().unwrap();
        let even = shared.add_source::<EvenBByA>().unwrap();
        let hook = shared.add_source::<HookRequests>().unwrap();
        // The hook's groups come before and after the stream source's group 3.
        shared.source_mut(hook).request(&group_of(1)).unwrap();
        shared.source_mut(hook).request(&group_of(5)).unwrap();
        scan_shared(&old, &dlt, &mut shared, Pass::Seek).unwrap();

        assert_eq!(shared.source(even).requests().len(), 1);
        assert_eq!(shared.source(hook).requests().len(), 2);
        let both_b_rows = |a: u8| [(a, Tup2(1, 20 + a), 1), (a, Tup2(2, 30 + a), 1)];
        assert_eq!(
            rows::<u8, Tup2<u8, u8>>(shared.partner().unwrap().inner()),
            [1, 3, 5]
                .into_iter()
                .flat_map(both_b_rows)
                .collect::<Vec<_>>()
        );

        // One list could not hold them: it takes requests in ascending order only.
        let mut single = Requests::default();
        single.push(&group_of(3)).unwrap();
        assert!(single.push(&group_of(1)).unwrap_err().contains("goes back"));

        // The union answers a question by search too, and is `Sync` once sealed.
        assert!(shared.contains(&group_of(1)) && shared.contains(&group_of(3)));
        assert!(!shared.contains(&group_of(2)));
        assert_sync::<SealedSharedReader<EvenBByA>>();
    }

    #[test]
    fn a_source_is_checked_against_the_partner_when_it_is_added() {
        // A hook's prefix must have the request node's width (a tag and a value byte), and only a
        // join source takes requests from the hook.
        let mut shared = SharedReader::<EvenBByA>::new().unwrap();
        let even = shared.add_source::<EvenBByA>().unwrap();
        let hook = shared.add_source::<HookRequests>().unwrap();
        assert_eq!(shared.request_width(), Some(2));
        assert!(
            shared
                .source_mut(hook)
                .request(&path_of(1, 2))
                .unwrap_err()
                .contains("has 4 bytes, but the request node has 2")
        );
        assert!(
            shared
                .source_mut(hook)
                .request(&[])
                .unwrap_err()
                .contains("has 0 bytes")
        );
        assert!(
            shared
                .source_mut(even)
                .request(&group_of(1))
                .unwrap_err()
                .contains("only a source driven by a join")
        );

        // A reader with no partner stream takes its width from its first source.
        struct NoPartner;
        impl PartnerDefinition for NoPartner {
            type Index = Pairs;
            type Key = u8;
            type Val = u8;
            type Class = JoinPartner;
            const PARTNER_STREAM: Option<u8> = None;
            const STATE: PartnerState = PartnerState::Before;
            const REQUEST_DEPTH: usize = 2;
        }
        // The `B` entries at the `(a, b)` node, as `DerivedAtPath` is driven.
        struct PathsOfB;
        impl RequestSource for PathsOfB {
            type Index = Pairs;
            type DeltaKey = u8;
            type DeltaVal = u8;
            const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(B);
        }
        let mut hookless = SharedReader::<NoPartner>::new().unwrap();
        assert!(
            hookless
                .add_source::<HookRequests>()
                .err()
                .unwrap()
                .contains("needs a partner stream")
        );
        hookless.add_source::<PathsOfB>().unwrap();
        assert_eq!(hookless.request_width(), Some(4));
    }

    // A trie that branches below the root, so that two streams can differ above a request node:
    // `A` at `a`, `B` at `a.b`, and `C` at `a.c`.
    const BRANCHING_TRIE: KeyTrie = KeyTrie {
        name: "Branching",
        domains: &[
            Domain {
                name: "a",
                columns: &[
                    ColumnRef {
                        relation: "A",
                        column: "a",
                    },
                    ColumnRef {
                        relation: "B",
                        column: "a",
                    },
                    ColumnRef {
                        relation: "C",
                        column: "a",
                    },
                ],
                width: 1,
            },
            Domain {
                name: "b",
                columns: &[ColumnRef {
                    relation: "B",
                    column: "b",
                }],
                width: 1,
            },
            Domain {
                name: "c",
                columns: &[ColumnRef {
                    relation: "C",
                    column: "c",
                }],
                width: 1,
            },
        ],
        children: &[Node {
            domain: "a",
            placements: &[Placement {
                relation: "A",
                via: &[],
                payload: Payload::All,
            }],
            children: &[
                Node {
                    domain: "b",
                    placements: &[Placement {
                        relation: "B",
                        via: &[],
                        payload: Payload::All,
                    }],
                    children: &[],
                },
                Node {
                    domain: "c",
                    placements: &[Placement {
                        relation: "C",
                        via: &[],
                        payload: Payload::All,
                    }],
                    children: &[],
                },
            ],
        }],
    };

    /// Only its trie matters: the readers below are built and checked, not run.
    struct Branching;

    impl MergedIndexDefinition for Branching {
        type Key = ();
        type Payload = u8;

        const TRIE: KeyTrie = BRANCHING_TRIE;

        fn fold(_key: &()) -> FoldedKey {
            KeyEncoder::new().finish(1)
        }

        fn unfold(_bytes: &[u8]) -> Result<(), String> {
            Err("not needed".into())
        }

        fn decode_payload(_stream_id: u8, _bytes: &[u8]) -> Result<u8, String> {
            Err("not needed".into())
        }
    }

    /// The `B` rows at the `(a, b)` node.
    struct PartnerB;

    impl PartnerDefinition for PartnerB {
        type Index = Branching;
        type Key = u8;
        type Val = u8;
        type Class = JoinPartner;
        const PARTNER_STREAM: Option<u8> = Some(2);
        const STATE: PartnerState = PartnerState::Before;
        const REQUEST_DEPTH: usize = 2;
    }

    struct StreamSource<const STREAM: u8>;

    impl<const STREAM: u8> RequestSource for StreamSource<STREAM> {
        type Index = Branching;
        type DeltaKey = u8;
        type DeltaVal = u8;
        const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(STREAM);
    }

    #[test]
    fn a_stream_source_whose_path_differs_above_the_request_node_is_refused() {
        let mut shared = SharedReader::<PartnerB>::new().unwrap();
        // `B` itself, at the same node, is fine.
        shared.add_source::<StreamSource<2>>().unwrap();
        assert_eq!(shared.request_width(), Some(4));
        // `C` is under the same group but at another node: the fields above the request node
        // differ, so a prefix of its keys would name another node.
        assert!(
            shared
                .add_source::<StreamSource<3>>()
                .err()
                .unwrap()
                .contains("streams 2 and 3 differ above the request node")
        );
        // `A` has fewer fields than the request node's depth, and no stream 9 exists.
        assert!(
            shared
                .add_source::<StreamSource<1>>()
                .err()
                .unwrap()
                .contains("fewer than")
        );
        assert!(
            shared
                .add_source::<StreamSource<9>>()
                .err()
                .unwrap()
                .contains("no stream 9")
        );
        // A refused source leaves none behind.
        assert_eq!(shared.sources_mut().len(), 1);
    }

    #[test]
    fn the_contract_check_accepts_the_requests_of_every_source_and_no_others() {
        let old = five_groups();
        let dlt = vec![row(Key::A(3), 4, 1), row(Key::B(1, 3), 9, 1)];
        let mut shared = SharedReader::<EvenBByA>::new().unwrap();
        shared.add_source::<EvenBByA>().unwrap();
        let hook = shared.add_source::<HookRequests>().unwrap();
        shared.source_mut(hook).request(&group_of(1)).unwrap();
        scan_shared(&old, &dlt, &mut shared, Pass::Seek).unwrap();
        let sealed = shared.into_sealed().unwrap();

        // Group 3 is the stream source's, group 1 the hook's.
        for group in [1, 3] {
            require_requested(&sealed, &group_of(group), "group", "O⁺").unwrap();
        }
        let error = require_requested(&sealed, &group_of(2), "group 2", "O⁺").unwrap_err();
        assert!(error.contains("group 2 is outside the requests of O⁺ (2 requests)"));
        assert!(sealed.contains_request(&group_of(1)));
        assert!(!sealed.contains_request(&group_of(5)));
        assert_eq!(sealed.requests_of(hook).len(), 1);
        assert_eq!(sealed.counts().requests, 2);

        // An ordinary sealed reader answers the same check, from its one list.
        let mut single = Reader::<EvenBByA>::new().unwrap();
        scan_reader(&old, &dlt, &mut single, Pass::Seek).unwrap();
        let single = single.into_sealed().unwrap();
        require_requested(&single, &group_of(3), "group", "O⁺").unwrap();
        assert!(require_requested(&single, &group_of(1), "group", "O⁺").is_err());
    }
}
