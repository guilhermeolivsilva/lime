#![cfg(test)]
#![allow(dead_code)]

use std::{borrow::Cow, rc::Rc};

use eggmock::{Gate, Id, Network, Node, Signal};
use lime_generic_def::{Cell, Instruction, InstructionType, Operand};
use rustc_hash::FxHashMap;

use crate::{
    ArchitectureMeta,
    compilation::{
        CandidateSelection, CompilationMode, CompilationParameters, compile,
        optimization::optimize_outputs,
    },
    copy::CopyGraph,
    cost::EqualCosts,
    definitions::{Ambit, AmbitCellType, FELIX, IMPLY, PLiM, SIMDRAM, SIMDRAMCellType},
    program::state::{Operation, Program},
    untyped_ntk::UntypedNetwork,
    validation::rebuild_network,
};

#[test]
fn print_copy_graphs() {
    println!("Ambit: {:?}", CopyGraph::build(&Ambit::new(), &EqualCosts));
    println!("PLiM: {:?}", CopyGraph::build(&PLiM::new(), &EqualCosts));
    println!("FELIX: {:?}", CopyGraph::build(&FELIX::new(), &EqualCosts));
    println!("IMPLY: {:?}", CopyGraph::build(&IMPLY::new(), &EqualCosts));
}

#[test]
fn test_opt() {
    let ambit = Ambit::new();
    let types: FxHashMap<Cow<'static, str>, &InstructionType<AmbitCellType>> = ambit
        .instructions()
        .iter()
        .map(|instr| (instr.name.clone(), instr))
        .collect();
    let mut program = Program(vec![
        Operation::Candidate(
            Instruction {
                inputs: vec![
                    Cell::new(AmbitCellType::T, 0),
                    Cell::new(AmbitCellType::T, 1),
                    Cell::new(AmbitCellType::T, 2),
                ],
                outputs: vec![],
                typ: types["TRA"].clone(),
            },
            Id::from_usize(0),
        ),
        Operation::Copy {
            computes_from_inverted: false,
            from: Cell::new(AmbitCellType::D, 1),
            to: Cell::new(AmbitCellType::T, 3),
            inverted: false,
            instructions: vec![Instruction {
                inputs: vec![Cell::new(AmbitCellType::D, 1)],
                outputs: vec![Operand {
                    cell: Cell::new(AmbitCellType::T, 3),
                    inverted: false,
                }],
                typ: types["RC"].clone(),
            }],
            spill: false,
        },
        Operation::Copy {
            from: Cell::new(AmbitCellType::D, 1),
            to: Cell::new(AmbitCellType::T, 1),
            inverted: false,
            instructions: vec![],
            spill: false,
            computes_from_inverted: false,
        },
        Operation::Copy {
            from: Cell::new(AmbitCellType::T, 3),
            to: Cell::new(AmbitCellType::T, 2),
            inverted: false,
            instructions: vec![],
            spill: false,
            computes_from_inverted: false,
        },
        Operation::Copy {
            from: Cell::new(AmbitCellType::T, 0),
            to: Cell::new(AmbitCellType::DCC, 1),
            inverted: true,
            instructions: vec![],
            spill: false,
            computes_from_inverted: false,
        },
    ]);
    println!("{program}");
    optimize_outputs(&mut program);
    println!("===================");
    println!("{program}");
}

fn mux1() -> Network<UntypedNetwork> {
    let mut ntk = Network::default();
    let i0 = Signal::new(ntk.add(Node::Input(0)), false);
    let i1 = Signal::new(ntk.add(Node::Input(1)), false);
    let i2 = Signal::new(ntk.add(Node::Input(2)), false);
    let f = Signal::new(ntk.add(Node::False), false);

    let n1 = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![i0, i1, f]))),
        false,
    );
    let n2 = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!i1, f, i2]))),
        false,
    );
    let n3 = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!f, n1, n2]))),
        false,
    );

    ntk.set_outputs(vec![n3]);

    ntk
}

fn mux2() -> Network<UntypedNetwork> {
    let mut ntk = Network::default();
    let i0 = Signal::new(ntk.add(Node::Input(0)), false);
    let i1 = Signal::new(ntk.add(Node::Input(1)), false);
    let i2 = Signal::new(ntk.add(Node::Input(2)), false);
    let f = Signal::new(ntk.add(Node::False), false);

    let n1 = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![i0, i1, f]))),
        false,
    );
    let n2 = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![n1, !i1, i2]))),
        false,
    );
    let n3 = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!f, n1, n2]))),
        false,
    );

    ntk.set_outputs(vec![n3]);

    ntk
}

// full adder in the decomposition used by full_adder.uop:
//   cout = maj(a, b, c)
//   m    = maj(!a, b, c)
//   s    = maj(!cout, a, m)
// outputs are [s, cout] like mockturtle's full_adder POs
fn fa_manual_form() -> Network<UntypedNetwork> {
    let mut ntk = Network::default();
    let a = Signal::new(ntk.add(Node::Input(0)), false);
    let b = Signal::new(ntk.add(Node::Input(1)), false);
    let c = Signal::new(ntk.add(Node::Input(2)), false);

    let cout = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![a, b, c]))),
        false,
    );
    let m = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!a, b, c]))),
        false,
    );
    let s = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!cout, a, m]))),
        false,
    );
    ntk.set_outputs(vec![s, cout]);
    ntk
}

// a full adder decomposition of the kind the LP extractor tends to pick, where
// the inverted carry is consumed by both remaining majority gates:
//   cout = maj(a, b, c)
//   m    = maj(!cout, a, b)
//   s    = maj(!cout, m, c)
fn fa_lp_form() -> Network<UntypedNetwork> {
    let mut ntk = Network::default();
    let a = Signal::new(ntk.add(Node::Input(0)), false);
    let b = Signal::new(ntk.add(Node::Input(1)), false);
    let c = Signal::new(ntk.add(Node::Input(2)), false);

    let cout = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![a, b, c]))),
        false,
    );
    let m = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!cout, a, b]))),
        false,
    );
    let s = Signal::new(
        ntk.add(Node::Gate(UntypedNetwork::Maj(vec![!cout, m, c]))),
        false,
    );
    ntk.set_outputs(vec![s, cout]);
    ntk
}

/// Compiles a full-adder network for SIMDRAM with the carry-in placed in DCC[1]
/// and, if `pin_carry_out` is set, the carry-out pinned to DCC[1] as well
/// (the loop-resident carry convention). Returns the instruction count.
fn compile_fa_simdram(
    ntk: Network<UntypedNetwork>,
    carry_in_dcc1: bool,
    pin_carry_out: bool,
) -> usize {
    let arch = SIMDRAM::new();
    let cost = EqualCosts;
    let arch = ArchitectureMeta {
        copy_graph: CopyGraph::build(&arch, &cost),
        arch,
    };
    let carry_cell = if carry_in_dcc1 {
        Cell::new(SIMDRAMCellType::DCC, 1)
    } else {
        Cell::new(SIMDRAMCellType::D, 2)
    };
    let input_cells = vec![
        Cell::new(SIMDRAMCellType::D, 0),
        Cell::new(SIMDRAMCellType::D, 1),
        carry_cell,
    ];
    let output_cells = if pin_carry_out {
        vec![None, Some(Cell::new(SIMDRAMCellType::DCC, 1))]
    } else {
        vec![None, None]
    };
    let network = ntk.clone();
    let result = compile(CompilationParameters {
        arch: Rc::new(arch),
        candidate_selection: CandidateSelection::All,
        cost: EqualCosts,
        disjunct_input_output: false,
        input_cells: input_cells.clone(),
        output_cells,
        mode: CompilationMode::Exhaustive,
        network,
    })
    .unwrap();
    println!("{}", result.program);
    for out in &result.outputs {
        println!("output: {out}");
    }
    if pin_carry_out {
        assert_eq!(
            result.outputs[1],
            Cell::new(SIMDRAMCellType::DCC, 1),
            "carry-out should honor the pin"
        );
    }
    // functional check: the program must implement the original network
    let rebuilt = rebuild_network(&result.program, &input_cells, &result.outputs)
        .expect("program should rebuild into a network");
    for inputs in 0..8u32 {
        let assignment = [inputs & 1 != 0, inputs & 2 != 0, inputs & 4 != 0];
        assert_eq!(
            simulate(&ntk, &assignment),
            simulate(&rebuilt, &assignment),
            "program differs from network for input {assignment:?}"
        );
    }
    result.program.instructions().count()
}

fn simulate(ntk: &Network<UntypedNetwork>, inputs: &[bool]) -> Vec<bool> {
    fn eval(
        ntk: &Network<UntypedNetwork>,
        cache: &mut FxHashMap<Id, bool>,
        inputs: &[bool],
        id: Id,
    ) -> bool {
        if let Some(&value) = cache.get(&id) {
            return value;
        }
        let value = match ntk.node(id) {
            Node::False => false,
            Node::Input(i) => inputs[*i as usize],
            Node::Gate(gate) => {
                let in_values = gate
                    .inputs()
                    .iter()
                    .map(|sig| eval(ntk, cache, inputs, sig.node_id()) ^ sig.is_inverted())
                    .collect::<Vec<_>>();
                match gate {
                    UntypedNetwork::And(_) => in_values.iter().all(|&v| v),
                    UntypedNetwork::Xor(_) => in_values.iter().fold(false, |a, &b| a ^ b),
                    UntypedNetwork::Maj(_) => {
                        in_values.iter().filter(|&&v| v).count() * 2 > in_values.len()
                    }
                }
            }
        };
        cache.insert(id, value);
        value
    }
    let mut cache = FxHashMap::default();
    ntk.outputs()
        .iter()
        .map(|sig| eval(ntk, &mut cache, inputs, sig.node_id()) ^ sig.is_inverted())
        .collect()
}

/// With the loop-resident carry convention (carry-in in DCC[1], carry-out pinned
/// to DCC[1]) and the full_adder.uop decomposition, the compiler should reach the
/// hand-written 8-instruction steady-state program.
#[test]
fn fa_manual_form_simdram_loop_carry() {
    let count = compile_fa_simdram(fa_manual_form(), true, true);
    assert!(count <= 8, "expected at most 8 instructions, got {count}");
}

/// The same convention with an extraction that consumes !cout twice cannot do
/// better than 9 instructions, but must not regress past it.
#[test]
fn fa_lp_form_simdram_loop_carry() {
    let count = compile_fa_simdram(fa_lp_form(), true, true);
    assert!(count <= 9, "expected at most 9 instructions, got {count}");
}

/// Without pinning, the previous behavior (outputs to D rows) must keep working.
#[test]
fn fa_manual_form_simdram_unpinned() {
    let count = compile_fa_simdram(fa_manual_form(), true, false);
    assert!(count <= 9, "expected at most 9 instructions, got {count}");
}

/// Baseline without any hints: all inputs and outputs in D rows.
#[test]
fn fa_manual_form_simdram_no_hints() {
    let count = compile_fa_simdram(fa_manual_form(), false, false);
    assert!(count <= 9, "expected at most 9 instructions, got {count}");
}

// mux as the factored form found by hand: bi = (i2 | !i3) & (i1 | i3),
// i.e. AND(OR(i2,!i3), OR(i1,i3)). The hand schedule does this in 8 Ambit ops.
fn mux_factored() -> Network<UntypedNetwork> {
    let mut ntk = Network::default();
    let i1 = Signal::new(ntk.add(Node::Input(0)), false);
    let i2 = Signal::new(ntk.add(Node::Input(1)), false);
    let i3 = Signal::new(ntk.add(Node::Input(2)), false);
    let f = Signal::new(ntk.add(Node::False), false);
    let t = !f;
    // OR(a,b) = maj(a, b, true)
    let g1 = Signal::new(ntk.add(Node::Gate(UntypedNetwork::Maj(vec![i2, !i3, t]))), false);
    let g2 = Signal::new(ntk.add(Node::Gate(UntypedNetwork::Maj(vec![i1, i3, t]))), false);
    // AND(a,b) = maj(a, b, false)
    let g3 = Signal::new(ntk.add(Node::Gate(UntypedNetwork::Maj(vec![g1, g2, f]))), false);
    ntk.set_outputs(vec![g3]);
    ntk
}

#[test]
fn mux_factored_ambit_instruction_count() {
    let arch = Ambit::new();
    let cost = EqualCosts;
    let arch = ArchitectureMeta {
        copy_graph: CopyGraph::build(&arch, &cost),
        arch,
    };
    let result = compile(CompilationParameters {
        arch: Rc::new(arch),
        candidate_selection: CandidateSelection::All,
        cost: EqualCosts,
        disjunct_input_output: false,
        input_cells: vec![
            Cell::new(AmbitCellType::D, 0),
            Cell::new(AmbitCellType::D, 1),
            Cell::new(AmbitCellType::D, 2),
        ],
        output_cells: vec![None],
        mode: CompilationMode::Exhaustive,
        network: mux_factored(),
    })
    .unwrap();
    println!("{}", result.program);
    let n = result.program.instructions().count();
    println!("instruction count: {n}");
    // The scheduler reaches the hand-found 8-op program when given the factored
    // network; the gap to `kbest` is purely which network extraction hands it.
    assert!(n <= 8, "expected at most 8 instructions, got {n}");
}

#[test]
fn test_compile() {
    let ntk = mux2();
    let arch = Ambit::new();
    let cost = EqualCosts;
    let arch = ArchitectureMeta {
        copy_graph: CopyGraph::build(&arch, &cost),
        arch,
    };
    let program = compile(CompilationParameters {
        arch: Rc::new(arch),
        candidate_selection: CandidateSelection::All,
        cost: EqualCosts,
        disjunct_input_output: false,
        input_cells: vec![
            Cell::new(AmbitCellType::D, 0),
            Cell::new(AmbitCellType::D, 1),
            Cell::new(AmbitCellType::D, 2),
        ],
        output_cells: vec![None; 1],
        mode: CompilationMode::Exhaustive,
        network: ntk,
    });
    println!("{}", program.unwrap().program)
}
