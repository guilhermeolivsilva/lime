use std::f64;

use either::Either;
use itertools::Itertools;
use lime_generic_def::{
    Cell, CellPat, CellType, PatBase, Pats,
    set::{AllOrNone, Set},
};
use ordered_float::OrderedFloat;
use rustc_hash::FxHashSet;

use crate::{
    copy::{CopyGraph, INode, graph::Edge, start_operations},
    cost::Cost,
    program::{
        ProgramVersion,
        state::{CellStates, Operation},
    },
    utils::Mean,
};

/// A possible single-copy spill of a value to `to_cell`.
pub struct SpillOption<'g, CT> {
    edge: &'g Edge<CT>,
    pub to_cell: Cell<CT>,
    pub cost: Cost,
}

/// Enumerates the possible single-copy spill targets for the value in `from_cell`,
/// cheapest first. Cells in `not` are excluded. For unbounded cell types only one
/// representative free cell is returned (free cells of such a type are
/// interchangeable), while for bounded types every free cell is enumerated, since
/// the concrete choice can matter for later operand placements.
pub fn spill_target_options<'g, CT: CellType>(
    copy_graph: &'g CopyGraph<CT>,
    state: &impl CellStates<CT>,
    from_cell: Cell<CT>,
    not: &impl Set<Cell<CT>>,
) -> Vec<SpillOption<'g, CT>> {
    let mut options = start_operations(
        copy_graph,
        INode {
            node: CellPat::Cell(from_cell),
            invert: false,
            jumped_from: Some(CellPat::Cell(from_cell)),
        },
        &FxHashSet::default(),
    )
    .flat_map(|(edge, to_node)| {
        let cells = match to_node.node {
            CellPat::Type(typ) => {
                let free = state.free_cells(typ);
                let candidates = free
                    .iter()
                    .filter(|idx| !not.contains(&Cell::new(typ, *idx)));
                if typ.count().is_none() {
                    Either::Left(candidates.take(1))
                } else {
                    Either::Right(candidates)
                }
                .map(|idx| Cell::new(typ, idx))
                .collect_vec()
            }
            CellPat::Cell(cell) => {
                if !not.contains(&cell) && state.free_cells(cell.typ()).contains(cell.index()) {
                    vec![cell]
                } else {
                    Vec::new()
                }
            }
        };
        cells.into_iter().map(move |cell| SpillOption {
            edge,
            to_cell: cell,
            cost: edge.cost,
        })
    })
    .collect_vec();
    options.sort_by(|a, b| a.cost.cmp(&b.cost));
    let mut seen = FxHashSet::default();
    options.retain(|option| seen.insert((option.to_cell, option.edge.inverted)));
    options
}

/// Performs the spill described by `option`, moving the value out of `from_cell`.
pub fn apply_spill_option<V: ProgramVersion + ?Sized>(
    version: &mut V,
    from_cell: Cell<V::CT>,
    option: &SpillOption<'_, V::CT>,
) {
    let Some(signal) = version.state().cell(from_cell) else {
        return;
    };
    version
        .state_mut()
        .set(option.to_cell, signal ^ option.edge.inverted);
    let operation = Operation::Copy {
        from: from_cell,
        to: option.to_cell,
        inverted: option.edge.inverted,
        instructions: option.edge.instantiate(from_cell, option.to_cell).collect(),
        spill: true,
        computes_from_inverted: option.edge.computes_from_inverted,
    };
    version.state_mut().set(from_cell, None);
    version.append(operation);
}

pub fn spill_if_necessary<V: ProgramVersion + ?Sized>(version: &mut V, from_cell: Cell<V::CT>) {
    let Some(signal) = version.state().cell(from_cell) else {
        return;
    };
    if version
        .state()
        .cells_with_id(signal.node_id())
        .nth(1)
        .is_some()
    {
        version.state_mut().set(from_cell, None);
        return;
    }
    force_spill(version, from_cell, &AllOrNone::None);
}

pub fn force_spill<V: ProgramVersion + ?Sized>(
    version: &mut V,
    from_cell: Cell<V::CT>,
    not: &impl Set<Cell<V::CT>>,
) {
    if version.state().cell(from_cell).is_none() {
        return;
    }
    let params = version.parameters().clone();
    let options = spill_target_options(&params.arch.copy_graph, version.state(), from_cell, not);
    let option = options
        .first()
        .expect("a spill target should be available");
    apply_spill_option(version, from_cell, option);
}

fn estimate_spill_cost_cell_pat<V: ProgramVersion>(
    version: &V,
    pat: CellPat<V::CT>,
) -> Option<Cost> {
    if pat.cell_type() == <V::CT as CellType>::CONSTANT {
        return None;
    }
    start_operations(
        &version.parameters().arch.copy_graph,
        INode {
            node: pat,
            invert: false,
            jumped_from: Some(pat),
        },
        &FxHashSet::default(),
    )
    .map(|op| op.0.cost)
    .min()
}

pub fn estimate_spill_cost_operand_pats<V: ProgramVersion>(
    version: &V,
    pats: &Pats<CellPat<V::CT>>,
) -> Cost {
    assert!(!pats.is_empty());
    pats.iter()
        .flat_map(|pat| estimate_spill_cost_cell_pat(version, *pat))
        .mean()
        .unwrap_or(OrderedFloat(f64::INFINITY))
}
