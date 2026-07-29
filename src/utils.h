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

  // ---- bit-serial PIM microkernels -------------------------------------
  // These mirror the loop bodies of common bit-serial PIM workloads
  // (comparison, ML activation, absolute value, compare-select, compression,
  // and a small ALU). Each is one bit-slice, i.e. the body of the loop that
  // sweeps the bit index.

  // equality accumulate: eq_out = eq_in & !(a ^ b)
  if ( key == "eq" )
  {
    ntk_t ntk;
    const auto a = ntk.create_pi();
    const auto b = ntk.create_pi();
    const auto eq_in = ntk.create_pi();
    const auto diff = ntk.create_xor( a, b );
    ntk.create_po( ntk.create_and( eq_in, ntk.create_not( diff ) ) );
    return ntk;
  }

  // ReLU bit-slice: out = x & !sign
  if ( key == "relu" )
  {
    ntk_t ntk;
    const auto x = ntk.create_pi();
    const auto sign = ntk.create_pi();
    ntk.create_po( ntk.create_and( x, ntk.create_not( sign ) ) );
    return ntk;
  }

  // two's-complement absolute value bit-slice: conditionally negate, then
  // propagate the +1 as a carry.  y = x ^ sign; sum = y ^ c; cout = y & c
  if ( key == "abs" )
  {
    ntk_t ntk;
    const auto x = ntk.create_pi();
    const auto sign = ntk.create_pi();
    const auto c = ntk.create_pi();
    const auto y = ntk.create_xor( x, sign );
    ntk.create_po( ntk.create_xor( y, c ) );
    ntk.create_po( ntk.create_and( y, c ) );
    return ntk;
  }

  // compare-and-select bit-slice: emit min and max given an "a greater" flag
  if ( key == "minmax" )
  {
    ntk_t ntk;
    const auto a = ntk.create_pi();
    const auto b = ntk.create_pi();
    const auto g = ntk.create_pi();
    auto const ite = [&]( auto s, auto t, auto f ) {
      return ntk.create_or( ntk.create_and( s, t ), ntk.create_and( ntk.create_not( s ), f ) );
    };
    ntk.create_po( ite( g, b, a ) ); // min
    ntk.create_po( ite( g, a, b ) ); // max
    return ntk;
  }

  // 4:2 compressor: two chained full adders (5 inputs -> 3 outputs)
  if ( key == "csa42" )
  {
    ntk_t ntk;
    const auto x1 = ntk.create_pi();
    const auto x2 = ntk.create_pi();
    const auto x3 = ntk.create_pi();
    const auto x4 = ntk.create_pi();
    const auto cin = ntk.create_pi();
    const auto [s1, c1] = mockturtle::full_adder( ntk, x1, x2, x3 );
    const auto [sum, carry] = mockturtle::full_adder( ntk, s1, x4, cin );
    ntk.create_po( sum );
    ntk.create_po( carry );
    ntk.create_po( c1 );
    return ntk;
  }

  // 1-bit ALU: select among AND / OR / XOR / ADD with two opcode bits
  if ( key == "alu1" )
  {
    ntk_t ntk;
    const auto a = ntk.create_pi();
    const auto b = ntk.create_pi();
    const auto cin = ntk.create_pi();
    const auto s0 = ntk.create_pi();
    const auto s1 = ntk.create_pi();
    auto const ite = [&]( auto s, auto t, auto f ) {
      return ntk.create_or( ntk.create_and( s, t ), ntk.create_and( ntk.create_not( s ), f ) );
    };
    const auto op_and = ntk.create_and( a, b );
    const auto op_or = ntk.create_or( a, b );
    const auto op_xor = ntk.create_xor( a, b );
    const auto [sum, cout] = mockturtle::full_adder( ntk, a, b, cin );
    const auto lo = ite( s0, op_or, op_and ); // s1=0: s0 ? OR  : AND
    const auto hi = ite( s0, sum, op_xor );   // s1=1: s0 ? ADD : XOR
    ntk.create_po( ite( s1, hi, lo ) );
    ntk.create_po( cout );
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
