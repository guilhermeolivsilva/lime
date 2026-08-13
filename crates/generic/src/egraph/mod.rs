use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use egg::{AstDepth, EGraph, Extractor, LpExtractor, Runner};
use eggmock::{EggExt, Network, NetworkReceiver, Receiver};
use lime_generic_def::CellType;

use crate::{
    ArchitectureMeta,
    compilation::CandidateSelection,
    cost::OperationCost,
    egraph::{
        analysis::LimeAnalysis,
        comp_extraction::CompilingCostFunction,
        kbest_lp::KBestLpExtractor,
        opt_extractor::OptExtractor,
        transform::{JitteredCost, LpInversionCostFunction, rebuild_network, transform_egraph},
        trimming::trim_egraph,
    },
    untyped_ntk::{UntypedNetwork, UntypedNetworkLanguage, create_rewrites},
};

mod analysis;
mod comp_extraction;
mod kbest_lp;
mod opt_extractor;
mod transform;
mod trimming;

#[repr(C)]
pub enum RewritingStrategy {
    None,
    LP,
    Compiling,
    CompilingMemusage,
    GreedyEstimate,
    /// ILP extraction that enumerates the K cheapest structurally distinct
    /// networks (via no-good cuts); the caller compiles all of them and keeps
    /// the best program.
    KBest,
    /// Generates several structurally distinct near-optimal networks by
    /// cost-perturbed greedy extraction; the caller compiles all of them and
    /// keeps the best program. Much cheaper than [`RewritingStrategy::KBest`].
    Perturbed,
}

/// Additional objective slack allowed beyond the optimum when enumerating
/// k-best (ILP) extraction candidates. This admits slightly larger networks,
/// whose schedules can still win (e.g. by recomputing a value instead of
/// spilling).
const KBEST_OBJECTIVE_SLACK: f64 = 2.0;

/// CBC time limit in seconds per k-best (ILP) solve; when exceeded, the best
/// incumbent found so far is used as the candidate.
const KBEST_SOLVE_TIME_LIMIT: f64 = 60.0;

/// Amplitude of the per-node cost jitter used to diversify the greedy
/// extractions in the [`RewritingStrategy::Perturbed`] strategy. Chosen on the
/// order of a single instruction's cost so that jitter can reorder choices
/// among near-optimal decompositions without preferring badly larger ones.
const KBEST_JITTER_AMPLITUDE: f64 = 1.0;

/// Structural hash of a rebuilt network, used to deduplicate candidates
/// produced by different jitter seeds.
fn network_signature(ntk: &Network<UntypedNetwork>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    ntk.outputs().hash(&mut h);
    for i in 0..ntk.size() {
        ntk.node(eggmock::Id::from(i as u32)).hash(&mut h);
    }
    h.finish()
}

#[derive(Debug)]
#[repr(C)]
pub struct RewritingStatistics {
    pub t_runner: u64,
    pub n_nodes_pre_trim: u64,
    pub t_trim: u64,
    pub n_nodes_post_trim: u64,
    pub t_extractor: u64,
    pub rebuilt_ntk_cost: std::ffi::c_double,
}

pub fn rewriting_receiver<CT: CellType, C: OperationCost<CT>>(
    arch: Rc<ArchitectureMeta<CT>>,
    strategy: RewritingStrategy,
    size_factor: usize,
    num_candidates: usize,
    candidate_selection: CandidateSelection,
    cost: C,
    disjunct_input_output: bool,
) -> impl Receiver<Gate = UntypedNetwork, Result = (Vec<Network<UntypedNetwork>>, RewritingStatistics)>
{
    EGraph::<UntypedNetworkLanguage, LimeAnalysis>::default().map(move |(egraph, mut outputs)| {
        eprintln!("rewriting to size {size_factor}");
        let rules = create_rewrites(&arch);

        // Capture the pre-rewrite (input) network before saturation. On the
        // pristine e-graph every e-class holds exactly the original e-node, so
        // this extraction reproduces the hand-authored structure verbatim. It is
        // injected as a guaranteed compile-off candidate below, so the selected
        // program can never be worse than the no-rewriting baseline -- the fix
        // for heavily-shared kernels (e.g. kogge-stone) where saturate+extract
        // loses the original cross-output sharing and inflates the op count.
        let baseline_ntk = if matches!(
            strategy,
            RewritingStrategy::Perturbed | RewritingStrategy::KBest
        ) {
            Some(
                Extractor::new(&egraph, AstDepth)
                    .send(NetworkReceiver::default(), outputs.iter().cloned())
                    .unwrap(),
            )
        } else {
            None
        };

        let t_runner = Instant::now();
        let mut egraph = if !matches!(strategy, RewritingStrategy::None) {
            let runner = Runner::default()
                .with_node_limit(size_factor * egraph.total_size())
                .with_egraph(egraph)
                .with_iter_limit(usize::MAX)
                .with_time_limit(Duration::new(60 * 5, 0))
                .run(&rules);
            eprintln!("Rewriting done! Report: {}", runner.report());
            runner.egraph
        } else {
            egraph
        };
        let t_runner = (Instant::now() - t_runner).as_millis() as u64;
        let mut rebuilt_ntk_cost = 0.0;

        // canonicalize IDs
        outputs.iter_mut().for_each(|id| *id = egraph.find(*id));

        let n_nodes_pre_trim = egraph.total_number_of_nodes() as u64;
        let t_trim = Instant::now();
        if matches!(strategy, RewritingStrategy::Compiling) {
            trim_egraph(&mut egraph, &outputs);
        }
        let t_trim = (Instant::now() - t_trim).as_millis() as u64;
        let n_nodes_post_trim = egraph.total_number_of_nodes() as u64;
        eprintln!("Trimmed to size {}", egraph.total_number_of_nodes());

        let t_extractor = Instant::now();
        let mut ntks = match strategy {
            RewritingStrategy::Compiling | RewritingStrategy::CompilingMemusage => {
                let extractor = OptExtractor::new(
                    &egraph,
                    CompilingCostFunction {
                        arch,
                        candidate_selection,
                        cost,
                        disjunct_input_output,
                        memusage: matches!(strategy, RewritingStrategy::CompilingMemusage),
                    },
                );
                vec![
                    extractor
                        .choices()
                        .send(NetworkReceiver::default(), outputs.iter().cloned())
                        .unwrap(),
                ]
            }
            RewritingStrategy::GreedyEstimate => {
                eprintln!("transforming");
                let (transformed, outputs) = transform_egraph(&egraph, &arch, &outputs);
                eprintln!("extracting");
                let mut cost = LpInversionCostFunction::new(&arch, cost.clone());
                let extractor = Extractor::new(&transformed, cost.clone());
                let (cost, ntk) = rebuild_network(&extractor, &outputs, &arch, &mut cost);
                rebuilt_ntk_cost = cost;
                vec![ntk]
            }
            RewritingStrategy::LP => {
                eprintln!("transforming");
                let (transformed, outputs) = transform_egraph(&egraph, &arch, &outputs);
                eprintln!("extracting");
                let mut cost = LpInversionCostFunction::new(&arch, cost.clone());
                let mut extractor = LpExtractor::new(&transformed, cost.clone());
                let (expr, outputs) = extractor.solve_multiple(&outputs);
                let (cost, ntk) = rebuild_network(&expr, &outputs, &arch, &mut cost);
                rebuilt_ntk_cost = cost;
                vec![ntk]
            }
            RewritingStrategy::KBest => {
                eprintln!("transforming");
                let (transformed, outputs) = transform_egraph(&egraph, &arch, &outputs);
                eprintln!(
                    "extracting {num_candidates} candidates by k-best ILP (transformed \
                     e-graph: {} classes, {} nodes)",
                    transformed.number_of_classes(),
                    transformed.total_number_of_nodes()
                );
                let mut cost = LpInversionCostFunction::new(&arch, cost.clone());
                let mut extractor = KBestLpExtractor::new(&transformed, cost.clone());
                let solutions = extractor.solve_k(
                    &outputs,
                    num_candidates,
                    KBEST_OBJECTIVE_SLACK,
                    KBEST_SOLVE_TIME_LIMIT,
                );
                let ntks = solutions
                    .iter()
                    .map(|solution| {
                        let (cost, ntk) =
                            rebuild_network(&solution.expr, &solution.roots, &arch, &mut cost);
                        eprintln!(
                            "=== extraction candidate: objective {:.3}, cost {cost}, size {}",
                            solution.objective,
                            ntk.size()
                        );
                        (cost, ntk)
                    })
                    .collect::<Vec<_>>();
                rebuilt_ntk_cost = ntks.first().map(|(cost, _)| *cost).unwrap_or(0.0);
                ntks.into_iter().map(|(_, ntk)| ntk).collect()
            }
            RewritingStrategy::Perturbed => {
                eprintln!("transforming");
                let (transformed, outputs) = transform_egraph(&egraph, &arch, &outputs);
                eprintln!(
                    "extracting up to {num_candidates} candidates by cost-perturbed greedy \
                     extraction (transformed e-graph: {} classes, {} nodes)",
                    transformed.number_of_classes(),
                    transformed.total_number_of_nodes()
                );
                let base = LpInversionCostFunction::new(&arch, cost.clone());
                let mut ntks: Vec<(f64, Network<UntypedNetwork>)> = Vec::new();
                let mut seen = rustc_hash::FxHashSet::default();
                for seed in 0..num_candidates as u64 {
                    // seed 0 is the unperturbed greedy extraction (the LP optimum
                    // structure); later seeds jitter node costs to diversify
                    let amplitude = if seed == 0 { 0.0 } else { KBEST_JITTER_AMPLITUDE };
                    let jittered = JitteredCost::new(base.clone(), seed, amplitude);
                    let extractor = Extractor::new(&transformed, jittered);
                    let mut acct = base.clone();
                    let (c, ntk) = rebuild_network(&extractor, &outputs, &arch, &mut acct);
                    if seen.insert(network_signature(&ntk)) {
                        ntks.push((c, ntk));
                    }
                }
                eprintln!(
                    "=== {} distinct candidate networks from {num_candidates} extractions",
                    ntks.len()
                );
                rebuilt_ntk_cost = ntks
                    .iter()
                    .map(|(cost, _)| *cost)
                    .fold(f64::INFINITY, f64::min);
                ntks.into_iter().map(|(_, ntk)| ntk).collect()
            }
            RewritingStrategy::None => vec![
                Extractor::new(&egraph, AstDepth)
                    .send(NetworkReceiver::default(), outputs.iter().cloned())
                    .unwrap(),
            ],
        };
        // Compile-off fallback: append the pre-rewrite network so the downstream
        // "compile every candidate, keep the cheapest" selection is guaranteed to
        // be no worse than the no-rewriting baseline.
        if let Some(baseline_ntk) = baseline_ntk {
            ntks.push(baseline_ntk);
        }
        let t_extractor = (Instant::now() - t_extractor).as_millis() as u64;
        eprintln!("t-extractor: {t_extractor}");

        (
            ntks,
            RewritingStatistics {
                n_nodes_post_trim,
                n_nodes_pre_trim,
                t_extractor,
                t_runner,
                t_trim,
                rebuilt_ntk_cost,
            },
        )
    })
}
