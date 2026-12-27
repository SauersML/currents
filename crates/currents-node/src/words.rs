//! Which letters a search has to read. A store of many letters takes a moment to read whole, and a word that is in none of them
//! makes a search do that. So each letter's text has a mark in memory, of which three letters in a row stand in it, and a search
//! reads only those whose mark has all of its words. A mark says "perhaps" or "no", never "yes": the text itself is asked after
//! that. Nothing of this is on the disk.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use rusqlite::{hooks::Action, Connection};

const WORDS: usize = 16;
type Mark = [u64; WORDS]; // 128 bytes, 13 MB for 100,000 letters

/// The rows of `messages` changed since they were last looked at; None until the first look.
pub type Changed = Arc<Mutex<Option<BTreeSet<i64>>>>;

/// Every letter up to `upto`, by id.
#[derive(Default)]
pub struct Marks {
    upto: i64,
    ids: Vec<i64>,
    marks: Vec<Mark>,
}

fn bit(three: &[u8]) -> (usize, u64) {
    let n = u32::from(three[0]) | u32::from(three[1]) << 8 | u32::from(three[2]) << 16;
    let h = n.wrapping_mul(0x9E37_79B1) >> 22; // 10 bits
    ((h >> 6) as usize, 1 << (h & 63))
}

/// The mark of a text in small letters.
fn mark(small: &str) -> Mark {
    let mut m = [0; WORDS];
    for three in small.as_bytes().windows(3) {
        let (i, b) = bit(three);
        m[i] |= b;
    }
    m
}

/// Notes each change of a row that `db`, the one connection that writes, makes from now on.
pub fn watch(db: &mut Connection, changed: &Changed) -> Result<()> {
    let changed = changed.clone();
    db.update_hook(Some(move |what: Action, _: &str, table: &str, id: i64| {
        if what == Action::SQLITE_UPDATE && table == "messages" {
            if let Some(c) = changed.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { c.insert(id); }
        }
    }))?;
    Ok(())
}

impl Marks {
    /// Brings the marks up to what `db` shows. `changed` was taken while nothing was being written and before `db` began to read:
    /// a change after that is in the next one.
    pub fn catch_up(&mut self, db: &Connection, changed: BTreeSet<i64>) -> Result<()> {
        let of = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(i64, Mark)> {
            let text = r.get_ref(1)?.as_str_or_null()?;
            Ok((r.get(0)?, text.map_or([0; WORDS], |t| mark(&crate::store::small(t)))))
        };
        let mut one = db.prepare_cached("SELECT id, text FROM messages WHERE id = ?")?;
        for id in changed.range(..=self.upto) {
            let Ok(i) = self.ids.binary_search(id) else { continue };
            // If this fails, the row is read by every search and not left out of any.
            self.marks[i] = [u64::MAX; WORDS];
            let mut rows = one.query([id])?;
            if let Some(r) = rows.next()? { self.marks[i] = of(r)?.1; }
        }
        let mut new = db.prepare_cached("SELECT id, text FROM messages WHERE id > ? ORDER BY id")?;
        let mut rows = new.query([self.upto])?;
        while let Some(r) = rows.next()? {
            let (id, m) = of(r)?;
            self.ids.push(id);
            self.marks.push(m);
            self.upto = id;
        }
        Ok(())
    }

    /// The letters that may have each of `words` (in small letters), and up to which id that is known. None: too many for it to
    /// be of use, or no word is long enough to say.
    pub fn may_have(&self, words: &[String]) -> Option<(Vec<i64>, i64)> {
        let mut want = [0; WORDS];
        for w in words { for (a, b) in want.iter_mut().zip(mark(w)) { *a |= b; } }
        if want == [0; WORDS] { return None }
        let ids: Vec<i64> = self.ids.iter().zip(&self.marks).filter(|(_, m)| m.iter().zip(&want).all(|(m, w)| m & w == *w)).map(|(id, _)| *id).collect();
        (ids.len() <= self.ids.len() / 4).then_some((ids, self.upto))
    }
}
