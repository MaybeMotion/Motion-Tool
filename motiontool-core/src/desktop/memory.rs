//! A pretend desktop for tests and the screenshot run: positions and flags
//! live in memory, and `place` behaves like Explorer (unknown names ignored,
//! positions snapped to the grid when "align to grid" is on).

use std::sync::Mutex;

use super::{Desktop, Flags, Shell, P};
use crate::Result;

pub struct MemShell {
    pub desk: Mutex<Desktop>,
    /// How many `place` calls were made (one batch per arrangement).
    pub batches: Mutex<usize>,
}

impl MemShell {
    pub fn new(desk: Desktop) -> MemShell {
        MemShell { desk: Mutex::new(desk), batches: Mutex::new(0) }
    }

    pub fn position(&self, parsing: &str) -> Option<P> {
        self.desk.lock().unwrap().find(parsing).map(|i| i.pos)
    }
}

impl Shell for MemShell {
    fn read(&self) -> Result<Desktop> {
        Ok(self.desk.lock().unwrap().clone())
    }

    fn place(&self, moves: &[(String, P)], flags: Option<Flags>) -> Result<()> {
        let mut d = self.desk.lock().unwrap();
        if let Some(f) = flags {
            if !f.auto_arrange || moves.is_empty() {
                d.flags = f;
            }
        }
        let grid = d.grid;
        let snap = d.flags.snap_to_grid;
        for (name, p) in moves {
            let to = match (snap, grid.cell_of(*p)) {
                (true, Some(c)) => grid.pos(c),
                _ => *p,
            };
            if let Some(i) = d.items.iter_mut().find(|i| i.parsing.eq_ignore_ascii_case(name)) {
                i.pos = to;
            }
        }
        if let Some(f) = flags {
            d.flags = f;
        }
        *self.batches.lock().unwrap() += 1;
        Ok(())
    }
}
