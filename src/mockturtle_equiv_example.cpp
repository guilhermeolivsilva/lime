#include <iostream>
#include <mockturtle/algorithms/equivalence_checking.hpp>
#include <mockturtle/algorithms/miter.hpp>
#include <mockturtle/networks/aig.hpp>
#include <mockturtle/networks/mig.hpp>

namespace
{

template<class NtkLeft, class NtkRight>
void compare_networks( NtkLeft const& lhs, NtkRight const& rhs, char const* label )
{
  const auto mit = mockturtle::miter<mockturtle::aig_network>( lhs, rhs );
  if ( !mit )
  {
    std::cout << label << ": incompatible PI/PO counts\n";
    return;
  }

  const auto result = mockturtle::equivalence_checking( *mit );
  if ( !result )
  {
    std::cout << label << ": inconclusive\n";
    return;
  }

  std::cout << label << ": " << ( *result ? "equivalent" : "not equivalent" ) << '\n';
}

mockturtle::aig_network make_and_aig()
{
  mockturtle::aig_network ntk;
  const auto a = ntk.create_pi();
  const auto b = ntk.create_pi();
  ntk.create_po( ntk.create_and( a, b ) );
  return ntk;
}

mockturtle::aig_network make_gen_ha_mig()
{
  mockturtle::aig_network ntk;
  const auto a = ntk.create_pi();
  const auto b = ntk.create_pi();
  const auto c = ntk.create_pi();
  const auto s1 = ntk.create_maj( a, b, c );
  const auto s2 = ntk.create_maj( a, b, ntk.create_not(s1));
  const auto s3 = ntk.create_maj( s2, c, ntk.create_not(s1));
  ntk.create_po( s3 );
  return ntk;
}

mockturtle::aig_network make_ha_mig()
{
  mockturtle::aig_network ntk;
  const auto a = ntk.create_pi();
  const auto b = ntk.create_pi();
  const auto c = ntk.create_pi();
  const auto s1 = ntk.create_maj( a, b, c );
  const auto s2 = ntk.create_maj( ntk.create_not(a), b, c );
  const auto s3 = ntk.create_maj( a, s2, ntk.create_not(s1));
  ntk.create_po( s3 );
  return ntk;
}

mockturtle::mig_network make_and_mig()
{
  mockturtle::mig_network ntk;
  const auto a = ntk.create_pi();
  const auto b = ntk.create_pi();
  ntk.create_po( ntk.create_maj( a, b, ntk.get_constant( false ) ) );
  return ntk;
}

mockturtle::mig_network make_or_mig()
{
  mockturtle::mig_network ntk;
  const auto a = ntk.create_pi();
  const auto b = ntk.create_pi();
  ntk.create_po( ntk.create_maj( a, b, ntk.get_constant( true ) ) );
  return ntk;
}

} // namespace

int main()
{
  const auto aig_and = make_and_aig();
  const auto mig_and = make_and_mig();
  const auto mig_or = make_or_mig();


  compare_networks( aig_and, mig_and, "AIG AND vs MIG AND" );
  compare_networks( aig_and, mig_or, "AIG AND vs MIG OR" );

  const auto mig_gen = make_gen_ha_mig();
  const auto mig_ha = make_ha_mig();
  compare_networks( mig_gen, mig_ha, "Sol HA vs HA" );

}
