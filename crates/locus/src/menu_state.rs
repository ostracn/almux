//! Pure state transitions for the `@` dropdown menu and workspace cycling.

/// Events that can change whether the dropdown is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    TriggerClick,
    Escape,
    OutsideClick,
    ItemActivated,
}

/// Next value of `show_menu` after `event`.
pub fn menu_after(open: bool, event: MenuEvent) -> bool {
    match event {
        MenuEvent::TriggerClick => !open,
        MenuEvent::Escape | MenuEvent::OutsideClick | MenuEvent::ItemActivated => false,
    }
}

/// Escape is swallowed (not sent to the PTY) only while the menu is open.
pub fn escape_swallowed(open: bool) -> bool {
    open
}

/// Index reached from `cur` by `delta` steps, wrapping over `len`; None below 2 entries.
pub fn wrap_index(len: usize, cur: usize, delta: isize) -> Option<usize> {
    if len < 2 {
        return None;
    }
    let n = len as isize;
    Some((cur as isize + delta).rem_euclid(n) as usize)
}
