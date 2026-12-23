//! Which alerts have been viewed: everything up to `before`, plus single
//! alerts viewed since. Kept in `nvr-data/alerts-seen.json`.

use crate::clock::{DateTime, Local};
use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Default, Serialize, Deserialize)]
struct State {
    before: Option<DateTime<Local>>,
    ids: HashSet<String>,
}

pub struct Seen {
    file: PathBuf,
    st: Mutex<State>,
}

impl Seen {
    pub fn open(data_dir: &std::path::Path) -> Self {
        let file = data_dir.join("alerts-seen.json");
        let st = crate::sync::read_json(&file).unwrap_or_else(|| State {
            // First start: earlier alerts count as viewed.
            before: Some(Local::now()),
            ids: HashSet::new(),
        });
        let s = Self { file, st: Mutex::new(st) };
        s.save();
        s
    }

    fn save(&self) {
        let st = self.st.locked();
        if let Ok(b) = serde_json::to_vec(&*st) {
            let _ = crate::sync::write_atomic(&self.file, &b);
        }
    }

    pub fn is_seen(&self, id: &str, start: DateTime<Local>) -> bool {
        let st = self.st.locked();
        st.before.is_some_and(|b| start <= b) || st.ids.contains(id)
    }

    pub fn mark(&self, ids: &[String]) {
        self.st.locked().ids.extend(ids.iter().cloned());
        self.save();
    }

    pub fn mark_all(&self) {
        {
            let mut st = self.st.locked();
            st.before = Some(Local::now());
            st.ids.clear();
        }
        self.save();
    }

    pub fn unmark(&self, id: &str, start: DateTime<Local>) {
        {
            let mut st = self.st.locked();
            st.ids.remove(id);
            // Viewed because of "mark all": keep the others, move the line back.
            if st.before.is_some_and(|b| start <= b) {
                st.before = Some(start - crate::clock::Duration::milliseconds(1));
            }
        }
        self.save();
    }
}
