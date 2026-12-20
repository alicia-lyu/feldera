//! The driving deltas of one MI_P transaction: one for each relation that a
//! view joins, shared by every view.
//!
//! As COL's deltas (`merged_index_col::col_deltas`), each carries the union of
//! the columns that any view reads. Every view joins on `partkey`, so every
//! delta is keyed by it; only V9's second join, at the supply, re-keys one.
//!
//! | Delta | Key | Value: the columns, and the views that read them |
//! | --- | --- | --- |
//! | `ΔP` | `(partkey)` | [`PartColumns`]: `p_type` (V2, V14, V16); `p_brand` (V16, V17, V19); `p_container` (V17, V19); `p_size` (V2, V16, V19); `p_name` (V9, V20); `p_mfgr` (V2) |
//! | `ΔPS` | `(partkey)` | [`SupplyRow`]: `ps_suppkey` (V2, V9, V16, V20), `ps_availqty` (V20), `ps_supplycost` (V2, V9) |
//! | `ΔL` | `(partkey)` | [`LineRow`]: the rest of the trie path, then `l_extendedprice` (V9, V14, V17, V19), `l_discount` (V9, V14, V19), `l_shipdate` (V14), `l_quantity` (V9, V17, V19), `l_shipinstruct`, `l_shipmode` (V19) |
//!
//! The union does not narrow for a subset of the views, as native's view
//! tables do not. The capture decodes only the relations that some built view
//! reads, so the delta of any other is empty.

use dbsp::{
    trace::merged_index::{Delta, DeltaSink, DrivingDelta, RequestSource},
    utils::{Tup1, Tup3, Tup6, Tup9},
    OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY,
    INDEX_ID_PART_BY_PARTKEY,
};

/// A node of the trie at which the views' reads match: a part, the trie's root
/// domain.
pub type PartNode = Tup1<i64>;

/// The columns of a part that some view reads: `(p_type, p_brand, p_size,
/// p_container, p_name, p_mfgr)`. A column that a further view adds goes last, so the
/// positions of the others stay.
pub type PartColumns = Tup6<SqlString, SqlString, i32, SqlString, SqlString, SqlString>;

/// A supply below its part: `(ps_suppkey, ps_availqty, ps_supplycost)`.
pub type SupplyRow = Tup3<i64, i32, SqlDecimal<15, 2>>;

/// A line item below its part: `(l_suppkey, l_orderkey, l_linenumber,
/// l_extendedprice, l_discount, l_shipdate, l_quantity, l_shipinstruct,
/// l_shipmode)`.
///
/// It starts with the trie's path fields below the part, in trie order, so
/// that the rows of a part arrive in value order as the index holds them, as
/// a reader's builder requires: without `l_suppkey`, the lines of a later
/// supplier could carry a smaller orderkey. A column that a further view adds
/// goes last.
pub type LineRow = Tup9<
    i64,
    i64,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
    Date,
    SqlDecimal<15, 2>,
    SqlString,
    SqlString,
>;

/// The parts, indexed by `partkey`: `ΔP`'s batch and `P⁺`'s.
pub type PartByPartkeyVector = OrdIndexedZSet<PartNode, PartColumns>;

/// The supplies, indexed by `partkey`: `ΔPS`'s batch and `PS⁻`'s.
pub type PartsuppByPartkeyVector = OrdIndexedZSet<PartNode, SupplyRow>;

/// The line items, indexed by `partkey`: `ΔL`'s batch and `L⁻`'s.
pub type LineitemByPartkeyVector = OrdIndexedZSet<PartNode, LineRow>;

/// A Part entry as a row of [`PartByPartkeyVector`].
pub fn unfold_part(key: &Key, payload: &Payload) -> Result<(PartNode, PartColumns), String> {
    match (key, payload) {
        (Key::PartByPartkey(key), Payload::PartByPartkey(payload)) => Ok((
            Tup1(key.partkey),
            Tup6(
                payload.p_type.clone(),
                payload.p_brand.clone(),
                payload.p_size,
                payload.p_container.clone(),
                payload.p_name.clone(),
                payload.p_mfgr.clone(),
            ),
        )),
        other => Err(format!("expected a Part entry, found {other:?}")),
    }
}

/// A Partsupp entry as a row of [`PartsuppByPartkeyVector`].
pub fn unfold_supply(key: &Key, payload: &Payload) -> Result<(PartNode, SupplyRow), String> {
    match (key, payload) {
        (Key::PartsuppByPartkeySuppkey(key), Payload::PartsuppByPartkeySuppkey(payload)) => Ok((
            Tup1(key.partkey),
            Tup3(key.suppkey, payload.ps_availqty, payload.ps_supplycost),
        )),
        other => Err(format!("expected a Partsupp entry, found {other:?}")),
    }
}

/// A Lineitem entry as a row of [`LineitemByPartkeyVector`].
pub fn unfold_line(key: &Key, payload: &Payload) -> Result<(PartNode, LineRow), String> {
    match (key, payload) {
        (
            Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(key),
            Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(payload),
        ) => Ok((
            Tup1(key.partkey),
            Tup9(
                key.suppkey,
                key.orderkey,
                key.linenumber,
                payload.l_extendedprice,
                payload.l_discount,
                payload.l_shipdate,
                payload.l_quantity,
                payload.l_shipinstruct.clone(),
                payload.l_shipmode.clone(),
            ),
        )),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
    }
}

/// The source of `ΔP`: every entry of the Part stream.
pub struct PartsDriving;

impl RequestSource for PartsDriving {
    type Index = Definition;
    type DeltaKey = PartNode;
    type DeltaVal = PartColumns;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_PART_BY_PARTKEY);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_part(key, payload)
    }
}

/// The source of `ΔPS`: every entry of the Partsupp stream.
pub struct SuppliesDriving;

impl RequestSource for SuppliesDriving {
    type Index = Definition;
    type DeltaKey = PartNode;
    type DeltaVal = SupplyRow;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_supply(key, payload)
    }
}

/// The source of `ΔL`: every entry of the Lineitem stream.
pub struct LinesDriving;

impl RequestSource for LinesDriving {
    type Index = Definition;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// The driving deltas while the build after the scan fills them.
pub(crate) struct MipDeltas {
    parts: Delta<PartsDriving>,
    supplies: Delta<SuppliesDriving>,
    lines: Delta<LinesDriving>,
}

/// The driving deltas of one transaction, `ΔP`, `ΔPS` and `ΔL`, moved out to the
/// caller of [`MipViews::collect`](crate::mip_views::MipViews::collect), who
/// hands them to the circuit's input handles.
pub struct DrivingDeltas {
    pub parts: PartByPartkeyVector,
    pub supplies: PartsuppByPartkeyVector,
    pub lines: LineitemByPartkeyVector,
}

impl MipDeltas {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            parts: Delta::new()?,
            supplies: Delta::new()?,
            lines: Delta::new()?,
        })
    }

    /// The deltas as the sinks that
    /// [`build_deltas`](dbsp::trace::merged_index::build_deltas) fills.
    pub(crate) fn sinks(&mut self) -> [&mut dyn DeltaSink<Definition>; 3] {
        [&mut self.parts, &mut self.supplies, &mut self.lines]
    }

    /// Moves the sealed deltas out, not cloned.
    pub(crate) fn into_driving(self) -> Result<DrivingDeltas, String> {
        Ok(DrivingDeltas {
            parts: self.parts.into_batch()?,
            supplies: self.supplies.into_batch()?,
            lines: self.lines.into_batch()?,
        })
    }
}
