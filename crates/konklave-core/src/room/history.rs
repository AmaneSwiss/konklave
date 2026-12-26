//! Parts of the history. A room that works for days has tens of thousands of entries, and a window that had to draw
//! them all would take seconds for every click.

use super::*;

/// A part of the history of one or more agents, oldest first.
#[derive(Debug, PartialEq)]
pub struct Excerpt<'a> {
    pub records: Vec<&'a Record>,
    /// Agents with more entries before this part, and where it starts for them.
    pub earlier: BTreeMap<&'a str, Seq>,
}

impl Agent {
    pub(super) fn clear_live(&mut self) {
        self.live.clear();
        self.written = 0;
    }
}

impl Room {
    /// The newest `limit` entries of every agent. What still waits for the human is always included.
    pub fn newest_records(&self, limit: usize) -> Excerpt<'_> {
        self.excerpt(self.records.iter(), limit, Entry::is_open)
    }

    /// The `limit` entries of `agent` right before the entry `before`.
    pub fn records_before(&self, agent: &str, before: Seq, limit: usize) -> Excerpt<'_> {
        let end = self.records.partition_point(|r| r.seq < before);
        self.excerpt(self.records[..end].iter().filter(|r| r.agent == agent), limit, |_| false)
    }

    fn excerpt<'a>(
        &self,
        all: impl DoubleEndedIterator<Item = &'a Record>,
        limit: usize,
        always: impl Fn(&Entry) -> bool,
    ) -> Excerpt<'a> {
        let mut taken: HashMap<&str, (usize, Seq)> = HashMap::new();
        let mut earlier = BTreeMap::new();
        let mut records = Vec::new();
        for record in all.rev() {
            let (count, start) = taken.entry(&record.agent).or_insert((0, record.seq));
            if *count < limit {
                (*count, *start) = (*count + 1, record.seq);
                records.push(record);
                continue;
            }
            earlier.insert(record.agent.as_str(), *start);
            if always(&record.entry) {
                records.push(record);
            }
        }
        records.reverse();
        Excerpt { records, earlier }
    }
}
