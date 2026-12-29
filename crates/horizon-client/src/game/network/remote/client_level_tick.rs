use super::*;

/// `ClientClockManager.tick` for one clock: it moves on by `delta` game ticks at its rate, the
/// part of a tick it makes carried to the next. None, and the clock left as it was, when its total
/// would pass the range of a long: a server's times must not wrap or panic the client.
pub(in crate::game) fn advance_clock(clock: &mut play::ClockState, delta: i64) -> Option<()> {
    let partial = f64::from(clock.partial_tick) + delta as f64 * f64::from(clock.rate);
    let full = partial.floor();
    if !(i64::MIN as f64..i64::MAX as f64).contains(&full) {
        return None;
    }
    clock.total_ticks = clock.total_ticks.checked_add(full as i64)?;
    clock.partial_tick = (partial - full) as f32;
    Some(())
}

impl Remote {
    pub(in crate::game) fn receives_tnt_progress(&self) -> bool {
        self.loaded_sent
            && self.reconfiguring.is_none()
            && !self.session.is_recording()
            && mod_api::__private::mods().is_empty()
            && horizon_client::raw_payloads::receives(
                self.session.payload_transport(),
                horizon_protocol::level_step::progress::CHANNEL,
            )
    }

    pub(in crate::game) fn receives_level_timing(&self) -> bool {
        self.external_server
            && self.loaded_sent
            && horizon_client::raw_payloads::receives(
                self.session.payload_transport(),
                horizon_protocol::level_step::CHANNEL,
            )
    }
}

/// Per-level client work bracketed by the shared LevelTickEvent hooks.
/// No level means no event; failed ticks never emit the post event.
impl Game<'_> {
    #[cfg(feature = "testing")]
    pub(in crate::game) fn pending_tnt_discards(&self) -> usize {
        self.remote.as_ref().map_or(0, |r| r.discarded.len())
    }

    pub(in crate::game) fn automatic_world_prediction(&self) -> bool {
        !self.clock.frozen()
            && !self.clock.still()
            && !self.clock.sprinting()
            && !self.replay.playing()
            && self.remote.as_ref().is_some_and(|r| r.loaded_sent)
    }

    /// Keep look input, rendering and connection service at frame rate.
    /// Only a remote Horizon spectator watching a stalled mass detonation
    /// needs a slower travel clock. Never change movement or packet rules.
    pub(in crate::game) fn spectator_frame_target(&self, normal: f32) -> f32 {
        if self.integrated.is_none()
            && let Some(r) = self.remote.as_ref()
            && (!r.discarded.flashes().is_empty() || self.tnts.len() >= 16_384)
            && !self.pause
            && self.export.is_none()
            && self.spectator()
            && self.screen == Screen::Playing
            && self.riding.is_none()
            && self.automatic_world_prediction()
            && r.receives_level_timing()
            && !r.session.is_recording()
            && mod_api::__private::mods().is_empty()
        {
            return r.level_pace.spectator_target(
                std::time::Instant::now(),
                normal,
                self.player_position(),
            );
        }
        normal
    }

    pub(in crate::game) fn tick_remote_level(&mut self) -> Result<()> {
        self.tick_remote_level_with(Self::tick_remote_level_body)
    }

    pub(in crate::game) fn tick_remote_level_with(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let level = (mod_api::__private::listened(mod_api::HookId::LevelTickPre)
            || mod_api::__private::listened(mod_api::HookId::LevelTickPost))
        .then(|| self.native_client_level())
        .flatten();
        if let Some(level) = level {
            self.native_level_tick_pre(level);
        }
        let result = body(self);
        // Each entity's own move this tick (`EntityEvent.EnteringSection`).
        self.client_entity_sections_stepped();
        // `ClientLevel.tick`'s RETURN, which a failed tick does not reach.
        if result.is_ok()
            && let Some(level) = level
        {
            self.native_level_tick_post(level);
        }
        result
    }

    fn tick_remote_level_body(&mut self) -> Result<()> {
        self.fire_pending_block_entity_loads();
        self.ticks += 1;
        self.repro_tick();
        // Hud.tick ends with ChatComponent.tick.
        let chat_ticks = self.visual_ticks();
        self.ui.chat.tick(&self.gui.atlas, chat_ticks);
        self.tick_sign_editor();
        self.track_experience_display();
        self.tick_enchanting_book();
        // Leaving a slot clears its bundle's selection here and on the server.
        self.tick_bundle_hover();
        // Options.broadcastOptions: a changed render distance or Chat option
        // is sent again.
        let info = self
            .settings
            .client_information(client_view_distance(self.settings.render_distance));
        if let Some(r) = self.remote.as_mut()
            && r.joined
            && r.sent_info != info
        {
            r.sent_info = info.clone();
            self.send(S::ClientInformation(info));
        }
        // Minecraft.tick: TickRateManager.tick; ClientLevel.tickTime advances
        // the time only while the level runs normally.
        let running = self.clock.world_runs();
        // Only slow prediction of the overloaded level. The player's travel
        // and input below still run every tick. Vanilla peers send no hints.
        let automatic = running && self.automatic_world_prediction();
        let advance = if let Some(server) = &self.integrated {
            server.advance_presentation(automatic.then(|| self.clock.tick_duration()))
        } else if let Some(remote) = &mut self.remote {
            // A transfer or a new configuration can withdraw the service
            // before a final release arrives. Drop any old hold as well.
            if automatic && (!remote.level_pace.receiving() || remote.receives_level_timing()) {
                remote
                    .level_pace
                    .step(std::time::Instant::now(), self.clock.tick_duration())
            } else {
                remote.level_pace = Default::default();
                true
            }
        } else {
            true
        };
        #[cfg(feature = "testing")]
        if !advance || !automatic {
            self.note_tnt_hold(automatic && !advance);
        }
        let running = running && advance;
        self.boss_overlay.tick_darken(running);
        // Under `HORIZON_STILL` the frame's countdowns (this one, the hotbar's pop, the HUD's
        // below) wait for the world, as the border's size change does in any frozen level: a
        // frozen client keeps ticking, as many ticks as the run took.
        let hold = !running && self.clock.still();
        if !hold {
            self.tick_item_activation();
        }
        if running {
            self.world.game_time += 1;
            // `ClientLevel.tickTime` then `removeBlockBreakingProgress`, same tick.
            self.expire_client_cracks();
            self.remote_clock_tick();
        }
        // Weather levels drift toward their targets between server updates.
        let w = &mut self.world.weather;
        w.rain_level.0 = w.rain_level.1;
        w.thunder_level.0 = w.thunder_level.1;
        if self.use_delay > 0 {
            self.use_delay -= 1;
        }
        // Minecraft.handleKeybinds precedes entity ticking and sendChanges.
        // Window callbacks only queue clicks, so an interaction cannot leak
        // between CLIENT_TICK_END and a later pong.
        self.remote_handle_input();
        // GameRenderer.tick, before ClientLevel.tickEntities: Camera.tick eases the eye height and
        // field of view toward the player as its last tick left it (#16178).
        self.tick_fov();
        self.tick_remote_player(running, hold)
    }
}
