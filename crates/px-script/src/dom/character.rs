//! Text, comments and the like, and doctypes.

use px_dom::{Node, NodeData};

use super::host::{self, NodeOrDomString};
use super::node::{bytes, length, units};
use super::{H, Page, R, cast, dom, on, refused};

/// The members every node that can have siblings has.
macro_rules! child_node {
    ($t:ty) => {
        fn before(&mut self, this: H<$t>, nodes: Vec<NodeOrDomString>) -> R<()> {
            let id = self.node(this)?;
            self.put_before(id, nodes)
        }

        fn after(&mut self, this: H<$t>, nodes: Vec<NodeOrDomString>) -> R<()> {
            let id = self.node(this)?;
            self.put_after(id, nodes)
        }

        fn replace_with(&mut self, this: H<$t>, nodes: Vec<NodeOrDomString>) -> R<()> {
            let id = self.node(this)?;
            self.put_instead(id, nodes)
        }

        fn remove(&mut self, this: H<$t>) -> R<()> {
            let id = self.node(this)?;
            self.take_out(id, true)
        }
    };
}
pub(crate) use child_node;

impl host::CharacterDataHost for Page {
    fn data(&mut self, this: H<host::CharacterData>) -> R<String> {
        let id = self.node(this)?;
        self.look(id, |n| n.characters().unwrap_or_default().to_owned())
    }

    fn set_data(&mut self, this: H<host::CharacterData>, value: String) -> R<()> {
        let id = self.node(this)?;
        self.set_data_of(id, &value)
    }

    fn length(&mut self, this: H<host::CharacterData>) -> R<u32> {
        let text = self.data(this)?;
        Ok(length(units(&text, text.len())))
    }

    fn previous_element_sibling(
        &mut self,
        this: H<host::CharacterData>,
    ) -> R<Option<H<host::Element>>> {
        host::ElementHost::previous_element_sibling(self, cast(this))
    }

    fn next_element_sibling(
        &mut self,
        this: H<host::CharacterData>,
    ) -> R<Option<H<host::Element>>> {
        host::ElementHost::next_element_sibling(self, cast(this))
    }

    fn substring_data(
        &mut self,
        this: H<host::CharacterData>,
        offset: u32,
        count: u32,
    ) -> R<String> {
        let text = self.data(this)?;
        let (at, count) = (offset as usize, count as usize);
        if at > units(&text, text.len()) {
            return dom("IndexSizeError", "the offset is after the end of the text");
        }
        let (start, end) = (bytes(&text, at), bytes(&text, at.saturating_add(count)));
        Ok(text.get(start..end).unwrap_or_default().to_owned())
    }

    fn append_data(&mut self, this: H<host::CharacterData>, data: String) -> R<()> {
        let id = self.node(this)?;
        let end = self.length(this)?;
        self.replace_data(id, end, 0, &data)
    }

    fn insert_data(&mut self, this: H<host::CharacterData>, offset: u32, data: String) -> R<()> {
        let id = self.node(this)?;
        self.replace_data(id, offset, 0, &data)
    }

    fn delete_data(&mut self, this: H<host::CharacterData>, offset: u32, count: u32) -> R<()> {
        let id = self.node(this)?;
        self.replace_data(id, offset, count, "")
    }

    fn replace_data(
        &mut self,
        this: H<host::CharacterData>,
        offset: u32,
        count: u32,
        data: String,
    ) -> R<()> {
        let id = self.node(this)?;
        Page::replace_data(self, id, offset, count, &data)
    }

    child_node!(host::CharacterData);
}

impl host::TextHost for Page {
    fn construct(&mut self, data: String) -> R<H<host::Text>> {
        Ok(on(self.new_text(&data)?))
    }

    fn assigned_slot(&mut self, this: H<host::Text>) -> R<Option<H<host::HTMLSlotElement>>> {
        self.slot_of_text(this)
    }

    fn whole_text(&mut self, this: H<host::Text>) -> R<String> {
        let id = self.node(this)?;
        let arena = self.arena.borrow();
        let text = |id| arena.get(id).and_then(Node::text);
        let mut first = id;
        while let Some(p) = arena
            .get(first)
            .and_then(Node::prev_sibling)
            .filter(|p| text(*p).is_some())
        {
            first = p;
        }
        let mut out = String::new();
        let mut at = Some(first);
        while let Some(t) = at.and_then(text) {
            out.push_str(t);
            at = at.and_then(|a| arena.get(a)).and_then(Node::next_sibling);
        }
        Ok(out)
    }

    fn split_text(&mut self, this: H<host::Text>, offset: u32) -> R<H<host::Text>> {
        let id = self.node(this)?;
        let text = self.look(id, |n| n.characters().unwrap_or_default().to_owned())?;
        if offset as usize > units(&text, text.len()) {
            return dom("IndexSizeError", "the offset is after the end of the text");
        }
        let at = bytes(&text, offset as usize);
        let next = self.look(id, Node::next_sibling)?;
        let new = self
            .arena
            .borrow_mut()
            .split_text(id, at)
            .map_err(refused)?;
        self.changed();
        if let Some(parent) = self.parent_of(id) {
            self.record(
                parent,
                super::observe::Change::Children {
                    added: vec![new],
                    removed: Vec::new(),
                    previous: Some(id),
                    next,
                },
            );
        }
        self.record(id, super::observe::Change::Text { old: text });
        Ok(on(new))
    }
}

impl host::CommentHost for Page {
    fn construct(&mut self, data: String) -> R<H<host::Comment>> {
        let contents = data.as_str().into();
        let made = self
            .arena
            .borrow_mut()
            .create(NodeData::Comment { contents });
        Ok(on(made.map_err(refused)?))
    }
}

impl host::ProcessingInstructionHost for Page {
    fn target(&mut self, this: H<host::ProcessingInstruction>) -> R<String> {
        let id = self.node(this)?;
        self.look(id, |n| match n.data() {
            NodeData::ProcessingInstruction { target, .. } => target.to_string(),
            _ => String::new(),
        })
    }
}

impl host::DocumentTypeHost for Page {
    fn name(&mut self, this: H<host::DocumentType>) -> R<String> {
        self.doctype_part(this, 0)
    }

    fn public_id(&mut self, this: H<host::DocumentType>) -> R<String> {
        self.doctype_part(this, 1)
    }

    fn system_id(&mut self, this: H<host::DocumentType>) -> R<String> {
        self.doctype_part(this, 2)
    }

    child_node!(host::DocumentType);
}

impl Page {
    fn doctype_part(&self, this: H<host::DocumentType>, part: usize) -> R<String> {
        let id = self.node(this)?;
        self.look(id, |n| match n.data() {
            NodeData::Doctype {
                name,
                public_id,
                system_id,
            } => match part {
                0 => name.to_string(),
                1 => public_id.to_string(),
                _ => system_id.to_string(),
            },
            _ => String::new(),
        })
    }
}
