//! Moving the focus with the arrows of a remote control. Slint itself only
//! knows the order of the Tab key, so this looks at where the controls are.
//!
//! What is marked as a group in the window (a dialog, the open sidebar, the
//! controls of a camera) keeps the focus inside for as long as it is seen.

use i_slint_core::item_tree::{ItemRc, ItemWeak, ParentItemTraversalMode};
use i_slint_core::items::{AccessibleRole, Clip, FocusReason, FocusScope, TextInput};
use i_slint_core::window::WindowInner;
use std::cell::RefCell;
use std::ops::ControlFlow;

use crate::layout::{neighbour, Direction, Place};

fn ancestors(item: &ItemRc) -> impl Iterator<Item = ItemRc> {
    let parent = |i: &ItemRc| i.parent_item(ParentItemTraversalMode::StopAtPopups);
    std::iter::successors(parent(item), parent)
}

/// Parts of a list that are scrolled away count as seen: the focus brings them
/// into view.
fn seen(item: &ItemRc) -> bool {
    !ancestors(item).any(|a| {
        a.downcast::<Clip>().is_some_and(|clip| {
            let clip = clip.as_pin_ref();
            clip.is_visibility_clip() && clip.clip()
        })
    })
}

fn takes_focus(item: &ItemRc) -> bool {
    let scope = item.downcast::<FocusScope>();
    let text = item.downcast::<TextInput>();
    scope.is_some_and(|s| s.as_pin_ref().enabled())
        || text.is_some_and(|t| t.as_pin_ref().enabled())
}

fn place(item: &ItemRc) -> Place {
    let geometry = item.geometry();
    let origin = item.map_to_window(geometry.origin);
    Place {
        x: origin.x,
        y: origin.y,
        width: geometry.width(),
        height: geometry.height(),
    }
}

/// The controls that can have the focus now, in their order.
fn controls(window: &slint::Window) -> Vec<(ItemRc, Place)> {
    let root = ItemRc::new_root(WindowInner::from_pub(window).component());
    let (mut found, mut groups) = (Vec::new(), Vec::new());
    root.visit_descendants(|item| {
        if item.accessible_role() == AccessibleRole::Groupbox && seen(item) {
            groups.push(item.clone());
        }
        if takes_focus(item) && seen(item) {
            found.push((item.clone(), place(item)));
        }
        ControlFlow::<()>::Continue(())
    });
    // The first one is around everything and only catches keys. In full screen the
    // cameras are just as large, so the size does not tell them apart.
    if !found.is_empty() {
        found.remove(0);
    }
    found.retain(|(_, p)| p.width > 0.0);
    // The last group is in front of the others.
    let inside = |group: &ItemRc, item: &ItemRc| ancestors(item).any(|a| a == *group);
    let group = groups
        .iter()
        .rfind(|g| found.iter().any(|(item, _)| inside(g, item)));
    if let Some(group) = group {
        found.retain(|(item, _)| inside(group, item));
    }
    // Buttons in front of the cameras: only what is above them counts as cameras,
    // so that they can be reached from there. A card with buttons is much smaller.
    let half = window.size().to_logical(window.scale_factor()).height / 2.0;
    let places: Vec<Place> = found.iter().map(|f| f.1).collect();
    for (_, p) in found.iter_mut().filter(|(_, p)| p.height > half) {
        let front = places.iter().filter(|q| p.is_around(q)).map(|q| q.y);
        if let Some(top) = front.reduce(f32::min) {
            p.height = top - p.y;
        }
    }
    found
}

fn focused(window: &slint::Window) -> Option<ItemRc> {
    WindowInner::from_pub(window).focus_item.borrow().upgrade()
}

fn give(window: &slint::Window, item: &ItemRc) {
    WindowInner::from_pub(window).set_focus_item(item, true, FocusReason::TabNavigation);
}

/// Go to the next control in a direction. False when there is none.
pub fn go(window: &slint::Window, to: Direction) -> bool {
    let controls = controls(window);
    let at = focused(window).and_then(|f| controls.iter().position(|(item, _)| *item == f));
    let next = match at {
        Some(at) => {
            let places: Vec<Place> = controls.iter().map(|c| c.1).collect();
            neighbour(&places, at, to)
        }
        None => (!controls.is_empty()).then_some(0),
    };
    if let Some(next) = next {
        give(window, &controls[next].0);
    }
    next.is_some()
}

/// Focus one of the controls by its number, or the last one.
pub fn enter(window: &slint::Window, number: usize) {
    let controls = controls(window);
    if let Some((item, _)) = controls.get(number).or(controls.last()) {
        give(window, item);
    }
}

/// Where the focus was before a dialog came.
#[derive(Default)]
pub struct Memory(RefCell<ItemWeak>);

impl Memory {
    /// To be called when the dialog is there, but does not have the focus yet. From
    /// one dialog to the next, the first place counts.
    pub fn keep(&self, window: &slint::Window) {
        let empty = self.0.borrow().upgrade().is_none();
        if let Some(item) = focused(window).filter(|_| empty) {
            self.0.replace(item.downgrade());
        }
    }

    /// Go back there. False when it is gone.
    pub fn restore(&self, window: &slint::Window) -> bool {
        let Some(item) = self.0.take().upgrade() else {
            return false;
        };
        let there = controls(window).iter().any(|c| c.0 == item);
        if there {
            give(window, &item);
        }
        there
    }
}

/// Nothing that can be used has the focus, for example because it is gone.
pub fn is_lost(window: &slint::Window) -> bool {
    let controls = controls(window);
    !controls.is_empty() && !focused(window).is_some_and(|f| controls.iter().any(|c| c.0 == f))
}
