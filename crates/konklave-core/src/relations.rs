//! Relations between agents. A role always belongs to a pair.

use crate::human;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Stands for all other agents as the counterpart, including those added later.
pub const EVERYONE: &str = "*";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// Exchange between equals.
    Co,
    /// The counterpart may give me tasks.
    Lead,
    /// I may give tasks to the counterpart.
    Sub,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Relations {
    /// `(a, b)`: a is a co-agent of b. Applies in both directions.
    pub co: BTreeSet<(String, String)>,
    /// `(sub, lead)`: sub accepts tasks from lead.
    pub sub_of: BTreeSet<(String, String)>,
}

fn has(set: &BTreeSet<(String, String)>, a: &str, b: &str) -> bool {
    set.iter().any(|(x, y)| x == a && (y == b || y == EVERYONE))
}

/// Replaces "everyone" of `owner` with the individual agents without `except`.
fn split_everyone(set: &mut BTreeSet<(String, String)>, owner: &str, except: &str, all: &[String]) {
    if set.remove(&(owner.to_owned(), EVERYONE.to_owned())) {
        let rest = all.iter().filter(|n| *n != owner && *n != except);
        set.extend(rest.map(|n| (owner.to_owned(), n.clone())));
    }
}

impl Relations {
    /// What is `other` from the point of view of `me`?
    pub fn between(&self, me: &str, other: &str) -> Option<Relation> {
        if me == other {
            None
        } else if has(&self.sub_of, me, other) {
            Some(Relation::Lead)
        } else if has(&self.sub_of, other, me) {
            Some(Relation::Sub)
        } else if has(&self.co, me, other) || has(&self.co, other, me) {
            Some(Relation::Co)
        } else {
            None
        }
    }

    /// Sets all relations of `agent` anew. `co` and `leads` name agents or [`EVERYONE`].
    ///
    /// Entries of other agents that concern the same pair are replaced. Tasks in a circle are
    /// rejected, the old relations then stay in place.
    pub fn set(&mut self, agent: &str, co: &[String], leads: &[String], all: &[String]) -> Result<(), String> {
        if let Some(both) = co.iter().find(|c| leads.contains(c)) {
            let other = if both == EVERYONE { human!("relations.everyone") } else { both.clone() };
            return Err(human!("relations.both", agent = agent, other = other));
        }
        let mut next = self.clone();
        next.co.retain(|(a, _)| a != agent);
        next.sub_of.retain(|(a, _)| a != agent);
        // An explicit pair replaces the opposite direction, even if the other one set it.
        for other in all.iter().filter(|o| *o != agent) {
            let named = co.contains(other) || leads.contains(other);
            let covered = named || co.iter().chain(leads).any(|x| x == EVERYONE);
            let pair = (other.clone(), agent.to_owned());
            // If the other one chose "everyone", that no longer applies to this pair.
            if leads.contains(other) || !covered {
                split_everyone(&mut next.co, other, agent, all);
            }
            if named {
                split_everyone(&mut next.sub_of, other, agent, all);
            }
            if named || !has(&next.sub_of, other, agent) {
                next.co.remove(&pair);
            }
            if named {
                next.sub_of.remove(&pair);
            }
        }
        for other in co.iter().filter(|o| *o != agent) {
            next.co.insert((agent.to_owned(), other.clone()));
        }
        for other in leads.iter().filter(|o| *o != agent) {
            next.sub_of.insert((agent.to_owned(), other.clone()));
        }
        if let Some(cycle) = next.cycle(all) {
            return Err(human!("relations.cycle", cycle = cycle.join(" → ")));
        }
        *self = next;
        Ok(())
    }

    pub fn remove(&mut self, agent: &str) {
        self.co.retain(|(a, b)| a != agent && b != agent);
        self.sub_of.retain(|(a, b)| a != agent && b != agent);
    }

    /// Finds a circle in "accepts tasks from".
    fn cycle(&self, all: &[String]) -> Option<Vec<String>> {
        fn visit(rel: &Relations, all: &[String], path: &mut Vec<String>) -> bool {
            let last = path[path.len() - 1].clone();
            for next in all.iter().filter(|n| **n != last && has(&rel.sub_of, &last, n)) {
                let seen = path.contains(next);
                path.push(next.clone());
                if seen || visit(rel, all, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        all.iter().find_map(|start| {
            let mut path = vec![start.clone()];
            visit(self, all, &mut path).then_some(path)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn co_is_mutual_and_sub_is_directed() {
        let all = names(&["claude", "codex", "deepseek"]);
        let mut rel = Relations::default();
        rel.set("codex", &names(&["deepseek"]), &names(&["claude"]), &all).unwrap();
        assert_eq!(rel.between("codex", "claude"), Some(Relation::Lead));
        assert_eq!(rel.between("claude", "codex"), Some(Relation::Sub));
        assert_eq!(rel.between("deepseek", "codex"), Some(Relation::Co));
        assert_eq!(rel.between("claude", "deepseek"), None);
    }

    #[test]
    fn everyone_includes_agents_added_later() {
        let mut rel = Relations::default();
        rel.set("codex", &[], &names(&[EVERYONE]), &names(&["claude", "codex"])).unwrap();
        assert_eq!(rel.between("codex", "spaeter"), Some(Relation::Lead));
        assert_eq!(rel.between("codex", "codex"), None);
    }

    #[test]
    fn reversing_a_pair_replaces_the_old_direction() {
        let all = names(&["claude", "codex"]);
        let mut rel = Relations::default();
        rel.set("codex", &[], &names(&["claude"]), &all).unwrap();
        rel.set("claude", &[], &names(&["codex"]), &all).unwrap();
        assert_eq!(rel.between("claude", "codex"), Some(Relation::Lead));
        assert_eq!(rel.between("codex", "claude"), Some(Relation::Sub));
    }

    #[test]
    fn cycles_over_third_parties_are_rejected_and_change_nothing() {
        let all = names(&["a", "b", "c"]);
        let mut rel = Relations::default();
        rel.set("a", &[], &names(&["b"]), &all).unwrap();
        rel.set("b", &[], &names(&["c"]), &all).unwrap();
        let before = rel.clone();
        assert!(rel.set("c", &[], &names(&["a"]), &all).unwrap_err().contains("circle"));
        assert_eq!(rel, before);
        assert!(rel.set("c", &[], &names(&[EVERYONE]), &all).is_err());
    }

    #[test]
    fn one_pair_can_leave_a_room_where_everyone_is_co() {
        let all = names(&["claude", "codex", "deepseek"]);
        let mut rel = Relations::default();
        for name in &all {
            rel.set(name, &names(&[EVERYONE]), &[], &all).unwrap();
        }
        rel.set("codex", &names(&["deepseek"]), &[], &all).unwrap();
        assert_eq!(rel.between("codex", "claude"), None);
        assert_eq!(rel.between("codex", "deepseek"), Some(Relation::Co));
        assert_eq!(rel.between("claude", "deepseek"), Some(Relation::Co));
        rel.set("codex", &names(&[EVERYONE]), &names(&["claude"]), &all).unwrap();
        assert_eq!(rel.between("claude", "codex"), Some(Relation::Sub));
    }

    #[test]
    fn clearing_co_removes_it_from_both_sides() {
        let all = names(&["claude", "codex"]);
        let mut rel = Relations::default();
        rel.set("claude", &names(&["codex"]), &[], &all).unwrap();
        rel.set("codex", &[], &[], &all).unwrap();
        assert_eq!(rel.between("claude", "codex"), None);
    }
}
