//! Key category from an RMK key action, so the theme follows the keymap (including
//! Vial edits) without any per-key colour setup.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.

use rmk_types::action::{Action, KeyAction};
use rmk_types::keycode::{HidKeyCode, KeyCode};
use rmk_types::modifier::ModifierCombination;

use crate::Category;

/// The class that decides a key's colour.
pub fn categorize(action: KeyAction) -> Category {
    match action {
        KeyAction::No => Category::None,
        KeyAction::Transparent => Category::Transparent,
        KeyAction::Single(action) | KeyAction::Tap(action) => action_category(action),
        // Tap-hold: the tap action is the legend, unless the tap does nothing.
        KeyAction::TapHold(tap, hold, _) => match action_category(tap) {
            Category::None | Category::Transparent => action_category(hold),
            tap_category => tap_category,
        },
        // Morse / tap-dance keys have no single legend.
        _ => Category::Other,
    }
}

pub fn action_category(action: Action) -> Category {
    match action {
        Action::No => Category::None,
        Action::Key(KeyCode::Hid(key)) => hid_category(key, false),
        Action::Key(KeyCode::Consumer(_)) => Category::Media,
        Action::Key(KeyCode::SystemControl(_)) => Category::System,
        Action::Modifier(_) | Action::OneShotModifier(_) => Category::Modifier,
        Action::KeyWithModifier(key, modifiers) => hid_category(key, has_shift(modifiers)),
        Action::OneShotKey(key) => hid_category(key, false),
        Action::LayerOn(_)
        | Action::LayerOnWithModifier(_, _)
        | Action::LayerOff(_)
        | Action::LayerToggle(_)
        | Action::DefaultLayer(_)
        | Action::LayerToggleOnly(_)
        | Action::TriLayerLower
        | Action::TriLayerUpper
        | Action::OneShotLayer(_)
        | Action::PersistentDefaultLayer(_) => Category::Layer,
        Action::TriggerMacro(_) => Category::Function,
        Action::User(_) => Category::User,
        Action::Light(_) | Action::KeyboardControl(_) => Category::System,
        #[allow(unreachable_patterns)]
        _ => Category::Other,
    }
}

fn has_shift(modifiers: ModifierCombination) -> bool {
    modifiers.left_shift() || modifiers.right_shift()
}

/// HID usage -> category. `shifted`: sent with Shift, so number/symbol keys print symbols.
pub fn hid_category(key: HidKeyCode, shifted: bool) -> Category {
    if key.is_modifier() {
        return Category::Modifier;
    }
    if key.is_mouse_key() {
        return Category::Mouse;
    }
    match key as u8 {
        0x00 => Category::None,
        0x04..=0x1D => Category::Letter,
        0x1E..=0x27 => {
            if shifted {
                Category::Symbol
            } else {
                Category::Number
            }
        }
        0x28 | 0x29 | 0x2A | 0x2B | 0x49 | 0x4C => Category::Editing, // Enter Esc Bksp Tab Ins Del
        0x2C => Category::Space,
        0x2D..=0x38 | 0x64 | 0x87..=0x8B => Category::Symbol, // - = [ ] \ # ; ' ` , . / and intl
        0x39 => Category::Modifier,                           // Caps Lock
        0x3A..=0x45 | 0x68..=0x73 => Category::Function,      // F1-F12, F13-F24
        0x46..=0x48 | 0x53 | 0x65 | 0x66 => Category::System, // PrtSc ScrLk Pause NumLk App Power
        0x4A | 0x4B | 0x4D..=0x52 => Category::Navigation,    // Home PgUp End PgDn arrows
        0x54..=0x57 | 0x63 | 0x67 => Category::Symbol,        // keypad / * - + . =
        0x58 => Category::Editing,                            // keypad Enter
        0x59..=0x62 => Category::Number,                      // keypad 1-0
        0x7F..=0x81 => Category::Media,                       // Mute VolUp VolDown
        _ => Category::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        assert_eq!(categorize(KeyAction::No), Category::None);
        assert_eq!(categorize(KeyAction::Transparent), Category::Transparent);
        assert_eq!(
            categorize(KeyAction::Single(Action::Key(KeyCode::Hid(HidKeyCode::A)))),
            Category::Letter
        );
        assert_eq!(
            categorize(KeyAction::Single(Action::Key(KeyCode::Hid(HidKeyCode::Kc7)))),
            Category::Number
        );
        assert_eq!(
            categorize(KeyAction::Single(Action::KeyWithModifier(
                HidKeyCode::Kc7,
                ModifierCombination::LSHIFT
            ))),
            Category::Symbol
        );
        assert_eq!(
            categorize(KeyAction::Single(Action::Key(KeyCode::Hid(HidKeyCode::Escape)))),
            Category::Editing
        );
        assert_eq!(
            categorize(KeyAction::Single(Action::Key(KeyCode::Hid(HidKeyCode::LCtrl)))),
            Category::Modifier
        );
        assert_eq!(
            categorize(KeyAction::Single(Action::Key(KeyCode::Hid(HidKeyCode::Left)))),
            Category::Navigation
        );
        assert_eq!(categorize(KeyAction::Single(Action::LayerOn(1))), Category::Layer);
        assert_eq!(categorize(KeyAction::Single(Action::User(3))), Category::User);
        assert_eq!(
            categorize(KeyAction::Single(Action::Key(KeyCode::Hid(HidKeyCode::Space)))),
            Category::Space
        );
    }
}
