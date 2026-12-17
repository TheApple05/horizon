use super::*;

/// Screen widget collection and drawing: the game draws the buttons a mod adds in
/// `screen_widgets` over the open screen and routes their clicks to the owning mod.
impl Game<'_> {
    /// Buttons a mod adds to `screen`, the open vanilla or title screen.
    pub(in crate::game) fn native_screen_widgets(
        &self,
        screen: &ScreenView<'_>,
        widgets: &mut Vec<Answered<ScreenWidget>>,
    ) {
        self.fire_screen_widgets(screen, widgets);
    }

    /// Collects the widgets mods add to `screen`, dropping malformed rectangles.
    pub(super) fn screen_mod_widgets(
        &self,
        screen: &ScreenView<'_>,
    ) -> Vec<Answered<ScreenWidget>> {
        if !mod_api::__private::listened(mod_api::HookId::ScreenWidgets) {
            return Vec::new();
        }
        let mut widgets = Vec::new();
        self.native_screen_widgets(screen, &mut widgets);
        widgets.retain(|w| {
            w.answer.rect.iter().all(|v| v.is_finite())
                && w.answer.rect[2] > 0.0
                && w.answer.rect[3] > 0.0
        });
        widgets
    }

    /// Draws the widgets mods add to `screen` over it, highlighting the one under the mouse.
    pub(super) fn draw_screen_widgets(&self, draw: &mut HudBatch, screen: &ScreenView<'_>) {
        let widgets = self.screen_mod_widgets(screen);
        if widgets.is_empty() {
            return;
        }
        let [mx, my] = screen.mouse;
        let mut context = crate::game::host::draw::GameDrawContext::new(self, draw);
        for widget in &widgets {
            let [x, y, width, height] = widget.answer.rect;
            let highlighted =
                widget.answer.active && mx >= x && my >= y && mx < x + width && my < y + height;
            let _ = mod_api::DrawContext::widget_button(
                &mut context,
                widget.answer.rect,
                &widget.answer.label,
                widget.answer.active,
                highlighted,
            );
        }
    }

    /// Routes a left press at `screen.mouse` to the topmost active widget under it. Returns true
    /// when the owning mod handled the click.
    pub(super) fn click_screen_widget(&self, screen: &ScreenView<'_>, button: i32) -> bool {
        if button != 0 {
            return false;
        }
        let widgets = self.screen_mod_widgets(screen);
        if widgets.is_empty() {
            return false;
        }
        let [mx, my] = screen.mouse;
        for widget in widgets.iter().rev() {
            let [x, y, width, height] = widget.answer.rect;
            if !widget.answer.active || mx < x || my < y || mx >= x + width || my >= y + height {
                continue;
            }
            if !mod_api::__private::listened(mod_api::HookId::ScreenWidgetClick) {
                return false;
            }
            let mut handled = None;
            self.native_screen_widget_click(screen, widget.mod_id, &widget.answer.id, &mut handled);
            return handled.is_some_and(|answer| answer.answer);
        }
        false
    }
}
