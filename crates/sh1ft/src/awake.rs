//! Keep Awake: holds the Mac's sleep off while agents work, as `caffeinate` does.

use serde::{Deserialize, Serialize};

use crate::workspace::Workspace;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    /// Awake while an agent works.
    Auto,
    /// Awake, display included, always.
    On,
}

impl Mode {
    /// The next mode a click gives: Off, Auto, On, and around.
    pub fn next(self) -> Mode {
        match self {
            Mode::Off => Mode::Auto,
            Mode::Auto => Mode::On,
            Mode::On => Mode::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Keep Awake: Off",
            Mode::Auto => "Keep Awake: While Agents Work",
            Mode::On => "Keep Awake: On",
        }
    }
}

/// What sleep is held off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hold {
    pub system: bool,
    pub display: bool,
}

impl Hold {
    pub fn any(self) -> bool {
        self.system || self.display
    }
}

/// The hold a mode asks for, given whether an agent works.
pub fn hold(mode: Mode, working: bool) -> Hold {
    match mode {
        Mode::Off => Hold::default(),
        Mode::Auto => Hold {
            system: working,
            display: false,
        },
        Mode::On => Hold {
            system: true,
            display: true,
        },
    }
}

/// Whether a pane of the workspace reports `working`.
pub fn working(workspace: &Workspace) -> bool {
    workspace
        .panes
        .iter()
        .any(|p| p.live && p.status.as_ref().is_some_and(|s| s.state == "working"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_cycles_off_auto_on() {
        assert_eq!(Mode::Off.next(), Mode::Auto);
        assert_eq!(Mode::Auto.next(), Mode::On);
        assert_eq!(Mode::On.next(), Mode::Off);
    }

    #[test]
    fn auto_holds_the_system_only_while_an_agent_works() {
        assert!(!hold(Mode::Off, true).any());
        assert_eq!(
            hold(Mode::Auto, true),
            Hold {
                system: true,
                display: false
            }
        );
        assert!(!hold(Mode::Auto, false).any());
        assert_eq!(
            hold(Mode::On, false),
            Hold {
                system: true,
                display: true
            }
        );
    }
}
