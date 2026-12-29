//! Receiving-provider credit follows ordered events and decoder placeholders.
use super::super::raw_backlog::BundlePart;
use super::*;
use crate::game::export::ExportIngress;

/// The transfer packet carries its port separately. It belongs to the
/// authority, before any query that will be replayed in the next handshake.
fn transfer_address(host: &str, port: i32) -> String {
    let (base, query) = host.split_at(host.find('?').unwrap_or(host.len()));
    let (prefix, name) = base.split_at(base.rfind('@').map_or(0, |at| at + 1));
    if name.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("{prefix}[{name}]:{port}{query}")
    } else {
        format!("{base}:{port}{query}")
    }
}

#[inline(always)]
fn backlog_item_overdue(queued_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(queued_at) >= BACKLOG_LIMIT
}

#[inline(always)]
fn backlog_head_since<T>(events: &VecDeque<(T, Instant)>) -> Option<Instant> {
    events.front().map(|(_, queued_at)| *queued_at)
}

/// A frame and its catch-up ticks share the cost of admitting transport
/// events. Already scheduled packets still run before the next client tick.
/// Even if a single bundle runs over, every following poll can make progress.
#[derive(Default)]
pub(super) struct FlightDrain {
    frame: Option<u64>,
    frame_start: Option<Instant>,
    allowance: Duration,
    spent: Duration,
    per_event: Duration,
    // Empty between polls. The next ordinary turn drops the allocation
    // with the rest of the flight timing state.
    receipts: Vec<horizon_client::net::ingress::OwnedReceipt<Event>>,
}

impl FlightDrain {
    const BURST: usize = 16_384;
    const MAX_RECEIPTS: usize = 65_536;

    pub(super) fn active(&self) -> bool {
        self.frame.is_some()
    }

    fn burst(&self, queued: usize) -> bool {
        // Enter above the initial 12,000-event turn, leave below half
        // of it so an ordinary poll can finish the tail without stalling.
        queued >= if self.active() { 4096 } else { Self::BURST }
    }
    fn allowance(&mut self, frame: u64, tick: Duration, now: Instant, pressure: bool) -> usize {
        if self.frame != Some(frame) {
            self.frame = Some(frame);
            let base = (tick / 4).clamp(Duration::from_millis(2), Duration::from_millis(12));
            self.allowance = base;
            if let Some(start) = self.frame_start.replace(now)
                && pressure
            {
                // On a frame which took 60 ms outside of ingress, 12 ms
                // can leave several whole turns stacked up. Spend at most
                // half the other work, with room for input and pacing
                // variation. Never extend a frame after an overrun.
                let elapsed = now.saturating_duration_since(start);
                let other = elapsed.saturating_sub(self.spent);
                let room = Duration::from_millis(82).saturating_sub(other);
                self.allowance = base.max((other / 2).min(room).min(Duration::from_millis(28)));
            }
            self.spent = Duration::ZERO;
        }
        let left = self.allowance.saturating_sub(self.spent);
        let nanos = if self.per_event.is_zero() {
            1000
        } else {
            self.per_event.as_nanos()
        };
        (left.as_nanos() / nanos).clamp(256, Self::MAX_RECEIPTS as u128) as usize
    }

    fn spent(&mut self, elapsed: Duration, count: usize) {
        self.spent = self.spent.saturating_add(elapsed);
        // A single large packet (e.g. a removal) is not a useful prediction
        // for thousands of position packets. Learn only from sustained runs.
        if count >= 512 {
            let sample = (elapsed / count as u32)
                .clamp(Duration::from_nanos(100), Duration::from_micros(50));
            self.per_event = if self.per_event.is_zero() {
                sample
            } else {
                (self.per_event + sample) / 2
            };
        }
    }
}

impl Remote {
    /// Turn one delivered event into backlog slots. A closed bundle becomes a
    /// single `Received::Bundle`: its chunks are queued on the decoder, and the
    /// whole group is released by the frame only when all of them can decode.
    fn received(
        &self,
        event: Event,
        credit: horizon_client::net::ingress::ReceiveLease<Event>,
    ) -> Received {
        match event {
            Event::Bundle(bundle) => {
                let mut parts = Vec::with_capacity(bundle.len());
                for event in Vec::from(bundle) {
                    match event {
                        Event::Packet(p) if matches!(*p, C::LevelChunkWithLight(_)) => {
                            match self.decoder.submit(self.chunk_format.clone(), p) {
                                None => parts.push(BundlePart::Chunk(self.chunk_format.clone())),
                                Some(p) => parts.push(BundlePart::Event(Event::Packet(p))),
                            }
                        }
                        event => parts.push(BundlePart::Event(event)),
                    }
                }
                Received::Bundle(parts, credit)
            }
            Event::Packet(p) if matches!(*p, C::LevelChunkWithLight(_)) => {
                match self.decoder.submit(self.chunk_format.clone(), p) {
                    None => Received::Chunk(self.chunk_format.clone(), Some(credit)),
                    Some(p) => Received::Event(Event::Packet(p), Some(credit)),
                }
            }
            event => Received::Event(event, Some(credit)),
        }
    }
}

fn export_fence(item: &Received) -> Option<u64> {
    let Received::Event(Event::Packet(packet), _) = item else {
        return None;
    };
    match packet.as_ref() {
        C::Unknown(horizon_client::net::EXPORT_FENCE, bytes) => {
            Some(u64::from_be_bytes(bytes.as_slice().try_into().ok()?))
        }
        _ => None,
    }
}

fn prepare_export_ingress(
    events: &mut VecDeque<(Received, Instant)>,
    gate: ExportIngress,
) -> std::result::Result<Option<u64>, ()> {
    // Losing the connection invalidates the batch. It must be handled even
    // when the last tick never reached its fence.
    if let Some(index) = events
        .iter()
        .position(|(item, _)| matches!(item, Received::Event(Event::Disconnected { .. }, _)))
    {
        let end = events.remove(index).unwrap();
        events.clear();
        events.push_back(end);
        return Ok(None);
    }
    // The server has already completed this tick. Return receive credit as
    // each available packet is applied so the rest of the batch can arrive.
    match gate {
        ExportIngress::Through(fence) => Ok(Some(fence)),
        ExportIngress::Blocked => Err(()),
    }
}

/// RegistryDataCollector.collectGameRegistries reuses the live registries
/// (including Play tag updates) when no registry contents arrived.
fn reconfigured_registries(mut previous: Arc<Dynamic>, incoming: Arc<Dynamic>) -> Arc<Dynamic> {
    if !incoming.registries.is_empty() {
        return incoming;
    }
    // An empty configuration usually needs no copy. Horizon's protocol
    // extensions are negotiated anew even when registry data is reused.
    if incoming.tags.is_empty()
        && previous.custom_components == incoming.custom_components
        && previous.menu_extra_revision == incoming.menu_extra_revision
    {
        return previous;
    }
    let current = Arc::make_mut(&mut previous);
    current.custom_components = incoming.custom_components;
    current.menu_extra_revision = incoming.menu_extra_revision;
    // Configuration already bounded its snapshot. Only old Play keys compete
    // for the remaining slots, and a repeated key replaces its entire tag set.
    let mut tags = Arc::unwrap_or_clone(incoming).tags;
    for (key, retained) in current.tags.drain() {
        if tags.len() >= horizon_protocol::registry::MAX_TAG_REGISTRIES {
            break;
        }
        tags.entry(key).or_insert(retained);
    }
    current.tags = tags;
    previous
}

impl Game<'_> {
    /// `ClientCommonPacketListenerImpl.onPacketError`: a packet its handler failed on ends the
    /// connection as `disconnect.packetError` ("Network Protocol Error"), with a disconnect
    /// report and the server's bug report link.
    fn packet_error(&mut self, error: &str) -> Result<()> {
        log::error!("Failed to handle packet, disconnecting: {error}");
        self.store_disconnection_report(error);
        self.reset_book_view();
        const KEY: &str = "disconnect.packetError";
        let reason = Text::translate(KEY, &[]);
        let plan = self.last_server.ended(&reason.plain(), Some(KEY), false);
        self.leave_server(Some(reason))?;
        horizon_client::last_server::offer(self.title.as_mut(), plan);
        Ok(())
    }
    /// `PacketProcessor.ListenerAndPacket.handle`: dispatch each event to
    /// the current connection, disconnecting on a handler error. Take one
    /// receiving turn so releasing credit or waiting for a decode cannot
    /// extend this batch with new arrivals.
    pub(super) fn poll_remote_events(&mut self, phase: Ingress) -> Result<()> {
        let _client_ingress = horizon_client::spans::guard("client_ingress");
        // The chunk budget stops a poll mid-batch and the frame limiter
        // waits between polls; that wait is not batch time (see
        // ChunkBatchSizeCalculator), so the polls bracket the work here.
        if let Some(r) = self.remote.as_mut() {
            r.chunk_batch.note_poll_start();
        }
        let result = self.poll_remote_events_body(phase);
        if let Some(r) = self.remote.as_mut() {
            r.chunk_batch.note_poll_end();
        }
        result
    }

    fn poll_remote_events_body(&mut self, phase: Ingress) -> Result<()> {
        #[cfg(feature = "testing")]
        let probe = self.tnt_poll_timer();
        let gate = self.export_ingress();
        // Only the overloaded, negotiated flight path changes admission.
        // Keep tick controls, mods, recordings and vanilla peers on poll().
        let flight = !self.tnts.is_empty()
            && gate.is_none()
            && self.export.is_none()
            && !self.pause
            && (self.spectator()
                || (self.creative && self.player.as_ref().is_some_and(|p| p.flying)))
            && !self.clock.still()
            && !self.clock.sprinting()
            && !self.replay.playing()
            && mod_api::__private::mods().is_empty()
            && self.remote.as_ref().is_some_and(|r| {
                if !r.loaded_sent || r.session.is_recording() {
                    return false;
                }
                let timed = r.receives_level_timing();
                if !timed && self.integrated.is_none() {
                    return false;
                }
                // A mass pairing can fill the transport before the first slow
                // turn finishes, including while waiting for an unfreeze packet.
                // Bound work on new FIFO receipts then too. A manual step must
                // still consume its entire turn before simulating it.
                if self.clock.frozen() && self.clock.frozen_ticks_to_run() > 0 {
                    return false;
                }
                if r.flight_drain.burst(r.session.queued_events()) {
                    return true;
                }
                self.tnts.len() >= 16_384
                    && !self.clock.frozen()
                    && (self
                        .integrated
                        .as_ref()
                        .is_some_and(|s| s.presentation_fraction().is_some())
                        || (timed && r.level_pace.fraction(Instant::now()).is_some()))
            });
        if let Some(server) = &self.integrated {
            server.set_owner_draining(flight);
        }
        let Some(r) = self.remote.as_mut() else {
            return Ok(());
        };
        let is_local = r.session.address == "local";
        let started = flight.then(Instant::now);
        if flight
            && is_local
            && self.tnts.len() >= 4096
            && let Some(server) = &self.integrated
        {
            let target = server.take_tnt_capacity();
            // Grow while the existing tables are still small. Rehashing
            // nearly a million entries at once can stall several frames.
            // A failed hint leaves ordinary incremental growth in place.
            if target >= 65_536 && target > self.tnts.len().saturating_mul(2) {
                let rows = (target + 4096).next_multiple_of(4096).min(1 << 20);
                let _ = r
                    .entities
                    .try_reserve(rows.saturating_sub(r.entities.len()));
                let _ = r
                    .entity_uuids
                    .try_reserve(rows.saturating_sub(r.entity_uuids.len()));
                r.entity_mirror.reserve_rows(rows);
                self.resident_entities.table.get_mut().reserve_rows(rows);
                self.tnts.reserve_rows(rows);
            }
        }
        let mut events = std::mem::take(&mut r.backlog);
        let limit = if let Some(now) = started {
            Some(r.flight_drain.allowance(
                self.frames,
                self.clock.tick_duration(),
                now,
                // The transport is bounded in bytes. On 64-bit builds a
                // full queue of movement events can contain fewer than
                // 65,536 items, and metadata entries can be larger still.
                r.session.ingress_pressure(FlightDrain::BURST),
            ))
        } else {
            r.flight_drain = Default::default();
            None
        };
        let now = Instant::now();
        let mut turn = match limit {
            Some(max) => {
                let mut turn = std::mem::take(&mut r.flight_drain.receipts);
                r.session.poll_prefix_into(max, &mut turn);
                turn
            }
            None => r.session.poll(),
        };
        let count = turn.len();
        // A leading run of updates needs neither a second staging buffer
        // nor a chunk decoder. Keep every receipt until its own handler.
        // Ordinary local turns still admit the entire frozen poll result.
        let prefix = if events.is_empty()
            && count >= 512
            && (flight
                || (is_local
                    && gate.is_none()
                    && self.export.is_none()
                    && !self.replay.playing()
                    && !r.session.is_recording()
                    && mod_api::__private::mods().is_empty()))
        {
            turn.iter()
                .take_while(|receipt| match receipt.value() {
                    Event::EntityCounter { .. } | Event::Movement(_) => true,
                    Event::Packet(p) => matches!(
                        p.as_ref(),
                        C::MoveEntityPos(_)
                            | C::MoveEntityPosRot(_)
                            | C::MoveEntityRot(_)
                            | C::SetEntityMotion(_)
                            | C::EntityPositionSync(_)
                            | C::SetEntityData(_)
                    ),
                    _ => false,
                })
                .count()
        } else {
            0
        };
        let prefix = if prefix >= 512 { prefix } else { 0 };
        // Submit the suffix to the decoder before applying anything,
        // retaining the same timing for chunks and closed bundles.
        if prefix < count {
            events.reserve(count - prefix);
            for receipt in turn.drain(prefix..) {
                let (event, credit) = receipt.into_parts();
                events.push_back((r.received(event, credit), now));
            }
        }
        if !flight && prefix == 0 {
            // Preserve the ordinary turn's early release after staging.
            turn = Vec::new();
        }
        #[cfg(feature = "testing")]
        let admission_ms = probe.map_or(0.0, |start| start.elapsed().as_secs_f64() * 1000.0);
        let mut direct = turn.drain(..);
        let cutoff = match gate.map(|gate| prepare_export_ingress(&mut events, gate)) {
            Some(Ok(cutoff)) => cutoff,
            Some(Err(())) => {
                r.backlog_since = backlog_head_since(&events);
                r.backlog = events;
                return Ok(());
            }
            None => None,
        };
        let mut chunks = Duration::ZERO;
        // A run of ForgetLevelChunk (thousands when the server's view moves far: a
        // teleport at 32 chunks) is forgotten at once, before whatever follows it.
        let mut forgotten = horizon_client::fast_hash::FxHashSet::default();
        let mut forgotten_credits = Vec::new();
        // C1..CN below belong to one closed bundle; while it is non-zero the
        // frame may not stop at a chunk budget or reorder its items.
        let mut group_left = 0usize;
        // Only a flight turn made entirely of updates groups its refunds.
        // Mixed and ordinary turns still return credit per handler.
        let group_refunds = flight && prefix > 0 && prefix == count;
        const REFUND: usize = 512;
        let mut handled = Vec::new();
        while let Some((item, queued_at)) = direct
            .next()
            .map(|receipt| {
                let (event, credit) = receipt.into_parts();
                (Received::Event(event, Some(credit)), now)
            })
            .or_else(|| events.pop_front())
        {
            let item = match item {
                Received::Bundle(parts, credit) => {
                    let chunk_count = parts
                        .iter()
                        .filter(|part| matches!(part, BundlePart::Chunk(_)))
                        .count();
                    let ready = self
                        .remote
                        .as_ref()
                        .map_or(0, |r| r.decoder.ready_run(chunk_count, phase));
                    if ready < chunk_count {
                        events.push_front((Received::Bundle(parts, credit), queued_at));
                        break;
                    }
                    let last = parts.len().saturating_sub(1);
                    let mut credit = Some(credit);
                    group_left = parts.len();
                    for (index, part) in parts.into_iter().enumerate().rev() {
                        let lease = if index == last { credit.take() } else { None };
                        let item = match part {
                            BundlePart::Event(event) => Received::Event(event, lease),
                            BundlePart::Chunk(format) => Received::Chunk(format, lease),
                        };
                        events.push_front((item, queued_at));
                    }
                    continue;
                }
                other => other,
            };
            let in_bundle = group_left > 0;
            if in_bundle {
                group_left -= 1;
            }
            if let Received::Event(Event::Packet(packet), _) = &item
                && let C::ForgetLevelChunk(p) = &**packet
            {
                self.observe_client_packet(packet);
                forgotten.insert((p.pos[0], p.pos[1]));
                forgotten_credits.push(item.into_event_credit());
                continue;
            }
            // A metadata burst has no columns to release. Keep the unload and
            // the return of its credits together, before the next packet.
            if !forgotten.is_empty() {
                horizon_client::spans::time("pr_forget", || {
                    self.forget_remote_columns(&mut forgotten, true)
                });
                forgotten_credits.clear();
            }
            let budgeted = phase == Ingress::Frame && matches!(item, Received::Chunk(_, _));
            if budgeted
                && !in_bundle
                && chunks >= CHUNK_PACKETS_PER_FRAME
                && !backlog_item_overdue(queued_at, Instant::now())
            {
                events.push_front((item, queued_at));
                break;
            }
            if is_local && let Some(fence) = export_fence(&item) {
                self.note_export_fence(fence);
                if cutoff == Some(fence) {
                    break;
                }
                continue;
            }
            let started = budgeted.then(Instant::now);
            let (event, _credit) = match item {
                Received::Event(event, credit) => (event, credit),
                Received::Chunk(format, credit) => {
                    let Some(next) = self.remote.as_ref().map(|r| r.decoder.next(phase)) else {
                        break;
                    };
                    let (packet, column) = match next {
                        Next::Ready(decoded) => decoded,
                        Next::Decoding => {
                            debug_assert!(
                                phase == Ingress::Frame && !in_bundle,
                                "a tick or bundle cannot pass an unfinished column"
                            );
                            events.push_front((Received::Chunk(format, credit), queued_at));
                            break;
                        }
                        Next::Lost => {
                            log::warn!("Horizon: the chunk decoder stopped; a column is missing");
                            continue;
                        }
                    };
                    self.observe_client_packet(&packet);
                    if let C::LevelChunkWithLight(p) = *packet {
                        horizon_client::spans::time("pr_chunk", || {
                            self.remote_chunk(&p, Some((&format, column)))
                        });
                    }
                    chunks += started.map_or(Duration::ZERO, |t| t.elapsed());
                    continue;
                }
                Received::Bundle(..) => {
                    unreachable!("bundles are expanded before this match")
                }
            };
            match event {
                Event::Status(s) => {
                    if let Some(r) = self.remote.as_mut() {
                        r.status = s;
                    }
                }
                Event::Joined {
                    registries,
                    name,
                    uuid,
                } => {
                    if let Err(why) = self.set_registries(registries) {
                        return self.packet_error(&why.to_string());
                    }
                    self.last_server.joined();
                    self.close_dialogs();
                    if let Some(r) = self.remote.as_mut() {
                        r.joined = true;
                        r.profile = uuid;
                        r.profile_name = name.clone();
                        r.status = horizon_client::lang::get_or(
                            "multiplayer.downloadingTerrain",
                            "Loading terrain...",
                        );
                    }
                    if let Some(external_server) = self.remote.as_ref().map(|r| r.external_server) {
                        // Fabric ClientPlayConnectionEvents.INIT: configuration finished and play
                        // begins, before login and with the new play handler.
                        self.native_client_connection_init(external_server, false);
                    }
                    self.begin_book_negotiation();
                }
                Event::Features(features) => {
                    if let Some(remote) = &mut self.remote {
                        remote.features = features.into();
                    }
                }
                Event::Brand(brand) => {
                    if let Some(remote) = &mut self.remote {
                        remote.brand = brand;
                        remote.brand_received = true;
                    }
                }
                Event::QuietCommands => {
                    if let Some(remote) = &mut self.remote {
                        remote.quiet_commands = true;
                    }
                }
                Event::CustomBooks => {
                    if let Some(remote) = &mut self.remote {
                        remote.custom_books = true;
                    }
                }
                Event::DataMaps(bytes) => {
                    if let Some(remote) = &mut self.remote {
                        remote.initial_data_maps = Some(bytes);
                    }
                }
                Event::FarTerrain(offer) => {
                    if let Some(remote) = &mut self.remote {
                        remote.far_terrain = Some(offer);
                    }
                }
                Event::Reconfiguring => {
                    self.reset_book_view();
                    // handleConfigurationStart: the held-back chat shows, then
                    // clearClientLevel opens ServerReconfigScreen over no level.
                    self.flush_chat_queue();
                    self.send_chat_acknowledgement();
                    self.close_dialogs();
                    // The server configuring us now (a proxy's next one)
                    // offers its own far terrain, or none, and announces its
                    // own features again.
                    if let Some(remote) = &mut self.remote {
                        remote.viewed.clear();
                        remote.inventory_extra_slots.clear();
                        remote.inventory_extra_geometry_rev =
                            remote.inventory_extra_geometry_rev.wrapping_add(1);
                        remote.far_terrain = None;
                        remote.initial_data_maps = None;
                        remote.data_map_transfer = Default::default();
                        remote.data_maps = None;
                        remote.quiet_commands = false;
                        remote.custom_books = false;
                    }
                    self.clear_lod_for_world_entry();
                    if let Some(remote) = &self.remote {
                        remote.session.reset_far_terrain();
                    }
                    self.remove_local_player_body();
                    self.set_screen(Screen::Playing);
                    self.capture(false);
                    // clearClientLevel drops the client level now, so its
                    // unload comes before the configuration screen, not
                    // after the next login's load.
                    self.forget_all_remote_columns();
                    if let Some(old) = self.remote.as_mut().and_then(|r| r.heard_level.take()) {
                        self.native_client_level_unload(&old);
                    }
                    self.native_lifecycle.begin_close();
                    self.native_lifecycle_world_closed();
                    let ticks = self.ticks;
                    if let Some(r) = self.remote.as_mut() {
                        r.reconfiguring = Some(ticks);
                        r.discarded.completed = Default::default();
                        r.chat_tree_received = false;
                        r.abilities = None;
                        r.last_input = 0;
                        r.was_sprinting = false;
                    }
                }
                Event::ResetChat => {
                    self.clear_chat_for_new_session(true);
                    if let Some(r) = self.remote.as_mut() {
                        r.chat.clear();
                    }
                }
                Event::Reconfigured(epoch, registries) => {
                    let registries = match &self.remote {
                        Some(r) => reconfigured_registries(r.registries.clone(), registries),
                        None => registries,
                    };
                    if let Err(why) = self.set_registries(registries) {
                        return self.packet_error(&why.to_string());
                    }
                    if let Some(r) = self.remote.as_ref() {
                        r.session.set_client_play_epoch(epoch);
                    }
                    // handleConfigurationStart → clearClientLevel, and the next
                    // ClientPacketListener starts with no players or scoreboard,
                    // no waypoints (its own ClientWaypointManager: a proxy's next
                    // server never untracks the last one's), and its new
                    // ClientSuggestionProvider with no custom chat completions.
                    // Its nextChatIndex starts at 0 (a proxy's next server, or the
                    // same one restarted, counts its chat from 0 again), and its
                    // new PlayerInfos have new message validators and no chat
                    // session from the last server (a later INITIALIZE_CHAT
                    // installs the new server's).
                    // clearClientLevel clears the narrator.
                    self.clear_narrator();
                    self.hud_disconnected();
                    self.score.board = Default::default();
                    self.clear_waypoints();
                    if let Some(r) = self.remote.as_mut() {
                        r.attachments.clear();
                        r.general_entities.clear();
                        r.players.clear();
                        r.tab_players.clear();
                        // PlayerInfo owns the profile properties. Downloaded
                        // images stay in the client's skin cache.
                        r.skin_textures.clear();
                        r.skins.clear();
                        r.skins_revision = r.skins_revision.wrapping_add(1);
                        r.listed.clear();
                        r.signatures = Default::default();
                        r.next_chat_index = 0;
                        r.chat_validators.clear();
                        r.chat_sessions.clear();
                        r.custom_completions.clear();
                    }
                    self.ui.registries.custom_completions.clear();
                    if let Some(external_server) = self.remote.as_ref().map(|r| r.external_server) {
                        // Fabric ClientPlayConnectionEvents.INIT: configuration finished and a
                        // new play handler begins, before login.
                        self.native_client_connection_init(external_server, true);
                    }
                }
                // handleTransfer: "Cannot transfer to server from
                // singleplayer" (no ServerData), so the world just closes.
                Event::Transfer { host, port } => {
                    if let Some(r) = self.remote.as_mut()
                        && r.session.address != "local"
                    {
                        r.transfer = Some(transfer_address(&host, port));
                    }
                }
                Event::PackPush(p) => self.handle_pack_push(*p),
                Event::PackPop(id) => self.handle_pack_pop(id),
                Event::ServerLinks(links) => {
                    if let Some(r) = self.remote.as_mut() {
                        r.server_links = crate::game::server_links::trusted(links);
                    }
                }
                Event::ShowDialog(dialog) => self.show_dialog(&dialog),
                Event::ClearDialog => self.clear_dialog(),
                Event::CodeOfConduct(text) => self.handle_code_of_conduct(text),
                Event::DecodeError(e) => {
                    if let Some(r) = self.remote.as_mut() {
                        r.decode_errors += 1;
                        if r.decode_errors <= 20 {
                            log::warn!("Horizon: skipped undecodable packet {e}");
                        }
                    }
                }
                Event::Disconnected {
                    reason,
                    key,
                    from_server,
                    exception,
                } => {
                    self.reset_book_view();
                    log::info!(
                        "Horizon: disconnected: {}",
                        horizon_client::logging::one_line(&horizon_client::net::logged_reason(
                            &reason,
                            key.as_deref()
                        ))
                    );
                    // ClientboundTransferPacket left a target: connect there
                    // instead of showing the disconnect, the stored cookies
                    // carried over (ClientCommonPacketListenerImpl.
                    // handleTransfer → ConnectScreen.startConnecting).
                    let transfer = self.remote.as_mut().and_then(|r| {
                        r.transfer.take().map(|address| {
                            (address, r.session.name.clone(), r.session.cookies.clone())
                        })
                    });
                    if let Some((address, name, cookies)) = transfer {
                        self.leave_server_for_transfer()?;
                        self.connect_server_with_cookies(&address, &name, Some(cookies))?;
                        return Ok(());
                    }
                    // ClientCommonPacketListenerImpl.createDisconnectionInfo: an exception
                    // leaves a report and the server's bug report link.
                    if let Some(exception) = &exception {
                        self.store_disconnection_report(exception);
                    }
                    let plan = self.last_server.ended(&reason, key.as_deref(), from_server);
                    self.leave_server(Some(Text::literal(reason)))?;
                    horizon_client::last_server::offer(self.title.as_mut(), plan);
                    return Ok(());
                }
                Event::RawPayload(mut incoming) => {
                    if !self.receive_client_payload(&mut incoming)? {
                        // A bundled payload's main root can defer (a busy guest).
                        // It stays at the head, so the rest of the group follows
                        // it in order once the root commits.
                        events.push_front((
                            Received::Event(Event::RawPayload(incoming), _credit),
                            queued_at,
                        ));
                        break;
                    }
                }
                Event::Movement(movement) => {
                    if let Err(error) = self.handle_packet(movement.into_packet()) {
                        return self.packet_error(&error.to_string());
                    }
                }
                Event::EntityCounter { id, value } => {
                    if let Err(error) = self.apply_wire_counter(id, value) {
                        return self.packet_error(&error.to_string());
                    }
                }
                Event::Packet(packet) => {
                    if let Err(error) = self.apply_wire_packet(packet) {
                        return self.packet_error(&error.to_string());
                    }
                }
                Event::Bundle(_) => {
                    unreachable!("bundles are not transported inside bundles")
                }
            }
            if group_refunds && let Some(credit) = _credit {
                handled.push(credit);
                if handled.len() == REFUND {
                    horizon_client::net::ingress::ReceiveLease::refund_group(&mut handled);
                }
            }
            if self.remote.is_none() {
                break;
            }
        }
        drop(direct);
        horizon_client::net::ingress::ReceiveLease::refund_group(&mut handled);
        if self.remote.is_some() && !forgotten.is_empty() {
            horizon_client::spans::time("pr_forget", || {
                self.forget_remote_columns(&mut forgotten, true)
            });
        }
        if let Some(r) = self.remote.as_mut() {
            r.backlog_since = backlog_head_since(&events);
            if let Some(start) = started {
                if turn.capacity() <= FlightDrain::MAX_RECEIPTS {
                    r.flight_drain.receipts = turn;
                }
                r.flight_drain
                    .spent(start.elapsed(), if events.is_empty() { count } else { 0 });
            }
            r.backlog = events;
        }
        self.send_suggestion_request();
        #[cfg(feature = "testing")]
        if let Some(start) = probe {
            self.finish_tnt_poll(
                start,
                phase == Ingress::Tick,
                admission_ms,
                limit,
                count,
                prefix,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tnt_flight_shares_ingress_time_across_catch_up_and_recovers() {
        use std::time::Duration;
        let mut drain = super::FlightDrain::default();
        let now = std::time::Instant::now();
        let tick = Duration::from_millis(50);
        assert!(!drain.burst(9000));
        assert!(drain.burst(20_000));
        let first = drain.allowance(12, tick, now, false);
        assert!(drain.burst(9000));
        assert!(!drain.burst(800));
        drain.spent(Duration::from_millis(24), first);
        let catch_up = drain.allowance(12, tick, now, false);
        assert!(catch_up > 0 && catch_up < first);
        let slower = drain.allowance(13, tick, now, false);
        assert!(slower > catch_up && slower < first);
        drain.spent(Duration::from_millis(2), slower);
        assert!(drain.allowance(14, tick, now, false) > slower);
        // A huge indivisible bundle consumes this frame, not all future ones.
        let before = drain.allowance(14, tick, now, false);
        drain.spent(Duration::from_secs(3), 1);
        assert!(drain.allowance(14, tick, now, false) < before);
        assert_eq!(drain.allowance(15, tick, now, false), before);
    }

    #[test]
    fn sustained_pressure_uses_spare_frame_time_only_once() {
        let start = std::time::Instant::now();
        let elapsed = std::time::Duration::from_millis;
        let mut drain = super::FlightDrain::default();
        let tick = elapsed(50);
        let first = drain.allowance(0, tick, start, true);
        drain.spent(elapsed(12), first);
        let next = drain.allowance(1, tick, start + elapsed(62), true);
        assert!(next > first && next <= first * 3);
        drain.spent(elapsed(25), next);
        assert!(drain.allowance(1, tick, start + elapsed(87), true) < first);
        assert_eq!(drain.allowance(2, tick, start + elapsed(220), true), first);
        assert_eq!(drain.allowance(3, tick, start + elapsed(280), false), first);
    }

    #[test]
    fn transfer_port_and_handshake_query_survive_reconnection_parsing() {
        use horizon_protocol::servers::parse_address_with_query;

        for (host, expected, suffix) in [
            ("127.0.0.1?_id=panel", "127.0.0.1", "?_id=panel"),
            ("panel@play.example", "play.example", "?_id=panel"),
            ("[::1]?_id=a%3Ab&x=1", "::1", "?_id=a%3Ab&x=1"),
            ("::1?_id=panel", "::1", "?_id=panel"),
            ("play.example", "play.example", ""),
        ] {
            assert_eq!(
                parse_address_with_query(&super::transfer_address(host, 25570)),
                Some((expected.to_owned(), 25570, suffix.to_owned())),
                "{host}"
            );
        }
    }

    #[test]
    fn reconfiguration_prioritizes_incoming_tags_at_capacity() {
        use horizon_protocol::registry::MAX_TAG_REGISTRIES;

        let mut previous = Dynamic::default();
        for index in 0..MAX_TAG_REGISTRIES {
            previous
                .tags
                .insert(format!("test:{index}"), Default::default());
        }
        let mut incoming = Dynamic::default();
        for key in ["test:0", "test:new"] {
            incoming
                .tags
                .insert(key.into(), [("test:tag".into(), vec![42])].into());
        }

        let merged = reconfigured_registries(Arc::new(previous), Arc::new(incoming));
        assert_eq!(merged.tags.len(), MAX_TAG_REGISTRIES);
        assert_eq!(merged.tags["test:0"]["test:tag"], [42]);
        assert_eq!(merged.tags["test:new"]["test:tag"], [42]);
    }

    #[test]
    fn completed_export_batch_returns_credit_before_its_fence_arrives() {
        let packet_charge = horizon_mod_runtime::byte_channel::message_overhead::<Event>() + 1;
        let (send, receive) =
            horizon_client::net::ingress::channel(2 * packet_charge, |_: &Event| 1).unwrap();
        let packet = |id| Event::Packet(Box::new(C::Unknown(id, Vec::new())));
        let fence = 93_u64;
        let marker = Event::Packet(Box::new(C::Unknown(
            horizon_client::net::EXPORT_FENCE,
            fence.to_be_bytes().to_vec(),
        )));
        let mut backlog = VecDeque::new();
        let collect = |backlog: &mut VecDeque<_>| {
            backlog.extend(receive.take_turn().into_iter().map(|receipt| {
                let (event, lease) = receipt.into_parts();
                (Received::Event(event, Some(lease)), Instant::now())
            }));
        };

        send.send(packet(1)).unwrap();
        send.send(packet(2)).unwrap();
        let blocked = send.send(packet(3)).unwrap_err();
        collect(&mut backlog);
        assert!(prepare_export_ingress(&mut backlog, ExportIngress::Blocked).is_err());
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(fence)),
            Ok(Some(fence))
        );
        assert!(backlog.iter().all(|(item, _)| export_fence(item).is_none()));
        assert_eq!(receive.stats().reserved_bytes, 2 * packet_charge);
        backlog.clear();
        assert_eq!(receive.stats().reserved_bytes, 0);

        send.send(blocked.value).unwrap();
        send.send(marker).unwrap();
        collect(&mut backlog);
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(fence)),
            Ok(Some(fence))
        );
        let (last_packet, _) = backlog.pop_front().unwrap();
        assert!(
            matches!(last_packet, Received::Event(Event::Packet(p), _) if matches!(*p, C::Unknown(3, _)))
        );
        let (marker, _) = backlog.pop_front().unwrap();
        assert_eq!(export_fence(&marker), Some(fence));
    }

    #[test]
    fn export_ingress_drains_through_the_matching_fence_and_prioritizes_disconnect() {
        use super::*;
        use horizon_client::net::ingress;
        let (send, recv) = ingress::channel(1024, |_: &Event| 1).unwrap();
        let packet = |tick| {
            Event::Packet(Box::new(C::SetTime(
                horizon_protocol::packets::play::SetTime {
                    game_time: tick,
                    clocks: Vec::new(),
                },
            )))
        };
        let marker = |fence: u64| {
            Event::Packet(Box::new(C::Unknown(
                horizon_client::net::EXPORT_FENCE,
                fence.to_be_bytes().to_vec(),
            )))
        };
        let mut backlog = VecDeque::new();
        let add = |backlog: &mut VecDeque<_>, event| {
            send.send(event).unwrap();
            let (event, lease) = recv.try_recv_owned().unwrap().into_parts();
            backlog.push_back((Received::Event(event, Some(lease)), Instant::now()));
        };
        add(&mut backlog, packet(11));
        add(&mut backlog, marker(8));
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(9)),
            Ok(Some(9))
        );
        add(&mut backlog, marker(9));
        add(&mut backlog, packet(12));
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Blocked),
            Err(())
        );
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(9)),
            Ok(Some(9))
        );
        assert_eq!(backlog.len(), 4);
        add(
            &mut backlog,
            Event::Disconnected {
                reason: String::from("test"),
                key: None,
                from_server: true,
                exception: None,
            },
        );
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Blocked),
            Ok(None)
        );
        assert_eq!(backlog.len(), 1);
        assert!(matches!(
            backlog.pop_front(),
            Some((Received::Event(Event::Disconnected { .. }, _), _))
        ));
    }

    use super::*;

    /// Continuous chunk arrivals keep `events` non-empty across frames; once an
    /// overdue head drains, fresher items behind it must still respect the frame
    /// budget instead of staying overdue until the queue fully empties (#11751).
    #[test]
    fn continuous_arrivals_do_not_keep_fresh_items_overdue_after_head_drains() {
        fn drain_past_budget(
            queue: &mut VecDeque<(&'static str, Instant)>,
            now: Instant,
        ) -> (Vec<&'static str>, Option<Instant>) {
            let mut drained = Vec::new();
            while let Some((item, queued_at)) = queue.pop_front() {
                if !backlog_item_overdue(queued_at, now) {
                    queue.push_front((item, queued_at));
                    break;
                }
                drained.push(item);
            }
            (drained, backlog_head_since(queue))
        }

        let t0 = Instant::now();
        let fresh_at = t0 + (BACKLOG_LIMIT - Duration::from_millis(1));
        let frame1_now = t0 + BACKLOG_LIMIT;
        let mut events: VecDeque<(&'static str, Instant)> =
            VecDeque::from([("old_head", t0), ("fresh_1", fresh_at)]);

        // At `t0 + BACKLOG_LIMIT`, the old head is overdue and drains even after
        // the frame's chunk budget is spent, while `fresh_1` (1 ms old) defers and
        // `backlog_since` advances to `fresh_at`.
        let (drained, since) = drain_past_budget(&mut events, frame1_now);
        assert_eq!(drained, ["old_head"]);
        assert_eq!(since, Some(fresh_at));

        // A continuous stream appends another fresh item while the queue is still
        // non-empty; 10 ms later `t0` would still be overdue, yet `fresh_1` is only
        // 11 ms old so nothing bypasses the frame budget.
        let arrival_at = frame1_now + Duration::from_millis(10);
        events.push_back(("fresh_2", arrival_at));
        let (drained, since) = drain_past_budget(&mut events, arrival_at);
        assert!(drained.is_empty());
        assert_eq!(since, Some(fresh_at));

        // Once `fresh_1` itself reaches `BACKLOG_LIMIT`, only it drains while
        // `fresh_2` remains deferred and `backlog_since` advances to `arrival_at`.
        let frame3_now = fresh_at + BACKLOG_LIMIT;
        let (drained, since) = drain_past_budget(&mut events, frame3_now);
        assert_eq!(drained, ["fresh_1"]);
        assert_eq!(since, Some(arrival_at));

        // Once the last item drains, `backlog_since` clears to `None`.
        let (drained, since) = drain_past_budget(&mut events, arrival_at + BACKLOG_LIMIT);
        assert_eq!(drained, ["fresh_2"]);
        assert!(since.is_none());
        assert!(events.is_empty());
    }

    struct Probe(Arc<std::sync::Mutex<Vec<(bool, bool)>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn client_connection_init(
            &self,
            _host: &mut dyn mod_api::ClientHost,
            event: &mut mod_api::ClientConnectionInitEvent,
        ) {
            self.0
                .lock()
                .unwrap()
                .push((event.external_server, event.reconfigured));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn client_connection_init_fires_at_play_start_and_reconfiguration() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "client_connection_init_probe",
            Box::new(Probe(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "ConnectionInitProbe").unwrap();
                let registries = game.remote.as_ref().unwrap().registries.clone();
                game.remote.as_mut().unwrap().backlog.push_back((
                    Received::Event(
                        Event::Joined {
                            registries,
                            uuid: 1,
                            name: "ConnectionInitProbe".into(),
                        },
                        None,
                    ),
                    Instant::now(),
                ));
                game.poll_remote().unwrap();
                let registries = game.remote.as_ref().unwrap().registries.clone();
                game.remote.as_mut().unwrap().backlog.push_back((
                    Received::Event(Event::Reconfigured(1, registries), None),
                    Instant::now(),
                ));
                game.poll_remote().unwrap();
            });
        });
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            [(false, false), (false, true)]
        );
    }
}
