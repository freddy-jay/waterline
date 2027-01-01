//! What a change uses, kept small: each id is written once, and two chains share the way they have in common. A change
//! to a large app reaches thousands of declarations, and every open branch is held at once.

use std::hash::{Hash, Hasher};

use rustc_hash::{FxHashMap as HashMap, FxHasher};
use serde::{Deserialize, Serialize};

use super::Note;

/// No place in a list.
const NONE: u32 = u32::MAX;

/// How a use is reached.
pub struct Use {
    /// Changed declaration first, the used declaration last.
    pub chain: Vec<String>,
    /// Why the use is weak, when it is: through a hub, only in a handler or effect, only types, a side-effect import.
    pub note: Note,
}

/// The ids that changed code uses, each with the chain from a changed declaration to it, and the lines of ids.
#[derive(Default, Serialize, Deserialize)]
#[serde(from = "Kept")]
pub struct Chains {
    #[serde(flatten)]
    kept: Kept,
    /// Places in `kept.ids` by hash, `NONE` where free. Its length is a power of two.
    #[serde(skip)]
    slots: Vec<u32>,
}

/// What the cache holds.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// Every id, one after the other.
    text: String,
    ids: Vec<Id>,
    /// The steps of the chains: an id, and the step before it.
    steps: Vec<(u32, u32)>,
    notes: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Id {
    /// Where it ends in the text. It starts where the one before ends.
    end: u32,
    line: Option<u32>,
    /// For an id that is used: the last step of its chain and, when the use is weak, the place of the note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    used: Option<(u32, Option<u32>)>,
}

impl From<Kept> for Chains {
    fn from(kept: Kept) -> Chains {
        let mut out = Chains { kept, slots: Vec::new() };
        out.index();
        out
    }
}

impl Chains {
    fn text(&self, i: u32) -> &str {
        let from = if i == 0 { 0 } else { self.kept.ids[i as usize - 1].end };
        &self.kept.text[from as usize..self.kept.ids[i as usize].end as usize]
    }

    /// The place of an id, or the free slot for it.
    fn find(&self, id: &str) -> Result<u32, usize> {
        let mask = self.slots.len() - 1;
        let mut h = FxHasher::default();
        id.hash(&mut h);
        let mut at = (h.finish() >> 20) as usize & mask;
        loop {
            match self.slots[at] {
                NONE => return Err(at),
                i if self.text(i) == id => return Ok(i),
                _ => at = (at + 1) & mask,
            }
        }
    }

    fn index(&mut self) {
        let n = self.kept.ids.len();
        self.slots = vec![NONE; (n * 2).next_power_of_two().max(8)];
        for i in 0..n as u32 {
            if let Err(at) = self.find(self.text(i)) {
                self.slots[at] = i;
            }
        }
    }

    fn place(&mut self, id: &str) -> u32 {
        if (self.kept.ids.len() + 1) * 2 > self.slots.len() {
            self.index();
        }
        match self.find(id) {
            Ok(i) => i,
            Err(at) => {
                let i = self.kept.ids.len() as u32;
                self.kept.text.push_str(id);
                self.kept.ids.push(Id { end: self.kept.text.len() as u32, line: None, used: None });
                self.slots[at] = i;
                i
            }
        }
    }

    pub fn set_line(&mut self, id: &str, line: u32) {
        let i = self.place(id);
        self.kept.ids[i as usize].line = Some(line);
    }

    /// Adds uses, each with its chain and note. A later one for the same id counts.
    pub fn add<'a>(&mut self, uses: impl IntoIterator<Item = (Vec<&'a str>, Note)>) {
        let mut steps: HashMap<(u32, u32), u32> = HashMap::default();
        for (chain, note) in uses {
            let mut last = NONE;
            let mut id = NONE;
            for hop in chain {
                id = self.place(hop);
                last = *steps.entry((id, last)).or_insert_with(|| {
                    self.kept.steps.push((id, last));
                    self.kept.steps.len() as u32 - 1
                });
            }
            if id == NONE {
                continue;
            }
            let note = note.map(|n| {
                let notes = &mut self.kept.notes;
                notes.iter().position(|k| k == n).unwrap_or_else(|| {
                    notes.push(n.to_string());
                    notes.len() - 1
                }) as u32
            });
            self.kept.ids[id as usize].used = Some((last, note));
        }
    }

    /// Gives back the room that the lists took to grow.
    pub fn done(&mut self) {
        self.kept.text.shrink_to_fit();
        self.kept.ids.shrink_to_fit();
        self.kept.steps.shrink_to_fit();
    }

    pub fn line(&self, id: &str) -> Option<u32> {
        if self.slots.is_empty() { None } else { self.kept.ids[self.find(id).ok()? as usize].line }
    }

    /// How the change uses `id`, if it does.
    pub fn get(&self, id: &str) -> Option<Use> {
        if self.slots.is_empty() {
            return None;
        }
        let (mut at, note) = self.kept.ids[self.find(id).ok()? as usize].used?;
        let mut chain = Vec::new();
        while at != NONE {
            let (id, before) = self.kept.steps[at as usize];
            chain.push(self.text(id).to_string());
            at = before;
        }
        chain.reverse();
        let note = note.and_then(|n| super::NOTES.iter().copied().find(|k| *k == self.kept.notes[n as usize]));
        Some(Use { chain, note })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chains_come_back_whole_from_the_cache_too() {
        let mut c = Chains::default();
        assert!(c.get("a.ts:cart").is_none() && c.line("a.ts:cart").is_none());
        c.set_line("a.ts:cart", 3);
        let many: Vec<String> = (0..50).map(|i| format!("b.ts:item{i}")).collect();
        c.add(many.iter().map(|m| (vec!["a.ts:cart", "a.ts:total", m.as_str()], None)));
        c.add([(vec!["a.ts:cart", "a.ts:total"], Some("later"))]);
        // One way to the two they share.
        assert_eq!(c.kept.steps.len(), 50 + 2 + 2);
        c.done();
        let c: Chains = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
        for m in &many {
            let u = c.get(m).unwrap();
            assert_eq!((u.chain, u.note), (vec!["a.ts:cart".to_string(), "a.ts:total".to_string(), m.clone()], None));
        }
        let u = c.get("a.ts:total").unwrap();
        assert_eq!((u.chain.len(), u.note), (2, Some("later")));
        assert_eq!((c.line("a.ts:cart"), c.line("a.ts:total")), (Some(3), None));
        assert!(c.get("a.ts:cart").is_none(), "changed, not used");
    }
}
