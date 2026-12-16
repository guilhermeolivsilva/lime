#pragma once

#include <eggmock.hpp>

#include <mockturtle/networks/mig.hpp>

#include <cstdint>

extern "C"
{
  struct rewriting_statistics
  {
    uint64_t t_runner;
    uint64_t n_nodes_pre_trim;
    uint64_t t_trim;
    uint64_t n_nodes_post_trim;
    uint64_t t_extractor;
    double rebuilt_ntk_cost;
  };
  struct compiler_statistics
  {
    rewriting_statistics rewrite;
    uint64_t ntk_size;
    uint64_t t_compile;
    double cost;
    uint64_t num_cells;
    uint64_t num_instr;
    bool validation_success;
  };
  enum class rewriting_strategy
  {
    none,
    lp,
    compiling,
    compiling_memusage,
    greedy_estimate,
    // ILP extraction enumerating the k cheapest structurally distinct networks;
    // all of them are compiled and the best program wins
    kbest,
    // cost-perturbed greedy extraction producing diverse candidate networks;
    // all of them are compiled and the best program wins (much cheaper than kbest)
    perturbed,
  };
  enum class compilation_mode
  {
    greedy,
    exhaustive,
  };
  enum class candidate_selection_mode
  {
    all,
    mig_based_compiler,
  };
  struct input_hint
  {
    uint32_t input_index;
    uint32_t cell_type_idx;
    uint32_t cell_index;
  };
  // pins a network output to a specific cell; pinning an output to the cell of
  // an input expresses a loop-carried value (e.g. a carry residing in DCC[1]
  // across loop iterations)
  struct output_hint
  {
    uint32_t output_index;
    uint32_t cell_type_idx;
    uint32_t cell_index;
  };
  // a cell, identified by its index into the architecture's cell type list and
  // its index within that type -- the same convention as input_hint /
  // output_hint. Index 0 is always the constant cell type, followed by the
  // architecture's cell types in alphabetical order by name, so for SIMDRAM and
  // Ambit: 0=bool, 1=D, 2=DCC, 3=T. Prefer resolving cells through
  // ffi_program::cell_type_names over hard-coding these indices.
  // For the constant cell type, cell_index is the value (0=false, 1=true).
  struct ffi_cell
  {
    uint32_t cell_type_idx;
    uint32_t cell_index;
  };
  // a cell together with the polarity it is written with; `inverted` is a
  // uint32_t rather than a bool so the struct is padding-free
  struct ffi_operand
  {
    ffi_cell cell;
    uint32_t inverted;
  };
  // one emitted instruction; opcode_id is stable per architecture, opcode_name
  // is the same instruction's name ("TRA" / "RC" / "RC_INV" / ...). All pointers
  // are owned by the ffi_program that produced them.
  struct ffi_instruction
  {
    uint32_t opcode_id;
    char const* opcode_name;
    ffi_cell const* inputs;
    uint64_t num_inputs;
    ffi_operand const* outputs;
    uint64_t num_outputs;
  };
  // the compiled program, flattened to one instruction stream in emission order.
  // input_cells / output_cells give the cell each network input was read from and
  // each network output ended up in, indexed by the network's own input/output
  // order.
  //
  // Fill by pointing compiler_settings::program_out at one of these; release with
  // lime_free_program.
  struct ffi_program
  {
    ffi_instruction const* instructions;
    uint64_t num_instructions;
    ffi_cell const* input_cells;
    uint64_t num_input_cells;
    ffi_cell const* output_cells;
    uint64_t num_output_cells;
    // names of the architecture's cell types ("Constant", "T", "DCC", "D", ...),
    // indexed by ffi_cell::cell_type_idx
    char const* const* cell_type_names;
    uint64_t num_cell_type_names;
    // opaque; only lime_free_program may interpret this
    void* owner;
  };
  struct compiler_settings
  {
    rewriting_strategy rewriting;
    uint64_t rewriting_size_factor;
    eggmock::receiver_ffi<bool> validator;
    compilation_mode mode;
    candidate_selection_mode candidate_selection;
    input_hint const* hints = nullptr;
    uint64_t num_hints = 0;
    output_hint const* output_hints = nullptr;
    uint64_t num_output_hints = 0;
    // number of extraction candidates evaluated by the kbest strategy
    // (0 selects the default)
    uint64_t num_extraction_candidates = 0;
    // if non-null, the winning candidate's program is written here
    ffi_program* program_out = nullptr;
  };
}

extern "C"
{
  // releases a program written to compiler_settings::program_out and resets it to
  // the empty state; safe on an already-freed or never-filled program
  void lime_free_program( ffi_program* program );

  eggmock::receiver_ffi<compiler_statistics> gp_compile_ambit( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_simdram( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_imply( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_felix( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_plim( compiler_settings settings );
}

// RAII holder for a program exported via compiler_settings::program_out:
//
//   program_holder prog;
//   settings.program_out = prog.out();
//   auto stat = eggmock::send_ntk( ntk, eggmock::receiver( gp_compile_simdram( settings ) ) );
//   for ( auto const& instr : prog.instructions() ) { ... }
//
class program_holder
{
public:
  program_holder() = default;
  program_holder( program_holder const& ) = delete;
  program_holder& operator=( program_holder const& ) = delete;
  program_holder( program_holder&& other ) noexcept : prog_( other.prog_ )
  {
    other.prog_ = ffi_program{};
  }
  program_holder& operator=( program_holder&& other ) noexcept
  {
    if ( this != &other )
    {
      lime_free_program( &prog_ );
      prog_ = other.prog_;
      other.prog_ = ffi_program{};
    }
    return *this;
  }
  ~program_holder() { lime_free_program( &prog_ ); }

  ffi_program* out() { return &prog_; }
  ffi_program const& get() const { return prog_; }

  ffi_instruction const* begin() const { return prog_.instructions; }
  ffi_instruction const* end() const { return prog_.instructions + prog_.num_instructions; }
  uint64_t size() const { return prog_.num_instructions; }

  ffi_cell const* input_cells() const { return prog_.input_cells; }
  uint64_t num_input_cells() const { return prog_.num_input_cells; }
  ffi_cell const* output_cells() const { return prog_.output_cells; }
  uint64_t num_output_cells() const { return prog_.num_output_cells; }

private:
  ffi_program prog_{};
};
