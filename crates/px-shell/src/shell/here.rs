//! The menu about what is in the page where the reader presses the second button (ADR 086).
//!
//! The page says what is there ([`Beneath`]) and the window makes the menu of it: only after
//! such a press, once, and where the press was. What the reader takes from it is done here,
//! or by the page where it is about its text.

use px_ipc::page::{Beneath, Edit, UrlText, Whom};
use px_ui::geom::Point;
use px_ui::menu::MenuItem;
use px_ui::shortcuts::{Command, Here, keys_of};
use px_websec::referrer::ReferrerPolicy;

use super::Shell;
use super::going::address_of;
use super::pages::{DocId, Errand, Side};

/// A menu that is open, or was the last: the page that it is about, and what is there.
#[derive(Debug)]
pub(super) struct Pressed {
    doc: DocId,
    link: Option<String>,
    picture: Option<String>,
    /// What the link says about how much of the page's address goes along.
    refers: Option<ReferrerPolicy>,
}

impl Shell {
    /// Open the menu for what `doc` has at a point of the window.
    pub(super) fn open_here(
        &mut self,
        doc: DocId,
        what: Beneath,
        at: Point,
        refers: Option<ReferrerPolicy>,
    ) {
        // Only what a link can go to, whole, so that what is copied is what is opened.
        let mut whole = |a: Option<UrlText>| address_of(&self.pressed_target(doc, a?.as_str())?);
        let pressed = Pressed {
            doc,
            link: whole(what.link),
            picture: whole(what.picture),
            refers,
        };
        let items = self.here_items(&pressed, what.chosen, what.field);
        self.here = Some(pressed);
        self.chrome.open_menu_at(items, at);
        self.errands.push(Errand::Redraw);
    }

    fn here_items(&self, on: &Pressed, chosen: bool, field: Option<bool>) -> Vec<MenuItem> {
        use px_brand::ui;
        let primary = self.chrome.config().primary;
        let row = |label: &str, command: Command, enabled: bool| MenuItem::Row {
            label: label.to_string(),
            keys: keys_of(command, primary),
            command,
            enabled,
        };
        let here =
            |label: &str, what: Here, enabled: bool| row(label, Command::Here(what), enabled);
        let mut groups: Vec<Vec<MenuItem>> = Vec::new();
        if on.link.is_some() {
            groups.push(vec![
                here(ui::OPEN_LINK, Here::OpenLink, true),
                here(ui::OPEN_LINK_IN_WINDOW, Here::OpenLinkInWindow, true),
                here(ui::COPY_LINK, Here::CopyLink, true),
                here(ui::SAVE_LINK, Here::SaveLink, true),
            ]);
        }
        if on.picture.is_some() {
            groups.push(vec![
                here(ui::OPEN_PICTURE, Here::OpenPicture, true),
                here(ui::COPY_PICTURE, Here::CopyPicture, true),
                here(ui::SAVE_PICTURE, Here::SavePicture, true),
            ]);
        }
        if let Some(writable) = field {
            groups.push(vec![
                here(ui::CUT, Here::Cut, chosen && writable),
                here(ui::COPY, Here::Copy, chosen),
                here(ui::PASTE, Here::Paste, writable),
                here(ui::SELECT_ALL, Here::SelectAll, true),
            ]);
        } else if chosen {
            groups.push(vec![
                here(ui::COPY, Here::Copy, true),
                here(ui::SELECT_ALL, Here::SelectAll, true),
            ]);
        }
        if groups.is_empty() {
            let (back, forward) = self.ways();
            groups.push(vec![
                row(ui::BACK, Command::Back, back),
                row(ui::FORWARD, Command::Forward, forward),
                row(ui::RELOAD, Command::Reload, true),
            ]);
            groups.push(vec![here(ui::SELECT_ALL, Here::SelectAll, true)]);
        }
        groups.join(&MenuItem::Gap)
    }

    /// The reader took this from the menu.
    pub(super) fn do_here(&mut self, what: Here) {
        let Some(Pressed {
            doc,
            link,
            picture,
            refers,
        }) = self.here.take()
        else {
            return;
        };
        if !self.is_attended(doc) {
            return;
        }
        match what {
            Here::OpenLink => self.go_beside(doc, link, (Side::Behind, refers)),
            Here::OpenLinkInWindow => self.go_beside(doc, link, (Side::Window, refers)),
            Here::OpenPicture => self.go_beside(doc, picture, (Side::Behind, None)),
            Here::CopyLink => self.errands.extend(link.map(Errand::Copy)),
            Here::CopyPicture => self.errands.extend(picture.map(Errand::Copy)),
            Here::SaveLink => self.save_what_is_at(doc, link),
            Here::SavePicture => self.save_what_is_at(doc, picture),
            Here::Cut => self.edit(doc, Edit::Cut),
            Here::Copy => self.edit(doc, Edit::Copy),
            Here::Paste => self.edit(doc, Edit::Paste),
            Here::SelectAll => self.edit(doc, Edit::All),
        }
    }

    fn go_beside(
        &mut self,
        doc: DocId,
        address: Option<String>,
        (side, refers): (Side, Option<ReferrerPolicy>),
    ) {
        if let Some(address) = address {
            self.follow(doc, Whom::Beside, &address, None, (Some(side), refers));
        }
    }

    fn save_what_is_at(&mut self, doc: DocId, address: Option<String>) {
        if let Some(address) = address {
            self.save_by_reader(doc, &address);
        }
    }
}
