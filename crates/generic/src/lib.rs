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

use std::{
    ffi::{CString, c_char, c_double, c_void},
    rc::Rc,
    time::Instant,
};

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
    program::state::Program,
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

/// A cell, identified by its index into [`Architecture::types`] and its index
/// within that cell type. Mirrors the `cell_type_idx` convention already used by
/// [`InputHint`] / [`OutputHint`]: index 0 is always the constant cell type,
/// followed by the architecture's cell types **in alphabetical order by name**
/// (the generated cell-type enum is built from a `BTreeMap`). For SIMDRAM and
/// Ambit that is 0=bool, 1=D, 2=DCC, 3=T. Prefer resolving cells through
/// [`FfiProgram::cell_type_names`] rather than hard-coding these indices.
///
/// For the constant cell type, `cell_index` is the constant's value
/// (0=false, 1=true).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCell {
    pub cell_type_idx: u32,
    pub cell_index: u32,
}

/// A cell together with the polarity it is read/written with. `inverted` is a
/// `u32` rather than a `bool` so the struct has no padding on any target.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiOperand {
    pub cell: FfiCell,
    pub inverted: u32,
}

/// One emitted instruction. `opcode_id` is [`InstructionType::id`], stable for a
/// given architecture; `opcode_name` is the same instruction's name ("TRA", "RC",
/// "RC_INV", ...) as a NUL-terminated string. Both are provided so consumers can
/// dispatch on the id and still produce readable diagnostics. All pointers are
/// owned by the [`FfiProgram`] that produced them.
#[repr(C)]
pub struct FfiInstruction {
    pub opcode_id: u32,
    pub opcode_name: *const c_char,
    pub inputs: *const FfiCell,
    pub num_inputs: u64,
    pub outputs: *const FfiOperand,
    pub num_outputs: u64,
}

/// The compiled program, flattened to a single instruction stream in emission
/// order. `input_cells` / `output_cells` record which cell each network input was
/// read from and each network output ended up in, indexed by the network's own
/// input/output order — code generation needs both to wire the template up to
/// real DRAM rows.
///
/// Fill by passing a pointer to one of these as `CompilerSettings::program_out`;
/// release with `lime_free_program`.
#[repr(C)]
pub struct FfiProgram {
    pub instructions: *const FfiInstruction,
    pub num_instructions: u64,
    pub input_cells: *const FfiCell,
    pub num_input_cells: u64,
    pub output_cells: *const FfiCell,
    pub num_output_cells: u64,
    /// Names of the architecture's cell types ("Constant", "T", "DCC", "D", ...),
    /// indexed by `FfiCell::cell_type_idx`. Lets consumers map cells onto their
    /// own row naming by name rather than by a hard-coded index.
    pub cell_type_names: *const *const c_char,
    pub num_cell_type_names: u64,
    /// Opaque handle to the backing allocation; only `lime_free_program` may
    /// interpret it.
    pub owner: *mut c_void,
}

impl FfiProgram {
    pub const EMPTY: Self = Self {
        instructions: std::ptr::null(),
        num_instructions: 0,
        input_cells: std::ptr::null(),
        num_input_cells: 0,
        output_cells: std::ptr::null(),
        num_output_cells: 0,
        cell_type_names: std::ptr::null(),
        num_cell_type_names: 0,
        owner: std::ptr::null_mut(),
    };
}

/// Backing storage for an [`FfiProgram`]. The per-instruction operand vectors and
/// name strings are heap-allocated individually, so moving this struct into its
/// `Box` does not invalidate the pointers stored in `instructions`.
struct ProgramStorage {
    instructions: Vec<FfiInstruction>,
    // only ever read through the raw pointers held in `instructions` /
    // `cell_type_name_ptrs`, but must stay owned here so those stay valid
    #[allow(dead_code)]
    input_operands: Vec<Vec<FfiCell>>,
    #[allow(dead_code)]
    output_operands: Vec<Vec<FfiOperand>>,
    #[allow(dead_code)]
    names: Vec<CString>,
    #[allow(dead_code)]
    cell_type_names: Vec<CString>,
    cell_type_name_ptrs: Vec<*const c_char>,
    input_cells: Vec<FfiCell>,
    output_cells: Vec<FfiCell>,
}

/// Releases a program previously written to `CompilerSettings::program_out` and
/// resets `program` to the empty state. Safe to call on an already-freed or
/// never-filled program.
///
/// # Safety
/// `program` must be null or point to an `FfiProgram` filled in by this library.
pub unsafe fn free_program(program: *mut FfiProgram) {
    if program.is_null() {
        return;
    }
    let owner = unsafe { (*program).owner };
    if !owner.is_null() {
        drop(unsafe { Box::from_raw(owner as *mut ProgramStorage) });
    }
    unsafe { *program = FfiProgram::EMPTY };
}

fn export_program<CT: CellType>(
    arch: &Architecture<CT>,
    program: &Program<CT>,
    input_cells: &[Cell<CT>],
    output_cells: &[Cell<CT>],
    out: *mut FfiProgram,
) {
    // `Architecture::types` is the same ordering the hint API indexes into, so a
    // cell exported here can be fed straight back in as an input/output hint.
    let type_idx = |typ: CT| -> u32 {
        arch.types()
            .iter()
            .position(|t| *t == typ)
            .expect("every cell type used by a program must belong to the architecture")
            as u32
    };
    let ffi_cell = |cell: Cell<CT>| FfiCell {
        cell_type_idx: type_idx(cell.typ()),
        cell_index: cell.index(),
    };

    let instructions = program.instructions().collect_vec();
    let names = instructions
        .iter()
        .map(|instr| {
            CString::new(instr.typ.name.as_ref()).expect("instruction name should not contain NUL")
        })
        .collect_vec();
    let input_operands = instructions
        .iter()
        .map(|instr| instr.inputs.iter().map(|c| ffi_cell(*c)).collect_vec())
        .collect_vec();
    let output_operands = instructions
        .iter()
        .map(|instr| {
            instr
                .outputs
                .iter()
                .map(|op| FfiOperand {
                    cell: ffi_cell(op.cell),
                    inverted: op.inverted as u32,
                })
                .collect_vec()
        })
        .collect_vec();

    let ffi_instructions = instructions
        .iter()
        .enumerate()
        .map(|(i, instr)| FfiInstruction {
            opcode_id: instr.typ.id as u32,
            opcode_name: names[i].as_ptr(),
            inputs: input_operands[i].as_ptr(),
            num_inputs: input_operands[i].len() as u64,
            outputs: output_operands[i].as_ptr(),
            num_outputs: output_operands[i].len() as u64,
        })
        .collect_vec();

    let cell_type_names = arch
        .types()
        .iter()
        .map(|typ| {
            CString::new(typ.name().as_ref()).expect("cell type name should not contain NUL")
        })
        .collect_vec();
    let cell_type_name_ptrs = cell_type_names.iter().map(|n| n.as_ptr()).collect_vec();

    let storage = Box::new(ProgramStorage {
        instructions: ffi_instructions,
        input_operands,
        output_operands,
        names,
        cell_type_names,
        cell_type_name_ptrs,
        input_cells: input_cells.iter().map(|c| ffi_cell(*c)).collect_vec(),
        output_cells: output_cells.iter().map(|c| ffi_cell(*c)).collect_vec(),
    });

    let view = FfiProgram {
        instructions: storage.instructions.as_ptr(),
        num_instructions: storage.instructions.len() as u64,
        input_cells: storage.input_cells.as_ptr(),
        num_input_cells: storage.input_cells.len() as u64,
        output_cells: storage.output_cells.as_ptr(),
        num_output_cells: storage.output_cells.len() as u64,
        cell_type_names: storage.cell_type_name_ptrs.as_ptr(),
        num_cell_type_names: storage.cell_type_name_ptrs.len() as u64,
        owner: Box::into_raw(storage) as *mut c_void,
    };
    unsafe { *out = view };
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
    /// if non-null, the winning candidate's program is written here as a
    /// structured instruction array; release it with `lime_free_program`
    pub program_out: *mut FfiProgram,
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

        if !settings.program_out.is_null() {
            export_program(
                &arch.arch,
                &result.program,
                &input_cells,
                &result.outputs,
                settings.program_out,
            );
        }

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
