// Copyright © 2018 Cormac O'Brien
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

use richter::client::menu::{Menu, MenuBodyView, MenuBuilder, MenuView};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Resume,
    NewGame,
    Console,
    Quit,
}
pub type Actions = Rc<RefCell<Vec<Action>>>;

/// Show only actions the frontend actually implements. Classic Quake remains
/// available for save/load and multiplayer configuration. Packaged games are silent.
pub fn build_main_menu(actions: Actions, local: bool) -> Result<Menu, failure::Error> {
    let add = |builder: MenuBuilder, label, action| {
        let actions = actions.clone();
        builder.add_action(label, Box::new(move || actions.borrow_mut().push(action)))
    };
    let mut menu = add(MenuBuilder::new(), "Resume game", Action::Resume);
    if local {
        menu = add(menu, "New game", Action::NewGame);
    }
    menu = add(menu, "Console", Action::Console);
    menu = add(menu, "Quit", Action::Quit);
    Ok(menu.build(MenuView {
        draw_plaque: true,
        title_path: "gfx/ttl_main.lmp".into(),
        body: MenuBodyView::Dynamic,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_menu_actions_are_real_and_ordered() {
        let actions = Rc::new(RefCell::new(Vec::new()));
        let menu = build_main_menu(actions.clone(), true).unwrap();
        // Menu is active at its first item, as when togglemenu opens it.
        for _ in 0..4 {
            menu.activate().unwrap();
            menu.next().unwrap();
        }
        assert_eq!(
            *actions.borrow(),
            [
                Action::Resume,
                Action::NewGame,
                Action::Console,
                Action::Quit
            ]
        );
    }
    #[test]
    fn external_or_demo_menu_does_not_offer_local_restart() {
        let actions = Rc::new(RefCell::new(Vec::new()));
        let menu = build_main_menu(actions.clone(), false).unwrap();
        for _ in 0..3 {
            menu.activate().unwrap();
            menu.next().unwrap();
        }
        assert_eq!(
            *actions.borrow(),
            [Action::Resume, Action::Console, Action::Quit]
        );
    }
}
