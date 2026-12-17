//! The emote wheel (`key.emote`, B by default; bindable on a controller): the player's emotes
//! around the middle of the screen. Hover one and release the key, click it, or press its
//! number; Escape or the key again closes it. The game doesn't pause and nothing is sent to the
//! game server.

use crate::game::{Game, Screen};
use horizon_client::{hud::HudBatch, text::Text};
pub(in crate::game) use horizon_cosmetics::emote_wheel::SLOTS;
use horizon_cosmetics::emote_wheel::{HOLD, INNER, OUTER, Wheel, at, slice_at};
use std::time::Instant;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

impl Game<'_> {
    /// Opens the wheel from play.
    pub(in crate::game) fn open_emote_wheel(&mut self) {
        self.native_input.mappings.release_all();
        self.refresh_owned_emotes();
        self.cosmetics.wheel = Wheel {
            opened: Some(Instant::now()),
            hovered: None,
        };
        self.screen = Screen::EmoteWheel;
        self.keys.clear();
        self.left = false;
        self.right = false;
        self.mining = None;
        self.capture(false);
    }

    /// Closes the wheel; `play`: the slice to play first.
    pub(in crate::game) fn close_emote_wheel(&mut self, play: Option<usize>) {
        self.cosmetics.wheel = Wheel::default();
        self.screen = Screen::Playing;
        self.audio.resume();
        self.capture(true);
        let id = play.and_then(|i| self.owned_emotes().get(i).map(|e| e.id.clone()));
        if let Some(id) = id {
            self.play_emote(&id);
        }
    }

    /// The emote key let go: a held press plays what is hovered, a tap keeps the wheel open.
    pub(in crate::game) fn emote_wheel_released(&mut self) {
        let held = self
            .cosmetics
            .wheel
            .opened
            .is_some_and(|at| at.elapsed() >= HOLD);
        if held || self.cosmetics.wheel.hovered.is_some() {
            self.close_emote_wheel(self.cosmetics.wheel.hovered);
        }
    }

    /// A window event while the wheel is open: the emote key let go, or a left click. True when
    /// the wheel took it.
    pub(in crate::game) fn emote_wheel_event(&mut self, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Released
                    && matches!(event.physical_key, PhysicalKey::Code(key)
                        if self.settings.keys.translate(key) == Some(Ok(KeyCode::KeyB))) =>
            {
                self.emote_wheel_released();
                true
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.emote_wheel_click();
                true
            }
            _ => false,
        }
    }

    /// A click on the wheel: plays the hovered emote, or closes.
    pub(in crate::game) fn emote_wheel_click(&mut self) {
        self.close_emote_wheel(self.cosmetics.wheel.hovered);
    }

    pub(in crate::game) fn draw_emote_wheel(&mut self, batch: &mut HudBatch) {
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new("emote_wheel", "horizon.emote_wheel.title")
        });
        let ids: Vec<String> = self
            .owned_emotes()
            .iter()
            .take(SLOTS)
            .map(|e| e.id.clone())
            .collect();
        let names: Vec<String> = ids.iter().map(|id| self.emote_name(id)).collect();
        let (w, h) = (batch.width, batch.height);
        let (cx, cy) = (w / 2.0, h / 2.0);
        let n = names.len();
        // The cursor is in GUI pixels, as the batch.
        let (mx, my) = self.cursor;
        self.cosmetics.wheel.hovered = slice_at(mx - cx, my - cy, n);
        let hovered = self.cosmetics.wheel.hovered;
        let atlas = &self.gui.atlas;
        // The ring: each slice a fan of quads, the hovered one brighter.
        let slices = n.max(1);
        let turn = std::f32::consts::TAU / slices as f32;
        let gap = 0.03;
        for i in 0..slices {
            let colour = match (n, hovered == Some(i)) {
                (0, _) => 0x9010_1018,
                (_, true) => 0xD0A9_8FFF,
                _ => 0xA010_1018,
            };
            let from = i as f32 * turn - turn / 2.0 + gap;
            let span = turn - 2.0 * gap;
            for k in 0..6 {
                let (a0, a1) = (
                    from + span * k as f32 / 6.0,
                    from + span * (k + 1) as f32 / 6.0,
                );
                batch.fill_quad(
                    atlas,
                    [
                        at(cx, cy, INNER, a0),
                        at(cx, cy, OUTER, a0),
                        at(cx, cy, OUTER, a1),
                        at(cx, cy, INNER, a1),
                    ],
                    colour,
                );
            }
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        // Each slice's number and name, in the middle of its band.
        for (i, name) in names.iter().enumerate() {
            let [x, y] = at(cx, cy, (INNER + OUTER) / 2.0, i as f32 * turn);
            let label = format!("{} {name}", i + 1);
            let lw = HudBatch::text_width(atlas, &label);
            let colour = if hovered == Some(i) {
                u32::MAX
            } else {
                0xFFC8_C8D0
            };
            batch.text(atlas, &label, x - lw / 2.0, y - 4.0, colour, true);
        }
        let title = match (n, hovered) {
            (0, _) => Text::translate("horizon.emote_wheel.empty", &[]),
            (_, Some(i)) => Text::literal(&names[i]),
            _ => Text::translate("horizon.emote_wheel.title", &[]),
        };
        let plain = title.plain();
        let tw = HudBatch::text_width(atlas, &plain);
        batch.text_styled(atlas, &title, cx - tw / 2.0, cy - 4.0, u32::MAX, true);
        let help = Text::translate("horizon.emote_wheel.help", &[]);
        let hw = HudBatch::text_width(atlas, &help.plain());
        batch.text_styled(
            atlas,
            &help,
            cx - hw / 2.0,
            cy + OUTER + 10.0,
            0xFFA0_A0A8,
            true,
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
    }
}
