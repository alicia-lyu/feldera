//! Monomorphic versions of DBSP operators for use by the SQL compiler.
//!
//! This module contains versions of several DBSP operators that force the implementation
//! of these operators to get compiled as part of the DBSP crate instead of the client crate
//! that uses DBSP. Using these operators instead of the equivalents in `crate::operators`
//! can significantly speed up Rust compilation when the client code is decomposed into many
//! crates.
//!
//! To understand how this works, consider for example the `Stream::join` operator. This operator
//! is a wrapper on top of `Stream::dyn_join`, which is generic over circuit type, key and
//! value types. In practice it is always instantiated with key=`DynData`, value=`DynData` and
//! circuit being either `RootCircuit` or `NestedCircuit`.  As such, it needs to be instantiated
//! at most twice in any program. However, since this instantiation happens when compiling the
//! client crate, it ends up being instantiated once in each client crate of a multi-crate project.
//!
//! The API in this module solves the problem by forcing the instantiation of `dyn_join` in the
//! `dbsp` crate. It provides a less generic API: all methods take and return `OrdIndexedZSet`/`OrdZSet`
//! streams and are specialized for a specific type of circuit, `RootCircuit` or `NestedCircuit` (which
//! means that they don't work for arbitrary levels of nesting).  Internally they call monomorphized
//! versions of `dyn_` operators (e.g., `dyn_join_mono`).
//!
//! This API is enabled by the `backend-mode` feature, which also disables the matching polymorphic
//! API in `crate::operators`. Enabling this feature should be transparent for most client code.

use std::{any::Any, cell::RefCell, mem::take};

use crate::{
    DBData, DBWeight, DynZWeight, NestedCircuit, OrdIndexedZSet, OrdWSet, OrdZSet, RootCircuit,
    Stream, TypedBox, ZWeight,
    algebra::MulByRef,
    circuit::{Circuit, WithClock, adaptive_joins_enabled, circuit_builder::StreamId},
    dynamic::{DowncastTrait, DynData, DynOpt, DynPairs, DynUnit, DynWeight, Erase},
    operator::{
        Aggregator,
        dynamic::{
            MonoIndexedZSet,
            aggregate::{DynAggregatorImpl, IncAggregateFactories, IncAggregateLinearFactories},
            controlled_filter::ControlledFilterFactories,
            distinct::{DistinctFactories, HashDistinctFactories},
            join::{AntijoinFactories, JoinFactories},
        },
        join::{mk_trace_join_flatmap_funcs, mk_trace_join_funcs, mk_trace_join_generic_funcs},
        time_series::OrdPartitionedOverStream,
    },
    trace::BatchReaderFactories,
    typed_batch::{Spine, SpineSnapshot, TypedBatch},
    utils::Tup2,
};

/// The keys of the upserts that an aggregate hands its output reader
/// ([`Stream::aggregate_linear_postprocess_with_snapshot_readers`]): a typed view of the
/// operator's own vector, which costs nothing until the reader walks it.
pub struct UpsertedKeys<'a, K> {
    upserts: &'a DynPairs<DynData, DynOpt<DynData>>,
    keys: std::marker::PhantomData<fn() -> K>,
}

impl<'a, K: DBData> UpsertedKeys<'a, K> {
    fn new(upserts: &'a DynPairs<DynData, DynOpt<DynData>>) -> Self {
        Self {
            upserts,
            keys: std::marker::PhantomData,
        }
    }

    /// The number of keys.
    pub fn len(&self) -> usize {
        self.upserts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.upserts.is_empty()
    }

    /// The keys, ascending.
    pub fn iter(&self) -> impl Iterator<Item = &K> + '_ {
        self.upserts
            .dyn_iter()
            .map(|upsert| upsert.fst().downcast_checked::<K>())
    }
}

impl<K, V> Stream<RootCircuit, OrdIndexedZSet<K, V>>
where
    K: DBData,
    V: DBData,
{
    #[allow(clippy::type_complexity)]
    #[track_caller]
    pub fn aggregate<A>(&self, aggregator: A) -> Stream<RootCircuit, OrdIndexedZSet<K, A::Output>>
    where
        A: Aggregator<V, (), ZWeight>,
    {
        self.aggregate_persistent(None, aggregator)
    }

    #[allow(clippy::type_complexity)]
    #[track_caller]
    pub fn aggregate_persistent<A>(
        &self,
        persistent_id: Option<&str>,
        aggregator: A,
    ) -> Stream<RootCircuit, OrdIndexedZSet<K, A::Output>>
    where
        A: Aggregator<V, (), ZWeight>,
    {
        let aggregate_factories = IncAggregateFactories::new::<K, V, ZWeight, A::Output>();

        let dyn_aggregator =
            DynAggregatorImpl::<DynData, V, (), DynZWeight, ZWeight, A, DynData, DynData>::new(
                aggregator,
            );

        self.inner()
            .dyn_aggregate_mono(persistent_id, &aggregate_factories, &dyn_aggregator)
            .typed()
    }

    #[track_caller]
    pub fn aggregate_linear_postprocess<F, A, OF, OV>(
        &self,
        f: F,
        of: OF,
    ) -> Stream<RootCircuit, OrdIndexedZSet<K, OV>>
    where
        A: DBWeight + MulByRef<ZWeight, Output = A>,
        OV: DBData,
        F: Fn(&V) -> A + Clone + 'static,
        OF: Fn(A) -> OV + Clone + 'static,
    {
        self.aggregate_linear_postprocess_persistent::<F, A, OF, OV>(None, f, of)
    }

    #[track_caller]
    pub fn aggregate_linear_postprocess_persistent<F, A, OF, OV>(
        &self,
        persistent_id: Option<&str>,
        f: F,
        of: OF,
    ) -> Stream<RootCircuit, OrdIndexedZSet<K, OV>>
    where
        A: DBWeight + MulByRef<ZWeight, Output = A>,
        OV: DBData,
        F: Fn(&V) -> A + Clone + 'static,
        OF: Fn(A) -> OV + Clone + 'static,
    {
        let factories: IncAggregateLinearFactories<
            MonoIndexedZSet,
            DynWeight,
            MonoIndexedZSet,
            (),
        > = IncAggregateLinearFactories::new::<K, A, OV>();

        self.inner()
            .dyn_aggregate_linear_mono(
                persistent_id,
                &factories,
                Box::new(move |_k, v, r, acc| unsafe {
                    *acc.downcast_mut::<A>() = f(v.downcast::<V>()).mul_by_ref(&**r)
                }),
                Box::new(move |w, out| unsafe {
                    *out.downcast_mut::<OV>() = of(take(w.downcast_mut::<A>()))
                }),
            )
            .typed()
    }

    /// [`Self::aggregate_linear_postprocess`] with the state of its two integrals supplied
    /// by readers, in place of the traces that the aggregate keeps: its input integral and the
    /// output integral that its upsert reads (see
    /// [`Stream::dyn_aggregate_linear_with_snapshot_readers`]).
    ///
    /// `f` weighs each input row by an accumulator `A` and `of` turns a key's total into its
    /// output value, as in `aggregate_linear_postprocess`. The aggregate sums the weights per
    /// key, so the supplied input integral is native's own batch, an [`OrdWSet`] of one record
    /// `(key, total)` for each key with a total after the step.
    ///
    /// * `read_input_after` gets the delta of the weighed input and returns the integral after
    ///   the step, at least at the delta's keys.
    /// * `read_output_before` gets the keys of the step's upserts ([`UpsertedKeys`]) and returns
    ///   the output before the step at those keys.
    ///
    /// Each reader's snapshot is read under the requested-slice read owner, and the caller keeps
    /// the state behind it valid through the flush.
    #[track_caller]
    pub fn aggregate_linear_postprocess_with_snapshot_readers<F, A, OF, OV, RI, RO>(
        &self,
        f: F,
        of: OF,
        read_input_after: RI,
        read_output_before: RO,
    ) -> Stream<RootCircuit, OrdIndexedZSet<K, OV>>
    where
        A: DBWeight + MulByRef<ZWeight, Output = A>,
        OV: DBData,
        F: Fn(&V) -> A + Clone + 'static,
        OF: Fn(A) -> OV + Clone + 'static,
        RI: Fn(&SpineSnapshot<OrdWSet<K, A, DynWeight>>) -> SpineSnapshot<OrdWSet<K, A, DynWeight>>
            + 'static,
        RO: Fn(&UpsertedKeys<'_, K>) -> SpineSnapshot<OrdIndexedZSet<K, OV>> + 'static,
    {
        let factories: IncAggregateLinearFactories<
            MonoIndexedZSet,
            DynWeight,
            MonoIndexedZSet,
            (),
        > = IncAggregateLinearFactories::new::<K, A, OV>();

        self.inner()
            .dyn_aggregate_linear_with_snapshot_readers(
                &factories,
                Box::new(move |_k, v, r, acc| unsafe {
                    *acc.downcast_mut::<A>() = f(v.downcast::<V>()).mul_by_ref(&**r)
                }),
                Box::new(move |w, out| unsafe {
                    *out.downcast_mut::<OV>() = of(take(w.downcast_mut::<A>()))
                }),
                Box::new(move |delta| {
                    read_input_after(&TypedBatch::new(delta.clone())).into_inner()
                }),
                Box::new(move |upserts| {
                    read_output_before(&UpsertedKeys::new(upserts)).into_inner()
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn join<F, V2, OV>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> OV + Clone + 'static,
    {
        let join_funcs =
            mk_trace_join_funcs::<OrdIndexedZSet<K, V>, OrdIndexedZSet<K, V2>, OrdZSet<OV>, _>(
                join,
            );

        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();

        self.inner()
            .dyn_join_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Joins deltas using reconstructed accumulated state supplied by readers.
    /// `read_right_current` sees the complete left delta and returns right state
    /// after this update. `read_left_before` sees the complete right delta and
    /// returns left state before this update.
    #[track_caller]
    pub fn join_with_snapshot_readers<F, V2, OV, RR, RL>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        read_right_current: RR,
        read_left_before: RL,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        RR: Fn(&SpineSnapshot<OrdIndexedZSet<K, V>>) -> SpineSnapshot<OrdIndexedZSet<K, V2>>
            + 'static,
        RL: Fn(&SpineSnapshot<OrdIndexedZSet<K, V2>>) -> SpineSnapshot<OrdIndexedZSet<K, V>>
            + 'static,
        F: Fn(&K, &V, &V2) -> OV + Clone + 'static,
    {
        let join_funcs =
            mk_trace_join_funcs::<OrdIndexedZSet<K, V>, OrdIndexedZSet<K, V2>, OrdZSet<OV>, _>(
                join,
            );
        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();
        self.inner()
            .dyn_join_generic_with_snapshot_readers(
                &join_factories,
                &other.inner(),
                Box::new(move |delta| {
                    read_right_current(&TypedBatch::new(delta.clone())).into_inner()
                }),
                Box::new(move |delta| {
                    read_left_before(&TypedBatch::new(delta.clone())).into_inner()
                }),
                join_funcs,
            )
            .typed()
    }

    /// An adaptive version of `join` that can change its partitioning policy dynamically to avoid skew.
    #[track_caller]
    pub fn join_balanced_inner<F, V2, OV>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> OV + Clone + 'static,
    {
        let join_funcs =
            mk_trace_join_funcs::<OrdIndexedZSet<K, V>, OrdIndexedZSet<K, V2>, OrdZSet<OV>, _>(
                join,
            );

        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();

        self.inner()
            .dyn_join_mono_balanced(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Behaves as `join_balanced_inner` when adaptive joins are enabled in dev tweaks and as `join` otherwise.
    #[track_caller]
    pub fn join_balanced<F, V2, OV>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> OV + Clone + 'static,
    {
        if adaptive_joins_enabled() {
            self.join_balanced_inner(other, join)
        } else {
            self.join(other, join)
        }
    }

    /// Left-join `self` with `other`.
    ///
    /// # Important
    ///
    /// The `other` stream must not contain any `None` values. If it does, the result may be incorrect.
    /// The type signature uses `Option` for values for performance reasons, to avoid an extra internal
    /// transformation.
    #[track_caller]
    pub fn left_join<F, V2, OV>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> OV + Clone + 'static,
    {
        let join_funcs = mk_trace_join_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdZSet<OV>,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, Option<V2>, OV, ()>();

        self.inner()
            .dyn_left_join_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// An adaptive version of `left_join` that dynamically changes its partitioning policy to avoid skew.
    #[track_caller]
    pub fn left_join_balanced_inner<F, V2, OV>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> OV + Clone + 'static,
    {
        let join_funcs = mk_trace_join_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdZSet<OV>,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, Option<V2>, OV, ()>();

        self.inner()
            .dyn_left_join_balanced_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Behaves as `left_join_balanced_inner` when adaptive joins are enabled in dev tweaks and as `left_join` otherwise.
    #[track_caller]
    pub fn left_join_balanced<F, V2, OV>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> OV + Clone + 'static,
    {
        if adaptive_joins_enabled() {
            self.left_join_balanced_inner(other, join)
        } else {
            self.left_join(other, join)
        }
    }

    #[track_caller]
    pub fn join_flatmap<F, V2, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        let join_funcs = mk_trace_join_flatmap_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdZSet<OV>,
            _,
            It,
        >(join);

        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();

        self.inner()
            .dyn_join_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// An adaptive version of `join_flatmap` that dynamically changes its partitioning policy to avoid skew.
    #[track_caller]
    pub fn join_flatmap_balanced_inner<F, V2, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        let join_funcs = mk_trace_join_flatmap_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdZSet<OV>,
            _,
            It,
        >(join);

        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();

        self.inner()
            .dyn_join_mono_balanced(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Behaves as `join_flatmap_balanced_inner` when adaptive joins are enabled in dev tweaks and as `join_flatmap` otherwise.
    #[track_caller]
    pub fn join_flatmap_balanced<F, V2, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        if adaptive_joins_enabled() {
            self.join_flatmap_balanced_inner(other, join)
        } else {
            self.join_flatmap(other, join)
        }
    }

    /// Like `left_join`, but can produce multiple output values for each (k, v1, v2) tuple.
    #[track_caller]
    pub fn left_join_flatmap<F, V2, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        let join_funcs = mk_trace_join_flatmap_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdZSet<OV>,
            _,
            It,
        >(join);

        let join_factories = JoinFactories::new::<K, V, Option<V2>, OV, ()>();

        self.inner()
            .dyn_left_join_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// [`Self::left_join_flatmap`] with caller-supplied state instead of
    /// traces ([`Stream::dyn_left_join_with_snapshot_readers`]). It reads the
    /// other expansion of the join, `ΔL ⋈ R⁻ + L⁺ ⋈ ΔR`, so the right side is
    /// read before the step and the left side after it.
    ///
    /// `read_right_before_at_left` sees the complete left delta and
    /// `read_right_before_at_right` the complete right delta; both return the
    /// right side's state before this update. `read_left_after` sees the
    /// complete saturated right delta and returns the left side's state
    /// after this update. Each must hold at least the requesting delta's keys.
    #[track_caller]
    pub fn left_join_flatmap_with_snapshot_readers<F, V2, OV, It, RRL, RRR, RL>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        read_right_before_at_left: RRL,
        read_right_before_at_right: RRR,
        read_left_after: RL,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
        RRL: Fn(&SpineSnapshot<OrdIndexedZSet<K, V>>) -> SpineSnapshot<OrdIndexedZSet<K, Option<V2>>>
            + 'static,
        RRR: Fn(
                &SpineSnapshot<OrdIndexedZSet<K, Option<V2>>>,
            ) -> SpineSnapshot<OrdIndexedZSet<K, Option<V2>>>
            + 'static,
        RL: Fn(&SpineSnapshot<OrdIndexedZSet<K, Option<V2>>>) -> SpineSnapshot<OrdIndexedZSet<K, V>>
            + 'static,
    {
        let join_funcs = mk_trace_join_flatmap_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdZSet<OV>,
            _,
            It,
        >(join);
        let join_factories = JoinFactories::new::<K, V, Option<V2>, OV, ()>();
        self.inner()
            .dyn_left_join_with_snapshot_readers(
                &join_factories,
                &other.inner(),
                Box::new(move |delta| {
                    read_right_before_at_left(&TypedBatch::new(delta.clone())).into_inner()
                }),
                Box::new(move |delta| {
                    read_right_before_at_right(&TypedBatch::new(delta.clone())).into_inner()
                }),
                Box::new(move |delta| {
                    read_left_after(&TypedBatch::new(delta.clone())).into_inner()
                }),
                join_funcs,
            )
            .typed()
    }

    /// An adaptive version of `left_join_flatmap` that dynamically changes its partitioning policy to avoid skew.
    #[track_caller]
    pub fn left_join_flatmap_balanced_inner<F, V2, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        let join_funcs = mk_trace_join_flatmap_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdZSet<OV>,
            _,
            It,
        >(join);

        let join_factories = JoinFactories::new::<K, V, Option<V2>, OV, ()>();

        self.inner()
            .dyn_left_join_balanced_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Behaves as `left_join_flatmap_balanced_inner` when adaptive joins are enabled in dev tweaks and as `left_join_flatmap` otherwise.
    #[track_caller]
    pub fn left_join_flatmap_balanced<F, V2, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        if adaptive_joins_enabled() {
            self.left_join_flatmap_balanced_inner(other, join)
        } else {
            self.left_join_flatmap(other, join)
        }
    }

    #[track_caller]
    pub fn join_index<F, V2, OK, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, V2, OK, OV>();

        self.inner()
            .dyn_join_index_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Indexed-output variant of [`Self::join_with_snapshot_readers`].
    #[track_caller]
    pub fn join_index_with_snapshot_readers<F, V2, OK, OV, It, RR, RL>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        read_right_current: RR,
        read_left_before: RL,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        RR: Fn(&SpineSnapshot<OrdIndexedZSet<K, V>>) -> SpineSnapshot<OrdIndexedZSet<K, V2>>
            + 'static,
        RL: Fn(&SpineSnapshot<OrdIndexedZSet<K, V2>>) -> SpineSnapshot<OrdIndexedZSet<K, V>>
            + 'static,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join);
        let join_factories = JoinFactories::new::<K, V, V2, OK, OV>();
        self.inner()
            .dyn_join_generic_with_snapshot_readers(
                &join_factories,
                &other.inner(),
                Box::new(move |delta| {
                    read_right_current(&TypedBatch::new(delta.clone())).into_inner()
                }),
                Box::new(move |delta| {
                    read_left_before(&TypedBatch::new(delta.clone())).into_inner()
                }),
                join_funcs,
            )
            .typed()
    }

    /// An adaptive version of `join_index` that dynamically changes its partitioning policy to avoid skew.
    #[track_caller]
    pub fn join_index_balanced_inner<F, V2, OK, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, V2, OK, OV>();

        self.inner()
            .dyn_join_index_mono_balanced(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Behaves as `join_index_balanced_inner` when adaptive joins are enabled in dev tweaks and as `join_index` otherwise.
    #[track_caller]
    pub fn join_index_balanced<F, V2, OK, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        if adaptive_joins_enabled() {
            self.join_index_balanced_inner(other, join)
        } else {
            self.join_index(other, join)
        }
    }

    /// Like `left_join_flatmap`, but produces an indexed output stream.
    #[track_caller]
    pub fn left_join_index<F, V2, OK, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, Option<V2>, OK, OV>();

        self.inner()
            .dyn_left_join_index_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// An adaptive version of `left_join_index` that dynamically changes its partitioning policy to avoid skew.
    #[track_caller]
    pub fn left_join_index_balanced_inner<F, V2, OK, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, Option<V2>>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, Option<V2>, OK, OV>();

        self.inner()
            .dyn_left_join_balanced_index_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    /// Behaves as `left_join_index_balanced_inner` when adaptive joins are enabled in dev tweaks and as `left_join_index` otherwise.
    #[track_caller]
    pub fn left_join_index_balanced<F, V2, OK, OV, It>(
        &self,
        other: &Stream<RootCircuit, OrdIndexedZSet<K, Option<V2>>>,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &Option<V2>) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        if adaptive_joins_enabled() {
            self.left_join_index_balanced_inner(other, join)
        } else {
            self.left_join_index(other, join)
        }
    }

    #[track_caller]
    pub fn antijoin<K2, V2>(&self, other: &Stream<RootCircuit, OrdIndexedZSet<K2, V2>>) -> Self
    where
        K2: DBData,
        V2: DBData,
    {
        let factories = AntijoinFactories::new::<K, V>();

        self.inner()
            .dyn_antijoin_mono(&factories, &other.inner())
            .typed()
    }

    #[track_caller]
    pub fn distinct(&self) -> Self {
        let factories = DistinctFactories::new::<K, V>();

        self.inner().dyn_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn hash_distinct(&self) -> Self {
        let factories = HashDistinctFactories::new::<K, V>();

        self.inner().dyn_hash_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn waterline<TS, WF, IF, LB>(
        &self,
        init: IF,
        extract_ts: WF,
        least_upper_bound: LB,
    ) -> Stream<RootCircuit, TypedBox<TS, DynData>>
    where
        TS: DBData,
        IF: Fn() -> TS + 'static,
        WF: Fn(&K, &V) -> TS + 'static,
        LB: Fn(&TS, &TS) -> TS + Clone + 'static,
    {
        self.waterline_persistent(None, init, extract_ts, least_upper_bound)
    }

    #[track_caller]
    pub fn waterline_persistent<TS, WF, IF, LB>(
        &self,
        persistent_id: Option<&str>,
        init: IF,
        extract_ts: WF,
        least_upper_bound: LB,
    ) -> Stream<RootCircuit, TypedBox<TS, DynData>>
    where
        TS: DBData,
        IF: Fn() -> TS + 'static,
        WF: Fn(&K, &V) -> TS + 'static,
        LB: Fn(&TS, &TS) -> TS + Clone + 'static,
    {
        let result = self.inner().dyn_waterline_mono(
            persistent_id,
            Box::new(move || Box::new(init()).erase_box()),
            Box::new(move |k, v, ts: &mut DynData| unsafe {
                *ts.downcast_mut::<TS>() = extract_ts(k.downcast(), v.downcast())
            }),
            Box::new(move |l, r, ts| unsafe {
                *ts.downcast_mut() = least_upper_bound(l.downcast(), r.downcast())
            }),
        );

        unsafe { result.typed_data() }
    }

    #[track_caller]
    pub fn filter<F>(&self, filter_func: F) -> Self
    where
        F: Fn((&K, &V)) -> bool + 'static,
    {
        self.inner()
            .dyn_filter_mono(Box::new(move |(k, v)| unsafe {
                filter_func((k.downcast(), v.downcast()))
            }))
            .typed()
    }

    #[track_caller]
    pub fn map<F, OK>(&self, map_func: F) -> Stream<RootCircuit, OrdZSet<OK>>
    where
        OK: DBData,
        F: Fn((&K, &V)) -> OK + Clone + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, (), ZWeight>();

        self.inner()
            .dyn_map_mono(
                &factories,
                Box::new(move |(k, v), pair| {
                    let mut key = map_func(unsafe { (k.downcast(), v.downcast()) });
                    pair.from_vals(key.erase_mut(), ().erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn map_index<F, OK, OV>(&self, map_func: F) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        OK: DBData,
        OV: DBData,
        F: Fn((&K, &V)) -> (OK, OV) + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_map_index_mono(
                &factories,
                Box::new(move |(k, v), pair| {
                    let (mut key, mut val) = map_func(unsafe { (k.downcast(), v.downcast()) });
                    pair.from_vals(key.erase_mut(), val.erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map<F, I>(&self, mut func: F) -> Stream<RootCircuit, OrdZSet<I::Item>>
    where
        F: FnMut((&K, &V)) -> I + 'static,
        I: IntoIterator + 'static,
        I::Item: DBData,
    {
        let factories = BatchReaderFactories::new::<I::Item, (), ZWeight>();

        self.inner()
            .dyn_flat_map_mono(
                &factories,
                Box::new(move |(k, v), cb| {
                    for mut key in func(unsafe { (k.downcast(), v.downcast()) }) {
                        cb(key.erase_mut(), ().erase_mut());
                    }
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map_index<F, OK, OV, I>(
        &self,
        mut func: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        F: FnMut((&K, &V)) -> I + 'static,
        I: IntoIterator<Item = (OK, OV)> + 'static,
        OK: DBData,
        OV: DBData,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_flat_map_index_mono(
                &factories,
                Box::new(move |(k, v), cb| {
                    for (mut key, mut val) in func(unsafe { (k.downcast(), v.downcast()) }) {
                        cb(key.erase_mut(), val.erase_mut());
                    }
                }),
            )
            .typed()
    }
}

impl<K, V> Stream<RootCircuit, OrdIndexedZSet<K, V>>
where
    K: DBData,
    V: DBData,
{
    /// Stores this stream, the output `W` of a pipeline, once, and lets several views join their
    /// own rows of it with partner streams ([`SharedPipelineOutput`]).
    ///
    /// The stored copy is the integral of `self`, sharded and accumulated as a join's own trace of
    /// it would be, and built here in a circuit region called `stored_region` (it appears in the
    /// graph profile under that name). Every join of the handle reads that one trace.
    #[track_caller]
    pub fn shared_pipeline_output(&self, stored_region: &str) -> SharedPipelineOutput<K, V> {
        let stored = self
            .circuit()
            .region(stored_region, || self.shard_accumulate_integrate_trace());
        SharedPipelineOutput {
            delta: self.clone(),
            stored,
            partner_changes: RefCell::new(Vec::new()),
        }
    }
}

/// A pipeline output `W` that several views join with partner streams, stored once
/// ([`Stream::shared_pipeline_output`]).
///
/// A view `v` joins `σ_v(W)` with a partner `S` (say, Supplier). The incremental join is
///
/// ```text
/// Δ(σ_v(W) ⋈ S) = σ_v(ΔW) ⋈ S⁺ + σ_v(W⁻) ⋈ ΔS
/// ```
///
/// where `⁺` is the state after the step and `⁻` the state before it. [`Self::join`] computes it
/// from DBSP's own two join halves ([`Stream::dyn_join_with_partner_trace`] and
/// [`Stream::dyn_join_with_stored_trace`]), and shares between the views:
///
/// * **the stored `W`**: one trace, the handle's integral of `W`, however many views and partners;
/// * **the partner's trace**, for the first term, through DBSP's trace cache (one per partner
///   stream);
/// * **the second term's join**, `W⁻ ⋈ ΔS`, one operator for each partner stream, which reads the
///   stored `W` once per step. Each view then applies its own `σ_v` to that join's output, which
///   is correct because `σ_v` tests only `W`'s columns: `σ_v(W⁻ ⋈ ΔS) = σ_v(W⁻) ⋈ ΔS`.
///
/// The first term is not shared: each view filters `ΔW` before it probes the partner's trace, so
/// a row that `σ_v` rejects costs no lookup.
pub struct SharedPipelineOutput<K: DBData, V: DBData> {
    delta: Stream<RootCircuit, OrdIndexedZSet<K, V>>,
    stored: Stream<RootCircuit, Spine<OrdIndexedZSet<K, V>>>,
    /// The second term of each partner stream joined so far, `W⁻ ⋈ ΔS` as pairs `(w, s)`, found
    /// by the partner's stream id. The entry is a `Stream<RootCircuit, OrdIndexedZSet<K,
    /// Tup2<V, V2>>>` of that partner's value type.
    partner_changes: RefCell<Vec<(StreamId, Box<dyn Any>)>>,
}

impl<K: DBData, V: DBData> SharedPipelineOutput<K, V> {
    /// The delta of the view `σ(W) ⋈ partner`: the rows of `W` that `passes` accepts, joined with
    /// `partner` on the key, each match passed to `join`, whose output may be several rows or
    /// none.
    ///
    /// `passes` tests only the columns of `W`. The result is what `W.filter(passes)
    /// .join_generic(partner, join)` would give, with the stored `W` and the partner-change join
    /// shared with the other views of this handle.
    #[track_caller]
    pub fn join<V2, OK, OV, It, P, F>(
        &self,
        partner: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
        passes: P,
        join: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        P: Fn(&K, &V) -> bool + Clone + 'static,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        // `σ(ΔW) ⋈ S⁺`, this view's own operator.
        let passes_delta = passes.clone();
        let filtered = self.delta.filter(move |(k, v)| passes_delta(k, v));
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join.clone());
        let factories = JoinFactories::new::<K, V, V2, OK, OV>();
        let driving: Stream<RootCircuit, OrdIndexedZSet<OK, OV>> = filtered
            .inner()
            .dyn_join_with_partner_trace(&factories, &partner.inner(), join_funcs.left)
            .typed();

        // `σ(W⁻ ⋈ ΔS)`: the partner's shared join, then this view's σ and output function.
        let changes = self.partner_changes(partner);
        let from_stored = changes.flat_map_index(move |(k, pair)| {
            let (v, v2) = (&pair.0, &pair.1);
            passes(k, v)
                .then(|| join(k, v, v2))
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        });
        driving.plus(&from_stored)
    }

    /// `W⁻ ⋈ ΔS` for `partner`, as `(w, s)` pairs with no σ applied: built the first time a view
    /// joins `partner`, and reused by every later view of this handle.
    fn partner_changes<V2: DBData>(
        &self,
        partner: &Stream<RootCircuit, OrdIndexedZSet<K, V2>>,
    ) -> Stream<RootCircuit, OrdIndexedZSet<K, Tup2<V, V2>>> {
        let id = partner.stream_id();
        let mut known = self.partner_changes.borrow_mut();
        if let Some((_, stream)) = known.iter().find(|(known_id, _)| *known_id == id) {
            return stream
                .downcast_ref::<Stream<RootCircuit, OrdIndexedZSet<K, Tup2<V, V2>>>>()
                .expect("a partner stream has one value type")
                .clone();
        }
        let pairs = |k: &K, v: &V, v2: &V2| Some((k.clone(), Tup2(v.clone(), v2.clone())));
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdIndexedZSet<K, Tup2<V, V2>>,
            _,
            _,
        >(pairs);
        let factories = JoinFactories::new::<K, V, V2, K, Tup2<V, V2>>();
        let stream: Stream<RootCircuit, OrdIndexedZSet<K, Tup2<V, V2>>> = partner
            .inner()
            .dyn_join_with_stored_trace(&factories, &self.stored.inner(), join_funcs.right)
            .typed();
        known.push((id, Box::new(stream.clone())));
        stream
    }
}

impl<K> Stream<RootCircuit, OrdZSet<K>>
where
    K: DBData,
{
    #[track_caller]
    pub fn distinct(&self) -> Self {
        let factories = DistinctFactories::new::<K, ()>();

        self.inner().dyn_distinct_mono(&factories).typed()
    }

    /// [`Self::distinct`] with the input's integral before the step supplied by a reader
    /// ([`Stream::dyn_distinct_with_snapshot_reader`]) in place of the delayed trace.
    ///
    /// `read_before` sees the complete delta and returns the input's integral before this update:
    /// a Z-set that holds every key of the delta with a nonzero old weight (a missing key reads as
    /// weight zero). The reads of the snapshot count under the requested-slice read owner.
    #[track_caller]
    pub fn distinct_with_snapshot_reader<R>(&self, read_before: R) -> Self
    where
        R: Fn(&SpineSnapshot<OrdZSet<K>>) -> SpineSnapshot<OrdZSet<K>> + 'static,
    {
        let factories = DistinctFactories::new::<K, ()>();

        self.inner()
            .dyn_distinct_with_snapshot_reader(
                &factories,
                Box::new(move |delta| read_before(&TypedBatch::new(delta.clone())).into_inner()),
            )
            .typed()
    }

    #[track_caller]
    pub fn positive(&self) -> Self {
        let factories = DistinctFactories::new::<K, ()>();

        self.inner().dyn_positive_mono(&factories).typed()
    }

    #[track_caller]
    pub fn hash_distinct(&self) -> Self {
        let factories = HashDistinctFactories::new::<K, ()>();

        self.inner().dyn_hash_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn waterline<TS, WF, IF, LB>(
        &self,
        init: IF,
        extract_ts: WF,
        least_upper_bound: LB,
    ) -> Stream<RootCircuit, TypedBox<TS, DynData>>
    where
        TS: DBData,
        IF: Fn() -> TS + 'static,
        WF: Fn(&K, &()) -> TS + 'static,
        LB: Fn(&TS, &TS) -> TS + Clone + 'static,
    {
        self.waterline_persistent(None, init, extract_ts, least_upper_bound)
    }

    #[track_caller]
    pub fn waterline_persistent<TS, WF, IF, LB>(
        &self,
        persistent_id: Option<&str>,
        init: IF,
        extract_ts: WF,
        least_upper_bound: LB,
    ) -> Stream<RootCircuit, TypedBox<TS, DynData>>
    where
        TS: DBData,
        IF: Fn() -> TS + 'static,
        WF: Fn(&K, &()) -> TS + 'static,
        LB: Fn(&TS, &TS) -> TS + Clone + 'static,
    {
        let result = self.inner().dyn_waterline_mono(
            persistent_id,
            Box::new(move || Box::new(init()).erase_box()),
            Box::new(move |k, v, ts: &mut DynData| unsafe {
                *ts.downcast_mut::<TS>() = extract_ts(k.downcast(), v.downcast())
            }),
            Box::new(move |l, r, ts| unsafe {
                *ts.downcast_mut() = least_upper_bound(l.downcast(), r.downcast())
            }),
        );

        unsafe { result.typed_data() }
    }

    #[track_caller]
    pub fn filter<F>(&self, filter_func: F) -> Self
    where
        F: Fn(&K) -> bool + 'static,
    {
        self.inner()
            .dyn_filter_mono(Box::new(move |k| unsafe { filter_func(k.downcast()) }))
            .typed()
    }

    #[track_caller]
    pub fn map<F, OK>(&self, map_func: F) -> Stream<RootCircuit, OrdZSet<OK>>
    where
        OK: DBData,
        F: Fn(&K) -> OK + Clone + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, (), ZWeight>();

        self.inner()
            .dyn_map_mono(
                &factories,
                Box::new(move |k, pair| {
                    let mut key = map_func(unsafe { k.downcast() });
                    pair.from_vals(key.erase_mut(), ().erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn map_index<F, OK, OV>(&self, map_func: F) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        OK: DBData,
        OV: DBData,
        F: Fn(&K) -> (OK, OV) + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_map_index_mono(
                &factories,
                Box::new(move |k, pair| {
                    let (mut key, mut val) = map_func(unsafe { k.downcast() });
                    pair.from_vals(key.erase_mut(), val.erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map<F, I>(&self, mut func: F) -> Stream<RootCircuit, OrdZSet<I::Item>>
    where
        F: FnMut(&K) -> I + 'static,
        I: IntoIterator + 'static,
        I::Item: DBData,
    {
        let factories = BatchReaderFactories::new::<I::Item, (), ZWeight>();

        self.inner()
            .dyn_flat_map_mono(
                &factories,
                Box::new(move |k, cb| {
                    for mut key in func(unsafe { k.downcast() }) {
                        cb(key.erase_mut(), ().erase_mut());
                    }
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map_index<F, OK, OV, I>(
        &self,
        mut func: F,
    ) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        F: FnMut(&K) -> I + 'static,
        I: IntoIterator<Item = (OK, OV)> + 'static,
        OK: DBData,
        OV: DBData,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_flat_map_index_mono(
                &factories,
                Box::new(move |k, cb| {
                    for (mut key, mut val) in func(unsafe { k.downcast() }) {
                        cb(key.erase_mut(), val.erase_mut());
                    }
                }),
            )
            .typed()
    }

    pub fn controlled_key_filter_typed<T, E, F, RF>(
        &self,
        threshold: &Stream<RootCircuit, T>,
        filter_func: F,
        report_func: RF,
    ) -> (Self, Stream<RootCircuit, OrdZSet<E>>)
    where
        E: DBData,
        T: DBData,
        F: Fn(&T, &K) -> bool + 'static,
        RF: Fn(&T, &K, &(), ZWeight) -> E + 'static,
    {
        let factories = ControlledFilterFactories::new::<K, (), E>();

        let (output, error_stream) = self.inner().dyn_controlled_key_filter_mono(
            factories,
            &threshold.typed_box::<DynData>().inner_data(),
            Box::new(move |t: &DynData, k: &DynData| unsafe {
                filter_func(t.downcast(), k.downcast())
            }),
            Box::new(
                move |t: &DynData, k: &DynData, v: &DynUnit, w: ZWeight, e: &mut DynData| unsafe {
                    *e.downcast_mut() = report_func(t.downcast(), k.downcast(), v.downcast(), w)
                },
            ),
        );

        (output.typed(), error_stream.typed())
    }
}

impl<K, V> Stream<NestedCircuit, OrdIndexedZSet<K, V>>
where
    K: DBData,
    V: DBData,
{
    #[allow(clippy::type_complexity)]
    #[track_caller]
    pub fn aggregate<A>(&self, aggregator: A) -> Stream<NestedCircuit, OrdIndexedZSet<K, A::Output>>
    where
        A: Aggregator<V, <NestedCircuit as WithClock>::Time, ZWeight>,
    {
        self.aggregate_persistent(None, aggregator)
    }

    #[allow(clippy::type_complexity)]
    #[track_caller]
    pub fn aggregate_persistent<A>(
        &self,
        persistent_id: Option<&str>,
        aggregator: A,
    ) -> Stream<NestedCircuit, OrdIndexedZSet<K, A::Output>>
    where
        A: Aggregator<V, <NestedCircuit as WithClock>::Time, ZWeight>,
    {
        let aggregate_factories = IncAggregateFactories::new::<K, V, ZWeight, A::Output>();

        let dyn_aggregator = DynAggregatorImpl::<
            DynData,
            V,
            <NestedCircuit as WithClock>::Time,
            DynZWeight,
            ZWeight,
            A,
            DynData,
            DynData,
        >::new(aggregator);

        self.inner()
            .dyn_aggregate_mono(persistent_id, &aggregate_factories, &dyn_aggregator)
            .typed()
    }

    #[track_caller]
    pub fn aggregate_linear_postprocess<F, A, OF, OV>(
        &self,
        f: F,
        of: OF,
    ) -> Stream<NestedCircuit, OrdIndexedZSet<K, OV>>
    where
        A: DBWeight + MulByRef<ZWeight, Output = A>,
        OV: DBData,
        F: Fn(&V) -> A + Clone + 'static,
        OF: Fn(A) -> OV + Clone + 'static,
    {
        self.aggregate_linear_postprocess_persistent(None, f, of)
    }

    #[track_caller]
    pub fn aggregate_linear_postprocess_persistent<F, A, OF, OV>(
        &self,
        persistent_id: Option<&str>,
        f: F,
        of: OF,
    ) -> Stream<NestedCircuit, OrdIndexedZSet<K, OV>>
    where
        A: DBWeight + MulByRef<ZWeight, Output = A>,
        OV: DBData,
        F: Fn(&V) -> A + Clone + 'static,
        OF: Fn(A) -> OV + Clone + 'static,
    {
        let factories: IncAggregateLinearFactories<
            MonoIndexedZSet,
            DynWeight,
            MonoIndexedZSet,
            <NestedCircuit as WithClock>::Time,
        > = IncAggregateLinearFactories::new::<K, A, OV>();

        self.inner()
            .dyn_aggregate_linear_mono(
                persistent_id,
                &factories,
                Box::new(move |_k, v, r, acc| unsafe {
                    *acc.downcast_mut::<A>() = f(v.downcast::<V>()).mul_by_ref(&**r)
                }),
                Box::new(move |w, out| unsafe {
                    *out.downcast_mut::<OV>() = of(take(w.downcast_mut::<A>()))
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn join<F, V2, OV>(
        &self,
        other: &Stream<NestedCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<NestedCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> OV + Clone + 'static,
    {
        let join_funcs =
            mk_trace_join_funcs::<OrdIndexedZSet<K, V>, OrdIndexedZSet<K, V2>, OrdZSet<OV>, _>(
                join,
            );

        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();

        self.inner()
            .dyn_join_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    #[track_caller]
    pub fn join_flatmap<F, V2, OV, It>(
        &self,
        other: &Stream<NestedCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<NestedCircuit, OrdZSet<OV>>
    where
        V2: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = OV> + 'static,
    {
        let join_funcs = mk_trace_join_flatmap_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdZSet<OV>,
            _,
            It,
        >(join);

        let join_factories = JoinFactories::new::<K, V, V2, OV, ()>();

        self.inner()
            .dyn_join_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    #[track_caller]
    pub fn join_index<F, V2, OK, OV, It>(
        &self,
        other: &Stream<NestedCircuit, OrdIndexedZSet<K, V2>>,
        join: F,
    ) -> Stream<NestedCircuit, OrdIndexedZSet<OK, OV>>
    where
        V2: DBData,
        OK: DBData,
        OV: DBData,
        F: Fn(&K, &V, &V2) -> It + Clone + 'static,
        It: IntoIterator<Item = (OK, OV)> + 'static,
    {
        let join_funcs = mk_trace_join_generic_funcs::<
            OrdIndexedZSet<K, V>,
            OrdIndexedZSet<K, V2>,
            OrdIndexedZSet<OK, OV>,
            _,
            _,
        >(join);

        let join_factories = JoinFactories::new::<K, V, V2, OK, OV>();

        self.inner()
            .dyn_join_index_mono(&join_factories, &other.inner(), join_funcs)
            .typed()
    }

    #[track_caller]
    pub fn antijoin<K2, V2>(&self, other: &Stream<NestedCircuit, OrdIndexedZSet<K2, V2>>) -> Self
    where
        K2: DBData,
        V2: DBData,
    {
        let factories = AntijoinFactories::new::<K, V>();

        self.inner()
            .dyn_antijoin_mono(&factories, &other.inner())
            .typed()
    }

    #[track_caller]
    pub fn distinct(&self) -> Self {
        let factories = DistinctFactories::new::<K, V>();

        self.inner().dyn_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn hash_distinct(&self) -> Self {
        let factories = HashDistinctFactories::new::<K, V>();

        self.inner().dyn_hash_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn filter<F>(&self, filter_func: F) -> Self
    where
        F: Fn((&K, &V)) -> bool + 'static,
    {
        self.inner()
            .dyn_filter_mono(Box::new(move |(k, v)| unsafe {
                filter_func((k.downcast(), v.downcast()))
            }))
            .typed()
    }

    #[track_caller]
    pub fn map<F, OK>(&self, map_func: F) -> Stream<NestedCircuit, OrdZSet<OK>>
    where
        OK: DBData,
        F: Fn((&K, &V)) -> OK + Clone + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, (), ZWeight>();

        self.inner()
            .dyn_map_mono(
                &factories,
                Box::new(move |(k, v), pair| {
                    let mut key = map_func(unsafe { (k.downcast(), v.downcast()) });
                    pair.from_vals(key.erase_mut(), ().erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn map_index<F, OK, OV>(&self, map_func: F) -> Stream<NestedCircuit, OrdIndexedZSet<OK, OV>>
    where
        OK: DBData,
        OV: DBData,
        F: Fn((&K, &V)) -> (OK, OV) + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_map_index_mono(
                &factories,
                Box::new(move |(k, v), pair| {
                    let (mut key, mut val) = map_func(unsafe { (k.downcast(), v.downcast()) });
                    pair.from_vals(key.erase_mut(), val.erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map<F, I>(&self, mut func: F) -> Stream<NestedCircuit, OrdZSet<I::Item>>
    where
        F: FnMut((&K, &V)) -> I + 'static,
        I: IntoIterator + 'static,
        I::Item: DBData,
    {
        let factories = BatchReaderFactories::new::<I::Item, (), ZWeight>();

        self.inner()
            .dyn_flat_map_mono(
                &factories,
                Box::new(move |(k, v), cb| {
                    for mut key in func(unsafe { (k.downcast(), v.downcast()) }) {
                        cb(key.erase_mut(), ().erase_mut());
                    }
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map_index<F, OK, OV, I>(
        &self,
        mut func: F,
    ) -> Stream<NestedCircuit, OrdIndexedZSet<OK, OV>>
    where
        F: FnMut((&K, &V)) -> I + 'static,
        I: IntoIterator<Item = (OK, OV)> + 'static,
        OK: DBData,
        OV: DBData,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_flat_map_index_mono(
                &factories,
                Box::new(move |(k, v), cb| {
                    for (mut key, mut val) in func(unsafe { (k.downcast(), v.downcast()) }) {
                        cb(key.erase_mut(), val.erase_mut());
                    }
                }),
            )
            .typed()
    }
}

impl<K> Stream<NestedCircuit, OrdZSet<K>>
where
    K: DBData,
{
    #[track_caller]
    pub fn distinct(&self) -> Self {
        let factories = DistinctFactories::new::<K, ()>();

        self.inner().dyn_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn positive(&self) -> Self {
        let factories = DistinctFactories::new::<K, ()>();

        self.inner().dyn_positive_mono(&factories).typed()
    }

    #[track_caller]
    pub fn hash_distinct(&self) -> Self {
        let factories = HashDistinctFactories::new::<K, ()>();

        self.inner().dyn_hash_distinct_mono(&factories).typed()
    }

    #[track_caller]
    pub fn filter<F>(&self, filter_func: F) -> Self
    where
        F: Fn(&K) -> bool + 'static,
    {
        self.inner()
            .dyn_filter_mono(Box::new(move |k| unsafe { filter_func(k.downcast()) }))
            .typed()
    }

    #[track_caller]
    pub fn map<F, OK>(&self, map_func: F) -> Stream<NestedCircuit, OrdZSet<OK>>
    where
        OK: DBData,
        F: Fn(&K) -> OK + Clone + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, (), ZWeight>();

        self.inner()
            .dyn_map_mono(
                &factories,
                Box::new(move |k, pair| {
                    let mut key = map_func(unsafe { k.downcast() });
                    pair.from_vals(key.erase_mut(), ().erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn map_index<F, OK, OV>(&self, map_func: F) -> Stream<NestedCircuit, OrdIndexedZSet<OK, OV>>
    where
        OK: DBData,
        OV: DBData,
        F: Fn(&K) -> (OK, OV) + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_map_index_mono(
                &factories,
                Box::new(move |k, pair| {
                    let (mut key, mut val) = map_func(unsafe { k.downcast() });
                    pair.from_vals(key.erase_mut(), val.erase_mut());
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map<F, I>(&self, mut func: F) -> Stream<NestedCircuit, OrdZSet<I::Item>>
    where
        F: FnMut(&K) -> I + 'static,
        I: IntoIterator + 'static,
        I::Item: DBData,
    {
        let factories = BatchReaderFactories::new::<I::Item, (), ZWeight>();

        self.inner()
            .dyn_flat_map_mono(
                &factories,
                Box::new(move |k, cb| {
                    for mut key in func(unsafe { k.downcast() }) {
                        cb(key.erase_mut(), ().erase_mut());
                    }
                }),
            )
            .typed()
    }

    #[track_caller]
    pub fn flat_map_index<F, OK, OV, I>(
        &self,
        mut func: F,
    ) -> Stream<NestedCircuit, OrdIndexedZSet<OK, OV>>
    where
        F: FnMut(&K) -> I + 'static,
        I: IntoIterator<Item = (OK, OV)> + 'static,
        OK: DBData,
        OV: DBData,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_flat_map_index_mono(
                &factories,
                Box::new(move |k, cb| {
                    for (mut key, mut val) in func(unsafe { k.downcast() }) {
                        cb(key.erase_mut(), val.erase_mut());
                    }
                }),
            )
            .typed()
    }
}

// For use with rolling aggregates only.
impl<PK, TS, V> OrdPartitionedOverStream<PK, TS, V>
where
    PK: DBData,
    V: DBData,
    TS: DBData,
{
    #[track_caller]
    pub fn map_index<F, OK, OV>(&self, map_func: F) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
    where
        OK: DBData,
        OV: DBData,
        F: Fn((&PK, &Tup2<TS, Option<V>>)) -> (OK, OV) + 'static,
    {
        let factories = BatchReaderFactories::new::<OK, OV, ZWeight>();

        self.inner()
            .dyn_map_index(
                &factories,
                Box::new(move |(k, v), pair| {
                    let (mut key, mut val) = map_func(unsafe { (k.downcast(), v.downcast()) });
                    pair.from_vals(key.erase_mut(), val.erase_mut());
                }),
            )
            .typed()
    }
}

impl RootCircuit {
    /// Concatenate accumulated values of multiple Z-set streams.
    ///
    /// Accumulates changes in each input stream and concatenates the final accumulated values on
    /// `flush`. Each stream has a polarity. Polarity `true` means that the stream is concatenated
    /// as is, polarity `false` means that the stream is concatenated with negated weights.
    ///
    /// This is a splitter operator that can produce outputs across multiple steps.
    ///
    /// # Motivation
    ///
    /// Concatenation is linear in its inputs and can be computed without accumulators; however this can be
    /// inefficient in some situations, e.g., when we're computing the difference between two mostly identical
    /// streams in the antijoin operator.
    pub fn accumulate_concat_zsets<K>(
        &self,
        streams: &[(Stream<Self, OrdZSet<K>>, bool)],
    ) -> Stream<Self, OrdZSet<K>>
    where
        K: DBData,
    {
        let factories = BatchReaderFactories::new::<K, (), ZWeight>();

        let inner_streams = streams
            .iter()
            .map(|(stream, polarity)| (stream.inner(), *polarity))
            .collect::<Vec<_>>();
        self.dyn_accumulate_concat_zsets(&factories, &inner_streams)
            .typed()
    }

    /// Concatenate accumulated values of multiple indexed Z-set streams.
    pub fn accumulate_concat_indexed_zsets<K, V>(
        &self,
        streams: &[(Stream<Self, OrdIndexedZSet<K, V>>, bool)],
    ) -> Stream<Self, OrdIndexedZSet<K, V>>
    where
        K: DBData,
        V: DBData,
    {
        let factories = BatchReaderFactories::new::<K, V, ZWeight>();

        let inner_streams = streams
            .iter()
            .map(|(stream, polarity)| (stream.inner(), *polarity))
            .collect::<Vec<_>>();
        self.dyn_accumulate_concat_indexed_zsets(&factories, &inner_streams)
            .typed()
    }
}

impl NestedCircuit {
    pub fn accumulate_concat_zsets<K>(
        &self,
        streams: &[(Stream<Self, OrdZSet<K>>, bool)],
    ) -> Stream<Self, OrdZSet<K>>
    where
        K: DBData,
    {
        let factories = BatchReaderFactories::new::<K, (), ZWeight>();

        let inner_streams = streams
            .iter()
            .map(|(stream, polarity)| (stream.inner(), *polarity))
            .collect::<Vec<_>>();
        self.dyn_accumulate_concat_zsets(&factories, &inner_streams)
            .typed()
    }

    pub fn accumulate_concat_indexed_zsets<K, V>(
        &self,
        streams: &[(Stream<Self, OrdIndexedZSet<K, V>>, bool)],
    ) -> Stream<Self, OrdIndexedZSet<K, V>>
    where
        K: DBData,
        V: DBData,
    {
        let factories = BatchReaderFactories::new::<K, V, ZWeight>();

        let inner_streams = streams
            .iter()
            .map(|(stream, polarity)| (stream.inner(), *polarity))
            .collect::<Vec<_>>();
        self.dyn_acumulate_concat_indexed_zsets(&factories, &inner_streams)
            .typed()
    }
}
