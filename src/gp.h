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
  };
}

extern "C"
{
  eggmock::receiver_ffi<compiler_statistics> gp_compile_ambit( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_simdram( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_imply( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_felix( compiler_settings settings );
  eggmock::receiver_ffi<compiler_statistics> gp_compile_plim( compiler_settings settings );
}
