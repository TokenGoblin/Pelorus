//! What `programs` is in a build without it: nobody can connect, and nothing of it is there.

use std::time::Duration;

use px_ui::settings::SettingRow;
use px_ui::tabs::TabId;

use super::Shell;
use super::pages::DocId;

#[derive(Default)]
pub(super) struct Programs {}

impl Programs {
    pub(super) fn is_driven(&self, _: TabId) -> bool {
        false
    }

    pub(super) fn looks_at(&self) -> impl Iterator<Item = TabId> {
        std::iter::empty()
    }

    pub(super) fn reader_acts(&mut self, _: TabId) {}

    pub(super) fn forget_tab(&mut self, _: TabId) {}
}

impl Shell {
    pub fn begin_programs(&mut self) {}

    pub(super) fn has_door(&self) -> bool {
        false
    }

    pub(super) fn close_door(&mut self) {}

    pub(super) fn let_programs(&mut self, _: bool) -> Result<(), &'static str> {
        Err(px_brand::ui::PROGRAMS_FAILED)
    }

    pub(super) fn programs_row(&self, row: SettingRow) -> SettingRow {
        row
    }

    pub(super) fn look_at_programs(&mut self) -> bool {
        false
    }

    pub(super) fn programs_wait(&self) -> Option<Duration> {
        None
    }

    pub(super) fn answer_program(&mut self, _: bool) {}

    pub(super) fn told(&mut self, _: DocId, _: &[u8], _: bool, _: bool) {}
}
