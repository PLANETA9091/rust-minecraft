//! Windowed fly-camera (minifb). Falls back gracefully when no display
//! exists (headless servers) — see `main.rs`.

use minifb::{Key, Window, WindowOptions};
use std::time::Instant;

use crate::camera::Camera;
use crate::headless::{FOG_COLOR, SKY_BOTTOM, SKY_TOP};
use crate::math::{Mat4, Vec3};
use crate::mesher::mesh_world;
use crate::raster::{Framebuf, RenderCtx};
use crate::textures::TextureLut;
use crate::world::World;

const MOVE_SPEED: f32 = 14.0;
const LOOK_SPEED: f32 = 1.6;

/// The live view's refresh cadence: re-materializing the world window is
/// the heavy part of an update, so streamed refreshes ship at most this
/// often (the FIRST refresh — the join frame itself — is never delayed;
/// a pending refresh flushes with the next packet, and vanilla servers
/// always have one in flight). The frame thread re-meshes each shipped
/// window in a few ms — the same work the join frame already paid.
const VIEW_CADENCE: std::time::Duration = std::time::Duration::from_millis(250);

/// THE PING MONITOR'S OWN CADENCE (the vanilla client tick's own
/// period — ClientPacketListener.tick() runs every 50ms, and the
/// `showNetworkCharts()` gate's raised lane sends ONE
/// ServerboundPingRequestPacket per tick the PingDebugMonitor.tick
/// walk keeps). The net worker's loop the tick lane stands in for:
/// the request re-arms at this cadence while the F3+3 chart shows.
const PING_REQUEST_CADENCE: std::time::Duration = std::time::Duration::from_millis(50);

/// THE MONITOR'S OWN CLOCK (the Util.getMillis() walk — the unix
/// millis the sent-time long carries, the echo the RTT difference
/// answers).
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn run_windowed(
    world: &World,
    lut: Option<&TextureLut>,
    width: usize,
    height: usize,
) -> anyhow::Result<()> {
    let mut window = Window::new(
        &format!(
            "mc2rs — Minecraft {} in Rust",
            crate::build_info::MINECRAFT_VERSION
        ),
        width,
        height,
        WindowOptions {
            resize: true,
            ..WindowOptions::default()
        },
    )?;

    let n = world.size_blocks() as f32;
    let mut cam = Camera {
        pos: Vec3::new(n / 2.0 + 8.0, 24.0, n / 2.0 + n * 0.5),
        yaw: 0.9,
        pitch: -0.45,
    };
    let quads = mesh_world(world, lut);
    let mut fb = Framebuf::new(width, height);
    let mut buf: Vec<u32> = vec![0; width * height];
    let mut last_title = Instant::now();
    let mut frames = 0u64;
    let mut fps: f64; // read only after the title-tick's first compute
    let mut t_prev = Instant::now();

    while window.is_open() && !window.is_key_down(Key::Escape) {
        let t_now = Instant::now();
        let dt = t_now.duration_since(t_prev).as_secs_f32().min(0.1);
        t_prev = t_now;

        let keys = window.get_keys();
        let mut fwd = Vec3::ZERO;
        for k in &keys {
            let dir = cam.forward();
            let right = Vec3::new(dir.z, 0.0, -dir.x).normalized();
            match k {
                Key::W => fwd = fwd.add(dir),
                Key::S => fwd = fwd.sub(dir),
                Key::D => fwd = fwd.add(right),
                Key::A => fwd = fwd.sub(right),
                Key::Space => cam.pos.y += MOVE_SPEED * dt,
                Key::LeftShift => cam.pos.y -= MOVE_SPEED * dt,
                Key::Up => cam.pitch = (cam.pitch + LOOK_SPEED * dt).clamp(-1.5, 1.5),
                Key::Down => cam.pitch = (cam.pitch - LOOK_SPEED * dt).clamp(-1.5, 1.5),
                Key::Left => cam.yaw -= LOOK_SPEED * dt,
                Key::Right => cam.yaw += LOOK_SPEED * dt,
                _ => {}
            }
        }
        if fwd.length() > 1e-6 {
            cam.pos = cam.pos.add(fwd.normalized().scale(MOVE_SPEED * dt));
        }

        let t0 = Instant::now();
        fb.clear(SKY_TOP, SKY_BOTTOM);
        let ctx = RenderCtx {
            view: cam.view(),
            proj: Mat4::perspective(
                70.0f32.to_radians(),
                width as f32 / height as f32,
                0.1,
                512.0,
            ),
            fog_color: FOG_COLOR,
            fog_near: n * 0.5,
            fog_far: n * 1.6,
            fire_anim_tick: 0, // the demo orbit's still
        };
        fb.draw_quads(&ctx, &quads);
        let render_ms = t0.elapsed().as_secs_f64() * 1000.0;
        buf = fb.to_argb();
        window.update_with_buffer(&buf, width, height)?;

        frames += 1;
        if last_title.elapsed().as_secs_f64() >= 1.0 {
            fps = frames as f64 / last_title.elapsed().as_secs_f64();
            frames = 0;
            last_title = Instant::now();
            window.set_title(&format!(
                "mc2rs — Minecraft {} in Rust — {:.0} fps (render {:.1} ms)",
                crate::build_info::MINECRAFT_VERSION,
                fps,
                render_ms
            ));
        }
    }
    Ok(())
}

/// The live join worker (off the frame thread): the full vanilla join
/// arc, the milestone shipped as the world screen's first view, then the
/// session KEEPS PUMPING — chunks, teleports and probes stream into the
/// SAME `LiveView` and every refreshed window ships to the frame thread
/// (cadence-limited, see [`VIEW_CADENCE`]). The stop flag ends the loop
/// between packets; dropping the session closes the socket — the
/// vanilla client's disconnect (no ghost client on the server).
fn run_join(
    id: u64,
    host: String,
    port: u16,
    tx: std::sync::mpsc::Sender<(u64, Result<crate::screens::LoginResult, String>)>,
    live_tx: std::sync::mpsc::Sender<
        Result<
            (
                crate::world::World,
                Option<crate::camera::Camera>,
                Option<String>,
                Option<crate::world_view::LiveContainer>,
                Option<(i32, i32)>,
                [(i32, i32); 9],
                crate::world_view::HealthView,
                Vec<crate::world_view::WireMob>,
                Vec<crate::world_view::WireBoat>,
                Vec<crate::world_view::WireArrow>,
                Vec<crate::world_view::WireThrown>,
                Vec<crate::world_view::WireFirework>,
                Vec<crate::world_view::WireVoice>,
                Vec<crate::world_view::WireWorldVoice>,
                Vec<crate::world_view::WireArrowSync>,
                Vec<crate::world_view::WireFireworkSync>,
                Option<crate::world_view::WireSidebar>,
                crate::world_view::WirePlayerList,
                Option<crate::world_view::WireRide>,
                [(i32, i32); crate::world_view::INVENTORY_MENU_SLOTS],
                Vec<(i32, Vec<(i32, i32)>)>,
                i32,
                (i32, i32),
                crate::world_model::HotbarPopFlash,
                [i32; crate::world_view::INVENTORY_MENU_SLOTS],
                i32,
                Vec<i64>,
                Vec<i64>,
                Vec<[i64; 4]>,
                Option<u8>,
                Option<u8>,
                Option<mc_protocol::play::PlayerAbilitiesWord>,
                Vec<crate::world_view::WireGrowthEvent>,
                Vec<crate::world_view::WireInBlockGrowthEvent>,
                Vec<crate::world_view::WireSmashAttackEvent>,
                Vec<crate::world_view::WireKineticHitEvent>,
                Vec<crate::world_view::WireWaxEvent>,
                Vec<crate::world_view::WireGatewaySpawnEvent>,
                Vec<crate::world_view::WireDragonGrowlEvent>,
                Vec<crate::world_view::WireElectricSparkEvent>,
                Vec<crate::world_view::WireSculkChargeEvent>,
                Vec<crate::world_view::WireSculkShriekEvent>,
                Vec<crate::world_view::WireBrushCompleteEvent>,
                Vec<crate::world_view::WireEggCrackEvent>,
                Vec<crate::world_view::WireTrialSpawnEvent>,
                Vec<crate::world_view::WireDetectPlayerEvent>,
                Vec<crate::world_view::WireTrialEjectEvent>,
                Vec<crate::world_view::WireVaultEvent>,
                Vec<crate::world_view::WireTrialOminousEvent>,
                Vec<crate::world_view::WireCobwebEvent>,
                Vec<crate::world_view::WireBreakEvent>,
                Vec<crate::world_view::WireShootSmokeEvent>,
                Vec<crate::world_view::WireWhiteSmokeEvent>,
                Vec<crate::world_view::WireFireworkExplodeEvent>,
                Vec<crate::world_view::WireThrownShatterEvent>,
                Vec<crate::world_view::WireDragonFireballSplashEvent>,
                Vec<crate::world_view::WireWaterEvaporatingEvent>,
                Vec<crate::world_view::WireComposterFillEvent>,
                Vec<crate::world_view::WireSmokeVoiceEvent>,
                Vec<crate::world_view::WireEndPortalFrameFillEvent>,
                Vec<crate::world_view::WireDripstoneDripEvent>,
                Vec<crate::world_view::WireEyeOfEnderShatterEvent>,
                Vec<crate::world_view::WireDragonBlockBreakEvent>,
                Vec<crate::world_view::WireDispenserDispenseEvent>,
                Vec<crate::world_view::WireDispenserFailLaunchEvent>,
                Vec<crate::world_view::WireFireworkShootEvent>,
                Vec<crate::world_view::WireFireExtinguishEvent>,
                Vec<crate::world_view::WireJukeboxEvent>,
                Vec<crate::world_view::WireFixedVoiceEvent>,
                Vec<crate::world_view::WireHostileVoiceEvent>,
                Vec<crate::world_view::WirePitchDrawVoiceEvent>,
                Vec<crate::world_view::WireNeutralVoiceEvent>,
                Vec<crate::world_view::WireWindChargeShootEvent>,
                Vec<crate::world_view::WirePortalTravelEvent>,
                Vec<crate::world_view::WireSplashEvent>,
                Vec<crate::world_view::WireMobSpawnEvent>,
            ),
            String,
        >,
    >,
    clicks: std::sync::mpsc::Receiver<crate::world_view::ContainerCommand>,
    chat_tx: std::sync::mpsc::Sender<String>,
    suggestion_tx: std::sync::mpsc::Sender<mc_protocol::play::CommandSuggestionsReply>,
    commands_tx: std::sync::mpsc::Sender<mc_protocol::play::CommandTree>,
    stats_tx: std::sync::mpsc::Sender<Vec<mc_protocol::play::AwardStatEntry>>,
    run: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    // the REAL protocol number (login tolerates no 0-ping) and the
    // vanilla offline profile for the session name (screens::PLAYER_NAME).
    // The number speaks the GENERATED pack_claim manifest — the only
    // surface that refuses a jar which does not state it (build_info's
    // stamp may legally be -1 "unknown"; the manifest cannot) — and the
    // two generated surfaces are cross-pinned in screens::tests.
    // The live join retains the session past the world-load milestone —
    // the one-shot `connect_and_join_world` would close the stream there.
    match mc_protocol::connect_and_join_live(
        &host,
        port,
        mc_protocol::generated::pack_claim::PROTOCOL_VERSION,
        crate::screens::PLAYER_NAME,
    ) {
        Ok(mc_protocol::LiveJoin::Live {
            snapshot,
            mut session,
        }) => {
            let (entity_id, view_distance, chunks) = (
                snapshot.info.entity_id,
                snapshot.info.view_distance,
                snapshot.chunks.len(),
            );
            // the synced registry's own roster: the entity-type id table
            // the snapshot carries (the chat's type= value walk the App
            // answers from now on) — captured before the snapshot moves
            // into the live view
            let entity_types = snapshot.registry.entity_types.clone();
            // the synced registry's own entity-type TAG table: the tag
            // name -> member NAMES the arrival-order roster resolves
            // (the id the roster never named the honest drop keeps) —
            // the chat's '#'-suggestion arms the App answers from now
            // on; captured before the snapshot moves into the live view
            let entity_type_tags: Vec<(String, Vec<String>)> = snapshot
                .registry
                .entity_type_tags
                .iter()
                .map(|(name, ids)| {
                    (
                        name.clone(),
                        ids.iter()
                            .filter_map(|i| {
                                snapshot.registry.entity_types.get(*i as usize).cloned()
                            })
                            .collect(),
                    )
                })
                .collect();
            // the profile's skin model: the login `textures` metadata the
            // session carried from the login phase — the slim/wide
            // selection the first-person arm renders with (None = classic)
            let slim_arm = session.skin_model.as_deref() == Some("slim");
            // the network world view: the milestone adopts into the LIVE
            // model and the first refresh IS the one-shot snapshot view
            // (same window decisions, same grid, same pose, same biome —
            // pinned by the world_view tests). Materializing happens here
            // off the frame thread; the frame thread only installs results.
            let mut view =
                crate::world_view::LiveView::from_snapshot(snapshot, crate::screens::WORLD_CHUNKS);
            // the sky pipeline's render state: the vanilla extract's
            // dimensionType.skybox() discipline, resolved through the
            // model the snapshot adopted into — the SYNCED registry's own
            // skybox is the server's truth (the wire decode), the codec's
            // optionalFieldOf default when the element states nothing,
            // the BUILT-IN table when the sync carried no dimension
            // table at all
            let skybox = view.model.skybox();
            // the fog pair rides with it: the dimension's STATED distances
            // (the nether's 10/96) or None — the window treatment's domain
            let fog = view.model.fog_distances();
            // the cloud-fog end rides with it: the dimension's STATED
            // cloud fog or None — the bytecode default's domain
            let cloud_fog_end = view.model.cloud_fog_end_distance();
            let first = view.refresh(crate::world_view::runtime_mapper);
            // the mobs' hurt + voice mailboxes ship with this view —
            // the drains empty them (each arm rides exactly one
            // refresh, the mob lane's own tick/audio edge owns the
            // countdown and the playback after the landing)
            view.model.drain_entity_hurts();
            view.model.drain_entity_sounds();
            view.model.drain_world_sounds();
            view.model.drain_arrow_syncs();
            view.model.drain_growth_events();
            view.model.drain_in_block_growth_events();
            view.model.drain_smash_attack_events();
            view.model.drain_kinetic_hit_events();
            view.model.drain_wax_events();
            view.model.drain_gateway_spawn_events();
            view.model.drain_dragon_growl_events();
            view.model.drain_electric_spark_events();
            view.model.drain_sculk_charge_events();
            view.model.drain_sculk_shriek_events();
            view.model.drain_brush_complete_events();
            view.model.drain_egg_crack_events();
            view.model.drain_trial_spawn_events();
            view.model.drain_trial_detect_events();
            view.model.drain_trial_eject_events();
            view.model.drain_vault_events();
            view.model.drain_trial_ominous_events();
            view.model.drain_cobweb_events();
            view.model.drain_break_events();
            view.model.drain_shoot_smoke_events();
            view.model.drain_white_smoke_events();
            view.model.drain_firework_explode_events();
            view.model.drain_thrown_shatter_events();
            view.model.drain_dragon_fireball_splash_events();
            view.model.drain_water_evaporating_events();
            view.model.drain_composter_fill_events();
            view.model.drain_smoke_voice_events();
            view.model.drain_end_portal_frame_fill_events();
            view.model.drain_dripstone_drip_events();
            view.model.drain_eye_of_ender_shatter_events();
            view.model.drain_dragon_block_break_events();
            view.model.drain_dispenser_dispense_events();
            view.model.drain_dispenser_fail_launch_events();
            view.model.drain_firework_shoot_events();
            view.model.drain_fire_extinguish_events();
            view.model.drain_jukebox_events();
            view.model.drain_fixed_voice_events();
            view.model.drain_hostile_voice_events();
            view.model.drain_pitch_draw_voice_events();
            view.model.drain_neutral_voice_events();
            view.model.drain_wind_charge_shoot_events();
            view.model.drain_portal_travel_events();
            view.model.drain_splash_events();
            view.model.drain_mob_spawn_events();
            let spawn_biome = first.biome.clone();
            let shipped = tx.send((
                id,
                Ok(crate::screens::LoginResult::Loaded {
                    username: crate::screens::PLAYER_NAME.to_string(),
                    entity_id,
                    view_distance,
                    chunks,
                    world: first.world,
                    camera: first.camera,
                    spawn_biome,
                    slim_arm,
                    skybox,
                    fog,
                    cloud_fog_end,
                    // the registry's roster rides the milestone beside
                    // the world (the type= walk's own source)
                    entity_types,
                    // the tag table rides beside the roster (the
                    // '#'-suggestion arms' own source)
                    entity_type_tags,
                }),
            ));
            if shipped.is_err() {
                return; // receiver gone at shutdown — the session drops
            }
            // THE LIVE VIEW: the stream keeps feeding the same model —
            // re-sent chunks replace their columns, teleports re-anchor
            // the window and the pose, probes are answered in place
            let mut last_ship = std::time::Instant::now();
            // the use arc's prediction sequence counter (the vanilla
            // startPrediction's own shape: each use/release speaks the
            // next number — the server matches its block-change acks
            // against it)
            let mut use_sequence = 0i32;
            // THE PING MONITOR'S OWN STATE (the vanilla PingDebugMonitor's
            // own lane): the F3+3 flag the frame thread's toggle rides
            // (the command channel the gate speaks), the request clock
            // the 50ms tick cadence arms, and the RTT ring the pong lane
            // logs into (the LocalSampleLogger law — 240 one-column
            // samples, the oldest the full-ring write drops; the
            // snapshot the chart-ordered Vec carries, idx 0 the
            // oldest)
            let mut network_charts = false;
            let mut last_ping_request: Option<std::time::Instant> = None;
            let mut ping_ring: std::collections::VecDeque<i64> =
                std::collections::VecDeque::with_capacity(crate::screens::FPS_CHART_CAPACITY);
            // THE BANDWIDTH MONITOR'S OWN STATE (the vanilla
            // BandwidthDebugMonitor's own lane): the wire-byte
            // accumulation the frames' counter feeds, the tick clock
            // the 50ms cadence arms, and the ring the tick's drain
            // logs into (the LocalSampleLogger law — 240 one-column
            // samples, the oldest the full-ring write drops; the
            // snapshot the chart-ordered Vec carries). The tick the
            // CONNECTION tick's own unconditional lane keeps — NO
            // chart gate the ping request's raised lane wears (the
            // Connection.tick walk's tail the monitor tick answers)
            let mut bw_bytes: u64 = 0;
            let mut last_bw_tick: Option<std::time::Instant> = None;
            let mut bw_ring: std::collections::VecDeque<i64> =
                std::collections::VecDeque::with_capacity(crate::screens::FPS_CHART_CAPACITY);
            // THE DEBUG SUBSCRIBER'S OWN STATE (the vanilla
            // ClientDebugSubscriber's own lane): the F3+2 flag the
            // frame thread's toggle rides (the command channel the
            // requestedSubscriptions walk answers), the last-SENT set
            // the equality gate compares (the ctor's `Set.of()`
            // initial state the charts-off word keeps — the connect
            // speaks NO empty request the vanilla equality swallows),
            // and the tick-sample ring the debug-sample lane logs
            // into (the LocalSampleLogger(4) law — 240 four-dimension
            // rows, the TpsDebugDimensions slots each row carries)
            let mut fps_charts = false;
            let mut subs_sent = false;
            let mut tick_ring: std::collections::VecDeque<[i64; 4]> =
                std::collections::VecDeque::with_capacity(crate::screens::FPS_CHART_CAPACITY);
            loop {
                if !run.load(std::sync::atomic::Ordering::Relaxed) {
                    break; // the App closed the session (quit/cancel)
                }
                // THE CONTAINER COMMANDS: the frame thread's slot clicks
                // and the player's own close echo drain FIRST, so a
                // queued command rides the wire before the next read
                // blocks. The read itself is blocking (a framed stream
                // cannot resync) — a command emitted during a quiet
                // patch waits for the server's next packet, the same
                // honest cadence the view refreshes already ride
                // (vanilla servers always have one in flight).
                for cmd in clicks.try_iter() {
                    let sent = match cmd {
                        crate::world_view::ContainerCommand::Click(c) => {
                            // THE PREDICTION RIDE: the client's believed
                            // post-click state — the changed slot's new
                            // value and the held cursor — speaks the wire
                            // as the HashedStack count pairs (the EMPTY
                            // patch is the (item_id, count) store's own
                            // honest projection; the (0, 0) sentinel is
                            // the wire's own emptiness byte). The server's
                            // corrections ride the container lane back.
                            let input = match c.input {
                                crate::world_view::ContainerInput::Pickup => {
                                    mc_protocol::ContainerInput::Pickup
                                }
                                crate::world_view::ContainerInput::QuickMove => {
                                    mc_protocol::ContainerInput::QuickMove
                                }
                                crate::world_view::ContainerInput::Swap => {
                                    mc_protocol::ContainerInput::Swap
                                }
                                crate::world_view::ContainerInput::Clone => {
                                    mc_protocol::ContainerInput::Clone
                                }
                                crate::world_view::ContainerInput::Throw => {
                                    mc_protocol::ContainerInput::Throw
                                }
                                crate::world_view::ContainerInput::QuickCraft => {
                                    mc_protocol::ContainerInput::QuickCraft
                                }
                                crate::world_view::ContainerInput::PickupAll => {
                                    mc_protocol::ContainerInput::PickupAll
                                }
                            };
                            session.click_container(&mc_protocol::ContainerClick {
                                container_id: c.window_id,
                                state_id: c.state_id,
                                slot: c.slot,
                                button: c.button,
                                input,
                                changed_slots: c
                                    .changed
                                    .iter()
                                    .map(|(s, (id, cnt))| {
                                        (
                                            *s,
                                            if *cnt > 0 {
                                                mc_protocol::HashedStack::item(*id, *cnt)
                                            } else {
                                                mc_protocol::HashedStack::Empty
                                            },
                                        )
                                    })
                                    .collect(),
                                carried: if c.carried.1 > 0 {
                                    mc_protocol::HashedStack::item(c.carried.0, c.carried.1)
                                } else {
                                    mc_protocol::HashedStack::Empty
                                },
                            })
                        }
                        crate::world_view::ContainerCommand::Close { window_id } => {
                            session.close_container(window_id)
                        }
                        crate::world_view::ContainerCommand::SelectHotbar { selection } => {
                            // THE LOCAL SELECTION PREDICTION: the vanilla
                            // keyPress moves its own Inventory.selected
                            // immediately — the store's selection moves
                            // HERE (the hand follows through the store's
                            // own projection) and the serverbound echo
                            // tells the server (the dump's short-shaped
                            // slot; the authoritative Set Held Slot still
                            // lands through its gate)
                            view.model.select_hotbar(selection as usize);
                            session.set_carried_item(selection)
                        }
                        crate::world_view::ContainerCommand::CreativeSetSlot { slot, item } => {
                            // THE CREATIVE SLOT'S OWN STORE HALF + THE
                            // WIRE (the vanilla handleCreativeModeItemAdd
                            // walk — the setItem the client-authoritative
                            // inventory wears FIRST, the
                            // ServerboundSetCreativeModeSlotPacket the
                            // echo rides after; the server's own creative
                            // handler the verdict accepts, the next sync
                            // the same rows re-speaks)
                            view.model.set_window_slot(slot, item);
                            session.set_creative_mode_slot(slot, item.1, item.0)
                        }
                        crate::world_view::ContainerCommand::CreativeDrop { item } => {
                            // THE DROP'S OWN WIRE (the vanilla
                            // handleCreativeModeItemDrop walk — the -1
                            // slotNum the ServerboundSetCreativeModeSlotPacket
                            // ctor's iconst_m1 speaks, the stack the DROPPED
                            // count carries). The store-half NOTHING (the
                            // client's own belief the Q walk already served —
                            // the local entity the aimed throw spawns, the
                            // slot the take's own mutation wears; the server
                            // its own entity from the word spawns, the
                            // inventory's truth the companion CreativeSetSlot
                            // words carry)
                            session.set_creative_mode_slot(-1, item.1, item.0)
                        }
                        crate::world_view::ContainerCommand::PlayerCommand { action, data } => {
                            // THE FALL-FLYING START'S OWN WIRE (the
                            // LocalPlayer.aiStep pcs 679-694 walk — the
                            // packet the glide-start chord's success
                            // sends, the client's own entity id the
                            // ctor reads, the zero data VarInt the
                            // ctor keeps). THE RIDE-JUMP'S OWN WORD
                            // (the sendRidingJump walk the release
                            // edge speaks — the START_RIDING_JUMP
                            // ordinal the charge's data VarInt rides)
                            if let Some(id) = view.model.own_entity_id() {
                                session.player_command(id, action, data)
                            } else {
                                Ok(())
                            }
                        }
                        crate::world_view::ContainerCommand::SelectBundleItem {
                            slot_id,
                            selected_item_index,
                        } => {
                            // THE BUNDLE SELECTION's wire half (the vanilla
                            // toggleSelectedBundleItem's own echo — the
                            // local set the App's walk already spoke, the
                            // packet the tail sends): the hovered slot's
                            // MENU id and the selection the wrap landed,
                            // the two VarInts the record's write speaks.
                            session.select_bundle_item(slot_id, selected_item_index)
                        }
                        crate::world_view::ContainerCommand::SetBeacon { primary, secondary } => {
                            // THE BEACON EFFECTS' OWN WIRE (the vanilla
                            // BeaconConfirmButton.onPress walk — the Set
                            // Beacon packet the confirm speaks BEFORE the
                            // closeContainer tail, the Optional pair the
                            // client's selection carries — the Some the
                            // raw MobEffect id wears, the None the empty
                            // selection keeps)
                            session.set_beacon(primary, secondary)
                        }
                        crate::world_view::ContainerCommand::SelectTrade { item } => {
                            // THE TRADE'S OWN SELECT WIRE (the vanilla
                            // MerchantScreen.postButtonClick walk — the
                            // Select Trade packet the pressed row's offer
                            // INDEX the VarInt lane carries, the
                            // setSelectionHint/tryMoveItems pair the
                            // client-local halves the screen's own press
                            // banks, the packet the send tail speaks —
                            // the prediction-free lane the server's own
                            // slot echo answers)
                            session.select_trade(item)
                        }
                        crate::world_view::ContainerCommand::PickBlock { pos, include_data } => {
                            // THE PICK's wire half (the vanilla
                            // gameMode.handlePickItemFromBlock walk): the
                            // packet send ALONE — NO local prediction the
                            // vanilla never predicts, the inventory law
                            // server-side (the findSlotMatchingItem scan,
                            // the pickSlot swap, the Set Held Slot echo +
                            // broadcastChanges the ALWAYS tail speaks).
                            // The verdict rides the clientbound echo back
                            // through its gate — the store the server's
                            // to move.
                            session.pick_item_from_block(pos, include_data)
                        }
                        crate::world_view::ContainerCommand::UseItem { yaw, pitch, hand } => {
                            // THE USE ARC's wire echo (the vanilla
                            // gameMode.useItem's own shape): the hand
                            // ordinal the use wore (the MAIN 0, the OFF
                            // 1 — the packet's own field), the prediction
                            // sequence counter (each prediction speaks
                            // the next number — the startPrediction
                            // shape), the camera's angles in the vanilla
                            // degrees
                            use_sequence += 1;
                            session.use_item(hand, use_sequence, yaw, pitch)
                        }
                        crate::world_view::ContainerCommand::UseItemOn {
                            hand,
                            pos,
                            face,
                            cursor,
                            inside,
                        } => {
                            // THE BLOCK HALF's wire echo (the vanilla
                            // gameMode.useItemOn's own shape): the hand
                            // ordinal the useOn ctx wore (the MAIN 0, the
                            // OFF 1 — the for-each-hand walk's own field),
                            // the clip's hit through the
                            // writeBlockHitResult law, the same monotonic
                            // prediction counter the use/release spoke
                            use_sequence += 1;
                            session.use_item_on(
                                hand,
                                pos,
                                face,
                                cursor,
                                inside,
                                false,
                                use_sequence,
                            )
                        }
                        crate::world_view::ContainerCommand::ReleaseUse => {
                            // the release's own echo: the RELEASE_USE_ITEM
                            // action at BlockPos.ZERO / Direction.DOWN —
                            // the same counter the use spoke
                            use_sequence += 1;
                            session.release_use_item(use_sequence)
                        }
                        crate::world_view::ContainerCommand::MovePosRot {
                            x,
                            y,
                            z,
                            yaw,
                            pitch,
                            on_ground,
                            horizontal_collision,
                        } => {
                            // THE MOVEMENT WIRE (the body's sendPosition
                            // dispatch): the position AND the rotation
                            // this tick named
                            session.move_player_pos_rot(
                                x,
                                y,
                                z,
                                yaw,
                                pitch,
                                on_ground,
                                horizontal_collision,
                            )
                        }
                        crate::world_view::ContainerCommand::MovePos {
                            x,
                            y,
                            z,
                            on_ground,
                            horizontal_collision,
                        } => session.move_player_pos(x, y, z, on_ground, horizontal_collision),
                        crate::world_view::ContainerCommand::MoveRot {
                            yaw,
                            pitch,
                            on_ground,
                            horizontal_collision,
                        } => session.move_player_rot(yaw, pitch, on_ground, horizontal_collision),
                        crate::world_view::ContainerCommand::MoveStatus {
                            on_ground,
                            horizontal_collision,
                        } => session.move_player_status_only(on_ground, horizontal_collision),
                        crate::world_view::ContainerCommand::SwapOffhand => {
                            // THE OFFHAND SWAP (the vanilla handleKeybinds's
                            // keySwapOffhand echo): the store's slots the SAME
                            // prediction the selection lane speaks (the worker
                            // moves its own store — the hand follows through the
                            // store's own projection), the packet the 3-arg
                            // ctor's sequence-0 walk rides (the SWAP_ITEM_WITH_
                            // OFFHAND action at BlockPos.ZERO / Direction.DOWN)
                            view.model.swap_offhand();
                            session.swap_offhand()
                        }
                        crate::world_view::ContainerCommand::RenameItem { name } => {
                            // THE ANVIL'S RENAME WORD (the vanilla
                            // onNameChanged's echo): the packet the UTF
                            // string rides (the generated id table's
                            // SB_RENAME_ITEM = 48 the varint wears) —
                            // the store-half speaks NOTHING (the
                            // server's own recompute the result seat
                            // answers, the slot echo the wholesale
                            // replace re-banks)
                            session.rename_item(&name)
                        }
                        crate::world_view::ContainerCommand::DropKey { whole_stack } => {
                            // THE WORLD Q-DROP (the vanilla handleKeybinds's
                            // keyDrop echo — the LocalPlayer.drop's send): the
                            // 3-arg ctor's packet the sequence-0 walk rides
                            // (the DROP_ITEM / DROP_ALL_ITEMS action the
                            // wholeStack boolean keys, BlockPos.ZERO /
                            // Direction.DOWN) — the monotonic counter the dig
                            // arc's startPrediction keeps the drop never rides,
                            // the belief's own take the frame thread's
                            // prediction spoke (the store's slot echo the
                            // wholesale replace answers)
                            session.player_action(if whole_stack { 3 } else { 4 }, (0, 0, 0), 0, 0)
                        }
                        crate::world_view::ContainerCommand::Stab => {
                            // THE STAB (the vanilla startAttack's piercing
                            // branch echo): the PIERCING_WEAPON stack's left
                            // press the packet ALONE wires (no store
                            // mutation — the stab speaks no slot change, the
                            // server's own sim the damage answers)
                            session.stab()
                        }
                        crate::world_view::ContainerCommand::DigAction { action, pos, face } => {
                            // THE DIG ARC's wire echo (the vanilla gameMode's
                            // destroy half): the same monotonic prediction
                            // counter the use arc speaks
                            use_sequence += 1;
                            session.player_action(action, pos, face, use_sequence)
                        }
                        crate::world_view::ContainerCommand::Swing => session.swing(0),
                        crate::world_view::ContainerCommand::Attack { entity_id } => {
                            // THE WIRE BODY'S OWN ATTACK (the vanilla
                            // gameMode.attack's send — the 26.2's
                            // dedicated Attack packet the record's ONE
                            // VarInt carries; the server's own id the
                            // wire lane keeps)
                            session.attack(entity_id)
                        }
                        crate::world_view::ContainerCommand::Interact {
                            entity_id,
                            cursor,
                            shift,
                        } => {
                            // THE WIRE BODY'S OWN INTERACT (the vanilla
                            // gameMode.interact's send — the flat
                            // record the composite order carries: the
                            // VarInt id, the VarInt hand the MAIN
                            // ordinal speaks, the LpVec3 cursor, the
                            // Bool shift)
                            session.interact(entity_id, 0, cursor, shift)
                        }
                        crate::world_view::ContainerCommand::Respawn => {
                            // the death screen's own wire: the Client
                            // Command's PERFORM_RESPAWN action 0
                            session.client_command(0)
                        }
                        crate::world_view::ContainerCommand::RequestStats => {
                            // the stats screen's own wire: the Client
                            // Command's REQUEST_STATS action 1 (the
                            // server the award-stats broadcast answers —
                            // the decode the follow-up round serves)
                            session.client_command(1)
                        }
                        crate::world_view::ContainerCommand::PlayerInput {
                            forward,
                            backward,
                            left,
                            right,
                            jump,
                            shift,
                            sprint,
                        } => {
                            // THE INPUT WIRE (the vanilla LocalPlayer.tick's
                            // own echo): the seven booleans' record the ONE
                            // byte rides — the riding lanes read it
                            // server-side (the boat's steering, the shift's
                            // dismount ask)
                            session.player_input(mc_protocol::InputFlags {
                                forward,
                                backward,
                                left,
                                right,
                                jump,
                                shift,
                                sprint,
                            })
                        }
                        crate::world_view::ContainerCommand::PaddleBoat { left, right } => {
                            // THE PADDLE WIRE (the vanilla AbstractBoat.tick's
                            // own send): the two booleans the controlBoat law
                            // derived — the generated-id-35 packet, the
                            // server stores them into the boat's entity data
                            session.paddle_boat(left, right)
                        }
                        crate::world_view::ContainerCommand::PlayerAbilities { flying } => {
                            // THE ABILITIES WIRE (the vanilla
                            // LocalPlayer.onUpdateAbilities's own echo): the
                            // flying state the changed tick banks — the ONE
                            // byte the write's `ior 2` law keeps
                            session.player_abilities(flying)
                        }
                        crate::world_view::ContainerCommand::ChangeGameMode { mode_id } => {
                            // THE GAME-MODE WIRE (the vanilla
                            // GameModeSwitcherScreen.switchToHoveredGameMode's
                            // own send — the F4 apply's serverbound half):
                            // the GameType id the VarInt codec carries, the
                            // mode the SERVER's belief owns (no local
                            // prediction the walk keeps)
                            session.change_game_mode(mode_id)
                        }
                        crate::world_view::ContainerCommand::MenuButton {
                            window_id,
                            button_id,
                        } => {
                            // THE MENU BUTTON'S OWN WIRE (the vanilla
                            // MultiPlayerGameMode.handleInventoryButtonClick's
                            // own echo — the enchant table's option row the
                            // spell click speaks): the two VarInts the
                            // packet rides, the server's own clickMenuButton
                            // the verdict answers — NO local prediction the
                            // press never mints (the xp/lapis/transmute the
                            // server's own walk banks, the corrections the
                            // container lane re-bank)
                            session.click_container_button(window_id, button_id)
                        }
                        crate::world_view::ContainerCommand::NetworkCharts(on) => {
                            // THE NETWORK CHARTS' OWN GATE (the vanilla
                            // ClientPacketListener.tick's
                            // showNetworkCharts() lane): no packet rides
                            // HERE — the flag arms the monitor the loop's
                            // own cadence speaks (the ping request the
                            // raised lane sends at the vanilla tick pace;
                            // the lower disarms it)
                            network_charts = on;
                            if !on {
                                last_ping_request = None;
                            }
                            Ok(())
                        }
                        crate::world_view::ContainerCommand::FpsCharts(on) => {
                            // THE FPS CHARTS' OWN GATE (the vanilla
                            // ClientDebugSubscriber.tick's
                            // showFpsCharts() lane): no packet rides
                            // HERE — the flag arms the subscription the
                            // loop's own equality gate speaks (the
                            // request the set's change sends; the
                            // charts-off set the lowered flag answers)
                            fps_charts = on;
                            Ok(())
                        }
                        crate::world_view::ContainerCommand::SendChat { message } => {
                            // THE CHAT SEND (the vanilla
                            // ClientPacketListener.sendChat's own wire —
                            // the ServerboundChatPacket the unsigned
                            // session's walk speaks: the wall-clock
                            // millis the Instant.toEpochMilli lane
                            // carries, the zero salt / absent signature
                            // / empty last-seen the no-signed-session
                            // lane honestly rides). The server's own
                            // echo comes back through the pump's Player
                            // Chat arm — the display queue never sees
                            // the LOCAL copy.
                            session.send_chat(&message, now_millis())
                        }
                        crate::world_view::ContainerCommand::SendChatCommand { command } => {
                            // THE COMMAND SEND (the vanilla sendCommand's
                            // own wire — the 26.2 packet ONE bare utf,
                            // the signed-era fields dropped; the slash
                            // the submit's substring walk already
                            // stripped). The server's answer rides the
                            // system/player chat lanes back.
                            session.send_chat_command(&command)
                        }
                        crate::world_view::ContainerCommand::RequestCommandSuggestions {
                            id,
                            command,
                        } => {
                            // THE SUGGESTION REQUEST SEND (the vanilla
                            // ClientSuggestionProvider.customSuggestion's
                            // own wire — the ServerboundCommandSuggestionPacket
                            // the '/'-typing lane sends on every edit:
                            // the transaction id the pending gate
                            // remembers, the FULL input the leading '/'
                            // rides). The reply rides the
                            // CommandSuggestions event back through the
                            // pump into the suggestion channel.
                            session.send_command_suggestion(id, &command)
                        }
                    };
                    if let Err(e) = sent {
                        // a send failure is a transport error: a framed
                        // stream cannot resync — report and end (the
                        // pump's own error path)
                        let _ = live_tx.send(Err(format!("container send: {e:#}")));
                        return;
                    }
                }
                // THE DEBUG SUBSCRIBER'S OWN TICK (the vanilla
                // ClientDebugSubscriber.tick's equality gate — the
                // requested set the showFpsCharts flag answers, the
                // request ONLY the set's change sends: {DEDICATED_
                // SERVER_TICK_TIME} the raised lane speaks, the empty
                // set the lowered one)
                if fps_charts != subs_sent {
                    let sent = session.send_debug_subscription(fps_charts);
                    if let Err(e) = sent {
                        let _ = live_tx.send(Err(format!("debug subscription send: {e:#}")));
                        return;
                    }
                    subs_sent = fps_charts;
                }
                // THE PING MONITOR'S OWN TICK (the vanilla
                // ClientPacketListener.tick's showNetworkCharts gate —
                // the raised lane sends ONE ServerboundPingRequestPacket
                // per client tick the PingDebugMonitor.tick walk keeps:
                // the sent-time long the Util.getMillis() instant
                // carries, the echo the RTT sample answers). The loop's
                // own cadence the tick lane stands in for; a quiet
                // server's blocking read the request waits behind (the
                // honest silence the wire keeps)
                if network_charts
                    && last_ping_request.map_or(true, |t| t.elapsed() >= PING_REQUEST_CADENCE)
                {
                    let sent = session.send_ping_request(now_millis());
                    if let Err(e) = sent {
                        let _ = live_tx.send(Err(format!("ping request send: {e:#}")));
                        return;
                    }
                    last_ping_request = Some(std::time::Instant::now());
                }
                match session.pump() {
                    Ok(mc_protocol::PlayEvent::Disconnected { reason }) => {
                        // the server ended the session: report it (the App
                        // drops the report when it already left the world)
                        let _ = live_tx.send(Err(reason));
                        break;
                    }
                    Ok(event) => {
                        // THE BANDWIDTH MONITOR'S OWN DRAIN (the vanilla
                        // Connection.tick's unconditional walk — the
                        // frames' wire-byte counter the monitor's
                        // getAndAdd accumulates, the tick's getAndSet(0)
                        // the sample speaks; the drain EVERY event the
                        // loop's own wake keeps, the tick the 50ms
                        // cadence gates)
                        bw_bytes += session.take_received_bytes();
                        let bw_changed =
                            if last_bw_tick.map_or(true, |t| t.elapsed() >= PING_REQUEST_CADENCE) {
                                let sample = bw_bytes.min(i64::MAX as u64) as i64;
                                if bw_ring.len() >= crate::screens::FPS_CHART_CAPACITY {
                                    bw_ring.pop_front();
                                }
                                bw_ring.push_back(sample);
                                bw_bytes = 0;
                                last_bw_tick = Some(std::time::Instant::now());
                                true
                            } else {
                                false
                            };
                        // THE PONG'S OWN LOG (the PingDebugMonitor
                        // .onPongReceived's own walk — `Util.getMillis() -
                        // packet.time()` the difference the
                        // LocalSampleLogger.logSample stores: the RTT
                        // millis the chart's columns speak; the ring the
                        // LocalSampleLogger law keeps — 240 samples, the
                        // oldest the full-ring write drops)
                        let ping_changed = if let mc_protocol::PlayEvent::PongResponse(t) = &event {
                            let rtt = now_millis() - t;
                            if ping_ring.len() >= crate::screens::FPS_CHART_CAPACITY {
                                ping_ring.pop_front();
                            }
                            ping_ring.push_back(rtt);
                            true
                        } else {
                            false
                        };
                        // THE DEBUG SAMPLE'S OWN LOG (the vanilla
                        // DebugScreenOverlay.logRemoteSample's own walk —
                        // the ClientboundDebugSamplePacket the
                        // RemoteSampleLogger.useSample broadcast rides,
                        // the remoteSupportingLoggers map the TICK_TIME
                        // type's own logger answers: the FOUR
                        // TpsDebugDimensions slots the logFullSample
                        // row carries — the off-width sample the
                        // honest skip keeps, the 4-dim logger's own
                        // shape the wire's one type speaks)
                        let tick_changed = if let mc_protocol::PlayEvent::DebugSample(ds) = &event {
                            if ds.sample.len() == 4 {
                                if tick_ring.len() >= crate::screens::FPS_CHART_CAPACITY {
                                    tick_ring.pop_front();
                                }
                                tick_ring.push_back([
                                    ds.sample[0],
                                    ds.sample[1],
                                    ds.sample[2],
                                    ds.sample[3],
                                ]);
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        // THE CHAT WIRE'S OWN INTERCEPT (the vanilla
                        // handleSystemChat/handlePlayerChat's own lane —
                        // the display queue the addMessage walk answers:
                        // the SYSTEM line the component flattened speaks,
                        // the PLAYER line the bound decoration's format
                        // walk fills — the en_us table the
                        // `chat.type.text` `<%s> %s` law carries. The
                        // lines ride the DEDICATED channel — the chat
                        // promptness the view cadence never gates).
                        match &event {
                            mc_protocol::PlayEvent::SystemChat(m) => {
                                let _ = chat_tx.send(m.content.clone());
                            }
                            mc_protocol::PlayEvent::PlayerChat(m) => {
                                let _ = chat_tx.send(crate::screens::format_player_chat_line(m));
                            }
                            mc_protocol::PlayEvent::DisguisedChat(m) => {
                                // THE DISGUISED WALK (the /say, /me and
                                // the plugin broadcasts' own lane — the
                                // same decoration fill the player chat
                                // answers, the server's own bound the
                                // sources name)
                                let _ = chat_tx.send(crate::screens::format_decoration_line(
                                    &m.chat_key,
                                    &m.parameters,
                                    &m.sender_name,
                                    m.target_name.as_deref(),
                                    &m.content,
                                ));
                            }
                            mc_protocol::PlayEvent::CommandSuggestions(m) => {
                                // THE SUGGESTION REPLY'S OWN LANE (the
                                // vanilla ClientPacketListener
                                // .handleCommandSuggestions's walk — the
                                // completeCustomSuggestions completion the
                                // pending id the consumer's gate answers:
                                // the stale replies the dropped lane keeps,
                                // the fresh list the chat screen renders)
                                let _ = suggestion_tx.send(m.clone());
                            }
                            mc_protocol::PlayEvent::Commands(m) => {
                                // THE COMMANDS TREE'S OWN LANE (the vanilla
                                // handleCommands walk — the Brigadier graph
                                // the local dispatcher wears, the chat
                                // screen's LOCAL suggestions the literals
                                // answer). The re-send the replace walk
                                // answers (a /reload the server's own tree
                                // re-syncs).
                                let _ = commands_tx.send(m.clone());
                            }
                            mc_protocol::PlayEvent::AwardStats(entries) => {
                                // THE AWARD STATS' OWN LANE (the vanilla
                                // handleAwardStats walk — the REQUEST_STATS
                                // reply's decoded entries the stats merge
                                // consumes: the SET law the counter's own
                                // fields speak, the frame thread's drain
                                // the merge rides)
                                let _ = stats_tx.send(entries.clone());
                            }
                            _ => {}
                        }
                        // THE CORRECTION'S OWN INSTANT SHIP the same
                        // gate wears: the applied SetSlot/SetContent
                        // word the cadence never waits for (the
                        // 469 census stateid_469.txt the 26.2 bytes
                        // speak — the handleContainerSetSlot/
                        // handleContainerContent walk the packet's
                        // own arrival the menu's setItem/
                        // initializeContents serves; the GUI's
                        // believed (id, state_id) pair the same
                        // frame re-keys, the wire folds' next click
                        // the corrected revision echoes). The word
                        // rides BEFORE the apply — the apply the event
                        // consumes, the verdict the pre-read speaks.
                        let correction_word = crate::world_view::container_correction_word(&event);
                        let applied = view.apply(event);
                        if applied || ping_changed || bw_changed || tick_changed {
                            // THE SHIP GATE (the cadence the world
                            // updates ride — a logged ping or bandwidth
                            // sample ALONE paces its refresh too, the
                            // charts' columns stream while the world
                            // sleeps; the snapshots ride EVERY ship, the
                            // beliefs the newest one keeps)
                            if applied && correction_word || last_ship.elapsed() >= VIEW_CADENCE {
                                let ping_snapshot: Vec<i64> = ping_ring.iter().copied().collect();
                                let bw_snapshot: Vec<i64> = bw_ring.iter().copied().collect();
                                let tick_snapshot: Vec<[i64; 4]> =
                                    tick_ring.iter().copied().collect();
                                let upd = view.refresh(crate::world_view::runtime_mapper);
                                // the mobs' hurt + voice mailboxes ship with
                                // this view — the drains empty them (each
                                // arm rides exactly one refresh, the mob
                                // lane's own tick/audio edge owns the
                                // countdown and the playback after the
                                // landing; a fresh packet re-arms)
                                view.model.drain_entity_hurts();
                                view.model.drain_entity_sounds();
                                view.model.drain_world_sounds();
                                view.model.drain_arrow_syncs();
                                view.model.drain_growth_events();
                                view.model.drain_in_block_growth_events();
                                view.model.drain_smash_attack_events();
                                view.model.drain_kinetic_hit_events();
                                view.model.drain_wax_events();
                                view.model.drain_gateway_spawn_events();
                                view.model.drain_dragon_growl_events();
                                view.model.drain_electric_spark_events();
                                view.model.drain_sculk_charge_events();
                                view.model.drain_sculk_shriek_events();
                                view.model.drain_brush_complete_events();
                                view.model.drain_egg_crack_events();
                                view.model.drain_trial_spawn_events();
                                view.model.drain_trial_detect_events();
                                view.model.drain_trial_eject_events();
                                view.model.drain_vault_events();
                                view.model.drain_trial_ominous_events();
                                view.model.drain_cobweb_events();
                                view.model.drain_break_events();
                                view.model.drain_shoot_smoke_events();
                                view.model.drain_white_smoke_events();
                                view.model.drain_firework_explode_events();
                                view.model.drain_thrown_shatter_events();
                                view.model.drain_dragon_fireball_splash_events();
                                view.model.drain_water_evaporating_events();
                                view.model.drain_composter_fill_events();
                                view.model.drain_smoke_voice_events();
                                view.model.drain_end_portal_frame_fill_events();
                                view.model.drain_dripstone_drip_events();
                                view.model.drain_eye_of_ender_shatter_events();
                                view.model.drain_dragon_block_break_events();
                                view.model.drain_dispenser_dispense_events();
                                view.model.drain_dispenser_fail_launch_events();
                                view.model.drain_firework_shoot_events();
                                view.model.drain_fire_extinguish_events();
                                view.model.drain_jukebox_events();
                                view.model.drain_fixed_voice_events();
                                view.model.drain_hostile_voice_events();
                                view.model.drain_pitch_draw_voice_events();
                                view.model.drain_neutral_voice_events();
                                view.model.drain_wind_charge_shoot_events();
                                view.model.drain_portal_travel_events();
                                view.model.drain_splash_events();
                                view.model.drain_mob_spawn_events();
                                if live_tx
                                    .send(Ok((
                                        upd.world,
                                        upd.camera,
                                        upd.biome,
                                        // the live window rides every shipped
                                        // refresh — the chest's slots stream to
                                        // the screen exactly like the terrain
                                        upd.container,
                                        // the held stack rides too — the
                                        // first-person hand follows the store's
                                        // selected hotbar slot exactly like the
                                        // chest follows the container
                                        upd.held,
                                        // the HUD's whole row rides with it —
                                        // the hotbar's icons and counts are the
                                        // store's projection, not the screen's
                                        upd.hotbar,
                                        // the vitals ride with the row — the
                                        // hearts follow the store exactly like
                                        // the hotbar's icons do
                                        upd.health,
                                        // the wire's own population rides with
                                        // the vitals — the mobs the server
                                        // spawned stream to the mob lane
                                        upd.mobs,
                                        // the hulls ride with the population —
                                        // the boats the server spawned stream to
                                        // the boat lane
                                        upd.boats,
                                        // the shots ride with the population —
                                        // the arrows the server spawned stream to
                                        // the net-arrow lane (the spawns, the
                                        // despawns — the sim the client's own
                                        // tick owns between them)
                                        upd.arrows,
                                        // the thrown shots ride with the population —
                                        // the snowballs and eggs the server spawned
                                        // stream to the net-thrown lane (the spawns,
                                        // the despawns — the arc the client's own
                                        // tick owns between them)
                                        upd.thrown,
                                        // the rockets ride with the population —
                                        // the firework entities the server spawned
                                        // stream to the net-rocket lane (the sim
                                        // the client's own tick owns between the
                                        // server's corrections)
                                        upd.fireworks,
                                        // the mobs' voices ride with the
                                        // population — the sounds the server
                                        // played stream to the voice lane
                                        upd.voices,
                                        // the world's own voices ride with
                                        // them — the GLOBAL sounds the server
                                        // played at a world spot stream to
                                        // the positioned lane
                                        upd.world_voices,
                                        // the arrows' sync words ride with the
                                        // voices — the Entity Position Sync
                                        // corrections stream to the net-arrow
                                        // lane's re-pose law (each word rides
                                        // exactly one shipped refresh)
                                        upd.arrow_syncs,
                                        // the rockets' sync words ride beside
                                        // them — the same Entity Position Sync
                                        // walk the sim rockets re-pose at (each
                                        // word rides exactly one shipped
                                        // refresh)
                                        upd.firework_syncs,
                                        // the scoreboard's belief rides with
                                        // them — the sidebar the wire trio
                                        // keeps streams to the HUD's lane
                                        upd.sidebar,
                                        // the tab's belief rides with them —
                                        // the listed rows the player-info
                                        // store keeps stream to the TAB
                                        // overlay's lane
                                        upd.player_list,
                                        // the ride's anchor rides with them —
                                        // the carried position the vehicle's
                                        // own snapshot keeps streams to the
                                        // body's ride lane
                                        upd.ride,
                                        // the player's OWN store rides with
                                        // them — the inventory screen's live
                                        // lane follows the window-0 store
                                        // exactly like the chest's slots do
                                        upd.inventory_slots,
                                        // and the store's own bundle rows —
                                        // the scroll lane's feeder the patches
                                        // carry
                                        upd.inventory_bundles,
                                        // the store's revision + the GUI
                                        // cursor — the click lane's own echo
                                        // inputs the packets speak
                                        upd.inventory_state_id,
                                        upd.inventory_carried,
                                        // the pop-time lane's own words ride
                                        // with them — the packet-time
                                        // verdicts the single-slot sync
                                        // speaks (the HUD's fresh-pick cue
                                        // the App's own timer decays)
                                        upd.inventory_pop_flash,
                                        // the store's own potion kinds ride with
                                        // them — the tooltip lanes' bank the
                                        // patch's POTION_CONTENTS feeds (the
                                        // menu id the seat the remap wears)
                                        upd.inventory_potion_kinds,
                                        // the cursor's own kind rides beside
                                        // them — the carriedItem the patch
                                        // the carried render's bank feeds
                                        // (the 344 round the same lane wears)
                                        upd.inventory_carried_potion_kind,
                                        // the ping chart's own snapshot rides
                                        // with them — the RTT ring the net
                                        // worker's pong lane logs (idx 0 the
                                        // oldest, the chart's columns the
                                        // newest belief re-draws)
                                        ping_snapshot,
                                        // and the bandwidth chart's own — the
                                        // bytes-per-tick ring the monitor's
                                        // drain logs (the log-scale bars the
                                        // wire's own traffic speaks)
                                        bw_snapshot,
                                        // and the TPS chart's own — the
                                        // four-dimension tick-sample ring the
                                        // debug-sample lane logs (the stacked
                                        // bars the wire's own tick speaks)
                                        tick_snapshot,
                                        // and the GAME-MODE ECHO'S OWN WORD —
                                        // the banked CHANGE_GAME_MODEL id the
                                        // game-event arm keeps (the server's
                                        // own answer the frame thread's
                                        // installer banks; None until the
                                        // echo speaks)
                                        upd.mode_word,
                                        // the PERMISSION ECHO'S OWN WORD —
                                        // the banked entity-event 24..28
                                        // level the model keeps (the
                                        // server's op/deop turn the
                                        // frame thread's installer banks;
                                        // None until the wire speaks)
                                        upd.permission_word,
                                        upd.abilities_word,
                                        // the growth effect's arms ride with
                                        // them — the bone-meal words the
                                        // server's use broadcast stream to
                                        // the particle lane (the burst the
                                        // render's own law folds, each arm
                                        // rides exactly one shipped refresh)
                                        upd.growth_events,
                                        // the in-block growth effect's arms
                                        // ride with them — the 2011/2012
                                        // words the server's own pollinator
                                        // and egg-lay broadcast stream to the
                                        // particle lane (the shape read + the
                                        // in-block burst the render's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.in_block_growth_events,
                                        // the smash-attack effect's arms ride
                                        // beside them — the 2013 words the
                                        // server's own mace broadcasts stream
                                        // to the smash lane (the state gate +
                                        // the dust-pillar burst the render's
                                        // own law folds, each arm rides
                                        // exactly one shipped refresh)
                                        upd.smash_attack_events,
                                        // the kinetic-hit arms ride beside
                                        // them — the byte-2 words the
                                        // server's own stab contacts
                                        // broadcast stream to the hit lane
                                        // (the throttle + the held-weapon
                                        // gate + the local hit voice the
                                        // render's own law folds, each arm
                                        // rides exactly one shipped refresh)
                                        upd.kinetic_hit_events,
                                        // the wax trio's arms ride beside
                                        // them — the 3003/3004/3005 words
                                        // the server's own honeycomb and
                                        // axe broadcast stream to the wax
                                        // lane (the faces burst + the
                                        // 3003 voice the render's own law
                                        // folds, each arm rides exactly
                                        // one shipped refresh)
                                        upd.wax_events,
                                        // the gateway-spawn effect's arms
                                        // ride beside them — the 3000
                                        // words the server's own dragon
                                        // fight broadcasts stream to the
                                        // gateway lane (the emitter seed +
                                        // the 10.0-volume voice the
                                        // render's own law folds, each arm
                                        // rides exactly one shipped
                                        // refresh)
                                        upd.gateway_spawn_events,
                                        // the ender-dragon growl effect's
                                        // arms ride beside them — the 3001
                                        // words the plugins/older servers
                                        // broadcast stream to the growl
                                        // lane (the ONE 64.0-volume voice
                                        // the render's own law folds, each
                                        // arm rides exactly one shipped
                                        // refresh)
                                        upd.dragon_growl_events,
                                        // the electric-spark effect's arms
                                        // ride beside them — the 3002
                                        // words the server's own lightning
                                        // broadcasts stream to the spark
                                        // lane (the axis/faces branch split
                                        // the data word arms, the glow
                                        // sprite the pair shares, each arm
                                        // rides exactly one shipped
                                        // refresh)
                                        upd.electric_spark_events,
                                        // the sculk-charge effect's arms ride
                                        // with them — the 3006 words the
                                        // server's own spreader broadcasts
                                        // stream to the sculk lane (the pop
                                        // arm the count <= 0 words ride, the
                                        // full-block verdict the state read
                                        // banks, each arm rides exactly one
                                        // shipped refresh)
                                        upd.sculk_charge_events,
                                        // the sculk-shriek effect's arms ride
                                        // with them — the 3007 words the
                                        // server's own shrieker broadcasts
                                        // stream to the shriek lane (the
                                        // ten-delayed ring the case body
                                        // speaks, the waterlogged verdict the
                                        // voice gate banks, each arm rides
                                        // exactly one shipped refresh)
                                        upd.sculk_shriek_events,
                                        // the brush-complete effect's arms
                                        // ride with them — the 3008 words
                                        // the server's own brush completion
                                        // broadcasts stream to the brush
                                        // lane (the completed voice the
                                        // brushable verdict arms, the
                                        // destroy burst the both-branches
                                        // walk speaks, each arm rides
                                        // exactly one shipped refresh)
                                        upd.brush_complete_events,
                                        // the egg-crack effect's arms ride
                                        // with them — the 3009 words the
                                        // server's own sniffer egg
                                        // placement broadcasts stream to
                                        // the crack lane (the six-face
                                        // burst the faces walk speaks,
                                        // each arm rides exactly one
                                        // shipped refresh)
                                        upd.egg_crack_events,
                                        // the trial-spawner spawn's arms ride
                                        // with them — the 3011 words the
                                        // server's own trial spawners
                                        // broadcast stream to the burst lane
                                        // (the forty-particle walk the
                                        // spawner's own mob spawn speaks,
                                        // each arm rides exactly one
                                        // shipped refresh)
                                        upd.trial_spawn_events,
                                        // the trial-spawner detect-player's
                                        // arms ride with them — the 3013
                                        // words the server's own detectors
                                        // broadcast stream to the snowfall
                                        // lane (the `30 + min(amount, 10) *
                                        // 5` walk the detected player count
                                        // arms, each arm rides exactly one
                                        // shipped refresh)
                                        upd.trial_detect_events,
                                        // the trial-spawner eject family's
                                        // arms ride with them — the 3014/3017
                                        // words the server's own spawner
                                        // ejects + vaults broadcast stream to
                                        // the eject lane (the forty-particle
                                        // walk the `addEjectItemParticles`
                                        // tail speaks, each arm rides exactly
                                        // one shipped refresh)
                                        upd.trial_eject_events,
                                        // the vault lane (the cage bursts the
                                        // `emitActivation/DeactivationParticles`
                                        // walks wear — the 3015/3016 words
                                        // ride exactly one shipped refresh)
                                        upd.vault_events,
                                        // the ominous-activate lane (the
                                        // volume-gated voice + the snowfall +
                                        // the become-ominous burst the case
                                        // body's own order wears — the 3020
                                        // words ride exactly one shipped
                                        // refresh)
                                        upd.trial_ominous_events,
                                        upd.cobweb_events,
                                        // the block-break effect's arms ride
                                        // with them — the 2001 words the
                                        // server's own digs broadcast stream
                                        // to the break lane (the voice + the
                                        // debris burst the render's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.break_events,
                                        // the shoot-smoke effect's arms ride
                                        // with them — the 2000 words the
                                        // server's own dispenser broadcasts
                                        // stream to the smoke lane (the
                                        // ten-puff walk the render's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.shoot_smoke_events,
                                        // the white-smoke effect's arms ride
                                        // beside the smoke's — the 2010 words
                                        // the server's own crafter broadcast
                                        // stream to the white lane (the
                                        // ten-puff walk the render's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.white_smoke_events,
                                        // the firework-explosion's arms ride
                                        // beside the white's — the byte-17
                                        // words the server's own rocket
                                        // broadcasts stream to the firework
                                        // lane (the poof burst the render's
                                        // own law folds, each arm rides
                                        // exactly one shipped refresh)
                                        upd.firework_explode_events,
                                        // the thrown-shatter's arms ride
                                        // beside the firework's — the
                                        // byte-3 words the server's own
                                        // thrown hits broadcast stream to
                                        // the discard lane (the crack burst
                                        // the render's own law folds, each
                                        // arm rides exactly one shipped
                                        // refresh)
                                        upd.thrown_shatter_events,
                                        // the dragon-fireball splash's arms ride
                                        // beside the white's — the 2006 words
                                        // the server's own fireball broadcast
                                        // stream to the dragon lane (the
                                        // 200-puff pool walk the render's own
                                        // law folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.dragon_fireball_splash_events,
                                        // the water-evaporating effect's arms
                                        // ride beside the dragon's — the 2009
                                        // words the server's own wet sponge
                                        // broadcasts stream to the steam lane
                                        // (the eight-puff cloud walk the
                                        // render's own law folds, each arm
                                        // rides exactly one shipped refresh)
                                        upd.water_evaporating_events,
                                        // the composter-fill arms ride beside
                                        // the water's — the 1500 words the
                                        // server's own composter broadcasts
                                        // stream to the fill lane (the voice
                                        // + ten-puff walk the render's own
                                        // law folds, each arm rides exactly
                                        // one shipped refresh)
                                        upd.composter_fill_events,
                                        // the pitched-smoke band's arms ride
                                        // beside the water's — the 1501/1502
                                        // words the server's own lava and
                                        // torch broadcasts stream to the
                                        // smoke lane (the voice + puffs walk
                                        // the render's own law folds, each
                                        // arm rides exactly one shipped
                                        // refresh)
                                        upd.smoke_voice_events,
                                        // the end-portal-frame fill's arms
                                        // ride beside the pitched smoke's —
                                        // the 1503 words the server's own
                                        // ender-eye placements stream to the
                                        // fill lane (the fixed voice + the
                                        // sixteen-puff walk the render's own
                                        // law folds, each arm rides exactly
                                        // one shipped refresh)
                                        upd.end_portal_frame_fill_events,
                                        // the dripstone-drip's arms ride beside
                                        // the frame fill's — the 1504 words
                                        // the server's own fluid-transfer walks
                                        // stream to the drip lane (the hang
                                        // drop's spawn walk the render's own
                                        // law folds, each arm rides exactly
                                        // one shipped refresh)
                                        upd.dripstone_drip_events,
                                        // the eye-of-ender shatter's arms ride
                                        // beside the water's — the 2003 words
                                        // the server's own ender signal
                                        // broadcasts stream to the shatter lane
                                        // (the shard loop + portal ring walk the
                                        // render's own law folds, each arm
                                        // rides exactly one shipped refresh)
                                        upd.eye_of_ender_shatter_events,
                                        upd.dragon_block_break_events,
                                        // the dispenser-dispense voice's arms
                                        // ride beside the dragon's — the 1000
                                        // words the server's own dispenser
                                        // broadcasts stream to the sound lane
                                        // (the click voice the render lane's own
                                        // law folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.dispenser_dispense_events,
                                        // the dispenser band's pitched pair's
                                        // arms ride beside the dispenser
                                        // dispense's — the 1001/1002 words the
                                        // server's own fail branches and
                                        // projectile launches stream to the
                                        // sound lane (the raised 1.2-pitch
                                        // voices the render lane's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.dispenser_fail_launch_events,
                                        // the firework-shoot's arms ride
                                        // beside the dispenser pair's — the
                                        // 1004 words the server's own
                                        // firework-rocket dispense streams to
                                        // the sound lane (the raised 1.2-pitch
                                        // voice the render lane's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.firework_shoot_events,
                                        // the fire-extinguish voice's arms
                                        // ride beside them — the 1009 words
                                        // the server's own fire broadcasts
                                        // stream to the extinguish lane (the
                                        // data-picked pitched voice the
                                        // render's own law folds, each arm
                                        // rides exactly one shipped refresh)
                                        upd.fire_extinguish_events,
                                        // the jukebox pair's arms ride beside
                                        // them — the 1010/1011 words the
                                        // server's own jukeboxes broadcast
                                        // stream to the record lane (the
                                        // tracked record's start/stop + the
                                        // now-playing line the render's own
                                        // law folds, each arm rides exactly
                                        // one shipped refresh)
                                        upd.jukebox_events,
                                        // the fixed-voice shelf's arms ride
                                        // beside the dispenser's — the
                                        // 1033/1034/1035/1049/1050 words the
                                        // server's own chorus flowers, brewing
                                        // stand and crafter broadcast stream to
                                        // the sound lane (the five fixed
                                        // 1.0/1.0 voices the render lane's own
                                        // law folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.fixed_voice_events,
                                        upd.hostile_voice_events,
                                        // the one-draw pitch shelf's arms ride
                                        // beside the hostile's — the
                                        // 1029/1030/1031/1039/1042/1043/1044/
                                        // 1045/1046/1047/1052 words the
                                        // server's own anvils, phantom,
                                        // grindstone, lectern, smithing
                                        // tables, cauldrons and falling
                                        // blocks broadcast stream to the
                                        // sound lane (the eleven gentle-pitch
                                        // voices the render lane's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.pitch_draw_voice_events,
                                        // the neutral-voice shelf's arm rides
                                        // beside the gentle band's — the 1025
                                        // word the server's own bats broadcast
                                        // streams to the sound lane (the
                                        // wingbeat whisper the render lane's
                                        // own law folds, each arm rides
                                        // exactly one shipped refresh)
                                        upd.neutral_voice_events,
                                        // the wind-charge-shoot lane's arm
                                        // rides beside the neutral shelf's —
                                        // the 1051 word the server's own
                                        // dispensers broadcast streams to the
                                        // sound lane (the fdiv-pitched throw
                                        // voice the render lane's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.wind_charge_shoot_events,
                                        // the portal-travel lane's arm rides
                                        // beside the wind-charge's — the 1032
                                        // word the server's own teleports
                                        // broadcast streams to the sound lane
                                        // (the local ambience the render
                                        // lane's own law folds, each arm
                                        // rides exactly one shipped refresh)
                                        upd.portal_travel_events,
                                        // the splash-potion effect's arms ride
                                        // with them — the 2002/2007 words the
                                        // server's own potion impacts broadcast
                                        // stream to the splash lane (the shard
                                        // burst + the spell ring + the glass
                                        // voice the render's own law folds, each
                                        // arm rides exactly one shipped refresh)
                                        upd.splash_events,
                                        // the spawn cloud's arms ride beside
                                        // the splash's — the 2004 words the
                                        // spawner's own broadcast streams to
                                        // the spawn lane (the twenty SMOKE +
                                        // FLAME pairs the render's own law
                                        // folds, each arm rides exactly one
                                        // shipped refresh)
                                        upd.mob_spawn_events,
                                    )))
                                    .is_err()
                                {
                                    break; // receiver gone at shutdown
                                }
                                last_ship = std::time::Instant::now();
                            }
                        }
                    }
                    Err(e) => {
                        // a transport or decode error kills the stream (a
                        // framed stream cannot resync) — report and end
                        let _ = live_tx.send(Err(format!("{e:#}")));
                        break;
                    }
                }
            }
        }
        Ok(mc_protocol::LiveJoin::Disconnected { reason }) => {
            let _ = tx.send((id, Ok(crate::screens::LoginResult::Disconnected { reason })));
        }
        Err(e) => {
            let _ = tx.send((id, Err(format!("{e:#}"))));
        }
    }
}

/// Windowed GUI application: boot chain -> title -> menus, all driven by
/// generated data (official fonts, sprites, language, splashes).
/// `held_item` seeds the OFFLINE held stack (the `--held-item` model id's
/// own route into the interaction domain — the hand renders the stack and
/// the press lanes speak it; the offline singleplayer's own behavior).
pub fn run_gui_app(
    seed: u64,
    width: usize,
    height: usize,
    held_item: Option<&str>,
    offhand_item: Option<&str>,
    save_chat_drafts: bool,
) -> anyhow::Result<()> {
    use crate::gui::GuiAssets;
    use crate::screens::App;

    let mut window = Window::new(
        &format!(
            "mc2rs — Minecraft {} (generated GUI)",
            crate::build_info::MINECRAFT_VERSION
        ),
        width,
        height,
        WindowOptions {
            resize: true,
            ..WindowOptions::default()
        },
    )?;
    let mut app = App::new(seed);
    // THE HOTBAR MANAGER'S OWN GAME DIR (javap the HotbarManager ctor pc
    // 17-22 the 26.2 walk — `Path.resolve("hotbar.nbt")` the optionsFile
    // field keeps; the vanilla default game dir the client's own cwd
    // names, the options.txt row the same dir shares): the save chord's
    // `HotbarManager.save()` pc 199 walk writes it, the get(i) once-flag's
    // lazy `load()` walk reads it — the headless boot the None keeps.
    app.hotbar_options_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("hotbar.nbt"),
    );
    // THE STORES' OWN GAME DIR (the dev-68 round — the same vanilla
    // default-game-dir law the hotbar file wears: the cwd the
    // `containers.nbt` names, the chest's stocked grid the RESTART
    // OUTLIVES — the lazy load the first open rides, the flush/spill
    // banks the write serve; the headless boot the None keeps)
    app.container_stores_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("containers.nbt"),
    );
    // THE WORLD EDITS' OWN GAME DIR (the same vanilla default-game-dir
    // law the hotbar + containers files wear: the cwd the
    // `world_edits.nbt` names, the session's dig/place journal the
    // RESTART OUTLIVES)
    app.offline_world_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("world_edits.nbt"),
    );
    // THE OPTIONS FILE'S OWN GAME DIR (the same vanilla default-game-dir
    // law the hotbar + containers + world-edits files wear: the cwd the
    // `options.txt` names, the three stores the RESTART OUTLIVES — the
    // load the boot answers (the Minecraft.<init> moment the menus
    // precede), the Done chord the save rides)
    app.options_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("options.txt"),
    );
    // THE DEBUG PROFILE FILE'S OWN GAME DIR (the same vanilla
    // default-game-dir law the options.txt row wears — the sibling
    // `debug-profile.json` the cwd names, the debug entries' tri-state
    // statuses the RESTART OUTLIVES: the pill touches + the chords'
    // toggleStatus walks the flip moment writes, the fresh boot the
    // statuses map wears; the headless boot the None keeps)
    app.debug_profile_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("debug-profile.json"),
    );
    // THE SERVER LIST FILE'S OWN GAME DIR (javap `ServerList` the 26.2
    // walk — the `servers.dat` the cwd names, the ctor's `load()` the
    // Minecraft.<init> moment the boot answers [the file's truth the
    // rows wear, the missing file the seed keeps], the `save()` the
    // every-mutation law the add/edit/remove rides; the headless boot
    // the None keeps)
    app.servers_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("servers.dat"),
    );
    app.servers_file_load_once();
    app.options_file_load();
    // THE STATS FILE'S OWN GAME DIR (the vanilla world stats law —
    // the `stats/<player>.json` the cwd's stats/ folder names, the
    // PLAYER_NAME the file seat wears, the counter's journal the
    // RESTART OUTLIVES: the boot the file's truth wears [the load
    // BEFORE the tick lanes bank], the Save and Quit the file
    // rewrites; the headless boot the None the determinism keeps —
    // the goldens' own boots the lane never spends)
    app.stats_file = Some(
        std::env::current_dir()
            .unwrap_or_default()
            .join("stats")
            .join(format!("{}.json", crate::screens::PLAYER_NAME)),
    );
    app.stats_file_load_once();
    app.offline_held_updated(held_item);
    app.offline_offhand_updated(offhand_item);
    // THE SAVE-DRAFTS OPTION'S OWN SEED (the --no-save-chat-drafts flag
    // the vanilla OptionInstance's OFF arm wears — the ESC close the
    // discardDraft walk the INTENTIONAL verdict speaks, the INTERRUPTED
    // close the option never gates)
    app.chat_save_drafts = save_chat_drafts;
    // menu music: decode the real official .ogg tracks (fetched by mc2rs-gen
    // through the asset index), feed the scheduler real lengths and play the
    // schedule through the best output backend (rodio when built with
    // `--features audio` and a device exists; deterministic silence otherwise)
    let mut music = crate::audio::MenuMusic::start(&mut app);
    // THE ROOT THE WALK ANSWERS (the jar_runtime_root law — the bare
    // literal the package-dir cwd the GUI app's sprites never wore)
    let mut assets = GuiAssets::open(crate::avatar::jar_runtime_root(std::path::Path::new(
        "assets-cache/jar",
    )));
    let mut fb = Framebuf::new(width, height);
    let mut buf: Vec<u32> = vec![0; width * height];
    // server-list pings run on detached worker threads (blocking status
    // requests, vanilla-style async pinger); finished results come back
    // through this channel and are applied at the top of each frame
    let (net_tx, net_rx) =
        std::sync::mpsc::channel::<(u64, Result<crate::screens::PingInfo, String>)>();
    // the live chat lines: ONE shared channel the per-join workers clone
    // the sender of (the system/player chat lines the pump intercept
    // carries — the frame thread's drain lands each line into the App's
    // display queue, the same addMessage walk the local messages ride)
    let (chat_tx, chat_rx) = std::sync::mpsc::channel::<String>();
    // the command suggestion replies: ONE shared channel the per-join
    // workers clone the sender of (the pump's CommandSuggestions arm —
    // the frame thread's drain lands each reply into the App's pending
    // gate, the stale ids the gate drops)
    let (suggestion_tx, suggestion_rx) =
        std::sync::mpsc::channel::<mc_protocol::play::CommandSuggestionsReply>();
    // the commands tree: ONE shared channel the per-join workers clone
    // the sender of (the pump's Commands arm — the login-time Brigadier
    // graph the frame thread's drain hands the App's local suggestion
    // lane, the re-send the replace walk answers)
    let (commands_tx, commands_rx) = std::sync::mpsc::channel::<mc_protocol::play::CommandTree>();
    // THE AWARD STATS' OWN LANE: ONE shared channel the per-join workers
    // clone the sender of (the pump's AwardStats arm — the REQUEST_STATS
    // reply's decoded entries the frame thread's drain hands the App's
    // merge, the SET law the counter's own fields speak)
    let (stats_tx, stats_rx) = std::sync::mpsc::channel::<Vec<mc_protocol::play::AwardStatEntry>>();
    let mut net_seen = 0usize; // cursor into the append-only request log
    let mut was_left_down = false; // the attack edge detector (vanilla left-click = swing)
                                   // THE MOUSE HANDLER'S OWN LAST-CLICK (the `MouseHandler.onButton`
                                   // walk's own memory — the consumed press the `LastClick(now, screen)`
                                   // record stores, the `lastClickButton` the button byte keeps): the
                                   // NEXT press's doubled verdict the 250ms window + the SAME screen +
                                   // the SAME button the triple compare answers. Only the SCREENS'
                                   // presses the record speaks (the in-world press the vanilla walk's
                                   // own grabMouse branch answers — the Screen.mouseClicked lane never
                                   // runs there).
    let mut last_press: Option<(std::time::Instant, crate::screens::ScreenKind, i32)> = None;
    let mut was_right_down = false; // the right press's edge detector (the split-stack lane)
    let mut was_middle_down = false; // the middle press's edge detector (the pick lane)
                                     // THE GAMEPLAY LANES' OWN KEYBOARD EDGES (the keyboard-rebound
                                     // attack/use the keys' own rising/falling edges track — the
                                     // minifb no-edge-API law the mouse trackers keep)
    let mut attack_key_was_down = false;
    let mut use_key_was_down = false;
    // THE TOGGLE KEYMAPPINGS' OWN EFFECTIVE STATES (the per-frame
    // law's word the lanes wear — the press-to-latch the
    // ToggleKeyMapping's own isDown keeps, the pass-through the
    // option's off keeps)
    let mut toggle_attack_eff = false;
    let mut toggle_use_eff = false;
    let mut toggle_sneak_eff = false;
    let mut toggle_sprint_eff = false;
    // THE FIRST-PERSON BODY's per-frame state: the previous raw mouse
    // position (the delta look's own stream — None = re-arm without a
    // turn) and the world-screen edge detector (the cursor hides
    // in-world like the vanilla pointer-lock, shows on every menu)
    let mut prev_mouse: Option<(f32, f32)> = None;
    let mut was_in_world = false;
    // THE FIXED CLOCK's own state (vanilla `Minecraft.runTick`): the
    // wall time accrues between frames, spends in whole 50ms game ticks
    // (the 10-tick catch-up cap), the remainder carries AND rides the
    // frame's render as the partial tick the interpolation folds read
    let mut tick_acc_ms = 0.0f64;
    let mut t_clock = std::time::Instant::now();
    // THE FRAME-TIME SAMPLE'S OWN CLOCK (the vanilla runTick's
    // logFrameDuration ride — the inter-frame delta the previous
    // frame's close keeps, the nanosecond duration the LocalSampleLogger
    // ring appends, the FPS chart's own column data)
    let mut prev_frame_instant: Option<std::time::Instant> = None;
    // THE FRAME'S OWN SECONDS (the same delta the log_frame_duration
    // ride computes — the keyboard look lane's dt the rate scales; the
    // first frame the zero wears, the None re-arm the log keeps)
    let mut frame_dt_secs = 0.0f32;
    // THE F3 MODIFIER'S OWN DOWN STATE (the KeyboardHandler.keyPress's
    // release lane — the bare release the overlay toggle answers, the
    // chord-spent release the usedDebugKeyAsModifier flag swallows;
    // minifb has no key event, the edge the down-state pair tracks)
    let mut f3_was_down = false;
    // offline-mode joins ride the same architecture: the "join" button
    // records the request, a detached worker runs the live join (login +
    // configuration + the play state pumped to the world-load milestone,
    // then the session keeps pumping), the outcome lands on the outcome
    // screen — a Loaded result carries REAL world facts from the network
    // and the LIVE VIEW channel keeps refreshing them while the session
    // lives (chunks stream in, teleports re-anchor the view)
    let (login_tx, login_rx) =
        std::sync::mpsc::channel::<(u64, Result<crate::screens::LoginResult, String>)>();
    let mut login_seen = 0usize; // cursor into the append-only request log
    let (live_tx, live_rx) = std::sync::mpsc::channel::<
        Result<
            (
                crate::world::World,
                Option<crate::camera::Camera>,
                Option<String>,
                Option<crate::world_view::LiveContainer>,
                Option<(i32, i32)>,
                [(i32, i32); 9],
                crate::world_view::HealthView,
                Vec<crate::world_view::WireMob>,
                Vec<crate::world_view::WireBoat>,
                Vec<crate::world_view::WireArrow>,
                Vec<crate::world_view::WireThrown>,
                Vec<crate::world_view::WireFirework>,
                Vec<crate::world_view::WireVoice>,
                Vec<crate::world_view::WireWorldVoice>,
                Vec<crate::world_view::WireArrowSync>,
                Vec<crate::world_view::WireFireworkSync>,
                Option<crate::world_view::WireSidebar>,
                crate::world_view::WirePlayerList,
                Option<crate::world_view::WireRide>,
                [(i32, i32); crate::world_view::INVENTORY_MENU_SLOTS],
                Vec<(i32, Vec<(i32, i32)>)>,
                i32,
                (i32, i32),
                crate::world_model::HotbarPopFlash,
                [i32; crate::world_view::INVENTORY_MENU_SLOTS],
                i32,
                Vec<i64>,
                Vec<i64>,
                Vec<[i64; 4]>,
                Option<u8>,
                Option<u8>,
                Option<mc_protocol::play::PlayerAbilitiesWord>,
                Vec<crate::world_view::WireGrowthEvent>,
                Vec<crate::world_view::WireInBlockGrowthEvent>,
                Vec<crate::world_view::WireSmashAttackEvent>,
                Vec<crate::world_view::WireKineticHitEvent>,
                Vec<crate::world_view::WireWaxEvent>,
                Vec<crate::world_view::WireGatewaySpawnEvent>,
                Vec<crate::world_view::WireDragonGrowlEvent>,
                Vec<crate::world_view::WireElectricSparkEvent>,
                Vec<crate::world_view::WireSculkChargeEvent>,
                Vec<crate::world_view::WireSculkShriekEvent>,
                Vec<crate::world_view::WireBrushCompleteEvent>,
                Vec<crate::world_view::WireEggCrackEvent>,
                Vec<crate::world_view::WireTrialSpawnEvent>,
                Vec<crate::world_view::WireDetectPlayerEvent>,
                Vec<crate::world_view::WireTrialEjectEvent>,
                Vec<crate::world_view::WireVaultEvent>,
                Vec<crate::world_view::WireTrialOminousEvent>,
                Vec<crate::world_view::WireCobwebEvent>,
                Vec<crate::world_view::WireBreakEvent>,
                Vec<crate::world_view::WireShootSmokeEvent>,
                Vec<crate::world_view::WireWhiteSmokeEvent>,
                Vec<crate::world_view::WireFireworkExplodeEvent>,
                Vec<crate::world_view::WireThrownShatterEvent>,
                Vec<crate::world_view::WireDragonFireballSplashEvent>,
                Vec<crate::world_view::WireWaterEvaporatingEvent>,
                Vec<crate::world_view::WireComposterFillEvent>,
                Vec<crate::world_view::WireSmokeVoiceEvent>,
                Vec<crate::world_view::WireEndPortalFrameFillEvent>,
                Vec<crate::world_view::WireDripstoneDripEvent>,
                Vec<crate::world_view::WireEyeOfEnderShatterEvent>,
                Vec<crate::world_view::WireDragonBlockBreakEvent>,
                Vec<crate::world_view::WireDispenserDispenseEvent>,
                Vec<crate::world_view::WireDispenserFailLaunchEvent>,
                Vec<crate::world_view::WireFireworkShootEvent>,
                Vec<crate::world_view::WireFireExtinguishEvent>,
                Vec<crate::world_view::WireJukeboxEvent>,
                Vec<crate::world_view::WireFixedVoiceEvent>,
                Vec<crate::world_view::WireHostileVoiceEvent>,
                Vec<crate::world_view::WirePitchDrawVoiceEvent>,
                Vec<crate::world_view::WireNeutralVoiceEvent>,
                Vec<crate::world_view::WireWindChargeShootEvent>,
                Vec<crate::world_view::WirePortalTravelEvent>,
                Vec<crate::world_view::WireSplashEvent>,
                Vec<crate::world_view::WireMobSpawnEvent>,
            ),
            String,
        >,
    >();

    // THE CHAT CHAR SINK (the minifb input callback's own lane — the
    // set_input_callback trait the per-char push feeds, the shared
    // queue the frame walk drains; minifb has no polling char API,
    // the Rc<RefCell> hand-off the callback's own ownership keeps)
    let chat_chars: std::rc::Rc<std::cell::RefCell<Vec<char>>> = Default::default();
    struct ChatCharSink(std::rc::Rc<std::cell::RefCell<Vec<char>>>);
    impl minifb::InputCallback for ChatCharSink {
        fn add_char(&mut self, uni_char: u32) {
            if let Some(c) = char::from_u32(uni_char) {
                self.0.borrow_mut().push(c);
            }
        }
    }
    window.set_input_callback(Box::new(ChatCharSink(chat_chars.clone())));

    // THE STOP'S OWN READ (the vanilla run loop's `while (this.running)`
    // law — the Title screen's quit button the flag arms, the loop the
    // negation's own guard wears, the window's close the exit speaks)
    let boot_instant = std::time::Instant::now();
    while window.is_open() && !app.stopping {
        // THE FRAME-TIME SAMPLE (the vanilla runTick's own ride — the
        // inter-frame delta the LocalSampleLogger ring keeps, one
        // sample per frame the chart's columns speak; the first
        // frame the None re-arm skips)
        let t_frame = std::time::Instant::now();
        if let Some(prev) = prev_frame_instant {
            frame_dt_secs = (t_frame - prev).as_secs_f32();
            app.log_frame_duration((t_frame - prev).as_nanos() as i64);
        }
        prev_frame_instant = Some(t_frame);
        // THE FOCUS-LOSS'S OWN PER-FRAME CALL (the vanilla renderFrame's
        // pauseIfInactive lane — the window's is_active the focus read
        // speaks, the millis the boot instant the elapsed wears, the
        // 500ms grace the App's own law answers)
        app.on_window_focus(
            window.is_active(),
            (t_frame - boot_instant).as_millis() as u64,
        );
        // THE CHAT CHAR DRAIN (the ChatScreen's own typing lane — the
        // chars the open screen's EditBox answers, the closed screen
        // the on_chat_char gate keeps silent)
        for c in chat_chars.borrow_mut().drain(..) {
            // THE DEBUG OPTIONS' OWN SEARCH CHARS (the charTyped lane
            // the focused search box answers — the open screen the
            // responder's updateSearch rebuild serves)
            if app.screen == crate::screens::ScreenKind::DebugOptions {
                app.on_debug_options_char(c);
            }
            // THE DIRECT CONNECTION'S OWN CHARS (the charTyped lane the
            // focused address box answers — the open form the
            // EditBox's own field serves, the other screens the gate
            // never passes)
            else if app.screen == crate::screens::ScreenKind::DirectConnect {
                app.on_direct_char(c);
            }
            // THE ADD SERVER FORM'S OWN CHARS (the charTyped lane the
            // focused field answers — the name/address pair the
            // internal gates route, the other screens the gate never
            // passes)
            else if app.screen == crate::screens::ScreenKind::EditServer {
                app.on_editserver_char(c);
            }
            // THE ANVIL'S OWN CHARS (the charTyped lane the focused
            // name box answers — the open screen the rename walk
            // serves, the other screens the gate never passes)
            else if app.screen == crate::screens::ScreenKind::Anvil {
                app.on_anvil_char(c);
            }
            // THE CREATIVE SEARCH'S OWN CHARS (the charTyped lane the
            // focused search box answers — the open chat the drain's
            // arm keeps, the closed chat + the picker's search
            // seat the EditBox arm serves, the other screens the gate
            // never passes)
            else if !app.chat_open {
                app.on_creative_char(c);
            } else {
                app.on_chat_char(c);
            }
        }
        // THE KEY BINDS' OWN REBIND WALK (the KeyBindsScreen.keyPressed
        // law — the selectedKey the gate answers FIRST: the pressed
        // key the table's own scan the bind wears, the ESCAPE the
        // UNKNOWN clear the isEscape arm speaks — see
        // [`App::kb_capture`], the consumed key the screen's own
        // Escape dispatch never rides; the MOUSE bind the
        // mouseClicked walk serves — the follow-up round's own lane
        // the record names)
        let mut rebind_consumed = false;
        if app.screen == crate::screens::ScreenKind::KeyBinds && app.kb_selected.is_some() {
            let mut pressed: Option<minifb::Key> = None;
            for (k, _) in crate::options_file::key_binds::KEYBOARD_NAMES {
                if *k != Key::Escape && window.is_key_pressed(*k, minifb::KeyRepeat::No) {
                    pressed = Some(*k);
                    break;
                }
            }
            if pressed.is_none() && window.is_key_pressed(Key::Escape, minifb::KeyRepeat::No) {
                pressed = Some(Key::Escape); // the UNKNOWN clear the isEscape arm speaks
            }
            rebind_consumed = app.kb_capture(pressed);
        }
        if window.is_key_pressed(Key::Escape, minifb::KeyRepeat::No) && !rebind_consumed {
            // THE ESCAPE'S OWN ROUTE (the ChatScreen.keyPressed law —
            // the open chat the on_chat_escape walk answers: the
            // untouched restored draft the FIRST ESC clears (the
            // isDraft arm's setValue("") — the screen the open keeps),
            // the edited/fresh input the close_chat walk answers, the
            // draft bank the removed()'s save lane carries; the world
            // the pause lane keeps)
            if app.chat_open {
                app.on_chat_escape();
            } else {
                app.on_escape();
            }
        }
        // THE GUI LANES' OWN KEYBOARD READ (the bind law the lanes
        // wear — the Keyboard bind the key's rising edge answers, the
        // Mouse bind the GUI cursor lane the press never is: the
        // follow-up round's own lane the verdict banks)
        let bind_key_pressed = |bind: Option<crate::options_file::key_binds::Bind>| -> bool {
            match bind {
                Some(crate::options_file::key_binds::Bind::Keyboard(k)) => {
                    window.is_key_pressed(k, minifb::KeyRepeat::No)
                }
                _ => false,
            }
        };
        // THE E KEY'S OWN LANE (the vanilla keyPress's key.inventory
        // toggle): the world screen opens the survival inventory, the
        // inventory screen closes it back — the App's own death gate
        // keeps the DeathScreen modal. The open chat the vanilla
        // Screen's own key-consumption law keeps silent (the
        // ChatScreen the world keys never reads). THE STORE'S OWN KEY
        // the lane reads (the 186 law the movement lanes wear — the
        // `keyMappings[INVENTORY].isDown()` the binding answers, the
        // rebind the store writes, the None the never-pressed the
        // unbound law keeps)
        if !app.chat_open
            && bind_key_pressed(app.key_binds[crate::options_file::key_binds::INVENTORY])
        {
            app.on_inventory_key();
        }
        // THE PICKER'S SEARCH BACKSPACE (the EditBox's own keyPressed
        // arm — the search seat the pop answers, the other screens the
        // gate never passes; the debug options' own box the same lane
        // serves — the internal gates the two seats the screen state
        // alone keeps)
        // THE CARET'S OWN CTRL SEAT (the vanilla Screen.hasControlDown
        // query the ctrl branch the key-lane wears — the word arms the
        // pair the plain arms the non-ctrl keys keep)
        let ctrl_down = window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl);
        if !app.chat_open && window.is_key_pressed(Key::Backspace, minifb::KeyRepeat::No) {
            if ctrl_down {
                // THE CARET'S OWN CTRL WORD (the EditBox keyPressed's
                // 259 arm the `Screen.hasControlDown()` branch the
                // `deleteWords(-1)` walk serves — the whole word the
                // backward bound removes, the internal gates the
                // screen state alone keep; the SEARCH BOXES' own pair
                // the same branch the tail word answers — the
                // end-seat model the plain pop's ctrl siblings wear)
                app.on_creative_ctrl_words(false);
                app.on_debug_options_ctrl_words(false);
                app.on_direct_ctrl_words(false);
                app.on_editserver_ctrl_words(false);
                // THE ANVIL'S OWN CTRL WORD (the 259 arm the same
                // branch the rename box answers — the word the
                // backward bound removes, the internal gate the
                // screen state alone keeps, the chat sibling the
                // same law wears)
                app.on_anvil_ctrl_words(false);
            } else {
                // THE SEARCH BOXES' OWN BACKSPACE (the EditBox's own
                // keyPressed arm the same lane serves — the two boxes
                // the internal gates the screen state alone keep)
                app.on_creative_backspace();
                app.on_debug_options_backspace();
                // THE DIRECT CONNECTION'S OWN BACKSPACE (the EditBox's own
                // keyPressed arm the same lane serves — the form's box the
                // internal gates the screen state alone keeps)
                app.on_direct_backspace();
                // THE ADD SERVER FORM'S OWN BACKSPACE (the EditBox's own
                // keyPressed arm the same lane serves — the form's pair the
                // internal gates the screen state alone keeps)
                app.on_editserver_backspace();
                // THE ANVIL'S OWN BACKSPACE (the EditBox's own keyPressed
                // arm the same lane serves — the name box the screen
                // state alone keeps)
                app.on_anvil_backspace();
            }
        }
        // THE ANVIL FIELD'S OWN CARET RIDE (the EditBox keyPressed's
        // 262/263 arms the focused name box the seat answers — the
        // hasControlDown branch the ctrl hop the word bounds wears,
        // the hasShiftDown ride the two-arg law the selection opens,
        // the plain walk the moveCursorBy ±1 serves, the stale screens
        // the gate never passes)
        if !app.chat_open && app.screen == crate::screens::ScreenKind::Anvil {
            let anvil_shift =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            // THE SELECTION'S OWN ALL (the 65 arm the hasControlDown
            // branch the selectAll walk serves — the whole value the
            // range answers, the entry-forms' own lane the same law
            // wears)
            if ctrl_down && window.is_key_pressed(Key::A, minifb::KeyRepeat::No) {
                app.on_anvil_select_all();
            }
            // THE ANVIL FIELD'S OWN CLIPBOARD CHORD (the EditBox
            // keyPressed's 67/86/88 arms the hasControlDown branch the
            // copy/paste/cut walks serve — the whole value the copy law
            // banks [the live range the copied word never narrows], the
            // empty store the paste guard never passes, the wipe the
            // cut answers, the f3 chords' own debug store the same bank
            // wears)
            if ctrl_down && window.is_key_pressed(Key::C, minifb::KeyRepeat::No) {
                app.on_anvil_copy();
            }
            if ctrl_down && window.is_key_pressed(Key::V, minifb::KeyRepeat::No) {
                app.on_anvil_paste();
            }
            if ctrl_down && window.is_key_pressed(Key::X, minifb::KeyRepeat::No) {
                app.on_anvil_cut();
            }
            if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // THE ANVIL FIELD'S OWN CTRL HOP (the 262 arm the
                    // hasControlDown branch the `moveCursorTo(
                    // getWordPosition(-1))` walk serves — the whole
                    // word the backward bound the seat hops, the 266
                    // chat + the creative siblings the same law wear)
                    app.on_anvil_ctrl_caret_arrow(true);
                } else if anvil_shift {
                    // THE SELECTION'S OWN SHIFT RIDE (the two-arg
                    // moveCursorBy the anchor banks — the 433 round's
                    // own law the chat sibling wears)
                    app.on_anvil_caret_shift_arrow(true);
                } else {
                    app.on_anvil_caret_arrow(true);
                }
            }
            if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // the 263 arm the forward bound the same law wears
                    // — the `moveCursorTo(getWordPosition(1))` walk
                    // the hop answers
                    app.on_anvil_ctrl_caret_arrow(false);
                } else if anvil_shift {
                    // the two-arg ride the forward arm the same law
                    // answers
                    app.on_anvil_caret_shift_arrow(false);
                } else {
                    app.on_anvil_caret_arrow(false);
                }
            }
            // THE BOUNDS' OWN PARK (the 268/269 arms the Home/End the
            // [0, len] walk serves — the shift the anchor banks, the
            // plain park the anchor collapses, the chat lane the same
            // law the chat input wears)
            if window.is_key_pressed(Key::Home, minifb::KeyRepeat::No) {
                if anvil_shift {
                    // the 268 arm the hasShiftDown branch the anchor
                    // keeps (the zero park the range opens)
                    app.on_anvil_caret_shift_home_end(false);
                } else {
                    app.on_anvil_caret_home_end(false);
                }
            }
            if window.is_key_pressed(Key::End, minifb::KeyRepeat::No) {
                if anvil_shift {
                    // the 269 arm the hasShiftDown branch the anchor
                    // keeps (the len park the range opens)
                    app.on_anvil_caret_shift_home_end(true);
                } else {
                    app.on_anvil_caret_home_end(true);
                }
            }
            // THE ANVIL FIELD'S OWN DELETE (the EditBox keyPressed's
            // 261 arm the `deleteText(1)` walk serves — the char AT
            // the seat the mid-string caret removes, the ctrl branch
            // the `deleteWords(1)` walk the whole-word bound answers,
            // the chat lane the same law wears)
            if window.is_key_pressed(Key::Delete, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // the 261 arm the ctrl branch the forward word
                    // bound the walk serves — the cursor the seat
                    // keeps
                    app.on_anvil_ctrl_words(true);
                } else {
                    app.on_anvil_delete();
                }
            }
        }
        // THE ENTRY FORMS' OWN TAB RIDE (javap 26.2 the Screen
        // keyPressed walk the 258 case answers — the same law the
        // debug options + the options family rides wear, the
        // `createTabEvent(!hasShiftDown())` the focus navigation
        // serves): the EditServer the TWO-box seat the name/address
        // cycle speaks, the DirectConnect the one-box seat the
        // re-arm answers, the SHIFT the hasShiftDown query wears —
        // the backward walk the Shift+Tab answer keeps
        if !app.chat_open
            && matches!(
                app.screen,
                crate::screens::ScreenKind::EditServer | crate::screens::ScreenKind::DirectConnect
            )
            && window.is_key_pressed(Key::Tab, minifb::KeyRepeat::No)
        {
            let shift = window.is_key_down(Key::LeftShift);
            app.on_editserver_tab(!shift);
            app.on_direct_tab();
        }
        // THE ENTRY FORMS' OWN CARET RIDE (javap 26.2 the EditBox
        // keyPressed walk the tableswitch answers — the 262/263 cases
        // the LEFT/RIGHT moveCursorBy ±1 serve, the 268/269 the
        // Home/End the bounds park, the focused box the lane consumes
        // [the focus the move never wears — the focused box the
        // arrows the cursor law eats], the stale screens the gates
        // never pass)
        if !app.chat_open
            && matches!(
                app.screen,
                crate::screens::ScreenKind::EditServer | crate::screens::ScreenKind::DirectConnect
            )
        {
            // THE SELECTION'S OWN SHIFT SEAT (the hasShiftDown query the
            // two-arg moveCursorTo branches — the 266 chat law the
            // entry boxes wear, the ride the anchor keeps)
            let shift_down =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            // THE SELECTION'S OWN ALL (the 65 arm the
            // hasControlDown branch the selectAll walk serves — the
            // focused field the whole value answers)
            if ctrl_down && window.is_key_pressed(Key::A, minifb::KeyRepeat::No) {
                app.on_direct_select_all();
                app.on_editserver_select_all();
            }
            // THE ENTRY FIELD'S OWN CLIPBOARD CHORD (the EditBox
            // keyPressed's 67/86/88 arms the hasControlDown branch the
            // copy/paste/cut walks serve — the whole value the copy
            // law banks, the empty store the paste guard never
            // passes, the wipe the cut answers, the chat/anvil
            // rounds' own law the direct + editserver boxes re-wear
            // [the pair's own focused dispatch the 442 round banks])
            if ctrl_down && window.is_key_pressed(Key::C, minifb::KeyRepeat::No) {
                app.on_direct_copy();
                app.on_editserver_copy();
            }
            if ctrl_down && window.is_key_pressed(Key::V, minifb::KeyRepeat::No) {
                app.on_direct_paste();
                app.on_editserver_paste();
            }
            if ctrl_down && window.is_key_pressed(Key::X, minifb::KeyRepeat::No) {
                app.on_direct_cut();
                app.on_editserver_cut();
            }
            if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // THE CARET'S OWN CTRL HOP (the 263 arm the
                    // hasControlDown branch the `moveCursorTo(
                    // getWordPosition(-1))` walk serves — the whole
                    // word the backward bound the seat hops)
                    app.on_editserver_ctrl_caret_arrow(true);
                    app.on_direct_ctrl_caret_arrow(true);
                } else if shift_down {
                    // THE SELECTION'S OWN SHIFT RIDE (the two-arg
                    // moveCursorTo(pos, true) walk the anchor
                    // preserves — the range the ride extends)
                    app.on_editserver_caret_shift_arrow(true);
                    app.on_direct_caret_shift_arrow(true);
                } else {
                    app.on_editserver_caret_arrow(true);
                    app.on_direct_caret_arrow(true);
                }
            }
            if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // the 262 arm the ctrl branch the
                    // `moveCursorTo(getWordPosition(1))` walk serves —
                    // the whole word the forward bound the seat hops
                    app.on_editserver_ctrl_caret_arrow(false);
                    app.on_direct_ctrl_caret_arrow(false);
                } else if shift_down {
                    // the shift branch the anchor preserves (the
                    // same two-arg law the ride wears)
                    app.on_editserver_caret_shift_arrow(false);
                    app.on_direct_caret_shift_arrow(false);
                } else {
                    app.on_editserver_caret_arrow(false);
                    app.on_direct_caret_arrow(false);
                }
            }
            if window.is_key_pressed(Key::Home, minifb::KeyRepeat::No) {
                if shift_down {
                    // the shift park the anchor keeps (the two-arg
                    // law the bounds wear)
                    app.on_editserver_caret_shift_home_end(false);
                    app.on_direct_caret_shift_home_end(false);
                } else {
                    app.on_editserver_caret_home_end(false);
                    app.on_direct_caret_home_end(false);
                }
            }
            if window.is_key_pressed(Key::End, minifb::KeyRepeat::No) {
                if shift_down {
                    app.on_editserver_caret_shift_home_end(true);
                    app.on_direct_caret_shift_home_end(true);
                } else {
                    app.on_editserver_caret_home_end(true);
                    app.on_direct_caret_home_end(true);
                }
            }
            // THE CARET'S OWN DELETE (the tableswitch's 261 arm the
            // `deleteText(1)` walk serves — the char AT the seat the
            // mid-string caret removes, the focused box the lane
            // consumes, the sibling methods the internal gates keep)
            if window.is_key_pressed(Key::Delete, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // THE CARET'S OWN CTRL WORD (the 261 arm the
                    // hasControlDown branch the `deleteWords(1)` walk
                    // serves — the whole word the forward bound
                    // removes, the cursor the seat keeps)
                    app.on_editserver_ctrl_words(true);
                    app.on_direct_ctrl_words(true);
                } else {
                    app.on_editserver_delete();
                    app.on_direct_delete();
                }
            }
        }
        // THE DEBUG SEARCH BOX'S OWN CARET RIDE (the EditBox
        // tableswitch's 268/269 the Home/End the bounds park serves,
        // the 261 the Delete the after-seat char removes — the caret
        // seat the end-seat silence retires, the sibling methods the
        // internal gates keep, the stale screens the gate never
        // passes)
        if app.screen == crate::screens::ScreenKind::DebugOptions {
            // THE SELECTION'S OWN ALL (the 65 arm the hasControlDown
            // branch the selectAll walk serves — the focused box the
            // whole value answers, the internal gate the seat keeps)
            if ctrl_down && window.is_key_pressed(Key::A, minifb::KeyRepeat::No) {
                app.on_debug_options_select_all();
            }
            // THE SEARCH BOX'S OWN CLIPBOARD CHORD (the 470 census's
            // isCopy/isPaste/isCut arms the 26.2 bytes wear — the
            // highlighted range the store the unguarded write banks,
            // the cut the range the insertText("") walk removes, the
            // paste the budget the walk first computes, the 441/442
            // entry lanes' chord seat the debug box re-wears — the
            // range law the family re-wear the NEXT banks)
            if ctrl_down && window.is_key_pressed(Key::C, minifb::KeyRepeat::No) {
                app.on_debug_options_copy();
            }
            if ctrl_down && window.is_key_pressed(Key::V, minifb::KeyRepeat::No) {
                app.on_debug_options_paste();
            }
            if ctrl_down && window.is_key_pressed(Key::X, minifb::KeyRepeat::No) {
                app.on_debug_options_cut();
            }
            // THE SELECTION'S OWN SHIFT SEAT (the hasShiftDown query
            // the two-arg branches — the 266 chat law the box wears,
            // the ride the anchor keeps)
            let dbg_shift =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if window.is_key_pressed(Key::Home, minifb::KeyRepeat::No) {
                if dbg_shift {
                    // the 268 arm the hasShiftDown branch the anchor
                    // keeps (the zero park the range opens)
                    app.on_debug_options_caret_shift_home_end(false);
                } else {
                    app.on_debug_options_caret_home_end(false);
                }
            }
            if window.is_key_pressed(Key::End, minifb::KeyRepeat::No) {
                if dbg_shift {
                    // the 269 arm the hasShiftDown branch the anchor
                    // keeps (the len park the range opens)
                    app.on_debug_options_caret_shift_home_end(true);
                } else {
                    app.on_debug_options_caret_home_end(true);
                }
            }
            if window.is_key_pressed(Key::Delete, minifb::KeyRepeat::No) {
                app.on_debug_options_delete();
            }
        }
        // THE CREATIVE SEARCH BOX'S OWN CARET RIDE (the EditBox
        // tableswitch's 268/269 the Home/End the bounds park serves,
        // the 261 the Delete the after-seat char removes — the 178
        // dev round the debug box the same ride wore, the sibling
        // methods the internal gates keep, the stale screens the gate
        // never passes)
        if app.screen == crate::screens::ScreenKind::Creative {
            // THE SELECTION'S OWN ALL (the 65 arm the hasControlDown
            // branch the selectAll walk serves — the focused box the
            // whole value answers, the internal gate the seat keeps)
            if ctrl_down && window.is_key_pressed(Key::A, minifb::KeyRepeat::No) {
                app.on_creative_select_all();
            }
            // THE SEARCH BOX'S OWN CLIPBOARD CHORD (the EditBox
            // keyPressed's 67/86/88 arms the hasControlDown branch the
            // copy/paste/cut walks serve — the whole value the copy
            // law banks, the empty store the paste guard never
            // passes, the wipe the cut answers, the 441/442 entry
            // lanes' own law the search box re-wears)
            if ctrl_down && window.is_key_pressed(Key::C, minifb::KeyRepeat::No) {
                app.on_creative_copy();
            }
            if ctrl_down && window.is_key_pressed(Key::V, minifb::KeyRepeat::No) {
                app.on_creative_paste();
            }
            if ctrl_down && window.is_key_pressed(Key::X, minifb::KeyRepeat::No) {
                app.on_creative_cut();
            }
            // THE SELECTION'S OWN SHIFT SEAT (the hasShiftDown query
            // the two-arg branches — the 266 chat law the box wears,
            // the ride the anchor keeps)
            let creative_shift =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if window.is_key_pressed(Key::Home, minifb::KeyRepeat::No) {
                if creative_shift {
                    // the 268 arm the hasShiftDown branch the anchor
                    // keeps (the zero park the range opens)
                    app.on_creative_caret_shift_home_end(false);
                } else {
                    app.on_creative_caret_home_end(false);
                }
            }
            if window.is_key_pressed(Key::End, minifb::KeyRepeat::No) {
                if creative_shift {
                    // the 269 arm the hasShiftDown branch the anchor
                    // keeps (the len park the range opens)
                    app.on_creative_caret_shift_home_end(true);
                } else {
                    app.on_creative_caret_home_end(true);
                }
            }
            if window.is_key_pressed(Key::Delete, minifb::KeyRepeat::No) {
                app.on_creative_delete();
            }
        }
        // THE DEBUG OPTIONS' OWN TAB CYCLE (javap 26.2 the Screen
        // keyPressed walk the 258 case answers — the
        // `createTabEvent(!hasShiftDown())` the focus navigation
        // serves, the EditBox's own tableswitch 259..269 the Tab key
        // BELOW the lo the box never consumes: the focused box the
        // Tab still cycles — the container's handleTabNavigation walk
        // the seat steps, the wrap the Screen's clearFocus re-walk
        // the end seats speaks). The SHIFT the hasShiftDown query
        // wears — the backward walk the Shift+Tab answer keeps.
        if app.screen == crate::screens::ScreenKind::DebugOptions
            && window.is_key_pressed(Key::Tab, minifb::KeyRepeat::No)
        {
            let shift = window.is_key_down(Key::LeftShift);
            app.on_debug_options_tab(!shift);
        }
        // THE OPTIONS FAMILY'S OWN TAB RIDE (the same Screen walk the
        // Options family wears — the Tab the children's add-order law
        // the seats steps [the sliders the column's own build keeps,
        // the worldoptions the header's own add banks, the pair + the
        // done the footer serves], the slider seat the KEYBOARD_TAB
        // input the grab ARMS [the setFocused(true) law the probe
        // banks], the plain button seat the grab never wears, the
        // wrap the clearFocus re-walk the end seats speaks). THE
        // SUB-SCREENS' OWN RIDE (the same Screen base class the
        // MouseSettings/Controls/Accessibility houses extend — the
        // rows the each house's own add order the walk serves). THE
        // KEY BINDS' OWN RIDE (the list's own rows the store
        // snapshot serves, the footer pair the tail keeps; the
        // REBIND'S OWN CONSUMPTION the event law keeps — the armed
        // rebind the Tab the bind banks, the walk the consumed key
        // the Escape lane's own law shares)
        if matches!(
            app.screen,
            crate::screens::ScreenKind::Options
                | crate::screens::ScreenKind::MouseSettings
                | crate::screens::ScreenKind::Controls
                | crate::screens::ScreenKind::Accessibility
                | crate::screens::ScreenKind::KeyBinds
        ) && !rebind_consumed
            && window.is_key_pressed(Key::Tab, minifb::KeyRepeat::No)
        {
            let shift = window.is_key_down(Key::LeftShift);
            app.on_options_tab(!shift);
        }
        // THE FOCUSED BUTTON'S OWN ACTIVATION (javap 26.2
        // AbstractButton.keyPressed walk — the `isSelection()` ask
        // the Enter/Space press answers: the playDownSound + the
        // onPress fold the focused button's keyboard press serves).
        // The screen gate the world's jump lane the Space never
        // shares (the DebugOptions open the in_world walk refuses —
        // the two lanes the same key never double-fire)
        if app.screen == crate::screens::ScreenKind::DebugOptions
            && (window.is_key_pressed(Key::Enter, minifb::KeyRepeat::No)
                || window.is_key_pressed(Key::Space, minifb::KeyRepeat::No))
        {
            app.on_debug_options_activate();
        }
        // THE SLIDER'S OWN KEYBOARD GRAB (javap 26.2 the
        // AbstractSliderButton.keyPressed walk the Options house
        // serves — the Enter/Space the isSelection toggle the grab
        // arms/releases, the armed Left/Right the ±1.0/(width-8) step
        // the store's own lane adjusts, the un-armed/unfocused seat
        // the FALSE the silence keeps; the click the MOUSE focus the
        // setFocused law banks, the outside press the clearFocus
        // wears). THE OPTIONS FAMILY'S OWN GATE (the sub-screens the
        // same Screen base class extends — the MouseSettings/Controls/
        // Accessibility houses the walk the family's slider rows
        // serve, the world's camera lanes the gate never shares). THE
        // KEY BINDS' OWN ROWS (the list the focused row the Enter the
        // onPress dispatch serves — the capture arm, the reset, the
        // footer pair; the REBIND'S OWN CONSUMPTION the event law the
        // Tab lane shares — the armed rebind the ANY key the bind
        // banks FIRST, the lanes the consumed key never ride)
        if matches!(
            app.screen,
            crate::screens::ScreenKind::Options
                | crate::screens::ScreenKind::MouseSettings
                | crate::screens::ScreenKind::Controls
                | crate::screens::ScreenKind::Accessibility
                | crate::screens::ScreenKind::KeyBinds
        ) && !rebind_consumed
        {
            if window.is_key_pressed(Key::Enter, minifb::KeyRepeat::No)
                || window.is_key_pressed(Key::Space, minifb::KeyRepeat::No)
            {
                app.on_options_key_selection();
            }
            if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                app.on_options_key_arrow(false);
            }
            if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                app.on_options_key_arrow(true);
            }
            // THE KEY BINDS LIST'S OWN UP/DOWN RIDE (javap 26.2 the
            // AbstractSelectionList's keyPressed walk the entry ride
            // serves — the focused row the list's own order steps,
            // the scroll band the reveal follows; the REBIND'S OWN
            // CONSUMPTION the event law the Tab lane shares — the
            // armed rebind the ANY key the bind banks FIRST, the
            // ride the consumed key never wears)
            if app.screen == crate::screens::ScreenKind::KeyBinds {
                if window.is_key_pressed(Key::Up, minifb::KeyRepeat::No) {
                    app.on_key_binds_arrow(false, height as i32 / 2);
                }
                if window.is_key_pressed(Key::Down, minifb::KeyRepeat::No) {
                    app.on_key_binds_arrow(true, height as i32 / 2);
                }
                // THE ROW'S OWN LEFT/RIGHT PAIR RIDE (the within-row
                // lane the change↔reset pair serves — the same y band
                // the store's own seats answer, the inactive reset the
                // refusal keeps)
                if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                    app.on_key_binds_row_arrow(false);
                }
                if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                    app.on_key_binds_row_arrow(true);
                }
            }
        }
        // THE SERVERS LIST'S OWN KEYBOARD RIDE (javap 26.2 the
        // ServerSelectionList$OnlineServerEntry.keyPressed walk — the
        // `isSelection()` ask the Enter/Space press answers: the
        // join() call the selected row's own seat serves, the
        // placeholder row the no-host guard the same join refuses;
        // the Up/Down keys the base list's moveSelection ride the
        // selection steps, the SHIFT the hasShiftDown branch the same
        // keys the swap arms — the swap(idx, idx±1) walk the
        // ServerList.save() call rides, the edge rows the boundary
        // gates the no-op keeps, the selection the moved row's own new
        // seat follows)
        if app.screen == crate::screens::ScreenKind::Servers {
            if window.is_key_pressed(Key::Enter, minifb::KeyRepeat::No)
                || window.is_key_pressed(Key::Space, minifb::KeyRepeat::No)
            {
                app.join_selected_server();
            }
            if window.is_key_pressed(Key::Up, minifb::KeyRepeat::No) {
                if window.is_key_down(Key::LeftShift) {
                    app.on_servers_swap(false);
                } else {
                    app.on_servers_arrow(false);
                }
            }
            if window.is_key_pressed(Key::Down, minifb::KeyRepeat::No) {
                if window.is_key_down(Key::LeftShift) {
                    app.on_servers_swap(true);
                } else {
                    app.on_servers_arrow(true);
                }
            }
        }
        // THE DIRECT CONNECTION'S OWN ENTER RIDE (javap 26.2 the
        // DirectJoinServerScreen.keyPressed walk — the
        // `selectButton.active` ask the empty address the INACTIVE
        // refusal keeps, the `getFocused() == ipEdit` ask the
        // unfocused box the walk never arms, the `isConfirmation()`
        // the Enter press the onSelect() join answer serves [the
        // parse_address the login request the Connect screen banks —
        // the SAME walk the clicked join button fires]; the SPACE the
        // confirmation never wears — the box's own seat the
        // AbstractButton lane never shares, the unconsumed key the
        // super walk serves)
        if app.screen == crate::screens::ScreenKind::DirectConnect
            && window.is_key_pressed(Key::Enter, minifb::KeyRepeat::No)
        {
            app.on_direct_enter();
        }
        // THE ARROW KEYS' OWN FOCUS RIDE (javap 26.2 the Screen
        // keyPressed walk's 262-265 cases the ArrowNavigation events
        // serve — the LEFT/RIGHT/UP/DOWN keys the geometric walk the
        // focused seat's rect answers: the orthogonal-overlap gate the
        // row band keeps, the trailing-edge isAfter law the beyond
        // candidates banks, the vague walk the no-overlap fallback the
        // nearest synthetic position arms; the focused BOX the arrows
        // the cursor law eats — the EditBox's own tableswitch the four
        // keys the box's walk consumes, the focus the move never
        // wears. The screen gate the world's camera lanes the arrows
        // never share)
        if app.screen == crate::screens::ScreenKind::DebugOptions {
            // THE BOX SEAT'S OWN SHIFT RIDE (the shift the arrow the
            // two-arg moveCursorBy walk answers — the focused box the
            // selection extends, the unfocused box the focus walk
            // keeps, the single-line box the Up/Down the same ride
            // never shares)
            let dbg_shift =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                if ctrl_down && app.debug_search_focus {
                    // THE DEBUG BOX'S OWN CTRL HOP (the 262/263 arms
                    // the hasControlDown branch the `moveCursorTo(
                    // getWordPosition(-1))` walk serves — the whole
                    // word the backward bound the seat hops, the
                    // anchor the one-arg form collapses)
                    app.on_debug_options_ctrl_caret_arrow(true);
                } else if dbg_shift && app.debug_search_focus {
                    app.on_debug_options_caret_shift_arrow(true);
                } else {
                    app.on_debug_options_arrow(-1, 0);
                }
            }
            if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                if ctrl_down && app.debug_search_focus {
                    // the ctrl branch the `moveCursorTo(getWordPosition(
                    // 1))` walk serves — the forward bound the same law
                    // wears
                    app.on_debug_options_ctrl_caret_arrow(false);
                } else if dbg_shift && app.debug_search_focus {
                    app.on_debug_options_caret_shift_arrow(false);
                } else {
                    app.on_debug_options_arrow(1, 0);
                }
            }
            if window.is_key_pressed(Key::Up, minifb::KeyRepeat::No) {
                app.on_debug_options_arrow(0, -1);
            }
            if window.is_key_pressed(Key::Down, minifb::KeyRepeat::No) {
                app.on_debug_options_arrow(0, 1);
            }
        }
        // THE CREATIVE SEARCH BOX'S OWN ARROW RIDE (the EditBox
        // tableswitch's 262/263 cases the LEFT/RIGHT moveCursorBy ±1
        // serve — the search seat the caret ride answers, the
        // single-line box the Up/Down the same ride never shares, the
        // other tabs the internal gate keeps; the shift the two-arg
        // branch the selection extends — the 266 chat law the box
        // wears)
        if app.screen == crate::screens::ScreenKind::Creative {
            let creative_shift =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // THE CREATIVE BOX'S OWN CTRL HOP (the 262/263
                    // arms the hasControlDown branch the
                    // `moveCursorTo(getWordPosition(-1))` walk
                    // serves — the whole word the backward bound
                    // the seat hops, the 280 debug sibling the same
                    // shape wears)
                    app.on_creative_ctrl_caret_arrow(true);
                } else if creative_shift {
                    app.on_creative_caret_shift_arrow(true);
                } else {
                    app.on_creative_caret_arrow(true);
                }
            }
            if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // the ctrl branch the `moveCursorTo(getWordPosition(
                    // 1))` walk serves — the forward bound the same law
                    // wears
                    app.on_creative_ctrl_caret_arrow(false);
                } else if creative_shift {
                    app.on_creative_caret_shift_arrow(false);
                } else {
                    app.on_creative_caret_arrow(false);
                }
            }
        }
        // THE INVENTORY'S OWN Q (the AbstractContainerScreen.keyPressed's
        // keyDrop arm — the container screen's own chain beside the
        // world's handleKeybinds lane below): the hovered slot's stack
        // the Q throws, the Ctrl modifier the whole stack (the button
        // int the hasControlDown the keyPressed bytecode 124-136 rides).
        // The world screen's own Q rides the in_world lane — the App's
        // screen gates keep the two chains honest (the world Q the
        // inventory walk never passes, the container Q the handleKeybinds
        // gate never did)
        if !app.chat_open && bind_key_pressed(app.key_binds[crate::options_file::key_binds::DROP]) {
            // THE PICKER'S OWN Q (the creative keyPressed's super chain
            // — the keyDrop arm the container screens share, the
            // creative THROW arms the seats' own walks answer, the
            // search seat the focused box consumes): the false verdict
            // the survival chain answers (the screen gates keep the
            // lanes honest — the world Q the in_world lane below rides,
            // the screens-open gate it never reads)
            let q_ctrl = window.is_key_down(Key::LeftCtrl);
            if !app.on_creative_drop_key(q_ctrl) {
                app.on_inventory_drop_key(q_ctrl);
                // THE TABLE'S OWN Q (the SAME keyPressed arm — the
                // AbstractContainerScreen base class the CraftingScreen
                // inherits, the keyDrop walk the container screens
                // share): the screen gates keep the lanes honest (the
                // inventory lane the non-Inventory screens refuse, the
                // table lane the non-Crafting screens never pass)
                app.on_table_drop_key(q_ctrl);
                // THE CHEST'S OWN Q (the SAME arm — the GenericContainer
                // Screen the base class keeps, the live window the lane
                // alone wears)
                app.on_chest_drop_key(q_ctrl);
                // THE FURNACE'S OWN Q (the SAME arm — the
                // AbstractFurnaceScreen the base class keeps, the
                // offline sim the local walk the lane wears, the live
                // session the packet speaks — the result seat the
                // plain take answers, the input's decrement the
                // smelting tick the server keeps)
                app.on_furnace_drop_key(q_ctrl);
                // THE BREWING STAND'S OWN Q (the SAME arm — the
                // AbstractContainerScreen base class the stand screen
                // inherits, the offline sim the local walk the lane
                // wears, the live session the packet speaks — the
                // autopush-531 round the Q family's stand lane speaks)
                app.on_brewing_drop_key(q_ctrl);
                // THE DISPENSER'S OWN Q (the SAME arm — the
                // DispenserMenu the base class keeps, the offline sim
                // the local walk the lane wears, the live window the
                // packet speaks — the autopush-532 round the Q
                // family's 3x3 lane speaks)
                app.on_dispenser_drop_key(q_ctrl);
                // THE ENCHANTING TABLE'S OWN Q (the SAME arm — the
                // EnchantmentMenu the base class keeps, the offline
                // sim the local walk the lane wears, the live window
                // the packet speaks — the autopush-533 round the Q
                // family's table lane speaks)
                app.on_enchant_drop_key(q_ctrl);
                // THE ANVIL'S OWN Q (the SAME arm — the RepairScreen
                // the base class keeps, the offline sim the local walk
                // the lane wears, the live window the packet speaks —
                // the autopush-534 round the Q family's anvil lane
                // speaks, the result seat the silence the table law
                // keeps)
                app.on_anvil_drop_key(q_ctrl);
                // THE MERCHANT'S OWN Q (the SAME arm — the
                // MerchantScreen the base class keeps, the offline sim
                // the local walk the lane wears, the live window the
                // packet speaks — the autopush-535 round the Q
                // family's trade lane speaks, the payment pair the
                // setItem recompute the drain re-speaks, the result
                // seat the silence the family law keeps)
                app.on_merchant_drop_key(q_ctrl);
                // THE HORSE'S OWN Q (the SAME arm — the
                // AbstractHorseScreen the base class keeps, the
                // offline sim the local walk the lane wears, the
                // autopush-545 round the Q family's equine lane
                // speaks, the saddle/armor seats the mayPickup law
                // the own verdict gates)
                app.on_horse_drop_key(q_ctrl);
            }
        }
        // THE F KEY'S OWN LANE (the vanilla handleKeybinds's
        // keySwapOffhand arm — scripts/jar_work/handlekeybinds_48.txt
        // pcs 375-414: the rising edge the spectator verdict gates, the
        // SWAP_ITEM_WITH_OFFHAND packet the wire speaks; the world-
        // screen/death gates the App's own verdict keeps — the swap the
        // container screens never read). THE STORE'S OWN KEY the lane
        // reads (the binding the store's own slot answers, the None
        // the never-pressed the unbound law keeps)
        if !app.chat_open
            && bind_key_pressed(app.key_binds[crate::options_file::key_binds::SWAP_OFFHAND])
        {
            // THE CONTAINER SCREEN'S OWN OFFHAND SWAP (checkHotbarKeyPressed's
            // own FIRST arm — the keySwapOffhand match the
            // slotClicked(hovered, index, 40, SWAP) walk rides; the
            // survival screen's own seat the InventoryMenu$1's plain
            // mayPlace law answers — the fresh offhand_slot_262.txt dump
            // the walk banks; the CHEST/FURNACE/TABLE screens the SAME
            // base-class walk keeps — the hovered seat's own verdicts
            // the screens' swap tables speak, the offhand the
            // `inventory.getItem(40)` walk the player Inventory alone
            // answers (the outside-menu seat the changed map can't
            // name); the world lane the open screen's consumption keeps)
            if !app.on_inventory_swap_key(40)
                && !app.on_chest_swap_key(40)
                && !app.on_furnace_swap_key(40)
                && !app.on_table_swap_key(40)
                // THE BREWING'S OWN SWAP (the same base-class walk
                // the table round wears — the checkHotbarKeyPressed
                // arms the stand screen answers, the prediction-free
                // law the 421 press echo banks)
                && !app.on_brewing_swap_key(40)
                // THE ENCHANTING'S OWN SWAP (the same base-class walk
                // the table round wears — the checkHotbarKeyPressed
                // arms the enchant screen answers, the lapis seat's
                // own mayPlace the non-lapis row the F-key never
                // lands)
                && !app.on_enchant_swap_key(40)
                // THE DISPENSER'S OWN SWAP (the same base-class walk
                // the furnace/brewing rounds wear — the checkHotbar-
                // KeyPressed arms the dispenser screen answers, the
                // plain mayPickup/mayPlace pair the 3x3 canvas keeps)
                && !app.on_dispenser_swap_key(40)
                // THE ANVIL'S OWN SWAP (the same base-class walk the
                // family rounds wear — the checkHotbarKeyPressed arms
                // the anvil screen answers, the result seat's own
                // mayPlace-false + the mayPickup cost gates the F-key
                // never lands)
                && !app.on_anvil_swap_key(40)
                // THE BEACON'S OWN SWAP (the same base-class walk the
                // anvil round wears — the checkHotbarKeyPressed arms
                // the beacon screen answers, the payment seat's own
                // tag gate the non-coin row the F-key never lands)
                && !app.on_beacon_swap_key(40)
                // THE MERCHANT'S OWN SWAP (the same base-class walk
                // the beacon round wears — the checkHotbarKeyPressed
                // arms the merchant screen answers, the result seat's
                // own mayPlace verdict the place arms never land)
                && !app.on_merchant_swap_key(40)
                // THE MOUNT'S OWN SWAP (the same base-class walk the
                // eleven container rounds wear — the checkHotbar-
                // KeyPressed arms the AbstractHorseScreen answers, the
                // offhand row the `inventory.getItem(40)` walk the
                // EQUIPMENT_SLOT_MAPPING's own 40 row speaks, the
                // outside-menu seat the changed map can't name)
                && !app.on_horse_swap_key(40)
                && !app.on_creative_swap_key(40)
            {
                app.on_swap_offhand_key();
            }
        }
        // the number keys' hotbar selection (the vanilla keyPress's own
        // lane): 1..9 move the selection, the live session's belief
        // rides the command channel (the worker echoes the wire AND
        // moves the store — the hand follows the keys)
        if !app.chat_open {
            // THE PROFILER PIE'S OWN DIGIT (the handleDebugKeys'
            // getDigit lane — the chart-open press the navigation
            // consumes, the hotbar select the true-return swallow
            // keeps; the Key0 the drill-UP lane speaks, the Key1..9
            // the drill-DOWN rows answer)
            if window.is_key_pressed(Key::Key0, minifb::KeyRepeat::No) {
                app.on_profiler_chart_digit(0);
            }
            // THE HOTBAR NINE'S OWN LANE (the vanilla handleKeybinds's
            // `keyHotbarSlots[i].consumeClick()` loop the ctor's array
            // the Options banks — scripts/jar_work/hotbar_159.py the
            // pc 2980-3144 walk the codes 49..57 speaks, the INVENTORY
            // category the all nine wear): the HARDCODED [Key1..Key9]
            // array the store re-wear retires, the store's own binds
            // the loop reads (the Keyboard bind the pressed key
            // answers, the Mouse bind the edge lane the follow-up the
            // verdict banks — minifb has no mouse edge API the lane's
            // own shape keeps, the None the never-pressed the unbound
            // law keeps — the rebind the whole chain honors)
            for i in 0..9 {
                let Some(crate::options_file::key_binds::Bind::Keyboard(key)) =
                    app.key_binds[crate::options_file::key_binds::HOTBAR_1 + i]
                else {
                    continue;
                };
                if window.is_key_pressed(key, minifb::KeyRepeat::No) {
                    // THE SURVIVAL SCREEN'S OWN SWAP (the container
                    // screen's keyPressed the screen consumes FIRST —
                    // the checkHotbarKeyPressed walk the survival seat
                    // answers, the SWAP table the doClick walk rides;
                    // the walk's own false the non-answer arms keep —
                    // the gates' misses the world chain answers. The
                    // hover rides the LAST frame's cursor the stream
                    // keeps — the resting mouse the key press reads)
                    if !app.on_inventory_swap_key(i)
                        // THE CHEST'S OWN SWAP (the checkHotbarKeyPressed
                        // walk the AbstractContainerScreen base class
                        // keeps — the GenericContainerScreen the chest
                        // screen inherits, the hovered seat's own menu
                        // id the SWAP table answers; the walk's own
                        // false the non-answer arms keep)
                        && !app.on_chest_swap_key(i)
                        // THE FURNACE'S OWN SWAP (the checkHotbarKeyPressed
                        // walk the AbstractFurnaceScreen the same base
                        // class keeps — the 39-slot belief the SWAP
                        // table answers, the input's smeltable + the
                        // fuel's isFuel + the result's mayPlace-false
                        // verdicts the walk's refusals speak; the
                        // walk's own false the non-answer arms keep)
                        && !app.on_furnace_swap_key(i)
                        // THE TABLE'S OWN SWAP (the checkHotbarKeyPressed
                        // walk the crafting screen the same base class
                        // keeps — the window-1 belief the SWAP table
                        // answers, the result seat's own mayPlace law
                        // the walk's refusals speak; the walk's own
                        // false the non-answer arms keep)
                        && !app.on_table_swap_key(i)
                        // THE BREWING'S OWN SWAP (the same base-class
                        // walk the table round wears — the digits the
                        // stand's seats answer, the prediction-free
                        // law the 421 press echo banks)
                        && !app.on_brewing_swap_key(i)
                        // THE ENCHANTING'S OWN SWAP (the same
                        // base-class walk the table round wears — the
                        // checkHotbarKeyPressed arms the enchant
                        // screen answers, the lapis seat's own
                        // mayPlace the non-lapis row the digits
                        // never land)
                        && !app.on_enchant_swap_key(i)
                        // THE DISPENSER'S OWN SWAP (the same
                        // base-class walk the furnace/brewing rounds
                        // wear — the nine the plain pair the digits
                        // answer, the believed walk the packet lane
                        // banks)
                        && !app.on_dispenser_swap_key(i)
                        // THE ANVIL'S OWN SWAP (the same base-class
                        // walk the family rounds wear — the result
                        // seat's own mayPlace-false + the mayPickup
                        // cost gates the digits never land)
                        && !app.on_anvil_swap_key(i)
                        // THE BEACON'S OWN SWAP (the same base-class
                        // walk the anvil round wears — the payment
                        // seat's own tag gate the non-coin row the
                        // digits never land)
                        && !app.on_beacon_swap_key(i)
                        // THE MERCHANT'S OWN SWAP (the same base-class
                        // walk the beacon round wears — the result
                        // seat's own mayPlace verdict the place arms
                        // the digits never land)
                        && !app.on_merchant_swap_key(i)
                        // THE MOUNT'S OWN SWAP (the same base-class
                        // walk the AbstractHorseScreen the same
                        // checkHotbarKeyPressed law keeps — the
                        // seats' own mayPlace/mayPickup verdicts the
                        // foreign horse the row never rides, the
                        // chested donkey's BODY seat the canUseSlot
                        // consult the armor lane never arms)
                        && !app.on_horse_swap_key(i)
                        // THE PICKER'S OWN SWAP (the creative screen's
                        // own numeric arm — the false the profiler's
                        // own lane keeps)
                        && !app.on_creative_swap_key(i)
                        && !app.on_profiler_chart_digit(i as i32 + 1)
                    {
                        // THE SAVE/LOAD CHORDS' OWN ROUTE (vanilla
                        // handleKeybinds's keySaveHotbarActivator (C) /
                        // keyLoadHotbarActivator (X) isDown pair the
                        // keyHotbarSlots loop reads): the creative
                        // arm the chords consume, the plain select
                        // every other verdict keeps (the lane's own
                        // false the existing number-key walk answers).
                        // THE STORE'S OWN BINDS the chords read (the
                        // 189 walk the slots bank — the
                        // `keyMappings[SAVE/LOAD_ACTIVATOR].isDown()`
                        // the binding answers, the rebind the chords
                        // honor, the Keyboard the held walk serves,
                        // the Mouse arm the same isDown the mouse
                        // rebind keeps, the None the never-down the
                        // unbound law keeps)
                        let save_down =
                            match app.key_binds[crate::options_file::key_binds::SAVE_ACTIVATOR] {
                                Some(crate::options_file::key_binds::Bind::Keyboard(k)) => {
                                    window.is_key_down(k)
                                }
                                Some(crate::options_file::key_binds::Bind::Mouse(b)) => {
                                    window.get_mouse_down(b)
                                }
                                None => false,
                            };
                        let load_down =
                            match app.key_binds[crate::options_file::key_binds::LOAD_ACTIVATOR] {
                                Some(crate::options_file::key_binds::Bind::Keyboard(k)) => {
                                    window.is_key_down(k)
                                }
                                Some(crate::options_file::key_binds::Bind::Mouse(b)) => {
                                    window.get_mouse_down(b)
                                }
                                None => false,
                            };
                        if !app.on_hotbar_save_load_key(i, save_down, load_down) {
                            app.on_number_key(i);
                        }
                    }
                }
            }
        }
        let (mx, my) = window
            .get_mouse_pos(minifb::MouseMode::Discard)
            .unwrap_or((0.0, 0.0));
        let gmx = (mx as usize / 2) as i32;
        let gmy = (my as usize / 2) as i32;
        // the live mouse stream: the carried stack's cursor-follow
        // render reads the last known GUI-space position (Discard mode
        // reports None when the cursor leaves — the follow goes with it;
        // the headless scenes never run this loop, the goldens never
        // see the pass)
        if let Some((px, py)) = window.get_mouse_pos(minifb::MouseMode::Discard) {
            app.on_mouse_move((px as usize / 2) as i32, (py as usize / 2) as i32);
        }
        // the keyboard lane's shift state (the vanilla hasShiftDown()
        // query's own shape): the press's rising edge routes the
        // shift-click's QUICK_MOVE lane through it
        app.on_shift_down(window.is_key_down(Key::LeftShift));
        // the keyboard lane's TAB state (the vanilla extractTabList's
        // keyPlayerList.isDown() gate's own shape): the HELD state the
        // overlay's visibility reads — the list shows while the key
        // sleeps on the keyboard, hides the frame the key lifts
        app.on_tab_key(window.is_key_down(Key::Tab));
        let left_down = window.get_mouse_down(minifb::MouseButton::Left);
        // THE CHAT SCREEN'S OWN MOUSE GATE (the vanilla Screen the world
        // clicks never pass — the open chat the attack/use lanes keep
        // silent, the edge-state tracking the close's honesty keeps)
        if left_down && !app.chat_open {
            // THE DEBUG SEARCH BOX'S OWN FOCUS WALK (the EditBox
            // mouseClicked lane the vanilla Screen's widget walk keeps:
            // the inside click the `setFocused(true)` re-arm the TRUE
            // consumed answer wears — the caller's buttons walk the
            // return skips —, the outside click the focus-transfer law
            // the widget loses, the pills the next focusable arms)
            // THE ENTRY BOXES' OWN SHIFT QUERY (the 267 chat lane's own
            // hasShiftDown walk the entry forms wear — the rising edge
            // the two arms branches, the shift the shift-click lane,
            // the plain the one-arg seek)
            let shift_down =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if app.screen == crate::screens::ScreenKind::DebugOptions
                && (if shift_down {
                    app.on_debug_options_box_shift_click(gmx, gmy, width as i32 / 2)
                } else {
                    app.on_debug_options_box_click(gmx, gmy, width as i32 / 2)
                })
            {
                // the box the click consumes — the buttons walk skips
                // (the shift the two-arg lane branches, the plain the
                // one-arg seek — the 269 chat law the box wears)
            } else if app.screen == crate::screens::ScreenKind::DirectConnect
                && (if shift_down {
                    app.on_direct_box_shift_click(gmx, gmy)
                } else {
                    app.on_direct_box_click(gmx, gmy)
                })
            {
                // THE DIRECT CONNECTION'S OWN BOX CONSUME (the same
                // EditBox mouseClicked law — the inside click the focus
                // re-arms, the buttons walk the consume skips)
            } else if app.screen == crate::screens::ScreenKind::EditServer
                && (if shift_down {
                    app.on_editserver_box_shift_click(gmx, gmy)
                } else {
                    app.on_editserver_box_click(gmx, gmy)
                })
            {
                // THE ADD SERVER FORM'S OWN BOX CONSUME (the same
                // EditBox mouseClicked law the two-box seat serves —
                // the inside click the focus re-arms, the buttons walk
                // the consume skips)
            } else if app.screen == crate::screens::ScreenKind::Creative
                && (if shift_down {
                    app.on_creative_box_shift_click(gmx, gmy)
                } else {
                    app.on_creative_box_click(gmx, gmy)
                })
            {
                // THE PICKER'S OWN BOX CONSUME (the same EditBox
                // mouseClicked law the search tab wears — the shift the
                // two-arg lane branches, the plain the one-arg seek —
                // the inside click the caret the x-band seats, the
                // buttons walk the consume skips, the outside the
                // tab/palette lanes answer)
            } else {
                if app.screen == crate::screens::ScreenKind::DebugOptions {
                    app.debug_search_focus = false;
                }
                app.on_click(gmx, gmy);
            }
        }
        // the LEFT press's rising edge routes the press WITH its
        // position (the vanilla MouseHandler's own dispatch): the chest
        // screen's press clicks the slot it landed on (the live
        // prediction + the wire echo), every other screen falls through
        // to the attack swing inside — minifb has no edge API, the
        // previous frame's state is tracked here
        if left_down && !was_left_down && !app.chat_open {
            // THE DOUBLED VERDICT (MouseHandler.onButton pcs 241-295 —
            // the press within 250ms of the last consumed press, the
            // SAME screen the `lastClick.screen() == screen` compare
            // keeps, the SAME button the `lastClickButton` answers):
            // the feed the inventory's flag compute reads
            let now = std::time::Instant::now();
            let doubled = last_press.as_ref().is_some_and(|(t, s, b)| {
                now.duration_since(*t).as_millis() < 250 && *s == app.screen && *b == 0
            });
            app.on_press_doubled(doubled);
            if app.screen != crate::screens::ScreenKind::World {
                // THE LAST-CLICK MEMORY (pcs 307-331 — the consumed
                // press the record stores; the container screens' own
                // mouseClicked the TRUE tail speaks for every press)
                last_press = Some((now, app.screen, 0));
            }
            app.on_press(gmx, gmy);
        }
        // THE CHAT SUGGESTIONS' OWN CLICK (the SuggestionsList
        // .mouseClicked walk — the open chat's rising edge the list's
        // contains gate answers: the contained row the apply speaks,
        // the outside the false keeps; the open chat's other lanes the
        // world gates above keep silent)
        if left_down && !was_left_down && app.chat_open {
            // THE VANILLA ORDER (ChatScreen.mouseClicked's walk — the
            // suggestions list the first consumed click keeps, the
            // unconsumed click the EditBox's own x-band the caret
            // positions; the hasShiftDown query the two arms keeps —
            // the shift the `moveCursorTo(pos, true)` walk the anchor
            // preserves, the plain the one-arg the collapse wears)
            let shift_down =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if !app.on_chat_click(gmx, gmy) {
                if shift_down {
                    app.on_chat_box_shift_click(gmx, gmy);
                } else {
                    app.on_chat_box_click(gmx, gmy);
                }
            }
        }
        // THE ANVIL FIELD'S OWN CLICK RIDE (the EditBox.mouseClicked
        // walk the rename box answers — the RISING EDGE the field's
        // own x-band the caret parks: the shift the two-arg walk the
        // anchor preserves, the plain the one-arg the collapse wears,
        // the double window the climb answers; the edge gate the held
        // frames the climb never re-wears — the vanilla mouseClicked
        // the ONE press the ONE walk keeps, the slot walk the same
        // edge the doubled verdict wears)
        if left_down
            && !was_left_down
            && !app.chat_open
            && app.screen == crate::screens::ScreenKind::Anvil
        {
            let anvil_shift =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            if anvil_shift {
                app.on_anvil_box_shift_click(gmx, gmy);
            } else {
                app.on_anvil_box_click(gmx, gmy);
            }
        }
        // THE SELECTION'S OWN DRAG WALK (the EditBox.onDrag lane — the
        // armed press's held frames the cursor the seat follows, the
        // anchor the press place the range opens; the unarmed/outside
        // lanes the drag never answers)
        if left_down && app.chat_drag_armed {
            app.on_chat_box_drag(gmx, gmy);
        }
        // THE ENTRY BOXES' OWN DRAG WALK (the 267 chat law the 269
        // anchors wear — the armed press's held frames the focused
        // field's own lane the cursor the seat follows, the range the
        // press place opens; the unarmed boxes the lane never answers)
        if left_down && app.direct_drag_armed {
            app.on_direct_box_drag(gmx, gmy);
        }
        if left_down && app.es_drag_armed {
            app.on_editserver_box_drag(gmx, gmy);
        }
        // THE DEBUG BOX'S OWN DRAG WALK (the 269 chat + the 270 entry
        // laws the box wears — the armed press's held frames the
        // cursor the seat follows, the anchor the press place the
        // range opens; the unarmed box the lane never answers)
        if left_down && app.debug_search_drag_armed {
            app.on_debug_options_box_drag(gmx, gmy, width as i32 / 2);
        }
        // THE CREATIVE BOX'S OWN DRAG WALK (the 273 debug law the
        // sibling wears — the armed press's held frames the cursor the
        // seat follows, the anchor the press place the range opens;
        // the unarmed box the lane never answers)
        if left_down && app.creative_search_drag_armed {
            app.on_creative_box_drag(gmx, gmy);
        }
        // THE ANVIL FIELD'S OWN DRAG WALK (the 267 chat law the rename
        // box wears — the armed press's held frames the caret the seat
        // follows, the range the press place opens; the unarmed box
        // the lane never answers)
        if left_down && app.anvil_drag_armed {
            app.on_anvil_box_drag(gmx, gmy);
        }
        // THE PICKER'S OWN SCROLL DRAG (the mouseDragged walk's armed
        // lane — the scrollbar press armed the flag, the HELD button's
        // every frame the track math answers ((y - y1 - 7.5) / 97 the
        // clamp keeps), the release the disarm speaks below; the armed
        // lane the RECT never re-checks — the vanilla's own once-armed
        // drag the track's outside rides)
        if left_down && app.creative_scroll_drag {
            app.on_creative_scroll_drag(gmy);
        }
        // THE MERCHANT BAR'S OWN SCROLL DRAG (the mouseDragged walk's
        // armed lane — the bar band's press armed the flag, the HELD
        // button's every frame the fraction fold answers ((y - top -
        // 18 - 13.5) / 112 the max-row ride keeps), the release the
        // disarm speaks below; the armed lane the RECT never
        // re-checks — the vanilla's own once-armed drag the track's
        // outside rides)
        if left_down && app.merchant_scroll_drag {
            app.on_merchant_scroll_drag(gmy);
        }
        // THE SENSITIVITY SLIDER'S OWN DRAG (the AbstractSliderButton's
        // armed lane — the press inside the track armed the flag, the
        // held frames the value's own seat the cursor's x follows, the
        // release the disarm speaks below)
        if left_down && app.sensitivity_drag {
            app.on_sensitivity_slider_drag(gmx);
        }
        // THE WHEEL SLIDER'S OWN DRAG (the same armed lane the
        // sensitivity seat wears — the held frames the IntRange(-200,
        // 100)'s own log-scale the cursor's x answers, the release the
        // disarm speaks below)
        if left_down && app.wheel_drag {
            app.on_wheel_slider_drag(gmx);
        }
        // THE FOV SLIDER'S OWN DRAG (the same armed lane the
        // sensitivity seat wears — the held frames the IntRange's own
        // step the cursor's x answers, the release the disarm speaks
        // below)
        if left_down && app.fov_drag {
            app.on_fov_slider_drag(gmx);
        }
        // THE VOLUME SLIDER'S OWN DRAG (the same armed lane the
        // sensitivity/fov seats wear — the held frames the 0..1 the
        // cursor's x answers, the release the disarm speaks below)
        if left_down && app.volume_drag {
            app.on_volume_slider_drag(gmx);
        }
        // THE FOV EFFECTS SLIDER'S OWN DRAG (the same armed lane the
        // Options screen's own seats wear — the sub-screen's gate the
        // Accessibility kind keeps, the held frames the UnitDouble 0..1
        // the cursor's x answers, the release the disarm speaks below)
        if left_down && app.fov_effect_drag {
            app.on_fov_effect_slider_drag(gmx);
        }
        // THE CHAT BACKGROUNDS' OWN DRAG (the same armed lane the fov
        // row wears — the sub-screen's gate the Accessibility kind
        // keeps, the held frames the UnitDouble 0..1 the cursor's x
        // answers, the release the disarm speaks below)
        if left_down && app.textbg_drag {
            app.on_textbg_slider_drag(gmx);
        }
        // THE CHAT TEXT'S OWN DRAG (the same armed lane the textbg row
        // wears — the sub-screen's gate the Accessibility kind keeps,
        // the held frames the UnitDouble 0..1 the cursor's x answers,
        // the release the disarm speaks below)
        if left_down && app.chat_opacity_drag {
            app.on_chat_opacity_slider_drag(gmx);
        }
        // THE CHAT LINES' OWN DRAG (the same armed lane the chatOpacity
        // row wears — the sub-screen's gate the Accessibility kind
        // keeps, the held frames the UnitDouble 0..1 the cursor's x
        // answers, the release the disarm speaks below)
        if left_down && app.chat_line_spacing_drag {
            app.on_chat_line_spacing_slider_drag(gmx);
        }
        // THE NOTIFICATIONS' OWN DRAG (the same armed lane the
        // chatLineSpacing row wears — the sub-screen's gate the
        // Accessibility kind keeps, the held frames the 0.5..10.0
        // seconds the cursor's x answers, the release the disarm
        // speaks below)
        if left_down && app.notification_drag {
            app.on_notification_slider_drag(gmx);
        }
        // THE SPRINT WINDOW SLIDER'S OWN DRAG (the same armed lane the
        // notification row wears — the Controls sub-screen's gate the
        // stale arm a mid-drag close refuses, the held frames the
        // IntRange(0, 10)'s own 1-tick seat the cursor's x answers,
        // the release the disarm speaks below)
        if left_down && app.sprint_window_drag {
            app.on_sprint_window_slider_drag(gmx);
        }
        // the LEFT press's falling edge (the vanilla's own release lane):
        // the dig's hold flag drops and the destroy state ABORTs (the
        // continueAttack(false) tail — the crack overlay clears) — the
        // chat's DRAG ARM the same release disarms (the setDragging
        // false tail the held walk ends)
        if !left_down && was_left_down {
            app.on_left_release();
            app.chat_drag_armed = false;
            app.direct_drag_armed = false;
            app.es_drag_armed = false;
            app.debug_search_drag_armed = false;
            app.creative_search_drag_armed = false;
            app.anvil_drag_armed = false;
        }
        was_left_down = left_down;
        // the RIGHT press's rising edge: the container screen's own
        // split-stack lane (button 1 — the pickup table's other branch);
        // the world's right press is the USE lane (the using items'
        // hold — the vanilla rightClickStart, the App's own guard keeps
        // the rest honest). The FALLING edge releases the use (the
        // vanilla rightClickStop — the shield lowers, the bow looses)
        let right_down = window.get_mouse_down(minifb::MouseButton::Right);
        if right_down && !was_right_down && !app.chat_open {
            app.on_right_press(gmx, gmy);
        }
        if !right_down && was_right_down {
            app.on_right_release();
        }
        was_right_down = right_down;
        // THE FIRST-PERSON BODY (the vanilla in-world input discipline):
        // the world screen hides the cursor (the pointer-lock stand-in —
        // minifb has no grab, the raw Pass stream stands in), the mouse
        // deltas turn the body through the turnPlayer curve, the WASD /
        // Space / Shift / Ctrl keys speak the movement impulses, and the
        // OFFLINE world spawns its body at the surface once the screen
        // stands (the networked body rides the teleport re-anchor). The
        // pause and every menu show the cursor and freeze the lanes —
        // the vanilla's own pause law. The open chat the same freeze
        // wears (the ChatScreen a Screen the in-world keys never read,
        // the cursor the typing lane shows)
        // THE PICKER'S OWN CLONE (the slotClicked walk's CLONE arm —
        // the middle press the open creative screen the palette's
        // full-stack grab answers; the in-world block the screen gate
        // never reaches — the lane hoisted to the screen level the
        // container screens' own input order keeps)
        let middle_down = window.get_mouse_down(minifb::MouseButton::Middle);
        if middle_down && !was_middle_down && !app.chat_open {
            // THE SELECTED-KEY GATE'S OWN MIDDLE SEAT (the
            // KeyBindsScreen.mouseClicked walk pc 0-37 — the armed
            // rebind the ANY click the MOUSE bind answers FIRST, the
            // consumed press the clone dispatch never reaches)
            if app.screen == crate::screens::ScreenKind::KeyBinds {
                app.kb_capture_mouse(minifb::MouseButton::Middle);
            } else if app.screen == crate::screens::ScreenKind::Creative {
                app.on_creative_clone_click(gmx, gmy);
            } else {
                // THE CONTAINER SCREENS' OWN CLONE (the AbstractContainer-
                // Screen.mouseClicked walk's own flag arm — the middle
                // press the creative materials + the carried-empty gate
                // the hovered seat's full-stack copy answers; the four
                // survival menus the route feeds, the other screens the
                // flag-less verdict and the screen match keep silent)
                app.on_container_clone_click(gmx, gmy);
            }
        }
        let in_world =
            app.screen == crate::screens::ScreenKind::World && !app.paused && !app.chat_open;
        // THE TOGGLE KEYMAPPINGS' OWN EFFECTIVE STATES (the 26.2
        // ToggleKeyMapping law the four keyShift/keySprint/keyUse/
        // keyAttack instances wear — the poll-every-frame lane the
        // edge banks fresh keeps, the world-reads gate the flip
        // speaks: the press the world consumes the latch flips, the
        // screen-open press the bank alone tracks, the close the held
        // key the fresh edge never re-wears. The OPTION'S OFF the
        // plain KeyMapping the pass-through answers — the effective
        // word the physical state verbatim keeps)
        {
            use crate::options_file::key_binds as kbt;
            // THE PHYSICAL POLLS' OWN FIRST PASS (the store's own binds
            // the raw states read — the borrow the reads end, the law's
            // mutable walk the fresh words wear)
            let phys_attack = match app.key_binds[kbt::ATTACK] {
                Some(kbt::Bind::Keyboard(k)) => window.is_key_down(k),
                Some(kbt::Bind::Mouse(b)) => window.get_mouse_down(b),
                None => false,
            };
            let phys_use = match app.key_binds[kbt::USE] {
                Some(kbt::Bind::Keyboard(k)) => window.is_key_down(k),
                Some(kbt::Bind::Mouse(b)) => window.get_mouse_down(b),
                None => false,
            };
            let phys_sneak = match app.key_binds[kbt::SNEAK] {
                Some(kbt::Bind::Keyboard(k)) => window.is_key_down(k),
                Some(kbt::Bind::Mouse(b)) => window.get_mouse_down(b),
                None => false,
            };
            let phys_sprint = match app.key_binds[kbt::SPRINT] {
                Some(kbt::Bind::Keyboard(k)) => window.is_key_down(k),
                Some(kbt::Bind::Mouse(b)) => window.get_mouse_down(b),
                None => false,
            };
            let attack_eff =
                app.toggle_key_state(crate::screens::TOGGLE_ATTACK, phys_attack, in_world);
            let use_eff = app.toggle_key_state(crate::screens::TOGGLE_USE, phys_use, in_world);
            let sneak_eff =
                app.toggle_key_state(crate::screens::TOGGLE_CROUCH, phys_sneak, in_world);
            let sprint_eff =
                app.toggle_key_state(crate::screens::TOGGLE_SPRINT, phys_sprint, in_world);
            // THE DIG'S OWN HOLD-FOLLOW (the vanilla `keyAttack.isDown()`
            // law the dig's per-frame gate reads — the EFFECTIVE word
            // the latch serves: the toggled attack the physical release
            // the dig keeps, the unlatch press the fall the stop wears;
            // the plain wiring the false the same clear the release
            // lane already spoke)
            if in_world && !attack_eff && app.dig_held {
                app.dig_held = false;
            }
            toggle_attack_eff = attack_eff;
            toggle_use_eff = use_eff;
            toggle_sneak_eff = sneak_eff;
            toggle_sprint_eff = sprint_eff;
        }
        if in_world != was_in_world {
            window.set_cursor_visibility(!in_world);
            prev_mouse = None; // re-arm the delta stream (no jump on entry)
            was_in_world = in_world;
        }
        // THE CHAT KEYS' OWN LANE (the ChatScreen.keyPressed walk — the
        // open screen the Enter/Backspace/Arrows answers, the
        // isConfirmation the submit fires, the history the Up/Down
        // recall walks; the T key the CLOSED world answers — the
        // Gui.handleKeybinds keyChat lane the screen-open walk never
        // reads)
        if app.chat_open {
            if window.is_key_pressed(Key::Enter, minifb::KeyRepeat::No) {
                app.on_chat_submit();
            }
            if window.is_key_pressed(Key::Backspace, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // THE CHAT CARET'S OWN CTRL WORD (the 259 arm the
                    // hasControlDown branch the `deleteWords(-1)` walk
                    // serves — the whole word the backward bound
                    // removes)
                    app.on_chat_ctrl_words(false);
                } else {
                    app.on_chat_backspace();
                }
            }
            // THE CARET'S OWN DELETE (the EditBox keyPressed's 261 arm
            // the `deleteText(1)` walk serves — the char AT the seat
            // the mid-string caret removes, the closed chat the gate
            // never passes)
            if window.is_key_pressed(Key::Delete, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // the 261 arm the ctrl branch the `deleteWords(1)`
                    // walk serves — the whole word the forward bound
                    // removes, the cursor the seat keeps
                    app.on_chat_ctrl_words(true);
                } else {
                    app.on_chat_delete();
                }
            }
            // THE SELECTION'S OWN ALL (the 65 arm the hasControlDown
            // branch the `selectAll()` walk serves — the cursor the
            // end wears, the highlight the zero parks)
            if ctrl_down && window.is_key_pressed(Key::A, minifb::KeyRepeat::No) {
                app.on_chat_select_all();
            }
            // THE CHAT FIELD'S OWN CLIPBOARD CHORD (the EditBox
            // keyPressed's 67/86/88 arms the hasControlDown branch the
            // copy/paste/cut walks serve — the whole value the copy
            // law banks, the empty store the paste guard never
            // passes, the wipe the cut answers, the f3 chords' own
            // debug store the same bank wears)
            if ctrl_down && window.is_key_pressed(Key::C, minifb::KeyRepeat::No) {
                app.on_chat_copy();
            }
            if ctrl_down && window.is_key_pressed(Key::V, minifb::KeyRepeat::No) {
                app.on_chat_paste();
            }
            if ctrl_down && window.is_key_pressed(Key::X, minifb::KeyRepeat::No) {
                app.on_chat_cut();
            }
            // THE SHIFT SEAT'S OWN READ (the hasShiftDown query the
            // arrows/parks the two-arg walk branches — the shift the
            // anchor keeps, the plain motion the highlight resets)
            let shift_down =
                window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
            // THE CARET'S OWN RIDE (the EditBox keyPressed tableswitch
            // the 262/263 cases the LEFT/RIGHT moveCursorBy ±1 serves,
            // the 268/269 the Home/End the bounds park — the entry
            // forms' own caret lane the same law the chat input
            // wears, the closed chat the gate never passes)
            if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // THE CHAT CARET'S OWN CTRL HOP (the 263 arm the
                    // hasControlDown branch the `moveCursorTo(
                    // getWordPosition(-1))` walk serves)
                    app.on_chat_ctrl_caret_arrow(true);
                } else if shift_down {
                    // the 263 arm the no-ctrl branch the
                    // `moveCursorTo(cursor - 1, hasShiftDown())`
                    // walk serves — the anchor the seat keeps
                    app.on_chat_caret_shift_arrow(true);
                } else {
                    app.on_chat_caret_arrow(true);
                }
            }
            if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No) {
                if ctrl_down {
                    // the 262 arm the ctrl branch the `moveCursorTo(
                    // getWordPosition(1))` walk serves
                    app.on_chat_ctrl_caret_arrow(false);
                } else if shift_down {
                    // the 262 arm the no-ctrl branch the
                    // `moveCursorTo(cursor + 1, hasShiftDown())`
                    // walk serves
                    app.on_chat_caret_shift_arrow(false);
                } else {
                    app.on_chat_caret_arrow(false);
                }
            }
            if window.is_key_pressed(Key::Home, minifb::KeyRepeat::No) {
                if shift_down {
                    // the 268 arm the hasShiftDown branch the anchor
                    // keeps (the zero park the range opens)
                    app.on_chat_caret_shift_home_end(false);
                } else {
                    app.on_chat_caret_home_end(false);
                }
            }
            if window.is_key_pressed(Key::End, minifb::KeyRepeat::No) {
                if shift_down {
                    // the 269 arm the hasShiftDown branch the anchor
                    // keeps (the len park the range opens)
                    app.on_chat_caret_shift_home_end(true);
                } else {
                    app.on_chat_caret_home_end(true);
                }
            }
            // THE ARROWS' OWN BRANCH (the vanilla keyPressed walk — the
            // shown suggestions the Up/Down cycle answers FIRST
            // (SuggestionsList.keyPressed's own arm), the hidden list
            // the history arrows recall): the App's one arrow walk the
            // two laws fold
            if window.is_key_pressed(Key::Up, minifb::KeyRepeat::No) {
                app.on_chat_arrow(true);
            }
            if window.is_key_pressed(Key::Down, minifb::KeyRepeat::No) {
                app.on_chat_arrow(false);
            }
            // THE TAB'S OWN ACCEPT (the vanilla isCycleFocus arm — the
            // shown list the first Tab applies the selected row to, the
            // tabCycles flag the next Tab's cycle speaks, the cycle the
            // useSuggestion/cycle walk keeps)
            if window.is_key_pressed(Key::Tab, minifb::KeyRepeat::No) {
                app.on_chat_tab_key();
            }
        } else if app.screen == crate::screens::ScreenKind::World && !app.paused && !app.dead {
            // THE DEATH SCREEN'S OWN MODAL (the vanilla screen!=null
            // verdict — the DeathScreen the input OWNS, the
            // handleKeybinds lane never runs: T// the chat over the
            // death overlay never opens, the draft the death's
            // INTERRUPTED close already banks)
            // THE T KEY'S MESSAGE OPEN (the same lane the walk keeps —
            // the fresh open the '' prefix wears)
            if window.is_key_pressed(Key::T, minifb::KeyRepeat::No) {
                app.on_chat_key();
            }
            // THE SLASH KEY'S COMMAND OPEN (javap Gui.handleKeybinds
            // pcs 185-198 — the keyCommand lane the 26.2 chat-open
            // walk the GUI method serves, the
            // `openChatScreen(ChatMethod.COMMAND)` tail the
            // consumeClick rising edge speaks: the createScreen fold
            // the `ctor.create(prefix(), false)` arm answers — the
            // ChatMethod clinit's `('COMMAND', 1, '/')` word the input
            // wears BEFORE any keystroke, the MESSAGE method's ''
            // prefix the T lane's open keeps. minifb has no edge API,
            // the press is read per frame; the closed chat the
            // same-frame char drain keeps honest — the input
            // callback's '/' the gate drops, the prefix the command
            // lane alone carries)
            if window.is_key_pressed(Key::Slash, minifb::KeyRepeat::No) {
                app.on_command_key();
            }
        }
        if in_world && app.body.is_none() && !app.world_is_network {
            app.spawn_offline_body();
        }
        // THE DEBUG MODIFIER'S OWN STATE (the keyDebugModifier held
        // state the chord walk reads — the binding hoisted OUT of the
        // in-world block: the release walk the open screen's own
        // keyReleased law serves must run while the SWITCHER is up, the
        // same law the F3+F4 open's screen-eats-input shape keeps)
        let f3_down = window.is_key_down(Key::F3);
        // THE DEBUG CRASH'S OWN HOLD (the keyPress debugCrashKeyTime
        // arm + the tick() expiry the merged walk serves — the RAW
        // isKeyDown poll the held C the InputConstants walk answers,
        // the f3_down the keyDebugModifier.isDown gate keeps, the
        // no-gate law the menus the same clock keeps — the arm rides
        // OUTSIDE the in-world block the screen-agnostic lane speaks;
        // the hold's warnings the chat queues, the remaining < 2s the
        // stopping flag the game's own end banks)
        app.tick_debug_crash_hold(window.is_key_down(Key::C), f3_down, now_millis());
        if in_world {
            // THE LOOK'S OWN LEAVE-GUARD (the vanilla grab's own law —
            // the cursor the grab holds the off-window roam NEVER
            // shows, the desktop's other windows the look the grab
            // never feeds: minifb's Pass arm the raw coords the bounds
            // check never wears (lib.rs 116), the Discard arm the
            // window-rect gate speaks (lib.rs 119) — the SAME law the
            // GUI's own lanes (the hover/click reads above) already
            // wear: the off-window roam the deltas the None answer
            // kills, the re-entry the prev=None the spike the fresh
            // arm never wears)
            if let Some((x, y)) = window.get_mouse_pos(minifb::MouseMode::Discard) {
                if let Some((px, py)) = prev_mouse {
                    app.on_look_delta((x - px) as f64, (y - py) as f64);
                }
                prev_mouse = Some((x, y));
            } else {
                prev_mouse = None;
            }
            // THE KEYBOARD LOOK'S OWN LANE (the pointer-grab alternative
            // the recon lands — minifb 0.27 has no cursor grab/warp the
            // API surface speaks: set_cursor_visibility/set_cursor_style
            // the only cursor calls, the X11 backend the polled
            // XQueryPointer alone wears, no MotionNotify, no
            // XGrabPointer/XWarpPointer — the polled stream the desktop
            // cursor tracks (the leave-guard's Discard gate the
            // off-window roam the look never wears) until the SCREEN
            // edge's pin the mouse lane's own turn stop wears). The
            // arrows the held turn speak — the frame's dt the rate
            // scales, the same World/paused gate the mouse lane's own
            // seat keeps. The
            // sign the mouse's own deltas mirror: Right/Down the
            // positive the on-screen drag wears.
            let turn_x = (window.is_key_down(Key::Right) as i32
                - window.is_key_down(Key::Left) as i32) as f32;
            let turn_y =
                (window.is_key_down(Key::Down) as i32 - window.is_key_down(Key::Up) as i32) as f32;
            if turn_x != 0.0 || turn_y != 0.0 {
                app.on_turn_key(turn_x, turn_y, frame_dt_secs);
            }
            // THE KEYMAPPINGS' OWN LANES (the store's own binds the
            // vanilla handleKeybinds's `keyForward.isDown()` reads
            // answer — the binding the `KeyMapping.isDown()` the key's
            // own state wears, the rebind the store writes): the
            // movement the bindings the store's own binds serve, the
            // None (the UNKNOWN seat) the never-down the unbound law
            // keeps, the Mouse bind the physical button's own state
            // answers (the `KeyMapping.isDown()` the mouse code the
            // same state wears)
            use crate::options_file::key_binds as kb;
            let bind_down = |slot: usize| -> bool {
                match app.key_binds[slot] {
                    Some(kb::Bind::Keyboard(k)) => window.is_key_down(k),
                    Some(kb::Bind::Mouse(b)) => window.get_mouse_down(b),
                    None => false,
                }
            };
            let fwd = (bind_down(kb::FORWARD) as i32 - bind_down(kb::BACK) as i32) as f32;
            let strafe = (bind_down(kb::LEFT) as i32 - bind_down(kb::RIGHT) as i32) as f32;
            // THE TOGGLE KEYS' OWN EFFECTIVE SEATS (the state keys the
            // ToggleKeyMapping's own isDown serves — the latched sneak
            // the hold law the same lane keeps, the option's off the
            // physical word verbatim answers)
            app.on_movement_input(
                fwd,
                strafe,
                bind_down(kb::JUMP),
                toggle_sneak_eff,
                toggle_sprint_eff,
            );
            // THE Q DROP KEY (vanilla handleKeybinds's keyDrop lane —
            // the keybinds the overlay==null && screen==null gate reads,
            // the in_world shape keeps it): the rising edge throws from
            // the selected hotbar slot, the Ctrl modifier the whole
            // stack (hasControlDown the LocalPlayer.drop boolean speaks
            // — the same key the sprint gate reads, the vanilla's own
            // dual use). THE STORE'S OWN BIND the lane reads (the
            // Keyboard bind the store's own slot answers, the None the
            // never-pressed the unbound law keeps, the Mouse bind the
            // rising-edge lane the follow-up the verdict banks — minifb
            // has no mouse edge API the lane's own shape keeps)
            if let Some(kb::Bind::Keyboard(k)) = app.key_binds[kb::DROP] {
                if window.is_key_pressed(k, minifb::KeyRepeat::No) {
                    app.on_drop_key(window.is_key_down(Key::LeftCtrl));
                }
            }
            // THE GAMEPLAY TRIO'S OWN KEYBOARD LANES (the rebind the
            // store honors — the Keyboard-bound attack/use/pickItem the
            // keys' own edges serve: the attack the startAttack walk
            // the press speaks and the continueAttack(false) tail the
            // release wears, the use the startUseItem walk the press
            // speaks and the releaseUsing tail the release wears, the
            // pick the pickBlockOrEntity walk the press speaks — the
            // DEFAULT Mouse wiring the physical lanes below serve, the
            // cross-mouse rebind the lane's own verdict banks)
            if let Some(kb::Bind::Keyboard(_)) = app.key_binds[kb::ATTACK] {
                // THE TOGGLE'S OWN EFFECTIVE WORD (the latched isDown the
                // edges read — the keyboard-rebound attack the same law
                // the mouse lane keeps)
                let down = toggle_attack_eff;
                if down && !attack_key_was_down && !app.paused {
                    app.on_attack();
                }
                if attack_key_was_down && !down {
                    app.on_attack_release();
                }
                attack_key_was_down = down;
            }
            if let Some(kb::Bind::Keyboard(_)) = app.key_binds[kb::USE] {
                // THE TOGGLE'S OWN EFFECTIVE WORD (the latched isDown the
                // edges read — the keyboard-rebound use the same law the
                // mouse lane keeps)
                let down = toggle_use_eff;
                if down && !use_key_was_down && !app.paused {
                    app.on_right_press(gmx, gmy);
                }
                if use_key_was_down && !down {
                    app.on_use_release();
                }
                use_key_was_down = down;
            }
            if let Some(kb::Bind::Keyboard(k)) = app.key_binds[kb::PICK_ITEM] {
                if window.is_key_pressed(k, minifb::KeyRepeat::No) {
                    app.on_pick_block(window.is_key_down(Key::LeftCtrl));
                }
            }
            // THE F1 HIDE-HUD TOGGLE (vanilla Gui.handleKeybinds's
            // keyToggleGui lane — the `Options.keyToggleGui
            // .consumeClick()` rising edge the `Hud.toggle()` flip
            // answers): the whole HUD layer the flag hides, the world
            // the bare frame the vanilla F1 look keeps. The in_world
            // gate the screen-null keybind law keeps (the menus and
            // the modal screens the vanilla lane never reads, the
            // flag the later frames still honor).
            if window.is_key_pressed(Key::F1, minifb::KeyRepeat::No) {
                app.on_toggle_gui_key();
            }
            // THE F2 SCREENSHOT (vanilla Minecraft.handleKeybinds's
            // keyScreenshot lane — the `Options.keyScreenshot
            // .consumeClick()` rising edge the Screenshot.grab walk
            // answers): the request the flag raises, the render site
            // below the grab answers (the fresh frame the PNG writes,
            // the chat message the consumer tail keeps). minifb has
            // no edge API, the press is read per frame.
            if window.is_key_pressed(Key::F2, minifb::KeyRepeat::No) {
                app.on_screenshot_key();
            }
            // THE F5 PERSPECTIVE (vanilla handleKeybinds's
            // keyTogglePerspective lane): the rising edge cycles the
            // three views — first person, third-person back, third-person
            // front (minifb has no edge API, the press is read per frame)
            if window.is_key_pressed(Key::F5, minifb::KeyRepeat::No) {
                app.on_perspective_key();
            }
            // THE F3+2 CHORD (the handleDebugKeys' keyDebugFpsCharts
            // lane — the toggle the getDebugOverlay().toggleFpsCharts()
            // walk answers); the F3+3 chord (the keyDebugNetworkCharts
            // lane — the toggleNetworkCharts walk the getDebugOverlay()
            // answers) the same gate reads: the raise arms the net
            // worker's ping monitor (the command the flag rides), the
            // ping chart the client's own RTT ring draws. The
            // F3+1 PROFILER PIE the toggleProfilerChart lane banks
            // (the F3+1 chord the chart's own flag flips); the F3+4
            // LIGHTMAP VIEW the toggleLightmapTexture lane banks (the
            // chord the corner box draws)
            if f3_down && window.is_key_pressed(Key::Key1, minifb::KeyRepeat::No) {
                app.on_profiler_chart_key();
            }
            if f3_down && window.is_key_pressed(Key::Key2, minifb::KeyRepeat::No) {
                app.on_fps_charts_key();
            }
            if f3_down && window.is_key_pressed(Key::Key3, minifb::KeyRepeat::No) {
                app.on_network_charts_key();
            }
            // THE F3+4 LIGHTMAP VIEW (the handleDebugKeys'
            // keyDebugLightmapTexture lane — the toggleLightmapTexture
            // walk the getDebugOverlay() answers): the raise the
            // overlay forces visible AND zeroes the fps + network
            // chart flags (the audited mutual-exclusion putfield pair)
            if f3_down && window.is_key_pressed(Key::Key4, minifb::KeyRepeat::No) {
                app.on_lightmap_view_key();
            }
            // THE F3+A RELOAD CHUNKS (the handleDebugKeys' FIRST lane —
            // the keyDebugReloadChunk arm pc 101 the hdk_262.txt walk
            // banks, the ladder's own head the pc order speaks: 101 <
            // 130 hitboxes < 199 clearChat < 229 borders < 298
            // tooltips < 351 copy. The `levelExtractor.allChanged()`
            // walk the mesh store rebuilds — the stale mesh the
            // chat-open refresh's screen gate ships the repair NOW
            // wears — the yellow `debug.reload_chunks.message` row the
            // debugFeedbackTranslated walk serves)
            if f3_down && window.is_key_pressed(Key::A, minifb::KeyRepeat::No) {
                app.on_reload_chunks_key();
            }
            // THE F3+G CHUNK BORDERS (the debug-entry toggle the audited
            // refreshRendererList gate serves — the enabled entry the
            // renderer list keeps independent of the overlay's own
            // visibility, the borders the world draw persists)
            if f3_down && window.is_key_pressed(Key::G, minifb::KeyRepeat::No) {
                app.on_chunk_borders_key();
            }
            // THE F3+B ENTITY HITBOXES (the handleDebugKeys'
            // keyDebugShowHitboxes lane — the toggleStatus(
            // ENTITY_HITBOXES) verdict the refreshRendererList tail
            // serves, the boxes the world draw persists the same
            // entry persistence the borders keep)
            if f3_down && window.is_key_pressed(Key::B, minifb::KeyRepeat::No) {
                app.on_hitboxes_key();
            }
            // THE F3+D CLEAR CHAT (the handleDebugKeys'
            // keyDebugClearChat lane — the getChat().clearMessages(false)
            // walk the probe's clearMessages(Z) body answers: the
            // display rows the three unconditional clears serve, the
            // input history the false arg keeps)
            if f3_down && window.is_key_pressed(Key::D, minifb::KeyRepeat::No) {
                app.on_clear_chat_key();
            }
            // THE F3+H ADVANCED TOOLTIPS (the handleDebugKeys'
            // keyDebugShowAdvancedTooltips lane — the options flag the
            // flip serves, the save() call the chord's own write wears,
            // the yellow feedback row the chat the lang words speak)
            if f3_down && window.is_key_pressed(Key::H, minifb::KeyRepeat::No) {
                app.on_advanced_tooltips_key();
            }
            // THE F3+I COPY RECREATE COMMAND (the handleDebugKeys'
            // keyDebugCopyRecreateCommand lane — the
            // `copyRecreateCommand(hasPermission, !shift)` call the
            // gate chain serves, the /setblock or /summon string the
            // clipboard store keeps, the yellow copied-word row the
            // chat the lang keys speak)
            if f3_down && window.is_key_pressed(Key::I, minifb::KeyRepeat::No) {
                app.on_copy_recreate_command_key();
            }
            // THE F3+N CYCLE SPECTATOR (the handleDebugKeys'
            // keyDebugSpectate lane — the `matches` arm pc 420 the
            // spectate_209.py walk banks, the window the pc order
            // keeps: 351 copyRecreate < 420 spectate < 557
            // switchGameMode. The no-permission arm the error word
            // speaks, the cycle the SPECTATOR/previous packet sends,
            // the used flag ALL arms bank)
            if f3_down && window.is_key_pressed(Key::N, minifb::KeyRepeat::No) {
                app.on_cycle_spectator_key();
            }
            // THE F3+F6 DEBUG OPTIONS (the handleDebugKeys'
            // keyDebugDebugOptions lane — the `matches` arm pc 650 the
            // debugopt_213.py walk banks, the seat the pc order keeps:
            // 557 switchGameMode < 651 debugOptions < 749 focusPause.
            // The no-word lane the instanceof/interrupt arms serve —
            // the open screen the second tap closes, the interrupt gate
            // the DebugOptionsScreen opens, the used flag ALL arms
            // bank)
            if f3_down && window.is_key_pressed(Key::F6, minifb::KeyRepeat::No) {
                app.on_debug_options_key();
            }
            // THE F3+P FOCUS-PAUSE TOGGLE (the 26.2 debug entry the
            // key.debug.focusPause binding wears — the
            // options.pauseOnLostFocus the flip serves, the focus
            // law's own gate the option reads, the debug.pause_focus
            // strings the vanilla lang banks)
            if f3_down && window.is_key_pressed(Key::P, minifb::KeyRepeat::No) {
                app.on_focus_pause_key();
            }
            // THE F3+S DUMP DYNAMIC TEXTURES (the handleDebugKeys'
            // keyDebugDumpDynamicTextures lane — the `matches` arm pc
            // 802 the silentlanes_212.py walk banks, the seat the pc
            // order keeps: 749 focusPause < 802 dumpDynamicTextures <
            // 905 reloadResourcePacks. The no-gate lane the body
            // serves — the screenshots/debug sheets the writeAsPNG
            // law writes, the yellow saved-word row the chat the
            // UNDERLINE arg speaks, the flag the walk banks
            // regardless)
            if f3_down && window.is_key_pressed(Key::S, minifb::KeyRepeat::No) {
                app.on_dump_dynamic_textures_key();
            }
            // THE F3+F4 CHORD (the handleDebugKeys' keyDebugSwitchGameMode
            // lane — the `matches` arm the level/screen/canSwitchGameMode
            // chain guards opens the GameModeSwitcherScreen, the default
            // hover the getDefaultSelected law answers)
            if f3_down && window.is_key_pressed(Key::F4, minifb::KeyRepeat::No) {
                app.on_open_game_mode_switcher();
            }
            // THE F3+T RELOAD RESOURCE PACKS (the handleDebugKeys'
            // keyDebugReloadResourcePacks lane — the `matches` arm pc
            // 905 the copyloc_207.py lane-map scan banks, the seat the
            // pc order keeps: 749 focusPause < 905 reloadResourcePacks
            // < 1004 copyLocation. The no-gate lane the unconditional
            // body serves — the yellow `Reloaded resource packs` word
            // row the chat speaks, the splash store the file re-read
            // re-serves, the flag the no-gate walk banks regardless)
            if f3_down && window.is_key_pressed(Key::T, minifb::KeyRepeat::No) {
                app.on_reload_resource_packs_key();
            }
            // THE F3+C COPY LOCATION (the handleDebugKeys'
            // keyDebugCopyLocation lane — the `matches` arm pc 1004 the
            // copyloc_207.py walk banks, the ladder's tail the pc order
            // keeps: 749 focusPause < 1004 copyLocation < 1164
            // dumpVersion. The `/execute in %s run tp @s %.2f %.2f
            // %.2f %.2f %.2f` string the clipboard store keeps, the
            // yellow copied-word row the chat the lang key speaks, the
            // player-null gate the body's Option the flag never banks)
            if f3_down && window.is_key_pressed(Key::C, minifb::KeyRepeat::No) {
                app.on_copy_location_key();
            }
            // THE F3+V DUMP VERSION (the handleDebugKeys'
            // keyDebugDumpVersion lane — the `matches` arm pc 1163 the
            // dumpver_214.py walk banks, the ladder's tail the pc order
            // keeps: 1004 copyLocation < 1164 dumpVersion < 1201+ the
            // charts the silence keeps. The header word the
            // debugFeedbackTranslated walk sends, the nine rows the
            // VersionCommand.dumpVersion consumer's yellow channel
            // speaks, the flag the walk banks)
            if f3_down && window.is_key_pressed(Key::V, minifb::KeyRepeat::No) {
                app.on_dump_version_key();
            }
            // THE MIDDLE-CLICK PICK (vanilla handleKeybinds's keyPickItem
            // lane — the middle button the keybind maps, the
            // `Minecraft.pickBlockOrEntity` walk the loop answers): the
            // rising edge picks the crosshair's block into the inventory
            // (the Ctrl modifier rides the packet's includeData slot —
            // the same key the sprint/Q gates read, the vanilla's own
            // dual use). minifb has no edge API, the press is tracked
            // like the left/right pair above. THE STORE'S OWN BIND the
            // lane reads (the DEFAULT wiring the MOUSE 2 code keeps, the
            // keyboard rebind the key lane above serves)
            let middle_down = window.get_mouse_down(minifb::MouseButton::Middle)
                && app.key_binds[kb::PICK_ITEM]
                    == Some(kb::Bind::Mouse(minifb::MouseButton::Middle));
            if middle_down && !was_middle_down {
                // THE SPECTATOR'S ACTION KEY (javap Minecraft
                // .handleKeybinds pcs 617-653 — the keySpectatorHotbar
                // loop the `player.isSpectator()` verdict answers: the
                // key the Options <init> bytecode 3208-3226 binds MOUSE
                // button 2 — the MIDDLE button the keyPickItem maps
                // TOO —, the `spectatorGui.onHotbarActionKeyPressed()`
                // the loop speaks; the pick lane the spectator verdict
                // keeps silent — the handlePickItemFromBlock walk the
                // packet alone carries, the server the spectator's
                // refusal answers, the offline prediction the
                // spectator's own silence wears)
                if app.game_mode == crate::screens::GameMode::Spectator {
                    app.spectator_on_action_key();
                } else {
                    app.on_pick_block(window.is_key_down(Key::LeftCtrl));
                }
            }
        }
        // THE MIDDLE PRESS'S EDGE (the tracker the pick lane and the
        // container screens' own clone lane share — the update the
        // EVERY frame speaks: the screen lane's honest rising edge the
        // chat-closed frames the old in-world-only update never
        // served — the held middle press the once-per-press walk
        // keeps, the per-frame re-fire the tracker's stale false
        // never serves)
        was_middle_down = middle_down;
        // THE DEBUG MODIFIER'S OWN RELEASE (the keyDebugModifier
        // keyReleased law — hoisted out of the in-world block: the open
        // SWITCHER the walk eats first (the apply+close the screen's own
        // keyReleased arm serves), the in-world release the
        // overlay-toggle flag walk answers, and the OTHER screens the
        // vanilla Screen.keyReleased law keeps silent — the tracking the
        // stale flag the next in-world frame re-reads honestly)
        if f3_was_down
            && !f3_down
            && (in_world || app.screen == crate::screens::ScreenKind::GameModeSwitcher)
        {
            app.on_debug_modifier_released();
        }
        // THE SWITCHER'S OWN F4 CYCLE (the open screen's keyPressed walk
        // — the keyDebugSwitchGameMode match the getNext law cycles, the
        // open chord's rising edge the closed state alone consumes: the
        // two lanes the exclusive screen states never double-fire)
        if app.screen == crate::screens::ScreenKind::GameModeSwitcher
            && window.is_key_pressed(Key::F4, minifb::KeyRepeat::No)
        {
            app.on_game_mode_switcher_cycle();
        }
        // THE DEBUG OPTIONS' OWN SECOND TAP (the open screen's
        // keyPress walk — the handleDebugKeys lane runs while ANY
        // screen is open the keyDebugModifier.isDown gate keeps, the
        // `instanceof DebugOptionsScreen` arm the onClose ride
        // serves: the rising edge the in-world arm's exclusive
        // screen state the double-fire never wears — the
        // debugopt_213.py walk the pc 921-958 follow-up banks)
        if app.screen == crate::screens::ScreenKind::DebugOptions
            && f3_down
            && window.is_key_pressed(Key::F6, minifb::KeyRepeat::No)
        {
            app.on_debug_options_key();
        }
        f3_was_down = f3_down;
        // THE SCROLL WHEEL (vanilla `MouseHandler.onScroll`'s own law —
        // the event the frame thread answers EVERY frame, the SCREEN
        // arm the bytecode 121-195 keeps first): a CONTAINER screen's
        // wheel folds into the screen's own mouseScrolled walk
        // ([`crate::screens::App::on_container_scroll`] — the
        // hovered-slot + itemSlotMouseActions chain), the OTHER screens
        // (the pause, the menus) the dispatch's `pop` silences. The
        // SCREEN-NULL arm (the hotbar cycle — the MouseHandler's own
        // ScrollWheelHandler fold, bytecode 198+) only the in-world
        // screen rides: the accumulator the pause screen never
        // advances. The poll consumes
        // the event HERE every frame — the dropped delta the x11
        // backend's per-frame clear kept silent, the explicit poll keeps
        // the law honest (the screen-open wheel never leaks a stale
        // hotbar step).
        if let Some((sdx, sdy)) = window.get_scroll_wheel() {
            // THE FOLD (javap MouseHandler.onScroll pcs 67-103 — the
            // 262 dump banks): the discrete the signum the raw delta
            // answers, the sensitivity the `dmul` the BOTH axes
            // multiplies — the folded pair the WHOLE dispatch rides
            // (the screen arm's mouseScrolled the folded doubles take,
            // the screen-null arm the scrollWheelHandler the same pair
            // feeds; [`App::fold_scroll`] the stores the 227 round
            // wore reads). The fold the poll answers ONCE — the lanes
            // the folded doubles answer, the raw deltas the dispatch
            // never re-serves.
            let (fdx, fdy) = app.fold_scroll(sdx as f64, sdy as f64);
            if app.chat_open {
                // THE CHAT SUGGESTIONS' OWN SCROLL (the
                // SuggestionsList.mouseScrolled walk — the contained
                // rect the offset window folds, the outside the false
                // keeps; the open chat the hotbar/container arms never
                // reach — the in_world gate the chat-open exclude
                // already keeps)
                app.on_chat_scroll(fdx, fdy, gmx, gmy);
            } else if in_world {
                app.on_hotbar_scroll(fdx, fdy);
            } else if matches!(
                app.screen,
                crate::screens::ScreenKind::Chest | crate::screens::ScreenKind::Inventory
            ) {
                app.on_container_scroll(fdx, fdy, gmx, gmy);
            } else if app.screen == crate::screens::ScreenKind::Creative {
                // THE PICKER'S OWN SCROLL (the mouseScrolled walk's
                // creative arm — the delta / scrollableRows subtraction
                // the scrollTo refill rides)
                app.on_creative_scroll(fdy);
            } else if app.screen == crate::screens::ScreenKind::Merchant {
                // THE MERCHANT'S OWN SCROLL (the mouseScrolled walk's
                // villager arm — the `(int)((double) scrollOff - delta)`
                // fold the [0, size-7] clamp wears, the canScroll gate
                // the ≤7 bank keeps)
                app.on_merchant_scroll(fdy);
            } else if app.screen == crate::screens::ScreenKind::KeyBinds {
                // THE KEY BINDS LIST'S OWN SCROLL (the mouseScrolled
                // walk the AbstractScrollArea serves — the amount the
                // [`App::on_kb_scroll`] the wheel's own step wears, the
                // band the render's own 30-top/28-footer law keeps)
                app.on_kb_scroll(fdy, height as i32 / 2);
            } else if app.screen == crate::screens::ScreenKind::DebugOptions {
                // THE DEBUG OPTIONS LIST'S OWN SCROLL (the mouseScrolled
                // walk the OptionList serves — the amount the
                // [`App::on_debug_options_scroll`] the wheel's own step
                // wears, the 45-row bank the visible window the clip
                // answers)
                app.on_debug_options_scroll(fdy, height as i32 / 2);
            }
        }
        // THE FIXED CLOCK SPENDS (vanilla `Minecraft.runTick`'s own
        // while loop): the accrued wall time becomes whole 50ms game
        // ticks (the catch-up cap holds a stalled machine — the game
        // logic runs 20 TPS like vanilla, never 3x fast with the render
        // rate), the sub-tick remainder rides THIS frame's render as
        // the partial tick (the body/mob/particle interpolation folds)
        let t_input_end = std::time::Instant::now();
        let now = std::time::Instant::now();
        tick_acc_ms += (now - t_clock).as_secs_f64() * 1000.0;
        t_clock = now;
        let (ticks, rem) = crate::screens::ticks_due(tick_acc_ms);
        tick_acc_ms = rem;
        for _ in 0..ticks {
            app.update();
        }
        app.partial_tick = (rem / crate::screens::MILLIS_PER_TICK) as f32;
        let t_tick_end = std::time::Instant::now();
        // dispatch newly requested server-list pings to worker threads
        for req in &app.net_requests[net_seen..] {
            let tx = net_tx.clone();
            let id = req.id;
            let host = req.host.clone();
            let port = req.port;
            std::thread::spawn(move || {
                let res = mc_protocol::ping(&host, port)
                    .map(|r| crate::screens::PingInfo {
                        motd: r.motd,
                        version: r.version_name,
                        ping_ms: r.latency_ms.min(i32::MAX as u128) as i32,
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((id, res)); // receiver may be gone at shutdown
            });
        }
        net_seen = app.net_requests.len();
        // snapshot the new requests first (the dispatch loop attaches the
        // live-session flags — a mutable borrow of the app)
        let dispatched: Vec<(u64, String, u16)> = app.login_requests[login_seen..]
            .iter()
            .map(|r| (r.id, r.host.clone(), r.port))
            .collect();
        login_seen = app.login_requests.len();
        for (id, host, port) in dispatched {
            let tx = login_tx.clone();
            let live_tx = live_tx.clone();
            // the live session's stop flag: the App flips it when the join
            // is cancelled, superseded or quit — the worker checks it
            // between packets and closes the socket (like the vanilla
            // client's disconnect; no ghost client lingers on the server)
            let run = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            app.attach_live_run(id, std::sync::Arc::clone(&run));
            // the container command lane: the frame thread's slot clicks
            // and the player's own close echo ride into the worker's
            // drain (the session's send path — see run_join)
            let (click_tx, click_rx) =
                std::sync::mpsc::channel::<crate::world_view::ContainerCommand>();
            app.attach_live_clicks(click_tx);
            // the chat line lane: the worker's chat intercept (the
            // system/player chat lines the pump carries) ships each
            // display line through — the frame thread's drain lands
            // every line into the App's display queue (the fade the
            // same 200-tick law rides), the view cadence never gates
            // the promptness the chat lane keeps
            let chat_tx = chat_tx.clone();
            let suggestion_tx = suggestion_tx.clone();
            let commands_tx = commands_tx.clone();
            let stats_tx = stats_tx.clone();
            std::thread::spawn(move || {
                run_join(
                    id,
                    host,
                    port,
                    tx,
                    live_tx,
                    click_rx,
                    chat_tx,
                    suggestion_tx,
                    commands_tx,
                    stats_tx,
                    run,
                )
            });
        }
        while let Ok((id, res)) = net_rx.try_recv() {
            app.ping_finished(id, res);
        }
        while let Ok((id, res)) = login_rx.try_recv() {
            app.login_finished(id, res);
        }
        // the live view: refreshed world windows swap in (a re-sent chunk
        // replaces its column on screen, a teleport re-anchors the view);
        // a session death while in the network world lands on the
        // Disconnect screen, exactly like the original's kick
        while let Ok(upd) = live_rx.try_recv() {
            match upd {
                Ok((
                    world,
                    camera,
                    biome,
                    container,
                    held,
                    hotbar,
                    health,
                    mobs,
                    boats,
                    arrows,
                    thrown,
                    fireworks,
                    voices,
                    world_voices,
                    arrow_syncs,
                    firework_syncs,
                    sidebar,
                    player_list,
                    ride,
                    inv_slots,
                    inv_bundles,
                    inv_state_id,
                    inv_carried,
                    inv_pop_flash,
                    inv_potion_kinds,
                    inv_carried_potion_kind,
                    ping_samples,
                    bw_samples,
                    tick_samples,
                    mode_word,
                    permission_word,
                    abilities_word,
                    growth_events,
                    in_block_growth_events,
                    smash_attack_events,
                    kinetic_hit_events,
                    wax_events,
                    gateway_spawn_events,
                    dragon_growl_events,
                    electric_spark_events,
                    sculk_charge_events,
                    sculk_shriek_events,
                    brush_complete_events,
                    egg_crack_events,
                    trial_spawn_events,
                    trial_detect_events,
                    trial_eject_events,
                    vault_events,
                    trial_ominous_events,
                    cobweb_events,
                    break_events,
                    shoot_smoke_events,
                    white_smoke_events,
                    firework_explode_events,
                    thrown_shatter_events,
                    dragon_fireball_splash_events,
                    water_evaporating_events,
                    composter_fill_events,
                    smoke_voice_events,
                    end_portal_frame_fill_events,
                    dripstone_drip_events,
                    eye_of_ender_shatter_events,
                    dragon_block_break_events,
                    dispenser_dispense_events,
                    dispenser_fail_launch_events,
                    firework_shoot_events,
                    fire_extinguish_events,
                    jukebox_events,
                    fixed_voice_events,
                    hostile_voice_events,
                    pitch_draw_voice_events,
                    neutral_voice_events,
                    wind_charge_shoot_events,
                    portal_travel_events,
                    splash_events,
                    mob_spawn_events,
                )) => {
                    app.live_view_updated(world, camera, biome, container);
                    // THE GAME-MODE ECHO'S OWN BANK (the audited
                    // setLocalMode walk the installer wears — the
                    // previous bank, the mode bank, the abilities
                    // re-grant; the unchanged word the idempotent acmp
                    // keeps silent)
                    app.live_game_mode_updated(mode_word);
                    // THE PERMISSION ECHO'S OWN BANK (the audited
                    // setPermissions walk the installer wears — the
                    // entity-event 24..28 word the level re-banks, the
                    // gamemaster ask the creative gate re-answers; the
                    // unchanged word the idempotent acmp keeps silent)
                    app.live_permission_level_updated(permission_word);
                    // THE ABILITIES ECHO'S OWN BANK (the audited
                    // handlePlayerAbilities walk the installer wears —
                    // the server's word the flying state re-banks, the
                    // Body-owned fields the trio speaks)
                    app.live_abilities_updated(abilities_word);
                    // the ping chart's lane beside the world's: the RTT
                    // snapshot the net worker's ring keeps lands verbatim
                    // (the chart's columns the newest belief re-draws)
                    app.live_ping_updated(ping_samples);
                    // the bandwidth chart's lane beside it: the
                    // bytes-per-tick snapshot the monitor's drain logs
                    // lands verbatim (the log-scale bars the wire's own
                    // traffic speaks)
                    app.live_bandwidth_updated(bw_samples);
                    // the TPS chart's lane beside them: the
                    // four-dimension tick snapshot the debug-sample
                    // lane's ring keeps lands verbatim (the stacked
                    // bars the wire's own tick re-draws)
                    app.live_tick_samples_updated(tick_samples);
                    // the ride's lane beside the world's: the carried
                    // position the vehicle's own snapshot keeps (the
                    // mount snap + the seat the projection walked)
                    app.live_ride_updated(ride);
                    // the hand's lane beside the world's: the selected
                    // hotbar stack's model loads on change (the reload
                    // key makes the refresh cadence cheap)
                    app.live_held_updated(held);
                    // the HUD's lane beside the hand's: the whole row
                    // lands verbatim (the icons and the counts render
                    // over the hotbar sprite, the emptiness skipped)
                    app.live_hotbar_updated(hotbar);
                    // the hearts' lane beside the row's: the vitals
                    // land verbatim (the flash, the death message and
                    // all — the health row speaks the store)
                    app.live_health_updated(health);
                    // the mob lane beside the vitals': the wire's own
                    // population lands verbatim (the server's poses the
                    // lerpTo law walks — the zombies the server spawned
                    // render at its word)
                    app.live_mobs_updated(mobs);
                    // the boat lane beside the mob lane's: the hulls the
                    // SERVER spawned land verbatim (the wood-textured
                    // models the submit render draws — the ride lane's
                    // own vehicle the camera sits in)
                    app.live_boats_updated(boats);
                    // the net-arrow lane beside the boat lane's: the
                    // spawns and the despawns the wire's own population
                    // speaks (the fresh id the spawn word builds, the
                    // missing id drops — the sim the client's own tick
                    // owns between the refreshes)
                    app.live_net_arrows_updated(arrows);
                    // the net-thrown lane beside the net-arrow lane's:
                    // the spawns and the despawns the wire's own
                    // population speaks (the fresh id the spawn word
                    // builds, the missing id drops — the arc the
                    // client's own tick owns between the refreshes)
                    app.live_net_thrown_updated(thrown);
                    // the wire-rocket lane beside the net-arrow lane's:
                    // the spawns and the despawns the wire's own
                    // population speaks (the fresh id the spawn word
                    // builds, the missing id drops — the flight the
                    // client's own tick owns between the server's
                    // corrections)
                    app.live_net_fireworks_updated(fireworks);
                    // the arrows' sync lane beside it: the Entity
                    // Position Sync corrections re-pose the sim shots
                    // at the server's word (the near band the transit
                    // keeps, the far band the snap answers)
                    app.live_arrow_syncs_updated(arrow_syncs);
                    // the rockets' sync lane beside it: the same walk
                    // the sim rockets re-pose at the server's word
                    app.live_firework_syncs_updated(firework_syncs);
                    // the voice lane beside the mob lane's: the sounds
                    // the SERVER played for its mobs land at the named
                    // entities (the entity lookup's own gate — the
                    // voice the id doesn't name drops)
                    app.live_voices_updated(voices);
                    // the world's own voice lane beside the mob lane's:
                    // the GLOBAL sounds the server played at a world spot
                    // land at their own positions (the ear's distance law
                    // the packet's own spot feeds — no entity lookup)
                    app.live_world_voices_updated(world_voices);
                    // the growth effect's lane beside the world's: the
                    // bone-meal words the server's use broadcast land at
                    // their own anchors (the burst the render lane's own
                    // law folds — the happy sparkles the vanilla client
                    // answers the same packet with)
                    app.live_growth_events_updated(growth_events);
                    // the in-block growth effect's lane beside the
                    // growth's: the 2011/2012 words the server's own
                    // pollinator and egg-lay broadcast land at their own
                    // anchors (the shape read + the in-block burst the
                    // render lane's own law folds — the happy sparkles
                    // the vanilla client answers the same packet with)
                    app.live_in_block_growth_events_updated(in_block_growth_events);
                    // the smash-attack effect's lane beside the growth's:
                    // the 2013 words the server's own mace broadcasts
                    // land at their own anchors (the anchor cell's own
                    // state the gate read answers — the air and the
                    // moving piston the null verdict keeps — the
                    // dust-pillar burst the two loops the thirds and
                    // two-thirds bounds keep, the vanilla client answers
                    // the same packet with)
                    app.live_smash_attack_events_updated(smash_attack_events);
                    // the kinetic-hit lane beside the smash's: the byte-2
                    // words the server's own stab contacts broadcast land
                    // at the attacker's own ear (the onKineticHit law the
                    // throttle + the held-spear gate + the local hit
                    // voice keep — the vanilla client answers the same
                    // event with)
                    app.live_kinetic_hit_events_updated(kinetic_hit_events);
                    // the wax trio's lane beside the smash's: the
                    // 3003/3004/3005 words the server's own honeycomb
                    // and axe broadcast land at their own anchors (the
                    // six-face burst the render lane's own law folds —
                    // the 3003 voice the burst's tail banks, the
                    // vanilla client answers the same packet with)
                    app.live_wax_events_updated(wax_events);
                    // the gateway-spawn effect's lane beside the wax's:
                    // the 3000 words the server's own dragon fight
                    // broadcasts land at their own anchors (the
                    // invisible seed the 8-tick / 6-child emitter walk
                    // banks — the 16-frame explosion bank the children
                    // ride — plus the `block.end_gateway.spawn`
                    // 10.0-volume voice the random pitch chain carries,
                    // the vanilla client answers the same packet with)
                    app.live_gateway_spawn_events_updated(gateway_spawn_events);
                    // the ender-dragon growl effect's lane beside the
                    // gateway's: the 3001 words the plugins/older
                    // servers broadcast land at their own anchors (the
                    // ONE `entity.ender_dragon.growl` 64.0-volume voice
                    // the pitch band [0.8, 1.1] keeps — the vanilla
                    // client answers the same packet with)
                    app.live_dragon_growl_events_updated(dragon_growl_events);
                    // the electric-spark effect's lane beside the
                    // gateway's: the 3002 words the server's own
                    // lightning broadcasts land at their own anchors
                    // (the axis/faces branch split the data word arms
                    // — the along-axis 10..19 walk the 0..2 words
                    // bank, the six-face 3..5-per-face walk the
                    // negative/overflow words keep — the glow sprite
                    // the pair shares, the vanilla client answers the
                    // same packet with)
                    app.live_electric_spark_events_updated(electric_spark_events);
                    // the sculk-charge effect's lane beside the spark's:
                    // the 3006 words the server's own spreader broadcasts
                    // land at their own anchors (the data word's own
                    // split the case body speaks — the pop arm the
                    // count <= 0 words ride, the gated voice + the face
                    // walk the count > 0 words keep, the full-block
                    // verdict the state read banks, the vanilla client
                    // answers the same packet with)
                    app.live_sculk_charge_events_updated(sculk_charge_events);
                    // the sculk-shriek effect's lane beside the
                    // charge's: the 3007 words the server's own
                    // shrieker broadcasts land at their own anchors
                    // (the ten-delayed ring the case body speaks — the
                    // staggered launch the i*5 delays ride, the
                    // waterlogged gate the muted arm keeps — the
                    // vanilla client answers the same packet with)
                    app.live_sculk_shriek_events_updated(sculk_shriek_events);
                    // the brush-complete effect's lane beside the
                    // shriek's: the 3008 words the server's own brush
                    // completion broadcasts land at their own anchors
                    // (the completed voice the brushable verdict arms —
                    // the 1.0/1.0 fixed fold the case body speaks — and
                    // the destroy burst the both-branches walk wears,
                    // the vanilla client answers the same packet with)
                    app.live_brush_complete_events_updated(brush_complete_events);
                    // the egg-crack effect's lane beside the brush's:
                    // the 3009 words the server's own sniffer egg
                    // placement broadcasts land at their own anchors
                    // (the six-face crack burst the
                    // `spawnParticlesOnBlockFaces` walk wears — the
                    // `UniformInt.of(3, 6)` counts the faces answer,
                    // the vanilla client answers the same packet with)
                    app.live_egg_crack_events_updated(egg_crack_events);
                    // the trial-spawner spawn's lane beside the egg's:
                    // the 3011 words the server's own trial spawners
                    // broadcast land at their own anchors (the
                    // forty-particle burst the
                    // `TrialSpawner.addSpawnParticles` walk wears — the
                    // `bipush 20` loop the SMOKE + flame pairs answer,
                    // the vanilla client answers the same packet with)
                    app.live_trial_spawn_events_updated(trial_spawn_events);
                    // the trial-spawner detect-player's lane beside the
                    // spawn's: the 3013 words the server's own detectors
                    // broadcast land at their own anchors (the voice +
                    // the snowfall the `addDetectPlayerParticles` walk
                    // wears — the `30 + min(amount, 10) * 5` loop the
                    // detected player count arms, the vanilla client
                    // answers the same packet with)
                    app.live_trial_detect_events_updated(trial_detect_events);
                    // the trial-spawner eject family's lane beside the
                    // detect's: the 3014/3017 words the server's own
                    // spawner ejects + vaults broadcast land at their
                    // own anchors (the voice the 3014 word banks + the
                    // forty-particle burst the `addEjectItemParticles`
                    // walk wears — the `bipush 20` loop the SMALL_FLAME
                    // + SMOKE pairs answer, the vanilla client answers
                    // the same packet with)
                    app.live_trial_eject_events_updated(trial_eject_events);
                    // the vault lane beside the eject's: the 3015/3016
                    // words the server's own vaults broadcast land at
                    // their own anchors (the cage bursts + the voices
                    // the case bodies' own draw order keeps — the
                    // vanilla client answers the same packet with)
                    app.live_vault_events_updated(vault_events);
                    // the ominous-activate lane beside the vault's: the
                    // 3020 words the server's own spawner broadcasts land
                    // at their own anchors (the volume-gated voice + the
                    // snowfall + the become-ominous burst the case
                    // body's own order keeps — the vanilla client
                    // answers the same packet with)
                    app.live_trial_ominous_events_updated(trial_ominous_events);
                    // the cobweb-spawn's lane beside the ominous's: the
                    // 3018 words the server's own weaving effect
                    // broadcasts land at their own anchors (the ten-puff
                    // POOF burst + the COBWEB_PLACE voice the case
                    // body's own order keeps — the vanilla client
                    // answers the same packet with)
                    app.live_cobweb_events_updated(cobweb_events);
                    // the block-break effect's lane beside the growth's:
                    // the 2001 words the server's own digs broadcast land
                    // at their own anchors (the break voice + the debris
                    // burst the render lane's own law folds — the sound
                    // + the 4x4x4 grid the vanilla client answers the
                    // same packet with)
                    app.live_break_events_updated(break_events);
                    // the shoot-smoke effect's lane beside the break's:
                    // the 2000 words the server's own dispenser
                    // broadcasts land at their own anchors (the
                    // ten-puff walk the render lane's own law folds —
                    // the facing's smoke the vanilla client answers the
                    // same packet with)
                    app.live_shoot_smoke_events_updated(shoot_smoke_events);
                    // the white-smoke effect's lane beside the smoke's:
                    // the 2010 words the server's own crafter broadcasts
                    // land at their own anchors (the ten-puff walk the
                    // render lane's own law folds — the facing's white
                    // puff the vanilla client answers the same packet
                    // with)
                    app.live_white_smoke_events_updated(white_smoke_events);
                    // the firework-explosion's lane beside the white's:
                    // the byte-17 words the server's own rocket broadcasts
                    // land at their own anchors (the poof burst the render
                    // lane's own law folds — the plain rocket's silence
                    // the vanilla client answers the same packet with)
                    app.live_firework_explode_events_updated(firework_explode_events);
                    // the thrown-shatter's lane beside the firework's:
                    // the byte-3 words the server's own thrown hits
                    // broadcast land at their own anchors (the discard
                    // + the crack burst the render lane's own law folds
                    // — the sim pose the lookup prefers, the vanilla
                    // client answers the same packet with)
                    app.live_thrown_shatter_events_updated(thrown_shatter_events);
                    // the dragon-fireball splash's lane beside the white's:
                    // the 2006 words the server's own fireball broadcasts
                    // land at their own anchors (the 200-puff pool walk the
                    // render lane's own law folds — the gated explode voice
                    // the sound gate's own word arms, the vanilla client
                    // answers the same packet with)
                    app.live_dragon_fireball_splash_events_updated(dragon_fireball_splash_events);
                    app.live_water_evaporating_events_updated(water_evaporating_events);
                    // the composter-fill lane beside the water's: the
                    // 1500 words the server's own composter broadcasts
                    // land at their own anchors (the success bit the
                    // case's own read folds — the voice pick the ternary
                    // speaks, the ten COMPOSTER puffs the loop keeps,
                    // the vanilla client answers the same packet with)
                    app.live_composter_fill_events_updated(composter_fill_events);
                    // the pitched-smoke band's lane beside the water's:
                    // the 1501/1502 words the server's own lava and
                    // torch broadcasts land at their own anchors (the
                    // pitched voice the cp folds speak, the smoke puffs
                    // the loops keep — the fizz's eight LARGE_SMOKE at
                    // the +1.2 lift, the burnout's five SMOKE at the
                    // 0.2..0.8 corner bands, the vanilla client answers
                    // the same packet with)
                    app.live_smoke_voice_events_updated(smoke_voice_events);
                    // the end-portal-frame fill's lane beside the
                    // pitched smoke's: the 1503 words the server's own
                    // ender-eye placements broadcast land at their own
                    // anchors (the fixed voice the `fconst_1` pair
                    // speaks, the sixteen SMOKE puffs the 0.3125..0.6875
                    // xz band the (5.0 + rnd × 6.0) / 16.0 folds keep at
                    // the +0.8125 lift — the vanilla client answers the
                    // same packet with)
                    app.live_end_portal_frame_fill_events_updated(end_portal_frame_fill_events);
                    // the dripstone-drip's lane beside the frame fill's:
                    // the 1504 words the server's own fluid-transfer
                    // walks broadcast land at their own anchors (the
                    // stalactite gate the model's own resolution spoke —
                    // the refused cells the lane never saw — the hang
                    // drop the position folds place, the vanilla client
                    // answers the same packet with)
                    app.live_dripstone_drip_events_updated(dripstone_drip_events);
                    // the eye-of-ender shatter's lane beside the water's:
                    // the 2003 words the server's own ender signal
                    // broadcasts land at their own anchors (the shard
                    // loop + portal ring walk the render lane's own law
                    // folds at the block center — the two puffs per step
                    // the ring's own body speaks, the vanilla client
                    // answers the same packet with)
                    app.live_eye_of_ender_shatter_events_updated(eye_of_ender_shatter_events);
                    app.live_dragon_block_break_events_updated(dragon_block_break_events);
                    // the dispenser-dispense voice's lane beside the
                    // dragon's: the 1000 words the server's own dispenser
                    // broadcasts land at their own anchors (the click
                    // voice the sound lane's own law folds at the block
                    // center — the fixed 1.0/1.0 pair the `fconst_1`
                    // bytecode pair speaks, the vanilla client answers
                    // the same packet with)
                    app.live_dispenser_dispense_events_updated(dispenser_dispense_events);
                    // the dispenser band's pitched pair's lane beside the
                    // dispenser dispense's: the 1001/1002 words the
                    // server's own fail branches and projectile launches
                    // broadcast land at their own anchors (the fail's
                    // click and the launch's bow the sound lane's own law
                    // folds at the block center — the fixed 1.0/1.2 pair
                    // the `fconst_1`/`ldc1` bytecode pairs speak, the
                    // vanilla client answers the same packets with)
                    app.live_dispenser_fail_launch_events_updated(dispenser_fail_launch_events);
                    // the firework-shoot's lane beside the dispenser
                    // pair's: the 1004 words the server's own
                    // firework-rocket dispense broadcasts land at their
                    // own anchors (the raised-pitch voice the sound
                    // lane's own law folds at the block center — the
                    // fixed 1.0/1.2 pair the `fconst_1`/`ldc1` bytecode
                    // pairs speak, the vanilla client answers the same
                    // packet with)
                    app.live_firework_shoot_events_updated(firework_shoot_events);
                    // the fire-extinguish voice's lane beside the
                    // firework's: the 1009 words the server's own fire
                    // broadcasts land at their own anchors (the
                    // data-picked pitched voice the sound lane's own law
                    // folds at the block center — the head branch's
                    // 0.5F/2.6±0.8 hiss and the tail branch's
                    // 0.7F/1.6±0.4 the branch bodies speak, the vanilla
                    // client answers the same packet with)
                    app.live_fire_extinguish_events_updated(fire_extinguish_events);
                    // the jukebox pair's lane beside the extinguish
                    // voice's: the 1010/1011 words the server's own
                    // jukeboxes broadcast land at their own anchors (the
                    // tracked record's start/stop + the now-playing line
                    // the render lane's own law folds at the block
                    // center — the RECORDS 4.0/1.0 pair the
                    // forJukeboxSong walk speaks, the vanilla client
                    // answers the same packets with)
                    app.live_jukebox_events_updated(jukebox_events);
                    // the fixed-voice shelf's lane beside the
                    // dispenser's: the 1033/1034/1035/1049/1050 words the
                    // server's own chorus flowers, brewing stand and
                    // crafter broadcast land at their own anchors (the
                    // five fixed voices the sound lane's own law folds at
                    // the block center — the fixed 1.0/1.0 pair the
                    // `fconst_1` bytecode pairs speak, the vanilla client
                    // answers the same packets with)
                    app.live_fixed_voice_events_updated(fixed_voice_events);
                    // the hostile-voice shelf's lane beside the fixed
                    // voices': the 1019/1020/1021/1022 words the server's
                    // own door-break goal and wither broadcast land at
                    // their own anchors (the doubled-gain voices the
                    // case bodies' own walk keeps — the vanilla client
                    // answers the same packet with)
                    app.live_hostile_voice_events_updated(hostile_voice_events);
                    // the one-draw pitch shelf's lane beside the hostile
                    // voices': the 1029/1030/1031/1039/1042/1043/1044/
                    // 1045/1046/1047/1052 words the server's own anvils,
                    // phantom, grindstone, lectern, smithing tables,
                    // cauldrons and falling blocks broadcast land at
                    // their own anchors (the gentle-pitch voices the
                    // single nextFloat draw keeps — the [0.9, 1.0] band
                    // the 0.1F scale speaks, the vanilla client answers
                    // the same packet with)
                    app.live_pitch_draw_voice_events_updated(pitch_draw_voice_events);
                    // the neutral-voice shelf's lane beside the gentle
                    // band's: the 1025 word the server's own bats
                    // broadcast lands at its own anchor (the wingbeat
                    // whisper the pitch pair keeps — the 0.05F volume
                    // the ldc2_w speaks, the vanilla client answers the
                    // same packet with)
                    app.live_neutral_voice_events_updated(neutral_voice_events);
                    // the wind-charge-shoot lane beside the neutral
                    // shelf's: the 1051 word the server's own dispensers
                    // broadcast lands at its own anchor (the fdiv-pitched
                    // throw voice the 0.4F/(nf*0.4F+0.8F) law keeps — the
                    // 0.5F volume the ldc speaks, the vanilla client
                    // answers the same packet with)
                    app.live_wind_charge_shoot_events_updated(wind_charge_shoot_events);
                    // the portal-travel lane beside the wind-charge's:
                    // the 1032 word the server's own teleports broadcast
                    // lands (the local ambience the listener ride keeps —
                    // the 0.25F volume the ldc speaks, the pitch draw the
                    // 0.4F scale gives, the vanilla client answers the
                    // same packet with)
                    app.live_portal_travel_events_updated(portal_travel_events);
                    // the splash-potion effect's lane beside the smoke's:
                    // the 2002/2007 words the server's own potion impacts
                    // broadcast land at their own anchors (the shard burst
                    // + the spell ring + the glass voice the render lane's
                    // own law folds — the potion's splash the vanilla
                    // client answers the same packet with)
                    app.live_splash_events_updated(splash_events);
                    // the spawn cloud's lane beside the splash's: the
                    // 2004 words the server's own spawner broadcasts land
                    // at their own anchors (the twenty SMOKE + FLAME
                    // pairs the render lane's own law folds — the
                    // spawner's puff the vanilla client answers the same
                    // packet with)
                    app.live_mob_spawn_events_updated(mob_spawn_events);
                    // the scoreboard's lane beside the voices': the
                    // SIDEBAR slot's belief lands verbatim (the rows the
                    // projection sorted and capped — the HUD renders it
                    // while the slot speaks, nothing while it doesn't)
                    app.live_sidebar_updated(sidebar);
                    // the tab's lane beside the sidebar's: the TAB
                    // overlay's projection lands verbatim (the listed
                    // rows the comparator sorted and capped — the
                    // held-key gate renders it, nothing while the key
                    // sleeps)
                    app.live_player_list_updated(player_list);
                    // the window-0 store's lane beside the chest's: the
                    // player's own inventory the screen's live store
                    // projection rides (the slots the wire spoke, the
                    // bundle rows the patches carry — the ownership
                    // gate the chest's live window keeps); the
                    // revision and the cursor ride beside them — the
                    // click lane's own echo inputs
                    app.live_inventory_updated(inv_slots, inv_bundles, inv_state_id, inv_carried);
                    // THE KIND BANK'S OWN WIRE SEAT beside the store's
                    // slots — the patch's potion kinds the projection
                    // carried the bank the tooltip lanes consult re-bank
                    // (the hotbar row the menu ids 36..45 the bank's
                    // 0..8 wear, the main grid the identity)
                    app.live_potion_kinds_updated(inv_potion_kinds);
                    // THE CARRIED CURSOR'S OWN KIND SEAT beside the
                    // store's kinds — the carriedItem the patch the
                    // carried render's bank re-banks (the wire's truth
                    // the wholesale overwrite wears)
                    app.live_carried_potion_kind_updated(inv_carried_potion_kind);
                    // the pop-time lane's own words beside the store's —
                    // the packet-time verdicts the single-slot sync spoke
                    // (the serial edge the HUD's pop re-arms on, the bulk
                    // epoch the mid-flight pops die on)
                    app.hotbar_pop_flash_updated(&inv_pop_flash);
                }
                Err(reason) => app.live_session_lost(reason),
            }
        }
        // THE CHAT LINE DRAIN (the worker's intercept the dedicated
        // channel ships — each line the display queue's own addMessage
        // walk answers: the (text, addedTime) pair the 200-tick fade
        // law keeps, the wrap the draw re-walks. The SERVER's own echo
        // of the player's own sends lands through this lane too — the
        // vanilla client displays the server's copy, never its own.)
        while let Ok(line) = chat_rx.try_recv() {
            app.push_chat_message(line);
        }
        // THE SUGGESTION REPLY DRAIN (the frame thread's own walk — the
        // pump's CommandSuggestions lane ships each reply here, the App's
        // pending gate the matching-id answers, the stale ids the gate
        // drops)
        while let Ok(reply) = suggestion_rx.try_recv() {
            app.on_command_suggestions(reply);
        }
        // THE COMMANDS TREE DRAIN (the pump's Commands lane ships the
        // login-time Brigadier graph here — the App's local suggestion
        // lane the literals answer from now on)
        while let Ok(tree) = commands_rx.try_recv() {
            app.on_command_tree(tree);
        }
        // THE AWARD STATS' OWN DRAIN (the pump's AwardStats lane ships
        // the decoded entries here — the App's merge the SET law
        // speaks, the stats screen's rows the merged counter answers)
        while let Ok(entries) = stats_rx.try_recv() {
            app.merge_award_stats(&entries);
        }
        music.sync(&app.music);
        // THE MASTER'S OWN LANE (the Options seat's "Music & Sounds" slider
        // the output's gain wears — the store's own value the every-frame
        // ride answers, the music + UI + block lanes the ONE master scales)
        music.set_volume(app.volume as f32);
        // UI one-shots (ui.button.click) ride the independent UI channel
        music.sync_ui(&app.ui_sounds);
        // the block-sound lane's own one-shots (the dig beat's hit, the
        // break, the place, the footsteps) ride the same channel with the
        // vanilla gain + rate fold applied
        music.sync_block_sounds(&app.sounds.events);
        fb.clear(crate::headless::SKY_TOP, crate::headless::SKY_BOTTOM);
        let t_render_start = std::time::Instant::now();
        // THE GLINT'S OWN CLOCK (the Util.getMillis() walk — the wall
        // millis the foil scroll phases read, the frame the banking
        // ride answers)
        app.frame_millis = now_millis().max(0) as u64;
        app.render(&mut fb, &mut assets);
        // THE PROFILER PIE'S OWN STAGE WALK (the client's own frame
        // the vanilla profiler concept serves — the input / tick /
        // render stages the loop's own boundaries name, the root
        // the whole frame keeps, the unspecified remainder the
        // getTimes walk's own cap law computes — the music / ping
        // dispatch the named stages never claim. The ONE-frame-old
        // word the render boundary keeps: the next frame's chart
        // the completed walk reads)
        {
            let t_render_end = std::time::Instant::now();
            let input_ns = (t_input_end - t_frame).as_nanos() as u64;
            let tick_ns = (t_tick_end - t_input_end).as_nanos() as u64;
            let render_ns = (t_render_end - t_render_start).as_nanos() as u64;
            let root_ns = (t_render_end - t_frame).as_nanos() as u64;
            app.live_profiler_updated(crate::profiler::ProfilerResults::new(vec![
                ("root".to_string(), root_ns, 1),
                ("root\u{1e}input".to_string(), input_ns, 1),
                ("root\u{1e}tick".to_string(), tick_ns, 1),
                ("root\u{1e}render".to_string(), render_ns, 1),
            ]));
        }
        // THE F2 GRAB'S OWN ANSWER (the Screenshot.grab walk the
        // request's flag answers — the "screenshots" dir the
        // timestamp name fills, the PNG the fresh frame's own bytes
        // write, the chat message the consumer tail keeps: the
        // success the name speaks, the failure the error carries)
        if app.screenshot_request {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let dir = std::path::Path::new("screenshots");
            let _ = std::fs::create_dir_all(dir);
            let name = crate::screens::screenshot_file_name(now, &|n| dir.join(n).exists());
            let outcome = crate::png_io::write_rgb_png(&dir.join(&name), width, height, &fb.color)
                .map(|_| name)
                .map_err(|e| e.to_string());
            app.take_screenshot(outcome);
        }
        buf.iter_mut().zip(fb.to_argb()).for_each(|(o, c)| *o = c);
        window.update_with_buffer(&buf, width, height)?;
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    Ok(())
}
