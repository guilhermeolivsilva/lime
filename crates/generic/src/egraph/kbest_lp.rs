//! ILP-based e-graph extraction that can enumerate the K cheapest structurally
//! distinct solutions.
//!
//! The model is adapted from egg's `LpExtractor` (MIT/Apache-2.0). On top of the
//! single-solution model, after every solve a *no-good cut* is added that forbids
//! the exact set of selected cost-bearing e-nodes, forcing the next solve to pick
//! a genuinely different instruction selection. Zero-cost glue nodes (inputs,
//! free-polarity accesses) are excluded from the cuts so that solutions differing
//! only in glue are not enumerated separately.

use coin_cbc::{Col, Model, Sense};
use egg::{Analysis, EGraph, Id, Language, LpCostFunction, RecExpr};
use rustc_hash::FxHashMap;

pub struct KBestLpExtractor<'a, L: Language, N: Analysis<L>> {
    egraph: &'a EGraph<L, N>,
    model: Model,
    vars: FxHashMap<Id, ClassVars>,
    /// objective coefficient per (class, node index), used to restrict the
    /// no-good cuts to cost-bearing nodes
    node_costs: FxHashMap<(Id, usize), f64>,
}

struct ClassVars {
    active: Col,
    order: Col,
    nodes: Vec<Col>,
}

pub struct KBestSolution<L: Language> {
    pub expr: RecExpr<L>,
    pub roots: Vec<Id>,
    pub objective: f64,
}

impl<'a, L, N> KBestLpExtractor<'a, L, N>
where
    L: Language,
    N: Analysis<L>,
{
    pub fn new<CF>(egraph: &'a EGraph<L, N>, mut cost_function: CF) -> Self
    where
        CF: LpCostFunction<L, N>,
    {
        let mut model = Model::default();
        model.set_parameter("logLevel", "0");

        // Acyclicity is enforced with topological-order variables instead of
        // egg's pre-banning of cycle-participating nodes: that banning is an
        // over-approximation which can make the model infeasible on saturated
        // e-graphs (it may ban every node of a class).
        let max_order = egraph.number_of_classes() as f64 + 1.0;

        let vars: FxHashMap<Id, ClassVars> = egraph
            .classes()
            .map(|class| {
                let cvars = ClassVars {
                    active: model.add_binary(),
                    order: model.add_col(),
                    nodes: class.nodes.iter().map(|_| model.add_binary()).collect(),
                };
                model.set_col_lower(cvars.order, 0.0);
                model.set_col_upper(cvars.order, max_order);
                (class.id, cvars)
            })
            .collect();

        for (&id, class) in &vars {
            // class active == exactly one node active
            let row = model.add_row();
            model.set_row_equal(row, 0.0);
            model.set_weight(row, class.active, -1.0);
            for &node_active in &class.nodes {
                model.set_weight(row, node_active, 1.0);
            }

            for (node, &node_active) in egraph[id].iter().zip(&class.nodes) {
                for child in node.children() {
                    // node active implies child class active
                    let row = model.add_row();
                    model.set_row_upper(row, 0.0);
                    model.set_weight(row, node_active, 1.0);
                    model.set_weight(row, vars[child].active, -1.0);

                    // node active implies order(child) <= order(class) - 1,
                    // encoded with big-M as
                    //   order(child) - order(class) + M * node_active <= M - 1
                    // (for a self-referencing node this is unsatisfiable, which
                    // correctly forces the node inactive)
                    let row = model.add_row();
                    model.set_row_upper(row, max_order - 1.0);
                    model.set_weight(row, vars[child].order, 1.0);
                    if *child != id {
                        model.set_weight(row, class.order, -1.0);
                    }
                    model.set_weight(row, node_active, max_order);
                }
            }
        }

        model.set_obj_sense(Sense::Minimize);
        let mut node_costs = FxHashMap::default();
        for class in egraph.classes() {
            for (i, (node, &node_active)) in class.iter().zip(&vars[&class.id].nodes).enumerate()
            {
                let cost = cost_function.node_cost(egraph, class.id, node);
                model.set_obj_coeff(node_active, cost);
                node_costs.insert((class.id, i), cost);
            }
        }

        Self {
            egraph,
            model,
            vars,
            node_costs,
        }
    }

    /// Returns up to `k` solutions in order of (roughly) nondecreasing objective
    /// value. Enumeration stops early when the model becomes infeasible, no
    /// solution is found within `time_limit` seconds, or the objective exceeds
    /// the first solution's objective by more than `slack`.
    pub fn solve_k(
        &mut self,
        roots: &[Id],
        k: usize,
        slack: f64,
        time_limit: f64,
    ) -> Vec<KBestSolution<L>> {
        self.model.set_parameter("seconds", &time_limit.to_string());
        let roots = roots
            .iter()
            .map(|root| self.egraph.find(*root))
            .collect::<Vec<_>>();
        for root in &roots {
            self.model.set_col_lower(self.vars[root].active, 1.0);
        }

        let mut solutions: Vec<KBestSolution<L>> = Vec::new();
        while solutions.len() < k {
            let solution = self.model.solve();
            let raw = solution.raw();
            if raw.is_proven_infeasible() {
                break;
            }
            // Accept time-limited incumbents as well: any complete acyclic
            // choice of one e-node per e-class is a semantically valid term, so
            // a suboptimal incumbent is still a usable candidate.
            let Some((expr, root_idxs, objective)) = self.build_expr(&solution, &roots) else {
                if solutions.is_empty() {
                    eprintln!(
                        "k-best extraction: CBC returned no usable solution (status {:?}, secondary {:?})",
                        raw.status(),
                        raw.secondary_status()
                    );
                }
                break;
            };
            if let Some(first) = solutions.first() {
                if objective > first.objective + slack {
                    break;
                }
            }

            solutions.push(KBestSolution {
                expr,
                roots: root_idxs,
                objective,
            });

            // no-good cut: at least one of the selected cost-bearing nodes has to
            // be deselected in the next solution
            let mut selected: Vec<Col> = Vec::new();
            for (&id, class) in &self.vars {
                for (i, &col) in class.nodes.iter().enumerate() {
                    if solution.col(col) > 0.5 && self.node_costs[&(id, i)] > 1e-9 {
                        selected.push(col);
                    }
                }
            }
            if selected.is_empty() {
                break;
            }
            let row = self.model.add_row();
            self.model.set_row_upper(row, selected.len() as f64 - 1.0);
            for col in selected {
                self.model.set_weight(row, col, 1.0);
            }
        }
        solutions
    }

    /// Reconstructs the selected term, mapping the chosen e-node per e-class
    /// (same walk as egg's `LpExtractor::solve_multiple`). Returns `None` when
    /// the solution does not describe a complete acyclic selection (e.g. the
    /// solver was stopped without an integer incumbent). The returned objective
    /// is recomputed from the selection, so it is exact even for incumbents.
    fn build_expr(
        &self,
        solution: &coin_cbc::Solution,
        roots: &[Id],
    ) -> Option<(RecExpr<L>, Vec<Id>, f64)> {
        let mut todo: Vec<Id> = roots.to_vec();
        let mut expr = RecExpr::default();
        let mut ids: FxHashMap<Id, Id> = FxHashMap::default();
        let mut objective = 0.0;
        // guards against walking a cyclic selection forever
        let mut steps = 0usize;
        let max_steps = self.egraph.total_number_of_nodes() * 4;

        while let Some(&id) = todo.last() {
            steps += 1;
            if steps > max_steps {
                return None;
            }
            if ids.contains_key(&id) {
                todo.pop();
                continue;
            }
            let v = &self.vars[&id];
            if solution.col(v.active) < 0.5 {
                return None;
            }
            let node_idx = v.nodes.iter().position(|&n| solution.col(n) > 0.5)?;
            let node = &self.egraph[id].nodes[node_idx];
            if node.all(|child| ids.contains_key(&child)) {
                let new_id = expr.add(node.clone().map_children(|i| ids[&self.egraph.find(i)]));
                ids.insert(id, new_id);
                objective += self.node_costs[&(id, node_idx)];
                todo.pop();
            } else {
                todo.extend_from_slice(node.children())
            }
        }

        let root_idxs = roots.iter().map(|root| ids[root]).collect();
        if !expr.is_dag() {
            return None;
        }
        Some((expr, root_idxs, objective))
    }
}

