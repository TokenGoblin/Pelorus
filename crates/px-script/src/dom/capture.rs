//! One element that hears of the pointer wherever it is, for as long as the button is down
//! (Pointer Events 3, `setPointerCapture`): sliders, pictures that are drawn along.

use px_dom::NodeId;

/// The number of the mouse. There is no other pointer.
pub(crate) const POINTER: i32 = 1;

#[derive(Default)]
pub(crate) struct Capture {
    down: bool,
    /// What asked for it last.
    wants: Option<NodeId>,
    /// What has it, and was told so.
    has: Option<NodeId>,
}

impl Capture {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        self.wants.iter().chain(&self.has).for_each(|n| say(*n));
    }

    pub fn held(&mut self, down: bool) {
        self.down = down;
        if !down {
            self.wants = None;
        }
    }

    /// Without the button down it does nothing, and does not fail.
    pub fn take(&mut self, node: NodeId) {
        if self.down {
            self.wants = Some(node);
        }
    }

    pub fn leave(&mut self, node: NodeId) {
        if self.wants == Some(node) {
            self.wants = None;
        }
    }

    pub fn is_for(&self, node: NodeId) -> bool {
        self.wants == Some(node)
    }

    /// Who has it from now on. Returns the one that has lost it and the one that got it, if
    /// that is somebody else than before. One that is not in the page any more has lost it.
    pub fn settle(&mut self, is_there: impl Fn(NodeId) -> bool) -> [Option<NodeId>; 2] {
        self.wants = self.wants.filter(|n| is_there(*n));
        if self.wants == self.has {
            return [None; 2];
        }
        [std::mem::replace(&mut self.has, self.wants), self.wants]
    }

    pub fn has(&self) -> Option<NodeId> {
        self.has
    }
}
