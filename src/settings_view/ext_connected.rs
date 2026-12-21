//! The page of Connected Computers: its card, to install, turn on and uninstall it, and below it, once it is
//! installed, pairing and the paired computers (`connected_view.rs`).

use super::*;
use crate::extensions::Kind;

impl Shell {
    pub(in crate::shell) fn connected_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let installed = self.extension(Kind::Connected).is_some_and(|s| s.version.is_some());
        self.program_page(Kind::Connected, l, c, cx).when(installed, |d| d.child(self.connected_computers_page(l, c, cx)))
    }
}
