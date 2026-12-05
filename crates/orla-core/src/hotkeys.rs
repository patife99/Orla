//! Shared launcher/overlay key names. Kept independent of the Windows API so
//! request validation, the HUD legend and both input paths use the same map.
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { Menu, Mouse, Hud, Help }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding { pub label: &'static str, pub vk: u16 }

pub fn parse(name: &str) -> Option<Binding> {
    let (label, vk) = match name {
        "F1" => ("F1", 0x70), "F2" => ("F2", 0x71), "F3" => ("F3", 0x72),
        "F4" => ("F4", 0x73), "F5" => ("F5", 0x74), "F10" => ("F10", 0x79),
        "Insert" => ("Insert", 0x2d), "Home" => ("Home", 0x24), "End" => ("End", 0x23),
        _ => return None,
    };
    Some(Binding { label, vk })
}

pub fn valid(names: [&str; 4]) -> bool {
    names.iter().enumerate().all(|(i, name)| parse(name).is_some() && !names[..i].contains(name))
}

fn resolve(names: [&str; 4]) -> [Binding; 4] {
    let names = if valid(names) { names } else { ["F1", "F2", "F3", "F4"] };
    names.map(|name| parse(name).expect("validated binding"))
}

pub fn binding(action: Action) -> Binding {
    static KEYS: OnceLock<[Binding; 4]> = OnceLock::new();
    let keys = KEYS.get_or_init(|| {
        let names = ["MENU", "MOUSE", "HUD", "HELP"].map(|name| std::env::var(format!("ORLA_KEY_{name}")).ok());
        resolve(std::array::from_fn(|i| names[i].as_deref().unwrap_or(["F1", "F2", "F3", "F4"][i])))
    });
    keys[match action { Action::Menu => 0, Action::Mouse => 1, Action::Hud => 2, Action::Help => 3 }]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remaps_are_shared_and_conflicts_fall_back_together() {
        let map = resolve(["Insert", "Home", "F10", "End"]);
        assert_eq!(map.map(|key| key.vk), [0x2d, 0x24, 0x79, 0x23]);
        for invalid in [["F1", "F1", "F3", "F4"], ["F11", "F2", "F3", "F4"]] {
            assert!(!valid(invalid));
            assert_eq!(resolve(invalid).map(|key| key.label), ["F1", "F2", "F3", "F4"]);
        }
    }
}
