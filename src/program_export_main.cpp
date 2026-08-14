// Dumps a compiled program through the structured program-export FFI
// (compiler_settings::program_out), in a stable diffable form.
//
// This is the reference consumer of the export path: it exercises exactly what
// a code generator needs -- the instruction stream in emission order, the cell
// each network input was read from, and the cell each network output ended up
// in -- and it doubles as the regression pin for the SIMDRAM full adder
// (`fa simdram exhaustive all none 0 loop-carry` must stay at 8 instructions).
#include "gp.h"
#include "utils.h"

#include <cstdlib>
#include <cstring>
#include <iostream>
#include <mockturtle/networks/aig.hpp>
#include <mockturtle/networks/mig.hpp>
#include <mockturtle/networks/xag.hpp>
#include <string>

namespace
{

std::string cell_str( ffi_program const& prog, ffi_cell const& cell )
{
  std::string name = cell.cell_type_idx < prog.num_cell_type_names
                         ? prog.cell_type_names[cell.cell_type_idx]
                         : ( "type" + std::to_string( cell.cell_type_idx ) );
  return name + "[" + std::to_string( cell.cell_index ) + "]";
}

std::string operand_str( ffi_program const& prog, ffi_operand const& op )
{
  return ( op.inverted ? "!" : "" ) + cell_str( prog, op.cell );
}

void print_program( ffi_program const& prog )
{
  std::cout << "cell_types:";
  for ( uint64_t i = 0; i < prog.num_cell_type_names; i++ )
    std::cout << " " << i << "=" << prog.cell_type_names[i];
  std::cout << "\n";

  std::cout << "input_cells:";
  for ( uint64_t i = 0; i < prog.num_input_cells; i++ )
    std::cout << " " << i << "=" << cell_str( prog, prog.input_cells[i] );
  std::cout << "\n";

  std::cout << "output_cells:";
  for ( uint64_t i = 0; i < prog.num_output_cells; i++ )
    std::cout << " " << i << "=" << cell_str( prog, prog.output_cells[i] );
  std::cout << "\n";

  for ( uint64_t i = 0; i < prog.num_instructions; i++ )
  {
    auto const& instr = prog.instructions[i];
    std::cout << "instr " << i << ": " << instr.opcode_name << "(id " << instr.opcode_id << ") (";
    for ( uint64_t j = 0; j < instr.num_inputs; j++ )
      std::cout << ( j ? ", " : "" ) << cell_str( prog, instr.inputs[j] );
    std::cout << ")";
    if ( instr.num_outputs > 0 )
    {
      std::cout << " -> (";
      for ( uint64_t j = 0; j < instr.num_outputs; j++ )
        std::cout << ( j ? ", " : "" ) << operand_str( prog, instr.outputs[j] );
      std::cout << ")";
    }
    std::cout << "\n";
  }
}

template<class ntk_t>
int run( std::string const& benchmark, compiler_settings settings,
         eggmock::receiver_ffi<compiler_statistics> ( *compile )( compiler_settings ) )
{
  auto opt_ntk = get_ntk<ntk_t>( benchmark );
  if ( !opt_ntk )
  {
    std::cerr << "invalid benchmark" << std::endl;
    return 1;
  }
  auto ntk = *opt_ntk;
  preoptimize<ntk_t>( ntk );
  settings.validator = new_validator<ntk_t>( ntk );

  program_holder prog;
  settings.program_out = prog.out();

  compiler_statistics stat = eggmock::send_ntk( ntk, eggmock::receiver( compile( settings ) ) );

  print_program( prog.get() );
  std::cout << "SUMMARY\tnum_instr=" << stat.num_instr << "\tnum_cells=" << stat.num_cells
            << "\tcost=" << stat.cost << "\tvalidated=" << stat.validation_success << std::endl;

  // the exported stream must agree with the statistics the compiler reported;
  // a mismatch means the export dropped or duplicated instructions
  if ( prog.size() != stat.num_instr )
  {
    std::cerr << "exported " << prog.size() << " instructions but compiler reported "
              << stat.num_instr << std::endl;
    return 2;
  }
  return stat.validation_success ? 0 : 3;
}

} // namespace

int main( int argc, char** argv )
{
  // exec <benchmark> <arch> <mode> <candidate selection> <rewriting> <size factor>
  //      [convention: none / carry-in / loop-carry]
  if ( argc != 7 && argc != 8 )
  {
    std::cerr << "usage: " << argv[0]
              << " <benchmark> <arch: imply|plim|felix|ambit|simdram>"
                 " <mode: greedy|exhaustive> <candidate selection: all|plim_compiler>"
                 " <rewriting: none|compiling|lp|greedy|kbest[<n>]|perturbed[<n>]>"
                 " <rewriting size factor> [convention: none|carry-in|loop-carry]"
              << std::endl;
    return 1;
  }

  std::string benchmark = argv[1];
  std::string arch = argv[2];
  std::string mode = argv[3];
  std::string candsel = argv[4];
  std::string rewriting = argv[5];
  std::string convention = argc == 8 ? argv[7] : "none";

  compiler_settings settings;
  if ( mode == "greedy" )
    settings.mode = compilation_mode::greedy;
  else if ( mode == "exhaustive" )
    settings.mode = compilation_mode::exhaustive;
  else
  {
    std::cerr << "invalid mode" << std::endl;
    return 1;
  }

  if ( candsel == "all" )
    settings.candidate_selection = candidate_selection_mode::all;
  else if ( candsel == "plim_compiler" )
    settings.candidate_selection = candidate_selection_mode::mig_based_compiler;
  else
  {
    std::cerr << "invalid candidate selection strategy" << std::endl;
    return 1;
  }

  if ( rewriting == "none" )
    settings.rewriting = rewriting_strategy::none;
  else if ( rewriting == "compiling" )
    settings.rewriting = rewriting_strategy::compiling;
  else if ( rewriting == "compiling_memusage" )
    settings.rewriting = rewriting_strategy::compiling_memusage;
  else if ( rewriting == "lp" )
    settings.rewriting = rewriting_strategy::lp;
  else if ( rewriting == "greedy" )
    settings.rewriting = rewriting_strategy::greedy_estimate;
  else if ( rewriting.starts_with( "kbest" ) || rewriting.starts_with( "perturbed" ) )
  {
    std::string_view rest;
    if ( rewriting.starts_with( "kbest" ) )
    {
      settings.rewriting = rewriting_strategy::kbest;
      rest = std::string_view( rewriting ).substr( 5 );
    }
    else
    {
      settings.rewriting = rewriting_strategy::perturbed;
      rest = std::string_view( rewriting ).substr( 9 );
    }
    if ( !rest.empty() )
      settings.num_extraction_candidates = std::stoull( std::string( rest ) );
  }
  else
  {
    std::cerr << "invalid rewriting strategy" << std::endl;
    return 1;
  }

  settings.rewriting_size_factor = std::stoull( argv[6] );

  // Loop-carry convention for the full adder: carry-in (input 2) is placed in
  // DCC[1] and carry-out (output 1) is pinned back to DCC[1], so the carry stays
  // resident across bit iterations. cell_type_idx indexes the architecture's cell
  // type list -- 0 is the constant type, then cell types in alphabetical order by
  // name, so for SIMDRAM 0=bool, 1=D, 2=DCC, 3=T.
  static input_hint hints[] = { { 2, 2, 1 } };
  static output_hint out_hints[] = { { 1, 2, 1 } };
  if ( convention == "carry-in" || convention == "loop-carry" )
  {
    settings.hints = hints;
    settings.num_hints = 1;
    if ( convention == "loop-carry" )
    {
      settings.output_hints = out_hints;
      settings.num_output_hints = 1;
    }
  }
  else if ( convention != "none" )
  {
    std::cerr << "invalid convention '" << convention << "'" << std::endl;
    return 1;
  }

  if ( arch == "imply" )
    return run<mockturtle::aig_network>( benchmark, settings, gp_compile_imply );
  if ( arch == "plim" )
    return run<mockturtle::mig_network>( benchmark, settings, gp_compile_plim );
  if ( arch == "felix" )
    return run<mockturtle::xag_network>( benchmark, settings, gp_compile_felix );
  if ( arch == "ambit" )
    return run<mockturtle::mig_network>( benchmark, settings, gp_compile_ambit );
  if ( arch == "simdram" )
    return run<mockturtle::mig_network>( benchmark, settings, gp_compile_simdram );

  std::cerr << "invalid arch" << std::endl;
  return 1;
}
