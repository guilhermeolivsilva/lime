pub mod compilation;
pub mod copy;
pub mod cost;
pub mod definitions;
pub mod egraph;
pub mod program;
mod test;
pub mod untyped_ntk;
mod utils;
pub mod validation;

use std::{ffi::c_double, rc::Rc, time::Instant};

use derive_more::Deref;
pub use eggmock;
use eggmock::{Gate, Network, Node, Receiver, ReceiverFFI};
use itertools::Itertools;
pub use lime_generic_def;
use lime_generic_def::{Architecture, Cell, CellType};
pub use lime_macros::define_generic_architecture;

use crate::{
    compilation::{
        CandidateSelection, CompilationMode, CompilationParameters, CompilationResult, compile,
    },
    copy::CopyGraph,
    cost::{Cost, OperationCost},
    egraph::{RewritingStatistics, RewritingStrategy, rewriting_receiver},
    untyped_ntk::UntypedNetwork,
    validation::rebuild_network,
};

#[derive(Deref)]
pub struct ArchitectureMeta<CT> {
    #[deref]
    pub arch: Architecture<CT>,
    pub copy_graph: CopyGraph<CT>,
}

#[derive(Debug)]
#[repr(C)]
pub struct CompilerStatistics {
    pub rewrite: RewritingStatistics,
    pub ntk_size: u64,
    pub t_compile: u64,
    pub cost: c_double,
    pub num_cells: u64,
    pub num_instr: u64,
    pub validation_success: bool,
}

#[repr(C)]
pub struct InputHint {
    pub input_index: u32,
    pub cell_type_idx: u32,
    pub cell_index: u32,
}

#[repr(C)]
pub struct OutputHint {
    pub output_index: u32,
    pub cell_type_idx: u32,
    pub cell_index: u32,
}

#[repr(C)]
pub struct CompilerSettings {
    pub rewriting: RewritingStrategy,
    pub rewriting_size_factor: u64,
    pub validator: ReceiverFFI<'static, bool>,
    pub mode: CompilationMode,
    pub candidate_selector: CandidateSelection,
    pub hints: *const InputHint,
    pub num_hints: u64,
    pub output_hints: *const OutputHint,
    pub num_output_hints: u64,
    /// number of extraction candidates evaluated by the k-best rewriting
    /// strategy (0 selects the default)
    pub num_extraction_candidates: u64,
}

pub fn generic_compiler_entrypoint<CT: CellType, C: OperationCost<CT>>(
    arch: Architecture<CT>,
    cost: C,
    settings: CompilerSettings,
    disjunct_input_output: bool,
) -> impl Receiver<Gate = UntypedNetwork, Result = CompilerStatistics> {
    let arch = Rc::new(ArchitectureMeta {
        copy_graph: CopyGraph::build(&arch, &cost),
        arch,
    });
    rewriting_receiver(
        arch.clone(),
        settings.rewriting,
        settings.rewriting_size_factor as usize,
        match settings.num_extraction_candidates {
            0 => 32,
            n => n as usize,
        },
        settings.candidate_selector,
        settings.mode,
        cost.clone(),
        disjunct_input_output,
    )
    .map(move |(ntks, rewriting_statistics)| {
        let hints = if settings.num_hints > 0 {
            unsafe { std::slice::from_raw_parts(settings.hints, settings.num_hints as usize) }
        } else {
            &[]
        };
        let output_hints = if settings.num_output_hints > 0 {
            unsafe {
                std::slice::from_raw_parts(settings.output_hints, settings.num_output_hints as usize)
            }
        } else {
            &[]
        };

        // compile every extraction candidate and keep the cheapest program
        let num_candidates = ntks.len();
        let t_compile = Instant::now();
        let mut best: Option<(Cost, CompilationResult<CT>, Vec<Cell<CT>>, u64)> = None;
        for ntk in ntks {
            let input_cells = get_input_cells(&arch, &ntk, hints);
            let output_cells = get_output_cells(&arch, &ntk, output_hints);

            // add false node to match mockturtle network count if unchanged
            let ntk_size = ntk.size() as u64 + (!ntk.contains(&Node::False)) as u64;
            let Some(result) = compile(CompilationParameters {
                arch: arch.clone(),
                cost: cost.clone(),
                input_cells: input_cells.clone(),
                output_cells,
                network: ntk,
                mode: settings.mode,
                candidate_selection: settings.candidate_selector,
                disjunct_input_output,
            }) else {
                eprintln!("=== candidate could not be compiled, skipping");
                continue;
            };
            let program_cost = cost.program_cost(&result.program);
            if num_candidates > 1 {
                eprintln!(
                    "=== candidate compiled: cost {program_cost}, {} instructions",
                    result.program.instructions().count()
                );
            }
            if best
                .as_ref()
                .is_none_or(|(best_cost, ..)| program_cost < *best_cost)
            {
                best = Some((program_cost, result, input_cells, ntk_size));
            }
        }
        let t_compile = (Instant::now() - t_compile).as_millis() as u64;
        let (program_cost, result, input_cells, ntk_size) =
            best.expect("compiler should succeed");

        eprintln!("=== input cells: {:?}", input_cells);
        eprintln!("=== final program:");
        eprintln!("{}", result.program);

        eprintln!("=== output cells:");
        eprintln!("{}", result.outputs.iter().join("\n"));

        let validation_success =
            match rebuild_network(&result.program, &input_cells, &result.outputs) {
                Ok(ntk) => ntk.send(settings.validator.with_input()),
                Err(err) => {
                    eprintln!("could not rebuild network: {err:?}");
                    false
                }
            };

        let num_cells = result.program.num_cells() as u64;
        let num_instr = result.program.instructions().count() as u64;

        CompilerStatistics {
            cost: program_cost.0,
            ntk_size,
            rewrite: rewriting_statistics,
            t_compile,
            num_cells,
            num_instr,
            validation_success,
        }
    })
}

fn get_output_cells<CT: CellType, G: Gate>(
    arch: &Architecture<CT>,
    ntk: &Network<G>,
    hints: &[OutputHint],
) -> Vec<Option<Cell<CT>>> {
    ntk.outputs()
        .iter()
        .enumerate()
        .map(|(i, _)| {
            hints
                .iter()
                .find(|h| h.output_index == i as u32)
                .map(|h| {
                    let typ = arch.types().get(h.cell_type_idx as usize).unwrap_or_else(|| {
                        panic!(
                            "hint cell_type_idx {} out of range (architecture has {} cell types)",
                            h.cell_type_idx,
                            arch.types().len()
                        )
                    });
                    Cell::new(*typ, h.cell_index)
                })
        })
        .collect_vec()
}

fn get_input_cells<CT: CellType, G: Gate>(
    arch: &Architecture<CT>,
    ntk: &Network<G>,
    hints: &[InputHint],
) -> Vec<Cell<CT>> {
    let input_ct = arch
        .types()
        .iter()
        .find(|typ| typ.count().is_none())
        .expect("cell type with inifinite cells should be available");
    ntk.inputs()
        .iter()
        .enumerate()
        .map(|(i, _)| {
            hints
                .iter()
                .find(|h| h.input_index == i as u32)
                .map(|h| {
                    let typ = arch.types().get(h.cell_type_idx as usize).unwrap_or_else(|| {
                        panic!(
                            "hint cell_type_idx {} out of range (architecture has {} cell types)",
                            h.cell_type_idx,
                            arch.types().len()
                        )
                    });
                    Cell::new(*typ, h.cell_index)
                })
                .unwrap_or_else(|| Cell::new(*input_ct, i as u32))
        })
        .collect_vec()
}
