//! The two chained circuits in one runtime, as in the Q3 experiment's `Pipeline`.
//!
//! A transaction runs first on `base`, which holds the base relations in
//! primary-key input maps, and commits. Its net delta then goes to the view
//! side:
//!
//! * Native: the net delta's rows go to the generated view circuit's keyless
//!   tables, whole rows for deletions.
//! * Reconstructed (`merged-index`): the net delta is folded into the index's
//!   `Dlt` and appended (base maintenance); `MipViews` publishes `Old` and
//!   `Dlt`, collects once, and hands the driving deltas to the hand-written
//!   circuit's input handles. The changes of Supplier, Nation, Region and
//!   Orders, which are outside the index, go to their own input handles.
//!
//! A pipeline can be checkpointed into an image and reopened from it, the
//! merged index included (`write_checkpoint`, `reopen`), and can evict the
//! base tables' blocks from the buffer cache after each base transaction
//! (`set_evict_base`), as the Q3 experiment does.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
#[cfg(feature = "merged-index")]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
#[cfg(feature = "merged-index")]
use dbsp::circuit::checkpointer::Checkpointer;
#[cfg(feature = "merged-index")]
use dbsp::trace::merged_index::Pass;
use dbsp::trace::merged_index::{OwnerReads, SessionReads};
#[cfg(feature = "merged-index")]
use dbsp::utils::Tup6;
use dbsp::{
    circuit::{CircuitConfig, CircuitConstructor},
    dynamic::Erase,
    utils::{Tup1, Tup2},
    DBSPHandle, RootCircuit, Runtime,
};
use dbsp_adapters::{Catalog, CircuitCatalog, DeCollectionStream, RecordFormat};
use feldera_adapterlib::catalog::{OutputCollectionHandles, SerBatchReader, SerBatchReaderHandle};
use feldera_types::checkpoint::CheckpointMetadata;
use feldera_types::memory_pressure::MemoryPressure;
use feldera_types::program_schema::SqlIdentifier;
#[cfg(feature = "merged-index")]
use merged_index_p::mip_views::{MipViews, NamedReaderCounts};
#[cfg(feature = "merged-index")]
use q14_trie_view_circuit::off_trie::{
    NationVector, OffTrieDeltas, OrdersVector, RegionVector, SupplierVector,
};
#[cfg(feature = "merged-index")]
use serde_json::json;
use serde_json::Value;

use crate::data::{
    Change, Line, Nation, Order, Part, Partsupp, Region, Row, Supplier, V14Row, V16Row, V17Row,
    V19Row, V20Row, V2Row, V9Row, ViewRows,
};
#[cfg(feature = "merged-index")]
use crate::index::{date, decimal, index_rows, ManualIndex};
use crate::views::{names, View};

/// The base tables, by their catalog names.
const BASE_TABLES: [&str; 7] = [
    "REGION", "NATION", "SUPPLIER", "PART", "PARTSUPP", "ORDERS", "LINEITEM",
];

/// How a deletion names its row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeleteStyle {
    /// A primary-key table needs only the key (the base circuit's input maps).
    ByKey,
    /// A keyless Z-set needs the whole row (the native view circuit's inputs).
    #[cfg_attr(feature = "merged-index", allow(dead_code))]
    WholeRow,
}

/// The JSON input streams of one circuit's tables. The native view circuit has
/// no input for a table that no view of the build reads: the compiler leaves it
/// out, and the table's changes go nowhere.
struct Inputs {
    regions: Option<Box<dyn DeCollectionStream>>,
    nations: Option<Box<dyn DeCollectionStream>>,
    suppliers: Option<Box<dyn DeCollectionStream>>,
    parts: Option<Box<dyn DeCollectionStream>>,
    partsupps: Option<Box<dyn DeCollectionStream>>,
    orders: Option<Box<dyn DeCollectionStream>>,
    lines: Option<Box<dyn DeCollectionStream>>,
    deletes: DeleteStyle,
}

impl Inputs {
    fn new(catalog: &Catalog, deletes: DeleteStyle) -> Result<Self> {
        let input = |name: &str| -> Result<Option<Box<dyn DeCollectionStream>>> {
            match catalog.input_collection_handle(&SqlIdentifier::from(name)) {
                Some(collection) => {
                    let format = RecordFormat::Json(Default::default());
                    Ok(Some(collection.handle.configure_deserializer(format)?))
                }
                None if deletes == DeleteStyle::WholeRow => Ok(None),
                None => bail!("the base circuit has no input {name}"),
            }
        };
        Ok(Self {
            regions: input("REGION")?,
            nations: input("NATION")?,
            suppliers: input("SUPPLIER")?,
            parts: input("PART")?,
            partsupps: input("PARTSUPP")?,
            orders: input("ORDERS")?,
            lines: input("LINEITEM")?,
            deletes,
        })
    }

    /// Queues `change` for the circuit's next step.
    fn push(&mut self, change: &Change) -> Result<()> {
        submit(&mut self.regions, &change.regions, self.deletes)?;
        submit(&mut self.nations, &change.nations, self.deletes)?;
        submit(&mut self.suppliers, &change.suppliers, self.deletes)?;
        submit(&mut self.parts, &change.parts, self.deletes)?;
        submit(&mut self.partsupps, &change.partsupps, self.deletes)?;
        submit(&mut self.orders, &change.orders, self.deletes)?;
        submit(&mut self.lines, &change.lines, self.deletes)
    }
}

/// Queues `rows` on `stream`, if the circuit has it: insertions as whole rows,
/// deletions as `deletes` says.
fn submit<T: Row>(
    stream: &mut Option<Box<dyn DeCollectionStream>>,
    rows: &[(T, bool)],
    deletes: DeleteStyle,
) -> Result<()> {
    let Some(stream) = stream else {
        return Ok(());
    };
    for (row, insert) in rows {
        let json = match (insert, deletes) {
            (false, DeleteStyle::ByKey) => row.key_json(),
            _ => row.json(),
        };
        let bytes = serde_json::to_vec(&json)?;
        if *insert {
            stream.insert(&bytes, &None)?;
        } else {
            stream.delete(&bytes, &None)?;
        }
    }
    stream.flush();
    Ok(())
}

/// Runs one transaction of `circuit`, one step per element of `steps`, with
/// `push` called before each. Returns the time spent in `push`, which the
/// caller books apart from the circuit's.
fn run_transaction(
    circuit: &mut DBSPHandle,
    steps: Vec<Change>,
    mut push: impl FnMut(&Change) -> Result<()>,
) -> Result<Duration> {
    let mut pushing = Duration::ZERO;
    circuit.start_transaction()?;
    for step in &steps {
        let started = Instant::now();
        push(step)?;
        pushing += started.elapsed();
        if circuit.step()? {
            bail!("a step of the transaction committed it");
        }
    }
    circuit.commit_transaction()?;
    Ok(pushing)
}

/// One transaction's phases, by the accounting of `experiments/CLAUDE.md`:
/// base maintenance is the base circuit plus the index's upkeep, and IVM is
/// the view's transaction delta plus the view circuit. The other phases are
/// in neither.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    /// Converting the change into the base circuit's input rows.
    pub preparation: Duration,
    /// The base circuit's transaction, apart from `preparation`.
    pub base_circuit: Duration,
    /// Folding the net delta into `Dlt` and appending it, with the snapshot
    /// `Old` (reconstructed mode). Base maintenance: the index is base storage.
    pub index: Duration,
    /// Reading the net delta, the same in both modes. The driver's overhead: one
    /// DBSP circuit would pass it as an in-memory stream.
    pub forward: Duration,
    /// Preparing the view circuit's transaction delta. Native: converting the
    /// net delta into the input rows. Reconstructed: building the driving
    /// deltas from `Dlt`, and the batches of the tables outside the index from
    /// the net delta, and handing both to the input handles. The two
    /// operations differ, so the report shows this beside `ivm`.
    pub delta: Duration,
    /// The view circuit's transaction, apart from `delta`. Reconstructed, it
    /// starts with the scan session's collection of the touched groups.
    pub view: Duration,
    /// Publishing `Old` and `Dlt`, and finishing the publication
    /// (reconstructed mode).
    pub publication: Duration,
    /// Evicting the base tables' blocks from the buffer cache, after the base
    /// circuit's transaction (`Pipeline::set_evict_base`).
    pub base_eviction: Duration,
}

impl Timings {
    /// Base maintenance: `base_circuit + index`.
    pub fn base(&self) -> Duration {
        self.base_circuit + self.index
    }

    /// Incremental view maintenance: `delta + view`.
    pub fn ivm(&self) -> Duration {
        self.delta + self.view
    }
}

/// A committed transaction of both circuits.
pub struct Committed {
    /// The base circuit's net delta.
    pub net_delta: Change,
    pub timings: Timings,
    /// What the scan session read from the index (reconstructed mode).
    pub session_reads: Option<SessionReads>,
    /// What each partner reader did, with each view's own requests
    /// (reconstructed mode; null natively).
    pub reader_counts: Value,
    /// The buffer cache's cost that the base eviction freed.
    pub base_evicted_bytes: usize,
}

/// The base circuit and a view circuit in one runtime, with one storage
/// directory and one buffer cache.
pub struct Pipeline {
    base: DBSPHandle,
    base_catalog: Catalog,
    base_inputs: Inputs,
    view: DBSPHandle,
    view_catalog: Catalog,
    #[cfg(not(feature = "merged-index"))]
    view_inputs: Inputs,
    #[cfg(feature = "merged-index")]
    view_inputs: q14_trie_view_circuit::TrieInputs,
    #[cfg(feature = "merged-index")]
    index: ManualIndex,
    #[cfg(feature = "merged-index")]
    index_views: MipViews,
    #[cfg(feature = "merged-index")]
    session_pass: Pass,
    /// Whether Nation and Region may still load. They are assumed unchanging
    /// (decision of 2026-12-14), and V2 and V9 keep no integral to answer a change to
    /// them. A reopened image is loaded already.
    unchanging_tables_open: bool,
    /// Whether each transaction evicts the base tables' blocks after the
    /// base circuit's transaction.
    evict_base: bool,
    /// The base tables' snapshots that the last transaction's eviction took, for
    /// `orders_and_lines`; reading a base snapshot consumes it.
    base_snapshots: BTreeMap<&'static str, Arc<dyn SerBatchReader>>,
}

impl Pipeline {
    /// Builds both circuits in one runtime, base first.
    pub fn new(config: CircuitConfig) -> Result<Self> {
        let base_constructor = CircuitConstructor::new(|circuit: &mut RootCircuit| {
            q14_base_circuit::circuit::SqlCircuit::build(circuit).map_err(anyhow::Error::from)
        });
        #[cfg(not(feature = "merged-index"))]
        let view_constructor = CircuitConstructor::new(|circuit: &mut RootCircuit| {
            q14_view_circuit::circuit::SqlCircuit::build(circuit).map_err(anyhow::Error::from)
        });
        // The constructor runs on the view circuit's one worker, which hands
        // its input handles to the driver.
        #[cfg(feature = "merged-index")]
        let index_views = MipViews::new(q14_trie_view_circuit::VIEWS);
        // The index scan reads ahead with the window of the joins' tweak.
        #[cfg(feature = "merged-index")]
        index_views.set_readahead_window(config.dev_tweaks.prefetch_window());
        #[cfg(feature = "merged-index")]
        let view_input_slot = Arc::new(OnceLock::new());
        #[cfg(feature = "merged-index")]
        let view_constructor = {
            let state = index_views.clone();
            let slot = view_input_slot.clone();
            CircuitConstructor::new(move |circuit: &mut RootCircuit| {
                let (catalog, inputs) = q14_trie_view_circuit::build(circuit, state.clone())
                    .map_err(anyhow::Error::from)?;
                slot.set(inputs)
                    .map_err(|_| anyhow::anyhow!("the view circuit is built once"))?;
                Ok(catalog)
            })
        };

        let mut circuits =
            Runtime::init_circuits(config, vec![base_constructor, view_constructor])?;
        let (view, view_catalog) = circuits.pop().context("missing view circuit")?;
        let (base, base_catalog) = circuits.pop().context("missing base circuit")?;
        // A primary-key table's delta stream stays idle until enabled.
        for name in BASE_TABLES {
            base_catalog
                .output_handles(&SqlIdentifier::from(name))
                .with_context(|| format!("missing base relation {name}"))?
                .enable_count
                .enable();
        }
        check_view_set(&view_catalog)?;
        let base_inputs = Inputs::new(&base_catalog, DeleteStyle::ByKey)?;
        #[cfg(not(feature = "merged-index"))]
        let view_inputs = Inputs::new(&view_catalog, DeleteStyle::WholeRow)?;
        #[cfg(feature = "merged-index")]
        let view_inputs = view_input_slot
            .get()
            .context("the view circuit did not hand over its input handles")?
            .clone();
        #[cfg(feature = "merged-index")]
        let index = ManualIndex::new(base.runtime())?;
        Ok(Self {
            base,
            base_catalog,
            base_inputs,
            view,
            view_catalog,
            view_inputs,
            #[cfg(feature = "merged-index")]
            index,
            #[cfg(feature = "merged-index")]
            index_views,
            #[cfg(feature = "merged-index")]
            session_pass: Pass::Seek,
            unchanging_tables_open: true,
            evict_base: false,
            base_snapshots: BTreeMap::new(),
        })
    }

    /// Builds both circuits from the checkpoint `image` of the storage
    /// directory in `config`, and in reconstructed mode restores the merged
    /// index from it. Its outputs are empty until a transaction runs.
    pub fn reopen(mut config: CircuitConfig, image: &CheckpointMetadata) -> Result<Self> {
        config
            .storage
            .as_mut()
            .context("reopening an image needs file storage")?
            .init_checkpoint = Some(image.uuid);
        let mut pipeline = Self::new(config)?;
        pipeline.unchanging_tables_open = false;
        #[cfg(feature = "merged-index")]
        pipeline
            .index
            .restore(Checkpointer::checkpoint_dir(image.uuid))?;
        Ok(pipeline)
    }

    /// Checkpoints both circuits, and in reconstructed mode the merged index,
    /// into one DBSP checkpoint of the runtime's storage directory, and
    /// publishes it: the image that [`Self::reopen`] reads. It must run
    /// between transactions.
    pub fn write_checkpoint(&mut self) -> Result<CheckpointMetadata> {
        let committer = DBSPHandle::checkpoint_circuits(&mut [&mut self.base, &mut self.view])?;
        // The index is state outside the circuits: it is saved into the
        // checkpoint's directory before the commit, which then protects its
        // files.
        #[cfg(feature = "merged-index")]
        self.index
            .save(Checkpointer::checkpoint_dir(committer.uuid()))?;
        Ok(committer.commit()?.publish()?)
    }

    /// Makes each transaction evict the base tables' blocks from the buffer
    /// cache once the base circuit's transaction has committed, so that the
    /// view phase finds only view state and the index there (Q3 measurement
    /// version 16). Loading does not evict.
    pub fn set_evict_base(&mut self, evict: bool) {
        self.evict_base = evict;
    }

    /// The profile graphs of the base circuit and the view circuit, as JSON
    /// (the one worker's): every operator and trace, with its persistent id
    /// and its region, as Q3's driver writes them for the trace inventory.
    pub fn profile_graphs(&mut self) -> Result<(String, String)> {
        let base = self.base.graph_profile()?.worker_graphs[0].to_json();
        let view = self.view.graph_profile()?.worker_graphs[0].to_json();
        Ok((base, view))
    }

    /// The runtime of both circuits.
    pub fn runtime(&self) -> &Runtime {
        self.base.runtime()
    }

    /// DBSP's memory pressure level now.
    pub fn memory_pressure(&self) -> MemoryPressure {
        self.base.runtime().current_memory_pressure()
    }

    /// The worker's run reads so far, per read owner, over both circuits: one
    /// worker runs them, so either handle gives the same totals. The index
    /// scan runs on the driver's thread and is not among them.
    pub fn worker_run_reads(&mut self) -> Result<OwnerReads> {
        Ok(self.view.run_reads()?)
    }

    /// Whether every background merge is idle: both circuits', and the
    /// index's in reconstructed mode.
    pub fn is_background_merge_idle(&mut self) -> Result<bool> {
        let idle = self.base.is_background_merge_idle()? && self.view.is_background_merge_idle()?;
        #[cfg(feature = "merged-index")]
        let idle = idle && self.index.is_background_merge_idle()?;
        Ok(idle)
    }

    /// Makes the partner reads check that every key of the circuit's delta is
    /// one of their reader's requests (reconstructed mode).
    pub fn enable_contract_check(&self) {
        #[cfg(feature = "merged-index")]
        self.index_views.enable_contract_check();
    }

    /// How the scan session passes untouched groups (reconstructed mode). Every run seeks;
    /// stepping is the tests' reference (Q3 decision of 2026-12-03).
    #[cfg(all(test, feature = "merged-index"))]
    pub fn set_session_pass(&mut self, pass: Pass) {
        self.session_pass = pass;
    }

    /// Runs `change` as one transaction of each circuit, base first, and
    /// returns the base circuit's net delta with the phases' times. With
    /// `stepped`, each circuit's transaction has a step for each table
    /// (`Change::steps`). The native view circuit takes the net delta in the same
    /// steps; the reconstructed one takes all of it, which one collection
    /// prepared, in the first, and nothing in the rest.
    ///
    /// Refuses a change of Nation or Region once they, an order, a supply or a line item
    /// have been loaded, before either circuit sees it, and in both modes, so that their
    /// transcripts stay comparable.
    pub fn transact(&mut self, change: Change, stepped: bool) -> Result<Committed> {
        let changes_unchanging_tables = !change.nations.is_empty() || !change.regions.is_empty();
        if changes_unchanging_tables && !self.unchanging_tables_open {
            bail!(
                "Nation or Region changed after Nation, Region, an order, a supply or a line item \
                 had been loaded: they are assumed unchanging, and V2 and V9 keep no integral to answer a \
                 change to them"
            );
        }
        if changes_unchanging_tables
            || !change.orders.is_empty()
            || !change.partsupps.is_empty()
            || !change.lines.is_empty()
        {
            self.unchanging_tables_open = false;
        }
        let mut timings = Timings::default();
        self.base_snapshots.clear();
        let steps = change.steps(stepped);
        let base_inputs = &mut self.base_inputs;
        let started = Instant::now();
        timings.preparation =
            run_transaction(&mut self.base, steps, |step| base_inputs.push(step))?;
        timings.base_circuit = started.elapsed().saturating_sub(timings.preparation);

        let started = Instant::now();
        let net_delta = self.net_delta()?;
        timings.forward = started.elapsed();

        // Before the index upkeep, which reads the index, not the base tables.
        let mut base_evicted_bytes = 0;
        if self.evict_base {
            let started = Instant::now();
            base_evicted_bytes = self.evict_base_blocks()?;
            timings.base_eviction = started.elapsed();
        }

        let (session_reads, reader_counts) = self.run_view(&net_delta, stepped, &mut timings)?;
        Ok(Committed {
            net_delta,
            timings,
            session_reads,
            reader_counts,
            base_evicted_bytes,
        })
    }

    /// Takes the base tables' snapshots, evicts every block of their files
    /// from the runtime's buffer cache in one pass, and keeps the snapshots for
    /// `orders_and_lines`. Returns the cache cost freed.
    fn evict_base_blocks(&mut self) -> Result<usize> {
        let mut files = HashSet::new();
        for name in BASE_TABLES {
            let snapshot = self.base_snapshot(name)?;
            files.extend(
                snapshot
                    .batches()
                    .iter()
                    .filter_map(|batch| batch.file_reader())
                    .map(|file| file.file_id()),
            );
            self.base_snapshots.insert(name, snapshot);
        }
        Ok(self
            .base
            .runtime()
            .foreground_buffer_cache(0)
            .evict_files(&files))
    }

    /// The base relation `name` after the last transaction. Taking a base
    /// snapshot consumes it, so take one per relation per transaction.
    fn base_snapshot(&self, name: &str) -> Result<Arc<dyn SerBatchReader>> {
        Ok(self
            .base_catalog
            .output_handles(&SqlIdentifier::from(name))
            .with_context(|| format!("missing base relation {name}"))?
            .integrate_handle
            .as_ref()
            .with_context(|| format!("base relation {name} is not materialized"))?
            .concat()
            .snapshot())
    }

    #[cfg(not(feature = "merged-index"))]
    fn run_view(
        &mut self,
        net_delta: &Change,
        stepped: bool,
        timings: &mut Timings,
    ) -> Result<(Option<SessionReads>, Value)> {
        let steps = net_delta.clone().steps(stepped);
        let view_inputs = &mut self.view_inputs;
        let started = Instant::now();
        timings.delta = run_transaction(&mut self.view, steps, |step| view_inputs.push(step))?;
        timings.view = started.elapsed().saturating_sub(timings.delta);
        Ok((None, Value::Null))
    }

    /// Appends the net delta to the index and publishes `Old` and `Dlt`. The
    /// session collects once, before the transaction; its steps share it.
    /// Returns what the session read and what each reader did.
    #[cfg(feature = "merged-index")]
    fn run_view(
        &mut self,
        net_delta: &Change,
        stepped: bool,
        timings: &mut Timings,
    ) -> Result<(Option<SessionReads>, Value)> {
        let started = Instant::now();
        let (old, dlt) = self.index.append(index_rows(net_delta)?)?;
        timings.index = started.elapsed();

        let started = Instant::now();
        self.index_views
            .publish(old, dlt)
            .map_err(anyhow::Error::msg)?;
        timings.publication = started.elapsed();

        // The collection's preparation of the driving deltas is `delta`; the
        // rest of it, the scan, is the view's.
        let started = Instant::now();
        let collection = self
            .base
            .runtime()
            .with_buffer_cache(0, || self.index_views.collect(self.session_pass))
            .map_err(anyhow::Error::msg)?;
        let scan = started
            .elapsed()
            .saturating_sub(collection.delta_preparation);
        let started = Instant::now();
        self.view_inputs
            .set(collection.driving, off_trie_deltas(net_delta)?);
        timings.delta = collection.delta_preparation + started.elapsed();

        // The inputs are already set: each step pushes nothing.
        let started = Instant::now();
        run_transaction(&mut self.view, Change::default().steps(stepped), |_| Ok(()))?;
        timings.view = scan + started.elapsed();

        // Outside the timers: only the report needs the counts.
        let counts = self
            .index_views
            .reader_counts()
            .map_err(anyhow::Error::msg)?;
        let counts = counts.iter().map(reader_counts_json).collect();

        let started = Instant::now();
        let reads = self.index_views.finish().map_err(anyhow::Error::msg)?;
        timings.publication += started.elapsed();
        Ok((Some(reads), counts))
    }

    /// Reads, and so drains, the base circuit's delta streams: the net change
    /// of each base relation in the last transaction. An upsert shows as a
    /// deletion of the old row and an insertion of the new one.
    fn net_delta(&self) -> Result<Change> {
        Ok(Change {
            regions: self.delta_rows("REGION", Region::parse)?,
            nations: self.delta_rows("NATION", Nation::parse)?,
            suppliers: self.delta_rows("SUPPLIER", Supplier::parse)?,
            parts: self.delta_rows("PART", Part::parse)?,
            partsupps: self.delta_rows("PARTSUPP", Partsupp::parse)?,
            orders: self.delta_rows("ORDERS", Order::parse)?,
            lines: self.delta_rows("LINEITEM", Line::parse)?,
        })
    }

    fn delta_rows<T>(
        &self,
        name: &str,
        parse: impl Fn(&Value) -> Result<T>,
    ) -> Result<Vec<(T, bool)>> {
        let handle = self
            .base_catalog
            .output_handles(&SqlIdentifier::from(name))
            .with_context(|| format!("missing base relation {name}"))?;
        read_rows(&*handle.delta_handle, Rows::MapValues, parse)?
            .into_iter()
            .map(|(row, weight)| match weight {
                1 => Ok((row, true)),
                -1 => Ok((row, false)),
                _ => bail!("{name} delta has weight {weight}; primary keys allow only +1 and -1"),
            })
            .collect()
    }

    /// The orders in `order_keys` that exist and their line items, from the base
    /// circuit's Orders and Lineitem after the last transaction: RF2's rows. Both
    /// modes find them here, since MI_P is keyed by part and cannot find an order's
    /// line items. The reads go through the runtime's buffer cache.
    ///
    /// It uses the snapshots that the last transaction's base eviction took, or
    /// else takes them. Taking a base snapshot consumes it, so call this at
    /// most once per transaction.
    pub fn orders_and_lines(
        &mut self,
        order_keys: &BTreeSet<i64>,
    ) -> Result<(Vec<Order>, Vec<Line>)> {
        let orders = self.take_base_snapshot("ORDERS")?;
        let lines = self.take_base_snapshot("LINEITEM")?;
        self.base.runtime().with_buffer_cache(0, || {
            let mut order_cursor = orders.cursor(RecordFormat::Json(Default::default()))?;
            let mut line_cursor = lines.cursor(RecordFormat::Json(Default::default()))?;
            let (mut found_orders, mut found_lines) = (Vec::new(), Vec::new());
            for &order_key in order_keys {
                order_cursor.seek_key(Tup1(order_key).erase());
                if order_cursor.key_valid() {
                    let order = Order::parse(&order_cursor.val_to_json()?)?;
                    if order.key == order_key {
                        found_orders.push(order);
                    }
                }
                line_cursor.seek_key(Tup2(order_key, i32::MIN).erase());
                while line_cursor.key_valid() {
                    let line = Line::parse(&line_cursor.val_to_json()?)?;
                    if line.order_key != order_key {
                        break;
                    }
                    found_lines.push(line);
                    line_cursor.step_key();
                }
            }
            Ok((found_orders, found_lines))
        })
    }

    /// The snapshot of the base relation `name` that the last transaction's base
    /// eviction took, or else a new one.
    fn take_base_snapshot(&mut self, name: &'static str) -> Result<Arc<dyn SerBatchReader>> {
        match self.base_snapshots.remove(name) {
            Some(snapshot) => Ok(snapshot),
            None => self.base_snapshot(name),
        }
    }

    /// The last transaction's change of every view, and the views after it.
    /// `V14` is as large as Lineitem, so only loading and verification read the
    /// views.
    pub fn view_output(&self) -> Result<(ViewRows, ViewRows)> {
        let rows = ViewRows {
            v2: self.view_rows(View::V2, V2Row::parse)?,
            v9: self.view_rows(View::V9, V9Row::parse)?,
            v14: self.view_rows(View::V14, V14Row::parse)?,
            v16: self.view_rows(View::V16, V16Row::parse)?,
            v17: self.view_rows(View::V17, V17Row::parse)?,
            v19: self.view_rows(View::V19, V19Row::parse)?,
            v20: self.view_rows(View::V20, V20Row::parse)?,
        };
        Ok((self.view_delta()?, rows))
    }

    /// The last transaction's change of every view. The views' snapshots are
    /// left unread, and the next transaction replaces them.
    pub fn view_delta(&self) -> Result<ViewRows> {
        Ok(ViewRows {
            v2: self.view_changes(View::V2, V2Row::parse)?,
            v9: self.view_changes(View::V9, V9Row::parse)?,
            v14: self.view_changes(View::V14, V14Row::parse)?,
            v16: self.view_changes(View::V16, V16Row::parse)?,
            v17: self.view_changes(View::V17, V17Row::parse)?,
            v19: self.view_changes(View::V19, V19Row::parse)?,
            v20: self.view_changes(View::V20, V20Row::parse)?,
        })
    }

    /// `view`'s materialized rows; none for a view outside this build's set.
    fn view_rows<T: Ord>(
        &self,
        view: View,
        parse: fn(&Value) -> Result<T>,
    ) -> Result<BTreeMap<T, i64>> {
        if !view.is_built() {
            return Ok(BTreeMap::new());
        }
        let snapshot = self
            .view_handles(view)?
            .integrate_handle
            .as_ref()
            .with_context(|| format!("{} has no materialized snapshot", view.name()))?;
        Ok(consolidated(read_rows(&**snapshot, Rows::ZSetKeys, parse)?))
    }

    /// The change of `view` in the last transaction; none for a view outside
    /// this build's set.
    fn view_changes<T: Ord>(
        &self,
        view: View,
        parse: fn(&Value) -> Result<T>,
    ) -> Result<BTreeMap<T, i64>> {
        if !view.is_built() {
            return Ok(BTreeMap::new());
        }
        let delta = &self.view_handles(view)?.delta_handle;
        Ok(consolidated(read_rows(&**delta, Rows::ZSetKeys, parse)?))
    }

    fn view_handles(&self, view: View) -> Result<&OutputCollectionHandles> {
        self.view_catalog
            .output_handles(&SqlIdentifier::from(view.name()))
            .with_context(|| format!("missing {} output", view.name()))
    }
}

/// The net delta's rows of the tables outside the index, as the hand-written
/// circuit takes them.
#[cfg(feature = "merged-index")]
fn off_trie_deltas(net_delta: &Change) -> Result<OffTrieDeltas> {
    let suppliers = weighted(&net_delta.suppliers, |supplier| {
        let columns = Tup6::new(
            supplier.comment.as_str().into(),
            supplier.name.as_str().into(),
            supplier.address.as_str().into(),
            supplier.nation_key,
            supplier.phone.as_str().into(),
            decimal(supplier.balance_cents)?,
        );
        Ok(Tup2(Tup1::new(supplier.key), columns))
    })?;
    let nations = weighted(&net_delta.nations, |nation| {
        let columns = Tup2(nation.name.as_str().into(), nation.region_key);
        Ok(Tup2(Tup1::new(nation.key), columns))
    })?;
    let regions = weighted(&net_delta.regions, |region| {
        let columns = Tup1::new(region.name.as_str().into());
        Ok(Tup2(Tup1::new(region.key), columns))
    })?;
    let orders = weighted(&net_delta.orders, |order| {
        let columns = Tup1::new(date(&order.date)?);
        Ok(Tup2(Tup1::new(order.key), columns))
    })?;
    Ok(OffTrieDeltas {
        suppliers: SupplierVector::from_tuples((), suppliers),
        nations: NationVector::from_tuples((), nations),
        regions: RegionVector::from_tuples((), regions),
        orders: OrdersVector::from_tuples((), orders),
    })
}

/// Each row of `rows` as `convert` gives it, with its weight: +1 for an insertion,
/// -1 for a deletion.
#[cfg(feature = "merged-index")]
fn weighted<T, R>(
    rows: &[(T, bool)],
    convert: impl Fn(&T) -> Result<R>,
) -> Result<Vec<Tup2<R, i64>>> {
    rows.iter()
        .map(|(row, insert)| Ok(Tup2(convert(row)?, if *insert { 1 } else { -1 })))
        .collect()
}

/// Fails unless the view circuit in `catalog` maintains exactly the views of
/// this build: a native circuit that was generated for another set would else
/// be measured, or miss a view.
fn check_view_set(catalog: &Catalog) -> Result<()> {
    for view in View::ALL {
        let name = view.name();
        let in_circuit = catalog.output_handles(&SqlIdentifier::from(name)).is_some();
        if in_circuit != view.is_built() {
            bail!(
                "this build {} {name}, but its view circuit does not match: rerun \
                 `generate.sh --views {}`",
                if view.is_built() {
                    "maintains"
                } else {
                    "leaves out"
                },
                names().join(",")
            );
        }
    }
    Ok(())
}

/// One reader's counts for the report. Its own work is shared by the views;
/// `sources` gives what each view, or several that ask for the same, asked for.
#[cfg(feature = "merged-index")]
fn reader_counts_json(reader: &NamedReaderCounts) -> Value {
    let sources: serde_json::Map<_, _> = reader
        .sources
        .iter()
        .map(|(views, counts)| (views.clone(), json!(counts)))
        .collect();
    json!({
        "reader": reader.reader,
        "requests": reader.counts.requests,
        "keys_kept": reader.counts.keys_kept,
        "values_taken": reader.counts.values_taken,
        "sources": sources,
    })
}

/// Where a batch keeps its rows.
#[derive(Clone, Copy)]
enum Rows {
    /// A primary-key map: the values.
    MapValues,
    /// A Z-set: the keys.
    ZSetKeys,
}

/// Every row of a batch with its weight.
fn read_rows<T>(
    handle: &dyn SerBatchReaderHandle,
    rows_in: Rows,
    parse: impl Fn(&Value) -> Result<T>,
) -> Result<Vec<(T, i64)>> {
    let reader = handle.concat();
    let mut cursor = reader.cursor(RecordFormat::Json(Default::default()))?;
    let mut rows = Vec::new();
    while cursor.key_valid() {
        match rows_in {
            Rows::MapValues => {
                while cursor.val_valid() {
                    rows.push((parse(&cursor.val_to_json()?)?, cursor.weight()));
                    cursor.step_val();
                }
            }
            Rows::ZSetKeys => rows.push((parse(&cursor.key_to_json()?)?, cursor.weight())),
        }
        cursor.step_key();
    }
    Ok(rows)
}

fn consolidated<T: Ord>(rows: Vec<(T, i64)>) -> BTreeMap<T, i64> {
    let mut result = BTreeMap::new();
    for (row, weight) in rows {
        *result.entry(row).or_default() += weight;
    }
    result.retain(|_, weight| *weight != 0);
    result
}
