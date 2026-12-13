"""Run the actual outline filter with a fake mod, without a renderer."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class BlockHighlightHookTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_cancel_filters_only_the_target_outline(self):
        source = (ROOT / "crates/horizon-client/src/game.rs").read_text()
        call = source.index("self.native_block_highlight(")
        gate = source.index("let draw_outline =")
        end = source.index(".map(|h| {", call)
        hud = (ROOT / "crates/horizon-client/src/game/interface/hud_render.rs").read_text()
        gate_helper = hud.index("pub(super) fn block_outline_drawn(")
        gate_helper_end = hud.index("\n}", gate_helper) + 2
        self.assertLess(
            source.index("spectator_hit.is_some_and(|h| self.block_outline_allowed(&h))"),
            gate,
        )
        hand = (
            ROOT / "crates/horizon-client/src/game/items/hand.rs"
        ).read_text()
        predicate = hand.index("fn block_outline_allowed")
        self.assertLess(predicate, hand.index("fn block_is_empty_lectern", predicate))
        body = hand[predicate : hand.index("fn block_is_empty_lectern", predicate)]
        self.assertIn("self.spectator()", body)
        self.assertIn("self.block_interactable_for_spectator(hit)", body)
        self.assertIn("self.may_build()", body)
        self.assertIn("!self.block_action_restricted(hit.pos)", body)
        self.assertIn("self.can_place_on_in_adventure(hit.pos)", body)
        fixture = r"""
use std::cell::Cell;
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit { pos: [i32; 3] }
#[derive(Clone, Copy, Debug, PartialEq)]
struct BlockStateId(u32);
struct World;
impl World { fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId { assert_eq!([x,y,z], [1,2,3]); BlockStateId(42) } }
struct Ui { hide_gui: bool }
struct Game { world: World, ui: Ui, hit: Option<Hit>, cancel: bool, calls: Cell<usize> }
HUD_GATE
impl Game {
    fn native_block_highlight(&self, pos: [i32; 3], state: BlockStateId, partial: f32, canceled: &mut bool) {
        assert_eq!(pos, [1,2,3]); assert_eq!(state, BlockStateId(42)); assert_eq!(partial, 0.5);
        self.calls.set(self.calls.get()+1); *canceled = self.cancel;
    }
    fn pick(&self) -> Option<Hit> { self.hit }
    fn block_outline_allowed(&self, _: &Hit) -> bool { true }
    fn filter(&self) -> Option<Hit> {
        let (alpha, spectator_hit, entity_targeted, can_build, panorama) =
            (0.5, None, false, true, false);
        OUTLINE_FILTER.copied()
        } else {
            None
        };
        outline
    }
}
#[test]
fn hidden_hud_missing_target_and_cancel_gate_the_outline() {
    let hit = Hit { pos: [1,2,3] };
    for (hide_gui, target, cancel, expected, calls) in [
        (false, Some(hit), false, Some(hit), 1),
        (false, Some(hit), true, None, 1),
        (true, Some(hit), false, None, 0),
        (false, None, false, None, 0),
    ] {
        let game = Game { world: World, ui: Ui { hide_gui }, hit: target, cancel, calls: Cell::new(0) };
        assert_eq!(game.filter(), expected);
        assert_eq!(game.calls.get(), calls);
    }
}
""".replace("HUD_GATE", hud[gate_helper:gate_helper_end].replace("pub(super) ", "")).replace(
            "OUTLINE_FILTER", source[gate:end]
        )
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "outline.rs", Path(folder) / "outline.exe"
            src.write_text(fixture)
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
