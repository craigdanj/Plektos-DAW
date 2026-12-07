//! Snapshot undo/redo. A drag or a knob turn counts as one step: changes are
//! committed only when no mouse button is held.

use crate::project::Project;

const LIMIT: usize = 200;

pub struct History {
    undo: Vec<(Project, String)>,
    redo: Vec<(Project, String)>,
    last: Project,
    /// Label for the next committed step.
    pending: Option<String>,
}

impl History {
    pub fn new(p: &Project) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            last: p.clone(),
            pending: None,
        }
    }

    /// Start again from `p` (after opening or creating a project).
    pub fn reset(&mut self, p: &Project) {
        *self = Self::new(p);
    }

    /// Name the change about to be committed ("Delete clips", …).
    pub fn label(&mut self, what: &str) {
        if self.pending.is_none() {
            self.pending = Some(what.to_string());
        }
    }

    /// Call every frame. Returns true if a step was committed.
    pub fn observe(&mut self, p: &Project, pointer_down: bool) -> bool {
        if pointer_down || *p == self.last {
            return false;
        }
        let label = self.pending.take().unwrap_or_else(|| "Edit".into());
        let prev = std::mem::replace(&mut self.last, p.clone());
        self.undo.push((prev, label));
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    pub fn undo(&mut self, p: &mut Project) -> Option<String> {
        self.observe(p, false);
        let (prev, label) = self.undo.pop()?;
        let cur = std::mem::replace(p, prev);
        self.redo.push((cur, label.clone()));
        self.last = p.clone();
        Some(label)
    }

    pub fn redo(&mut self, p: &mut Project) -> Option<String> {
        let (next, label) = self.redo.pop()?;
        let cur = std::mem::replace(p, next);
        self.undo.push((cur, label.clone()));
        self.last = p.clone();
        Some(label)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|(_, l)| l.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|(_, l)| l.as_str())
    }
}
