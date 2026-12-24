//! Moves over the whole tree: `:undo N`, `g-`, `g+`, `:earlier`, `:later`.
//!
//! Vim's undo header is a change here: a node and the nodes joined to it. The
//! state "below" a header is the last of them, the state "above" it the parent
//! of the first.

use std::collections::HashSet;

use super::{NodeId, UndoTree};
use crate::primitives::byte_delta;

/// Where to go, the arguments of Vim's `undo_time()`. A step back is
/// negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UndoTarget {
    /// `:undo N`
    Sequence(u64),
    /// `g-`, `g+`, `:earlier N`, `:later N`
    Changes(i64),
    /// `:earlier Ns`, `:later Ns`
    Seconds {
        /// Seconds to go.
        step: i64,
        /// The time now.
        now: u64,
    },
    /// `:earlier Nf`, `:later Nf`
    Saves(i64),
}

/// Why there is nowhere to go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoTarget {
    /// No change has the number of `:undo N`.
    NotFound,
    /// No change is older.
    Oldest,
    /// No change is newer.
    Newest,
}

/// The first node of the change to stop at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// With the change of the node made.
    Below(NodeId),
    /// Just before the change of the node.
    Above(NodeId),
}

/// The changes to go over, each with all its nodes: first the undos, then the
/// redos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) undos: u32,
    pub(crate) redos: u32,
}

/// The change a message names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Position {
    Before(u64),
    After(u64),
}

/// What a header is compared by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Sequence,
    Time,
    Save,
}

fn signed(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[allow(
    clippy::indexing_slicing,
    reason = "arena NodeId values are valid by construction"
)]
impl UndoTree {
    /// Plan the way to `target`: the redos then follow the branch it is on,
    /// and so does a later `<C-r>`. The caller makes the steps with
    /// [`undo`](Self::undo) and [`redo`](Self::redo).
    pub(crate) fn plan_route(&mut self, target: UndoTarget) -> Result<Route, NoTarget> {
        let (dest, aim) = match self.find_stop(target)? {
            Stop::Below(node) => (node, node),
            Stop::Above(node) => (self.nodes[node.index()].parent.unwrap_or(node), node),
        };
        let below = self.ancestors(self.current).contains(&aim);
        self.prefer_branch_of(aim);
        self.arrival = None;
        let route = self.route_to(dest);
        // "curbuf->b_u_seq_cur = target - 1" when a redo stops above it.
        if dest != aim && !below {
            let sequence = self.nodes[aim.index()].change.saturating_sub(1);
            if dest == self.current {
                self.sequence_cur = sequence;
            } else {
                self.arrival = Some((dest, sequence));
            }
        }
        Ok(route)
    }

    /// The change the message names after `route`, as `u_undo_end()` does.
    /// Asked before the steps are made, but after the route is planned.
    pub(crate) fn position_after(&self, route: Route, absolute: bool) -> Position {
        let mut at = self.current;
        for _ in 0..route.undos {
            at = self.nodes[self.start_of_change(at).index()]
                .parent
                .unwrap_or(at);
        }
        for _ in 0..route.redos {
            at = self.resolve_redo_child(at).unwrap_or(at);
            at = self.end_of_change(at);
        }
        let here = self.nodes[at.index()].change;
        let did_undo = route.redos == 0;
        match self.resolve_redo_child(at) {
            Some(_) if absolute && at != NodeId::ROOT => Position::After(here),
            Some(next) if did_undo => Position::Before(self.nodes[next.index()].change),
            None if did_undo => Position::Before(here),
            _ => Position::After(here),
        }
    }

    /// The first half of `undo_time()`: the change to stop at.
    fn find_stop(&self, to: UndoTarget) -> Result<Stop, NoTarget> {
        let last_sequence = signed(self.next_change.saturating_sub(1));
        let last_save = i64::from(self.save_counter);
        let sequence_cur = signed(self.sequence_cur);
        let headers = self.headers_from_here();
        let (step, mut by, mut target) = match to {
            UndoTarget::Sequence(0) => return Ok(Stop::Below(NodeId::ROOT)),
            UndoTarget::Sequence(sequence) => {
                return headers
                    .into_iter()
                    .find(|id| self.nodes[id.index()].change == sequence)
                    .map(Stop::Below)
                    .ok_or(NoTarget::NotFound);
            }
            UndoTarget::Changes(step) => (step, By::Sequence, sequence_cur.saturating_add(step)),
            UndoTarget::Seconds { step, .. } => {
                (step, By::Time, signed(self.time_cur).saturating_add(step))
            }
            UndoTarget::Saves(step) => {
                // Changes after the last write count as one write back.
                let saved_here = self.current != NodeId::ROOT
                    && self.last_save_of(self.start_of_change(self.current)) != 0;
                let one = i64::from(step < 0 && !saved_here);
                let target = i64::from(self.save_cur)
                    .saturating_add(step)
                    .saturating_add(one);
                (step, By::Save, target)
            }
        };
        let nowhere = if step < 0 {
            NoTarget::Oldest
        } else {
            NoTarget::Newest
        };
        // A host that never tells the time has no change to go to by time.
        if by == By::Time
            && headers
                .iter()
                .all(|id| self.nodes[id.index()].timestamp == 0)
        {
            return Err(nowhere);
        }
        if by == By::Save && step < 0 && target <= 0 {
            by = By::Sequence;
        } else if by == By::Save && step >= 0 && target > last_save {
            by = By::Sequence;
            target = last_sequence + 1;
        }
        let unreachable = if step < 0 {
            target = target.max(0);
            -1
        } else {
            let end = match (by, to) {
                (By::Time, UndoTarget::Seconds { now, .. }) => {
                    let times = headers.iter().map(|id| self.nodes[id.index()].timestamp);
                    signed(times.max().unwrap_or(0).max(now)) + 1
                }
                (By::Save, _) => last_save + 2,
                _ => last_sequence + 2,
            };
            target = target.min(end - 1);
            end
        };
        if target == 0 {
            return Ok(Stop::Below(NodeId::ROOT));
        }

        let mut closest: Option<(i64, NodeId)> = None;
        for id in headers {
            let node = &self.nodes[id.index()];
            let sequence = signed(node.change);
            let found = match by {
                By::Sequence => sequence,
                By::Time => signed(node.timestamp),
                By::Save => match self.last_save_of(id) {
                    0 => continue,
                    save => i64::from(save),
                },
            };
            if found == target && by != By::Time {
                return Ok(Stop::Below(id));
            }
            let right_way = if step < 0 {
                sequence <= sequence_cur
            } else {
                sequence > sequence_cur
            };
            // The last one visited wins a tie, but the outermost of a time.
            let better = closest.is_none_or(|(old, old_id)| {
                let old_sequence = signed(self.nodes[old_id.index()].change);
                if old == unreachable {
                    true
                } else if by == By::Time && found == old {
                    if step < 0 {
                        sequence < old_sequence
                    } else {
                        sequence > old_sequence
                    }
                } else {
                    found.abs_diff(target) <= old.abs_diff(target)
                }
            });
            if right_way && better {
                closest = Some((found, id));
            }
        }
        let (_, id) = closest.ok_or(nowhere)?;
        Ok(if step < 0 {
            Stop::Above(id)
        } else {
            Stop::Below(id)
        })
    }

    /// The first node of the change `id` is part of.
    pub(super) fn start_of_change(&self, mut id: NodeId) -> NodeId {
        while let (true, Some(parent)) =
            (self.nodes[id.index()].joined, self.nodes[id.index()].parent)
        {
            id = parent;
        }
        id
    }

    /// Whether the change of `id` has another node after it.
    pub(super) fn goes_on(&self, id: NodeId) -> bool {
        self.resolve_redo_child(id)
            .is_some_and(|next| self.nodes[next.index()].joined)
    }

    /// The last node of the change `id` is part of.
    pub(super) fn end_of_change(&self, mut id: NodeId) -> NodeId {
        while let Some(next) = self.resolve_redo_child(id) {
            if !self.nodes[next.index()].joined {
                break;
            }
            id = next;
        }
        id
    }

    /// The last write of the change that starts at `id`, 0 for none.
    fn last_save_of(&self, id: NodeId) -> u32 {
        let next = |id: &NodeId| {
            self.resolve_redo_child(*id)
                .filter(|next| self.nodes[next.index()].joined)
        };
        std::iter::successors(Some(id), next)
            .map(|id| self.nodes[id.index()].save_nr)
            .max()
            .unwrap_or(0)
    }

    /// The first node of every change, in the order `undo_time()` visits the
    /// headers: down from the current state, then the changes beside it, then
    /// up.
    fn headers_from_here(&self) -> Vec<NodeId> {
        let mut order = self.nodes_from_here();
        order.retain(|id| !self.nodes[id.index()].joined);
        order
    }

    fn nodes_from_here(&self) -> Vec<NodeId> {
        let mut order = Vec::with_capacity(self.live_count);
        let mut stack = self.alternatives(self.current);
        stack.reverse();
        let mut here = self.current;
        loop {
            while let Some(id) = stack.pop() {
                order.push(id);
                stack.extend(self.alternatives(id).into_iter().rev());
            }
            let Some(parent) = self.nodes[here.index()].parent else {
                return order;
            };
            order.push(here);
            let beside = self.alternatives(parent).into_iter().rev();
            stack.extend(beside.filter(|&id| id != here));
            here = parent;
        }
    }

    /// The live children of `id`: the one `<C-r>` takes, then the newest.
    fn alternatives(&self, id: NodeId) -> Vec<NodeId> {
        let first = self.resolve_redo_child(id);
        let live = |id: &NodeId| !self.nodes[id.index()].pruned && Some(*id) != first;
        let children = self.nodes[id.index()].children.iter().rev().copied();
        first.into_iter().chain(children.filter(live)).collect()
    }

    /// `id` and every node above it, up to the root.
    fn ancestors(&self, id: NodeId) -> Vec<NodeId> {
        std::iter::successors(Some(id), |id| self.nodes[id.index()].parent).collect()
    }

    /// The changes from the current node to `dest`, over the node both are
    /// under.
    pub(super) fn route_to(&self, dest: NodeId) -> Route {
        let up = self.ancestors(self.current);
        let down = self.ancestors(dest);
        let shared = up
            .iter()
            .rev()
            .zip(down.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let changes = |path: &[NodeId]| {
            let apart = path.iter().take(path.len() - shared);
            byte_delta::to_u32(apart.filter(|id| !self.nodes[id.index()].joined).count())
        };
        Route {
            undos: changes(&up),
            redos: changes(&down),
        }
    }

    /// Make `<C-r>` take the branch down to `id` wherever it leaves the path
    /// to the current node: `undo_time()` makes it the first alternative.
    pub(super) fn prefer_branch_of(&mut self, id: NodeId) {
        let above: HashSet<NodeId> = self.ancestors(self.current).into_iter().collect();
        let mut child = id;
        while let Some(parent) = self.nodes[child.index()].parent {
            if above.contains(&child) {
                return;
            }
            let siblings = &self.nodes[parent.index()].children;
            if let Some(at) = siblings.iter().position(|&c| c == child) {
                self.nodes[parent.index()].preferred_child_idx =
                    Some(u16::try_from(at).unwrap_or(u16::MAX));
            }
            child = parent;
        }
    }
}
