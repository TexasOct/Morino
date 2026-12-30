//! Zero-dependency explicit-state model checking and seeded stateful fuzzing.
use std::{
    collections::{HashSet, VecDeque},
    error::Error,
    fmt::{Debug, Display, Formatter},
    hash::Hash,
    ops::Range,
};

/// One violated safety or liveness invariant observed at a specific trace step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvariantViolation {
    pub step: usize,
    pub invariant: &'static str,
    pub detail: String,
}

impl Display for InvariantViolation {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "step {}: invariant '{}' violated: {}",
            self.step, self.invariant, self.detail
        )
    }
}

impl Error for InvariantViolation {}

/// Finite state-transition system explored exhaustively by [`explore_bfs`].
pub trait StateModel {
    type State: Clone + Eq + Hash + Debug;
    type Action: Clone + Debug;

    fn init_states(&self) -> Vec<Self::State>;
    fn actions(&self, state: &Self::State) -> Vec<Self::Action>;
    fn step(&self, state: &Self::State, action: &Self::Action) -> Self::State;
    fn check_invariants(&self, state: &Self::State) -> Result<(), String>;
    fn check_terminal_liveness(&self, _state: &Self::State) -> Result<(), String> {
        Ok(())
    }
}

/// Summary of an exhaustive breadth-first model check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCheckReport {
    pub states_explored: usize,
    pub transitions_explored: usize,
    pub terminal_states: usize,
    pub max_depth: usize,
}

/// Shortest failing trace discovered by [`explore_bfs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counterexample<S, A> {
    pub initial_state: S,
    pub trace: Vec<(A, S)>,
    pub violation: String,
}

fn reconstruct_trace<S: Clone, A: Clone>(
    states: &[S],
    parents: &[Option<(usize, A)>],
    mut index: usize,
) -> (S, Vec<(A, S)>) {
    let mut rev_trace = Vec::new();
    while let Some((prev, action)) = &parents[index] {
        rev_trace.push((action.clone(), states[index].clone()));
        index = *prev;
    }
    rev_trace.reverse();
    (states[index].clone(), rev_trace)
}

/// Exhaustively explores all reachable states up to `max_states` using BFS.
///
/// Exceeding `max_states` fails explicitly instead of truncating silently.
pub fn explore_bfs<M: StateModel>(
    model: &M,
    max_states: usize,
) -> Result<ModelCheckReport, Counterexample<M::State, M::Action>> {
    let mut visited: HashSet<M::State> = HashSet::new();
    let mut states: Vec<M::State> = Vec::new();
    let mut parents: Vec<Option<(usize, M::Action)>> = Vec::new();
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

    for initial in model.init_states() {
        if let Err(violation) = model.check_invariants(&initial) {
            return Err(Counterexample {
                initial_state: initial,
                trace: Vec::new(),
                violation,
            });
        }
        if visited.insert(initial.clone()) {
            let index = states.len();
            if index >= max_states {
                return Err(Counterexample {
                    initial_state: initial,
                    trace: Vec::new(),
                    violation: format!("state_space_exceeded: limit={max_states}"),
                });
            }
            states.push(initial);
            parents.push(None);
            queue.push_back((index, 0));
        }
    }

    let mut transitions_explored = 0;
    let mut terminal_states = 0;
    let mut max_depth = 0;

    while let Some((index, depth)) = queue.pop_front() {
        max_depth = max_depth.max(depth);
        let current = states[index].clone();
        let actions = model.actions(&current);
        if actions.is_empty() {
            terminal_states += 1;
            if let Err(violation) = model.check_terminal_liveness(&current) {
                let (initial_state, trace) = reconstruct_trace(&states, &parents, index);
                return Err(Counterexample {
                    initial_state,
                    trace,
                    violation,
                });
            }
            continue;
        }
        for action in actions {
            transitions_explored += 1;
            let next = model.step(&current, &action);
            if let Err(violation) = model.check_invariants(&next) {
                let (initial_state, mut trace) = reconstruct_trace(&states, &parents, index);
                trace.push((action, next));
                return Err(Counterexample {
                    initial_state,
                    trace,
                    violation,
                });
            }
            if visited.insert(next.clone()) {
                let next_index = states.len();
                if next_index >= max_states {
                    let (initial_state, mut trace) = reconstruct_trace(&states, &parents, index);
                    trace.push((action, next));
                    return Err(Counterexample {
                        initial_state,
                        trace,
                        violation: format!("state_space_exceeded: limit={max_states}"),
                    });
                }
                states.push(next);
                parents.push(Some((index, action)));
                queue.push_back((next_index, depth + 1));
            }
        }
    }

    Ok(ModelCheckReport {
        states_explored: states.len(),
        transitions_explored,
        terminal_states,
        max_depth,
    })
}

/// Deterministic SplitMix64 PRNG for reproducible stateful contract testing.
#[derive(Clone, Debug)]
pub struct DeterministicRng(u64);

impl DeterministicRng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn gen_range(&mut self, upper: usize) -> usize {
        assert!(upper > 0, "upper bound must be positive");
        (self.next_u64() as usize) % upper
    }

    pub fn gen_bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }
}

/// Minimized failing operation sequence returned by [`run_stateful_model`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatefulFailure<Op> {
    pub seed: u64,
    pub minimal_ops: Vec<Op>,
    pub violation: String,
}

/// Executes seeded randomized operation sequences and delta-shrinks failures.
pub fn run_stateful_model<Op, G, C>(
    seeds: Range<u64>,
    steps_per_seed: usize,
    mut gen_op: G,
    mut check: C,
) -> Result<usize, StatefulFailure<Op>>
where
    Op: Clone + Debug,
    G: FnMut(&mut DeterministicRng, usize) -> Op,
    C: FnMut(&[Op]) -> Result<(), String>,
{
    let mut executed = 0;
    for seed in seeds {
        let mut rng = DeterministicRng::new(seed);
        let ops: Vec<Op> = (0..steps_per_seed)
            .map(|step| gen_op(&mut rng, step))
            .collect();
        executed += 1;
        if let Err(mut violation) = check(&ops) {
            let mut best = ops;
            let mut budget = 512usize;
            // First try coarse chunk removal, then narrow to single-element drops.
            let mut chunk = best.len() / 2;
            while chunk >= 1 && budget > 0 {
                let mut offset = 0;
                let mut shrunk = false;
                while offset < best.len() && budget > 0 {
                    let end = (offset + chunk).min(best.len());
                    if end == offset || (offset == 0 && end == best.len()) {
                        break;
                    }
                    let mut candidate = Vec::with_capacity(best.len() - (end - offset));
                    candidate.extend_from_slice(&best[..offset]);
                    candidate.extend_from_slice(&best[end..]);
                    budget -= 1;
                    if let Err(next_violation) = check(&candidate) {
                        best = candidate;
                        violation = next_violation;
                        shrunk = true;
                    } else {
                        offset = end;
                    }
                }
                if !shrunk {
                    chunk /= 2;
                }
            }
            return Err(StatefulFailure {
                seed,
                minimal_ops: best,
                violation,
            });
        }
    }
    Ok(executed)
}
