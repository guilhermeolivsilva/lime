#pragma once

#include <eggmock.hpp>
#include <lorina/aiger.hpp>
#include <lorina/common.hpp>
#include <lorina/pla.hpp>
#include <lorina/verilog.hpp>
#include <mockturtle/algorithms/equivalence_checking.hpp>
#include <mockturtle/algorithms/miter.hpp>
#include <mockturtle/generators/arithmetic.hpp>
#include <mockturtle/generators/control.hpp>
#include <mockturtle/io/aiger_reader.hpp>
#include <mockturtle/io/pla_reader.hpp>
#include <mockturtle/io/verilog_reader.hpp>

#include <iostream>
#include <mockturtle/networks/mig.hpp>
#include <optional>
#include <string>
#include <string_view>

template<class ntk>
std::optional<ntk> get_ntk( std::string const& key );

template<class ntk>
std::optional<ntk> read_ntk( std::string const& path );

void preoptimize_mig( mockturtle::mig_network& ntk );
void preoptimize_aig( mockturtle::aig_network& ntk );
void preoptimize_xag( mockturtle::xag_network& ntk );

template<class ntk_t>
void preoptimize( ntk_t& ntk );

template<>
inline void preoptimize( mockturtle::mig_network& ntk )
{
  preoptimize_mig( ntk );
}

template<>
inline void preoptimize( mockturtle::aig_network& ntk )
{
  preoptimize_aig( ntk );
}

template<>
inline void preoptimize( mockturtle::xag_network& ntk )
{
  preoptimize_xag( ntk );
}

template<class ntk_t>
std::optional<ntk_t> get_ntk( std::string const& key )
{
  // Read from file
  if ( key.find( '.' ) != std::string::npos )
  {
    return read_ntk<ntk_t>( key );
  }

    // Half adder + Full adder
  if ( key == "hafa" )
  {
    ntk_t ntk;
    const auto a0 = ntk.create_pi();
    const auto b0 = ntk.create_pi();
    const auto [s0, c0] = mockturtle::half_adder( ntk, a0, b0 );
    
    const auto a1 = ntk.create_pi();
    const auto b1 = ntk.create_pi();
    const auto [s1, c1] = mockturtle::full_adder( ntk, a1, b1, c0 );

    ntk.create_po( s0 );
    ntk.create_po( s1 );
    //ntk.create_po( c1 );
    return ntk;
  }

  // Full adder
  if ( key == "fa" )
  {
    ntk_t ntk;
    const auto in1 = ntk.create_pi();
    const auto in2 = ntk.create_pi();
    const auto in3 = ntk.create_pi();
    const auto [s, c] = mockturtle::full_adder( ntk, in1, in2, in3 );
    ntk.create_po( s );
    ntk.create_po( c );
    return ntk;
  }

  // Full subtractor
  if ( key == "fs" )
  {
    ntk_t ntk;
    const auto in1 = ntk.create_pi();
    const auto in2 = ntk.create_pi();
    const auto in3 = ntk.create_pi();
    const auto [s, c] = mockturtle::full_adder( ntk, in1, !in2, in3 );
    ntk.create_po( s );
    ntk.create_po( c );
    return ntk;
  }

  if ( key == "mux" )
  {
    ntk_t ntk;

    const auto i1 = ntk.create_pi();
    const auto i2 = ntk.create_pi();
    const auto i3 = ntk.create_pi();

    const auto O1 = ntk.create_and( !i2, i3 );
    const auto O2 = ntk.create_maj( !O1, i3, i1 );
    const auto bi = ntk.create_and( !O1, O2 );
    ntk.create_po( bi );

    return ntk;
  }

  if ( key == "gt" )
  {
    ntk_t ntk;

    const auto a = ntk.create_pi();
    const auto b = ntk.create_pi();
    const auto c = ntk.create_pi();
    const auto f = ntk.create_pi();

    const auto flag = ntk.create_xor( a, b );
    const auto gt = ntk.create_and( ntk.create_not( f ), ntk.create_and( a, ntk.create_not( b ) ) );
    const auto found = ntk.create_or( flag, f );
    const auto cmp = ntk.create_or( c, gt );

    ntk.create_po( cmp );
    ntk.create_po( found );

    return ntk;
  }

  if ( key == "kogge_stone" )
  {
    ntk_t ntk;

    // Create primary inputs
    const auto A = ntk.create_pi();
    const auto B = ntk.create_pi();

    // Compute intermediate signals
    const auto X = ntk.create_xor( A, B );
    const auto P0 = ntk.create_or( A, B );
    const auto G0 = ntk.create_and( A, B );

    ntk.create_po( P0 );
    const auto shifted_P0 = ntk.create_pi();
    const auto P1 = ntk.create_and( P0, shifted_P0 );

    ntk.create_po( G0 );
    const auto shifted_G0 = ntk.create_pi();
    const auto G1 = ntk.create_or( G0, ntk.create_and( P0, shifted_G0 ) );

    ntk.create_po( G1 );
    const auto shifted_G1 = ntk.create_pi();
    ntk.create_po( P1 );
    const auto shifted_P1 = ntk.create_pi();
    const auto P2 = ntk.create_and( P1, shifted_P1 );
    const auto G2 = ntk.create_or( G1, ntk.create_and( P1, shifted_G1 ) );

    // const auto P3 = ntk.create_and(P2, ntk.create_shift(P2));
    ntk.create_po( G2 );
    const auto shifted_G2 = ntk.create_pi();
    const auto G3 = ntk.create_or( G2, ntk.create_and( P2, shifted_G2 ) );

    const auto Carry = G3;
    const auto shifted_G3 = ntk.create_pi();
    const auto S = ntk.create_xor( X, shifted_G3 );

    // Create primary outputs
    ntk.create_po( S );
    ntk.create_po( Carry );

    return ntk;
  }

  bool const is_add = key.starts_with( "add" );
  bool const is_mul = key.starts_with( "mul" );
  bool const is_pop = key.starts_with( "pop" );
  bool const is_mux = key.starts_with( "mux" );
  if ( is_add || is_mul || is_pop || is_mux )
  {
    unsigned long n;
    try
    {
      auto const rest = std::string_view( key ).substr( 3 );
      n = std::stoul( rest.data() );
    }
    catch ( std::exception& )
    {
      std::cerr << "invalid number given in '" << key << "'" << std::endl;
      return {};
    }

    ntk_t ntk;
    auto const gen_inputs = [&]( unsigned long n ) {
      std::vector<typename ntk_t::signal> signals;
      signals.reserve( n );
      for ( unsigned long i = 0; i < n; i++ )
      {
        signals.emplace_back( ntk.create_pi() );
      }
      return signals;
    };

    std::vector<typename ntk_t::signal> outputs;
    if ( is_add )
    {
      auto carry = ntk.get_constant( false );
      outputs = gen_inputs( n );
      mockturtle::carry_ripple_adder_inplace( ntk, outputs, gen_inputs( n ), carry );
    }
    else if ( is_mul )
    {
      outputs = mockturtle::carry_ripple_multiplier( ntk, gen_inputs( n ), gen_inputs( n ) );
    }
    else if ( is_pop )
    {
      outputs = mockturtle::sideways_sum_adder( ntk, gen_inputs( n ) );
    }
    else if ( is_mux )
    {
      auto signal = mockturtle::binary_mux_klein_paterson( ntk, gen_inputs( n ), gen_inputs( 1 << n ) );
      outputs.emplace_back( signal );
    }
    else
    {
      throw;
    }

    for ( auto const& sig : outputs )
    {
      ntk.create_po( sig );
    }
    return ntk;
  }

  std::cerr << "invalid network '" << key << "'" << std::endl;
  return {};
}

template<class ntk_t>
std::optional<ntk_t> read_ntk( const std::string& path )
{
  ntk_t ntk;
  lorina::return_code res;
  if ( path.ends_with( ".aig" ) )
  {
    res = lorina::read_aiger( path, mockturtle::aiger_reader( ntk ) );
  }
  else if ( path.ends_with( ".pla" ) )
  {
    res = lorina::read_pla( path, mockturtle::pla_reader( ntk ) );
  }
  else if ( path.ends_with( ".verilog" ) )
  {
    res = lorina::read_verilog( path, mockturtle::verilog_reader( ntk ) );
  }
  else
  {
    std::cerr << "unknown file ending (file " << path << ")" << std::endl;
    return {};
  }
  if ( res != lorina::return_code::success )
  {
    std::cerr << "could not parse file " << path << std::endl;
    return {};
  }
  return ntk;
}

template<class ntk_t>
eggmock::receiver_ffi<bool> new_validator( ntk_t const& in )
{
  return eggmock::receive<ntk_t, bool>( [&]( ntk_t out ) {
    const auto mit = *mockturtle::miter<ntk_t>( in, out );
    const auto result = mockturtle::equivalence_checking( mit );
    return result && *result;
  } );
}
