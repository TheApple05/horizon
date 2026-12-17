//! Overlay screens over the world: an engine registry for interactive screens that draw over
//! gameplay without pausing it (docs/layers.md, "Platform registries"). A crate registers its
//! screen before the game starts; the engine opens it by its trigger action, dispatches input to
//! the open instance and reports its stable ids. Engine files name no concrete overlay.
use crate::game::{Game, Screen};
use horizon_client::hud::HudBatch;
use horizon_hooks::TooLate;
use std::sync::{Mutex, OnceLock};
use winit::event::WindowEvent;
use winit::keyboard::KeyCode;

/// An interactive overlay screen over the world that does not pause gameplay.
pub(in crate::game) trait OverlayScreen: Sync {
    /// Stable snake_case id, as the native mod screen hooks report it.
    fn id(&self) -> &'static str;
    /// Stable hyphenated id, as `horizon-ctl` and agent state report it.
    fn state_name(&self) -> &'static str;
    /// Translation key of its title.
    fn title(&self) -> &'static str;
    /// The registered key mapping action that opens and closes it (`key.emote`).
    fn trigger_action(&self) -> Option<&'static str> {
        None
    }
    /// Opens the overlay from play. The engine has already set the screen to this overlay.
    fn open(&self, game: &mut Game<'_>);
    /// Closes the overlay; `choice` is the selected slot, if it has numbered slots.
    fn finish(&self, game: &mut Game<'_>, choice: Option<usize>);
    /// A window event while it is open. True when the overlay took it.
    fn event(&self, game: &mut Game<'_>, event: &WindowEvent) -> bool;
    /// Draws the overlay.
    fn draw(&self, game: &mut Game<'_>, batch: &mut HudBatch);
}

/// A registered overlay's stable handle, carried by [`Screen::Overlay`].
#[derive(Clone, Copy)]
pub(in crate::game) struct OverlayRef(&'static dyn OverlayScreen);

impl OverlayRef {
    pub(in crate::game) fn new(screen: &'static dyn OverlayScreen) -> Self {
        Self(screen)
    }
    pub(in crate::game) fn screen(self) -> &'static dyn OverlayScreen {
        self.0
    }
}

impl PartialEq for OverlayRef {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}
impl Eq for OverlayRef {}
impl std::fmt::Debug for OverlayRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Overlay").field(&self.screen().id()).finish()
    }
}

static PENDING: Mutex<Vec<&'static dyn OverlayScreen>> = Mutex::new(Vec::new());
static SEALED: OnceLock<Box<[&'static dyn OverlayScreen]>> = OnceLock::new();

/// Registers an overlay screen before the game starts (as [`horizon_hooks::register`]).
/// A later call is refused.
pub(in crate::game) fn register(screen: &'static dyn OverlayScreen) -> Result<(), TooLate> {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if SEALED.get().is_some() {
        return Err(TooLate);
    }
    pending.push(screen);
    Ok(())
}

/// Every registered overlay screen, in registration order, sealing the list on the first call.
pub(in crate::game) fn all() -> &'static [&'static dyn OverlayScreen] {
    SEALED.get_or_init(|| {
        std::mem::take(&mut *PENDING.lock().unwrap_or_else(|e| e.into_inner())).into_boxed_slice()
    })
}

/// The default key of the action that triggers `screen`.
pub(in crate::game) fn trigger_key(screen: &dyn OverlayScreen) -> Option<KeyCode> {
    let action = screen.trigger_action()?;
    let (_, default, _) = horizon_client::keybinds::all_mappings().find(|m| m.0 == action)?;
    horizon_client::keybinds::key_code(default)
}

/// The registered overlay whose trigger action's default key is `key`.
pub(in crate::game) fn find_for_key(key: KeyCode) -> Option<OverlayRef> {
    resolve_key(all(), key)
}

#[cfg(test)]
fn resolve_action(screens: &[&'static dyn OverlayScreen], action: &str) -> Option<OverlayRef> {
    screens
        .iter()
        .copied()
        .find(|s| s.trigger_action() == Some(action))
        .map(OverlayRef::new)
}

fn resolve_key(screens: &[&'static dyn OverlayScreen], key: KeyCode) -> Option<OverlayRef> {
    screens
        .iter()
        .copied()
        .find(|s| trigger_key(*s) == Some(key))
        .map(OverlayRef::new)
}

impl Game<'_> {
    /// Opens `overlay` from play; it draws and takes input over the running world.
    pub(in crate::game) fn show_overlay(&mut self, overlay: OverlayRef) {
        self.screen = Screen::Overlay(overlay);
        overlay.screen().open(self);
    }
    /// The open overlay, if any.
    pub(in crate::game) fn open_overlay_screen(&self) -> Option<OverlayRef> {
        match self.screen {
            Screen::Overlay(overlay) => Some(overlay),
            _ => None,
        }
    }
    /// Closes the open overlay without a choice.
    #[cfg(test)]
    pub(in crate::game) fn close_overlay(&mut self) {
        if let Some(overlay) = self.open_overlay_screen() {
            overlay.screen().finish(self, None);
        }
    }
}

#[cfg(test)]
pub(in crate::game) fn test_overlay() -> OverlayRef {
    struct TestOverlay;
    static TEST_OVERLAY: TestOverlay = TestOverlay;
    impl OverlayScreen for TestOverlay {
        fn id(&self) -> &'static str {
            "test_overlay"
        }
        fn state_name(&self) -> &'static str {
            "test-overlay"
        }
        fn title(&self) -> &'static str {
            "horizon.test_overlay.title"
        }
        fn open(&self, _game: &mut Game<'_>) {}
        fn finish(&self, _game: &mut Game<'_>, _choice: Option<usize>) {}
        fn event(&self, _game: &mut Game<'_>, _event: &WindowEvent) -> bool {
            false
        }
        fn draw(&self, _game: &mut Game<'_>, _batch: &mut HudBatch) {}
    }
    OverlayRef::new(&TEST_OVERLAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Keyed(u32);
    static KEYED: Keyed = Keyed(1);
    static OTHER: Keyed = Keyed(2);
    impl OverlayScreen for Keyed {
        fn id(&self) -> &'static str {
            if self.0 == 1 { "keyed" } else { "other" }
        }
        fn state_name(&self) -> &'static str {
            self.id()
        }
        fn title(&self) -> &'static str {
            "keyed.title"
        }
        fn trigger_action(&self) -> Option<&'static str> {
            (self.0 == 1).then_some("key.emote")
        }
        fn open(&self, _game: &mut Game<'_>) {}
        fn finish(&self, _game: &mut Game<'_>, _choice: Option<usize>) {}
        fn event(&self, _game: &mut Game<'_>, _event: &WindowEvent) -> bool {
            false
        }
        fn draw(&self, _game: &mut Game<'_>, _batch: &mut HudBatch) {}
    }

    #[test]
    fn a_registered_overlay_is_found_by_its_trigger_action_and_default_key() {
        let screens: &[&'static dyn OverlayScreen] = &[&OTHER, &KEYED];
        let found = resolve_action(screens, "key.emote").expect("trigger action resolves");
        assert_eq!(found.screen().id(), "keyed");
        assert!(resolve_action(screens, "key.unknown").is_none());
        assert_eq!(trigger_key(&KEYED), Some(KeyCode::KeyB));
        assert_eq!(trigger_key(&OTHER), None);
        let by_key = resolve_key(screens, KeyCode::KeyB).expect("default key resolves");
        assert_eq!(by_key, found);
        assert!(resolve_key(screens, KeyCode::KeyK).is_none());
    }
}
