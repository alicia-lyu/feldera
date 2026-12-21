//! The two halves of an incremental join that a *shared pipeline output* builds apart.
//!
//! [`Stream::dyn_join_generic`] adds, for `a ⋈ b`, two `JoinTrace` operators and sums them:
//!
//! ```text
//! Δ(a ⋈ b) = Δa ⋈ b⁺ + a⁻ ⋈ Δb
//! ```
//!
//! Each reads a trace the join itself asked the circuit for: `b`'s trace after the step, and `a`'s
//! trace before it. [`Stream::shared_pipeline_output`](crate::Stream::shared_pipeline_output) (in
//! `mono.rs`) serves several views from one stored `a`, the output of a pipeline (`W`), so it
//! builds the two halves itself and shares what several views can share:
//!
//! * [`Stream::dyn_join_with_partner_trace`] is the first term, `σ(Δa) ⋈ b⁺`. It is one operator
//!   for each view, since `σ` is the view's own.
//! * [`Stream::dyn_join_with_stored_trace`] is the second term, `a⁻ ⋈ Δb`, on the stored integral
//!   of `a` that the caller built once. It is one operator for each partner stream, shared by the
//!   views that join that partner.
//!
//! Both are the `JoinTrace` that `dyn_join_generic` uses, over the same traces through the
//! circuit's trace cache, so the join computes what `dyn_join_generic` does; the tests in this
//! module and in `mono.rs` check it against one `join_generic` per view.

use std::panic::Location;

use crate::{
    Stream,
    algebra::IndexedZSet,
    circuit::{Circuit, RootCircuit},
    operator::{
        async_stream_operators::StreamingBinaryWrapper,
        dynamic::join::{JoinFactories, JoinTrace, TraceJoinFunc},
    },
    trace::Spine,
};

impl<I1> Stream<RootCircuit, I1>
where
    I1: IndexedZSet,
{
    /// The driving term `self ⋈ b⁺` of an incremental join: `self` is the delta of one side, and
    /// `partner` is the other side's stream, whose trace (after this step, through the circuit's
    /// trace cache) the join probes. `left_func` is [`TraceJoinFuncs::left`](
    /// crate::operator::dynamic::join::TraceJoinFuncs).
    ///
    /// A caller filters `self` first to join only some of the rows.
    #[track_caller]
    pub fn dyn_join_with_partner_trace<I2, Z>(
        &self,
        factories: &JoinFactories<I1, I2, (), Z>,
        partner: &Stream<RootCircuit, I2>,
        left_func: TraceJoinFunc<I1::Key, I1::Val, I2::Val, Z::Key, Z::Val>,
    ) -> Stream<RootCircuit, Z>
    where
        I2: IndexedZSet<Key = I1::Key>,
        Z: IndexedZSet,
    {
        let partner_trace = partner.dyn_shard_accumulate_trace(
            &factories.right_trace_factories,
            &factories.right_factories,
        );

        self.circuit().add_binary_operator(
            StreamingBinaryWrapper::new(JoinTrace::new(
                &factories.right_trace_factories,
                &factories.output_factories,
                factories.timed_item_factory,
                factories.timed_items_factory,
                false,
                left_func,
                Location::caller(),
                self.circuit().clone(),
            )),
            &self
                .dyn_shard_accumulate(&factories.left_factories)
                .into_enabled_stream(),
            &partner_trace,
        )
    }
}

impl<I2> Stream<RootCircuit, I2>
where
    I2: IndexedZSet,
{
    /// The partner-change term `a⁻ ⋈ self` of an incremental join: `self` is the delta of the
    /// partner side, and `stored` is the integral of the other side `a`, which the caller built
    /// (`dyn_shard_accumulate_integrate_trace`). The join reads `a` as it was before this step.
    /// `right_func` is [`TraceJoinFuncs::right`](crate::operator::dynamic::join::TraceJoinFuncs).
    #[track_caller]
    pub fn dyn_join_with_stored_trace<I1, Z>(
        &self,
        factories: &JoinFactories<I1, I2, (), Z>,
        stored: &Stream<RootCircuit, Spine<I1>>,
        right_func: TraceJoinFunc<I1::Key, I2::Val, I1::Val, Z::Key, Z::Val>,
    ) -> Stream<RootCircuit, Z>
    where
        I1: IndexedZSet<Key = I2::Key>,
        Z: IndexedZSet,
    {
        self.circuit().add_binary_operator(
            StreamingBinaryWrapper::new(JoinTrace::new(
                &factories.left_trace_factories,
                &factories.output_factories,
                factories.timed_item_factory,
                factories.timed_items_factory,
                false,
                right_func,
                Location::caller(),
                self.circuit().clone(),
            )),
            &self
                .dyn_shard_accumulate(&factories.right_factories)
                .into_enabled_stream(),
            &stored.accumulate_delay_trace(),
        )
    }
}

#[cfg(test)]
mod test {
    use crate::{OrdIndexedZSet, Runtime, ZWeight, circuit::CircuitConfig, utils::Tup2};
    use rand::{Rng, SeedableRng, rngs::StdRng};

    type Delta = Vec<Tup2<u64, Tup2<u64, ZWeight>>>;

    /// A random delta of up to `rows` rows over a few keys (so that keys collide across the
    /// three inputs and across steps), with weights of either sign.
    fn random_delta(rng: &mut StdRng, rows: usize) -> Delta {
        (0..rng.gen_range(0..=rows))
            .map(|_| {
                let weight = if rng.gen_bool(0.5) { 1 } else { -1 };
                Tup2(rng.gen_range(0..6), Tup2(rng.gen_range(0..8), weight))
            })
            .collect()
    }

    /// The shared join of every view equals one `join_generic` per view (over `σ(W)`), on random
    /// deltas that change `W` and both partners in the same transaction, and that cut a
    /// transaction into several steps.
    ///
    /// Three views: two on partner `S` (a σ that keeps even values; no σ and an output function
    /// that drops some matches) and one on partner `T` (a σ on the key, two output rows for each
    /// match), so that a partner's shared join is built once for two views and a second partner
    /// has its own.
    #[test]
    fn shared_pipeline_output_equals_one_join_generic_for_each_view() {
        type Out = OrdIndexedZSet<u64, Tup2<u64, u64>>;

        for seed in 0..20u64 {
            let (mut circuit, (w_in, s_in, t_in, views)) =
                Runtime::init_circuit(CircuitConfig::from(1), |circuit| {
                    let (w, w_in) = circuit.add_input_indexed_zset::<u64, u64>();
                    let (s, s_in) = circuit.add_input_indexed_zset::<u64, u64>();
                    let (t, t_in) = circuit.add_input_indexed_zset::<u64, u64>();
                    let shared = w.shared_pipeline_output("stored_w");

                    let pair = |k: &u64, v: &u64, v2: &u64| Some((*k, Tup2(*v, *v2)));
                    let drops_odd_matches = |k: &u64, v: &u64, v2: &u64| {
                        v2.is_multiple_of(2).then_some((*k, Tup2(*v, *v2)))
                    };
                    let twice = |k: &u64, v: &u64, v2: &u64| {
                        [(*k, Tup2(*v, *v2)), (*k + 100, Tup2(*v2, *v))]
                    };

                    let even = |_: &u64, v: &u64| v.is_multiple_of(2);
                    let every = |_: &u64, _: &u64| true;
                    let not_key_two = |k: &u64, _: &u64| *k != 2;

                    let views = vec![
                        (
                            shared.join(&s, even, pair).accumulate_output(),
                            w.filter(move |(k, v)| even(k, v))
                                .join_generic::<_, _, Out, _>(&s, pair)
                                .accumulate_output(),
                        ),
                        (
                            shared
                                .join(&s, every, drops_odd_matches)
                                .accumulate_output(),
                            w.join_generic::<_, _, Out, _>(&s, drops_odd_matches)
                                .accumulate_output(),
                        ),
                        (
                            shared.join(&t, not_key_two, twice).accumulate_output(),
                            w.filter(move |(k, v)| not_key_two(k, v))
                                .join_generic::<_, _, Out, _>(&t, twice)
                                .accumulate_output(),
                        ),
                    ];
                    Ok((w_in, s_in, t_in, views))
                })
                .unwrap();

            let mut rng = StdRng::seed_from_u64(seed);
            for transaction in 0..12 {
                circuit.start_transaction().unwrap();
                // One to three steps; each changes `W`, `S` and `T` together.
                for _ in 0..rng.gen_range(1..=3) {
                    w_in.append(&mut random_delta(&mut rng, 6));
                    s_in.append(&mut random_delta(&mut rng, 6));
                    t_in.append(&mut random_delta(&mut rng, 6));
                    circuit.step().unwrap();
                }
                circuit.commit_transaction().unwrap();
                for (view, (shared, native)) in views.iter().enumerate() {
                    assert_eq!(
                        shared.concat().consolidate(),
                        native.concat().consolidate(),
                        "seed {seed}, transaction {transaction}, view {view}"
                    );
                }
            }
            circuit.kill().unwrap();
        }
    }
}
