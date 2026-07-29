mod candidate_selection;
pub mod optimization;
pub mod step;

use std::rc::Rc;

use eggmock::{Gate, Id, Network, Node};
use itertools::Itertools;
use lime_generic_def::{Cell, CellPat, CellType, InputIndices, Instruction, Pats};
use rustc_hash::FxHashSet;

use crate::{
    ArchitectureMeta,
    compilation::{
        candidate_selection::{AllCandidates, MIGBasedCompilerCandidateSelection},
        optimization::optimize_outputs,
        step::{DefaultStepFn, place_signals},
    },
    cost::{Cost, OperationCost},
    program::{
        DummyProgramVersion, ProgramVersion,
        collection::DeltaCollectionProgramVersion,
        state::{Operation, Program, State, StateDelta, StateSavepoint},
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub enum CompilationMode {
    Greedy,
    Exhaustive,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub enum CandidateSelection {
    All,
    MIGBasedCompiler,
}

pub struct CompilationParameters<CT: CellType, G, C: OperationCost<CT>> {
    pub arch: Rc<ArchitectureMeta<CT>>,
    pub network: Network<G>,
    pub input_cells: Vec<Cell<CT>>,
    /// Per network output an optional pinned cell the output value has to end up
    /// in. Unpinned outputs are placed in cells of an unbounded cell type. Pinning
    /// an output to the cell of an input expresses a loop-carried value (the cell
    /// is read at the start and holds the output at the end, like a carry that
    /// stays resident across loop iterations).
    pub output_cells: Vec<Option<Cell<CT>>>,
    pub cost: C,
    pub mode: CompilationMode,
    pub candidate_selection: CandidateSelection,
    pub disjunct_input_output: bool,
}

pub trait StepFn<CT: CellType, G: Gate, C: OperationCost<CT>> {
    fn step(
        &self,
        params: &CompilationParameters<CT, G, C>,
        version: impl ProgramVersion<CT = CT, G = G, C = C>,
    );
}

pub struct CompilationResult<CT> {
    pub program: Program<CT>,
    pub outputs: Vec<Cell<CT>>,
}

pub fn compile<
    CT: CellType,
    G: Gate,
    C: OperationCost<CT>,
    P: Into<Rc<CompilationParameters<CT, G, C>>>,
>(
    params: P,
) -> Option<CompilationResult<CT>> {
    let params = params.into();
    let result = match &(params.mode, &params.candidate_selection) {
        (CompilationMode::Exhaustive, CandidateSelection::All) => {
            exhaustive_search(&params, DefaultStepFn(AllCandidates))
        }
        (CompilationMode::Exhaustive, CandidateSelection::MIGBasedCompiler) => {
            exhaustive_search(&params, DefaultStepFn(MIGBasedCompilerCandidateSelection))
        }
        (CompilationMode::Greedy, CandidateSelection::All) => {
            greedy_search(&params, &DefaultStepFn(AllCandidates))
        }
        (CompilationMode::Greedy, CandidateSelection::MIGBasedCompiler) => {
            greedy_search(&params, &DefaultStepFn(MIGBasedCompilerCandidateSelection))
        }
    }?;
    if result.outputs.len() != params.network.outputs().len() {
        None
    } else {
        Some(result)
    }
}

fn greedy_search<CT: CellType, G: Gate, C: OperationCost<CT>>(
    params: &Rc<CompilationParameters<CT, G, C>>,
    step: &impl StepFn<CT, G, C>,
) -> Option<CompilationResult<CT>> {
    let mut state = State::initialize(params);
    loop {
        if state.candidates().is_empty() {
            let mut state = state.savepoint();
            return finalize(&mut state, params);
        } else {
            let mut deltas = Vec::new();
            step.step(
                params,
                DeltaCollectionProgramVersion::new(state.savepoint(), params, &mut deltas),
            );
            let delta = deltas
                .into_iter()
                .min_by_key(|delta| params.cost.program_cost(delta.program_delta()))?;
            let mut state_sp = state.savepoint();
            state_sp.replay(delta);
            state_sp.retain();
        }
    }
}

/// Static facts about a compilation used to bound the exhaustive search.
struct SearchBounds {
    /// Number of gate nodes in the network. Every one of them has to be
    /// computed by at least one instruction, and `optimize_outputs` never
    /// removes a candidate instruction, so an uncomputed gate always costs at
    /// least `min_op_cost` in any completion.
    total_gates: usize,
    /// Cost of the cheapest instruction the architecture offers.
    min_op_cost: Cost,
}

impl SearchBounds {
    fn new<CT: CellType, G: Gate, C: OperationCost<CT>>(
        params: &CompilationParameters<CT, G, C>,
    ) -> Self {
        let total_gates = (0..params.network.size())
            .filter(|i| {
                matches!(
                    params.network.node(Id::from(*i as u32)),
                    Node::Gate(_)
                )
            })
            .count();
        let min_op_cost = params
            .arch
            .instructions()
            .iter()
            .map(|typ| {
                params.cost.cost(&Instruction::<CT> {
                    typ: typ.clone(),
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                })
            })
            .min()
            .unwrap_or_default();
        Self {
            total_gates,
            min_op_cost,
        }
    }

    /// Admissible lower bound on the cost of any completion of `program`.
    fn lower_bound<CT: CellType, C: OperationCost<CT>>(
        &self,
        cost: &C,
        program: &Program<CT>,
    ) -> Cost {
        let mut optimized = program.clone();
        optimize_outputs(&mut optimized);
        let computed = optimized
            .0
            .iter()
            .filter(|op| matches!(op, Operation::Candidate(..)))
            .count();
        let remaining = self.total_gates.saturating_sub(computed);
        cost.program_cost(&optimized) + self.min_op_cost * remaining as f64
    }
}

fn exhaustive_search<CT: CellType, G: Gate, C: OperationCost<CT>>(
    params: &Rc<CompilationParameters<CT, G, C>>,
    strategy: impl StepFn<CT, G, C>,
) -> Option<CompilationResult<CT>> {
    let mut state = State::initialize(params);
    let bounds = SearchBounds::new(params);

    // Warm-start the incumbent with the greedy solution. It is a valid program,
    // so its cost is an immediate upper bound and branch-and-bound can prune
    // from the very first branch -- otherwise the whole first root-to-leaf
    // descent runs unpruned before any incumbent exists, which is what makes
    // wider networks (add4, mul4) blow up.
    let mut result = greedy_search(params, &strategy).map(|greedy| {
        let cost = params.cost.program_cost(&greedy.program);
        (cost, greedy)
    });

    // Anytime search: optimal scheduling is exponential in the number of gates,
    // so a wide network (add4, mul4) cannot be searched to completion. Bound the
    // number of explored nodes and return the best incumbent found. Because the
    // incumbent is warm-started with the greedy solution, the result is always
    // at least as good as greedy, exactly optimal when the tree fits the budget
    // (all the small kernels do), and best-effort otherwise -- in bounded time.
    let mut budget = EXHAUSTIVE_NODE_BUDGET;
    exhaustive_search_recurse(
        params,
        &bounds,
        &mut result,
        &mut budget,
        state.savepoint(),
        vec![Default::default()],
        &strategy,
    );
    result.map(|(_, result)| result)
}

/// Maximum number of internal nodes the exhaustive search expands before it
/// stops and returns the best incumbent. Sized so the small kernels (fa, add2,
/// mux1, ...) are searched to completion (optimal), while wide networks stop in
/// bounded time with a best-effort (>= greedy) result.
const EXHAUSTIVE_NODE_BUDGET: u64 = 30_000;

fn exhaustive_search_recurse<CT: CellType, G: Gate, C: OperationCost<CT>>(
    params: &Rc<CompilationParameters<CT, G, C>>,
    bounds: &SearchBounds,
    best: &mut Option<(Cost, CompilationResult<CT>)>,
    budget: &mut u64,
    mut state: StateSavepoint<CT, G>,
    deltas: Vec<StateDelta<CT>>,
    step: &impl StepFn<CT, G, C>,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if state.candidates().is_empty() {
        // output placement can fail (e.g. conflicting pinned outputs); such a
        // branch is simply not a valid solution
        let Some(result) = finalize(&mut state, params) else {
            return;
        };
        let cost = params.cost.program_cost(&result.program);
        if best
            .as_ref()
            .map(|(prev_cost, best)| {
                cost < *prev_cost
                    || (cost == *prev_cost && best.program.num_cells() > result.program.num_cells())
            })
            .unwrap_or(true)
        {
            *best = Some((cost, result));
        }
    } else {
        // Explore the cheapest branches first: a good incumbent found early makes
        // the bound below prune far more of the remaining tree.
        let mut deltas = deltas;
        deltas.sort_by_key(|delta| params.cost.program_cost(delta.program_delta()));

        for delta in deltas {
            let mut state = state.savepoint();
            state.replay(delta);

            // Branch and bound: if no completion of this branch can beat the
            // incumbent, prune it. See `SearchBounds::lower_bound` -- note the
            // partial has to be run through `optimize_outputs` first, because
            // that pass *removes* copy operations, so the raw partial cost can
            // exceed the cost of the finished program and is NOT a valid bound.
            //
            // `>` rather than `>=`, so equal-cost branches are still explored --
            // `finalize` breaks cost ties by cell count.
            if let Some((best_cost, _)) = best.as_ref() {
                if bounds.lower_bound(&params.cost, state.program()) > *best_cost {
                    continue;
                }
            }

            let mut child_deltas = Vec::new();
            step.step(
                params,
                DeltaCollectionProgramVersion::new(state.savepoint(), params, &mut child_deltas),
            );

            exhaustive_search_recurse(params, bounds, best, budget, state, child_deltas, step);
        }
    }
}

fn finalize<CT: CellType, G: Gate, C: OperationCost<CT>>(
    state: &mut StateSavepoint<CT, G>,
    params: &Rc<CompilationParameters<CT, G, C>>,
) -> Option<CompilationResult<CT>> {
    let mut version = DummyProgramVersion::new(state, params);
    let unbounded = Pats(
        params
            .arch
            .types()
            .iter()
            .filter(|typ| typ.count().is_none())
            .map(|typ| CellPat::Type(*typ))
            .collect_vec()
            .into(),
    );
    let output_pats = params
        .network
        .outputs()
        .iter()
        .enumerate()
        .map(
            |(i, _)| match params.output_cells.get(i).copied().flatten() {
                Some(cell) => Pats::new(vec![CellPat::Cell(cell)]),
                None => unbounded.clone(),
            },
        )
        .collect_vec();
    let outputs = place_signals(
        &output_pats,
        InputIndices::None,
        params.network.outputs(),
        params,
        &mut version,
        &mut FxHashSet::default(),
    )?;
    let mut program = state.program().clone();
    optimize_outputs(&mut program);
    Some(CompilationResult { program, outputs })
}
