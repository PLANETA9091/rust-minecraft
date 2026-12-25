//! World view — the bridge from the network world model to the renderer.
//!
//! `materialize` projects a window of the client's `WorldModel` (chunk
//! columns with resolved global state ids) into the voxel grid the mesher
//! and raster already consume (`world::World`). `materialize_snapshot_view`
//! is the frame-loop entry the join worker calls: the world-load
//! milestone's snapshot adopts into a fresh model and the player-centered
//! window lands on the world screen — the first world VIEW from network
//! chunks. The stream is LIVE: `LiveView` keeps feeding the SAME model
//! for the session's whole life (re-sent chunks, teleports, probes) and
//! every refresh re-anchors the window on the latest pose.
//!
//! Documented decisions (all deliberate, no silent guesses):
//! - The global-state-id -> runtime-palette mapping is a REQUIRED caller
//!   parameter. The bytecode-true numeric id table now EXISTS — GENERATED
//!   by `mc2rs-gen dump-block-states` from the official jar's real
//!   bootstrapped registry (mc-registry's block_ids) — and `runtime_mapper`
//!   is the GUI's policy through it; tests inject other mappers freely.
//!   Nothing bakes in remembered constants.
//! - The vertical copy is PLAYER-ANCHORED when the dimension layout is
//!   known: the join teleport's feet land at grid y [`PLAYER_GRID_Y`]
//!   (`snapshot_y_base` — min_y + player.y, clamped at the world floor),
//!   so a real overworld join shows the surface the player actually
//!   stands on instead of the first 48 blocks of deepslate above bedrock
//!   (the bottom-anchored copy a live min_y made WRONG: world y -64..-16
//!   is deep underground, the player at y 64 far outside the window).
//!   Without layout knowledge world coordinates are meaningless, so the
//!   copy stays column-local (the deterministic bottom anchor) — never a
//!   guess. The top is deliberately unclamped: a player high above the
//!   terrain truthfully sees sky in a window that follows them, not a
//!   surface the code guessed.
//! - The materialized view ships the player's CAMERA too: the join
//!   teleport's exact pose (feet + the vanilla standing eye height, the
//!   server-directed look direction converted from the vanilla angle
//!   conventions) in the grid frame — the world screen renders FROM the
//!   player, not from a stand-in vantage. Without dimension layout
//!   knowledge there is no pose (the grid is column-local then and the
//!   player's world y means nothing in it) — the deterministic flight
//!   camera stands instead; never a guess.
//! - Columns missing from the model stay AIR (the vanilla client would
//!   still be streaming them — holes are the truthful render).

use crate::camera::Camera;
use crate::math::Vec3;
use crate::world::{
    BiomeLayer, LightGrid, World, AIR, ANDESITE, BAMBOO, BAMBOO_SAPLING, BEDROCK, BIOME_UNKNOWN,
    BLAST_FURNACE, BLAST_FURNACE_LIT, CHUNK_X, CHUNK_Y, CHUNK_Z, COAL_ORE, COBBLED_DEEPSLATE,
    COPPER_ORE, DEEPSLATE, DIAMOND_ORE, DIORITE, DIRT, EMERALD_ORE, FIRE, FURNACE, FURNACE_LIT,
    GOLD_ORE, GRANITE, GRASS, GRAVEL, IRON_ORE, LAPIS_ORE, LEAF_LITTER, LEAVES, LIGHT_UNKNOWN,
    LOG, NETHER_PORTAL, NETHERRACK, OBSIDIAN, PALE_LEAVES, REDSTONE_ORE, SAND, SMOKER, SMOKER_LIT,
    SOUL_FIRE, STONE, TORCH, WATER,
};
use crate::world_model::{USE_ROW_SLOT_END, USE_ROW_SLOT_START, WorldModel};
use mc_protocol::{PlayEvent, PlayerPosition, WorldSnapshot};

/// Project the window of `side * side` chunks starting at chunk
/// `(origin.0, origin.1)` into a fresh renderer grid. `y_base` is the
/// vertical anchor: the y coordinate grid row 0 represents — WORLD-y when
/// the model's `min_y` is known (the snapshot path passes
/// [`snapshot_y_base`]), column-local y when it is not (pass 0; the only
/// meaningful copy then). `mapper` converts every resolved global state
/// id (air included) to the runtime palette; blocks outside a column's
/// vertical extent and columns the server has not sent (yet) stay air.
/// The view also carries the model's LIGHT — sky and block separately,
/// every cell in a sent column's extent (air included), the honest
/// [`LIGHT_UNKNOWN`] where the engine never answered — the raw material
/// the mesher's per-corner smooth lighting consumes. The BIOME layer
/// rides the same window: per-voxel registry ids through the model's
/// proven biome queries (the honest [`BIOME_UNKNOWN`] where it never
/// answers) plus the model's tint quads (the synced registry, or the
/// built-in wire-order tables when no sync arrived) — the raw material
/// the mesher's tint fold consumes.
pub fn materialize(
    model: &WorldModel,
    origin: (i32, i32),
    side: usize,
    y_base: i32,
    mut mapper: impl FnMut(u32) -> u16,
) -> World {
    // the biome layer rides the SAME window: the tint quads resolve
    // through the model's accessor (the synced registry's elements, or
    // the built-in wire-order tables when no sync arrived — the
    // skip-sync fallback) and the per-voxel ids copy during the walk
    // below; the layer lands on the world after it. THE CLIMATE PAIRS
    // ride the SAME table (the weather renderer's precipitation pick —
    // the synced `has_precipitation`/`temperature` elements, the
    // built-in jar tables in the skip-sync fallback).
    let tints: Vec<[Option<u32>; 4]> = model.biome_tints();
    let climates: Vec<crate::world::BiomeClimate> = model.biome_climates();
    let mut biome_ids = vec![vec![BIOME_UNKNOWN; CHUNK_X * CHUNK_Y * CHUNK_Z]; side * side];
    let mut world = World {
        chunks_per_side: side,
        seed: 0,
        chunks: vec![vec![AIR; CHUNK_X * CHUNK_Y * CHUNK_Z]; side * side],
        light: Some(LightGrid {
            sky: vec![vec![LIGHT_UNKNOWN; CHUNK_X * CHUNK_Y * CHUNK_Z]; side * side],
            block: vec![vec![LIGHT_UNKNOWN; CHUNK_X * CHUNK_Y * CHUNK_Z]; side * side],
        }),
        // the clock's day tick rides the SAME snapshot: the model's
        // Set Time state decides day or night; no clock yet = None, the
        // honest day
        day_tick: model.day_tick(),
        // filled after the walk (the ids copy needs the mutable local)
        biomes: None,
        // the per-cell STATE-VARIANT grid rides the SAME window (the 14th
        // audit): decoded from the raw global state id through the
        // generated per-state property table; zeros where the block
        // carries no variant (the mesher's no-opinion look)
        variants: Some(vec![vec![0u8; CHUNK_X * CHUNK_Y * CHUNK_Z]; side * side]),
        // the lightmap's AmbientColor base rides the SAME snapshot: the
        // model's dimension resolves through the built-in
        // visual/ambient_light_color table; None = no dimension pinned (or
        // an unknown custom one) — the bytecode-default black
        ambient_light: model.ambient_light_color(),
        // the lightmap's BlockLightTint rides the SAME snapshot: the
        // model's dimension resolves through the built-in
        // visual/block_light_tint column; None = no dimension pinned (or
        // an unknown custom one) — the mesher reads the bytecode default
        // #FFD88C (the corrected blue 140)
        block_light_tint: model.block_light_tint(),
        // the stated sky-light factor rides the SAME snapshot (the
        // attribute-system fold's multiply-base): the model's dimension
        // resolves through the built-in visual/sky_light_factor column —
        // the real jar's end/nether carry Some(0.0), the overworlds
        // None (the mesher's multiply identity)
        sky_light_factor: model.sky_light_factor(),
        // the stated sky-light color rides the SAME snapshot (the
        // lightmap family's transport): the model's dimension resolves
        // through the built-in visual/sky_light_color column — the real
        // jar's end (#ac60cd) / nether (#7a7aff) carry their moonlight
        // bases, the overworlds None (the mesher's white identity)
        sky_light_color: model.sky_light_color(),
        // the stated night-vision color rides the SAME snapshot (the
        // lightmap family's transport): the model's dimension resolves
        // through the built-in visual/night_vision_color column — no
        // vanilla dimension states it (all four rows None), the mesher
        // reads the bytecode default #999999 gray UNDER the night-vision
        // factor (the player's effect state, 0.0 at this client)
        night_vision_color: model.night_vision_color(),
        // the night-vision FACTOR rides the SAME snapshot (the effect
        // state's transport): the model's own-effect store — the
        // Update/Remove Mob Effect packets' filtered truth — answers
        // 0.0 with the effect absent (every golden scene) and the 1.0
        // plateau with it riding
        night_vision_factor: model.night_vision_factor(),
        // THE WEATHER'S OWN LEVELS ride the SAME snapshot (javap
        // `Level` — the rain/thunder state the Game Event packets
        // speak): the model's clamped levels copy verbatim, 0.0 while
        // no weather word ever arrived (every procedural/golden scene)
        rain_level: model.rain_level(),
        thunder_level: model.thunder_level(),
        // THE DARKNESS SCALE'S OWN FLOOR (the join's snapshot carries no
        // effect the store arms — the blend's fade-in walk the fresh
        // zero pair keeps; the App's per-frame write the live lane
        // speaks)
        darkness_scale: 0.0,
        // THE WIRE'S OWN DANGER DIAL rides the SAME snapshot (javap 26.2
        // `ClientPacketListener.handleChangeDifficulty` — the
        // ClientboundChangeDifficultyPacket the levelData pair stores):
        // the model's wire bank maps through the idMapper's reverse walk
        // (the byId table the codec keeps), the absent packet the
        // DEFAULT Normal word wears (the vanilla ClientLevelData's own
        // default). The F3's LocalDifficulty row the `instanceof
        // ServerLevel` gate keeps off the client level regardless (the
        // vanilla multiplayer F3 the same silence wears).
        difficulty: model
            .wire_difficulty()
            .and_then(|(id, _)| crate::difficulty::Difficulty::of_id(id))
            .unwrap_or(crate::difficulty::Difficulty::Normal),
        // THE LOCK the wire's own bit wears (javap the same walk — the
        // `setDifficultyLocked(packet.locked())` store): the absent
        // packet the honest `false` keeps. The dial + lock pair the
        // permission arm keeps INACTIVE for the networked world
        // regardless (the hasSingleplayerServer() read the wire world
        // never answers) — the lock's ICON the bit still speaks.
        difficulty_locked: model
            .wire_difficulty()
            .map(|(_, locked)| locked)
            .unwrap_or(false),
        // THE CHUNKS' OWN DWELL CLOCK the networked world never carries
        // — `None` = no opinion: the server's own server-side truth the
        // wire never sends, the client's words never predict it
        inhabited: None,
        // THE FIRE'S OWN QUEUE + LADDER the NETWORKED world never
        // carries — the server ticks the fire's own scheduled walks
        // (the same authority split the crop lane and every world-tick
        // lane keeps): the offline world's own [`World::fire_tick` ]
        // the queue alone feeds, the wire world's fire the server's
        // block updates land
        fire_ticks: Vec::new(),
        fire_age: std::collections::HashMap::new(),
        // the portal's own axis store rides the SAME empty start (the
        // wire world's portals the server's own fills the updates land,
        // the local check_portal_spawn the store the same beat banks)
        portal_axis: std::collections::HashMap::new(),
        container_fill: std::collections::HashMap::new(),
        frame_analog: std::collections::HashMap::new(),
        has_skylight: true,
        campfire_ticks: Vec::new(), // the campfire's own queue: empty
        torch_ticks: Vec::new(), // the torch's own queue: empty
        detector_ticks: Vec::new(), // the detector's own queue: empty (the cart the server's own beats tick)
        comparator_ticks: Vec::new(),
        dispenser_ticks: Vec::new(),
            hopper_ticks: Vec::new(),
            repeater_ticks: Vec::new(),
            observer_ticks: Vec::new(),
            piston_ticks: Vec::new(),
        moving_states: Vec::new(), // the moving piston's own stash: no slide, no rows
        moving_ticks: Vec::new(), // the moving piston's own queue: no slide, no beat
        torch_toggles: Vec::new(), // the RECENT_TOGGLES window: empty
        bamboo_ticks: Vec::new(), // the bamboo's own queue: empty (the wire world the server's own falls land)
        // THE OFFLINE SAVE'S OWN LANES the NETWORKED world never wears —
        // the wire's own model the server's truth keeps, the journal
        // the offline session's gate alone arms
        journaling: false,
        edit_journal: Vec::new(),
        variant_journal: Vec::new(),
        saved_edits_mark: 0,
        saved_variants_mark: 0,
        // the lid lane: the network view the server's own BE words
        // never carries — the empty map the static poses keep
        chest_lids: std::collections::HashMap::new(),
        lid_gen: 0,
        lid_partial: 1.0,
    };
    let side_i = side as i32;
    for gz in 0..side_i {
        for gx in 0..side_i {
            let (cx, cz) = (origin.0 + gx, origin.1 + gz);
            let Some(_col) = model.column(cx, cz) else {
                continue; // unsent column -> the grid's fresh air + unknown light
            };
            let grid = &mut world.chunks[(gx + gz * side_i) as usize];
            let variants = world.variants.as_mut().expect("just built");
            // the caller anchors the copy; the model answers column-local
            // y when min_y is unknown and world-y when it is — querying
            // through block() keeps ONE source of truth for the index
            // conventions
            for gy in 0..CHUNK_Y as i32 {
                let wy = y_base + gy;
                for lz in 0..CHUNK_Z as i32 {
                    for lx in 0..CHUNK_X as i32 {
                        let wx = cx * CHUNK_X as i32 + lx;
                        let wz = cz * CHUNK_Z as i32 + lz;
                        let Some(id) = model.block(wx, wy, wz) else {
                            continue; // above/below the column's extent -> air
                        };
                        let mapped = mapper(id);
                        if mapped != AIR {
                            grid[lx as usize + lz as usize * CHUNK_X + gy as usize * CHUNK_X * CHUNK_Z] =
                                mapped;
                        }
                        // the variant rides the SAME walk (the 14th audit):
                        // the state's properties, decoded once here — the
                        // mesher reads the byte, never the wire id. The
                        // bubble column's drag bit rides the same byte
                        // (the leaf_litter family speaks 1..=16 on
                        // LEAF_LITTER cells, the column 1/2 on WATER cells
                        // — the id gate the readers keep is what keeps
                        // the two vocabularies apart).
                        let variant = leaf_litter_variant(id);
                        let variant = if variant != 0 {
                            variant
                        } else {
                            bubble_column_variant(id)
                        };
                        // the furnace's facing rides the SAME byte (the
                        // leaf_litter family speaks 1..=16 on LEAF_LITTER
                        // cells, the column 1/2 on WATER cells, the
                        // furnace 1..=4 on FURNACE cells — the id gate
                        // the readers keep is what keeps the three
                        // vocabularies apart; the dev-26 round the
                        // ORIENTABLE TRIO the dispatch answers — the
                        // blast furnace and the smoker the same byte
                        // vocabulary the facing property carries)
                        let variant = if variant != 0 {
                            variant
                        } else {
                            orientable_variant(id)
                        };
                        if variant != 0 {
                            variants[(gx + gz * side_i) as usize]
                                [lx as usize + lz as usize * CHUNK_X + gy as usize * CHUNK_X * CHUNK_Z] =
                                variant;
                        }
                    }
                }
            }
            // the light layer rides the SAME walk — every cell in the
            // column's extent (air INCLUDED: the mesher's face cells are
            // usually air), the model's honest None left as LIGHT_UNKNOWN —
            // and the biome ids ride it too, expanded from the wire's
            // 4×4×4 cell grids through the model's proven queries
            let li = (gx + gz * side_i) as usize;
            for gy in 0..CHUNK_Y as i32 {
                let wy = y_base + gy;
                for lz in 0..CHUNK_Z as i32 {
                    for lx in 0..CHUNK_X as i32 {
                        let wx = cx * CHUNK_X as i32 + lx;
                        let wz = cz * CHUNK_Z as i32 + lz;
                        let idx =
                            lx as usize + lz as usize * CHUNK_X + gy as usize * CHUNK_X * CHUNK_Z;
                        let light = world.light.as_mut().expect("just built");
                        light.sky[li][idx] = model.sky_light(wx, wy, wz).unwrap_or(LIGHT_UNKNOWN);
                        light.block[li][idx] = model.block_light(wx, wy, wz).unwrap_or(LIGHT_UNKNOWN);
                        biome_ids[li][idx] = model.biome(wx, wy, wz).unwrap_or(BIOME_UNKNOWN);
                    }
                }
            }
        }
    }
    world.biomes = Some(BiomeLayer { ids: biome_ids, tints, climates });
    world
}

/// The window origin that centers the PLAYER's chunk: a vanilla server
/// streams chunks around the player, so the view window anchors on the
/// chunk the player stands in (`floor(x) >> 4` — the floor before the
/// arithmetic shift keeps the negative half-plane honest). With an odd
/// side the player's chunk is the exact window center; the world screen's
/// camera scans the window's center column.
pub fn snapshot_window_origin(player: &PlayerPosition, side: usize) -> (i32, i32) {
    let half = (side / 2) as i32;
    let pcx = (player.x.floor() as i32) >> 4;
    let pcz = (player.z.floor() as i32) >> 4;
    (pcx - half, pcz - half)
}

/// The grid y the player's feet anchor to: a third of the window up —
/// 16 rows of world below the feet, sky above (the vanilla spawn spirit:
/// ground in view, room to see the sky).
pub const PLAYER_GRID_Y: i32 = crate::world::CHUNK_Y as i32 / 3;

/// The vanilla standing eye height over the feet — the same offset the
/// procedural flight camera adds over its scanned surface (one constant,
/// two users: every first-person eye sits 1.62 above its feet).
pub const PLAYER_EYE_HEIGHT: f32 = 1.62;

/// The vertical anchor of the snapshot window: the world-y that grid row
/// 0 will represent. With the dimension layout known (`min_y`), the
/// window anchors on the PLAYER — the join teleport's feet land at grid
/// y [`PLAYER_GRID_Y`], clamped at the world floor so a spawn near the
/// bottom never wastes rows on void (the feet slide up the grid
/// instead). Without layout knowledge world coordinates are meaningless:
/// the deterministic column-local copy (0) stands. The top is
/// deliberately unclamped — see the module notes.
pub fn snapshot_y_base(player: &PlayerPosition, min_y: Option<i32>) -> i32 {
    let Some(min_y) = min_y else { return 0 };
    (player.y.floor() as i32 - PLAYER_GRID_Y).max(min_y)
}

/// The materialized join view: the renderer grid AND the camera pose
/// computed from the SAME window decisions (origin, y_base, layout
/// knowledge) — the world screen renders the grid from the pose and the
/// two can never disagree about where the player stands. The view also
/// carries the biome AT THE PLAYER's feet (the synced registry name) —
/// the situation key the biome music resolves through.
pub struct SnapshotView {
    pub world: World,
    /// The teleport's exact pose in the grid frame, or `None` without
    /// dimension layout knowledge (see [`snapshot_camera`]).
    pub camera: Option<Camera>,
    /// The biome at the player's feet (full registry id, e.g.
    /// "minecraft:plains"), or `None` without a pose / outside the
    /// loaded columns / for an id the server never named — the honest
    /// unknown, never a guess.
    pub biome: Option<String>,
    /// The OPEN foreign container window's UI-facing projection — the
    /// chest's live slots the networked screen renders (see
    /// [`LiveContainer`]). `None` while no foreign window is open.
    pub container: Option<LiveContainer>,
    /// The store's SELECTED hotbar stack as `(item_id, count)` — the
    /// first-person hand's own lane (the vanilla renderItemInHand's
    /// projection: the selected slot's stack, the count the GUI's
    /// business). The emptiness (a count-0 slot, or a slot the store
    /// never spoke) is `None` — the bare arm renders.
    pub held: Option<(i32, i32)>,
    /// The store's WHOLE hotbar row as `(item_id, count)` pairs — the
    /// HUD's own lane (the vanilla renderHotbar's projection: the nine
    /// slots the hotbar sprite carries, the icons and the counts drawn
    /// over it). The row is `USE_ROW_SLOT_START..USE_ROW_SLOT_END`
    /// verbatim (the inventory window's own numbering, NOT re-ordered
    /// by the selection — the selection is the highlight's business),
    /// and a slot the store never spoke stays `(0, 0)` — the wire's
    /// own emptiness the HUD skips, never a guessed stack.
    pub hotbar: [(i32, i32); 9],
    /// The LOCAL player's vitals — the health row's own projection
    /// (see [`HealthView`]).
    pub health: HealthView,
    /// The wire's MOB population — the Add Entity store's own
    /// projection through the synced entity-type registry (see
    /// [`WireMob`]). Zombie-only v1: the type ids the registry names
    /// `minecraft:zombie` render through the mob lane's own avatar
    /// model; every other type id stays honest data the screen
    /// doesn't draw yet.
    pub mobs: Vec<WireMob>,
    /// The wire's BOAT population (see [`WireBoat`]) — the boat-family
    /// entities the registry named, the hulls the render lane draws.
    /// The empty list the honest silence (no boat the server spawned),
    /// the shape every lane rides.
    pub boats: Vec<WireBoat>,
    /// The wire's ARROW population (see [`WireArrow`]) — the
    /// projectile entities the registry named `minecraft:arrow`, the
    /// server's own shots the flight lane renders (the empty list the
    /// honest silence: no arrow the server spawned, the shape every
    /// lane rides).
    pub arrows: Vec<WireArrow>,
    /// The wire's THROWN population (see [`WireThrown`]) — the
    /// `minecraft:snowball` / `minecraft:egg` bodies the registry
    /// named, the dispenser's (and the player's) shots the flight
    /// lane renders (the empty list the honest silence: no shot the
    /// server spawned, the shape every lane rides).
    pub thrown: Vec<WireThrown>,
    /// The wire arrows' PENDING SYNC WORDS — the Entity Position Sync
    /// mailbox the model resolved (see [`WireArrowSync`]): the server's
    /// corrections for the shots in flight, shipped once with the
    /// refresh that carried them (the worker's own drain empties the
    /// mailbox after — each word rides exactly one ship).
    pub arrow_syncs: Vec<WireArrowSync>,
    /// The wire's FIREWORK population (see [`WireFirework`]) — the
    /// rocket entities the registry named `minecraft:firework_rocket`,
    /// the client sim lane's own spawn words (the flight the sim
    /// answers between the server's corrections; the empty list the
    /// honest silence: no rocket the server spawned, the shape every
    /// lane rides).
    pub fireworks: Vec<WireFirework>,
    /// The wire rockets' PENDING SYNC WORDS — the Entity Position Sync
    /// mailbox the model resolved (see [`WireFireworkSync`]): the
    /// server's corrections for the rockets in flight, shipped once
    /// with the refresh that carried them (the worker's own drain
    /// empties the mailbox after — each word rides exactly one ship).
    pub firework_syncs: Vec<WireFireworkSync>,
    /// The wire mobs' PENDING VOICES — the Entity Sound mailbox the
    /// model resolved (see [`WireVoice`]): the sounds the SERVER
    /// played for its mobs, shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after — each voice rides exactly one ship).
    pub voices: Vec<WireVoice>,
    /// The world's PENDING VOICES — the Sound mailbox the model
    /// resolved (see [`WireWorldVoice`]): the GLOBAL sounds the
    /// SERVER played at a world spot, shipped once with the refresh
    /// that carried them (the worker's own drain empties the mailbox
    /// after — each voice rides exactly one ship).
    pub world_voices: Vec<WireWorldVoice>,
    /// The SIDEBAR slot's own projection (see [`WireSidebar`]) — the
    /// scoreboard the wire trio keeps, sorted and capped the display
    /// law keeps. `None` while the slot is silent (no display set, or
    /// its objective gone) — the HUD renders nothing, the honest
    /// absence.
    pub sidebar: Option<WireSidebar>,
    /// The TAB overlay's own projection (see [`WirePlayerList`]) —
    /// the listed rows the player-info store keeps, sorted and
    /// capped the comparator law keeps, plus the header/footer texts.
    /// The EMPTY overlay (no rows, no bands) is the honest silence —
    /// the join's default, and the shape the TAB key's gate renders
    /// when the server never spoke.
    pub player_list: WirePlayerList,
    /// THE RIDE ANCHOR (see [`WireRide`]) — the carried position the
    /// vehicle's own snapshot keeps (the boat family only), `None`
    /// while nothing carries the local player (the walk keeps the
    /// body's own physics — the ride's silence IS the freedom).
    pub ride: Option<WireRide>,
    /// The player's OWN inventory window (the window-0 store)
    /// projected for the UI — the full 46-slot shape in the wire's
    /// own numbering (result 0, craft 1..5, armor 5..9, the main
    /// grid 9..36, the hotbar 36..45, the offhand 45), keyed by the
    /// window's OWN menu id (the index IS the id). A slot the store
    /// never spoke stays `(0, 0)` — the wire's own emptiness the
    /// render skips, never a guessed stack.
    pub inventory_slots: [(i32, i32); INVENTORY_MENU_SLOTS],
    /// The window-0 store's OWN bundle rows (the set-slot sync's
    /// projection the chest lane shares) — the inventory screen's
    /// scroll lane's feeder, keyed by the window's own menu id.
    pub inventory_bundles: Vec<(i32, Vec<(i32, i32)>)>,
    /// The window-0 store's revision (the `state_id` the server's
    /// Set Content / Set Slot packets keep) — the click lane's echo
    /// input (the ServerboundContainerClickPacket's own stateId field
    /// the vanilla client fills from its menu's last-seen revision).
    pub inventory_state_id: i32,
    /// The window-0 store's GUI cursor (the Set Content packet's
    /// carriedItem — the stack riding the mouse) — the click lane's
    /// believed cursor the prediction walks speak.
    pub inventory_carried: (i32, i32),
    /// The window-0 store's pop-time lane (the packet-time verdicts
    /// the single-slot sync speaks — see [`crate::world_model::
    /// HotbarPopFlash`]): the bulk epoch + the nine per-slot
    /// serial+verdict words the App's HUD pop rides.
    pub inventory_pop_flash: crate::world_model::HotbarPopFlash,
    /// The window-0 store's OWN potion kinds (the autopush-343 round
    /// — the POTION_CONTENTS component the wire stacks carry the
    /// kind the client's own table answers), keyed by the window's
    /// OWN menu id (the index IS the id): the patch's potion holder
    /// id the extraction reads — the id IS the kind-table id (the
    /// Potions bootstrap order the POTION_KIND tables wear) — and
    /// the NONE the kindless stacks keep (the absent component the
    /// patch's silence is, the EMPTY optional the wire's false byte
    /// speaks). The App's live bank the tooltip lanes consult maps
    /// the store's own numbering into the seats (the hotbar row the
    /// 36..45 ids the bank's 0..8 wear, the main grid the identity).
    pub inventory_potion_kinds: [i32; INVENTORY_MENU_SLOTS],
    /// The window-0 store's OWN carried cursor's kind (the
    /// autopush-344 round — the Set Content packet's carriedItem the
    /// patch the same walk reads): the carried stack's potion holder
    /// id the kind-table id the decode banks (the 343 kinds' own
    /// extraction the cursor's own seat wears), the NONE the kindless
    /// cursor keeps (the absent component the patch's silence is, the
    /// EMPTY optional the same NONE the false byte speaks). The App's
    /// live cursor bank the carried render consults — the wire's truth
    /// the wholesale overwrite re-banks, the prediction's seat the
    /// next refresh re-answers.
    pub inventory_carried_potion_kind: i32,
    /// THE GAME-MODE ECHO'S OWN WORD (the model's banked CHANGE_
    /// GAME_MODEL id — the server's own answer the game-event arm
    /// keeps): `None` until the echo speaks (the join snapshot
    /// carries none — the login word the login phase's own lane
    /// banks), `Some(id)` every refresh ships while the echo holds
    /// (the frame thread's installer the setLocalMode walk wears —
    /// the idempotent re-bank the unchanged mode's acmp keeps
    /// silent).
    pub mode_word: Option<u8>,
    /// THE PERMISSION ECHO'S OWN WORD (the model's banked entity-event
    /// 24..28 level — the server's own op/deop turn the byte-24 fold
    /// keeps): `None` until the wire speaks (the fresh join's
    /// un-opped 0 the App ctor banks), `Some(level)` every refresh
    /// ships while the echo holds (the frame thread's installer the
    /// setPermissions walk wears — the gamemaster ask the creative
    /// gate's own level-2 word re-answers, the idempotent re-bank the
    /// unchanged level keeps silent).
    pub permission_word: Option<u8>,
    /// THE ABILITIES ECHO'S OWN WORD (the model's banked
    /// ClientboundPlayerAbilitiesPacket — the server's own word the
    /// abilities wire rides): `None` until the word lands (the join
    /// snapshot carries none — the wire word the play stream's own
    /// echo banks), `Some(word)` every refresh ships while the echo
    /// holds (the frame thread's installer the handlePlayerAbilities
    /// walk wears — the idempotent re-bank the newest word keeps).
    pub abilities_word: Option<mc_protocol::play::PlayerAbilitiesWord>,
    /// The growth effect's PENDING ARMS — the Level Event mailbox the
    /// model resolved (the bone-meal words the server's use broadcasts,
    /// [`mc_protocol::play::GROWTH_EFFECT`] the vocabulary speaks):
    /// shipped once with the refresh that carried them (the worker's
    /// own drain empties the mailbox after — each arm rides exactly one
    /// ship), the render lane's own law folds the particle burst.
    pub growth_events: Vec<WireGrowthEvent>,
    /// The block-break effect's PENDING ARMS — the Level Event mailbox
    /// the model resolved (the 2001 words the server's own digs
    /// broadcast, [`mc_protocol::play::DESTROY_BLOCK_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that carried
    /// them (the worker's own drain empties the mailbox after), the
    /// render lane's own law folds the break voice + the debris burst.
    pub break_events: Vec<WireBreakEvent>,
    /// The shoot-smoke effect's PENDING ARMS — the Level Event mailbox
    /// the model kept (the 2000 words the server's own dispenser
    /// broadcasts, [`mc_protocol::play::SHOOT_SMOKE_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that carried
    /// them (the worker's own drain empties the mailbox after), the
    /// render lane's own law folds the ten-puff smoke walk.
    pub shoot_smoke_events: Vec<WireShootSmokeEvent>,
    /// THE WHITE-SMOKE EFFECT'S OWN SHIPMENT (the 2010 words the
    /// server's own crafter broadcasts — the sibling lane the smoke
    /// shipment's own shape wears).
    pub white_smoke_events: Vec<WireWhiteSmokeEvent>,
    /// THE FIREWORK-EXPLOSION'S OWN SHIPMENT (the byte-17 words the
    /// server's own rocket broadcasts — the entity-event lane the
    /// sibling shipments' own shape wears).
    pub firework_explode_events: Vec<WireFireworkExplodeEvent>,
    /// THE THROWN SHOT'S OWN SHATTER SHIPMENT (the byte-3 words the
    /// server's own thrown hits broadcast — the entity-event lane the
    /// sibling shipments' own shape wears).
    pub thrown_shatter_events: Vec<WireThrownShatterEvent>,
    /// The splash-potion effect's PENDING ARMS — the Level Event mailbox
    /// the model kept (the 2002/2007 words the server's own potion
    /// impacts broadcast, [`mc_protocol::play::SPLASH_POTION_EFFECT`] /
    /// [`mc_protocol::play::INSTANT_SPLASH_EFFECT`] the vocabulary
    /// speaks): shipped once with the refresh that carried them (the
    /// worker's own drain empties the mailbox after), the render lane's
    /// own law folds the shard burst + the spell ring + the glass voice.
    pub splash_events: Vec<WireSplashEvent>,
    /// The mob-spawn cloud's PENDING ARMS — the Level Event mailbox the
    /// model kept (the 2004 words the server's own spawner broadcasts,
    /// [`mc_protocol::play::MOB_SPAWN_EFFECT`] the vocabulary speaks):
    /// shipped once with the refresh that carried them (the worker's
    /// own drain empties the mailbox after), the render lane's own law
    /// folds the twenty SMOKE + FLAME pairs.
    pub mob_spawn_events: Vec<WireMobSpawnEvent>,
    /// The in-block growth effect's PENDING ARMS — the Level Event
    /// mailbox the model kept (the 2011/2012 words the server's own
    /// pollinator and egg-lay broadcast, [`mc_protocol::play::BEE_GROWTH_EFFECT`]
    /// / [`mc_protocol::play::TURTLE_EGG_PLACEMENT_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that carried
    /// them (the worker's own drain empties the mailbox after), the
    /// render lane's own law folds the shape read + the in-block burst.
    pub in_block_growth_events: Vec<WireInBlockGrowthEvent>,
    /// The smash-attack effect's PENDING ARMS — the Level Event
    /// mailbox the model kept (the 2013 words the server's own mace
    /// broadcasts, [`mc_protocol::play::SMASH_ATTACK_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that carried
    /// them (the worker's own drain empties the mailbox after), the
    /// render lane's own law folds the state gate + the dust-pillar
    /// burst.
    pub smash_attack_events: Vec<WireSmashAttackEvent>,
    /// The kinetic-hit effect's PENDING ARMS — the Entity Event
    /// mailbox the model kept (the byte-2 words the server's own stab
    /// contacts broadcast, the attacker's own feedback the law speaks):
    /// shipped once with the refresh that carried them (the worker's
    /// own drain empties the mailbox after), the app's own law folds
    /// the throttle + the held-weapon gate + the local hit voice.
    pub kinetic_hit_events: Vec<WireKineticHitEvent>,
    /// The wax trio's own wire arms (the 3003/3004/3005 words the
    /// server's own honeycomb and axe broadcast — the anchor + the
    /// word the render lane's own law folds).
    pub wax_events: Vec<WireWaxEvent>,
    /// The gateway-spawn effect's own wire arms (the 3000 words the
    /// server's own dragon fight broadcast — the anchor the render
    /// lane's own law folds, the seed + the voice the emitter walk
    /// banks).
    pub gateway_spawn_events: Vec<WireGatewaySpawnEvent>,
    /// The ender-dragon growl effect's own wire arms (the 3001 words
    /// the plugins/older servers broadcast — the anchor the render
    /// lane's own law folds, the ONE 64.0-volume voice the pitch band
    /// [0.8, 1.1] keeps).
    pub dragon_growl_events: Vec<WireDragonGrowlEvent>,
    /// The electric-spark effect's own wire arms (the 3002 words the
    /// server's own lightning broadcasts — the anchor + the data word
    /// the branch split the render lane's own law folds).
    pub electric_spark_events: Vec<WireElectricSparkEvent>,
    pub sculk_charge_events: Vec<WireSculkChargeEvent>,
    /// The sculk-shriek effect's own wire arms (the 3007 words the
    /// server's own shrieker broadcasts — the anchor + the waterlogged
    /// verdict the voice gate the render lane's law folds).
    pub sculk_shriek_events: Vec<WireSculkShriekEvent>,
    /// The brush-complete effect's own wire arms (the 3008 words the
    /// server's own brush completion broadcasts — the anchor + the
    /// resolved voice key + the burst kind the render lane's own law
    /// folds).
    pub brush_complete_events: Vec<WireBrushCompleteEvent>,
    /// The egg-crack effect's own wire arms (the 3009 words the
    /// server's own sniffer egg placement broadcasts — the anchor the
    /// render lane's own law folds the six-face crack burst from).
    pub egg_crack_events: Vec<WireEggCrackEvent>,
    pub trial_detect_events: Vec<WireDetectPlayerEvent>,
    /// The trial-spawner spawn effect's own wire arms (the 3011 words
    /// the server's own trial spawners broadcast — the anchor + the
    /// flame-flavor word the render lane's own law folds the
    /// forty-particle burst from).
    pub trial_spawn_events: Vec<WireTrialSpawnEvent>,
    /// the trial-spawner eject family's own projection (the mailbox
    /// verbatim — the anchor + the family word the arms carry, the
    /// render lane's own law reads): each 3014/3017 word ships once
    /// with this view, the worker's drain empties the mailbox after
    pub trial_eject_events: Vec<WireTrialEjectEvent>,
    /// The vault activate/deactivate family's own wire lane (the
    /// 3015/3016 words the arms ride — [`WireVaultEvent`] the render
    /// lane drains per refresh).
    pub vault_events: Vec<WireVaultEvent>,
    /// The trial-spawner OMINOUS-ACTIVATE's own wire lane (the 3020
    /// words the arms ride — [`WireTrialOminousEvent`] the render
    /// lane drains per refresh).
    pub trial_ominous_events: Vec<WireTrialOminousEvent>,
    /// The cobweb-spawn word's own wire lane (the 3018 words the
    /// arms ride — [`WireCobwebEvent`] the render lane drains per
    /// refresh).
    pub cobweb_events: Vec<WireCobwebEvent>,
    /// The dragon-fireball splash effect's PENDING ARMS — the Level
    /// Event mailbox the model kept (the 2006 words the server's own
    /// fireball broadcasts, [`mc_protocol::play::DRAGON_FIREBALL_SPLASH_EFFECT`]
    /// the vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the render lane's own law folds the 200-puff pool + the
    /// gated explode voice.
    pub dragon_fireball_splash_events: Vec<WireDragonFireballSplashEvent>,
    /// The water-evaporating effect's PENDING ARMS — the Level Event
    /// mailbox the model kept (the 2009 words the server's own wet
    /// sponge broadcasts, [`mc_protocol::play::WATER_EVAPORATING_EFFECT`]
    /// the vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the render lane's own law folds the eight-puff
    /// steam cloud.
    pub water_evaporating_events: Vec<WireWaterEvaporatingEvent>,
    /// The 1500 words the refresh carries (the server's own composter
    /// broadcasts, [`mc_protocol::play::COMPOSTER_FILL_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that carried
    /// them (the worker's own drain empties the mailbox after), the
    /// success bit the case's own read folds — the voice pick and the
    /// ten-puff walk the render lane's law folds from the anchor and
    /// the bit.
    pub composter_fill_events: Vec<WireComposterFillEvent>,
    /// The 1501/1502 words the refresh carries (the server's own
    /// lava and torch broadcasts,
    /// [`mc_protocol::play::LAVA_FIZZ_EFFECT`] /
    /// [`mc_protocol::play::REDSTONE_TORCH_BURNOUT_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the render lane's own law folds the pitched voice and
    /// the smoke puffs from the word the arm rides.
    pub smoke_voice_events: Vec<WireSmokeVoiceEvent>,
    /// The 1503 words the refresh carries (the server's own
    /// ender-eye placements broadcast,
    /// [`mc_protocol::play::END_PORTAL_FRAME_FILL_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the render lane's own law folds the frame fill — the
    /// fixed voice and the sixteen SMOKE puffs the case body walks.
    pub end_portal_frame_fill_events: Vec<WireEndPortalFrameFillEvent>,
    /// The 1504 words the refresh carries (the server's own
    /// fluid-transfer walks broadcast,
    /// [`mc_protocol::play::DRIPSTONE_DRIP_EFFECT`] the vocabulary
    /// speaks): shipped once with the refresh that carried them (the
    /// worker's own drain empties the mailbox after), the render
    /// lane's own law folds the hang drop — the position folds and
    /// the drop's own type the resolution banks.
    pub dripstone_drip_events: Vec<WireDripstoneDripEvent>,
    /// The 2003 words the refresh carries (the server's own ender
    /// signal broadcasts, [`mc_protocol::play::EYE_OF_ENDER_SHATTER_EFFECT`]
    /// the vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the render lane's own law folds the shatter burst —
    /// the shard loop and the portal ring the case body walks.
    pub eye_of_ender_shatter_events: Vec<WireEyeOfEnderShatterEvent>,
    /// The 2008 words the refresh carries (the server's own dragon
    /// broadcasts, [`mc_protocol::play::DRAGON_BLOCK_BREAK_EFFECT`]
    /// the vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the render lane's own law folds the one-puff
    /// explosion burst.
    pub dragon_block_break_events: Vec<WireDragonBlockBreakEvent>,
    /// The 1000 words the refresh carries (the server's own
    /// dispenser broadcasts,
    /// [`mc_protocol::play::SOUND_DISPENSER_DISPENSE_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the sound lane's own law folds the click voice at
    /// the block center.
    pub dispenser_dispense_events: Vec<WireDispenserDispenseEvent>,
    /// The 1001/1002 words the refresh carries (the server's own
    /// dispenser fail branches and projectile launches broadcast,
    /// [`mc_protocol::play::SOUND_DISPENSER_FAIL_EFFECT`] and
    /// [`mc_protocol::play::SOUND_DISPENSER_PROJECTILE_LAUNCH_EFFECT`]
    /// the vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the sound lane's own law folds each raised-pitch voice
    /// at the block center.
    pub dispenser_fail_launch_events: Vec<WireDispenserFailLaunchEvent>,
    /// The 1004 words the refresh carries (the server's own
    /// firework-rocket dispense broadcasts,
    /// [`mc_protocol::play::FIREWORK_ROCKET_SHOOT_EFFECT`] the
    /// vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the sound lane's own law folds the raised-pitch voice
    /// at the block center.
    pub firework_shoot_events: Vec<WireFireworkShootEvent>,
    /// THE FIRE-EXTINGUISH WIRE ARMS (the 1009 words the server's own
    /// fire broadcasts, [`mc_protocol::play::SOUND_EXTINGUISH_FIRE_EFFECT`]
    /// the vocabulary speaks): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the sound lane's own law folds the data-picked pitched
    /// voice at the block center.
    pub fire_extinguish_events: Vec<WireFireExtinguishEvent>,
    /// THE JUKEBOX WIRE ARMS (the 1010/1011 words the server's own
    /// jukeboxes broadcast): shipped once with the refresh that
    /// carried them (the worker's own drain empties the mailbox
    /// after), the sound lane's own law folds the record's start/stop
    /// + the now-playing line from the anchor + the resolved song
    /// name.
    pub jukebox_events: Vec<WireJukeboxEvent>,
    /// THE FIXED-VOICE SHELF'S OWN WIRE ARMS (the
    /// 1033/1034/1035/1049/1050 words the server's own chorus
    /// flowers, brewing stand and crafter broadcast): shipped once
    /// with the refresh that carried them (the worker's own drain
    /// empties the mailbox after), the sound lane's own law folds
    /// each voice at the block center.
    pub fixed_voice_events: Vec<WireFixedVoiceEvent>,
    /// The hostile-voice shelf's own wire lane (the 1019/1020/1021/
    /// 1022 words + the projectile quartet 1015/1016/1017/1018 the
    /// arms ride — [`WireHostileVoiceEvent`] the render lane drains
    /// per refresh).
    pub hostile_voice_events: Vec<WireHostileVoiceEvent>,
    /// THE ONE-DRAW PITCH SHELF'S OWN WIRE ARMS (the
    /// 1029/1030/1031/1039/1042/1043/1044/1045/1046/1047/1052 words
    /// the server's own anvils, phantom, grindstone, lectern,
    /// smithing tables, cauldrons and falling blocks broadcast):
    /// shipped once with the refresh that carried them (the worker's
    /// own drain empties the mailbox after), the sound lane's own law
    /// folds each voice at the block center.
    pub pitch_draw_voice_events: Vec<WirePitchDrawVoiceEvent>,
    /// THE NEUTRAL-VOICE SHELF'S OWN WIRE ARMS (the 1025 bat-liftoff
    /// word the server's own bats broadcast): shipped once with the
    /// refresh that carried them (the worker's own drain empties the
    /// mailbox after), the sound lane's own law folds the voice at
    /// the block center.
    pub neutral_voice_events: Vec<WireNeutralVoiceEvent>,
    /// THE WIND-CHARGE-SHOOT LANE'S OWN WIRE ARMS (the 1051 word the
    /// server's own dispensers broadcast): shipped once with the
    /// refresh that carried them (the worker's own drain empties the
    /// mailbox after), the sound lane's own law folds the fdiv-pitched
    /// voice at the block center.
    pub wind_charge_shoot_events: Vec<WireWindChargeShootEvent>,
    /// THE PORTAL-TRAVEL LANE'S OWN WIRE ARMS (the 1032 word the
    /// server's own teleports broadcast): shipped once with the
    /// refresh that carried them (the worker's own drain empties the
    /// mailbox after), the sound lane's own law folds the local
    /// ambience the arm count answers — the empty arm the
    /// listener-ride the case's own walk keeps.
    pub portal_travel_events: Vec<WirePortalTravelEvent>,
}

/// One wire mob's played voice — the Entity Sound packet's own
/// landing (the vanilla `ClientLevel.handleEntitySound`'s data): the
/// sounding entity's id (the mob lane's match key), the sound event's
/// NAME resolved through the synced sound_event registry (the
/// verbatim registry name — the audio edge strips its namespace
/// prefix), the volume and the pitch verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct WireVoice {
    pub entity_id: i32,
    pub name: String,
    pub volume: f32,
    pub pitch: f32,
}

/// One wire WORLD voice — the Sound packet's own landing (the global
/// channel the entity voices' sibling answers): the sound event's
/// NAME resolved through the synced sound_event registry (the
/// verbatim registry name — the audio edge strips its namespace
/// prefix), the WORLD SPOT the packet carried (the ear's own
/// distance law folds the gain from it), the volume and the pitch
/// verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct WireWorldVoice {
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub volume: f32,
    pub pitch: f32,
}

/// One wire GROWTH EFFECT arm — the Level Event packet's own landing
/// (the bone-meal words the `minecraft:level_event` traffic carries,
/// [`mc_protocol::play::GROWTH_EFFECT`] the render lane speaks): the
/// event's anchor block + the data word, verbatim (the count law's
/// own inputs — the burst the render lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireGrowthEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
}

/// One wire IN-BLOCK GROWTH EFFECT arm — the Level Event packet's own
/// landing (the 2011/2012 words the server's own pollinator and
/// egg-lay broadcast, [`mc_protocol::play::BEE_GROWTH_EFFECT`] and
/// [`mc_protocol::play::TURTLE_EGG_PLACEMENT_EFFECT`] the render lane
/// speaks): the event's anchor block + the count word, verbatim (the
/// shape read's own inputs — the in-block burst the render lane folds
/// from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireInBlockGrowthEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
}

/// One wire SMASH-ATTACK EFFECT arm — the Level Event packet's own
/// landing (the 2013 words the server's own mace broadcasts,
/// [`mc_protocol::play::SMASH_ATTACK_EFFECT`] the render lane speaks):
/// the event's anchor block + the count word, verbatim (the state
/// gate's and the two loops' own inputs — the dust-pillar burst the
/// render lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSmashAttackEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
}

/// One wire KINETIC-HIT arm — the Entity Event packet's byte-2 word the
/// model banked (the server's own stab contact the ATTACKER's client
/// copy answers — the `onKineticHit` throttle + held-weapon gate + the
/// local hit voice the app's own law folds).
#[derive(Debug, Clone, PartialEq)]
pub struct WireKineticHitEvent {
    pub entity_id: i32,
}

/// One wire WAX arm — the Level Event packet's own landing (the
/// 3003/3004/3005 words the server's own honeycomb and axe broadcast,
/// [`mc_protocol::play::PARTICLES_AND_SOUND_WAX_ON_EFFECT`] the trio's
/// head the render lane speaks): the event's anchor block + the WORD
/// itself, verbatim (the faces burst's own inputs — the tint rows,
/// the speed folds and the 3003 voice the render lane folds from it).
#[derive(Debug, Clone, PartialEq)]
pub struct WireWaxEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub word: i32,
}

/// One wire GATEWAY-SPAWN arm — the Level Event packet's own landing
/// (the 3000 words the server's own dragon fight broadcasts,
/// [`mc_protocol::play::END_GATEWAY_SPAWN_EFFECT`] the render
/// lane speaks): the event's anchor block, verbatim (the invisible
/// seed's own cell — the 8-tick / 6-child emitter walk the
/// `explosion_emitter` option spawns, the `block.end_gateway.spawn`
/// 10.0-volume voice the random pitch chain carries, both the render
/// lane's own law folds from the anchor the transport carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireGatewaySpawnEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire ENDER-DRAGON GROWL arm — the Level Event packet's own
/// landing (the 3001 words the plugins/older servers broadcast,
/// [`mc_protocol::play::ENDER_DRAGON_GROWL_EFFECT`] the render lane
/// speaks): the event's anchor block, verbatim (the voice's own cell
/// — the ONE `entity.ender_dragon.growl` 64.0-volume voice the pitch
/// band [0.8, 1.1] carries, the render lane's own law folds from the
/// anchor the transport carries, the data word the case's own body
/// never reads).
#[derive(Debug, Clone, PartialEq)]
pub struct WireDragonGrowlEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire ELECTRIC-SPARK arm — the Level Event packet's own landing
/// (the 3002 words the server's own lightning broadcasts,
/// [`mc_protocol::play::ELECTRIC_SPARK_EFFECT`] the render lane
/// speaks): the event's anchor block + the DATA word, verbatim (the
/// branch split the render lane's own law folds — the `0..3` arm the
/// along-axis walk banks, the negative/overflow arm the faces walk
/// keeps; the sparks the glow sprite pair shares). NO sound the case
/// speaks.
#[derive(Debug, Clone, PartialEq)]
pub struct WireElectricSparkEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The axis-table word (the case's own `iload_3` read).
    pub data: i32,
}

/// One wire SCULK-CHARGE arm — the Level Event packet's own landing
/// (the 3006 words the server's own spreader broadcasts,
/// [`mc_protocol::play::PARTICLES_SCULK_CHARGE_EFFECT`] the render
/// lane speaks): the event's anchor block + the DATA word, verbatim
/// (the `data >> 6` count and the `data & 63` face byte the case's
/// own decode splits — the pop arm the count <= 0 words ride), plus
/// the pop arm's full-block verdict the model's own state read banks
/// (the `isCollisionShapeFullBlock` law the name-based approximation
/// speaks) — the 40/±0.45 vs 20/±0.25 pair the pop walk rides.
#[derive(Debug, Clone, PartialEq)]
pub struct WireSculkChargeEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The packed data word (the count and face byte the case's own
    /// decode splits).
    pub data: i32,
    /// The pop arm's full-block verdict (the model's own state read).
    pub full_block: bool,
}

/// One wire SCULK-SHRIEK arm — the Level Event packet's own landing
/// (the 3007 words the server's own shrieker broadcasts,
/// [`mc_protocol::play::PARTICLES_SCULK_SHRIEK_EFFECT`] the render
/// lane speaks): the event's anchor block VERBATIM, the data word
/// deliberately absent (the case's own body never reads it), plus the
/// voice gate's waterlogged verdict the model's own state read banks
/// — the muted arm the drowned shrieker keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct WireSculkShriekEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice gate's verdict (the waterlogged property the
    /// shrieker's own state carries).
    pub waterlogged: bool,
}

/// One wire BRUSH-COMPLETE arm — the Level Event packet's own landing
/// (the 3008 words the server's own brush completion broadcasts,
/// [`mc_protocol::play::PARTICLES_AND_SOUND_BRUSH_BLOCK_COMPLETE_EFFECT`]
/// the render lane speaks): the event's anchor block VERBATIM, plus
/// the model's own resolution the state-id decode banks — the voice
/// key the `instanceof BrushableBlock` verdict arms (the 26.2
/// unification the suspicious pair carries), the burst kind the
/// 2001 sibling's own palette walk speaks (the AIR state and the
/// unbanked kinds the None keeps).
#[derive(Debug, Clone, PartialEq)]
pub struct WireBrushCompleteEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The completed voice's own key (the brushable pair the model's
    /// verdict arms; `None` the non-brushable silence keeps).
    pub brush_sound: Option<&'static str>,
    /// The destroy burst's own palette kind (`None` the AIR gate and
    /// the unbanked kinds the honest absence keeps).
    pub burst_kind: Option<u16>,
}

/// One wire EGG-CRACK arm — the Level Event packet's own landing
/// (the 3009 words the server's own sniffer egg placement broadcasts,
/// [`mc_protocol::play::PARTICLES_EGG_CRACK_EFFECT`] the render lane
/// speaks): the event's anchor block VERBATIM, the data word
/// deliberately absent (the case's own body never reads it — no draw
/// the transport's silence keeps). The six-face crack burst's own
/// draws the render lane's stream folds.
#[derive(Debug, Clone, PartialEq)]
pub struct WireEggCrackEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire TRIAL-SPAWNER DETECT-PLAYER arm — the Level Event
/// packet's own landing (the 3013 words the server's own trial
/// spawner detectors broadcast,
/// [`mc_protocol::play::PARTICLES_TRIAL_SPAWNER_DETECT_PLAYER_EFFECT`]
/// the render lane speaks — the OMINOUS twin
/// [`mc_protocol::play::PARTICLES_TRIAL_SPAWNER_DETECT_PLAYER_OMINOUS_EFFECT`]
/// the SAME mailbox arms: the particle TYPES the pair registers ride
/// the identical `SnowflakeParticle$Provider` call site, no render
/// delta the twin's wire speaks): the event's anchor block + the
/// amount word, verbatim (the DATA word the walk's own tail READS —
/// the `iload_3` the `addDetectPlayerParticles` amount arg carries,
/// the `30 + min(amount, 10) * 5` snowfall the min arm caps). The
/// snowfall's own draws the render lane's stream folds.
#[derive(Debug, Clone, PartialEq)]
pub struct WireDetectPlayerEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The amount word (the wire's `iload_3` the case reads verbatim
    /// — the detected player count the caller's set size gives, the
    /// 10-cap the walk's own min arm keeps).
    pub amount: i32,
}

/// One wire TRIAL-SPAWNER SPAWN EFFECT arm — the Level Event
/// packet's own landing (the 3011 words the server's own trial
/// spawners broadcast, [`mc_protocol::play::PARTICLES_TRIAL_SPAWNER_SPAWN_EFFECT`]
/// the render lane speaks): the event's anchor block + the
/// flame-flavor word, verbatim (the DATA word the case's own body
/// READS — the `iload_3` the `FlameParticle.decode(I)` decode opens
/// with, `0` the NORMAL flame / `1` the OMINOUS soul twin the
/// render lane's own law folds from them). The WORD the family
/// shares rides beside them (the wax trio's own one-mailbox law —
/// 3011 the burst alone, 3012 the spawn-mob voice beside it).
#[derive(Debug, Clone, PartialEq)]
pub struct WireTrialSpawnEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The flame-flavor id (the wire's `iload_3` word the case reads
    /// verbatim — `0` NORMAL / `1` OMINOUS the encode ordinals give).
    pub data: i32,
    /// The vocabulary word the arm rides (3011 the particle word,
    /// 3012 the spawn-mob voice twin).
    pub word: i32,
}

/// One wire TRIAL-SPAWNER EJECT-ITEM arm — the Level Event packet's
/// own landing (the 3014/3017 words the server's own trial spawners
/// and vaults broadcast,
/// [`mc_protocol::play::PARTICLES_AND_SOUND_TRIAL_SPAWNER_EJECT_ITEM_EFFECT`]
/// + [`mc_protocol::play::PARTICLES_TRIAL_SPAWNER_EJECT_ITEM_EFFECT`]
/// the render lane speaks): the event's anchor block + the family
/// word, verbatim (the DATA word both case bodies never read — no
/// `iload_3` the 2143/2193 byte ranges speak, the transport never
/// carries it). The WORD the arm rides (3014 the voice word, 3017
/// the silent twin) — the eject burst's own draws the render lane's
/// stream folds.
#[derive(Debug, Clone, PartialEq)]
pub struct WireTrialEjectEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The vocabulary word the arm rides (3014 the voice word, 3017
    /// the silent twin).
    pub word: i32,
}

/// One wire VAULT ACTIVATE/DEACTIVATE arm — the Level Event packet's
/// own landing (the 3015/3016 words the server's own vaults
/// broadcast,
/// [`mc_protocol::play::PARTICLES_AND_SOUND_VAULT_ACTIVATE_EFFECT`]
/// + [`mc_protocol::play::PARTICLES_AND_SOUND_VAULT_DEACTIVATE_EFFECT`]
/// the render lane speaks): the event's anchor block + the family
/// word + the flame-gate bit, verbatim (the DATA word both case
/// bodies READ — the `data != 0 ? SOUL_FIRE_FLAME : SMALL_FLAME`
/// ternary the `iload_3` + `ifne` pair keeps, the ominous vault the
/// soul word arms). The WORD the arm rides (3015 the activate
/// voice, 3016 the deactivate voice — both the case tails speak) —
/// the bursts' own draws the render lane's stream folds.
#[derive(Debug, Clone, PartialEq)]
pub struct WireVaultEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The vocabulary word the arm rides (3015 the activate voice,
    /// 3016 the deactivate voice).
    pub word: i32,
    /// The flame-gate word (the `data != 0` ternary the case bodies
    /// read — the ominous vault the SOUL word arms).
    pub soul: bool,
}

/// One wire DRAGON-FIREBALL SPLASH EFFECT arm — the Level Event
/// packet's own landing (the 2006 words the server's own fireball
/// broadcast, [`mc_protocol::play::DRAGON_FIREBALL_SPLASH_EFFECT`] the
/// render lane speaks): the event's anchor block + the sound-gate
/// word, verbatim (the 200-puff pool's own inputs — the burst + the
/// gated explode voice the render lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireTrialOminousEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The volume gate (the `iload_3` + `ifne` pair the case body
    /// spends — `data != 0 ? 1.0F : 0.3F`, the spawner-position event
    /// the iconst_1 word arms at FULL volume, the bad-omen transform's
    /// player-position event the iconst_0 word keeps at the whisper).
    pub loud: bool,
}

/// One wire COBWEB-SPAWN arm — the Level Event packet's own landing
/// (the 3018 words the server's own weaving effect broadcasts,
/// [`mc_protocol::play::PARTICLES_AND_SOUND_SPAWN_COBWEB_EFFECT`] the
/// render lane speaks): the event's anchor block (the PLACED
/// cobweb's own cell the death loop names), verbatim (the ten-puff
/// POOF walk + the COBWEB_PLACE voice the render lane folds from it;
/// the data word the case's own body never reads, NO data field the
/// wire arm keeps — the eject pair's own law).
#[derive(Debug, Clone, PartialEq)]
pub struct WireCobwebEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire DRAGON-FIREBALL SPLASH EFFECT arm — the Level Event
/// packet's own landing (the 2006 words the server's own fireball
/// broadcast, [`mc_protocol::play::DRAGON_FIREBALL_SPLASH_EFFECT`] the
/// render lane speaks): the event's anchor block + the sound-gate
/// word, verbatim (the 200-puff pool's own inputs — the burst + the
/// gated explode voice the render lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireDragonFireballSplashEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
}

/// One wire WATER-EVAPORATING EFFECT arm — the Level Event packet's
/// own landing (the 2009 words the server's own wet sponge
/// broadcasts, [`mc_protocol::play::WATER_EVAPORATING_EFFECT`] the
/// render lane speaks): the event's anchor block, verbatim (the
/// eight-puff walk's own input — the steam cloud the render lane
/// folds from it; the data word the case's own body never reads,
/// the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireWaterEvaporatingEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire COMPOSTER-FILL arm — the Level Event packet's own fill
/// broadcast (the 1500 words the server's own composter broadcasts,
/// [`mc_protocol::play::COMPOSTER_FILL_EFFECT`] the render lane
/// speaks): the event's anchor block, verbatim, the DATA word the
/// wire carries — the case's own read folds the success bit from it
/// (`data != 0` the handleFill boolean answers — the voice pick the
/// render lane's law folds).
#[derive(Debug, Clone, PartialEq)]
pub struct WireComposterFillEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The data word (the success bit the case's own read folds).
    pub data: i32,
}

/// One wire SMOKE-VOICE arm — the Level Event packet's own pitched
/// smoke band (the 1501/1502 words the server's own lava and torch
/// broadcasts, [`mc_protocol::play::LAVA_FIZZ_EFFECT`] /
/// [`mc_protocol::play::REDSTONE_TORCH_BURNOUT_EFFECT`] the render
/// lane speaks): the event's anchor block, verbatim (the voice's
/// and the puffs' own input — the fizz's steam and the burnout's
/// smoke the render lane folds from it), the VOICE WORD the
/// packet's own effect id rides (the sound key and the puff walk
/// the render lane's law folds from it; the data word the cases'
/// own bodies never read, the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSmokeVoiceEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — one of the two
    /// pitched-smoke ids the model's own arm banks).
    pub voice: i32,
}

/// One wire EYE-OF-ENDER SHATTER arm — the Level Event packet's own
/// landing (the 2003 words the server's own ender signal
/// broadcasts, [`mc_protocol::play::EYE_OF_ENDER_SHATTER_EFFECT`]
/// the render lane speaks): the event's anchor block, verbatim (the
/// shard loop and the portal ring's own input — the shatter burst
/// the render lane folds from it; the data word the case's own body
/// never reads, the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireEyeOfEnderShatterEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire END-PORTAL-FRAME FILL arm — the Level Event packet's own
/// landing (the 1503 words the server's own ender-eye placements
/// broadcast, [`mc_protocol::play::END_PORTAL_FRAME_FILL_EFFECT`]
/// the render lane speaks): the event's anchor block, verbatim (the
/// fixed voice and the sixteen-puff walk's own input — the frame
/// fill the render lane folds from it; the data word the case's own
/// body never reads, the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireEndPortalFrameFillEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire DRIPSTONE-DRIP arm — the Level Event packet's own
/// landing (the 1504 words the server's own fluid-transfer walks
/// broadcast, [`mc_protocol::play::DRIPSTONE_DRIP_EFFECT`] the
/// render lane speaks): the event's anchor block + the drop's own
/// type the model's own chunk-store resolution banks verbatim (the
/// cells the stalactite gate refused the wire never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireDripstoneDripEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The drop's own type (the lava bit the resolution banks).
    pub lava: bool,
}

/// One wire DRAGON BLOCK-BREAK arm — the Level Event packet's own
/// landing (the 2008 words the server's own dragon broadcasts,
/// [`mc_protocol::play::DRAGON_BLOCK_BREAK_EFFECT`] the render lane
/// speaks): the event's anchor block, verbatim (the ONE-puff walk's
/// own input — the explosion burst the render lane folds from it;
/// the data word the case's own body never reads, the transport
/// never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireDragonBlockBreakEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire DISPENSER-DISPENSE arm — the Level Event packet's own
/// landing (the 1000 words the server's own dispenser broadcasts,
/// [`mc_protocol::play::SOUND_DISPENSER_DISPENSE_EFFECT`] the sound
/// lane speaks): the event's anchor block, verbatim (the ONE
/// `playLocalSound(pos, DISPENSER_DISPENSE, BLOCKS, 1.0F, 1.0F,
/// false)` walk's own input — the click voice the sound lane folds
/// from it; the data word the case's own body never reads, the
/// transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireDispenserDispenseEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// One wire DISPENSER FAIL/LAUNCH arm — the Level Event packet's own
/// landing (the 1001/1002 words the server's own dispenser fail
/// branches and projectile launches broadcast,
/// [`mc_protocol::play::SOUND_DISPENSER_FAIL_EFFECT`] and
/// [`mc_protocol::play::SOUND_DISPENSER_PROJECTILE_LAUNCH_EFFECT`]
/// the sound lane speaks): the event's anchor block + the PACKET'S
/// OWN voice word, verbatim (the ONE `playLocalSound(pos, <voice>,
/// BLOCKS, 1.0F, 1.2F, false)` walk's own inputs — the raised-pitch
/// voice the sound lane folds from the word; the data words the
/// cases' own bodies never read, the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireDispenserFailLaunchEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// and the 1.2 pitch the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire FIREWORK-SHOOT arm — the Level Event packet's own
/// landing (the 1004 words the server's own firework-rocket dispense
/// broadcasts, [`mc_protocol::play::FIREWORK_ROCKET_SHOOT_EFFECT`]
/// the sound lane speaks): the event's anchor block + the PACKET'S
/// OWN voice word, verbatim (the ONE `playLocalSound(pos,
/// FIREWORK_ROCKET_SHOOT, NEUTRAL, 1.0F, 1.2F, false)` walk's own
/// inputs — the raised-pitch voice the sound lane folds from the
/// word; the data word the case's own body never reads, the
/// transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireFireworkShootEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// and the 1.2 pitch the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire FIRE-EXTINGUISH arm — the Level Event packet's own
/// landing (the 1009 words the server's own fire broadcasts,
/// [`mc_protocol::play::SOUND_EXTINGUISH_FIRE_EFFECT`] the sound lane
/// speaks): the event's anchor block + the voice-pick word, verbatim
/// (the two-branch fold's own inputs — the data-picked pitched voice
/// the sound lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireFireExtinguishEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice-pick word (the case's own two-branch fold — the
    /// `data == 0` / `data == 1` guard pair the branch voices keep).
    pub data: i32,
}

/// One wire JUKEBOX arm — the Level Event packet's play/stop pair's
/// own landing (the 1010/1011 words the server's own jukeboxes
/// broadcast, [`mc_protocol::play::SOUND_PLAY_JUKEBOX_SONG_EFFECT`]
/// and [`mc_protocol::play::SOUND_STOP_JUKEBOX_SONG_EFFECT`] the
/// sound lane speaks): the event's anchor block + the PACKET'S OWN
/// voice word + the song's NAME the model's synced jukebox_song
/// table resolved (the play word's registry resolve — the record's
/// sound key and the now-playing description the render lane folds
/// from it; the stop word the None keeps, the tracked record's own
/// silence the render answers).
#[derive(Debug, Clone, PartialEq)]
pub struct WireJukeboxEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the play/stop
    /// law the sound lane's own fold picks).
    pub voice: i32,
    /// The song's NAME — the play word's registry resolve the
    /// model's synced table answers; `None` when the data word lies
    /// outside it or the case never reads it (the stop word's own
    /// body).
    pub song: Option<String>,
}

/// One wire FIXED-VOICE arm — the Level Event packet's sound shelf's
/// own landing (the 1033/1034/1035/1049/1050 words the server's own
/// chorus flowers, brewing stand and crafter broadcast,
/// [`mc_protocol::play::SOUND_CHORUS_GROW_EFFECT`] and siblings the
/// shelf speaks): the event's anchor block + the PACKET'S OWN voice
/// word, verbatim (the ONE `playLocalSound(pos, <voice>, BLOCKS,
/// 1.0F, 1.0F, false)` walk's own inputs — the voice the sound lane
/// folds from the word; the data words the cases' own bodies never
/// read, the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireFixedVoiceEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire HOSTILE-VOICE arm — the Level Event packet's own landing
/// (the 1019/1020/1021/1022 words the server's own door-break goal
/// and wither broadcast plus the projectile quartet 1015/1016/1017/
/// 1018 the ghast/dragon/blaze walks fire and the zombie-flock batch
/// 1024/1026/1027/1040/1041 the wither/zombie/husk walks fire, the
/// thirteen
/// [`mc_protocol::SOUND_ZOMBIE_WOODEN_DOOR_EFFECT`]-family ids the
/// render lane speaks): the event's anchor block + the raw voice
/// word, verbatim (the ONE `playLocalSound(pos, <voice>, HOSTILE,
/// <vol>, (nf - nf) * 0.2F + 1.0F, false)` walk's own inputs — the
/// per-word volume + the pitch pair the sound lane folds from the
/// word; the data words the cases' own bodies never read, the
/// transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireHostileVoiceEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire ONE-DRAW PITCH arm — the Level Event packet's own
/// landing (the gentle-pitch words the server's own anvils, lectern,
/// smithing tables, cauldrons and falling blocks broadcast — the
/// 1029/1030/1031 anvil trio + 1039 the phantom's bite + 1042 the
/// grindstone's use + 1043 the page turn + 1044 the smithing table's
/// use + 1045/1046/1047 the dripstone/cauldron landing + drips +
/// 1052 the sulfur spike's landing, the eleven
/// [`mc_protocol::SOUND_ANVIL_BROKEN_EFFECT`]-family ids the render
/// lane speaks): the event's anchor block + the raw voice word,
/// verbatim (the ONE `playLocalSound(pos, <voice>, <source>, <vol>,
/// nf * 0.1F + 0.9F, false)` walk's own inputs — the per-word
/// volume + source + the single pitch draw the sound lane folds
/// from the word; the data words the cases' own bodies never read,
/// the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WirePitchDrawVoiceEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire NEUTRAL-VOICE arm — the Level Event packet's own landing
/// (the 1025 bat-liftoff word the server's own bats broadcast,
/// [`mc_protocol::SOUND_BAT_LIFTOFF_EFFECT`] the render lane speaks):
/// the event's anchor block + the raw voice word, verbatim (the ONE
/// `playLocalSound(pos, BAT_TAKEOFF, NEUTRAL, 0.05F, (nf - nf) *
/// 0.2F + 1.0F, false)` walk's own inputs — the 0.05F volume + the
/// pitch pair the sound lane folds from the word; the data word the
/// case's own body never reads, the transport never carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireNeutralVoiceEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire WIND-CHARGE-SHOOT arm — the Level Event packet's own
/// landing (the 1051 word the server's own dispensers broadcast,
/// [`mc_protocol::SOUND_WIND_CHARGE_SHOOT_EFFECT`] the render lane
/// speaks): the event's anchor block + the raw voice word, verbatim
/// (the ONE `playLocalSound(pos, WIND_CHARGE_THROW, BLOCKS, 0.5F,
/// 0.4F / (nf * 0.4F + 0.8F), false)` walk's own inputs — the fdiv
/// pitch + the 0.5F volume the sound lane folds from the word; the
/// data word the case's own body never reads, the transport never
/// carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireWindChargeShootEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// The voice word (the packet's own effect id — the sound key
    /// the sound lane's own law folds from it).
    pub voice: i32,
}

/// One wire PORTAL-TRAVEL arm — the Level Event packet's own
/// LOCAL-AMBIENCE landing (the 1032 word the server's own teleports
/// broadcast, [`mc_protocol::SOUND_PORTAL_TRAVEL_EFFECT`] the render
/// lane speaks): the case body speaks to the SoundManager DIRECTLY
/// (the `forLocalAmbience(PORTAL_TRAVEL, nf * 0.4F + 0.8F, 0.25F)`
/// instance the LISTENER rides) — so the event NOTHING carries (the
/// anchor + data words the case's own body never reads, the
/// BlockPos.ZERO anchor the caller passes the empty shape's honesty
/// keeps).
#[derive(Debug, Clone, PartialEq)]
pub struct WirePortalTravelEvent {}

/// One wire BLOCK-BREAK EFFECT arm — the Level Event packet's own
/// landing (the 2001 words the server's own digs broadcast,
/// [`mc_protocol::play::DESTROY_BLOCK_EFFECT`] the render lane
/// speaks): the state walk's answers the model resolved — the break
/// voice's own name (the audio lane's row lookup; `None` the AIR
/// gate keeps) + the burst's own palette kind (the atlas tile's
/// source; `None` the unbanked kinds keep), the anchor verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct WireBreakEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub sound_name: Option<&'static str>,
    pub burst_kind: Option<u16>,
}

/// One wire SHOOT-SMOKE arm — the Level Event packet's own landing
/// (the 2000 words the server's own dispenser broadcasts,
/// [`mc_protocol::play::SHOOT_SMOKE_EFFECT`] the render lane speaks):
/// the anchor + the raw direction id, verbatim (the facing fold's own
/// inputs — the ten-puff smoke walk the render lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireShootSmokeEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
}

/// One wire WHITE-SMOKE arm — the Level Event packet's own landing
/// (the 2010 words the server's own crafter broadcasts,
/// [`mc_protocol::play::SHOOT_WHITE_SMOKE_EFFECT`] the render lane
/// speaks): the anchor + the raw direction id, verbatim (the smoke
/// wire's own shape — the ten-puff white walk the render lane folds
/// from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireWhiteSmokeEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
}

/// One wire FIREWORK-EXPLODE arm — the Entity Event packet's own
/// landing (the byte-17 words the server's own rocket broadcasts): the
/// entity's own id (the wire-rocket sim's anchor lookup key — the
/// client entity's own pose the vanilla createFireworks anchor
/// reads), the full-precision anchor the `createFireworks` call
/// keeps, verbatim, the MOTION args the burst shape's spread feeds
/// and the NON-empty branch's explosion list the Starter walks (the
/// plain rocket's own poof burst the render lane folds from the EMPTY
/// list — the blast the non-empty Starter branch alone banks).
#[derive(Debug, Clone, PartialEq)]
pub struct WireFireworkExplodeEvent {
    /// The rocket's own entity id (the sim pose the screen layer's
    /// lookup prefers — the store pose the no-sim fallback keeps).
    pub entity_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The createFireworks motion args (the entity's
    /// `getDeltaMovement()` word — the BURST shape's own input).
    pub mx: f64,
    pub my: f64,
    pub mz: f64,
    /// The decoded FIREWORKS component list (empty = the poof branch).
    pub explosions: Vec<mc_protocol::FireworkExplosion>,
}

/// One wire THROWN-SHATTER arm — the Entity Event packet's own
/// landing (the byte-3 words the server's own thrown hits broadcast):
/// the entity's own id (the wire-sim discard lookup key the screen
/// lane reads), the store's last-known pose (the SIM pose the lookup
/// prefers — the no-sim fallback this anchor keeps), verbatim, and
/// the shard KIND the registry's own type name resolved (the
/// snowball's true the 8-shard plain walk keeps, the egg's false the
/// 10-jitter loop carries).
#[derive(Debug, Clone, PartialEq)]
pub struct WireThrownShatterEvent {
    /// The thrown shot's own entity id (the sim pose the screen
    /// layer's lookup prefers — the store pose the no-sim fallback
    /// keeps).
    pub entity_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The shard kind the type gate resolved (true = the snowball's
    /// 8-shard plain walk, false = the egg's 10-jitter loop).
    pub snowball: bool,
}

/// One wire SPLASH-POTION arm — the Level Event packet's own landing
/// (the 2002/2007 words the server's own potion impacts broadcast,
/// [`mc_protocol::play::SPLASH_POTION_EFFECT`] /
/// [`mc_protocol::play::INSTANT_SPLASH_EFFECT`] the render lane
/// speaks): the anchor + the raw color word + the instant flag,
/// verbatim (the RGB decode's own inputs — the shard burst + the
/// spell ring the render lane folds from them).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSplashEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub data: i32,
    pub instant: bool,
}

/// One wire MOB-SPAWN arm — the Level Event packet's own landing
/// (the 2004 words the server's own spawner broadcasts,
/// [`mc_protocol::play::MOB_SPAWN_EFFECT`] the render lane speaks):
/// the anchor, verbatim (the data word the case's own body never
/// reads — the twenty SMOKE + FLAME pairs the render lane folds from
/// the anchor alone).
#[derive(Debug, Clone, PartialEq)]
pub struct WireMobSpawnEvent {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// The DisplaySlot id the sidebar renders from (the
/// `extractScoreboardSidebar` walk's own slot — the player-team
/// color slots the extract reads first never arm in the house's
/// laneless belief).
pub const SIDEBAR_SLOT: u8 = 1;

/// The sidebar's own row cap (the `displayScoreboardSidebar` walk's
/// `limit(15L)` — the stream's own Long speaks it).
pub const SIDEBAR_ROW_CAP: usize = 15;

/// One sidebar row — the row's NAME (the display override the Set
/// Score packet carried, else the holder's own string — the
/// ownerName walk) and the value.
#[derive(Debug, Clone, PartialEq)]
pub struct WireSidebarLine {
    pub name: String,
    pub score: i32,
}

/// The SIDEBAR slot's own projection (the Hud
/// extractScoreboardSidebar's stand-in): the objective's flattened
/// display as the title, the rows the display law keeps — the
/// non-hidden holders sorted value-DESCENDING with the owner's
/// case-insensitive tiebreak (the SCORE_DISPLAY_ORDER comparator),
/// capped at 15 (the stream's own limit).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSidebar {
    pub title: String,
    pub lines: Vec<WireSidebarLine>,
}

/// The TAB overlay's own row cap (the `getPlayerInfos` walk's
/// `limit(80L)` — the stream's own Long the constant pool speaks).
pub const PLAYER_ROW_CAP: usize = 80;

/// One TAB row as the renderer consumes it (the vanilla
/// `PlayerTabOverlay.PlayerInfo` walk's own words): the profile name
/// the ADD_PLAYER carried, the game mode's ordinal verbatim (the 3
/// the spectator dim speaks), the latency milliseconds (the bar
/// lanes' law reads — the icon lane the house's no-sprite render
/// keeps honest data for), and the list order (the sort's first
/// key). The LIST-objective score rides when the scoreboard speaks
/// for the player's NAME (the ScoreHolder.fromGameProfile law — the
/// players' rows score by name, the entities' by stringUUID);
/// `None` = no row on the list objective.
#[derive(Debug, Clone, PartialEq)]
pub struct WirePlayerRow {
    pub name: String,
    pub game_mode: u8,
    pub latency: i32,
    pub list_order: i32,
    pub score: Option<i32>,
}

/// The TAB overlay's own projection (the Hud extractTabList →
/// PlayerTabOverlay.extractRenderState's stand-in): the header and
/// footer texts (empty = the no-band silence the vanilla nulls
/// keep), and the rows the display law keeps — the LISTED entries
/// sorted by (list order ASC, spectator LAST, profile name ASC —
/// the PLAYER_COMPARATOR's own chain, the house's no-team lane the
/// team-name tiebreak skips), capped at 80.
#[derive(Debug, Clone, PartialEq)]
pub struct WirePlayerList {
    pub header: String,
    pub footer: String,
    pub rows: Vec<WirePlayerRow>,
    /// THE ONLINE POPULATION'S OWN ROSTER (the
    /// `ClientSuggestionProvider.getOnlinePlayerNames` walk's own
    /// source — the connection's `PlayerInfo` map EVERY entry names,
    /// the LISTED filter the overlay's rows wear never rides this
    /// lane): the profile names the chat's local argument suggestions
    /// consume (the entity / game-profile slots the vanilla client
    /// answers from its own tab belief, no round-trip). The map's own
    /// unordered walk the list verbatim keeps — the
    /// `Suggestions.merge` sort the consumer's own law answers.
    pub names: Vec<String>,
}

/// THE RIDE ANCHOR (the vanilla rideTick's own word — the position the
/// vehicle carries the LOCAL player at): the vehicle's world-space
/// position plus the passenger attachment (the
/// AbstractBoat.getPassengerAttachmentPoint walk), and the vehicle's
/// yaw the mount snap reads (the handleSetEntityPassengersPacket's own
/// yRotOF/setYRot/setYHeadRot fold). The camera rides the feet plus
/// the eye height; the body's own pose rides the feet verbatim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WireRide {
    /// The vehicle's own id (the belief's key — the paddle clock's
    /// index, the input-derived paddle booleans' override target).
    pub vehicle_id: i32,
    pub feet_x: f64,
    pub feet_y: f64,
    pub feet_z: f64,
    /// The vehicle's body yaw in degrees (the mount snap's source).
    pub vehicle_yaw: f32,
    /// THE ATTACHMENT'S OWN LOCAL WORDS (the getPassengerAttachmentPoint
    /// return's unrotated form — the seat x the multi-rider list picks,
    /// the ride height the AbstractBoat's `dimensions.height() / 3`
    /// speaks): the tick's carry re-rotates the local x by the
    /// vehicle's CURRENT yaw every tick (the positionRider law — the
    /// vanilla Vec3.yRot(-yaw·π/180) fold the eased hull rides), the
    /// feet_x/z the projection keeps are the snapshot-yaw's own words
    /// (the stale walk's fallback).
    pub seat_x: f32,
    pub ride_height: f32,
}

/// THE OFFLINE RIDE'S OWN BELIEF (the singleplayer's local mount —
/// the AbstractBoat.interact's startRiding the client IS the
/// authority of): the hull's id + the attachment's own local words
/// (the single rider's seat the 0.0 base keeps, the ride height the
/// AbstractBoat.rideHeight's `dimensions.height() / 3` speaks). The
/// hull's pose the offline_boats list carries each tick — no wire
/// belief, no snapshot feet the stale walk must fall back to (the
/// local pose IS the word; the hull's own silence — the world enter's
/// prune the belief outlives — the carried pose the body keeps).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OfflineRide {
    /// The local hull's own id (the offline spawner's counter named).
    pub vehicle_id: i32,
    /// The seat's local x (the single rider's 0.0 the
    /// getSinglePassengerXOffset base keeps — the multi-rider lane the
    /// wire's snapshots speak, the offline hull never carries).
    pub seat_x: f32,
    /// The AbstractBoat.rideHeight's own fold (`height / 3`).
    pub ride_height: f32,
}

/// THE BOAT FAMILY'S OWN DIMENSIONS (the vanilla EntityType constants
/// the client bakes: BOAT / CHEST_BOAT / RAFT / CHEST_RAFT all scale
/// 1.375 wide × 0.562 tall — the registry never ships dimensions, the
/// type's own constant the vanilla source keeps). The ride height the
/// AbstractBoat.rideHeight override speaks: `dimensions.height() / 3`
/// (the Boat/ChestBoat/Raft/ChestRaft bytecode's own fdiv).
pub const BOAT_DIMENSIONS_HEIGHT: f32 = 0.562;

/// The boat family's own WIDTH (the same EntityType constants the
/// height's doc names — the half-width the isUnderwater rim scan
/// walks: floor(min) .. ceil(max) over x/z, the cells the hull's box
/// actually covers).
pub const BOAT_DIMENSIONS_WIDTH: f32 = 1.375;

/// The multi-rider seat offsets the AbstractBoat
/// getPassengerAttachmentPoint bytecode keeps: the first seat of a
/// MULTI-rider list sits at +0.2, every later seat at −0.6 (the
/// single-rider boat's own x offset is 0.0 — the
/// getSinglePassengerXOffset base the Boat/Raft family never
/// overrides). Animal passengers add +0.2 more — a branch the local
/// player can never ride (the rider's own seat law only).
pub const BOAT_FRONT_SEAT_OFFSET: f32 = 0.2;
pub const BOAT_BACK_SEAT_OFFSET: f32 = -0.6;

/// THE RIDE PROJECTION: the LOCAL player's carried position, from the
/// Set Passengers belief + the vehicle's own entity snapshot. The
/// chain (each link the honest None — no belief, no vehicle entity,
/// no boat family, no seat): the Login's entity id -> the vehicle
/// that carries it -> the vehicle's snapshot -> the type name's boat
/// family gate (`boat` / `chest_boat` / `raft` / `chest_raft` — the
/// registry names the ends-with walk keeps, the 26.2 boat family's
/// own four) -> the attachment: `Vec3(0, height/3, seat_x).yRot(
/// -yaw·π/180)` added to the vehicle's position (the
/// getPassengerAttachmentPoint's own return, the yRot the vanilla
/// Vec3's own cos/sin fold).
pub fn ride_view(model: &WorldModel) -> Option<WireRide> {
    let info = model.info.as_ref()?;
    let vehicle_id = model.vehicle_of(info.entity_id)?;
    let vehicle = model.entity(vehicle_id)?;
    let name = model.entity_type_name(vehicle.type_id)?;
    let is_boat_family = name.ends_with("boat") || name.ends_with("raft");
    if !is_boat_family {
        return None;
    }
    let ride_height = BOAT_DIMENSIONS_HEIGHT / 3.0;
    let seat_x = match model.passenger_index(info.entity_id) {
        Some(0) => {
            // the front seat: +0.2 only when the boat carries MORE than
            // one (the size>1 branch the bytecode gates; the single
            // rider keeps the 0.0 base)
            match model.vehicle_passengers(vehicle_id) {
                Some(riders) if riders.len() > 1 => BOAT_FRONT_SEAT_OFFSET,
                _ => 0.0,
            }
        }
        Some(_) => BOAT_BACK_SEAT_OFFSET,
        None => 0.0,
    };
    // the vanilla Vec3.yRot(-yaw * π/180) walk: x' = x·cos + z·sin,
    // z' = −x·sin + z·cos — the attachment's local x rides the seat,
    // the y the ride height
    let theta = -(vehicle.y_rot as f64) * std::f64::consts::PI / 180.0;
    let (sin, cos) = theta.sin_cos();
    let (lx, lz) = (seat_x as f64, 0.0f64);
    let ax = lx * cos + lz * sin;
    let az = -lx * sin + lz * cos;
    Some(WireRide {
        vehicle_id,
        feet_x: vehicle.x + ax,
        feet_y: vehicle.y + ride_height as f64,
        feet_z: vehicle.z + az,
        vehicle_yaw: vehicle.y_rot,
        // the attachment's own local words (the re-rotate the tick's
        // carry speaks — the snapshot-yaw rotation the feet keep)
        seat_x,
        ride_height,
    })
}

/// THE PADDLE ACCESSORS' OWN INDICES (the SynchedEntityData defineId
/// walk's own count — Entity's clinit defines EIGHT base accessors
/// (flags 0 .. frozen 7), VehicleEntity's three (hurt 8, hurtDir 9,
/// damage 10), and AbstractBoat's own three then land: PADDLE_LEFT
/// 11, PADDLE_RIGHT 12, BUBBLE_TIME 13 — the BOOLEAN serializer ids
/// the boat's clinit passes). The boats_view read's own keys.
pub const BOAT_DATA_PADDLE_LEFT: u8 = 11;
pub const BOAT_DATA_PADDLE_RIGHT: u8 = 12;
/// THE BUBBLE TIME'S OWN ACCESSOR (the defineId walk's third boat
/// word — the Integer the server's floatBoat sets while the hull sits
/// above a bubble column, the tick count the client-side
/// tickBubbleColumn's rocking decay reads; 0 the column's silence
/// keeps, 60 the entry arms).
pub const BOAT_DATA_BUBBLE_TIME: u8 = 13;
/// THE HURT TRIO'S OWN ACCESSORS (the VehicleEntity clinit's own
/// three — the defineId walk's own arithmetic the doc comment above
/// speaks: Entity's eight base accessors 0..7, then the trio 8/9/10,
/// then the boat's own three 11..13): HURT the INT the hurt() walk
/// arms at 10 (`setHurtTime(10)`, the client tick's −1 decay reads),
/// HURTDIR the INT the hit's negate flips (`setHurtDir(-getHurtDir())`,
/// the define's own default +1 the never-hit hull keeps), DAMAGE the
/// FLOAT the amount's ×10 ramps (`setDamage(getDamage() + amount *
/// 10.0F)`, the client tick's −1.0 decay reads). The tilt's whole
/// driver — the render fold the trio's words speak.
pub const BOAT_DATA_HURT: u8 = 8;
pub const BOAT_DATA_HURTDIR: u8 = 9;
pub const BOAT_DATA_DAMAGE: u8 = 10;

/// One wire boat as the renderer consumes it — the Add Entity snapshot's
/// pose verbatim (the server's own word, the same lane the mobs ride) plus
/// the boat family's own shape bits the registry name parses: the model
/// kind (`_raft` the RaftModel's two-plank deck picks, `_boat` the
/// BoatModel's five-piece hull), the chest bit (`_chest_` the variant's
/// three cubes + the 128-tall texture band pick), and the wood the
/// texture resolves through.
#[derive(Debug, Clone, PartialEq)]
pub struct WireBoat {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The boat's body yaw in degrees (the submit fold's `180 − yRot`
    /// source).
    pub yaw: f32,
    /// the RaftModel hull (the `*_raft` names) — false rides the
    /// BoatModel's railed hull.
    pub raft: bool,
    /// the chest variant (`*_chest_boat` / `*_chest_raft`) — the chest
    /// cubes + the 128×128 texture band.
    pub chest: bool,
    /// the wood the registry named (`oak`, `bamboo`, ... — the texture
    /// path's own word, the unknown wood the load gate refuses).
    pub wood: String,
    /// THE PADDLE STATE (AbstractBoat.getPaddleState's own walk —
    /// `entityData.get(side == 1 ? DATA_ID_PADDLE_RIGHT :
    /// DATA_ID_PADDLE_LEFT) && getControllingPassenger() != null`):
    /// the wire's boolean accessor (index 11 left / 12 right, the
    /// defineId walk's own count — Entity's eight base accessors +
    /// VehicleEntity's hurt 8 / hurtDir 9 / damage 10 + the boat's
    /// own three) AND the rider gate the belief's non-empty list
    /// keeps (a vanilla server only speaks a moving paddle while a
    /// controlling passenger rides — the client's own copy the gate
    /// re-derives; the projection's honest word for the remote
    /// hulls the booleans already encode).
    pub paddle_left: bool,
    /// THE BUBBLE TIME (the DATA_ID_BUBBLE_TIME accessor 13 — the
    /// Integer the server's floatBoat arms while the hull rides a
    /// bubble column; the tickBubbleColumn walk's decay reads it, the
    /// rocking's whole driver): 0 the no-column silence keeps, the
    /// absent accessor the same silence (the server never spoke).
    pub bubble_time: i32,
    /// THE HURT TRIO (the VehicleEntity accessors 8/9/10 — the words
    /// the server's hurt() walk arms and the client's own tick decays:
    /// the time the hit arms at 10, the dir the hit's negate flips
    /// (the define's own +1 the never-hit default keeps), the damage
    /// the amount's ×10 ramps). The absent words the define's own
    /// defaults keep (0 / 1 / 0.0), the wrong-type word the same
    /// honest default (the bubble_time read's own shape).
    pub hurt_time: i32,
    pub hurt_dir: i32,
    pub damage: f32,
    pub paddle_right: bool,
}

/// THE BOAT FAMILY'S OWN NAME PARSE (the 26.2 registry's per-wood entity
/// types — the wood the name itself speaks, the variant accessor the
/// AbstractBoat clinit never defined): `minecraft:oak_boat` ->
/// ("boat", false, "oak"), `minecraft:bamboo_chest_raft` ->
/// ("raft", true, "bamboo"). The CHEST suffixes read FIRST (every
/// `*_chest_boat` ends with `*_boat` too — the plain walk the wood
/// would corrupt). The bare `boat`/`chest_boat` names (no wood — the
/// pre-split naming) refuse: no wood, no texture, no render — the
/// honest unknown the ride anchor still carries (the anchor's math
/// the wood never reads).
pub fn boat_family_parts(name: &str) -> Option<(&'static str, bool, &str)> {
    // the namespace the OPTIONAL word keeps: the entity names carry the
    // "minecraft:" prefix the Add Entity speaks, the item lane's own
    // registry order the plain word ("oak_boat") — both parse
    let body = name.strip_prefix("minecraft:").unwrap_or(name);
    let (kind, chest, wood) = if let Some(wood) = body.strip_suffix("_chest_boat") {
        ("boat", true, wood)
    } else if let Some(wood) = body.strip_suffix("_chest_raft") {
        ("raft", true, wood)
    } else if let Some(wood) = body.strip_suffix("_boat") {
        ("boat", false, wood)
    } else if let Some(wood) = body.strip_suffix("_raft") {
        ("raft", false, wood)
    } else {
        return None;
    };
    // the bare `chest_boat` / `chest_raft` (no wood — the pre-split
    // naming) fall through: the chest arm's suffix needs the leading
    // underscore the bare body lacks, the plain arm leaves the word
    // "chest" — and the bare `boat` leaves it empty. All three refuse:
    // no wood, no texture, no render.
    if wood.is_empty() || wood == "chest" {
        return None;
    }
    Some((kind, chest, wood))
}

/// THE BOAT PROJECTION: the entity store's boat-family bodies, the
/// renderer's own shape bits the name parse keeps. The boat's pose rides
/// the snapshot verbatim (the same authority the mobs speak) — no lerp
/// walk, no death flip: the hull the server's word carries.
pub fn boats_view(model: &WorldModel) -> Vec<WireBoat> {
    model
        .entities()
        .filter_map(|(id, e)| {
            let name = model.entity_type_name(e.type_id)?;
            let (kind, chest, wood) = boat_family_parts(name)?;
            // THE PADDLE READ (the getPaddleState walk): the wire's
            // boolean accessor AND the rider gate — the boat's own
            // belief list non-empty (the controlling passenger the
            // first rider's own word keeps)
            let gate = model
                .vehicle_passengers(id)
                .is_some_and(|riders| !riders.is_empty());
            let paddle = |index: u8| {
                gate
                    && matches!(
                        e.data.get(&index),
                        Some(mc_protocol::EntityDataEntry::Bool(true))
                    )
            };
            Some(WireBoat {
                id,
                x: e.x,
                y: e.y,
                z: e.z,
                yaw: e.y_rot,
                raft: kind == "raft",
                chest,
                wood: wood.to_string(),
                paddle_left: paddle(BOAT_DATA_PADDLE_LEFT),
                paddle_right: paddle(BOAT_DATA_PADDLE_RIGHT),
                bubble_time: match e.data.get(&BOAT_DATA_BUBBLE_TIME) {
                    Some(mc_protocol::EntityDataEntry::Int(t)) => *t,
                    _ => 0,
                },
                hurt_time: match e.data.get(&BOAT_DATA_HURT) {
                    Some(mc_protocol::EntityDataEntry::Int(t)) => *t,
                    _ => 0,
                },
                hurt_dir: match e.data.get(&BOAT_DATA_HURTDIR) {
                    Some(mc_protocol::EntityDataEntry::Int(d)) => *d,
                    _ => 1,
                },
                damage: match e.data.get(&BOAT_DATA_DAMAGE) {
                    Some(mc_protocol::EntityDataEntry::Float(v)) => *v,
                    _ => 0.0,
                },
            })
        })
        .collect()
}

/// One wire arrow as the flight lane consumes it — the Add Entity
/// snapshot's pose AND motion verbatim (the server's own word, the
/// same lane the mobs and the hulls ride). The vanilla client's own
/// law the projection serves: the projectile the server spawned
/// becomes a CLIENT-SIDE entity (`recreateFromPacket`) whose flight
/// the client's own `AbstractArrow.tick` simulates from the spawn
/// word's initial velocity — the smooth 20 Hz flight the 250 ms
/// refresh never paces (the mobs' lerpTo walk the syncs speak, the
/// arrow's own physics the spawn word arms).
#[derive(Debug, Clone, PartialEq)]
pub struct WireArrow {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The spawn word's own motion — the LP Vec3 the Add Entity
    /// packet carried (the shoot's velocity the server's
    /// shootFromRotation spoke, the decode's 1/32766 fold the LP lane
    /// answers). The flight sim's initial `deltaMovement`.
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    /// The flight rotation the spawn byte unpacked (the render's
    /// submit fold the same degrees walk).
    pub yaw: f32,
    pub pitch: f32,
    /// THE CRIT'S OWN BYTE — the Set Entity Data accessor
    /// `ARROW_DATA_FLAGS_ID` (AbstractArrow.ID_FLAGS, 15) bit
    /// `ARROW_FLAG_CRIT` (0x01, the mask the setFlag OR folds): the
    /// server's own setCritArrow arm the tracker's first metadata
    /// sync ships, the trail particles the flight lane spawns. The
    /// byte's absence the honest silence keeps (false — the plain
    /// shot trails nothing).
    pub crit: bool,
}

/// THE ARROW PROJECTION: the entity store's `minecraft:arrow` bodies,
/// the flight lane's own spawn words. Every other type id stays honest
/// data the screen doesn't draw (the mob and boat filters' own shape).
/// The other projectile types (spear/trident, spectral, tipped) stay
/// outside v1 — the arrow the skeleton's bow and the player's own
/// release speak is the projectile the lanes already render.
pub fn arrows_view(model: &WorldModel) -> Vec<WireArrow> {
    model
        .entities()
        .filter_map(|(id, e)| {
            let name = model.entity_type_name(e.type_id)?;
            if name != "minecraft:arrow" {
                return None; // not-yet-drawn types stay honest data
            }
            // THE FLAGS BYTE (the accessor 15 the class tree speaks —
            // the Byte serializer the crit bit rides; any other entry
            // shape or the byte's ABSENCE the plain-shot silence keeps)
            let crit = match e.data.get(&crate::mob::ARROW_DATA_FLAGS_ID) {
                Some(mc_protocol::play::EntityDataEntry::Byte(b)) => {
                    *b as u8 & crate::mob::ARROW_FLAG_CRIT != 0
                }
                _ => false,
            };
            Some(WireArrow {
                id,
                x: e.x,
                y: e.y,
                z: e.z,
                vx: e.motion[0],
                vy: e.motion[1],
                vz: e.motion[2],
                yaw: e.y_rot,
                pitch: e.x_rot,
                crit,
            })
        })
        .collect()
}

/// One wire THROWN shot as the flight lane consumes it — the Add
/// Entity store's `minecraft:snowball` / `minecraft:egg` bodies, the
/// dispenser's (and the player's) shots the server's own words spoke.
/// The pose AND the motion ride the spawn packet verbatim — the arc
/// the client's own tick simulates between the refreshes (the same
/// law the net-arrow lane wears).
#[derive(Debug, Clone, PartialEq)]
pub struct WireThrown {
    pub id: i32,
    /// THE KIND'S OWN WORD — the type name the registry named: `true`
    /// the `minecraft:snowball` speaks, `false` the `minecraft:egg`
    /// (the shatter burst's own sprite the byte picks, the arc the
    /// same ThrowableProjectile walk both wear).
    pub snowball: bool,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The spawn word's own motion — the LP Vec3 the Add Entity
    /// packet carried (the shoot's velocity the server's
    /// shootFromRotation spoke, the decode's 1/32766 fold the LP lane
    /// answers). The flight's initial `deltaMovement`.
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
}

/// THE THROWN PROJECTION: the entity store's `minecraft:snowball` /
/// `minecraft:egg` bodies — the dispenser's (and the player's) own
/// shots the server spawned. Every other type id stays honest data
/// the screen doesn't draw (the mob/boat/arrow filters' own shape);
/// the kind byte the two names the registry's own word keeps.
pub fn thrown_view(model: &WorldModel) -> Vec<WireThrown> {
    model
        .entities()
        .filter_map(|(id, e)| {
            let name = model.entity_type_name(e.type_id)?;
            let snowball = if name == "minecraft:snowball" {
                true
            } else if name == "minecraft:egg" {
                false
            } else {
                return None; // not-yet-drawn types stay honest data
            };
            Some(WireThrown {
                id,
                snowball,
                x: e.x,
                y: e.y,
                z: e.z,
                vx: e.motion[0],
                vy: e.motion[1],
                vz: e.motion[2],
            })
        })
        .collect()
}

/// One wire ARROW position sync — the Entity Position Sync packet's
/// own word for a `minecraft:arrow` entity, projected from the model's
/// pending-sync mailbox (see [`crate::world_model::ArrowSyncArm`]): the
/// server's authoritative correction the net-arrow lane re-poses at
/// (the 26.2 handler's near/far law — interpolate inside the 64-cell
/// band, snap beyond it). The velocity word is deliberately absent —
/// the handler's raw walk never reads it, the sim's own physics keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct WireArrowSync {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The synced yaw, verbatim (the cross's own rotation the render
    /// walk reads).
    pub yaw: f32,
    /// The synced pitch, verbatim.
    pub pitch: f32,
}

/// One wire FIREWORK SYNC — the Entity Position Sync packet's own word
/// for a `minecraft:firework_rocket` entity, projected from the
/// model's pending-sync mailbox (see
/// [`crate::world_model::FireworkSyncArm`]): the server's
/// authoritative correction the wire-rocket sim re-poses at (the
/// 26.2 handler's near/far law — interpolate inside the 64-cell
/// band, snap beyond it). The velocity word is deliberately absent —
/// the handler's raw walk never reads it, the sim's own flight
/// keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct WireFireworkSync {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The synced yaw, verbatim (the render's own walk never reads
    /// it — the axis/billboard lane the camera's own constants pose
    /// — the arm's verbatim pair the sync's shape keeps).
    pub yaw: f32,
    /// The synced pitch, verbatim.
    pub pitch: f32,
}

/// One wire FIREWORK ROCKET as the client sim consumes it — the Add
/// Entity snapshot's pose verbatim + the spawn word's motion (the LP
/// Vec3 the flight sim consumes) + the SHOT_AT_ANGLE word the data
/// accessor keeps. The vanilla ClientLevel's own recreateFromPacket
/// law: the client-side rocket the packet's words bank, the flight
/// the client's own tick answers between the server's corrections.
#[derive(Debug, Clone, PartialEq)]
pub struct WireFirework {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The spawn word's own motion — the LP Vec3 the Add Entity
    /// packet carried (the shoot's initial velocity the straight
    /// flight keeps). The flight sim's initial `deltaMovement`.
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    /// THE SHOT-AT-ANGLE WORD — the Set Entity Data accessor 10
    /// (javap `FireworkRocketEntity.<clinit>` the defineId triple
    /// speaks: ITEM_STACK 8, OPTIONAL_UNSIGNED_INT 9, BOOLEAN 10) the
    /// render's axis walk reads: the TRUE arm the ZP/YP/XP rotations
    /// wear, the FALSE the plain billboard keeps. The byte's absence
    /// the honest silence keeps (false — the dispenser's plain shot
    /// the billboard lane renders).
    pub shot_at_angle: bool,
}

/// THE FIREWORK PROJECTION: the entity store's `minecraft:firework_rocket`
/// bodies, the flight lane's own spawn words. Every other type id stays
/// honest data the screen doesn't draw (the arrow and mob filters' own
/// shape).
pub fn fireworks_view(model: &WorldModel) -> Vec<WireFirework> {
    model
        .entities()
        .filter_map(|(id, e)| {
            let name = model.entity_type_name(e.type_id)?;
            if name != "minecraft:firework_rocket" {
                return None; // not-yet-drawn types stay honest data
            }
            // THE SHOT-AT-ANGLE BYTE (the accessor 10 the class tree
            // speaks — the Boolean serializer the render's axis walk
            // reads; any other entry shape or the byte's ABSENCE the
            // plain-billboard silence keeps)
            let shot_at_angle = matches!(
                e.data.get(&crate::mob::FIREWORK_DATA_SHOT_AT_ANGLE_ID),
                Some(mc_protocol::play::EntityDataEntry::Bool(true))
            );
            Some(WireFirework {
                id,
                x: e.x,
                y: e.y,
                z: e.z,
                vx: e.motion[0],
                vy: e.motion[1],
                vz: e.motion[2],
                shot_at_angle,
            })
        })
        .collect()
}

/// One wire mob as the renderer consumes it — the Add Entity
/// snapshot's pose verbatim (the server's own authority, the
/// `lerpTo` law the client walks): the numeric id (the update key
/// the refresh lane matches), the world doubles, the body yaw, the
/// head pitch, the ABSOLUTE head yaw (`yHeadRot` — the offset the
/// render's netHeadYaw extraction derives), and the registry NAME
/// the type id resolved through (`minecraft:zombie` renders).
#[derive(Debug, Clone, PartialEq)]
pub struct WireMob {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
    /// The metadata's own health word (LivingEntity's DATA_HEALTH_ID 9
    /// — the FLOAT accessor the Set Entity Data store keeps, the
    /// clinit defineId walk's own order FLAGS 8 then HEALTH 9):
    /// `None` while the server never spoke the accessor — the honest
    /// no-opinion the death walk never mistakes for a kill.
    pub health: Option<f32>,
    /// The hurt flash's remaining window (the Hurt Animation packet's
    /// own arm — the animateHurt 10-tick law the mailbox shipped for
    /// this id), 0 when the server never spoke the flash. The
    /// mailbox's shipped value: the mob lane's own tick counts it
    /// down after the landing (the client entity's own clock).
    pub hurt_time: i32,
    /// The metadata's own BURNING WORD (the shared-flags accessor —
    /// index 0, the BYTE serializer, bit 0: `Entity.isOnFire`'s own
    /// `getSharedFlag(0)` the 26.2 bytecode speaks): true while the
    /// server says the mob burns, false while the accessor never
    /// spoke (the honest unburnt — the silence never ignites).
    pub on_fire: bool,
    /// The metadata's own CROUCH WORD (the same shared-flags accessor
    /// — bit 1: `Entity.isCrouching`'s own `getSharedFlag(0) & 2` the
    /// vanilla client's render state speaks): true while the server
    /// says the mob bends, false while the accessor never spoke (the
    /// honest stand — the silence never crouches).
    pub crouching: bool,
    /// THE SPIDER'S OWN CLIMB WORD (the Spider's DATA_FLAGS_ID 16 byte
    /// the same class-tree walk the wool's own correction wears — the
    /// monster branch the AgeableMob pair never takes, the bit 0x1 the
    /// isClimbing get speaks): true while the server says the arachnid
    /// presses the wall, false while the accessor never spoke or the
    /// body is another kind's (the read is the SPIDER's own gate — the
    /// index belongs to the byte's own class — and the honest flat
    /// crawl the silence keeps). THE RENDER NEVER READS IT (the
    /// vanilla client's own consumption is the client-tick physics the
    /// repo's no-extrapolation walk never runs — the positions the
    /// server's own syncs speak), the decoded state the honest store
    /// the view wears.
    pub climbing: bool,
    /// The metadata's own WOOL BYTE (Sheep's DATA_WOOL_ID 18 — the
    /// accessor the class tree lands there, the raw byte verbatim;
    /// the walk the 17 index wore skipped the Mob's own flags accessor
    /// and predated the AGE_LOCKED pair the 26.2 jar defines at 17):
    /// the sheared bit + the dye nibble the merge decodes through the
    /// Sheep.isSheared/getColor laws. 0 = the SynchedEntityData ctor's
    /// own default (unsheared, WHITE) — the silence the vanilla
    /// client's local default speaks, and the honest 0 the other
    /// bodies' projections carry (the wool word never asks for their
    /// index-18 traffic).
    pub wool_byte: u8,
    /// THE BABY WORD (the accessor the TWO families' own walks land at
    /// the SAME slot 16 — the zombie's own DATA_BABY_ID Boolean the
    /// monster branch wears, the AgeableMob pair's first Boolean the
    /// animals wear; the SPIDER's own flags byte the slot shares and
    /// the kind gate keeps apart): true while the server says the body
    /// is the small one, false while the accessor never spoke or the
    /// body is the spider's (the honest adult the silence keeps). The
    /// render's own scale lane reads the verdict the age law answers —
    /// the -1/1 words the client's own getAge split wears.
    pub baby: bool,
    /// THE CHICKEN VARIANT'S OWN WORD (the CHICKEN_VARIANT holder
    /// lane the slot-18 entry carries — `ChickenVariant(registry_id)`
    /// the bias-zero varint the decode keeps, the name the synced
    /// registry's arrival-order table resolves): `Some("minecraft:cold")`
    /// the synced cold variant wears, `None` while the accessor never
    /// spoke or the body is another kind's (the read is the CHICKEN's
    /// own gate — the honest Temperate default the variant table's
    /// priority-0 arm keeps). The render's own model pick reads the
    /// verdict the model-type law answers (cold.json's `"model":
    /// "cold"` the ColdChickenModel names).
    pub chicken_variant: Option<String>,
    /// THE PIG VARIANT'S OWN WORD (the PIG_VARIANT holder the slot-19
    /// entry carries — the CHICKEN's word the same law speaks, the
    /// PIG's own kind gate the read keeps): `Some("minecraft:cold")`
    /// the synced cold pig wears, `None` the honest Temperate keeps.
    pub pig_variant: Option<String>,
    /// THE COW VARIANT'S OWN WORD (the COW_VARIANT holder the slot-18
    /// entry carries — the same law the pig's word keeps, the COW's
    /// own kind gate): `Some("minecraft:warm")` the synced warm cow
    /// wears, `None` the honest Temperate keeps.
    pub cow_variant: Option<String>,
    /// THE CHICKEN SOUND VARIANT'S OWN WORD (the
    /// CHICKEN_SOUND_VARIANT holder the slot-19 entry carries — the
    /// voice set the synced name picks, the classic the never-spoken
    /// slot's honest default keeps).
    pub chicken_sound_variant: Option<String>,
    /// THE PIG SOUND VARIANT'S OWN WORD (the PIG_SOUND_VARIANT holder
    /// the slot-20 entry carries — the same law the chicken's word
    /// keeps, the PIG's own kind gate).
    pub pig_sound_variant: Option<String>,
    /// THE COW SOUND VARIANT'S OWN WORD (the COW_SOUND_VARIANT holder
    /// the slot-19 entry carries — the same law the pair keeps).
    pub cow_sound_variant: Option<String>,
    /// THE HORSE VARIANT'S OWN WORD (the DATA_ID_TYPE_VARIANT int the
    /// slot-19 entry carries — the class-tree walk the
    /// HORSE_DATA_TYPE_VARIANT_ID doc banks, the INT serializer the
    /// plain lane rides): the PACKED coat the low byte wears (the
    /// `getVariant`'s `int & 0xFF` arm — the Variant byId walk the
    /// 26.2 bytecode speaks), the never-spoken accessor the honest 0
    /// WHITE default keeps (the `defineSynchedData` iconst_0 pair the
    /// ctor's own local default wears). The read is the HORSE's own
    /// kind gate — the other bodies' index-19 traffic the word never
    /// asks for — the merge arm the state fields sets, the render's
    /// coat pick the verdict reads.
    pub horse_variant: u8,
    /// THE HORSE MARKINGS' OWN WORD (the same packed int the high
    /// byte wears — `getMarkings`'s `(int & 0xFF00) >> 8` fold the
    /// setVariantAndMarkings pair's own inverse speaks): the spots
    /// byId walk the MarkingLayer's map keys, the never-spoken
    /// accessor the honest 0 NONE default keeps (the overlay never
    /// arms the clear coat), the same kind gate the variant word
    /// keeps.
    pub horse_markings: u8,
    /// THE EQUIPMENT WORD (the Set Equipment store's MAINHAND slot —
    /// the item id the registry's wire order resolves to the BARE
    /// name): the weapon the mob's own hand wears, the same word the
    /// offline spawn roll's record carries, the render lane's held
    /// chain reads. `None` while the server never spoke the slot (or
    /// the empty stack the packet cleared it with) — the honest
    /// unarmed, the silence never arms.
    pub held_weapon: Option<&'static str>,
    /// THE OFFHAND WORD (the Set Equipment store's slot 1 — javap
    /// ItemInHandLayer.submit's SECOND submitArmWithItem the LEFT arm
    /// the vanilla client renders): the same bare-name walk the
    /// mainhand's own word keeps. `None` while the server never spoke
    /// the slot — the natural spawn the slot never fills, the honest
    /// empty the silence keeps.
    pub held_offhand: Option<&'static str>,
    /// THE ARMOR WORDS (the Set Equipment store's FEET/LEGS/CHEST/HEAD
    /// rows — `EquipmentSlot.values()`'s own walk order the store's
    /// ordinals 2..5 index, IN THE STORE'S OWN ORDER): each row the
    /// same bare-name law the hands' words keep, the render lane's
    /// armor walk draws. The never-spoken slot the honest None keeps —
    /// the vanilla server the bare mobs' armor rows never speaks.
    pub armor: [Option<&'static str>; 4],
    /// THE BODY-SLOT WORD (the Set Equipment store's BODY ordinal 6 —
    /// the 26.2 animal-armor slot the enum's own row banks, the horse
    /// armor's SimpleEquipmentLayer HORSE_BODY lambda the render lane
    /// reads): the same bare-name law the hands' words keep. `None`
    /// while the server never spoke the slot — the bare horse the
    /// empty BODY slot carries, the honest None the silence keeps.
    pub body_armor: Option<&'static str>,
    /// THE SADDLE-SLOT WORD'S OWN VERDICT (the Set Equipment store's
    /// SADDLE ordinal 7 — the 26.2 ride slot the enum's own row banks,
    /// the SimpleEquipmentLayer HORSE_SADDLE lambda the dev-247 layer
    /// reads, the Equippable's own verdict the projection folds: the
    /// SADDLE item ALONE the slot's equippable carries, the foreign
    /// stack's bare word the honest bare keeps): true while the server
    /// says the mount rides saddled, false while the accessor never
    /// spoke (or the empty stack the packet cleared it with) — the
    /// honest bare, the silence never arms. The dev-247 overlay's
    /// five render gates the bit reads.
    pub saddled: bool,
    /// The metadata's own CUSTOM NAME (Entity's DATA_CUSTOM_NAME 2 —
    /// the accessor the class tree lands at 2, the component's plain
    /// text the projection extracts: the TAG_String verbatim, the
    /// structured form's `text` key): the name MobRenderer's
    /// checkMagicName reads for every body — the jeb_ sheep's arm
    /// rides here, the accessor never spoken is the honest unnamed
    /// (None). The read is the ENTITY's own (the name is generic
    /// entity data — the sheep's rainbow gate is only one consumer).
    pub custom_name: Option<String>,
    /// THE NAMEPLATE'S VISIBILITY BIT (the accessor 3 the same clinit
    /// walk lands — the Boolean serializer's own word). The
    /// shouldShowName gate's first arm is `isCustomNameVisible()`:
    /// the byte raised arms the floating text, the silent byte keeps
    /// the name unsaid (a named body whose server never raised the
    /// bit renders no tag — the honest gate the vanilla client rides).
    pub name_visible: bool,
    /// The synced registry's own name (`minecraft:zombie` v1 renders;
    /// anything else is the honest not-yet-drawn type).
    pub type_name: String,
    /// THE BELOW-NAME LINE (the `Entity.belowNameDisplay` walk's own
    /// projection): the BELOW_NAME slot's objective + THIS entity's
    /// row (the holder the stringUUID law keeps) joined as
    /// `"score display"` — the NO_STYLE component the vanilla text
    /// builds. `None` while the slot is silent, the objective's row
    /// for this UUID is absent, or the ten-block gate the RENDER's
    /// distance law keeps refuses (the distance is the camera's own
    /// business — the extract law runs per frame, not per ship).
    pub score_text: Option<String>,
}

/// The OPEN container window as the UI consumes it — the
/// protocol-agnostic projection of the model's `OpenContainerState`
/// (the screens stay out of the wire's types, the JoinOutcome slice's
/// own convention). The slot list rides the MENU's own numbering
/// verbatim: a chest window's slots 0..27 are the container grid, the
/// tail is the player-inventory mirror — the screen's layout lanes
/// index both out of this one list. The ids are the ITEM registry
/// order's (the same table the flat icon textures resolve through).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveContainer {
    /// The window id the server assigned (the match key the container
    /// traffic rides; retained for the future clientbound echoes).
    pub id: i32,
    /// The MenuType registry id (generic_9x3 = 2, the chest — the
    /// parse's doc table names vanilla's built-in order). The screen
    /// side routes on it: the chest is the wired menu, other menus
    /// stay honest drops until their own rounds.
    pub menu_type_id: i32,
    /// The menu's slots as `(item_id, count)` pairs, the menu's own
    /// numbering, verbatim from the store (an empty stack is the
    /// wire's own `(0, 0)` — the screen's emptiness sentinel).
    pub slots: Vec<(i32, i32)>,
    /// THE BUNDLE CONTENTS' OWN FEED (the set-slot sync the screens'
    /// map rides): the slots whose `bundle_contents` component patch
    /// the store's stacks carry — the MENU slot id keyed with the
    /// entries' `(item_id, count)` pairs in wire order. The selected
    /// index the wire never speaks (the wrap's -1 default — the
    /// screens' own belief, any CHANGED component's reset).
    pub bundle_rows: Vec<(i32, Vec<(i32, i32)>)>,
    /// The GUI cursor stack as `(item_id, count)` (the Set Content
    /// packet's carriedItem).
    pub carried: (i32, i32),
    /// The menu's revision counter (the store's `state_id` — whichever
    /// packet spoke last): the value the player's own clicks echo back
    /// (the click packet's stateId lane; the server uses it to spot a
    /// stale client and correct it).
    pub state_id: i32,
    /// THE MOUNT WINDOW'S OWN COLUMNS WORD (javap 26.2
    /// `MountScreenOpen.inventoryColumns` the dedicated packet's own
    /// lane the model's MountScreenOpen arm banks — the plain horse
    /// the base class's `iconst_0` answers, the chested donkey the
    /// `hasChest() ? 5 : 0` law the 15-seat window the
    /// `getInventorySize(columns) = columns * 3` menu speaks). The
    /// non-mount windows the 0 the field never reads.
    pub mount_columns: i32,
    /// THE MOUNT WINDOW'S OWN BINDING WORD (javap 26.2
    /// `MountScreenOpen.entityId` the fixed int lane the store banks —
    /// the packet's own entity id the mount the `level.getEntity`
    /// lookup names, the `HorseInventoryMenu` ctor's horse the menu
    /// binds, the screens' live lane the binding word carries). The
    /// non-mount windows the 0 the field never reads.
    pub mount_entity_id: i32,
    /// THE MENU'S OWN DATA SLOTS (the Set Data packet's projection —
    /// the furnace progress family's store): the id-indexed words the
    /// store banks (the furnace's four: lit remaining, lit total,
    /// cook progress, cook total — the AbstractFurnaceScreen's flame
    /// and arrow folds the screen's own law reads). A word the packet
    /// never spoke stays absent (the Vec's own length the store's
    /// growth speaks, the screen's zeros the absent reads answer).
    pub data_slots: Vec<i32>,
    /// THE WINDOW'S OWN TITLE (the OpenScreen word's Component — the
    /// anonymous-root compound's bytes the store retains verbatim;
    /// the decode is the screen's act, the text/translate rows the
    /// canvas renders). Empty bytes = the wire never spoke — the
    /// default lang row the canvas banks (the honest fallback).
    pub title_nbt: Vec<u8>,
    /// THE MERCHANT'S OWN BANK (the store's MerchantBank the
    /// projection feeds — the offers + the level/xp/flag tail the
    /// handleMerchantOffers walk banked). `None` on every NON-merchant
    /// window (the instanceof mirror the projection's own type check
    /// speaks); a live merchant window the SOME keeps — the offers
    /// the packet never spoke the empty Vec answers (the fresh
    /// window's own bank).
    pub merchant: Option<MerchantView>,
}

/// THE MERCHANT'S OWN VIEW WORDS (the store's bank projected for the
/// UI — the pairs the canvas draws and the press lane banks): the
/// offer's `(item_id, count)` pairs the icon lane serves, the
/// out-of-stock + uses/maxUses scalars the row's honesty keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MerchantOfferView {
    /// The first buy cost — the `(item_id, count)` pair.
    pub cost_a: (i32, i32),
    /// The optional second buy cost — the pair the wire's optional
    /// lane never spoke the None keeps.
    pub cost_b: Option<(i32, i32)>,
    /// The trade's product — the `(item_id, count)` pair.
    pub result: (i32, i32),
    /// THE OFFER'S OWN KIND WORD (the result stack's potion_contents
    /// patch the projection banks — the 343 extraction the offer's
    /// own product re-wears; the kindless stack the NONE the honest
    /// default keeps — the cleric's potion trade the word the result
    /// bank serves)
    pub result_kind: i32,
    /// The out-of-stock word.
    pub out_of_stock: bool,
    /// The trade's uses / max-uses pair (the stock's own words).
    pub uses: i32,
    pub max_uses: i32,
    /// THE TRADE'S OWN XP REWARD (javap 26.2 MerchantOffer.getXp —
    /// the third readInt the wire's scalar lane carries; the take's
    /// own `overrideXp(getVillagerXp() + offer.getXp())` walk the
    /// result-slot round banks)
    pub xp: i32,
}

/// The merchant window's projected bank (the store's MerchantBank
/// mirror — the offers in wire order + the villager words).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MerchantView {
    /// The trade offers in wire order.
    pub offers: Vec<MerchantOfferView>,
    /// The villager's trading level.
    pub level: i32,
    /// The villager's xp.
    pub xp: i32,
    /// The show-progress-bar word.
    pub show_progress: bool,
    /// The can-restock word.
    pub can_restock: bool,
}

/// The click's input modes, the UI-facing mirror of the wire's own
/// `ContainerInput` enum (the 26.2 registration order — the official
/// codec's `getEnumConstants()` order, dumped by the checked-in
/// `ReflectContainerClick.java`). The player's left press speaks
/// Pickup; the rest are the menu-interaction rounds' own lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerInput {
    Pickup,
    QuickMove,
    // THE SWAP LANE RIDES (the checkHotbarKeyPressed walk's own wire —
    // the digit press the live session's ServerboundContainerClickPacket
    // speaks, the button the hotbar row / the 40 the offhand keys)
    Swap,
    // THE CLONE LANE RIDES (the mouseClicked walk's own flag arm —
    // the middle press the creative materials the hovered seat's
    // full-stack copy answers, the safeClone law the cursor alone
    // mutates)
    Clone,
    Throw,
    // THE QUICKCRAFT LANE RIDES (the quickCraftToSlots walk's own
    // triple — the drag's release the START/ADDs/END packets speak,
    // the masked button the (button & 3) | (type << 2) encoding wears)
    QuickCraft,
    // THE PICKUP_ALL LANE RIDES (the mouseReleased walk's own wire —
    // the double-click the live session's ServerboundContainerClickPacket
    // speaks, the spread the changed map names)
    PickupAll,
}

/// One clicked slot, as the screen emits it (the protocol-agnostic
/// record the window's translation lane turns into the wire's own
/// click). The window id and the revision ride the LIVE store's
/// last-known values — the projection's own fields, not the screen's
/// guesses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerClick {
    /// The live window's id (the store's open container).
    pub window_id: i32,
    /// The menu's revision the client last saw.
    pub state_id: i32,
    /// The clicked slot, the MENU's own numbering (the chest grid
    /// 0..27, the player mirror 27..63).
    pub slot: i16,
    /// The button (the left press's 0; the right press is the
    /// split-stack round's own lane).
    pub button: i8,
    /// The click's input mode (Pickup for the plain left press,
    /// QuickMove for the shift-click — the vanilla hasShiftDown query
    /// overrides the click type for either button).
    pub input: ContainerInput,
    /// The client's believed per-slot deltas — the prediction's own
    /// output, the menu's slot numbering with the post-click (item_id,
    /// count) pairs (the (0, 0) sentinel rides the wire as the
    /// HashedStack's own emptiness). Empty without a prediction.
    pub changed: Vec<(i16, (i32, i32))>,
    /// The client's believed cursor AFTER the click (the (0, 0)
    /// emptiness sentinel).
    pub carried: (i32, i32),
}

/// The player's container command as the screen emits it: a clicked
/// slot, or the player's OWN close (the Escape/E echo the clientbound
/// Container Close lane mirrors). The command lane rides the live
/// session's worker — the frame thread emits, the worker speaks the
/// wire (the session's send path).
#[derive(Debug, Clone, PartialEq)]
pub enum ContainerCommand {
    Click(ContainerClick),
    Close { window_id: i32 },
    /// The player's OWN hotbar selection (the vanilla keyPress's lane):
    /// the SELECTION-relative 0..8 slot the number keys speak. The
    /// worker moves the store's selection (the local prediction — the
    /// hand follows through the store's own projection) and echoes the
    /// serverbound Set Carried Item (the dump's short-shaped slot).
    SelectHotbar { selection: u8 },
    /// THE CREATIVE SLOT'S OWN WIRE (the vanilla
    /// `gameMode.handleCreativeModeItemAdd`'s echo — the
    /// ServerboundSetCreativeModeSlotPacket the hotbar LOAD walk
    /// speaks per stack, the CONTAINER id the slot field rides — the
    /// menu numbering's 36..44 the hotbar row keys). The worker's
    /// store-half the local prediction speaks FIRST (the
    /// [`crate::world_model::WorldModel::set_window_slot`] walk —
    /// the creative client the authority keeps), the packet the echo
    /// rides after (the server's own creative handler the verdict
    /// accepts).
    CreativeSetSlot { slot: i32, item: (i32, i32) },
    /// THE DROP'S OWN WIRE (the vanilla
    /// `gameMode.handleCreativeModeItemDrop`'s echo — the
    /// ServerboundSetCreativeModeSlotPacket the -1 slotNum the DROP
    /// signal carries: pc 79-92 the walk's own send, the ctor's
    /// `iconst_m1` the slot field speaks). The item the DROPPED stack
    /// rides (the taken copy the Q lane wears — the count the wire's
    /// stack field carries). The worker's store-half speaks NOTHING
    /// (the client's own belief the drop walk already served — the
    /// local entity the aimed throw spawns, the slot the take's own
    /// mutation wears; the server's verdict the entity's own spawn
    /// answers, the inventory's truth the companion
    /// [`ContainerCommand::CreativeSetSlot`] words carry — the
    /// broadcast diff the slot rows re-sync).
    CreativeDrop { item: (i32, i32) },
    /// THE FALL-FLYING START's own wire (the vanilla
    /// `LocalPlayer.aiStep` pcs 679-694 walk — the
    /// ServerboundPlayerCommandPacket the tryToStart verdict's own
    /// success sends): the START_FALL_FLYING action ordinal the
    /// worker's entity-id resolution rides, the zero data VarInt the
    /// ctor keeps. THE RIDE-JUMP'S OWN WORD (the
    /// sendRidingJump walk the release edge speaks — the
    /// START_RIDING_JUMP ordinal the charge's
    /// `floor(scale * 100.0f)` fold the data VarInt carries, the
    /// offline lane the command's live gate refuses).
    PlayerCommand { action: i32, data: i32 },
    /// THE MIDDLE-CLICK PICK's wire half (the vanilla
    /// `MultiPlayerGameMode.handlePickItemFromBlock`'s own lane — the
    /// packet send ALONE, the inventory law server-side): the clip's
    /// hit voxel and the Ctrl flag the packet's includeData slot
    /// rides. The client predicts NOTHING here (the offline store walk
    /// the pick's own lane keeps is the OFFLINE world's answer) — the
    /// server's verdict rides the clientbound Set Held Slot echo back
    /// through its gate, the store the server's to move.
    PickBlock {
        pos: (i32, i32, i32),
        include_data: bool,
    },
    /// THE BUNDLE SELECTION's wire half (the vanilla
    /// `BundleMouseActions.toggleSelectedBundleItem`'s own echo — the
    /// ServerboundSelectBundleItemPacket the scroll's tail sends after
    /// the local set): the hovered slot's MENU id (the walk's own
    /// numbering — the chest's grid/mirror the rects keep, the
    /// inventory's menu order) and the selection the walk moved (the
    /// wrap the `[0, n)` domain lands). The worker speaks the packet
    /// through the session's send path.
    SelectBundleItem {
        slot_id: i32,
        selected_item_index: i32,
    },
    /// The right-mouse USE (the vanilla gameMode.useItem's own lane):
    /// the camera's angles converted to the vanilla wire degrees
    /// ([`wire_angles`]), the MAIN_HAND ordinal the worker speaks.
    UseItem { yaw: f32, pitch: f32, hand: u8 },
    /// The use ON A BLOCK (the vanilla gameMode.useItemOn's own lane —
    /// the block half of the use arc): the client clip's hit (the hit
    /// voxel, the entry face's Direction ordinal, the cursor floats the
    /// wire's writeBlockHitResult speaks — the hit location minus the
    /// block origin — and the eye-inside flag) and the hand ordinal the
    /// useOn ctx wore (the MAIN 0, the OFF 1 — the packet's own field
    /// the vanilla for-each-hand walk speaks). The worker speaks the
    /// same monotonic prediction sequence the use/release echo (the
    /// serverbound Use Item On packet).
    UseItemOn {
        hand: u8,
        pos: (i32, i32, i32),
        face: u8,
        cursor: (f32, f32, f32),
        inside: bool,
    },
    /// THE BEACON EFFECTS' OWN WIRE (the vanilla
    /// `BeaconConfirmButton.onPress`'s echo — the
    /// ServerboundSetBeaconPacket the confirm speaks BEFORE the
    /// closeContainer tail: the `Optional<Holder<MobEffect>>` pair the
    /// client's own selection carries — the Some the raw MobEffect id
    /// wears, the None the empty selection keeps; the power buttons
    /// the dump's own onPress law the client-local verdict banks — NO
    /// ButtonClick word the candidate's guess wore, the bytes retire
    /// it). The worker speaks the packet through the session's send
    /// path (the close the companion command the confirm's own tail
    /// answers).
    SetBeacon {
        primary: Option<i32>,
        secondary: Option<i32>,
    },
    /// THE TRADE'S OWN SELECT WIRE (the vanilla
    /// `MerchantScreen.postButtonClick`'s echo — the
    /// ServerboundSelectTradePacket the pressed row's offer INDEX the
    /// VarInt lane carries: the `setSelectionHint(shopItem)` +
    /// `tryMoveItems(shopItem)` pair the menu's client-local halves
    /// bank BEFORE the send, the packet the send tail speaks). The
    /// worker the packet alone speaks (the prediction-free lane —
    /// the server's own trade apply the input/result seat echoes
    /// answer, the offers' refresh the packets' own words re-bank).
    SelectTrade {
        /// The selected offer's index (the wire's own shopItem word).
        item: i32,
    },
    /// The use RELEASE (the vanilla gameMode.releaseUsingItem's own
    /// echo — the RELEASE_USE_ITEM action at BlockPos.ZERO / DOWN).
    ReleaseUse,
    /// THE OFFHAND SWAP's wire half (the vanilla handleKeybinds's
    /// keySwapOffhand lane — the ServerboundPlayerActionPacket's
    /// SWAP_ITEM_WITH_OFFHAND action at BlockPos.ZERO / Direction.DOWN,
    /// the 3-arg ctor's sequence 0). The local swap the SAME store
    /// prediction the selection lane speaks (the worker moves its own
    /// slots, the server's slot echo the wholesale replace answers),
    /// the wire the packet alone rides.
    SwapOffhand,
    /// THE ANVIL'S OWN RENAME WORD (the dev-202 round — the vanilla
    /// AnvilScreen.onNameChanged's wire half — the
    /// ServerboundRenameItemPacket the setItemName verdict TRUE sends,
    /// the typed word the UTF string carries, the identity reset the
    /// empty string wears). The worker the packet alone speaks (the
    /// server's own recompute the result seat answers — the client's
    /// belief the wire's slot echo re-banks).
    RenameItem {
        /// The typed word (the MAX_NAME_LENGTH 50 cap the field's own
        /// gate keeps, the blank string the remove arm wears).
        name: String,
    },
    /// THE WORLD Q-DROP's wire half (the vanilla handleKeybinds's
    /// keyDrop lane — the ServerboundPlayerActionPacket's
    /// DROP_ITEM / DROP_ALL_ITEMS action the wholeStack boolean keys,
    /// BlockPos.ZERO / Direction.DOWN, the 3-arg ctor's sequence 0).
    /// The local take the SAME belief the removeFromSelected law
    /// speaks (the prediction's own truth — the sub-echo window the
    /// wholesale refresh re-banks), the drop entity the server's own
    /// Add Entity lane answers (the client-side spawn the prediction
    /// never duplicates).
    DropKey {
        whole_stack: bool,
    },
    /// THE STAB's wire half (the vanilla startAttack's piercing branch —
    /// the ServerboundPlayerActionPacket's STAB action at BlockPos.ZERO /
    /// Direction.DOWN, the 3-arg ctor's sequence 0). The PIERCING_WEAPON
    /// stack's left press the hit walk never reaches — the packet, the
    /// swing, the ticker reset, the whoosh the branch's own tail speaks.
    Stab,
    /// The movement wire (the body's sendPosition dispatch): one of the
    /// four ServerboundMovePlayer packets the tick named. The body's
    /// own bookkeeping decides WHICH (the 2.0E-4 law, the 20-tick
    /// reminder, the ground/collision StatusOnly); the worker speaks
    /// the packet through the session's send path.
    MovePosRot {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
        horizontal_collision: bool,
    },
    MovePos {
        x: f64,
        y: f64,
        z: f64,
        on_ground: bool,
        horizontal_collision: bool,
    },
    MoveRot {
        yaw: f32,
        pitch: f32,
        on_ground: bool,
        horizontal_collision: bool,
    },
    MoveStatus {
        on_ground: bool,
        horizontal_collision: bool,
    },
    /// THE DIG ARC's wire send (the vanilla gameMode's destroy half —
    /// the Player Action packet's START/ABORT/STOP actions the dig state
    /// machine produced). The worker speaks the packet through the SAME
    /// monotonic prediction sequence the use arc carries.
    DigAction {
        action: u8,
        pos: (i32, i32, i32),
        face: u8,
    },
    /// The arm SWING (the vanilla LocalPlayer.swing's echo — the attack
    /// press's own beat and every mining beat the hold speaks).
    Swing,
    /// THE WIRE BODY'S OWN ATTACK (the vanilla gameMode.attack's lane):
    /// the server's entity id the 26.2's dedicated Attack packet
    /// carries — the record's ONE VarInt the clinit composite speaks.
    /// The worker speaks the packet BEFORE the swing beat (the dump's
    /// own order), the wire body's health the server's to keep (the
    /// Hurt echo the hurt lane renders the verdict the client never
    /// predicts).
    Attack { entity_id: i32 },
    /// THE WIRE BODY'S OWN INTERACT (the vanilla gameMode.interact's
    /// lane): the flat Interact record the right press ON A BODY
    /// speaks — the server's entity id, the CURSOR the hit location
    /// minus the body's origin (the LpVec3 the location field rides),
    /// the shift the isShiftKeyDown carries. The worker speaks the
    /// packet; the interaction the server's to resolve (the local
    /// prediction the wire body never runs — the echo the entity-event
    /// lane owes).
    Interact {
        entity_id: i32,
        cursor: (f64, f64, f64),
        shift: bool,
    },
    /// The death screen's RESPAWN (the vanilla DeathScreen's own
    /// serverbound echo: the Client Command packet's PERFORM_RESPAWN
    /// action — the server respawns the player and re-streams the
    /// position and the vitals).
    Respawn,
    /// THE STATS SCREEN'S OWN WIRE (the vanilla open walk's
    /// serverbound echo: the Client Command packet's REQUEST_STATS
    /// action — the server the award-stats broadcast answers, the
    /// decode the follow-up round serves).
    RequestStats,
    /// THE INPUT WIRE (the vanilla `LocalPlayer.tick`'s own echo —
    /// `lastSentInput != input.keyPresses()` sends one
    /// ServerboundPlayerInputPacket): the seven booleans' record the
    /// movement lane rebuilt, the worker speaks the ONE byte. The
    /// riding lanes read it server-side (the boat's steering, the
    /// shift's dismount ask).
    PlayerInput {
        forward: bool,
        backward: bool,
        left: bool,
        right: bool,
        jump: bool,
        shift: bool,
        sprint: bool,
    },
    /// THE PADDLE WIRE (the vanilla `AbstractBoat.tick`'s own send —
    /// ONE ServerboundPaddleBoatPacket every client tick while the
    /// boat carries the local player, the two booleans the
    /// controlBoat law derived from the input record): the riding
    /// tick's unconditional word, the server stores the booleans
    /// into the boat's entity data (the echo the Set Entity Data
    /// lane speaks back to every viewer).
    PaddleBoat { left: bool, right: bool },
    /// THE NETWORK CHARTS' OWN GATE (the vanilla
    /// ClientPacketListener.tick's `showNetworkCharts()` lane — the
    /// ping request the monitor's tick sends EVERY client tick while
    /// the F3+3 chart shows): the frame thread's toggle state rides
    /// the command channel, the worker's own loop ticks the
    /// ServerboundPingRequestPacket send at the vanilla cadence while
    /// the flag sleeps (the raise arms the monitor, the lower
    /// disarms it — the pong responses the worker logs into the
    /// chart's own sample ring).
    NetworkCharts(bool),
    /// THE FPS CHARTS' OWN SUBSCRIPTION (the vanilla
    /// ClientDebugSubscriber.tick's `showFpsCharts()` lane — the
    /// remote-subscription set the flag answers: {DEDICATED_SERVER_
    /// TICK_TIME} the raised lane speaks, the empty set the lowered
    /// one): the frame thread's toggle state rides the command
    /// channel, the worker's own loop walks the equality gate the
    /// subscriber's tick keeps and sends the
    /// ServerboundDebugSubscriptionRequestPacket ONLY on the set's
    /// change (the tick-time debug samples the subscription arms —
    /// the ClientboundDebugSamplePacket broadcasts the TPS chart's
    /// columns speak).
    FpsCharts(bool),
    /// THE CHAT SEND'S WIRE HALF (the vanilla `ClientPacketListener
    /// .sendChat`'s own lane): the trimmed message the ChatScreen's
    /// submit speaks (the 256-char EditBox cap the input walk keeps),
    /// the ServerboundChatPacket the worker's send path rides (the
    /// unsigned session's zero-salt / absent-signature / empty
    /// last-seen walk — see `mc_protocol::play::encode_chat`). The
    /// LOCAL echo the submit skips on this lane — the server's own
    /// Player Chat echo rides back through the pump into the display
    /// queue, exactly like the real client's.
    SendChat { message: String },
    /// THE COMMAND SEND'S WIRE HALF (the vanilla `sendCommand`'s own
    /// lane — the ChatScreen's `string.substring(1)` strip the submit
    /// already speaks): the command BODY the ServerboundChatCommand
    /// Packet carries (the 26.2 packet ONE bare utf — the signed-era
    /// fields dropped). The server's answer rides the system/player
    /// chat lanes back.
    SendChatCommand { command: String },
    /// THE SUGGESTION REQUEST'S WIRE HALF (the vanilla
    /// ClientSuggestionProvider.customSuggestion's own lane — the
    /// ServerboundCommandSuggestionPacket the ChatScreen's '/'-typing
    /// walk sends on EVERY edit the responder fires: the incrementing
    /// transaction id the pending gate remembers, the FULL input the
    /// leading '/' rides (the server's own `if (peek == '/') skip()`
    /// the strip keeps — see `mc_protocol::play
    /// ::encode_command_suggestion`). The reply rides the
    /// CommandSuggestions event back through the pump — the list the
    /// chat screen renders, the Tab/arrow walk the selection speaks.
    RequestCommandSuggestions { id: i32, command: String },
    /// THE ABILITIES WIRE (the vanilla `LocalPlayer.onUpdateAbilities`'s
    /// own echo — the ServerboundPlayerAbilitiesPacket the flying
    /// CHANGED tick sends): the body's flying state the aiStep arms
    /// earned — the spectator sync (pc 529), the double-tap toggle
    /// (pc 635), the landing retire (pc 1133) — the ONE byte the
    /// write's `ior 2` law keeps (see
    /// `mc_protocol::play::encode_player_abilities`). The vanilla
    /// loc6 flag the walk banks is THIS lane's own trigger — the
    /// changed tick speaks, the stable ticks the wire keeps silent.
    PlayerAbilities { flying: bool },
    /// THE GAME-MODE WIRE (the vanilla
    /// `GameModeSwitcherScreen.switchToHoveredGameMode`'s own send —
    /// the F4 apply's serverbound half): the hovered mode's GameType
    /// id the ServerboundChangeGameModePacket carries, the mode the
    /// SERVER's belief owns — the switcher's walk predicts NOTHING
    /// locally (pcs 49-60: the send ALONE, the server's own answer
    /// the clientbound echo rides back through its gate; see
    /// `mc_protocol::play::encode_change_game_mode`).
    ChangeGameMode { mode_id: i32 },
    /// THE MENU BUTTON'S OWN WIRE (the vanilla
    /// `MultiPlayerGameMode.handleInventoryButtonClick`'s own echo —
    /// the ServerboundContainerButtonClickPacket the enchant table's
    /// option row the spell click speaks): the live window's id the
    /// container field rides, the pressed row's id the button field
    /// wears (the two plain-int fields the ctor's `(II)` the checked-in
    /// disasm banks). The prediction-free lane the pickup's echo wears
    /// — the server's own `clickMenuButton` the verdict answers (the
    /// xp/lapis/transmute the server's own walk banks, the
    /// corrections the container lane re-bank), the client's belief
    /// the press never mints.
    MenuButton {
        /// The window id the server assigned (the Open Screen packet's).
        window_id: i32,
        /// The pressed option row (the enchant table's 0..2).
        button_id: i32,
    },
}

/// The camera's pose in the VANILLA wire degrees — the inverse of
/// [`snapshot_camera`]'s own conversion (camera yaw = vanilla yaw rad +
/// π; camera pitch = −vanilla pitch rad): the use-item packet's yRot
/// and xRot the server's own math speaks.
pub fn wire_angles(cam: &crate::camera::Camera) -> (f32, f32) {
    let yaw = (cam.yaw - std::f32::consts::PI).to_degrees();
    let pitch = (-cam.pitch).to_degrees();
    (yaw, pitch)
}

/// The stack-size ceiling the prediction merges against — the shared
/// default the unknown ids keep (the registry's honest `None`), the
/// per-item truth the [`item_max_stack`] table answers.
pub const ITEM_MAX_STACK_DEFAULT: i32 = 64;

/// THE JAR'S OWN EXPLICIT ONE-STACK NAMES (javap 26.2 `Items.<clinit>`,
/// the 2dc72797 jar — the `stacksTo(1)` / `durability(...)` /
/// `horseArmor` / `nautilusArmor` calls the static init's own blocks
/// spoke, each paired with its `putstatic` field; the walk
/// scripts/max_stack_decode.py keeps). Sorted for the binary search.
pub(crate) const ITEM_MAX_STACK_ONE_NAMES: &[&str] = &[
    "acacia_boat", "acacia_chest_boat", "air", "axolotl_bucket", "bamboo_chest_raft",
    "bamboo_raft", "beetroot_soup", "birch_boat", "birch_chest_boat",
    "bordure_indented_banner_pattern", "bow", "brush", "bundle", "cake", "carrot_on_a_stick",
    "cherry_boat", "cherry_chest_boat", "chest_minecart", "cod_bucket",
    "command_block_minecart", "copper_horse_armor", "copper_nautilus_armor",
    "creeper_banner_pattern", "crossbow", "dark_oak_boat", "dark_oak_chest_boat",
    "debug_stick", "diamond_horse_armor", "diamond_nautilus_armor", "elytra", "enchanted_book",
    "field_masoned_banner_pattern", "fishing_rod", "flint_and_steel", "flow_banner_pattern",
    "flower_banner_pattern", "furnace_minecart", "globe_banner_pattern", "goat_horn",
    "golden_horse_armor", "golden_nautilus_armor", "guster_banner_pattern", "hopper_minecart",
    "iron_horse_armor", "iron_nautilus_armor", "jungle_boat", "jungle_chest_boat",
    "knowledge_book", "lava_bucket", "leather_horse_armor", "lingering_potion", "mace",
    "mangrove_boat", "mangrove_chest_boat", "milk_bucket", "minecart", "mojang_banner_pattern",
    "mushroom_stew", "music_disc_11", "music_disc_13", "music_disc_5", "music_disc_blocks",
    "music_disc_bounce", "music_disc_cat", "music_disc_chirp", "music_disc_creator",
    "music_disc_creator_music_box", "music_disc_far", "music_disc_lava_chicken",
    "music_disc_mall", "music_disc_mellohi", "music_disc_otherside", "music_disc_pigstep",
    "music_disc_precipice", "music_disc_relic", "music_disc_stal", "music_disc_strad",
    "music_disc_tears", "music_disc_wait", "music_disc_ward", "netherite_horse_armor",
    "netherite_nautilus_armor", "oak_boat", "oak_chest_boat", "pale_oak_boat",
    "pale_oak_chest_boat", "piglin_banner_pattern", "potion", "powder_snow_bucket",
    "pufferfish_bucket", "rabbit_stew", "saddle", "salmon_bucket", "shears", "shield",
    "shulker_box", "skull_banner_pattern", "splash_potion", "spruce_boat", "spruce_chest_boat",
    "spyglass", "sulfur_cube_bucket", "suspicious_stew", "tadpole_bucket", "tnt_minecart",
    "totem_of_undying", "trident", "tropical_fish_bucket", "warped_fungus_on_a_stick",
    "water_bucket", "writable_book",
];

/// THE JAR'S OWN EXPLICIT SIXTEEN-STACK NAMES (the same clinit walk —
/// the `stacksTo(16)` calls: the eggs, the snowball, the ender pearl,
/// the bucket, the armor stand, the honey bottle, every sign and
/// hanging sign, the written book). Sorted for the binary search.
pub(crate) const ITEM_MAX_STACK_SIXTEEN_NAMES: &[&str] = &[
    "acacia_hanging_sign", "acacia_sign", "armor_stand", "bamboo_hanging_sign", "bamboo_sign",
    "birch_hanging_sign", "birch_sign", "blue_egg", "brown_egg", "bucket",
    "cherry_hanging_sign", "cherry_sign", "crimson_hanging_sign", "crimson_sign",
    "dark_oak_hanging_sign", "dark_oak_sign", "egg", "ender_pearl", "honey_bottle",
    "jungle_hanging_sign", "jungle_sign", "mangrove_hanging_sign", "mangrove_sign",
    "oak_hanging_sign", "oak_sign", "pale_oak_hanging_sign", "pale_oak_sign", "snowball",
    "spruce_hanging_sign", "spruce_sign", "warped_hanging_sign", "warped_sign", "written_book",
];

/// THE STACK CEILING'S OWN TABLE (javap 26.2 `Item.getMaxStackSize` —
/// the MAX_STACK_SIZE component default the jar's own static init
/// carries, the 2dc72797 jar the tools/client.jar walk verified). The
/// jar's law rides TWO lanes:
///
/// 1. THE EXPLICIT BLOCKS — the `stacksTo(N)` and `durability(...)`
///    calls inside `Items.<clinit>` pair with their `putstatic`
///    fields: the 111 ONE names ([`ITEM_MAX_STACK_ONE_NAMES`] — the
///    durability body's own `MAX_STACK_SIZE = iconst_1` the
///    Properties walk speaks, the buckets and boats and minecarts and
///    discs and stews and bundles the blocks bank) and the 33 SIXTEEN
///    names ([`ITEM_MAX_STACK_SIXTEEN_NAMES`] — the eggs and the
///    snowball and the pearl and the signs and the written book).
/// 2. THE HELPER FAMILIES — the tool and armor registrations the
///    clinit builds through `Properties.sword/pickaxe/axe/shovel/hoe`
///    (the ToolMaterial's `applyToolProperties` walk) and
///    `Properties.humanoidArmor`/`wolfArmor` (the ArmorType
///    durability walk) — every one ends in `Properties.durability(int)`
///    whose body writes `MAX_STACK_SIZE = 1` (the javap the
///    props.txt dump keeps). The suffixes the families' own names
///    wear answer them.
///
/// EVERYTHING ELSE — the plain block items, the ingots, the foods —
/// the constructor's own 64 default keeps, the same
/// [`ITEM_MAX_STACK_DEFAULT`] the unknown ids (the registry's honest
/// `None`) wear. The merges, the takes, the stores all consult THIS —
/// the per-item max the dev-30 follow-up owed.
pub fn item_max_stack(id: i32) -> i32 {
    let Some(name) = mc_registry::item_name(id) else {
        return ITEM_MAX_STACK_DEFAULT;
    };
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    // THE HELPER FAMILIES (the tool and armor registrations the
    // durability body's own 1 answers — the `applyToolProperties` /
    // `humanoidArmor` walks the clinit's own shape keeps)
    if name.ends_with("_pickaxe")
        || name.ends_with("_axe")
        || name.ends_with("_shovel")
        || name.ends_with("_hoe")
        || name.ends_with("_sword")
        || name.ends_with("_helmet")
        || name.ends_with("_chestplate")
        || name.ends_with("_leggings")
        || name.ends_with("_boots")
        || name == "wolf_armor"
    {
        return 1;
    }
    // THE EXPLICIT BLOCKS (the clinit's own pairing — the binary
    // search the sorted tables keep)
    if ITEM_MAX_STACK_ONE_NAMES
        .binary_search(&name)
        .is_ok()
    {
        return 1;
    }
    if ITEM_MAX_STACK_SIXTEEN_NAMES
        .binary_search(&name)
        .is_ok()
    {
        return 16;
    }
    ITEM_MAX_STACK_DEFAULT
}

/// THE EQUIPPABLE FOLD (javap 26.2 `LivingEntity.isEquippableInSlot` +
/// `getEquipmentSlotForItem` — the verdict the armor slots' `mayPlace`
/// keeps): the stack's `EQUIPPABLE` component names its
/// `EquipmentSlot`; a component-less stack folds to the MAINHAND
/// verdict (the `ifnonnull` else-arm — armor slots refuse it). The
/// client's (id, count) stacks carry no components, so the component
/// itself rides the registry's item names — the armor family the
/// vanilla datapack's default components speak: the four piece
/// suffixes, the carved pumpkin and the head family (HEAD), the
/// elytra (CHEST). Returns the ARMOR LOOP index the item equips —
/// the ctor's SLOT_IDS order (HEAD=0, CHEST=1, LEGS=2, FEET=3, the
/// container indices 39-k) — `None` for the MAINHAND verdict (and
/// the OFFHAND verdict no base item's component ever names — the
/// quickMoveStack's offhand arm the bytecode keeps stands honest).
pub fn equippable_loop_k(id: i32) -> Option<usize> {
    let name = mc_registry::item_name(id)?;
    if name.ends_with("_helmet")
        || name == "carved_pumpkin"
        || matches!(
            name,
            "player_head"
                | "zombie_head"
                | "creeper_head"
                | "skeleton_skull"
                | "wither_skeleton_skull"
                | "dragon_head"
                | "piglin_head"
        )
    {
        return Some(0); // HEAD — container 39, menu slot 5
    }
    if name.ends_with("_chestplate") || name == "elytra" {
        return Some(1); // CHEST — container 38, menu slot 6
    }
    if name.ends_with("_leggings") {
        return Some(2); // LEGS — container 37, menu slot 7
    }
    if name.ends_with("_boots") {
        return Some(3); // FEET — container 36, menu slot 8
    }
    None
}

/// The armor slot's PICKUP prediction (the doClick PICKUP arm over an
/// ArmorSlot — the `mayPlace` gate the `isEquippableInSlot` verdict
/// keeps, the `getMaxStackSize()` 1 the slot's own constant speaks):
/// an empty cursor takes the whole piece (the count's own 1 — the
/// half-rounded-up arm the secondary speaks lands the same); a held
/// stack the matching piece PLACES (the safeInsert the slot's own
/// max caps — count 1), the same item's merge arm the full-slot
/// silence keeps (room = 1 - 1 = 0), a DIFFERENT matching-piece
/// arm... the swap the doClick's `mayPlace`-true arm speaks — the
/// worn piece and the held trade places; ANY other item the gate
/// refuses (the stack stays on the cursor — the real game's own
/// feel).
pub fn predict_pickup_armor(
    slot: (i32, i32),
    carried: (i32, i32),
    loop_k: usize,
) -> ((i32, i32), (i32, i32)) {
    let slot_empty = slot.1 <= 0;
    let carried_empty = carried.1 <= 0;
    match (slot_empty, carried_empty) {
        // both empty — nothing to do
        (true, true) => (slot, carried),
        // an empty cursor over a filled slot — the piece comes off
        (false, true) => ((0, 0), slot),
        // a held stack: the mayPlace gate answers FIRST
        _ => {
            if equippable_loop_k(carried.0) != Some(loop_k) {
                return (slot, carried); // the gate's refusal — silence
            }
            if slot_empty {
                // the place arm — the slot's own max (1) caps the take
                let take = carried.1.min(1);
                let rest = carried.1 - take;
                ((carried.0, take), if rest > 0 { (carried.0, rest) } else { (0, 0) })
            } else if slot.0 == carried.0 {
                // the same item — the full slot takes nothing (max 1)
                (slot, carried)
            } else {
                // the matching piece — the swap the mayPlace arm speaks
                (carried, slot)
            }
        }
    }
}

/// The vanilla `AbstractContainerMenu.doClick` PICKUP prediction for
/// the left press (button 0) — the client's own menu logic, run
/// locally so the click's believed deltas and the held cursor ride the
/// packet (the vocabulary `HashedStack::item` provides). Takes the
/// believed (item_id, count) pair of the clicked slot and the believed
/// cursor; returns the believed pair AFTER the click, slot first. The
/// semantics (the vanilla pickup table): an empty slot + a held stack
/// PLACES it; a filled slot + an empty cursor PICKS UP the whole
/// stack; the SAME item MERGES into the slot up to the stack ceiling
/// (the remainder stays carried; a full slot takes nothing); a
/// DIFFERENT item SWAPS. The prediction is the client's belief only —
/// the server's authoritative corrections ride the container lane
/// back and replace it wholesale.
pub fn predict_pickup(slot: (i32, i32), carried: (i32, i32)) -> ((i32, i32), (i32, i32)) {
    let slot_empty = slot.1 <= 0;
    let carried_empty = carried.1 <= 0;
    match (slot_empty, carried_empty) {
        // both empty — nothing to do
        (true, true) => (slot, carried),
        // a held stack over an empty slot — place it all
        (true, false) => (carried, (0, 0)),
        // an empty cursor over a filled slot — pick up the whole stack
        (false, true) => ((0, 0), slot),
        // both filled
        (false, false) => {
            if slot.0 == carried.0 {
                // the same item: merge what fits, the remainder rides
                let room = item_max_stack(slot.0) - slot.1;
                if room <= 0 {
                    (slot, carried) // a full slot takes nothing
                } else {
                    let moved = room.min(carried.1);
                    let rest = carried.1 - moved;
                    (
                        (slot.0, slot.1 + moved),
                        if rest > 0 { (carried.0, rest) } else { (0, 0) },
                    )
                }
            } else {
                // different items: the vanilla swap
                (carried, slot)
            }
        }
    }
}

/// THE SAME-ID KIND PAIR'S OWN COMPONENT LAW (the autopush-372 round —
/// the vanilla `ItemStack.isSameItemSameComponents` the plain (id,
/// count) model never sees): the same id the SAME item only when the
/// COMPONENTS agree — the potion's own `potion_contents` the kind
/// word speaks (the banks' own normalized reads the verdict wears),
/// the wordless potion the contents-less stack the NONE word keeps,
/// the non-potion ids the plain id law the TRUE keeps. The doClick
/// PICKUP arm the verdict pre-keys: the same pair the merge walk
/// answers (the max-1 law the potions' own room closes), the
/// different pair the vanilla SWAP — the pairs the (id, count)
/// model's plain id test never exchanged (the seat's word and the
/// carried's word the lane's own banks wear).
pub fn potion_pair_same_item(id: i32, a_kind: i32, b_kind: i32) -> bool {
    if !crate::world::brewing_is_potion_kind(id) {
        return true; // the non-potion ids the plain id law keeps
    }
    a_kind == b_kind
}

/// THE KIND-AWARE PICKUP (the same arms the base `predict_pickup`
/// speaks, the both-filled arm the component law re-keys — the
/// autopush-372 round): the same-id DIFFERENT-KIND potion pair the
/// vanilla swap answers (the doClick PICKUP's own else arm the
/// `isSameItemSameComponents` FALSE speaks — the plain id test the
/// merge room the no-op wore, the vanilla the stacks exchange), the
/// kinds the caller's own banks carry; every other shape the base
/// walk verbatim wears (the empty arms, the merge room, the
/// full-slot silence, the plain-id different-item swap, the
/// same-kind pair the max-1 gate the honest no-op keeps).
pub fn predict_pickup_kind(
    slot: (i32, i32),
    carried: (i32, i32),
    slot_kind: i32,
    carried_kind: i32,
) -> ((i32, i32), (i32, i32)) {
    if slot.1 > 0
        && carried.1 > 0
        && slot.0 == carried.0
        && !potion_pair_same_item(slot.0, slot_kind, carried_kind)
    {
        // the vanilla swap — the different components the different
        // items speak
        return (carried, slot);
    }
    predict_pickup(slot, carried)
}

/// THE SLOT-MAX HINT'S OWN PICKUP (the item seat's own ceiling the
/// plain walk re-keys — the jar's EnchantmentMenu$2 the
/// getMaxStackSize() = 1 override speaks [the anonymous class the
/// autopush-405 parser banks, scripts/jar_work/enchant_menu_405.txt
/// the disasm keeps], the item seat the stackable's own 64 the
/// vanilla seat never wears): the place arm the split(min(count,
/// slot max)) the doClick bytes keep [the safeInsert's own
/// getMaxStackSize(stack) cap the 26.2 walk speaks], the merge arm
/// the room the slot-max closes, the full seat the no-op keeps, the
/// pickup arm the base walk verbatim wears, the component-refusal
/// swap the kind walk's own law keeps. THE SWAP ARM'S OWN COUNT GATE
/// (the autopush-406 round — the doClick bytes the pcs 989-1001 the
/// acm_doClick_262.txt bank keeps): the `carried.getCount() >
/// slot.getMaxStackSize(carried)` the if_icmpgt the silence answers
/// — the carried 64 the max-1 seat the exchange never spends, the
/// count-1 the stacks exchange wears, the both-filled different-item
/// arm the same law answers, the kind-pair's own early return the
/// same ceiling keeps. The left press's own walk the enchant lane's
/// item seat answers.
pub fn predict_pickup_kind_max(
    slot: (i32, i32),
    carried: (i32, i32),
    slot_kind: i32,
    carried_kind: i32,
    slot_max: i32,
) -> ((i32, i32), (i32, i32)) {
    if slot.1 > 0
        && carried.1 > 0
        && slot.0 == carried.0
        && !potion_pair_same_item(slot.0, slot_kind, carried_kind)
    {
        // the vanilla swap — the different components the different
        // items speak — the COUNT GATE the bytes keep (the carried
        // over the seat's own max the silence answers)
        if carried.1 <= slot_max {
            return (carried, slot);
        }
        return (slot, carried);
    }
    let slot_empty = slot.1 <= 0;
    let carried_empty = carried.1 <= 0;
    match (slot_empty, carried_empty) {
        // both empty — nothing to do
        (true, true) => (slot, carried),
        // a held stack over an empty slot — the seat the min takes,
        // the remainder the cursor keeps
        (true, false) => {
            let take = carried.1.min(slot_max);
            let rest = carried.1 - take;
            (
                (carried.0, take),
                if rest > 0 { (carried.0, rest) } else { (0, 0) },
            )
        }
        // an empty cursor over a filled slot — pick up the whole stack
        (false, true) => ((0, 0), slot),
        // both filled
        (false, false) => {
            if slot.0 == carried.0 {
                // the same item: the room the slot-max closes
                let room = slot_max - slot.1;
                if room <= 0 {
                    (slot, carried) // a full slot takes nothing
                } else {
                    let moved = room.min(carried.1);
                    let rest = carried.1 - moved;
                    (
                        (slot.0, slot.1 + moved),
                        if rest > 0 { (carried.0, rest) } else { (0, 0) },
                    )
                }
            } else {
                // different items: the vanilla swap — the COUNT GATE
                // the same bytes keep (the 64 the max-1 seat the
                // exchange never spends, the silence the no-op keeps)
                if carried.1 <= slot_max {
                    (carried, slot)
                } else {
                    (slot, carried)
                }
            }
        }
    }
}

/// THE SLOT-MAX HINT'S OWN RIGHT PRESS (the same ceiling the one-item
/// arms re-key — the place arm the ONE the base walk keeps [the
/// single item any max >= 1 the seat accepts], the same-item move-one
/// arm the room the slot-max closes, the full seat the silence
/// keeps): the right press the max-1 seat the honest laws answer.
pub fn predict_pickup_right_max(
    slot: (i32, i32),
    carried: (i32, i32),
    slot_max: i32,
) -> ((i32, i32), (i32, i32)) {
    let slot_empty = slot.1 <= 0;
    let carried_empty = carried.1 <= 0;
    match (slot_empty, carried_empty) {
        // both empty — nothing to do
        (true, true) => (slot, carried),
        // a held stack over an empty slot — place ONE
        (true, false) => (
            (carried.0, 1),
            if carried.1 > 1 {
                (carried.0, carried.1 - 1)
            } else {
                (0, 0)
            },
        ),
        // an empty cursor over a filled slot — take the ceiling half
        (false, true) => {
            let take = (slot.1 + 1) / 2;
            let leave = slot.1 - take;
            (
                if leave > 0 { (slot.0, leave) } else { (0, 0) },
                (slot.0, take),
            )
        }
        // both filled
        (false, false) => {
            if slot.0 == carried.0 && slot.1 < slot_max {
                // the same item with room — move ONE
                (
                    (slot.0, slot.1 + 1),
                    if carried.1 > 1 {
                        (carried.0, carried.1 - 1)
                    } else {
                        (0, 0)
                    },
                )
            } else {
                // a different item or a full slot — the right press
                // never swaps, never overfills
                (slot, carried)
            }
        }
    }
}

/// The vanilla `AbstractContainerMenu.doClick` PICKUP_ALL prediction
/// (javap 26.2, sha1 2dc72797 — scripts/jar_work/acm_doClick_262.txt
/// pcs 1611-1873): the DOUBLE-CLICK spread the carried stack wears over
/// the menu's own slots. The arm's own shape, decoded:
///
/// * pcs 1618-1619 — the slotId < 0 the caller's own silence keeps
///   (the out-of-range menu id the same `None` answers here).
/// * pcs 1635-1646 — the EMPTY carried the arm never walks (the
///   spread's own fuel the cursor stack is).
/// * pcs 1649-1664 — the hovered slot HAS an item the whole arm
///   refuses (`hovered.hasItem() && hovered.mayPickup(player)` the
///   compound gate speaks — every survival seat the base mayPickup
///   TRUE keeps, the ItemPickerMenu's void-world slots aside). The
///   vanilla use: the FIRST press the stack grabbed, the SECOND
///   presses the EMPTIED seat — the release's spread then answers.
/// * pcs 1675-1695 — the direction the button byte keys: button 0 the
///   forward walk from 0, any other the backward walk from size-1
///   (`start = button != 0 ? size - 1 : 0; step = button != 0 ? -1 : 1`).
/// * pcs 1697-1871 — the TWO-PASS loop (`for k in 0..2`): the FIRST
///   pass the FULL stacks skip (`k == 0 && count == max` the continue
///   speaks, pcs 1801-1819), the SECOND every same-item stack the
///   take answers; the inner walk the same four gates each slot
///   re-answers — hasItem (pcs 1754-1763), canItemQuickReplace(slot,
///   carried, TRUE) (pcs 1762-1770 — the same item the count <= the
///   CARRIED stack's own max law keeps), mayPickup (pcs 1773-1780 —
///   the base seats all TRUE), canTakeItemForPickAll (pcs 1783-1791).
///   The take rides `slot.safeTake(source.count, carried.max -
///   carried.count, player)` (pcs 1822-1842) whose tryRemove body
///   (scripts/jar_work/slot_tryRemove_262.txt) the `min(count,
///   decrement)` split answers — the remainder the slot keeps, the
///   drained cell the setByPlayer EMPTY walk speaks; the taken the
///   `carried.grow(taken.getCount())` absorbs (pcs 1847-1854).
///
/// The 26.2 canTakeItemForPickAll law (javap — the override census):
/// the BASE menu answers TRUE, the MerchantMenu FALSE, and the
/// InventoryMenu/CraftingMenu/CartographyTableMenu/SmithingMenu/
/// StonecutterMenu the same `slot.container != this.craftSlots`
/// compare speak — the RESULT seat and the CRAFT cells (their
/// container IS craftSlots) the spread never pulls from; the store
/// rows, the armor and the offhand (the player Inventory's own
/// container) the whole spread answers. The caller maps the menu's
/// own slot ids: 0 the result, 1..5 the craft cells, 5..9 the armor,
/// 9..36 the main grid, 36..45 the hotbar, 45 the offhand.
///
/// Returns `Some((carried, changed))` whenever the arm runs past the
/// no-op gates — `changed` names the walk's ACTUAL mutations (the
/// broadcastChanges diff law, the menu ids the window-0 numbering
/// keys, the drained cell the (0, 0) pair speaks); `None` the no-op
/// gates speak (the hovered has an item, the carried empty, the id
/// out of range) — the caller's own packet lane the always-law keeps.
pub fn predict_pickup_all(
    menu_slots: &[(i32, i32); INVENTORY_MENU_SLOTS],
    carried: (i32, i32),
    hovered_menu: usize,
    button: i32,
) -> Option<((i32, i32), Vec<(usize, (i32, i32))>)> {
    if carried.1 <= 0 {
        return None; // pcs 1641-1646 — the empty cursor the arm never walks
    }
    if hovered_menu >= menu_slots.len() {
        return None; // pcs 1618-1619 — the no-slot press the same silence keeps
    }
    // pcs 1649-1664 — the hovered HAS an item (the base mayPickup the
    // survival seats all keep) the whole arm refuses
    if menu_slots[hovered_menu].1 > 0 {
        return None;
    }
    // pcs 1675-1695 — the direction the button byte keys
    let (start, step): (isize, isize) = if button != 0 {
        (menu_slots.len() as isize - 1, -1)
    } else {
        (0, 1)
    };
    let mut slots = *menu_slots;
    let mut carried = carried;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    let carried_max = item_max_stack(carried.0);
    // pcs 1697-1703 — the two passes; the inner walk the loop head's
    // own carried-full exit keeps (pcs 1727-1737)
    for pass in 0..2 {
        let mut cursor = start;
        while cursor >= 0 && (cursor as usize) < slots.len() && carried.1 < carried_max {
            let menu_id = cursor as usize;
            cursor += step;
            if menu_id < 5 {
                // canTakeItemForPickAll FALSE — the result + the craft
                // cells' container IS craftSlots (the 26.2 override law)
                continue;
            }
            let d = slots[menu_id];
            if d.1 <= 0 {
                continue; // pcs 1754-1763 — the hasItem gate
            }
            if d.0 != carried.0 || d.1 > carried_max {
                continue; // pcs 1762-1770 — canItemQuickReplace(slot, carried, TRUE):
                          // the same item the count <= the carried's own max law keeps
            }
            if pass == 0 && d.1 == item_max_stack(d.0) {
                continue; // pcs 1801-1819 — the FIRST pass the full stacks skip
            }
            // pcs 1822-1842 — safeTake(d.1, carriedMax - carried.1):
            // tryRemove's min law the split speaks, the remainder stays
            let room = carried_max - carried.1;
            let take = d.1.min(room);
            let rest = d.1 - take;
            slots[menu_id] = if rest > 0 { (d.0, rest) } else { (0, 0) };
            carried.1 += take; // pcs 1847-1854 — the grow
            changed.push((menu_id, slots[menu_id]));
        }
    }
    Some((carried, changed))
}

/// THE GRID GATHER'S OWN WALK (the same doClick PICKUP_ALL arm the
/// inventory predictor wears — [`Self::predict_pickup_all`] the
/// window-0 shape keys, the GENERIC slice the enchant menu's own 38
/// answers: no craft region the walk skips, every slot the
/// canTakeItemForPickAll base TRUE the spread serves [the 26.2
/// override census the merchant + the craft family alone refuses —
/// the EnchantmentMenu the base family wears], the mayPlace call the
/// spread NEVER consults [the acm_doClick_262.txt the pcs 1754-1791
/// the gate chain speaks: hasItem -> canItemQuickReplace -> mayPickup
/// -> canTakeItemForPickAll, no mayPlace the chain keeps, no paint
/// arm the spread wears — the gather the same-item stacks alone
/// pulls]). The same two-pass take the same gates each slot
/// re-answers — the full stacks the first pass skips, the second
/// every same-item stack the take answers, the carried stack the
/// item's own max caps, the drained cell the (0, 0) pair speaks.
pub fn predict_pickup_all_grid(
    menu_slots: &[(i32, i32)],
    carried: (i32, i32),
    hovered_menu: usize,
    button: i32,
) -> Option<((i32, i32), Vec<(usize, (i32, i32))>)> {
    if carried.1 <= 0 {
        return None; // pcs 1641-1646 — the empty cursor the arm never walks
    }
    if hovered_menu >= menu_slots.len() {
        return None; // pcs 1618-1619 — the no-slot press the same silence keeps
    }
    // pcs 1649-1664 — the hovered HAS an item (the base mayPickup the
    // survival seats all keep) the whole arm refuses
    if menu_slots[hovered_menu].1 > 0 {
        return None;
    }
    // pcs 1675-1695 — the direction the button byte keys
    let (start, step): (isize, isize) = if button != 0 {
        (menu_slots.len() as isize - 1, -1)
    } else {
        (0, 1)
    };
    let mut slots = menu_slots.to_vec();
    let mut carried = carried;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    let carried_max = item_max_stack(carried.0);
    // pcs 1697-1703 — the two passes; the inner walk the loop head's
    // own carried-full exit keeps (pcs 1727-1737)
    for pass in 0..2 {
        let mut cursor = start;
        while cursor >= 0 && (cursor as usize) < slots.len() && carried.1 < carried_max {
            let menu_id = cursor as usize;
            cursor += step;
            let d = slots[menu_id];
            if d.1 <= 0 {
                continue; // pcs 1754-1763 — the hasItem gate
            }
            if d.0 != carried.0 || d.1 > carried_max {
                continue; // pcs 1762-1770 — canItemQuickReplace(slot, carried, TRUE):
                          // the same item the count <= the carried's own max law keeps
            }
            if pass == 0 && d.1 == item_max_stack(d.0) {
                continue; // pcs 1801-1819 — the FIRST pass the full stacks skip
            }
            // pcs 1822-1842 — safeTake(d.1, carriedMax - carried.1):
            // tryRemove's min law the split speaks, the remainder stays
            let room = carried_max - carried.1;
            let take = d.1.min(room);
            let rest = d.1 - take;
            slots[menu_id] = if rest > 0 { (d.0, rest) } else { (0, 0) };
            carried.1 += take; // pcs 1847-1854 — the grow
            changed.push((menu_id, slots[menu_id]));
        }
    }
    Some((carried, changed))
}

/// The vanilla `AbstractContainerMenu.doClick` PICKUP prediction for the
/// RIGHT press (button 1) — the same PICKUP input mode on the wire, the
/// button byte separates the tables. The semantics (the doClick
/// buttonnum != 0 branch): an empty cursor over a filled slot takes the
/// CEILING HALF (5 -> 3 taken, 2 left; 1 -> the whole single); a held
/// stack PLACES ONE (the cursor's last item empties it); the same item
/// with room MOVES ONE; a different item (or a full slot, or both
/// empty) does NOTHING — the right press never swaps. The belief laws
/// are the local prediction's own (the server's corrections replace
/// the belief wholesale — the container lane's contract).
pub fn predict_pickup_right(slot: (i32, i32), carried: (i32, i32)) -> ((i32, i32), (i32, i32)) {
    let slot_empty = slot.1 <= 0;
    let carried_empty = carried.1 <= 0;
    match (slot_empty, carried_empty) {
        // both empty — nothing to do
        (true, true) => (slot, carried),
        // a held stack over an empty slot — place ONE
        (true, false) => (
            (carried.0, 1),
            if carried.1 > 1 {
                (carried.0, carried.1 - 1)
            } else {
                (0, 0)
            },
        ),
        // an empty cursor over a filled slot — take the ceiling half
        (false, true) => {
            let take = (slot.1 + 1) / 2;
            let leave = slot.1 - take;
            (
                if leave > 0 { (slot.0, leave) } else { (0, 0) },
                (slot.0, take),
            )
        }
        // both filled
        (false, false) => {
            if slot.0 == carried.0 && slot.1 < item_max_stack(slot.0) {
                // the same item with room — move ONE
                (
                    (slot.0, slot.1 + 1),
                    if carried.1 > 1 {
                        (carried.0, carried.1 - 1)
                    } else {
                        (0, 0)
                    },
                )
            } else {
                // a different item or a full slot — the right press
                // never swaps, never overfills
                (slot, carried)
            }
        }
    }
}

/// The vanilla `AbstractContainerMenu.doClick` QUICK_MOVE prediction —
/// the SHIFT-click (the `hasShiftDown()` query overrides the click type
/// for the left AND the right press; the button byte keeps its press's
/// own value). The whole clicked stack moves to the OTHER section (the
/// ChestMenu's own `quickMoveStack` → `moveItemStackTo`): the chest grid
/// (0..27) feeds the player mirror (27..63) from its END backwards (the
/// vanilla `fillFromEnd` — the hotbar first, the menu's 62 down to 27),
/// the mirror feeds the grid slot 0 forward. TWO PASSES, the vanilla's
/// own order: the SAME-item stacks with room take what fits up to the
/// ceiling first, then the EMPTY slots take the remainder. The cursor is
/// NOT the quick-move's lane — the held stack rides out untouched. Takes
/// the FULL believed menu (the screen's grid + mirror, the menu's own
/// numbering) and the clicked slot; returns the changed `(index, pair)`
/// entries — the source first (emptied, or the unmovable remainder),
/// then the destinations in application order. NO entries means the
/// belief did not move (the empty source, or no room anywhere) — the
/// click still rides the wire and the server's correction decides. The
/// belief laws are the local prediction's own (the ceiling is the
/// documented ITEM_MAX_STACK_DEFAULT 64 — the server repairs any
/// overfill; the corrections replace the belief wholesale).
pub fn predict_quick_move(slots: &[(i32, i32)], src: usize) -> Vec<(usize, (i32, i32))> {
    predict_quick_move_grid(slots, src, 27)
}

/// THE WIDE GRID'S OWN QUICK MOVE (the dev-71 round — the same walk
/// the 27-slot shape pins, the container rows the COUNT names): the
/// double chest's own 54-slot compound the `grid` boundary wears —
/// the grid 0..grid feeds the player rows from their END backwards
/// (the hotbar first), the player rows feed the grid 0 forward, the
/// two passes the same merge-then-empty order keeps. The 27 the
/// single chest speaks (the [`predict_quick_move`] delegate), the 54
/// the double's own compound rides — the section boundary the menu's
/// own slot count IS.
pub fn predict_quick_move_grid(
    slots: &[(i32, i32)],
    src: usize,
    grid: usize,
) -> Vec<(usize, (i32, i32))> {
    let src_item = slots[src];
    if src_item.1 <= 0 {
        return Vec::new(); // nothing to move
    }
    // the player rows the menu's OWN shape wears (the 27 main + the 9
    // hotbar — the end the grid names, the snapshot's tail padding the
    // range never reads)
    let end = grid + 36;
    let order: Vec<usize> = if src < grid {
        (grid..end).rev().collect() // the grid -> the mirror, the hotbar first
    } else {
        (0..grid).collect() // the mirror -> the grid, slot 0 forward
    };
    let mut slots = slots.to_vec();
    let mut remaining = src_item.1;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    // pass 1: the same-item merge into the stacks with room
    for &i in &order {
        if remaining == 0 {
            break;
        }
        let d = slots[i];
        if d.1 > 0 && d.0 == src_item.0 && d.1 < item_max_stack(src_item.0) {
            let take = (item_max_stack(src_item.0) - d.1).min(remaining);
            slots[i] = (d.0, d.1 + take);
            remaining -= take;
            changed.push((i, slots[i]));
        }
    }
    // pass 2: the empty slots take the remainder
    if remaining > 0 {
        for &i in &order {
            if remaining == 0 {
                break;
            }
            if slots[i].1 <= 0 {
                let take = remaining.min(item_max_stack(src_item.0));
                slots[i] = (src_item.0, take);
                remaining -= take;
                changed.push((i, slots[i]));
            }
        }
    }
    let src_new = if remaining > 0 { (src_item.0, remaining) } else { (0, 0) };
    if src_new != src_item || !changed.is_empty() {
        changed.insert(0, (src, src_new));
    }
    changed
}

/// THE MERCHANT'S OWN PAYMENT FILL (javap 26.2 MerchantMenu.
/// `moveFromInventoryToPaymentSlot` — the tryMoveItems's own fill arm
/// the try-move round banks): the FORWARD scan the rows wear, the
/// cost's own test the id answers, the same-item gate the seat's
/// current pair keeps, the cap the ROW stack's own max speaks.
///
/// `rows` = the menu's 3..38 bank (36 player rows in menu order);
/// `seat` = the payment seat's current stack; `cost` = the offer's
/// `(item_id, count)` cost. Returns the changed ROWS as
/// `(menu_row_relative, stack)` pairs (the shrink the row wears) +
/// the seat's new stack. The vanilla walk's own laws:
///
/// 1. the row's `isEmpty` + the `ItemCost.test` gate (pc 24-38 — the
///    id the predicate answers, the empty the test refuses);
/// 2. the `isSameItemSameComponents` gate (pc 51-69 — the seat's
///    current non-empty the same-item verdict keeps, the different
///    item the row never feeds);
/// 3. the cap the row's own max wears (pc 72-95 — the take the
///    `min(max − current, row)` answers, the seat's own count the
///    `copyWithCount(current + take)` carries);
/// 4. the break the seat's own fullness speaks (pc 129-139 — the
///    `count >= max` the scan ends, the continue the rows ride).
pub fn predict_fill_payment(
    rows: &[(i32, i32)],
    seat: (i32, i32),
    cost: (i32, i32),
) -> (Vec<(usize, (i32, i32))>, (i32, i32)) {
    let mut seat = seat;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    if cost.1 <= 0 {
        // the degenerate cost — the ItemCost.test the empty never passes
        return (changed, seat);
    }
    for (i, &row) in rows.iter().enumerate() {
        if row.1 <= 0 || row.0 != cost.0 {
            continue; // the isEmpty + test gate
        }
        if seat.1 > 0 && seat.0 != row.0 {
            continue; // the isSameItemSameComponents gate
        }
        let max = item_max_stack(row.0);
        let take = (max - seat.1).min(row.1);
        if take > 0 {
            seat = (row.0, seat.1 + take);
            // the shrink the EMPTY sentinel answers (the drained cell
            // the (0, 0) pair wears — the walk-family's own law the
            // drained source keeps)
            let rest = row.1 - take;
            changed.push((i, if rest > 0 { (row.0, rest) } else { (0, 0) }));
        }
        if seat.1 >= max {
            break; // the seat's own fullness the scan ends
        }
    }
    (changed, seat)
}

/// THE OFFER'S OWN MATCHER (javap 26.2 MerchantOffer.`satisfiedBy`
/// — the recipe search's own verdict the 86 bytes speak): the cost-A
/// arm the test + the count pair answers, the cost-B arm the present
/// test/count or the absent emptiness wears. `a`/`b` = the trade
/// container's own stacks (the updateSellItem's own read the pair
/// wears — the seat-0-empty swap the caller serves).
pub fn merchant_satisfied_by(offer: &MerchantOfferView, a: (i32, i32), b: (i32, i32)) -> bool {
    // THE COST-A ARM (pcs 0-27 — the `baseCostA.test(a)` the id
    // answers, the count the `getModifiedCostCount` pair the base
    // count wears — the special-price discount the wire word the
    // later round re-lays)
    if a.1 <= 0 || a.0 != offer.cost_a.0 || a.1 < offer.cost_a.1 {
        return false;
    }
    // THE COST-B ARM (pcs 28-86 — the present pair the test + count
    // speaks, the absent the seat's own `isEmpty` the verdict wears)
    match offer.cost_b {
        Some((cb_id, cb_n)) => b.1 > 0 && b.0 == cb_id && b.1 >= cb_n,
        None => b.1 <= 0,
    }
}

/// THE OFFER SEARCH'S OWN WALK (javap 26.2 MerchantOffers.
/// `getRecipeFor` — the 81 bytes the hint arm speaks): the in-bounds
/// hint row the ONLY row the walk tests (the wrap the walk never
/// wears), the out-of-bounds hint the full forward scan answers.
/// Returns the matched offer's index.
pub fn merchant_recipe_for(
    offers: &[MerchantOfferView],
    a: (i32, i32),
    b: (i32, i32),
    hint: i32,
) -> Option<usize> {
    if hint >= 0 && (hint as usize) < offers.len() {
        // the hint arm (pcs 0-36 — the row the satisfiedBy tests, the
        // miss the null the walk returns — no wrap)
        let o = hint as usize;
        return if merchant_satisfied_by(&offers[o], a, b) {
            Some(o)
        } else {
            None
        };
    }
    // the full-scan arm (pcs 37-79 — the forward order the walk wears)
    for (i, o) in offers.iter().enumerate() {
        if merchant_satisfied_by(o, a, b) {
            return Some(i);
        }
    }
    None
}

/// THE SELL ITEM'S OWN COMPUTE (javap 26.2 MerchantContainer.
/// `updateSellItem` — the 215 bytes the result seat's own law wears):
/// the seat-0-empty swap arm the (A, B) read answers, the stack-A
/// empty the `setItem(2, EMPTY)` speaks, the hint-row match the
/// out-of-stock retry the SWAPPED pair answers, the final match the
/// offer's own result the seat wears. Returns the seat-2 stack the
/// walk's own `setItem` names — `None` the offers-empty arm the
/// seat's own silence keeps (pc 100's goto 200 the setItem never
/// wears). The `futureXp` the offer's own xp the later canvas round
/// re-lays.
pub fn merchant_sell_item(
    seats: &[(i32, i32); 3],
    offers: &[MerchantOfferView],
    hint: i32,
) -> Option<(i32, i32)> {
    // THE SWAP ARM (pcs 5-64 — the seat-0 empty the stack-A read the
    // seat 1 wears, the stack-B the EMPTY the single-cost match keeps)
    let (a, b) = if seats[0].1 <= 0 {
        (seats[1], (0, 0))
    } else {
        (seats[0], seats[1])
    };
    if a.1 <= 0 {
        return Some((0, 0)); // pc 65-85 — the stack-A empty the setItem(2, EMPTY) speaks
    }
    if offers.is_empty() {
        return None; // pc 96-100 — the offers-empty arm the silence keeps
    }
    // THE MATCH + RETRY (pcs 103-144 — the hint pair the first match
    // answers, the null OR out-of-stock the SWAPPED pair the search
    // re-rides [the backwards-loaded seats the vanilla law answers])
    let first = merchant_recipe_for(offers, a, b, hint);
    let offer = match first {
        Some(o) if !offers[o].out_of_stock => Some(o),
        _ => merchant_recipe_for(offers, b, a, hint),
    };
    match offer {
        // pcs 159-184 — the in-stock match the result the seat wears
        Some(o) if !offers[o].out_of_stock => Some(offers[o].result),
        // pc 187-197 — the no-match OR the stale stock the empty speaks
        _ => Some((0, 0)),
    }
}

/// THE ACTIVE OFFER'S OWN SEARCH (javap 26.2 MerchantContainer.
/// `updateSellItem` — the same walk the sell compute wears, the
/// matched offer's own bank the field keeps [pc 159-162 the
/// `activeOffer` store speaks, pc 0-2 the null-first law the walk
/// opens with, pc 175-181 the `futureXp` the offer's own xp banks]):
/// the match the `(offer_index, result)` pair answers, the
/// stack-A-empty + offers-empty + no-match + stale-stock arms the
/// None the caller's own seat laws wear. The result-slot take's own
/// `getActiveOffer` law the stored pair banks.
pub fn merchant_sell_match(
    seats: &[(i32, i32); 3],
    offers: &[MerchantOfferView],
    hint: i32,
) -> Option<(usize, (i32, i32))> {
    // THE SWAP ARM (pcs 5-64 — the seat-0 empty the stack-A read the
    // seat 1 wears, the stack-B the EMPTY the single-cost match keeps)
    let (a, b) = if seats[0].1 <= 0 {
        (seats[1], (0, 0))
    } else {
        (seats[0], seats[1])
    };
    if a.1 <= 0 {
        return None; // pc 65-85 — the stack-A empty the setItem(2, EMPTY) speaks
    }
    if offers.is_empty() {
        return None; // pc 96-100 — the offers-empty arm the silence keeps
    }
    // THE MATCH + RETRY (pcs 103-144 — the hint pair the first match
    // answers, the null OR out-of-stock the SWAPPED pair the search
    // re-rides [the backwards-loaded seats the vanilla law answers])
    let first = merchant_recipe_for(offers, a, b, hint);
    let offer = match first {
        Some(o) if !offers[o].out_of_stock => Some(o),
        _ => merchant_recipe_for(offers, b, a, hint),
    };
    match offer {
        // pcs 159-184 — the in-stock match the offer's own bank wears
        Some(o) if !offers[o].out_of_stock => Some((o, offers[o].result)),
        // pc 187-197 — the no-match OR the stale stock the null keeps
        _ => None,
    }
}

/// THE OFFER'S OWN TAKE (javap 26.2 MerchantOffer.`take` — the 45
/// bytes the result-slot's onTake walk serves): the satisfiedBy gate
/// the matcher's own verdict answers [pcs 0-10 — the same
/// `merchant_satisfied_by` law the search wears], the cost-A shrink
/// the first arg loses [pcs 11-19 — the `getCostA().getCount()` the
/// `shrink` speaks], the cost-B shrink the second arg loses when the
/// present pair wears [pcs 22-40 — the absent cost the stack the
/// walk never touches]. Returns the shrunk pair IN THE PASSED ORDER
/// — `(first, second)` — the caller's own seat law the positions
/// keep. The special-price discount the matcher's own comment names
/// — the base count the port's word set wears, the diff the later
/// round re-lays.
pub fn merchant_offer_take(
    offer: &MerchantOfferView,
    first: (i32, i32),
    second: (i32, i32),
) -> Option<((i32, i32), (i32, i32))> {
    // THE SATISFIED-BY GATE (pcs 0-10 — the same matcher the search
    // wears, the false verdict the None the walk returns)
    if !merchant_satisfied_by(offer, first, second) {
        return None;
    }
    // THE COST-A SHRINK (pcs 11-19 — the matched guarantee the count
    // never underflows wears, the drained cell the (0, 0) sentinel
    // keeps)
    let first = if first.1 > offer.cost_a.1 {
        (first.0, first.1 - offer.cost_a.1)
    } else {
        (0, 0)
    };
    // THE COST-B SHRINK (pcs 22-40 — the present pair the second arg
    // loses, the absent cost the stack the walk never touches)
    let second = match offer.cost_b {
        Some((_, n)) if second.1 > n => (second.0, second.1 - n),
        Some((_, n)) if second.1 == n => (0, 0),
        _ => second,
    };
    Some((first, second))
}

/// THE TAKE'S OWN PAIRS (javap 26.2 MerchantResultSlot.`onTake` pcs
/// 37-56 — the direct pair the seats' own order wears [pc 37-45 the
/// `take(itemA, itemB)` speaks], the swapped pair the backwards
/// seats the retry answers [pc 48-56 the `take(itemB, itemA)` wears],
/// the verdict the notify walk rides). Returns the shrunk pair in
/// SEAT order — `(seat0, seat1)` — the vanilla `setItem(0, itemA) +
/// setItem(1, itemB)` walk the positions never swap.
pub fn merchant_offer_take_seats(
    offer: &MerchantOfferView,
    seat0: (i32, i32),
    seat1: (i32, i32),
) -> Option<((i32, i32), (i32, i32))> {
    // THE DIRECT PAIR (pc 37-45 — the seats' own order the take wears)
    if let Some(pair) = merchant_offer_take(offer, seat0, seat1) {
        return Some(pair);
    }
    // THE SWAPPED PAIR (pc 48-56 — the backwards seats the retry
    // answers, the returned pair the seat order re-maps)
    merchant_offer_take(offer, seat1, seat0).map(|(second, first)| (first, second))
}

/// The quickMoveStack walk over the player's own store (javap 26.2
/// `InventoryMenu.quickMoveStack` — the arms the bytecode speaks in
/// order). The sources are the STORE rows (menu 9..35 the main grid,
/// menu 36..44 the hotbar; the armor/offhand sources ride
/// [`predict_quick_move_to_store`]):
///
/// 1. THE ARMOR ARM (bytecode 135-200 — it fires for EVERY source
///    past the menu's own early arms): `getEquipmentSlotForItem`
///    names HUMANOID_ARMOR and the matching menu slot (8 - the
///    equipment index) is EMPTY → the move rides
///    `moveItemStackTo(target, target+1, false)` and the walk ENDS
///    (the `ifne -> 325` the tail's own goto keeps) — the remainder
///    stays in the source, the hotbar routing never speaks. The
///    moveItemStackTo consults `mayPlace` — the matching piece's own
///    slot takes it, nothing else does.
/// 2. THE OFFHAND ARM (bytecode 203-246): `getEquipmentSlotForItem`
///    == OFFHAND and menu 45 empty → menu 45. The vanilla registry's
///    base items' components never name OFFHAND (the verdict folds
///    MAINHAND for component-less stacks) — the arm stands honest in
///    the bytecode, the registry keeps it silent.
/// 3. THE SECTION ARM (bytecode 247-306): a main-row source moves to
///    the hotbar rows (`moveItemStackTo(36, 45, false)` — menu 36..44
///    ascending = containers 0..8), a hotbar source to the main rows
///    (`moveItemStackTo(9, 36, false)`). The two passes
///    moveItemStackTo keeps: the merge pass over the whole range
///    first, the first-empty pass after, 64 the slot's max.
///
/// Returns the believed CHANGES as (container_index, stack) pairs —
/// the items' own 0..35, the armor list at 36..39 (loop k = index -
/// 36), the offhand at 40 — the source first (its remainder). An
/// empty vec means nothing moved.
pub fn predict_quick_move_inventory(
    slots: &[(i32, i32); 36],
    armor: &[(i32, i32); 4],
    offhand: &(i32, i32),
    src: usize,
) -> Vec<(usize, (i32, i32))> {
    let src_item = slots[src];
    if src_item.1 <= 0 {
        return Vec::new(); // nothing to move
    }
    // THE ARMOR ARM FIRST (the bytecode 135 gate the section arms
    // precede — the matching empty piece slot takes the whole stack,
    // capped at the slot's own max 1, and the walk ends)
    if let Some(k) = equippable_loop_k(src_item.0) {
        if armor[k].1 <= 0 {
            let take = src_item.1.min(1);
            let rest = src_item.1 - take;
            let mut changed = vec![(36 + k, (src_item.0, take))];
            let src_new = if rest > 0 { (src_item.0, rest) } else { (0, 0) };
            if src_new != src_item {
                changed.push((src, src_new));
            }
            return changed;
        }
    }
    // THE OFFHAND ARM — the registry never names it (see the doc);
    // the fallthrough the bytecode keeps speaks next.
    let _ = offhand;
    let order: Vec<usize> = if src < 9 {
        (9..36).collect() // the hotbar -> the main rows, store 9 forward
    } else {
        (0..9).collect() // the main rows -> the hotbar, store 0 forward
    };
    let mut slots = *slots;
    let mut remaining = src_item.1;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    // pass 1: the same-item merge into the stacks with room
    for &i in &order {
        if remaining == 0 {
            break;
        }
        let d = slots[i];
        if d.1 > 0 && d.0 == src_item.0 && d.1 < item_max_stack(src_item.0) {
            let take = (item_max_stack(src_item.0) - d.1).min(remaining);
            slots[i] = (d.0, d.1 + take);
            remaining -= take;
            changed.push((i, slots[i]));
        }
    }
    // pass 2: the empty slots take the remainder
    if remaining > 0 {
        for &i in &order {
            if remaining == 0 {
                break;
            }
            if slots[i].1 <= 0 {
                let take = remaining.min(item_max_stack(src_item.0));
                slots[i] = (src_item.0, take);
                remaining -= take;
                changed.push((i, slots[i]));
            }
        }
    }
    let src_new = if remaining > 0 { (src_item.0, remaining) } else { (0, 0) };
    if src_new != src_item || !changed.is_empty() {
        changed.insert(0, (src, src_new));
    }
    changed
}

/// The quickMoveStack walk for the ARMOR and OFFHAND sources (the
/// bytecode's own fallthrough — menu 5..8 and menu 45 match no
/// earlier section arm, so the final
/// `moveItemStackTo(9, 45, false)` answers): the [9, 45) FORWARD
/// range over the store's rows — menu 9..35 ascending = the main
/// rows 9..35, menu 36..44 ascending = the hotbar 0..8 — the merge
/// pass over the whole range first, the first-empty pass after, 64
/// the slot's max. Returns the believed changes (the store index
/// pairs) and the remainder that stayed in the source slot.
pub fn predict_quick_move_to_store(
    slots: &[(i32, i32); 36],
    id: i32,
    count: i32,
) -> (Vec<(usize, (i32, i32))>, i32) {
    let order: Vec<usize> = (9..36).chain(0..9).collect();
    let mut slots = *slots;
    let mut remaining = count;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    // pass 1: the same-item merge into the stacks with room
    for &i in &order {
        if remaining == 0 {
            break;
        }
        let d = slots[i];
        if d.1 > 0 && d.0 == id && d.1 < item_max_stack(id) {
            let take = (item_max_stack(id) - d.1).min(remaining);
            slots[i] = (d.0, d.1 + take);
            remaining -= take;
            changed.push((i, slots[i]));
        }
    }
    // pass 2: the empty slots take the remainder
    if remaining > 0 {
        for &i in &order {
            if remaining == 0 {
                break;
            }
            if slots[i].1 <= 0 {
                let take = remaining.min(item_max_stack(id));
                slots[i] = (id, take);
                remaining -= take;
                changed.push((i, slots[i]));
            }
        }
    }
    (changed, remaining)
}

/// THE GRID'S OWN FILL WALK (the 510 census — CraftingMenu.
/// quickMoveStack pc 99-106 the store rows' arm the 3x3 grid answers
/// FIRST: `moveItemStackTo(itemstack1, 1, 10, false)` — the [1, 10)
/// FORWARD range over the nine craft cells, the menu's own slot
/// order; the walk the false answer the section fallback speaks).
/// `grid` the menu's own cell pairs (the table's 3x3 rows), `id` +
/// `count` the moved stack. Returns the believed CHANGES as
/// `(cell, pair)` entries (the merge pass the same-item stacks with
/// room the vanilla's own two-pass law speaks — the pass-1 merge
/// before the pass-2 fills, the cell order the menu's 1..9 indexes
/// the caller's 0..8 rows wear) and the REMAINDER that stayed in the
/// source row (the `moveItemStackTo` false the nothing-moved arm the
/// caller's fallback answers — the `count` the remainder equals the
/// census's own false verdict). 64 the slot max the model's own
/// default carries; the cursor is NOT the walk's lane.
pub fn predict_quick_move_into_grid(
    grid: &[(i32, i32)],
    id: i32,
    count: i32,
) -> (Vec<(usize, (i32, i32))>, i32) {
    let mut slots = grid.to_vec();
    let mut remaining = count;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    // pass 1: the same-item merge into the stacks with room (the
    // moveItemStackTo walk's own first pass — the merge before the
    // fills the furnace's own 39-row walk re-wears)
    for i in 0..slots.len() {
        if remaining == 0 {
            break;
        }
        let d = slots[i];
        if d.1 > 0 && d.0 == id && d.1 < item_max_stack(id) {
            let take = (item_max_stack(id) - d.1).min(remaining);
            slots[i] = (d.0, d.1 + take);
            remaining -= take;
            changed.push((i, slots[i]));
        }
    }
    // pass 2: the empty cells take the remainder (the FORWARD order
    // the menu's own slot 0 speaks)
    if remaining > 0 {
        for i in 0..slots.len() {
            if remaining == 0 {
                break;
            }
            if slots[i].1 <= 0 {
                let take = remaining.min(item_max_stack(id));
                slots[i] = (id, take);
                remaining -= take;
                changed.push((i, slots[i]));
            }
        }
    }
    (changed, remaining)
}

/// THE FURNACE'S OWN QUICK-MOVE (javap 26.2
/// AbstractFurnaceMenu.quickMoveStack — the routing arms the
/// bytecode speaks in order; javap
/// AbstractContainerMenu.moveItemStackTo — the two passes the range
/// walk keeps). `slots` the menu's own 39 rows (input 0, fuel 1,
/// result 2, the standard rows 3..38: main 3..29, hotbar 30..38),
/// `src` the quick-moved slot. Returns the believed CHANGES as
/// (index, stack) pairs — the source first (its remainder or the
/// emptied row), the targets after; the EMPTY vec the failed walk
/// wears (the `moveItemStackTo` false the EMPTY return keeps —
/// nothing changed).
///
/// THE ROUTING (quickMoveStack pc 43-209):
/// 1. THE RESULT ARM (index == 2): `moveItemStackTo(3, 39, true)` —
///    the REVERSE walk the hotbar rows first speak;
/// 2. THE INPUT/FUEL ARM (index == 0 or 1):
///    `moveItemStackTo(3, 39, false)` — the main rows forward;
/// 3. THE SMELTABLE ARM (canSmelt — the registry's own smelt row
///    the furnace_data table answers): `moveItemStackTo(0, 1, false)`
///    — the INPUT slot;
/// 4. THE FUEL ARM (isFuel — the furnace_data table's tick row):
///    `moveItemStackTo(1, 2, false)` — the FUEL slot (the
///    FurnaceFuelSlot's own mayPlace the isFuel pre-gate answers);
/// 5. THE MAIN ARM (index 3..30): `moveItemStackTo(30, 39, false)`
///    — the hotbar rows;
/// 6. THE HOTBAR ARM (index 30..39): `moveItemStackTo(3, 30, false)`
///    — the main rows.
///
/// THE MOVE WALK (moveItemStackTo pc 0-330): the merge pass over the
/// WHOLE range first (the same-item test the mayPlace never
/// consults — the full merge the `total <= max` speaks, the partial
/// the `target < max` wears), the EMPTY-slot pass after — AT MOST
/// ONE slot (the break the pc 308 `goto 328` speaks: the modern
/// walk's own shape), 64 the slot max the model's own default
/// carries. The cursor is NOT the quick-move's lane (the vanilla
/// quickMoveStack never reads the carried stack).
#[cfg_attr(not(test), allow(dead_code))]
pub fn predict_furnace_quick_move(slots: &[(i32, i32)], src: usize) -> Vec<(usize, (i32, i32))> {
    predict_furnace_quick_move_kind(
        slots,
        src,
        crate::furnace_sim::FurnaceKind::Furnace,
    )
}

/// THE KIND-AWARE QUICK MOVE (the dev-26 round — the same routing
/// arms the furnace's predictor speaks, the canSmelt verdict the
/// KIND'S OWN recipe table answers: the blast furnace the BLASTING
/// rows, the smoker the SMOKING rows, the RecipePropertySet keys the
/// three menu types carry [BlastFurnaceMenu/SmokerMenu ctors getstatic
/// RecipePropertySet.BLAST_FURNACE_INPUT/SMOKER_INPUT]). The furnace's
/// own fn above the base lane's wrapper keeps.
pub fn predict_furnace_quick_move_kind(
    slots: &[(i32, i32)],
    src: usize,
    kind: crate::furnace_sim::FurnaceKind,
) -> Vec<(usize, (i32, i32))> {
    let src_item = slots.get(src).copied().unwrap_or((0, 0));
    if src_item.1 <= 0 {
        return Vec::new(); // the hasItem gate — nothing to move
    }
    let mut rows = slots.to_vec();
    let mut remaining = src_item.1;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    let moved = if src == 2 {
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 3, 39, true)
    } else if src == 0 || src == 1 {
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 3, 39, false)
    } else if kind.recipe(src_item.0).is_some() {
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 0, 1, false)
    } else if mc_registry::generated::furnace_data::fuel_ticks(src_item.0) > 0 {
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 1, 2, false)
    } else if (3..30).contains(&src) {
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 30, 39, false)
    } else if (30..39).contains(&src) {
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 3, 30, false)
    } else {
        false
    };
    if !moved {
        return Vec::new(); // the EMPTY return the failed walk wears
    }
    let src_new = if remaining > 0 {
        (src_item.0, remaining)
    } else {
        (0, 0)
    };
    if src_new != src_item {
        changed.insert(0, (src, src_new));
    }
    changed
}

/// THE FURNACE'S OWN MOVE WALK (javap
/// AbstractContainerMenu.moveItemStackTo — the `stack` the (src,
/// remaining) pair models): the merge pass over the whole range, the
/// single-empty pass after the break the pc 308 `goto 328` speaks.
/// Returns the `moved` flag the quickMoveStack's EMPTY returns wear.
fn furnace_move_item_stack_to(
    rows: &mut [(i32, i32)],
    src: usize,
    remaining: &mut i32,
    changed: &mut Vec<(usize, (i32, i32))>,
    start: usize,
    end: usize,
    reverse: bool,
) -> bool {
    let src_id = rows[src].0;
    let mut moved = false;
    let order: Vec<usize> = if reverse {
        (start..end).rev().collect()
    } else {
        (start..end).collect()
    };
    // PASS 1: the same-item merge (the mayPlace the merge never
    // consults — the isSameItemSameComponents test alone answers)
    for &i in &order {
        if *remaining == 0 {
            break;
        }
        let d = rows[i];
        if d.1 > 0 && d.0 == src_id && d.1 < item_max_stack(src_id) {
            let total = d.1 + *remaining;
            if total <= item_max_stack(src_id) {
                rows[i] = (d.0, total);
                *remaining = 0;
            } else {
                // the partial merge the `target < max` arm speaks
                rows[i] = (d.0, item_max_stack(src_id));
                *remaining = total - item_max_stack(src_id);
            }
            changed.push((i, rows[i]));
            moved = true;
        }
    }
    // PASS 2: the first EMPTY slot the walk takes — AT MOST ONE (the
    // break the goto 328 speaks; the mayPlace the routed ranges'
    // plain slots never refuse — the fuel range the routing's own
    // isFuel arm pre-gates)
    if *remaining > 0 {
        for &i in &order {
            if rows[i].1 <= 0 {
                let take = (*remaining).min(item_max_stack(src_id));
                rows[i] = (src_id, take);
                *remaining -= take;
                changed.push((i, rows[i]));
                moved = true;
                break;
            }
        }
    }
    moved
}

/// THE HORSE ARMOR'S OWN FAMILY (the BODY seat's own mayPlace row —
/// javap 26.2 the `ArmorSlot.mayPlace` law the
/// `LivingEntity.isEquippableInSlot` walk speaks: the stack's own
/// EQUIPPABLE component the slot word reads, the BODY slot the six
/// armors' own components name — the registry's own ids the plain id
/// model banks, the max-1 stack the seat's own ceiling keeps).
pub const HORSE_ARMOR_NAMES: [&str; 6] = [
    "leather_horse_armor",
    "copper_horse_armor",
    "iron_horse_armor",
    "golden_horse_armor",
    "diamond_horse_armor",
    "netherite_horse_armor",
];

/// THE HORSE SEAT'S OWN MAYPLACE (javap 26.2 — the `ArmorSlot.mayPlace`
/// law the `LivingEntity.isEquippableInSlot` walk speaks, the plain id
/// model the component verdict keeps): the SADDLE seat the saddle
/// item alone equips (the Equippable's SADDLE slot the saddle's own
/// component names), the ARMOR seat the horse-armor family alone
/// equips (the BODY slot the six armors' own components name — the
/// leather/copper/iron/golden/diamond/netherite row the registry
/// banks). The click lanes AND the quick-move seat fills the same
/// verdict wear.
pub fn horse_seat_may_place(seat: usize, item: i32) -> bool {
    match seat {
        0 => mc_registry::item_id_by_name("saddle") == Some(item),
        1 => HORSE_ARMOR_NAMES
            .iter()
            .any(|n| mc_registry::item_id_by_name(n) == Some(item)),
        _ => true,
    }
}

/// THE MOUNT WINDOW'S OWN QUICK-MOVE (javap 26.2 — the
/// `AbstractMountInventoryMenu.quickMoveStack` walk the
/// HorseInventoryMenu never overrides, the plain horse the columns-0
/// shape the walk wears). THE ROUTING the decoded ranges speak:
///
/// 1. THE SEAT ARM (src 0/1, pc 56-84): `index < 2 + mountSize` the
///    plain horse's zero mount grid keeps — `moveItemStackTo(item, 2,
///    slots.size())` the WHOLE player bank the forward order wears.
/// 2. THE SEAT FILLS (src >= 2, pc 85-164): the ARMOR seat 1 the
///    FIRST attempt answers (`getSlot(1).mayPlace(item) &&
///    !getSlot(1).hasItem()` the empty-only gate pre-keys, then
///    `moveItemStackTo(item, 1, 2)`), the SADDLE seat 0 the second
///    (`getSlot(0).mayPlace(item) && !getSlot(0).hasItem()`, then
///    `moveItemStackTo(item, 0, 1)`) — the max-1 seats the walker's
///    own ceiling takes.
/// 3. THE MAIN GRID'S OWN LANE (src 2..29, pc 238-267):
///    `moveItemStackTo(item, 29, 38)` the hotbar row.
/// 4. THE HOTBAR'S OWN LANE (src 29..38, pc 208-237):
///    `moveItemStackTo(item, 2, 29)` the main grid.
///
/// THE MOVE WALKER the furnace lane wears (the merge pass over the
/// WHOLE range, the single-empty pass after the break — the
/// moveItemStackTo law the furnace predictor re-banks). The EMPTY
/// return the failed walk wears (Vec::new() — the doClick loop the
/// silence keeps). The cursor is NOT the quick-move's lane (the
/// vanilla quickMoveStack never reads the carried stack).
pub fn predict_horse_quick_move(slots: &[(i32, i32)], src: usize) -> Vec<(usize, (i32, i32))> {
    let src_item = slots.get(src).copied().unwrap_or((0, 0));
    if src_item.1 <= 0 {
        return Vec::new(); // the hasItem gate — nothing to move
    }
    let mut rows = slots.to_vec();
    let mut remaining = src_item.1;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    let moved = if src < 2 {
        // THE SEAT'S OWN RANGE (pc 56-84 — the whole player bank the
        // move wears, the forward order the bytecode keeps)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 2, 38, false)
    } else if rows.get(1).map_or(false, |s| s.1 <= 0) && horse_seat_may_place(1, src_item.0) {
        // THE ARMOR SEAT'S OWN FILL (pc 85-124 — the FIRST attempt
        // the empty-only mayPlace gate pre-keys)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 1, 2, false)
    } else if rows.get(0).map_or(false, |s| s.1 <= 0) && horse_seat_may_place(0, src_item.0) {
        // THE SADDLE SEAT'S OWN FILL (pc 125-164 — the second attempt
        // the same gate wears)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 0, 1, false)
    } else if (2..29).contains(&src) {
        // THE MAIN GRID'S OWN LANE (pc 238-267 — the hotbar row the
        // move wears)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 29, 38, false)
    } else if (29..38).contains(&src) {
        // THE HOTBAR'S OWN LANE (pc 208-237 — the main grid the move
        // wears)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 2, 29, false)
    } else {
        false
    };
    if !moved {
        return Vec::new(); // the EMPTY return the failed walk wears
    }
    let src_new = if remaining > 0 {
        (src_item.0, remaining)
    } else {
        (0, 0)
    };
    if src_new != src_item {
        changed.insert(0, (src, src_new));
    }
    changed
}

/// THE CHESTED MOUNT'S OWN QUICK-MOVE ROUTING (javap 26.2
/// `AbstractMountInventoryMenu.quickMoveStack` the 53-slot chested
/// walk the donkey window serves — the same fold the plain predictor
/// keeps, the MOUNT CONTAINER'S OWN 15 the boundary re-keys): the
/// `k = 2 + mountContainer.getContainerSize()` = 17 the boundary
/// banks [pc 43-54], the mount-side src < 17 the whole player bank
/// the move wears [pc 56-84 — the 17..53 rows the forward order
/// keeps], the player-side arms the same precedence the plain walk
/// speaks: the ARMOR SEAT the empty-only mayPlace gate pre-keys [pc
/// 85-124 — the DONKEY the canUseSlot(BODY) false the tag's
/// CAN_WEAR_HORSE_ARMOR row the body never carries — the caller's
/// armor_may_place word the gate rides, the FALSE the donkey's own
/// verdict the lane never arms], the SADDLE SEAT the same gate [pc
/// 125-164], the STORAGE LANE the mountContainer's own rows the
/// move wears [pc 165-187 — the 2..17 rows the merge+empty the
/// generic move answers, NO empty-only gate the storage lane keeps],
/// the shift lanes the k+27/k+36 boundaries re-key [pc 190-267 — the
/// hotbar 44..53 the main 17..44 the move wears, the main the
/// hotbar row the reverse answers]. The EMPTY return the failed walk
/// wears; the cursor is NOT the quick-move's lane.
pub fn predict_horse_quick_move_chested(
    slots: &[(i32, i32)],
    src: usize,
    armor_may_place: bool,
) -> Vec<(usize, (i32, i32))> {
    let src_item = slots.get(src).copied().unwrap_or((0, 0));
    if src_item.1 <= 0 {
        return Vec::new(); // the hasItem gate — nothing to move
    }
    let mut rows = slots.to_vec();
    let mut remaining = src_item.1;
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    let moved = if src < 17 {
        // THE MOUNT SIDE'S OWN RANGE (pc 56-84 — the whole player bank
        // the move wears, the forward order the bytecode keeps)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 17, 53, false)
    } else if armor_may_place && rows.get(1).map_or(false, |s| s.1 <= 0) {
        // THE ARMOR SEAT'S OWN FILL (pc 85-124 — the empty-only
        // mayPlace gate pre-keys; the DONKEY's own verdict the
        // caller's word banks — the false the lane never arms)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 1, 2, false)
    } else if rows.get(0).map_or(false, |s| s.1 <= 0) && horse_seat_may_place(0, src_item.0) {
        // THE SADDLE SEAT'S OWN FILL (pc 125-164 — the second attempt
        // the same gate wears)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 0, 1, false)
    } else {
        // THE STORAGE LANE'S OWN MOVE (pc 165-187 — the mountContainer
        // the 2..17 rows the merge+empty the generic move answers)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 2, 17, false)
    };
    if moved {
        // the quickMoveStack's own SUCCESS arm — the same tail the
        // plain walk keeps
        return finish_quick_move(rows, src, src_item, remaining, changed);
    }
    // THE SHIFT LANES (pc 190-267 — the k+27/k+36 boundaries the
    // re-keys wear: the hotbar 44..53 the main 17..44 the move wears,
    // the main the hotbar row the reverse answers)
    let mut remaining = src_item.1;
    let mut rows = slots.to_vec();
    let mut changed: Vec<(usize, (i32, i32))> = Vec::new();
    let moved = if (44..53).contains(&src) {
        // THE HOTBAR'S OWN LANE (pc 208-237 — the main grid the move
        // wears)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 17, 44, false)
    } else if (17..44).contains(&src) {
        // THE MAIN GRID'S OWN LANE (pc 238-267 — the hotbar row the
        // move wears)
        furnace_move_item_stack_to(&mut rows, src, &mut remaining, &mut changed, 44, 53, false)
    } else {
        false
    };
    if !moved {
        return Vec::new(); // the EMPTY return the failed walk wears
    }
    finish_quick_move(rows, src, src_item, remaining, changed)
}

/// THE QUICK-MOVE'S OWN TAIL (the src's own drained remainder the
/// changed map's front seat wears — the plain walk's own fold the
/// chested re-wears).
fn finish_quick_move(
    rows: Vec<(i32, i32)>,
    src: usize,
    src_item: (i32, i32),
    remaining: i32,
    mut changed: Vec<(usize, (i32, i32))>,
) -> Vec<(usize, (i32, i32))> {
    let _ = rows;
    let src_new = if remaining > 0 {
        (src_item.0, remaining)
    } else {
        (0, 0)
    };
    if src_new != src_item {
        changed.insert(0, (src, src_new));
    }
    changed
}
/// The component patch's OWN bundle rows (the set-slot sync's
/// projection, shared by both container lanes): the slots whose
/// component patch carries the `bundle_contents` value — the slot's
/// OWN index keyed with the entries' (id, count) pairs, the wire
/// order kept. The patches the store already parsed (the value
/// codec's own lane); the selection index the wire never carries,
/// the screens' own belief.
fn bundle_rows_of(slots: &[mc_protocol::play::ItemStack]) -> Vec<(i32, Vec<(i32, i32)>)> {
    slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let value = s.patch.added.iter().find_map(|(ty, v)| {
                if *ty == mc_protocol::play::data_component_types::BUNDLE_CONTENTS {
                    Some(v)
                } else {
                    None
                }
            })?;
            match value {
                mc_protocol::play::ComponentValue::BundleContents(entries) => Some((
                    i as i32,
                    entries
                        .iter()
                        .map(|e| (e.item_id, e.count))
                        .collect::<Vec<_>>(),
                )),
                _ => None,
            }
        })
        .collect()
}

/// The model's open-container store projected for the UI — `None`
/// while no foreign window is open (the join's own state: no screen
/// is up until the server opens one).
pub(crate) fn open_container_view(model: &WorldModel) -> Option<LiveContainer> {
    let oc = model.open_container()?;
    // THE BUNDLE ROWS' EXTRACTION (the set-slot sync's projection):
    // the shared walk over the window's own slots — the menu slot id
    // keyed with the entries' (id, count) pairs, the wire order kept.
    let bundle_rows = bundle_rows_of(&oc.slots);
    Some(LiveContainer {
        // THE MOUNT COLUMNS' OWN RIDE (the store's own word the
        // projection carries — the MountScreenOpen birth the model
        // banks, the non-mount windows the 0 the field never reads)
        mount_columns: if oc.menu_type_id == crate::world_model::MENU_TYPE_MOUNT {
            oc.mount_columns
        } else {
            0
        },
        // THE MOUNT BINDING'S OWN RIDE (the store's own word the
        // projection carries — the mount window the entity id serves,
        // the non-mount windows the 0 the field never reads)
        mount_entity_id: if oc.menu_type_id == crate::world_model::MENU_TYPE_MOUNT {
            oc.mount_entity_id
        } else {
            0
        },
        id: oc.id,
        menu_type_id: oc.menu_type_id,
        slots: oc.slots.iter().map(|s| (s.item_id, s.count)).collect(),
        bundle_rows,
        carried: (oc.carried.item_id, oc.carried.count),
        state_id: oc.state_id,
        data_slots: oc.data_slots.clone(),
        // THE TITLE'S OWN RIDE (the store's verbatim bytes the
        // projection feeds — the decode is the screen's act)
        title_nbt: oc.title_nbt.clone(),
        // THE MERCHANT'S OWN RIDE (the store's bank the projection
        // feeds — the SOME the merchant window's own type answers, the
        // pairs the offer walk flattens, the fresh window's empty bank
        // the honest zero words keep)
        merchant: (oc.menu_type_id == crate::world_model::MENU_TYPE_MERCHANT).then(|| {
            MerchantView {
                offers: oc
                    .merchant
                    .offers
                    .iter()
                    .map(|o| MerchantOfferView {
                        cost_a: (o.cost_a.item_id, o.cost_a.count),
                        cost_b: o.cost_b.as_ref().map(|b| (b.item_id, b.count)),
                        result: (o.result.item_id, o.result.count),
                        // THE OFFER WORD'S OWN RIDE (the result stack's
                        // patch the extraction answers — the kindless
                        // product the NONE the honest default keeps)
                        result_kind: potion_kind_of(&o.result),
                        out_of_stock: o.out_of_stock,
                        uses: o.uses,
                        max_uses: o.max_uses,
                        // THE XP'S OWN RIDE (the store's third readInt
                        // the view's reward word wears)
                        xp: o.xp,
                    })
                    .collect(),
                level: oc.merchant.level,
                xp: oc.merchant.xp,
                show_progress: oc.merchant.show_progress,
                can_restock: oc.merchant.can_restock,
            }
        }),
    })
}

/// The player's OWN inventory window's full slot shape (the wire's
/// own numbering — result 0, craft 1..5, armor 5..9, the main grid
/// 9..36, the hotbar 36..45, the offhand 45; the `InventoryMenu`
/// constants' audited layout).
pub const INVENTORY_MENU_SLOTS: usize = crate::world_model::SHIELD_SLOT + 1;

/// THE CORRECTION'S OWN INSTANT SHIP (the pump gate's own pure word —
/// the 469 census `stateid_469.txt` the 26.2 bytes speak: the
/// `handleContainerSetSlot`/`handleContainerContent` walk the
/// PacketUtils.ensureRunningOnSameThread thread hop the SAME walk
/// serves — the menu's setItem/initializeContents the packet's own
/// arrival answers, the GUI's believed `(id, state_id)` pair the
/// correction the SAME frame re-keys, the view cadence the world
/// lanes keep the wire fold's believed revision never waits for).
/// The verdict speaks the CONTAINER word alone (the caller's applied
/// gate the pump wears: the dropped container packet — the
/// mismatched window's `if_icmpne` the store never hears — the ship
/// refuses, and a non-container event — the chart lanes' own pings
/// and samples — the cadence the world walks keeps).
pub fn container_correction_word(event: &PlayEvent) -> bool {
    matches!(
        event,
        PlayEvent::ContainerSlotSet(_) | PlayEvent::ContainerFilled(_)
    )
}

/// THE WIRE STACK'S OWN KIND EXTRACTION (the autopush-343 round —
/// the POTION_CONTENTS component the patch carries the kind the
/// client's own table answers): the added list's potion_contents
/// seat the walk reads (the wire's ONE override the patch law
/// keeps — the HashedPatchMap the added list the only lane), the
/// potion holder id the kind-table id the decode banks (the
/// Potions bootstrap order the POTION_KIND tables wear). The
/// kindless walls: the absent component the NONE keeps (the item's
/// default components the wire never speaks — the overrides-only
/// patch law the honest reading wears) and the EMPTY optional the
/// same NONE keeps (the wire's false byte the optional's own
/// silence is).
fn potion_kind_of(stack: &mc_protocol::play::ItemStack) -> i32 {
    for (type_id, value) in &stack.patch.added {
        if *type_id == mc_protocol::play::data_component_types::POTION_CONTENTS {
            if let mc_protocol::play::ComponentValue::PotionContents(pc) = value {
                return pc.potion.unwrap_or(crate::brewing_sim::POTION_KIND_NONE);
            }
        }
    }
    crate::brewing_sim::POTION_KIND_NONE
}

/// The window-0 store projected for the UI — the pairs the screen's
/// live store lane renders and hits, keyed by the window's OWN menu
/// id (the index IS the id, the store's Vec numbering verbatim). A
/// slot the store never spoke stays `(0, 0)` — the wire's own
/// emptiness the render skips, never a guessed stack (the hotbar
/// row's own law).
fn live_inventory_view(
    model: &WorldModel,
) -> (
    [(i32, i32); INVENTORY_MENU_SLOTS],
    Vec<(i32, Vec<(i32, i32)>)>,
    i32,
    (i32, i32),
    crate::world_model::HotbarPopFlash,
    [i32; INVENTORY_MENU_SLOTS],
    i32,
) {
    // THE KINDS' OWN EXTRACTION beside the slots — the same walk the
    // pairs wear (the menu id the index IS): the patch's
    // potion_contents seat the stack's kind answers, the NONE the
    // kindless stacks keep.
    let inv = model.inventory();
    let mut slots = [(0i32, 0i32); INVENTORY_MENU_SLOTS];
    let mut potion_kinds = [crate::brewing_sim::POTION_KIND_NONE; INVENTORY_MENU_SLOTS];
    for (i, s) in inv.slots.iter().enumerate().take(INVENTORY_MENU_SLOTS) {
        slots[i] = (s.item_id, s.count);
        potion_kinds[i] = potion_kind_of(s);
    }
    // THE BUNDLE ROWS' EXTRACTION (the set-slot sync's projection):
    // the shared walk over the window's own slots — the menu slot id
    // keyed with the entries' (id, count) pairs, the wire order kept.
    let bundles = bundle_rows_of(&inv.slots);
    // the revision and the GUI cursor — the click lane's own inputs
    // (the stateId the server's packets keep, the carriedItem the
    // Set Content's last word held)
    let state_id = inv.state_id;
    let carried = (inv.carried.item_id, inv.carried.count);
    // THE CARRIED CURSOR'S OWN KIND EXTRACTION (the autopush-344
    // round — the carriedItem the SAME walk the slots wear): the
    // patch's potion_contents seat the cursor's kind answers, the
    // NONE the kindless cursor keeps
    let carried_potion_kind = potion_kind_of(&inv.carried);
    (
        slots,
        bundles,
        state_id,
        carried,
        inv.pop_flash.clone(),
        potion_kinds,
        carried_potion_kind,
    )
}

/// The store's SELECTED hotbar stack projected for the UI — the
/// first-person hand's own lane. The hotbar slice is the inventory
/// window's `USE_ROW_SLOT_START..USE_ROW_SLOT_END` (the audited
/// layout), the selection the Set Held Slot packet's gate keeps;
/// `(0, 0)`-emptiness and a slot the store never spoke are `None` —
/// the bare arm, never a guessed stack.
fn held_item_view(model: &WorldModel) -> Option<(i32, i32)> {
    let inv = model.inventory();
    inv.slots
        .get(USE_ROW_SLOT_START + inv.selected)
        .filter(|s| s.count > 0)
        .map(|s| (s.item_id, s.count))
}

/// The store's hotbar ROW projected for the HUD — the same audited
/// slice the hand's lane reads (`USE_ROW_SLOT_START..USE_ROW_SLOT_END`),
/// but the whole row verbatim: the nine pairs ride the inventory
/// window's own order, the never-spoken tail stays `(0, 0)` — the
/// emptiness sentinel the HUD skips, exactly like the chest grid's.
/// The SIDEBAR slot's own view (the scoreboard wire trio's projection
/// — the model's belief through the display law the extract keeps):
/// the SIDEBAR slot's objective is looked up first (no slot, no
/// objective — `None`), then the objective's scores walk the
/// display law's shape: the hidden holders (the `#` prefix the
/// PlayerScoreEntry.isHidden law keeps) drop, the rest sort
/// value-DESCENDING with the owner's case-insensitive tiebreak (the
/// SCORE_DISPLAY_ORDER comparator's own walk), the rows cap at 15
/// (the stream's own limit), each row's name the display override
/// (else the holder — the ownerName walk).
/// THE BELOW-NAME LINE (the `Entity.belowNameDisplay` walk's own
/// projection): the BELOW_NAME slot's objective is looked up first
/// (the silent slot is the honest `None`), then the entity's own row
/// — the holder the stringUUID law formats (the vanilla
/// getScoreboardName's `return this.stringUUID`) — and the text the
/// walk builds: `score + ' ' + objective display` (the
/// `Component.empty().append(value).append(SPACE).append(displayName)`
/// chain, the NO_STYLE default the format keeps).
fn below_name_view(model: &WorldModel, uuid: u128) -> Option<String> {
    let objective = model.display_slots.get(&mc_protocol::DISPLAY_SLOT_BELOW_NAME)?;
    let obj = model.objectives.get(objective)?;
    let state = model.scores.get(&(crate::world_model::string_uuid(uuid), objective.clone()))?;
    Some(format!("{} {}", state.value, obj.display))
}

fn sidebar_view(model: &WorldModel) -> Option<WireSidebar> {
    let objective = model.display_slots.get(&SIDEBAR_SLOT)?;
    let obj = model.objectives.get(objective)?;
    let mut rows: Vec<(&String, i32, String)> = model
        .scores
        .iter()
        .filter(|((_, obj_name), _)| obj_name == objective)
        .filter(|((owner, _), _)| !owner.starts_with('#'))
        .map(|((owner, _), state)| {
            (owner, state.value, state.display.clone().unwrap_or_else(|| owner.clone()))
        })
        .collect();
    rows.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
    rows.truncate(SIDEBAR_ROW_CAP);
    Some(WireSidebar {
        title: obj.display.clone(),
        lines: rows
            .into_iter()
            .map(|(_, score, name)| WireSidebarLine { name, score })
            .collect(),
    })
}

/// The TAB overlay's own projection (the getPlayerInfos +
/// extractRenderState walks the wire's store feeds — see
/// [`WirePlayerList`]). The score column walks the LIST slot: the
/// objective the slot names (the Hud extractTabList's own lookup),
/// each listed entry's NAME the score holder (the
/// ScoreHolder.fromGameProfile law), the row's value the score store
/// keeps — the honest `None` when the objective is silent or the
/// player has no row on it.
fn player_list_view(model: &WorldModel) -> WirePlayerList {
    let list_objective = model.display_slots.get(&0);
    let score_of = |name: &str| {
        let obj_name = list_objective?;
        model.scores.get(&(name.to_string(), obj_name.clone())).map(|s| s.value)
    };
    let mut rows: Vec<WirePlayerRow> = model
        .players
        .values()
        .filter(|e| e.listed)
        .map(|e| WirePlayerRow {
            name: e.name.clone(),
            game_mode: e.game_mode,
            latency: e.latency,
            list_order: e.list_order,
            score: score_of(&e.name),
        })
        .collect();
    // THE PLAYER_COMPARATOR's own chain (the lambda$static$0..3 walk):
    // the list order ascending, the spectator LAST (the
    // gameMode == SPECTATOR ? 1 : 0 law — the flag the comparator
    // sorts ascending, the 1 the spectator owns sinks), the profile
    // name ascending in the String.compareTo's own case-sensitive
    // order (the team-name tiebreak the house's no-team lane skips —
    // every entry's team is the same empty string, the order never
    // speaks).
    rows.sort_by(|a, b| {
        a.list_order
            .cmp(&b.list_order)
            .then_with(|| (a.game_mode == 3).cmp(&(b.game_mode == 3)))
            .then_with(|| a.name.cmp(&b.name))
    });
    rows.truncate(PLAYER_ROW_CAP);
    // THE NAME ROSTER beside the rows (the getOnlinePlayerNames walk —
    // the map's EVERY entry, the LISTED filter the rows' lane wears
    // never rides, the order the map's own walk keeps — the consumer's
    // Suggestions.merge sort the law answers)
    let mut names: Vec<String> = model.players.values().map(|e| e.name.clone()).collect();
    names.sort();
    WirePlayerList {
        header: model.tab_header.clone(),
        footer: model.tab_footer.clone(),
        rows,
        names,
    }
}

fn hotbar_row_view(model: &WorldModel) -> [(i32, i32); 9] {
    let inv = model.inventory();
    let mut row = [(0i32, 0i32); 9];
    for (i, slot) in inv
        .slots
        .iter()
        .skip(USE_ROW_SLOT_START)
        .take(USE_ROW_SLOT_END - USE_ROW_SLOT_START)
        .enumerate()
    {
        row[i] = (slot.item_id, slot.count);
    }
    row
}

/// The LOCAL player's vitals projection — the HUD's health row's own
/// lane (the vanilla Gui.renderHearts reads the LocalPlayer's health,
/// food and hurt state; this is the wire's store the same way the
/// hotbar row is the inventory's). The DEFAULTS speak the vanilla
/// first-join shape: 20 health / 20 food / no saturation (the player
/// the server never named), the flash unhurt, the death unwritten —
/// the honest defaults, never a guessed hurt.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthView {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    /// The hurt flash's remaining window (the animateHurt 10-tick arm
    /// the Hurt Animation packet spoke), 0 when unhurt.
    pub hurt_time: i32,
    /// The tilt yaw the packet carried (the future camera roll's fact).
    pub hurt_yaw: f32,
    /// The death screen's message, `None` while alive.
    pub death_message: Option<String>,
    /// The LOCAL player's active mob effects (the model's own-effect
    /// store's snapshot — the Update/Remove Mob Effect packets'
    /// filtered truth): the (registry id, amplifier, duration, flags)
    /// quads the HUD's effect lane speaks. Empty in every golden scene.
    pub effects: Vec<crate::world_model::MobEffectWireState>,
    /// The LOCAL player's computed `mining_efficiency` attribute (the
    /// Update Attributes packets' filtered truth — the row the fold
    /// answers, the efficiency enchant's levels_squared amount the
    /// server's own stat opinion speaks): the dig walk's addend the
    /// value feeds. The absent row the 0.0 identity keeps — the
    /// addend's own gate the bare seed refuses.
    pub mining_efficiency: f64,
    /// The LOCAL player's computed `block_break_speed` attribute (the
    /// same packets' row — the dig walk's pc 126-136 multiply the
    /// value feeds). The absent row the 1.0 default keeps (the
    /// multiply the no-op wears).
    pub block_break_speed: f64,
    /// The LOCAL player's computed `submerged_mining_speed` attribute
    /// (the same packets' row — the dig walk's water-arm multiply the
    /// value feeds). The absent row the 0.2 default keeps (the water
    /// arm's own divide-by-five).
    pub submerged_mining_speed: f64,
}

impl HealthView {
    pub fn default_view() -> Self {
        HealthView {
            health: 20.0,
            food: 20,
            saturation: 0.0,
            hurt_time: 0,
            hurt_yaw: 0.0,
            death_message: None,
            effects: Vec::new(),
            mining_efficiency: 0.0,
            block_break_speed: 1.0,
            submerged_mining_speed: 0.2,
        }
    }
}

fn health_view(model: &WorldModel) -> HealthView {
    let mut v = HealthView::default_view();
    if let Some(h) = &model.health {
        v.health = h.health;
        v.food = h.food;
        v.saturation = h.saturation;
    }
    if let Some((t, yaw)) = model.hurt {
        v.hurt_time = t;
        v.hurt_yaw = yaw;
    }
    if let Some(m) = &model.death_message {
        v.death_message = Some(m.clone());
    }
    // THE EFFECTS' OWN SNAPSHOT (the model's store verbatim — the
    // activeEffectsMap's walk; the BTreeMap-ordered copy keeps the
    // lane deterministic)
    v.effects = model.active_effects_debug().into_iter()
        .map(|(id, _, state)| crate::world_model::MobEffectWireState {
            effect_id: id,
            amplifier: state.amplifier,
            duration: state.duration,
            flags: state.flags,
        })
        .collect();
    // THE ATTRIBUTE ROW'S OWN LIFT (the Update Attributes packets'
    // filtered truth — the local player's mining_efficiency seat the
    // model's own store banks, the dig walk's addend the value
    // feeds; the absent row the 0.0 identity keeps). THE ROW'S OWN
    // SILENCE the HELD STACK'S OWN FOLD answers (the OFFLINE SIM —
    // the enchant's levels_squared the client's own held-stack
    // components lane speaks, the set-slot lane's ENCHANTMENTS
    // component the store banks, the efficiency seat the level the
    // fold wears): the server's row the authority keeps, the
    // neither state the 0.0 identity keeps
    v.mining_efficiency = model
        .own_attribute_value(mc_protocol::play::attributes::MINING_EFFICIENCY)
        .or_else(|| model.held_stack_efficiency())
        .unwrap_or(0.0);
    // THE MULTIPLY LANES' OWN LIFTS (the same packets' rows — the
    // block_break_speed the fatigue fold's follower, the
    // submerged_mining_speed the water arm's multiplier; the absent
    // rows the vanilla attribute defaults keep)
    v.block_break_speed = model
        .own_attribute_value(mc_protocol::play::attributes::BLOCK_BREAK_SPEED)
        .unwrap_or(1.0);
    v.submerged_mining_speed = model
        .own_attribute_value(mc_protocol::play::attributes::SUBMERGED_MINING_SPEED)
        .unwrap_or(0.2);
    v
}

/// The grid-local first-person camera for the materialized window: the
/// join teleport's EXACT pose — the vanilla standing eye height over the
/// feet, the server-directed look direction converted from the vanilla
/// angle conventions (yaw degrees, clockwise, 0 = facing south/+Z;
/// pitch degrees, positive = down) into the camera crate's (yaw radians,
/// 0 = -Z, counterclockwise; pitch positive = up): `yaw_cam =
/// yaw_mc + pi`, `pitch_cam = -pitch_mc`. `None` without dimension
/// layout knowledge: the window is column-local then and the player's
/// world y has no meaning in it — the honest state is "no pose", never a
/// guess (the world screen keeps its deterministic flight camera).
pub fn snapshot_camera(player: &PlayerPosition, min_y: Option<i32>, side: usize) -> Option<Camera> {
    let min_y = min_y?;
    let origin = snapshot_window_origin(player, side);
    let y_base = snapshot_y_base(player, Some(min_y));
    let feet = Vec3::new(
        player.x as f32 - (origin.0 * CHUNK_X as i32) as f32,
        player.y as f32 - y_base as f32,
        player.z as f32 - (origin.1 * CHUNK_Z as i32) as f32,
    );
    Some(Camera {
        pos: feet.add(Vec3::new(0.0, PLAYER_EYE_HEIGHT, 0.0)),
        yaw: player.yaw.to_radians() + std::f32::consts::PI,
        pitch: -player.pitch.to_radians(),
    })
}

/// The biome AT THE PLAYER's feet: the model's biome walk (the 4×4×4
/// cell grid, world-y through the dimension layout) resolved through the
/// synced registry names. `None` without a pose, outside the loaded
/// columns, or for an id the server never streamed — the honest unknown.
fn player_biome(model: &WorldModel) -> Option<String> {
    let p = model.player.as_ref()?;
    model
        .biome_name(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
        .map(|s| s.to_string())
}

/// The full join view: the materialized grid PLUS the camera pose from
/// the same window decisions. The join worker calls this off the frame
/// thread and ships all three parts in the join result — the world screen
/// renders the grid FROM the pose and the two can never disagree about
/// where the player stands.
#[cfg_attr(not(test), expect(dead_code))]
pub fn materialize_snapshot_view(
    snap: WorldSnapshot,
    side: usize,
    mapper: impl FnMut(u32) -> u16,
) -> SnapshotView {
    let origin = snapshot_window_origin(&snap.player, side);
    let mut model = WorldModel::new();
    model.adopt_snapshot(snap);
    let player = model.player.as_ref().expect("adopt_snapshot pins the player");
    let y_base = snapshot_y_base(player, model.min_y);
    let camera = snapshot_camera(player, model.min_y, side);
    let biome = player_biome(&model);
    // the join's own store — the window-0 lane reads the adopted
    // state the same way the hand's lane does (empty until the wire
    // speaks)
    let (
        inventory_slots,
        inventory_bundles,
        inventory_state_id,
        inventory_carried,
        inventory_pop_flash,
        inventory_potion_kinds,
        inventory_carried_potion_kind,
    ) = live_inventory_view(&model);
    SnapshotView {
        world: materialize(&model, origin, side, y_base, mapper),
        camera,
        biome,
        // a fresh join opens no window — the container lane starts
        // closed (the Open Screen packet is the only opener)
        container: None,
        // and the inventory rides until the store speaks — the bare
        // arm, the join's own state (the helper reads the store)
        held: held_item_view(&model),
        hotbar: hotbar_row_view(&model),
        health: health_view(&model),
        // the join snapshot's own population (a fresh world carries
        // none — the empty lane the projection walks)
        mobs: Vec::new(),
        // and no boats (a fresh join carries no spawned hulls — the
        // empty lane the render skips)
        boats: Vec::new(),
        // and no arrows (a fresh join carries no shots in flight — the
        // empty lane the flight render skips)
        arrows: Vec::new(),
        thrown: Vec::new(),
        // and no arrow syncs (the join snapshot carries no corrections
        // — the empty mailbox the projection walks)
        arrow_syncs: Vec::new(),
        // and no rockets (a fresh join carries none in flight — the
        // empty lane the sim never walks)
        fireworks: Vec::new(),
        // and no rocket syncs (the join snapshot carries no rocket
        // corrections — the empty mailbox the projection walks)
        firework_syncs: Vec::new(),
        // and no voices yet (the join snapshot carries no played sounds
        // — the empty mailbox the projection walks)
        voices: Vec::new(),
        world_voices: Vec::new(),
        // the join snapshot carries no scoreboard belief — the wire
        // trio's packets are the only source (the empty lane)
        sidebar: None,
        // the join snapshot carries no tab belief either — the
        // player-info packets are the only source (the empty overlay:
        // no rows, no bands — the render's gate keeps it silent)
        player_list: WirePlayerList { header: String::new(), footer: String::new(), rows: Vec::new(), names: Vec::new() },
        // and no ride belief — the Set Passengers packets are the only
        // source (the join's feet stand on their own, nothing carries)
        ride: None,
        // the join's own store — the window-0 lane reads the adopted
        // state the same way the hand's lane does (empty until the
        // wire speaks)
        inventory_slots,
        inventory_bundles,
        inventory_state_id,
        inventory_carried,
        inventory_pop_flash,
        // the kinds ride with the store — the potion stacks the wire
        // spoke the patch's own kind answers (the join's own state:
        // the NONE array until the store speaks)
        inventory_potion_kinds,
        // the cursor's own kind rides beside them — the carriedItem
        // the patch the same walk reads (the join's own state: the
        // NONE the empty cursor keeps)
        inventory_carried_potion_kind,
        // the join snapshot carries no mode echo — the CHANGE_GAME_
        // MODEL packets are the only source (the login word the login
        // phase's own lane banks)
        mode_word: None,
        permission_word: None,
        // the join snapshot carries no abilities echo — the
        // ClientboundPlayerAbilitiesPacket the play stream's own lane
        // banks (the login word the same stream speaks)
        abilities_word: None,
        // and no growth words (the join snapshot carries no bone-meal
        // traffic — the empty mailbox the render lane skips)
        growth_events: Vec::new(),
        // and no in-block growth words (the join snapshot carries no
        // 2011/2012 traffic — the empty mailbox the render lane skips)
        in_block_growth_events: Vec::new(),
        // and no smash words (the join snapshot carries no 2013
        // traffic — the empty mailbox the render lane skips)
        smash_attack_events: Vec::new(),
        // and no kinetic-hit words (the join snapshot carries no
        // byte-2 traffic — the empty mailbox the render lane skips)
        kinetic_hit_events: Vec::new(),
        // and no wax words (the join snapshot carries no
        // 3003/3004/3005 traffic — the empty mailbox the render lane
        // skips)
        wax_events: Vec::new(),
        // and no gateway words (the join snapshot carries no 3000
        // traffic — the empty mailbox the render lane skips)
        gateway_spawn_events: Vec::new(),
        // and no growl words (the join snapshot carries no 3001
        // traffic — the empty mailbox the render lane skips)
        dragon_growl_events: Vec::new(),
        // and no spark words (the join snapshot carries no 3002
        // traffic — the empty mailbox the render lane skips)
        electric_spark_events: Vec::new(),
        // and no sculk words (the join snapshot carries no 3006
        // traffic — the empty mailbox the render lane skips)
        sculk_charge_events: Vec::new(),
        // and no shriek words (the join snapshot carries no 3007
        // traffic — the empty mailbox the render lane skips)
        sculk_shriek_events: Vec::new(),
        // and no brush words (the join snapshot carries no 3008
        // traffic — the empty mailbox the render lane skips)
        brush_complete_events: Vec::new(),
        // and no egg words (the join snapshot carries no 3009
        // traffic — the empty mailbox the render lane skips)
        egg_crack_events: Vec::new(),
        // and no trial-spawner words (the join snapshot carries no
        // 3011 traffic — the empty mailbox the render lane skips)
        trial_spawn_events: Vec::new(),
        // and no trial-spawner detect-player words (the join snapshot
        // carries no 3013 traffic — the empty mailbox the render lane
        // skips)
        trial_detect_events: Vec::new(),
        // and no trial-spawner eject words (the join snapshot carries
        // no 3014/3017 traffic — the empty mailbox the render lane
        // skips)
        trial_eject_events: Vec::new(),
        // and no vault words (the join snapshot carries no 3015/3016
        // traffic — the empty mailbox the render lane skips)
        vault_events: Vec::new(),
        // and no ominous-activate words (the join snapshot carries no
        // 3020 traffic — the empty mailbox the render lane skips)
        trial_ominous_events: Vec::new(),
        cobweb_events: Vec::new(),
        // and no dragon words (the join snapshot carries no 2006
        // traffic — the empty mailbox the render lane skips)
        dragon_fireball_splash_events: Vec::new(),
        water_evaporating_events: Vec::new(),
        // and no composter words (the join snapshot carries no 1500
        // traffic — the empty mailbox the render lane skips)
        composter_fill_events: Vec::new(),
        // and no smoke words (the join snapshot carries no 1501/1502
        // traffic — the empty mailbox the render lane skips)
        smoke_voice_events: Vec::new(),
        end_portal_frame_fill_events: Vec::new(),
        // and no drip words (the join snapshot carries no 1504
        // traffic — the empty mailbox the render lane skips)
        dripstone_drip_events: Vec::new(),
        // and no dragon words (the join snapshot carries no 2008
        // traffic — the empty mailbox the render lane skips)
        dragon_block_break_events: Vec::new(),
        // and no eye words (the join snapshot carries no 2003
        // traffic — the empty mailbox the render lane skips)
        eye_of_ender_shatter_events: Vec::new(),
        // and no dispenser words (the join snapshot carries no 1000
        // traffic — the empty mailbox the sound lane skips)
        dispenser_dispense_events: Vec::new(),
        // and no fail/launch words (the join snapshot carries no
        // 1001/1002 traffic — the empty mailbox the sound lane skips)
        dispenser_fail_launch_events: Vec::new(),
        firework_shoot_events: Vec::new(),
        // and no fire-extinguish words (the join snapshot carries no
        // 1009 traffic — the empty mailbox the sound lane skips)
        fire_extinguish_events: Vec::new(),
        // and no jukebox words (the join snapshot carries no
        // 1010/1011 traffic — the empty mailbox the record lane skips)
        jukebox_events: Vec::new(),
        // and no fixed-voice words (the join snapshot carries no
        // 1033/1034/1035/1049/1050 traffic — the empty mailbox the
        // sound lane skips)
        fixed_voice_events: Vec::new(),
        hostile_voice_events: Vec::new(),
        // and no one-draw pitch words (the join snapshot carries no
        // anvil/drip traffic — the empty mailbox the sound lane skips)
        pitch_draw_voice_events: Vec::new(),
        // and no neutral-voice words (the join snapshot carries no
        // 1025 traffic — the empty mailbox the sound lane skips)
        neutral_voice_events: Vec::new(),
        // and no wind-charge-shoot words (the join snapshot carries no
        // 1051 traffic — the empty mailbox the sound lane skips)
        wind_charge_shoot_events: Vec::new(),
        // and no portal-travel words (the join snapshot carries no
        // 1032 traffic — the empty mailbox the sound lane skips)
        portal_travel_events: Vec::new(),
        // and no break words (the join snapshot carries no 2001 traffic
        // — the empty mailbox the render lane skips)
        break_events: Vec::new(),
        // and no smoke words (the join snapshot carries no 2000 traffic
        // — the empty mailbox the render lane skips)
        shoot_smoke_events: Vec::new(),
        white_smoke_events: Vec::new(),
        // and no firework-explosion words (the join snapshot carries no
        // byte-17 traffic — the empty mailbox the render lane skips)
        firework_explode_events: Vec::new(),
        // and no thrown-shatter words (the join snapshot carries no
        // byte-3 traffic — the empty mailbox the render lane skips)
        thrown_shatter_events: Vec::new(),
        // and no splash words (the join snapshot carries no 2002/2007
        // traffic — the empty mailbox the render lane skips)
        splash_events: Vec::new(),
        // and no spawn words (the join snapshot carries no 2004
        // traffic — the empty mailbox the render lane skips)
        mob_spawn_events: Vec::new(),
    }
}

/// The LIVE world view: one `WorldModel` fed by the play stream for the
/// session's whole life and re-materialized into the renderer window on
/// demand — the SAME model the screen renders, not a one-shot snapshot.
/// The window decisions (origin, y base, camera) are recomputed from the
/// LATEST player pose on every [`LiveView::refresh`]: a new teleport
/// re-anchors the grid AND the pose (the view follows the player like
/// the original), a re-sent chunk replaces its column in place, an
/// unload drops it — the play state's whole vocabulary lands here.
pub struct LiveView {
    /// The live model — the session's world state, exactly as streamed.
    pub model: WorldModel,
    side: usize,
}

impl LiveView {
    /// Adopt the join milestone as the live model's starting state (the
    /// session that produced it keeps pumping INTO this view — the first
    /// [`LiveView::refresh`] reproduces the one-shot snapshot view
    /// exactly, same window decisions, same grid, same pose).
    pub fn from_snapshot(snap: WorldSnapshot, side: usize) -> Self {
        let mut model = WorldModel::new();
        model.adopt_snapshot(snap);
        LiveView { model, side }
    }

    /// Feed one play event into the live model. Returns `true` when the
    /// event touched world state (info, position, chunk, unload, center)
    /// — the caller re-materializes only then; probes and skipped
    /// packets never dirty the view.
    pub fn apply(&mut self, event: PlayEvent) -> bool {
        self.model.apply(event)
    }

    /// The CURRENT view: the model's chunks projected into the renderer
    /// window plus the camera pose from the SAME window decisions — both
    /// recomputed from the latest player pose (the view follows the
    /// player, the vanilla behavior). No pose known (no teleport ever
    /// arrived): the deterministic window (origin 0,0, the layout-known
    /// y base or column-local 0) with no camera — the honest state,
    /// never a guess.
    pub fn refresh(&self, mapper: impl FnMut(u32) -> u16) -> SnapshotView {
        // the mob projection first (both arms ride the same walk —
        // the wire's population is pose data, never a guess)
        let mobs = self
            .model
            .entities()
            .filter_map(|(id, e)| {
                let type_name = self.model.entity_type_name(e.type_id)?.to_string();
                if type_name != "minecraft:zombie"
                    && type_name != "minecraft:pig"
                    && type_name != "minecraft:cow"
                    && type_name != "minecraft:sheep"
                    && type_name != "minecraft:spider"
                    && type_name != "minecraft:chicken"
                    && type_name != "minecraft:horse"
                {
                    return None; // not-yet-drawn types stay honest data
                }
                Some(WireMob {
                    id,
                    x: e.x,
                    y: e.y,
                    z: e.z,
                    yaw: e.y_rot,
                    pitch: e.x_rot,
                    head_yaw: e.y_head_rot,
                    // THE HEALTH ACCESSOR'S OWN INDEX — LivingEntity's
                    // clinit defineId walk speaks DATA_HEALTH_ID at 9
                    // (FLAGS 8, HEALTH 9, PARTICLES 10, AMBIENCE 11,
                    // ARROWS 12, STINGERS 13, SLEEPING 14 — the 8 the
                    // lane once read is the FLAGS byte's own slot, the
                    // Float match never spoke, the word never landed)
                    health: match e.data.get(&9) {
                        Some(mc_protocol::play::EntityDataEntry::Float(h)) => Some(*h),
                        _ => None,
                    },
                    // the hurt mailbox's shipped arm (the animateHurt
                    // window the packet spoke for THIS id — the ids
                    // the wire never hit stay unhurt, the honest 0)
                    hurt_time: self.model.entity_hurts.get(&id).copied().unwrap_or(0),
                    // the burning word (the shared-flags accessor's
                    // own bit 0 — Entity.isOnFire's getSharedFlag(0);
                    // the accessor never spoken is the honest unburnt)
                    on_fire: matches!(
                        e.data.get(&0),
                        Some(mc_protocol::play::EntityDataEntry::Byte(b)) if b & 1 != 0
                    ),
                    // the crouch word (the same accessor's bit 1 —
                    // Entity.isCrouching's own query; the accessor
                    // never spoken is the honest stand)
                    crouching: matches!(
                        e.data.get(&0),
                        Some(mc_protocol::play::EntityDataEntry::Byte(b)) if b & 2 != 0
                    ),
                    // THE SPIDER'S OWN CLIMB WORD (Spider's DATA_FLAGS_ID
                    // 16 — the class-tree walk the monster branch wears,
                    // the bit 0x1 the isClimbing get speaks): the read is
                    // the SPIDER's own gate (the index belongs to the
                    // byte's own class — the animals' index-16 traffic is
                    // the BABY Boolean the climb word never asks for),
                    // the never-spoken accessor the honest flat crawl
                    // keeps
                    climbing: if type_name == "minecraft:spider" {
                        matches!(
                            e.data.get(&crate::mob::SPIDER_DATA_FLAGS_ID),
                            Some(mc_protocol::play::EntityDataEntry::Byte(b)) if b & 1 != 0
                        )
                    } else {
                        false
                    },
                    // THE WOOL BYTE (Sheep's own DATA_WOOL_ID 18 — the
                    // accessor the class tree lands at 18, the walk the
                    // 17 index wore the Mob level skipped): the RAW
                    // word the merge decodes through the
                    // isSheared/getColor laws. The read is the SHEEP's
                    // OWN gate (the index belongs to the byte's own
                    // class — other bodies' index-18 traffic is data
                    // the wool word never asks for), the silence the
                    // SynchedEntityData ctor's own default (byte 0:
                    // unsheared, WHITE).
                    wool_byte: if type_name == "minecraft:sheep" {
                        match e.data.get(&crate::mob::SHEEP_DATA_WOOL_ID) {
                            // the byte verbatim (the wire's own unsigned
                            // word — the i8 the store carries re-reads
                            // as the bit pattern the decode asks)
                            Some(mc_protocol::play::EntityDataEntry::Byte(b)) => *b as u8,
                            _ => 0,
                        }
                    } else {
                        0
                    },
                    // THE BABY WORD (the slot-16 Boolean the zombie's
                    // own DATA_BABY_ID and the AgeableMob pair's first
                    // accessor wear — the SPIDER's own flags byte the
                    // gate keeps apart, the Byte entry the Boolean
                    // match never reads): the bit the verdict rides,
                    // the never-spoken accessor the honest adult keeps
                    baby: if type_name != "minecraft:spider" {
                        matches!(
                            e.data.get(&crate::mob::AGEABLE_DATA_BABY_ID),
                            Some(mc_protocol::play::EntityDataEntry::Bool(true))
                        )
                    } else {
                        false
                    },
                    // THE CHICKEN VARIANT'S OWN WORD (the CHICKEN_VARIANT
                    // holder the slot-18 entry carries — the read is the
                    // CHICKEN's own gate, the registry id the synced
                    // table's name resolves, the never-spoken accessor
                    // the honest None keeps): the model pick's own
                    // verdict the render lane reads
                    chicken_variant: if type_name == "minecraft:chicken" {
                        match e.data.get(&crate::mob::CHICKEN_DATA_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::ChickenVariant(vid)) => {
                                self.model
                                    .registry
                                    .chicken_variant_name(*vid as u32)
                                    .map(String::from)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                    // THE PIG VARIANT'S OWN WORD (the PIG_VARIANT holder
                    // the slot-19 entry carries — the read is the PIG's
                    // own gate, the synced table's name the projection
                    // resolves)
                    pig_variant: if type_name == "minecraft:pig" {
                        match e.data.get(&crate::mob::PIG_DATA_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::PigVariant(vid)) => {
                                self.model
                                    .registry
                                    .pig_variant_name(*vid as u32)
                                    .map(String::from)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                    // THE COW VARIANT'S OWN WORD (the COW_VARIANT holder
                    // the slot-18 entry carries — the same gate the
                    // pig's word keeps)
                    cow_variant: if type_name == "minecraft:cow" {
                        match e.data.get(&crate::mob::COW_DATA_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::CowVariant(vid)) => {
                                self.model
                                    .registry
                                    .cow_variant_name(*vid as u32)
                                    .map(String::from)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                    // THE SOUND VARIANTS' OWN WORDS (the *_SOUND_VARIANT
                    // holders the sound slots carry — the SAME kind
                    // gates the visual variants' words keep, the synced
                    // names the configuration tables resolve, the
                    // voice set the name picks: classic/big the pig,
                    // classic/picky the chicken, classic/moody the
                    // cow — the never-spoken slots the honest None
                    // keeps, the classic set the voice lanes wear)
                    chicken_sound_variant: if type_name == "minecraft:chicken" {
                        match e.data.get(&crate::mob::CHICKEN_DATA_SOUND_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::ChickenSoundVariant(vid)) => {
                                self.model
                                    .registry
                                    .chicken_sound_variant_name(*vid as u32)
                                    .map(String::from)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                    pig_sound_variant: if type_name == "minecraft:pig" {
                        match e.data.get(&crate::mob::PIG_DATA_SOUND_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::PigSoundVariant(vid)) => {
                                self.model
                                    .registry
                                    .pig_sound_variant_name(*vid as u32)
                                    .map(String::from)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                    cow_sound_variant: if type_name == "minecraft:cow" {
                        match e.data.get(&crate::mob::COW_DATA_SOUND_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::CowSoundVariant(vid)) => {
                                self.model
                                    .registry
                                    .cow_sound_variant_name(*vid as u32)
                                    .map(String::from)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                    // THE HORSE VARIANT'S OWN WORD (the packed int the
                    // DATA_ID_TYPE_VARIANT slot carries — the HORSE's
                    // own kind gate the read keeps, the low byte the
                    // getVariant law wears): the never-spoken accessor
                    // the honest 0 the ctor's iconst_0 default keeps
                    horse_variant: if type_name == "minecraft:horse" {
                        match e.data.get(&crate::mob::HORSE_DATA_TYPE_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::Int(v)) => (*v & 0xFF) as u8,
                            _ => 0,
                        }
                    } else {
                        0
                    },
                    // THE HORSE MARKINGS' OWN WORD (the same packed
                    // int's high byte — the getMarkings fold the
                    // setVariantAndMarkings pair's inverse speaks):
                    // the same gate the variant word keeps, the
                    // never-spoken accessor the honest 0 NONE keeps
                    horse_markings: if type_name == "minecraft:horse" {
                        match e.data.get(&crate::mob::HORSE_DATA_TYPE_VARIANT_ID) {
                            Some(mc_protocol::play::EntityDataEntry::Int(v)) => {
                                ((*v >> 8) & 0xFF) as u8
                            }
                            _ => 0,
                        }
                    } else {
                        0
                    },
                    // THE EQUIPMENT WORD (the store's MAINHAND slot 0 —
                    // the Set Equipment packet the model merged, the
                    // registry walk the bare name speaks): the render's
                    // own chain reads it, the never-spoken slot the
                    // honest None keeps
                    held_weapon: self.model.entity_mainhand_word(id),
                    // THE OFFHAND WORD (the store's slot 1 — the LEFT
                    // arm the vanilla client renders, the same walk
                    // the mainhand's own read keeps)
                    held_offhand: self.model.entity_offhand_word(id),
                    // THE ARMOR WORDS (the store's FEET/LEGS/CHEST/HEAD
                    // rows 2..5 — the same non-empty gate the hands'
                    // reads keep, the store's own walk order the
                    // record's armor lane carries)
                    armor: self.model.entity_armor_words(id),
                    // THE BODY-SLOT WORD (the store's BODY ordinal 6 —
                    // the animal-armor slot the horse armor's
                    // HORSE_BODY lambda reads, the same non-empty gate
                    // the hands' reads keep)
                    body_armor: self.model.entity_body_armor_word(id),
                    // THE SADDLE-SLOT WORD'S OWN VERDICT (the store's
                    // SADDLE ordinal 7 the accessor reads — the bare
                    // name the Equippable's own SADDLE verdict folds:
                    // the saddle item ALONE the slot's equippable
                    // carries, the foreign stack the honest bare
                    // keeps, the cleared slot the None the fold keeps)
                    saddled: self.model.entity_saddle_word(id) == Some("saddle"),
                    // THE CUSTOM NAME (Entity's DATA_CUSTOM_NAME 2 —
                    // the OPTIONAL_COMPONENT the store keeps, the
                    // plain text the projection extracts: the
                    // TAG_String verbatim, the structured form's
                    // `text` key the compound carries; the accessor
                    // never spoken, the None default is the honest
                    // unnamed)
                    custom_name: match e.data.get(&crate::mob::DATA_CUSTOM_NAME_ID) {
                        Some(mc_protocol::play::EntityDataEntry::OptionalComponent(Some(
                            nbt,
                        ))) => match nbt {
                            mc_protocol::nbt::Nbt::String(s) => Some(s.clone()),
                            mc_protocol::nbt::Nbt::Compound(pairs) => pairs
                                .iter()
                                .find(|(k, _)| k == "text")
                                .and_then(|(_, v)| match v {
                                    mc_protocol::nbt::Nbt::String(s) => Some(s.clone()),
                                    _ => None,
                                }),
                            _ => None,
                        },
                        _ => None,
                    },
                    // THE VISIBILITY BIT (the accessor 3's Boolean —
                    // the shouldShowName gate's own first arm, the
                    // byte the server raised the tag rides)
                    name_visible: match e.data.get(&crate::mob::DATA_CUSTOM_NAME_VISIBLE) {
                        Some(mc_protocol::play::EntityDataEntry::Bool(b)) => *b,
                        _ => false,
                    },
                    // THE BELOW-NAME LINE (the belowNameDisplay walk —
                    // the slot's objective + the entity's own row, the
                    // holder the stringUUID law formats, the text the
                    // score + space + the objective's display speak)
                    score_text: below_name_view(&self.model, e.uuid),
                    type_name,
                })
            })
            .collect();
        // the voices' own projection (the mailbox's arms verbatim — the
        // UNNAMED arm (the id outside the sound_event table) is the
        // honest no-voice the projection drops; the named ones ship
        // once with this view)
        let voices = self
            .model
            .entity_sounds
            .iter()
            .filter_map(|arm| {
                Some(WireVoice {
                    entity_id: arm.entity_id,
                    name: arm.name.clone()?,
                    volume: arm.volume,
                    pitch: arm.pitch,
                })
            })
            .collect();
        // the world sounds' own projection (the same walk the voices'
        // keep — the UNNAMED arm the id outside the sound_event table
        // ships is the honest no-voice the projection drops; the named
        // ones ship once with this view, the spot verbatim)
        let world_voices = self
            .model
            .world_sounds
            .iter()
            .filter_map(|arm| {
                Some(WireWorldVoice {
                    name: arm.name.clone()?,
                    x: arm.x,
                    y: arm.y,
                    z: arm.z,
                    volume: arm.volume,
                    pitch: arm.pitch,
                })
            })
            .collect();
        // the growth effect's own projection (the mailbox verbatim — the
        // arms carry no name the projection would resolve, the anchor +
        // the data word the render lane's own law reads): each bone-meal
        // word ships once with this view, the worker's drain empties the
        // mailbox after
        let growth_events = self
            .model
            .growth_events
            .iter()
            .map(|arm| WireGrowthEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the in-block growth effect's own projection (the mailbox
        // verbatim — the anchor + the count word the arms carry, the
        // shape read the render lane's own world state answers): each
        // 2011/2012 word ships once with this view, the worker's drain
        // empties the mailbox after
        let in_block_growth_events = self
            .model
            .in_block_growth_events
            .iter()
            .map(|arm| WireInBlockGrowthEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the smash-attack effect's own projection (the mailbox
        // verbatim — the anchor + the count word the arms carry, the
        // state gate the render lane's own world store answers): each
        // 2013 word ships once with this view, the worker's drain
        // empties the mailbox after
        let smash_attack_events = self
            .model
            .smash_attack_events
            .iter()
            .map(|arm| WireSmashAttackEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the kinetic-hit effect's own projection (the mailbox verbatim
        // — the event word the arms carry): each byte-2 word ships once
        // with this view, the worker's drain empties the mailbox after
        let kinetic_hit_events = self
            .model
            .kinetic_hit_events
            .iter()
            .map(|arm| WireKineticHitEvent {
                entity_id: arm.entity_id,
            })
            .collect();
        // the wax trio's own projection (the mailbox verbatim — the
        // anchor + the word the arms carry, the tint rows and the
        // speed folds the render lane's own law reads): each
        // 3003/3004/3005 word ships once with this view, the worker's
        // drain empties the mailbox after
        let wax_events = self
            .model
            .wax_events
            .iter()
            .map(|arm| WireWaxEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                word: arm.word,
            })
            .collect();
        // the gateway-spawn effect's own projection (the mailbox
        // verbatim — the anchor the arms carry, the seed + the voice
        // the render lane's own law reads): each 3000 word ships once
        // with this view, the worker's drain empties the mailbox
        // after
        let gateway_spawn_events = self
            .model
            .gateway_spawn_events
            .iter()
            .map(|arm| WireGatewaySpawnEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the ender-dragon growl effect's own projection (the mailbox
        // verbatim — the anchor the arms carry, the ONE 64.0-volume
        // voice the render lane's law reads): each 3001 word ships
        // once with this view, the worker's drain empties the mailbox
        // after
        let dragon_growl_events = self
            .model
            .dragon_growl_events
            .iter()
            .map(|arm| WireDragonGrowlEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the electric-spark effect's own projection (the mailbox
        // verbatim — the anchor + the data word the arms carry, the
        // branch split the render lane's own law reads): each 3002
        // word ships once with this view, the worker's drain empties
        // the mailbox after
        let electric_spark_events = self
            .model
            .electric_spark_events
            .iter()
            .map(|arm| WireElectricSparkEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the sculk-charge effect's own projection (the mailbox
        // verbatim — the anchor + the packed data word + the full-block
        // verdict the arms carry, the render lane's own law reads):
        // each 3006 word ships once with this view, the worker's drain
        // empties the mailbox after
        let sculk_charge_events = self
            .model
            .sculk_charge_events
            .iter()
            .map(|arm| WireSculkChargeEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
                full_block: arm.full_block,
            })
            .collect();
        // the sculk-shriek effect's own projection (the mailbox
        // verbatim — the anchor + the waterlogged verdict the arms
        // carry, the voice gate the render lane's law folds): each
        // 3007 word ships once with this view, the worker's drain
        // empties the mailbox after
        let sculk_shriek_events = self
            .model
            .sculk_shriek_events
            .iter()
            .map(|arm| WireSculkShriekEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                waterlogged: arm.waterlogged,
            })
            .collect();
        // the brush-complete effect's own projection (the mailbox
        // verbatim — the anchor + the resolved voice key + the burst
        // kind the arms carry, the render lane's own law folds): each
        // 3008 word ships once with this view, the worker's drain
        // empties the mailbox after
        let brush_complete_events = self
            .model
            .brush_complete_events
            .iter()
            .map(|arm| WireBrushCompleteEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                brush_sound: arm.brush_sound,
                burst_kind: arm.burst_kind,
            })
            .collect();
        // the egg-crack effect's own projection (the mailbox
        // verbatim — the anchor the arms carry, the six-face crack
        // burst the render lane's own law folds): each 3009 word
        // ships once with this view, the worker's drain empties the
        // mailbox after
        let egg_crack_events = self
            .model
            .egg_crack_events
            .iter()
            .map(|arm| WireEggCrackEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the trial-spawner detect-player's own projection (the
        // mailbox verbatim — the anchor and the amount word the arms
        // carry, the render lane's own law reads): each 3013 word
        // ships once with this view, the worker's drain empties the
        // mailbox after
        let trial_detect_events = self
            .model
            .trial_detect_events
            .iter()
            .map(|arm| WireDetectPlayerEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                amount: arm.amount,
            })
            .collect();
        // the trial-spawner spawn's own projection (the mailbox
        // verbatim — the anchor and the flame-flavor word the arms
        // carry, the render lane's own law reads): each 3011 word
        // ships once with this view, the worker's drain empties the
        // mailbox after
        let trial_spawn_events = self
            .model
            .trial_spawn_events
            .iter()
            .map(|arm| WireTrialSpawnEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
                word: arm.word,
            })
            .collect();
        // the trial-spawner eject family's own projection (the mailbox
        // verbatim — the anchor + the family word the arms carry, the
        // render lane's own law reads): each 3014/3017 word ships once
        // with this view, the worker's drain empties the mailbox after
        let trial_eject_events = self
            .model
            .trial_eject_events
            .iter()
            .map(|arm| WireTrialEjectEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                word: arm.word,
            })
            .collect();
        // the vault activate/deactivate family's own projection (the
        // mailbox verbatim — the anchor + the family word + the
        // flame-gate bit the arms carry, the render lane's own law
        // reads): each 3015/3016 word ships once with this view, the
        // worker's drain empties the mailbox after
        let vault_events = self
            .model
            .vault_events
            .iter()
            .map(|arm| WireVaultEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                word: arm.word,
                soul: arm.soul,
            })
            .collect();
        // the ominous-activate's own projection (the mailbox verbatim
        // — the anchor + the volume-gate bit the arms carry, the
        // render lane's own law reads): each 3020 word ships once
        // with this view, the worker's drain empties the mailbox
        // after
        let trial_ominous_events = self
            .model
            .trial_ominous_events
            .iter()
            .map(|arm| WireTrialOminousEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                loud: arm.loud,
            })
            .collect();
        // the cobweb-spawn's own projection (the mailbox verbatim —
        // the anchor the arms carry, the render lane's own law
        // reads): each 3018 word ships once with this view, the
        // worker's drain empties the mailbox after
        let cobweb_events = self
            .model
            .cobweb_events
            .iter()
            .map(|arm| WireCobwebEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the dragon-fireball splash effect's own projection (the
        // mailbox verbatim — the anchor + the sound-gate word the arms
        // carry, the render lane's own law reads): each 2006 word
        // ships once with this view, the worker's drain empties the
        // mailbox after
        let dragon_fireball_splash_events = self
            .model
            .dragon_fireball_splash_events
            .iter()
            .map(|arm| WireDragonFireballSplashEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the water-evaporating effect's own projection (the mailbox
        // verbatim — the anchor the arms carry, the render lane's own
        // law reads): each 2009 word ships once with this view, the
        // worker's drain empties the mailbox after
        let water_evaporating_events = self
            .model
            .water_evaporating_events
            .iter()
            .map(|arm| WireWaterEvaporatingEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the composter-fill lane's own projection (the mailbox
        // verbatim — the anchor and the data bit the arms carry, the
        // render lane's own law reads): each 1500 word ships once
        // with this view, the worker's drain empties the mailbox
        // after
        let composter_fill_events = self
            .model
            .composter_fill_events
            .iter()
            .map(|arm| WireComposterFillEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the pitched-smoke band's own projection (the mailbox
        // verbatim — the anchor and the voice word the arms carry,
        // the render lane's own law reads): each 1501/1502 word
        // ships once with this view, the worker's drain empties the
        // mailbox after
        let smoke_voice_events = self
            .model
            .smoke_voice_events
            .iter()
            .map(|arm| WireSmokeVoiceEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the end-portal-frame fill's own projection (the mailbox
        // verbatim — the anchor the arms carry, the render lane's own
        // law reads): each 1503 word ships once with this view, the
        // worker's drain empties the mailbox after
        let end_portal_frame_fill_events = self
            .model
            .end_portal_frame_fill_events
            .iter()
            .map(|arm| WireEndPortalFrameFillEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the dripstone-drip's own projection (the mailbox verbatim —
        // the anchor + the lava bit the arms carry, the render lane's
        // own law reads): each 1504 word ships once with this view,
        // the worker's drain empties the mailbox after
        let dripstone_drip_events = self
            .model
            .dripstone_drip_events
            .iter()
            .map(|arm| WireDripstoneDripEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                lava: arm.lava,
            })
            .collect();
        // the eye-of-ender shatter's own projection (the mailbox
        // verbatim — the anchor the arms carry, the render lane's own
        // law reads): each 2003 word ships once with this view, the
        // worker's drain empties the mailbox after
        let eye_of_ender_shatter_events = self
            .model
            .eye_of_ender_shatter_events
            .iter()
            .map(|arm| WireEyeOfEnderShatterEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the dragon block-break effect's own projection (the mailbox
        // verbatim — the anchor the arms carry, the render lane's own
        // law reads): each 2008 word ships once with this view, the
        // worker's drain empties the mailbox after
        let dragon_block_break_events = self
            .model
            .dragon_block_break_events
            .iter()
            .map(|arm| WireDragonBlockBreakEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the dispenser-dispense voice's own projection (the mailbox
        // verbatim — the anchor the arms carry, the sound lane's own
        // law reads): each 1000 word ships once with this view, the
        // worker's drain empties the mailbox after
        let dispenser_dispense_events = self
            .model
            .dispenser_dispense_events
            .iter()
            .map(|arm| WireDispenserDispenseEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the dispenser band's pitched pair's own projection (the
        // mailbox verbatim — the anchor + the packet's own voice word
        // the arms carry, the sound lane's own law reads): each
        // 1001/1002 word ships once with this view, the worker's
        // drain empties the mailbox after
        let dispenser_fail_launch_events = self
            .model
            .dispenser_fail_launch_events
            .iter()
            .map(|arm| WireDispenserFailLaunchEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the firework-shoot's own projection (the mailbox verbatim
        // — the anchor + the packet's own voice word the arms carry,
        // the sound lane's own law reads): each 1004 word ships once
        // with this view, the worker's drain empties the mailbox
        // after
        let firework_shoot_events = self
            .model
            .firework_shoot_events
            .iter()
            .map(|arm| WireFireworkShootEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the fire-extinguish voice's own projection (the mailbox
        // verbatim — the anchor + the voice-pick word the arms carry,
        // the sound lane's own law reads): each 1009 word ships once
        // with this view, the worker's drain empties the mailbox after
        let fire_extinguish_events = self
            .model
            .fire_extinguish_events
            .iter()
            .map(|arm| WireFireExtinguishEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the jukebox pair's own projection (the mailbox verbatim —
        // the anchor + the packet's own voice word + the resolved
        // song name the arms carry, the sound lane's own law reads):
        // each 1010/1011 word ships once with this view, the
        // worker's drain empties the mailbox after
        let jukebox_events = self
            .model
            .jukebox_events
            .iter()
            .map(|arm| WireJukeboxEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
                song: arm.song.clone(),
            })
            .collect();
        // the fixed-voice shelf's own projection (the mailbox verbatim
        // — the anchor + the packet's own voice word the arms carry,
        // the sound lane's own law reads): each of the
        // 1033/1034/1035/1049/1050 words ships once with this view,
        // the worker's drain empties the mailbox after
        let fixed_voice_events = self
            .model
            .fixed_voice_events
            .iter()
            .map(|arm| WireFixedVoiceEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the hostile-voice shelf's own projection (the mailbox
        // verbatim — the anchor + the packet's own voice word the arms
        // carry, the sound lane's own law reads): each of the
        // 1015/1016/1017/1018/1019/1020/1021/1022 words ships once
        // with this view, the worker's drain empties the mailbox after
        let hostile_voice_events = self
            .model
            .hostile_voice_events
            .iter()
            .map(|arm| WireHostileVoiceEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the one-draw pitch shelf's own projection (the mailbox
        // verbatim — the anchor + the packet's own voice word the arms
        // carry, the sound lane's own law reads): each of the
        // 1029/1030/1031/1039/1042/1043/1044/1045/1046/1047/1052
        // words ships once with this view, the worker's drain empties
        // the mailbox after
        let pitch_draw_voice_events = self
            .model
            .pitch_draw_voice_events
            .iter()
            .map(|arm| WirePitchDrawVoiceEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the neutral-voice shelf's own projection (the mailbox
        // verbatim — the anchor + the packet's own voice word the arms
        // carry, the sound lane's own law reads): the 1025 word ships
        // once with this view, the worker's drain empties the mailbox
        // after
        let neutral_voice_events = self
            .model
            .neutral_voice_events
            .iter()
            .map(|arm| WireNeutralVoiceEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the wind-charge-shoot lane's own projection (the mailbox
        // verbatim — the anchor + the packet's own voice word the arms
        // carry, the sound lane's own law reads): the 1051 word ships
        // once with this view, the worker's drain empties the mailbox
        // after
        let wind_charge_shoot_events = self
            .model
            .wind_charge_shoot_events
            .iter()
            .map(|arm| WireWindChargeShootEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                voice: arm.voice,
            })
            .collect();
        // the portal-travel lane's own projection (the mailbox
        // verbatim — the EMPTY arms the local lane carries, the
        // count the sound lane's own law reads): the 1032 word ships
        // once with this view, the worker's drain empties the mailbox
        // after
        let portal_travel_events = self
            .model
            .portal_travel_events
            .iter()
            .map(|_arm| WirePortalTravelEvent {})
            .collect();
        // the block-break effect's own projection (the mailbox verbatim
        // — the state walk's answers the arms carry, the anchor the
        // render lane's own law reads): each 2001 word ships once with
        // this view, the worker's drain empties the mailbox after
        let break_events = self
            .model
            .break_events
            .iter()
            .map(|arm| WireBreakEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                sound_name: arm.sound_name,
                burst_kind: arm.burst_kind,
            })
            .collect();
        // the shoot-smoke effect's own projection (the mailbox verbatim
        // — the anchor + the direction id the arms carry, the render
        // lane's own law reads): each 2000 word ships once with this
        // view, the worker's drain empties the mailbox after
        let shoot_smoke_events = self
            .model
            .shoot_smoke_events
            .iter()
            .map(|arm| WireShootSmokeEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the white-smoke effect's own projection (the mailbox verbatim
        // — the anchor + the direction id the arms carry, the render
        // lane's own law reads): each 2010 word ships once with this
        // view, the worker's drain empties the mailbox after
        let white_smoke_events = self
            .model
            .white_smoke_events
            .iter()
            .map(|arm| WireWhiteSmokeEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
            })
            .collect();
        // the firework-explosion's own projection (the mailbox verbatim
        // — the full-precision anchor the arms carry, the render lane's
        // own poof burst reads): each byte-17 word ships once with this
        // view, the worker's drain empties the mailbox after
        let firework_explode_events = self
            .model
            .firework_explode_events
            .iter()
            .map(|arm| WireFireworkExplodeEvent {
                entity_id: arm.entity_id,
                x: arm.x,
                y: arm.y,
                z: arm.z,
                mx: arm.mx,
                my: arm.my,
                mz: arm.mz,
                explosions: arm.explosions.clone(),
            })
            .collect();
        // the thrown-shatter's own projection (the mailbox verbatim
        // — the store pose + the kind the arms carry, the render
        // lane's own crack burst reads): each byte-3 word ships once
        // with this view, the worker's drain empties the mailbox after
        let thrown_shatter_events = self
            .model
            .thrown_shatter_events
            .iter()
            .map(|arm| WireThrownShatterEvent {
                entity_id: arm.entity_id,
                x: arm.x,
                y: arm.y,
                z: arm.z,
                snowball: arm.snowball,
            })
            .collect();
        // the splash-potion effect's own projection (the mailbox verbatim
        // — the anchor + the color word + the instant flag the arms
        // carry, the render lane's own law reads): each 2002/2007 word
        // ships once with this view, the worker's drain empties the
        // mailbox after
        let splash_events = self
            .model
            .splash_events
            .iter()
            .map(|arm| WireSplashEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
                data: arm.data,
                instant: arm.instant,
            })
            .collect();
        // the mob-spawn cloud's own projection (the mailbox verbatim
        // — the anchor the arms carry, the render lane's own law
        // reads): each 2004 word ships once with this view, the
        // worker's drain empties the mailbox after
        let mob_spawn_events = self
            .model
            .mob_spawn_events
            .iter()
            .map(|arm| WireMobSpawnEvent {
                x: arm.x,
                y: arm.y,
                z: arm.z,
            })
            .collect();
        // the window-0 store's own projection rides every refresh —
        // the inventory screen follows the store exactly like the
        // hand and the HUD's row do (the pose-less arm included)
        let (
            inventory_slots,
            inventory_bundles,
            inventory_state_id,
            inventory_carried,
            inventory_pop_flash,
            inventory_potion_kinds,
            inventory_carried_potion_kind,
        ) = live_inventory_view(&self.model);
        // the arrows' sync mailbox's own projection (the words in wire
        // order — the worker's drain empties the mailbox after the
        // ship, each word rides exactly one refresh; the SAME arms both
        // the pose and the pose-less walk serve — the corrections are
        // the connection's own word, not the pose's)
        let arrow_syncs = self
            .model
            .arrow_syncs
            .iter()
            .map(|arm| WireArrowSync {
                id: arm.id,
                x: arm.x,
                y: arm.y,
                z: arm.z,
                yaw: arm.y_rot,
                pitch: arm.x_rot,
            })
            .collect();
        // the wire rockets' sync mailbox's own projection (the words
        // in wire order — the worker's drain empties the mailbox after
        // the ship, each word rides exactly one refresh; the SAME
        // near/far walk the arrow corrections serve)
        let firework_syncs = self
            .model
            .firework_syncs
            .iter()
            .map(|arm| WireFireworkSync {
                id: arm.id,
                x: arm.x,
                y: arm.y,
                z: arm.z,
                yaw: arm.y_rot,
                pitch: arm.x_rot,
            })
            .collect();
        let Some(player) = self.model.player.as_ref() else {
            return SnapshotView {
                world: materialize(
                    &self.model,
                    (0, 0),
                    self.side,
                    self.model.min_y.unwrap_or(0),
                    mapper,
                ),
                camera: None,
                biome: None,
                // no player pose ≠ no container: the window can be
                // open before any teleport arrived — read the store
                container: open_container_view(&self.model),
                // nor does it mean no inventory — the hand's lane
                // reads the store the same way (and the HUD's row)
                held: held_item_view(&self.model),
                hotbar: hotbar_row_view(&self.model),
                // the window-0 store's own projection — the screen's
                // live lane reads the store exactly like the hand does
                inventory_slots,
                inventory_bundles,
                inventory_state_id,
                inventory_carried,
                inventory_pop_flash,
                // the kinds ride with the store — the pose-less arm
                // the SAME projection wears (the store's truth the
                // inventory's own lane keeps)
                inventory_potion_kinds,
                // the cursor's own kind rides beside them — the
                // pose-less arm the same walk wears (the carriedItem
                // the patch the cursor's own seat answers)
                inventory_carried_potion_kind,
                health: health_view(&self.model),
                mobs,
                // the boats' belief rides the pose-less arm too — the
                // hulls are the connection's own population, not the
                // pose's
                boats: boats_view(&self.model),
                // the arrows' belief rides the same arm — the shots are
                // the connection's own population, not the pose's
                arrows: arrows_view(&self.model),
                // the thrown shots ride the same arm — the dispenser's
                // (and the player's) projectiles the connection's own
                // population keeps
                thrown: thrown_view(&self.model),
                // the sync words ride the pose-less arm too — the
                // corrections are the connection's own word
                arrow_syncs,
                // the rockets' belief rides the same arm — the flight
                // the sim lane owns between the server's words
                fireworks: fireworks_view(&self.model),
                // the rockets' sync words ride the pose-less arm too —
                // the corrections the sim lane re-poses at
                firework_syncs,
                voices,
                world_voices,
                // the scoreboard's belief rides the pose-less arm too —
                // the sidebar is the session's own truth, not the
                // pose's
                sidebar: sidebar_view(&self.model),
                // the tab's belief rides the same arm — the listed
                // rows the projection sorted and capped (the TAB key's
                // screen the overlay renders)
                player_list: player_list_view(&self.model),
                // the ride's belief rides the pose-less arm too — the
                // mount is the connection's own word, not the pose's
                ride: ride_view(&self.model),
                // the mode echo rides the pose-less arm too — the
                // server's answer the session's own truth
                mode_word: self.model.local_game_mode(),
                // the permission echo rides the pose-less arm beside
                // the mode's — the op/deop turn the wire's own word
                permission_word: self.model.own_permission_level(),
                // the abilities echo rides the pose-less arm too — the
                // server's word the session's own truth
                abilities_word: self.model.abilities_word().cloned(),
                // the growth effect's arms ride the pose-less arm too —
                // the bone-meal words are the connection's own traffic,
                // not the pose's
                growth_events,
                // the in-block growth effect's arms ride the pose-less
                // arm too — the 2011/2012 words are the connection's own
                // traffic, not the pose's
                in_block_growth_events,
                // the smash-attack effect's arms ride the pose-less arm
                // too — the 2013 words are the connection's own traffic,
                // not the pose's
                smash_attack_events,
                // the kinetic-hit arms ride the pose-less arm too — the
                // byte-2 words are the connection's own traffic, not the
                // pose's
                kinetic_hit_events,
                // the wax trio's arms ride the pose-less arm too — the
                // 3003/3004/3005 words are the connection's own
                // traffic, not the pose's
                wax_events,
                // the gateway-spawn effect's arms ride the pose-less
                // arm too — the 3000 words are the connection's own
                // traffic, not the pose's
                gateway_spawn_events,
                // the ender-dragon growl effect's arms ride the
                // pose-less arm too — the 3001 words are the
                // connection's own traffic, not the pose's
                dragon_growl_events,
                // the electric-spark effect's arms ride the pose-less
                // arm too — the 3002 words are the connection's own
                // traffic, not the pose's
                electric_spark_events,
                // the sculk-charge effect's arms ride the pose-less
                // arm too — the 3006 words are the connection's own
                // traffic, not the pose's
                sculk_charge_events,
                // the sculk-shriek effect's arms ride the pose-less
                // arm too — the 3007 words are the connection's own
                // traffic, not the pose's
                sculk_shriek_events,
                // the brush-complete effect's arms ride the pose-less
                // arm too — the 3008 words are the connection's own
                // traffic, not the pose's
                brush_complete_events,
                // the egg-crack effect's arms ride the pose-less arm
                // too — the 3009 words are the connection's own
                // traffic, not the pose's
                egg_crack_events,
                // the trial-spawner detect-player's arms ride the
                // pose-less arm too — the 3013 words are the
                // connection's own traffic, not the pose's
                trial_detect_events,
                // the trial-spawner spawn's arms ride the pose-less
                // arm too — the 3011 words are the connection's own
                // traffic, not the pose's
                trial_spawn_events,
                // the trial-spawner eject's arms ride the pose-less
                // arm too — the 3014/3017 words are the connection's
                // own traffic, not the pose's
                trial_eject_events,
                // the vault family's arms ride the pose-less arm too
                // — the 3015/3016 words are the connection's own
                // traffic, not the pose's
                vault_events,
                // the ominous-activate's arms ride the pose-less arm
                // too — the 3020 words are the connection's own
                // traffic, not the pose's
                trial_ominous_events,
                // the cobweb-spawn's arms ride the pose-less arm too
                // — the 3018 words are the connection's own traffic,
                // not the pose's
                cobweb_events,
                // the dragon-fireball splash's arms ride the pose-less
                // arm too — the 2006 words are the connection's own
                // traffic, not the pose's
                dragon_fireball_splash_events,
                // the water-evaporating effect's arms ride the pose-less
                // arm too — the 2009 words are the connection's own
                // traffic, not the pose's
                water_evaporating_events,
                // the composter-fill arms ride the pose-less arm too —
                // the 1500 words are the connection's own traffic, not
                // the pose's
                composter_fill_events,
                // the pitched-smoke band's arms ride the pose-less arm
                // too — the 1501/1502 words are the connection's own
                // traffic, not the pose's
                smoke_voice_events,
                // the end-portal-frame fill's arms ride the pose-less
                // arm too — the 1503 words are the connection's own
                // traffic, not the pose's
                end_portal_frame_fill_events,
                // the dripstone-drip's arms ride the pose-less arm
                // too — the 1504 words are the connection's own
                // traffic, not the pose's
                dripstone_drip_events,
                // the dragon block-break effect's arms ride the pose-less
                // arm too — the 2008 words are the connection's own
                // traffic, not the pose's
                dragon_block_break_events,
                // the eye-of-ender shatter's arms ride the pose-less arm
                // too — the 2003 words are the connection's own traffic,
                // not the pose's
                eye_of_ender_shatter_events,
                // the dispenser-dispense voice's arms ride the pose-less
                // arm too — the 1000 words are the connection's own
                // traffic, not the pose's
                dispenser_dispense_events,
                // the dispenser band's pitched pair's arms ride the
                // pose-less arm too — the 1001/1002 words are the
                // connection's own traffic, not the pose's
                dispenser_fail_launch_events,
                // the firework-shoot's arms ride the pose-less arm too
                // — the 1004 words are the connection's own traffic,
                // not the pose's
                firework_shoot_events,
                // the fire-extinguish voice's arms ride the pose-less
                // arm too — the 1009 words are the connection's own
                // traffic, not the pose's
                fire_extinguish_events,
                // the jukebox pair's arms ride the pose-less arm too —
                // the 1010/1011 words are the connection's own traffic,
                // not the pose's
                jukebox_events,
                // the fixed-voice shelf's arms ride the pose-less arm
                // too — the 1033/1034/1035/1049/1050 words are the
                // connection's own traffic, not the pose's
                fixed_voice_events,
                // the hostile-voice shelf's arms ride the pose-less arm
                // too — the 1019/1020/1021/1022 words are the
                // connection's own traffic, not the pose's
                hostile_voice_events,
                // the one-draw pitch shelf's arms ride the pose-less
                // arm too — the anvil/drip words are the connection's
                // own traffic, not the pose's
                pitch_draw_voice_events,
                // the neutral-voice shelf's arms ride the pose-less arm
                // too — the bat's word is the connection's own traffic,
                // not the pose's
                neutral_voice_events,
                // the wind-charge-shoot lane's arms ride the pose-less
                // arm too — the 1051 word is the connection's own
                // traffic, not the pose's
                wind_charge_shoot_events,
                // the portal-travel lane's arms ride the pose-less arm
                // too — the 1032 word is the connection's own traffic,
                // not the pose's
                portal_travel_events,
                // the block-break effect's arms ride the pose-less arm
                // too — the 2001 words are the connection's own traffic,
                // not the pose's
                break_events,
                // the shoot-smoke effect's arms ride the pose-less arm
                // too — the 2000 words are the connection's own
                // traffic, not the pose's
                shoot_smoke_events,
                // the white-smoke effect's arms ride the pose-less arm
                // too — the 2010 words are the connection's own
                // traffic, not the pose's
                white_smoke_events,
                // the firework-explosion's arms ride the pose-less arm
                // too — the byte-17 words are the connection's own
                // traffic, not the pose's
                firework_explode_events,
                // the thrown-shatter's arms ride the pose-less arm too
                // — the byte-3 words are the connection's own traffic,
                // not the pose's
                thrown_shatter_events,
                // the splash-potion effect's arms ride the pose-less
                // arm too — the 2002/2007 words are the connection's
                // own traffic, not the pose's
                splash_events,
                // the mob-spawn cloud's arms ride the pose-less arm
                // too — the 2004 words are the connection's own
                // traffic, not the pose's
                mob_spawn_events,
            };
        };
        let origin = snapshot_window_origin(player, self.side);
        let y_base = snapshot_y_base(player, self.model.min_y);
        let camera = snapshot_camera(player, self.model.min_y, self.side);
        let biome = player_biome(&self.model);
        SnapshotView {
            world: materialize(&self.model, origin, self.side, y_base, mapper),
            camera,
            biome,
            // the live window state rides EVERY refresh — the chest's
            // slots update in place exactly like the terrain does
            container: open_container_view(&self.model),
            // the selected hotbar stack rides every refresh too — the
            // hand follows the store exactly like the chest does (and
            // the HUD's whole row rides with it)
            held: held_item_view(&self.model),
            hotbar: hotbar_row_view(&self.model),
            // the vitals ride every refresh too — the hearts follow the
            // store exactly like the hotbar row does
            health: health_view(&self.model),
            // the wire's own population rides with them — the mobs the
            // server spawned follow the store exactly like the hearts do
            mobs,
            // the hulls ride with the population — the boats the server
            // spawned follow the store exactly like the mobs do
            boats: boats_view(&self.model),
            // the shots ride with the population — the arrows the server
            // spawned follow the store exactly like the boats do
            arrows: arrows_view(&self.model),
            // the thrown shots ride with the population — the snowballs
            // and eggs the server spawned follow the store exactly like
            // the boats do
            thrown: thrown_view(&self.model),
            // the sync words ride every refresh too — the corrections
            // follow the mailbox exactly like the voices do
            arrow_syncs,
            // the rockets ride with the population — the flight the sim
            // lane owns between the server's words
            fireworks: fireworks_view(&self.model),
            // the rockets' sync words ride every refresh too — the
            // corrections the sim lane re-poses at
            firework_syncs,
            voices,
            world_voices,
            // the scoreboard's belief rides every refresh too — the
            // sidebar follows the wire trio's store exactly like the
            // vitals do
            sidebar: sidebar_view(&self.model),
            // the tab's belief rides every refresh too — the listed
            // rows follow the player-info store exactly like the
            // scoreboard does
            player_list: player_list_view(&self.model),
            // the ride's anchor rides every refresh too — the carried
            // position follows the vehicle's own snapshot exactly like
            // the mobs' poses do
            ride: ride_view(&self.model),
            // the player's OWN store rides with them — the inventory
            // screen's live lane follows the store exactly like the
            // chest's slots do
            inventory_slots,
            inventory_bundles,
            inventory_state_id,
            inventory_carried,
            inventory_pop_flash,
            // the kinds ride with the store — the potion stacks the
            // wire spoke the patch's own kind answers, every refresh
            // exactly like the slots do
            inventory_potion_kinds,
            // the cursor's own kind rides beside them — the carriedItem
            // the patch the same walk reads, every refresh exactly like
            // the kinds do
            inventory_carried_potion_kind,
            // the mode echo rides every refresh — the server's answer
            // the session's own truth (the idempotent re-bank the
            // installer's own acmp keeps silent)
            mode_word: self.model.local_game_mode(),
            // the permission echo rides every refresh beside the mode's
            // — the op/deop turn the wire's own word
            permission_word: self.model.own_permission_level(),
            // the abilities echo rides every refresh — the server's
            // word the session's own truth (the idempotent re-bank the
            // newest word keeps)
            abilities_word: self.model.abilities_word().cloned(),
            // the growth effect's arms ride every refresh too — the
            // bone-meal words follow the mailbox exactly like the
            // world's own voices do
            growth_events,
            // the in-block growth effect's arms ride every refresh too —
            // the 2011/2012 words follow the mailbox exactly like the
            // growth's own arms do
            in_block_growth_events,
            // the smash-attack effect's arms ride every refresh too —
            // the 2013 words follow the mailbox exactly like the
            // growth's own arms do
            smash_attack_events,
            // the kinetic-hit arms ride every refresh too — the byte-2
            // words follow the mailbox exactly like the smash's own
            // arms do
            kinetic_hit_events,
            // the wax trio's arms ride every refresh too — the
            // 3003/3004/3005 words follow the mailbox exactly like the
            // smash's own arms do
            wax_events,
            // the gateway-spawn effect's arms ride every refresh too
            // — the 3000 words follow the mailbox exactly like the
            // wax's own arms do
            gateway_spawn_events,
            // the ender-dragon growl effect's arms ride every refresh
            // too — the 3001 words follow the mailbox exactly like the
            // gateway's own arms do
            dragon_growl_events,
            // the electric-spark effect's arms ride every refresh too
            // — the 3002 words follow the mailbox exactly like the
            // gateway's own arms do
            electric_spark_events,
            // the sculk-charge effect's arms ride every refresh too
            // — the 3006 words follow the mailbox exactly like the
            // spark's own arms do
            sculk_charge_events,
            // the sculk-shriek effect's arms ride every refresh too
            // — the 3007 words follow the mailbox exactly like the
            // charge's own arms do
            sculk_shriek_events,
            // the brush-complete effect's arms ride every refresh too
            // — the 3008 words follow the mailbox exactly like the
            // shriek's own arms do
            brush_complete_events,
            // the egg-crack effect's arms ride every refresh too —
            // the 3009 words follow the mailbox exactly like the
            // brush's own arms do
            egg_crack_events,
            // the trial-spawner detect-player's arms ride every
            // refresh too — the 3013 words follow the mailbox exactly
            // like the egg's own arms do
            trial_detect_events,
            // the trial-spawner spawn's arms ride every refresh too
            // — the 3011 words follow the mailbox exactly like the
            // egg's own arms do
            trial_spawn_events,
            // the trial-spawner eject's arms ride every refresh too
            // — the 3014/3017 words follow the mailbox exactly like
            // the egg's own arms do
            trial_eject_events,
            // the vault family's arms ride every refresh too — the
            // 3015/3016 words follow the mailbox exactly like the
            // eject's own arms do
            vault_events,
            // the ominous-activate's arms ride every refresh too —
            // the 3020 words follow the mailbox exactly like the
            // vault's own arms do
            trial_ominous_events,
            // the cobweb-spawn's arms ride every refresh too — the
            // 3018 words follow the mailbox exactly like the
            // ominous's own arms do
            cobweb_events,
            // the dragon-fireball splash's arms ride every refresh too
            // — the 2006 words follow the mailbox exactly like the
            // growth's own arms do
            dragon_fireball_splash_events,
            // the water-evaporating effect's arms ride every refresh
            // too — the 2009 words follow the mailbox exactly like the
            // dragon's own arms do
            water_evaporating_events,
            // the composter-fill arms ride every refresh too — the
            // 1500 words follow the mailbox exactly like the water's
            // own arms do
            composter_fill_events,
            // the pitched-smoke band's arms ride every refresh too —
            // the 1501/1502 words follow the mailbox exactly like the
            // water's own arms do
            smoke_voice_events,
            // the end-portal-frame fill's arms ride every refresh too
            // — the 1503 words follow the mailbox exactly like the
            // water's own arms do
            end_portal_frame_fill_events,
            // the dripstone-drip's arms ride every refresh too — the
            // 1504 words follow the mailbox exactly like the water's
            // own arms do
            dripstone_drip_events,
            // the dragon block-break effect's arms ride every refresh
            // too — the 2008 words follow the mailbox exactly like the
            // water's own arms do
            dragon_block_break_events,
            // the eye-of-ender shatter's arms ride every refresh too —
            // the 2003 words follow the mailbox exactly like the
            // water's own arms do
            eye_of_ender_shatter_events,
            // the dispenser-dispense voice's arms ride every refresh
            // too — the 1000 words follow the mailbox exactly like the
            // dragon's own arms do
            dispenser_dispense_events,
            // the dispenser band's pitched pair's arms ride every
            // refresh too — the 1001/1002 words follow the mailbox
            // exactly like the dragon's own arms do
            dispenser_fail_launch_events,
            // the firework-shoot's arms ride every refresh too — the
            // 1004 words follow the mailbox exactly like the
            // dispenser's own arms do
            firework_shoot_events,
            // the fire-extinguish voice's arms ride every refresh too
            // — the 1009 words follow the mailbox exactly like the
            // firework's own arms do
            fire_extinguish_events,
            // the jukebox pair's arms ride every refresh too — the
            // 1010/1011 words follow the mailbox exactly like the
            // dispenser's own arms do
            jukebox_events,
            // the fixed-voice shelf's arms ride every refresh too —
            // the 1033/1034/1035/1049/1050 words follow the mailbox
            // exactly like the dispenser's own arms do
            fixed_voice_events,
            // the hostile-voice shelf's arms ride every refresh too —
            // the 1019/1020/1021/1022 words follow the mailbox exactly
            // like the fixed voices' own arms do
            hostile_voice_events,
            // the one-draw pitch shelf's arms ride every refresh too —
            // the anvil/drip words follow the mailbox exactly like the
            // hostile voices' own arms do
            pitch_draw_voice_events,
            // the neutral-voice shelf's arms ride every refresh too —
            // the bat's word follows the mailbox exactly like the
            // gentle voices' own arms do
            neutral_voice_events,
            // the wind-charge-shoot lane's arms ride every refresh too
            // — the 1051 word follows the mailbox exactly like the
            // firework's own arm does
            wind_charge_shoot_events,
            // the portal-travel lane's arms ride every refresh too —
            // the 1032 word follows the mailbox exactly like the
            // wind-charge's own arm does
            portal_travel_events,
            // the block-break effect's arms ride every refresh too —
            // the 2001 words follow the mailbox exactly like the
            // growth's own arms do
            break_events,
            // the shoot-smoke effect's arms ride every refresh too —
            // the 2000 words follow the mailbox exactly like the
            // break's own arms do
            shoot_smoke_events,
            // the white-smoke effect's arms ride every refresh too —
            // the 2010 words follow the mailbox exactly like the
            // smoke's own arms do
            white_smoke_events,
            // the firework-explosion's arms ride every refresh too —
            // the byte-17 words follow the mailbox exactly like the
            // white-smoke's own arms do
            firework_explode_events,
            // the thrown-shatter's arms ride every refresh too — the
            // byte-3 words follow the mailbox exactly like the
            // firework's own arms do
            thrown_shatter_events,
            // the splash-potion effect's arms ride every refresh too —
            // the 2002/2007 words follow the mailbox exactly like the
            // smoke's own arms do
            splash_events,
            // the mob-spawn cloud's arms ride every refresh too — the
            // 2004 words follow the mailbox exactly like the splash's
            // own arms do
            mob_spawn_events,
        }
    }
}

/// The per-cell VARIANT byte the palette kind alone cannot carry: the
/// STATE's properties, decoded through the generated per-state table
/// (`props_of`, the 14th audit — `mc2rs-gen block-ids` / the
/// `dump-block-states` arc). Currently leaf_litter only: `facing`
/// (north=0, east=1, south=2, west=3 — the blockstate's y-rotation
/// order) x `segment_amount` (1..=4) packs into
/// `1 + facing + (segment_amount - 1) * 4` (1..=16). Every other block —
/// and any props string that fails to parse — yields 0: the mesher's
/// no-opinion full-footprint look.
pub fn leaf_litter_variant(id: u32) -> u8 {
    if mc_registry::generated::block_ids::block_name_of(id) != Some("minecraft:leaf_litter") {
        return 0;
    }
    let Some(props) = mc_registry::generated::block_ids::props_of(id) else {
        return 0;
    };
    let mut facing = 0u8;
    let mut segment = 1u8;
    for pair in props.split(',') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        match k {
            "facing" => {
                facing = match v {
                    "north" => 0,
                    "east" => 1,
                    "south" => 2,
                    "west" => 3,
                    _ => return 0,
                };
            }
            "segment_amount" => {
                segment = match v {
                    "1" => 1,
                    "2" => 2,
                    "3" => 3,
                    "4" => 4,
                    _ => return 0,
                };
            }
            _ => {}
        }
    }
    1 + facing + (segment - 1) * 4
}

/// THE BUBBLE COLUMN'S OWN DRAG BIT (the state property the generated
/// per-state table keeps — the same decode law [`leaf_litter_variant`]
/// speaks): the bubble_column's one property `drag` (the serialized
/// word the DRAG_DOWN BooleanProperty carries) — `drag=true` the
/// whirlpool's 1, `drag=false` the upward's 2, every other block (and
/// any props string that fails to parse) the 0 no-opinion keeps. The
/// two real states the table holds: 15294 (`drag=true`) and 15295
/// (`drag=false`) — the column's whole state pair.
pub fn bubble_column_variant(id: u32) -> u8 {
    if mc_registry::generated::block_ids::block_name_of(id) != Some("minecraft:bubble_column") {
        return 0;
    }
    match mc_registry::generated::block_ids::props_of(id) {
        Some("drag=true") => 1,
        Some("drag=false") => 2,
        _ => 0,
    }
}

/// THE FURNACE'S OWN FACING BYTE (the state property the generated
/// per-state table keeps — the same decode law [`leaf_litter_variant`]
/// speaks): the furnace's one orientable property `facing` (the
/// blockstate's y-rotation order north=0, east=1, south=2, west=3 —
/// the SAME 1..=16 encoding [`leaf_litter_variant`] keeps, facing
/// alone packs 1..=4), every other block — and any props string that
/// fails to parse — the 0 no-opinion keeps: the mesher's north-facing
/// default (the blockstate's own y=0 row the kind resolution banks).
/// The LIT bit the mapper's kind split reads (furnace vs furnace_lit),
/// never the byte — the two vocabularies the id gate keeps apart.
pub fn furnace_variant(id: u32) -> u8 {
    orientable_facing_byte(id, "minecraft:furnace")
}

/// THE ORIENTABLE TRIO'S OWN FACING BYTE (the dev-26 round — the SAME
/// decode law the furnace's fn speaks, the ABSTRACT shared walk the
/// AbstractFurnaceBlock base class carries: the blast furnace and the
/// smoker the same facing property the same y-rotation order wears —
/// the blast_furnace.json / smoker.json y=90/180/270 rows the
/// furnace's own law keep). The gate the caller's block name answers
/// (`minecraft:furnace` / `minecraft:blast_furnace` /
/// `minecraft:smoker`), the props parse the same split keeps.
pub fn orientable_facing_byte(id: u32, block_name: &str) -> u8 {
    if mc_registry::generated::block_ids::block_name_of(id) != Some(block_name) {
        return 0;
    }
    let Some(props) = mc_registry::generated::block_ids::props_of(id) else {
        return 0;
    };
    for pair in props.split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "facing" {
                return match v {
                    "north" => 1,
                    "east" => 2,
                    "south" => 3,
                    "west" => 4,
                    _ => 0,
                };
            }
        }
    }
    0
}

/// THE BLAST FURNACE'S OWN FACING BYTE (the same walk, the blast
/// furnace's own name the gate answers).
pub fn blast_furnace_variant(id: u32) -> u8 {
    orientable_facing_byte(id, "minecraft:blast_furnace")
}

/// THE SMOKER'S OWN FACING BYTE (the same walk, the smoker's own name
/// the gate answers).
pub fn smoker_variant(id: u32) -> u8 {
    orientable_facing_byte(id, "minecraft:smoker")
}

/// THE TRIO'S OWN DISPATCH (the materialize walk's own arm — the
/// orientable family the three fns answer, the first non-zero byte
/// the world's variant layer stamps; every other block the 0
/// no-opinion keeps).
pub fn orientable_variant(id: u32) -> u8 {
    let v = furnace_variant(id);
    if v != 0 {
        return v;
    }
    let v = blast_furnace_variant(id);
    if v != 0 {
        return v;
    }
    smoker_variant(id)
}

/// The column's own variant at a world cell — the TWO vocabularies the
/// grid holds: the offline terrain's REAL ids the props decode names
/// (the 15294/15295 walk above — 1 = the whirlpool, 2 = the upward),
/// the materialized network world's WATER cells the variants layer
/// stamps (the materialize walk's 1/2 bytes beside leaf_litter's).
/// `0` = no column (the plain water, the rest of the world — the read
/// consumes no random draws). The inside-blocks walk (the body's own
/// drag) and the animateTick answer both speak through it.
pub fn column_variant_at(world: &crate::world::World, x: i32, y: i32, z: i32, cell: u16) -> u8 {
    let v = bubble_column_variant(cell as u32);
    if v != 0 {
        return v;
    }
    if cell == crate::world::WATER {
        let wv = world.variant(x, y, z);
        if wv == 1 || wv == 2 {
            return wv;
        }
    }
    0
}

/// The REAL id mapper, GENERATED from the official jar's bootstrapped
/// runtime registry (`mc2rs-gen dump-block-states` -> the block_ids
/// table): a global state id resolves to its block NAME, and the runtime
/// palette carries the block when we render it. The palette covers the
/// survival classics plus the generated members (stone variants, deepslate,
/// ores, netherrack); ids the palette has no member for (glass, wool,
/// slabs, ...) map to AIR — the truthful holes — until the palette itself
/// grows generated members. Nothing here is remembered: the table is
/// regenerated from the jar.
pub fn runtime_mapper(id: u32) -> u16 {
    match mc_registry::generated::block_ids::block_name_of(id) {
        Some("minecraft:stone") => STONE,
        Some("minecraft:dirt") => DIRT,
        Some("minecraft:grass_block") => GRASS,
        Some("minecraft:oak_log") => LOG,
        Some("minecraft:oak_leaves") => LEAVES,
        Some("minecraft:water") => WATER,
        // the WATER tag's own family (the column's fluid state IS water —
        // the getFluidState the block keeps): the single water word covers
        // it, the mesher's liquid lane the look renders, and the DRAG bit
        // the variant byte carries (see [`bubble_column_variant`]) — the
        // voice lanes the box scan reads it through
        Some("minecraft:bubble_column") => WATER,
        Some("minecraft:sand") => SAND,
        Some("minecraft:granite") => GRANITE,
        Some("minecraft:diorite") => DIORITE,
        Some("minecraft:andesite") => ANDESITE,
        Some("minecraft:deepslate") => DEEPSLATE,
        Some("minecraft:cobbled_deepslate") => COBBLED_DEEPSLATE,
        Some("minecraft:gravel") => GRAVEL,
        Some("minecraft:bedrock") => BEDROCK,
        Some("minecraft:coal_ore") => COAL_ORE,
        Some("minecraft:copper_ore") => COPPER_ORE,
        Some("minecraft:iron_ore") => IRON_ORE,
        Some("minecraft:gold_ore") => GOLD_ORE,
        Some("minecraft:redstone_ore") => REDSTONE_ORE,
        Some("minecraft:lapis_ore") => LAPIS_ORE,
        Some("minecraft:diamond_ore") => DIAMOND_ORE,
        Some("minecraft:emerald_ore") => EMERALD_ORE,
        Some("minecraft:netherrack") => NETHERRACK,
        Some("minecraft:pale_oak_leaves") => PALE_LEAVES,
        // the thirteenth-audit kind: ALL 16 leaf_litter states (facing x
        // segment_amount, ids 30339..=30355 in the generated table) ride
        // ONE kind — the full-footprint flat ground cover. Per-segment
        // coverage (quarter/half-strip/full quads from the multipart
        // blockstate) needs state-property extraction: documented
        // follow-up.
        Some("minecraft:leaf_litter") => LEAF_LITTER,
        // THE TORCH'S OWN ARM (the dev-32 round — the wire world's own
        // torch the server's block updates place, the generated
        // block_ids row the state id resolves): the stick the
        // server's own light data lights (the chunk light sections
        // the LightGrid block layer carries), the offline
        // prediction's kind the same palette id keeps
        Some("minecraft:torch") => TORCH,
        // THE FIRE KINDS' OWN ARMS (the autopush-515 round — the wire
        // world's own flames the server's block updates place, the
        // generated block_ids rows the state ids resolve): the cells
        // the body's entityInside walk brands (the box scan the
        // touches_fire/touches_soul_fire pair speaks), the light the
        // emission table answers (the 15/10 the clinit's own lambdas
        // bank), the collision the Empty row keeps
        Some("minecraft:fire") => FIRE,
        Some("minecraft:soul_fire") => SOUL_FIRE,
        // THE FURNACE'S OWN ARMS (the autopush-601 round — the wire
        // world's own furnaces the server's chunks stream, the
        // generated block_ids rows the state ids resolve): the LIT bit
        // the state's own property the kind split reads (the burning
        // furnace the FURNACE_LIT kind the smelt lane's own product
        // wears, the emission's 13 the light.rs row banks), the FACING
        // property the variant byte carries (see [`furnace_variant`]),
        // the full-cube collision the default arm keeps
        Some("minecraft:furnace") => {
            let lit = mc_registry::generated::block_ids::props_of(id)
                .is_some_and(|p| p.split(',').any(|kv| kv == "lit=true"));
            if lit {
                FURNACE_LIT
            } else {
                FURNACE
            }
        }
        // THE BLAST FURNACE / SMOKER'S OWN ARMS (the dev-26 round —
        // the same lit-bit kind split the furnace's own arm speaks,
        // the LIT kinds the burning state's own products wear, the
        // emission-13 rows light.rs banks, the FACING property the
        // variant bytes carry [see orientable_variant], the full-cube
        // collision the default arm keeps)
        Some("minecraft:blast_furnace") => {
            let lit = mc_registry::generated::block_ids::props_of(id)
                .is_some_and(|p| p.split(',').any(|kv| kv == "lit=true"));
            if lit {
                BLAST_FURNACE_LIT
            } else {
                BLAST_FURNACE
            }
        }
        Some("minecraft:smoker") => {
            let lit = mc_registry::generated::block_ids::props_of(id)
                .is_some_and(|p| p.split(',').any(|kv| kv == "lit=true"));
            if lit {
                SMOKER_LIT
            } else {
                SMOKER
            }
        }
        // THE PORTAL'S OWN ARM (the autopush-605 round — the wire
        // world's own gates the server's chunks stream, the generated
        // block_ids row the state ids resolve [7017..=7019, the axis
        // property's two states the range keeps]): the ONE kind the
        // every-state verdict wears (the LIT-style split the kind
        // never speaks — the axis property the blockstate's own
        // vocabulary the NEIGHBOR reads derive, the mesher's
        // x-extending walk the same short-circuit the animate arm
        // speaks, the mapper the property the kind-only palette never
        // stores), the collision the Empty row keeps, the emission-11
        // the light grid paints
        Some("minecraft:nether_portal") => NETHER_PORTAL,
        // THE FRAME'S OWN ARM (the autopush-606 round — the wire
        // world's own obsidian the server's chunks stream, the
        // generated block_ids row the state ids resolve [3369..=3370
        // the two-state range the vanilla's own registration banks]):
        // the ONE kind the every-state verdict wears, the full-cube
        // collision the default arm keeps, the emission the 0 the
        // NO-lightLevel clinit keeps, the dig row (50.0, true) the
        // generated table banks
        Some("minecraft:obsidian") => OBSIDIAN,
        // THE STALK'S OWN ARM (the autopush-608 round — the wire
        // world's own bamboo the server's chunks stream, the generated
        // block_ids row the state ids resolve [15279..=15290, the
        // age x leaves x stage twelve-state range the vanilla's own
        // registration banks]): the ONE kind the every-state verdict
        // wears (the AGE/LEAVES/STAGE properties the kind-only
        // vocabulary never stores — the default state's thin stalk the
        // mesher's lane renders), the InsetColumn(16, 6) the
        // SHAPE_COLLISION column(3.0) the collision's row keeps, the
        // emission the 0 the NO-lightLevel clinit keeps
        Some("minecraft:bamboo") => BAMBOO,
        // THE SAPLING'S OWN ARM (the autopush-608 round — the wire
        // world's own sapling the server's chunks stream, the
        // generated block_ids row the state ids resolve [15278..=15278,
        // the single-state range the item-less block's own registration
        // banks]): the ONE kind the every-state verdict wears, the
        // collision the Empty row the noCollision() pc 23110 keeps,
        // the cross the tinted_cross parent the generic walk resolves
        Some("minecraft:bamboo_sapling") => BAMBOO_SAPLING,
        _ => AIR, // air and every block the palette doesn't render yet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{DIRT, NAME_OF, PALE_LEAVES, STONE};
    use crate::world_model::WorldModel;
    use mc_protocol::play::clientbound;
    use mc_registry::generated::atlas;
    use mc_protocol::{
        BiomeEffects, BiomeEntry, ChunkColumn, ChunkLight, GrassColorModifier, PlayEvent,
        RegistryData, SpawnInfo, WorldInfo,
        varint::write_varint,
    };

    /// One synced biome element under the mock tables (the real
    /// NETWORK_CODEC shape, plains' climate — the name is what the
    /// assertions resolve).
    fn biome_entry(name: &str) -> BiomeEntry {
        BiomeEntry {
            name: name.into(),
            has_precipitation: true,
            temperature: 0.8,
            temperature_modifier: None,
            downfall: 0.4,
            effects: BiomeEffects {
                water_color: 4_159_204,
                grass_color: None,
                foliage_color: None,
                dry_foliage_color: None,
                grass_color_modifier: GrassColorModifier::None,
            },
        }
    }

    /// One section whose block states ride the DIRECT palette (15 bits:
    /// the entries ARE the global state ids — vanilla's own encoding for
    /// big palettes). leaf_litter north, segment_amount 1 — the real
    /// state 30339, the 14th audit's decode input — at (2,3,4).
    fn leaf_litter_section() -> mc_protocol::ChunkSection {
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;
        let mut entries = vec![0u32; 4096];
        entries[idx(2, 3, 4)] = 30339;
        let mut s = Vec::new();
        s.extend_from_slice(&1i16.to_be_bytes());
        s.push(15); // direct: global ids, no palette
        s.extend_from_slice(&mc_protocol::pack_entries(&entries, 15));
        s.push(0); // biomes: single valued
        write_varint(&mut s, 1);
        parse_one_section(s)
    }

    /// One section whose block states ride the DIRECT palette (15 bits:
    /// the entries ARE the global state ids — vanilla's own encoding for
    /// big palettes). The bubble_column pair — the whirlpool's 15294
    /// (`drag=true`) at (2,3,4), the upward's 15295 (`drag=false`) at
    /// (5,7,6) — the drag bit's own decode input.
    fn bubble_column_section() -> mc_protocol::ChunkSection {
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;
        let mut entries = vec![0u32; 4096];
        entries[idx(2, 3, 4)] = 15294;
        entries[idx(5, 7, 6)] = 15295;
        let mut s = Vec::new();
        s.extend_from_slice(&2i16.to_be_bytes());
        s.push(15); // direct: global ids, no palette
        s.extend_from_slice(&mc_protocol::pack_entries(&entries, 15));
        s.push(0); // biomes: single valued
        write_varint(&mut s, 1);
        parse_one_section(s)
    }

    /// One section whose block states ride the DIRECT palette (15 bits:
    /// the entries ARE the global state ids — vanilla's own encoding for
    /// big palettes). The furnace's own pair: the default state 5328
    /// (north, lit=false) at (2,3,4), the lit east state 5333 at (5,7,6)
    /// — the facing byte's and the lit bit's own decode input.
    fn furnace_section() -> mc_protocol::ChunkSection {
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;
        let mut entries = vec![0u32; 4096];
        entries[idx(2, 3, 4)] = 5328;
        entries[idx(5, 7, 6)] = 5333;
        let mut s = Vec::new();
        s.extend_from_slice(&2i16.to_be_bytes());
        s.push(15); // direct: global ids, no palette
        s.extend_from_slice(&mc_protocol::pack_entries(&entries, 15));
        s.push(0); // biomes: single valued
        write_varint(&mut s, 1);
        parse_one_section(s)
    }

    /// Decode a section buffer through the REAL parser (the same wire
    /// shape the world_model tests use): stone at (0,0,0), dirt at (3,1,2).
    fn stone_dirt_section() -> mc_protocol::ChunkSection {
        let palette = [0u32, 1, 10]; // air, stone, dirt — EXAMPLE ids
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;
        let mut entries = vec![0u32; 4096];
        entries[idx(0, 0, 0)] = 1;
        entries[idx(3, 1, 2)] = 2;
        let mut s = Vec::new();
        s.extend_from_slice(&2i16.to_be_bytes());
        s.push(5); // bits per entry -> indirect palette
        write_varint(&mut s, palette.len() as i32);
        for id in palette {
            write_varint(&mut s, id as i32);
        }
        s.extend_from_slice(&mc_protocol::pack_entries(&entries, 5));
        s.push(0); // biomes: single valued
        write_varint(&mut s, 1);
        parse_one_section(s)
    }

    /// One all-air section through the REAL parser (single-valued air,
    /// the exact shape the world_model tests package).
    fn air_section() -> mc_protocol::ChunkSection {
        let mut s = Vec::new();
        s.extend_from_slice(&0i16.to_be_bytes());
        s.push(0); // bits per entry: single valued
        write_varint(&mut s, 0); // the single value: air
        s.push(0); // biomes: single valued
        write_varint(&mut s, 187);
        parse_one_section(s)
    }

    /// One all-air section whose biomes ride a 2-bit indirect palette
    /// (the vanilla 4×4×4 cell array — 64 entries of PALETTE INDICES),
    /// through the REAL parser like every other test section here.
    fn biome_cells_section(palette: &[u32], cells: &[u32; 64]) -> mc_protocol::ChunkSection {
        let mut s = Vec::new();
        s.extend_from_slice(&0i16.to_be_bytes()); // block count 0
        s.push(0); // blocks: single valued
        write_varint(&mut s, 0); // air
        s.push(2); // biomes: bits 2 -> indirect
        write_varint(&mut s, palette.len() as i32);
        for id in palette {
            write_varint(&mut s, *id as i32);
        }
        s.extend_from_slice(&mc_protocol::pack_entries(cells, 2));
        parse_one_section(s)
    }

    /// Package one section buffer into a one-section chunk packet and
    /// parse it, so tests run against the actual wire shape.
    fn parse_one_section(buffer: Vec<u8>) -> mc_protocol::ChunkSection {
        let mut p = Vec::new();
        write_varint(&mut p, clientbound::CHUNK_DATA);
        p.extend_from_slice(&0i32.to_be_bytes());
        p.extend_from_slice(&0i32.to_be_bytes());
        p.push(0x0A);
        p.push(0x00); // empty heightmaps compound
        write_varint(&mut p, buffer.len() as i32);
        p.extend_from_slice(&buffer);
        write_varint(&mut p, 0); // no block entities
        p.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // light masks
        let col = mc_protocol::play::parse_chunk_data(&p).expect("chunk parses");
        col.sections.into_iter().next().expect("one section")
    }

    /// The example mapper: the ids the test columns carry, to the runtime
    /// palette. Unknown ids map to AIR — the caller's explicit choice.
    fn example_mapper(id: u32) -> u16 {
        match id {
            1 => STONE,
            10 => DIRT,
            _ => AIR,
        }
    }

    #[test]
    fn materialize_carries_the_models_light() {
        use mc_protocol::LightData;
        let mut m = WorldModel::new();
        // one section, column-local y 0..16; the sky light layer for that
        // section (light bit 1 = section sy 0 + 1) is all 0xFF -> sky 15
        // everywhere in it; NO block layer at all (the honest unknown)
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight {
                sky: vec![None, Some(LightData::Data(vec![0xFF; 2048])), None],
                block: vec![None, None, None],
            },
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        let light = world.light.as_ref().expect("the view carries a light layer");
        // inside the section: the model's sky 15 landed; the block layer
        // stays unknown — the mesher's partial-layer rule consumes exactly
        // the sky opinion
        let (sky, block) = light.cell(1, 0, 5, 0);
        assert_eq!(sky, Some(15), "the section's sky light landed in the grid");
        assert_eq!(block, None, "no block layer was ever sent");
        // the stone cell itself (y 0) is also lit sky-15 (light fills air AND blocks)
        let (sky, _) = light.cell(1, 0, 0, 0);
        assert_eq!(sky, Some(15));
        // above the column's extent: the honest unknown — never a guess
        let (sky, block) = light.cell(1, 0, 20, 0);
        assert_eq!(sky, None, "outside the column: unknown, not zero");
        assert_eq!(block, None);
        // below: unknown too
        let (sky, _) = light.cell(1, 0, -1, 0);
        assert_eq!(sky, None);
        // and a cell in an UNSENT window column: unknown (the grid's fresh state)
        let (sky, _) = light.cell(1, 20, 5, 20);
        assert_eq!(sky, None, "unsent column: unknown");
    }

    /// THE EQUIPMENT WORD THE PROJECTION CARRIES (the Set Equipment
    /// store's MAINHAND the render's own chain reads): the armed
    /// zombie the wire mob the word rides (the registry walk the bare
    /// name speaks — the same word the offline spawn roll carries),
    /// the never-spoken slot the honest None keeps, the empty-stack
    /// drop the word the None speaks again.
    #[test]
    fn the_projection_carries_the_equipment_word() {
        use mc_protocol::play::{EntityEquipment, EntitySpawn, EquipmentEntry, EquipmentSlot, ItemStack};
        let mut m = WorldModel::new();
        // the synced registry: type id 0 = pig, id 1 = zombie
        m.registry.entity_types = vec![
            "minecraft:pig".to_string(),
            "minecraft:zombie".to_string(),
        ];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 1,
            type_id: 1,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 5.0,
            y_rot: 90.0,
            y_head_rot: 60.0,
            data: 0,
        }));
        let mut view = LiveView { model: m, side: 1 };
        // the never-spoken slot: the honest unarmed (the silence the
        // vanilla client's own empty MAINHAND keeps)
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.held_weapon, None, "the silence never arms");
        // the packet arms the mainhand — the NEXT refresh the word
        // rides (the store is STATE, the merge the model's own walk
        // keeps, the projection the read speaks)
        let sword_id = mc_registry::item_id_by_name("iron_sword").expect("the registry names");
        view.model.apply(PlayEvent::EntityEquipped(EntityEquipment {
            entity_id: 7,
            slots: vec![EquipmentEntry {
                slot: EquipmentSlot::Mainhand,
                stack: ItemStack {
                    count: 1,
                    item_id: sword_id,
                    patch: Default::default(),
                },
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(
            z.held_weapon,
            Some("iron_sword"),
            "the armed spawn the word rides"
        );
        // the offhand the store's slot 1: the never-spoken slot the
        // honest empty keeps, the packet the LEFT hand's word rides
        assert_eq!(z.held_offhand, None, "the silence never arms the left");
        let shield_id = mc_registry::item_id_by_name("shield").expect("the registry names");
        view.model.apply(PlayEvent::EntityEquipped(EntityEquipment {
            entity_id: 7,
            slots: vec![EquipmentEntry {
                slot: EquipmentSlot::Offhand,
                stack: ItemStack {
                    count: 1,
                    item_id: shield_id,
                    patch: Default::default(),
                },
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(
            z.held_weapon,
            Some("iron_sword"),
            "the offhand packet the other slot never touches"
        );
        assert_eq!(
            z.held_offhand,
            Some("shield"),
            "the left hand the slot-1 word rides"
        );
        // the empty stack the slot clears — the word the None speaks
        view.model.apply(PlayEvent::EntityEquipped(EntityEquipment {
            entity_id: 7,
            slots: vec![EquipmentEntry {
                slot: EquipmentSlot::Mainhand,
                stack: ItemStack {
                    count: 0,
                    item_id: 0,
                    patch: Default::default(),
                },
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.held_weapon, None, "the drop the empty stack speaks");
        assert_eq!(
            z.held_offhand,
            Some("shield"),
            "the other slot the mainhand's own clear never touches"
        );
        // THE ARMOR ROWS the projection carries (the store's
        // FEET/LEGS/CHEST/HEAD ordinals 2..5 — the never-spoken rows
        // the honest bare keeps, the packet the rows IN THE STORE'S
        // OWN WALK ORDER ride: FEET row 0, LEGS row 1, CHEST row 2,
        // HEAD row 3)
        assert_eq!(z.armor, [None; 4], "the silence the bare keeps");
        let helmet_id = mc_registry::item_id_by_name("iron_helmet").expect("the registry names");
        let boots_id = mc_registry::item_id_by_name("diamond_boots").expect("the registry names");
        view.model.apply(PlayEvent::EntityEquipped(EntityEquipment {
            entity_id: 7,
            slots: vec![
                EquipmentEntry {
                    slot: EquipmentSlot::Head,
                    stack: ItemStack { count: 1, item_id: helmet_id, patch: Default::default() },
                },
                EquipmentEntry {
                    slot: EquipmentSlot::Feet,
                    stack: ItemStack { count: 1, item_id: boots_id, patch: Default::default() },
                },
            ],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(
            z.armor,
            [Some("diamond_boots"), None, None, Some("iron_helmet")],
            "the armor rows the store's own walk order ride"
        );
        // the hands' words the armor packet never touches (the slots
        // the merges split)
        assert_eq!(
            z.held_offhand,
            Some("shield"),
            "the armor packet the hands never touches"
        );
        // the armor row's own clear: the other rows ride
        view.model.apply(PlayEvent::EntityEquipped(EntityEquipment {
            entity_id: 7,
            slots: vec![EquipmentEntry {
                slot: EquipmentSlot::Head,
                stack: ItemStack { count: 0, item_id: 0, patch: Default::default() },
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(
            z.armor,
            [Some("diamond_boots"), None, None, None],
            "the drop the own row clears"
        );
    }

    /// THE PERMISSION WORD THE PROJECTION CARRIES (the model's banked
    /// entity-event 24..28 level the refresh ships): the pre-echo
    /// window the honest None keeps, the packet the word rides, the
    /// deop the newest word replaces, the idempotent hold the same
    /// word re-ships.
    #[test]
    fn the_projection_carries_the_permission_word() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::WorldInfo(WorldInfo {
            entity_id: 17,
            hardcore: false,
            dimensions: vec!["minecraft:overworld".to_string()],
            view_distance: 8,
            simulation_distance: 8,
            portal_cooldown: 300,
            current_dimension: "minecraft:overworld".to_string(),
        }));
        let mut view = LiveView { model: m, side: 1 };
        // THE PRE-ECHO WINDOW: the wire never spoke — the None the
        // fresh join's own word keeps
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.permission_word, None, "the silence the None keeps");
        // THE OP TURN: the byte-26 the GAMEMASTER word rides (the
        // creative gate's own level-2 answer)
        view.model.apply(PlayEvent::EntityEvent(
            mc_protocol::play::EntityEventPacket {
                entity_id: 17,
                event: 26,
            },
        ));
        let upd = view.refresh(example_mapper);
        assert_eq!(
            upd.permission_word,
            Some(2),
            "the op turn the level-2 word rides"
        );
        // THE DEOP TURN: the byte-24 the newest word replaces (the
        // /deop the same lane answers)
        view.model.apply(PlayEvent::EntityEvent(
            mc_protocol::play::EntityEventPacket {
                entity_id: 17,
                event: 24,
            },
        ));
        let upd = view.refresh(example_mapper);
        assert_eq!(
            upd.permission_word,
            Some(0),
            "the deop turn the level-0 word replaces"
        );
        // THE HOLD: the unchanged bank the same word re-ships (the
        // state the refresh carries, the idempotent installer re-bank
        // the App's own law folds)
        let upd = view.refresh(example_mapper);
        assert_eq!(
            upd.permission_word,
            Some(0),
            "the hold the same word re-ships"
        );
    }

    /// The mob projection: the Add Entity store's zombies, pigs, cows
    /// AND sheep ride the refresh (the synced entity-type registry
    /// names the id), the unknown types stay honest data, the pose
    /// verbatim (the server's own authority the lerpTo law will walk).
    #[test]
    fn refresh_projects_the_wire_zombies() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        // the synced registry: type id 0 = pig, id 1 = zombie, id 2 = cow, id 3 = sheep
        m.registry.entity_types = vec![
            "minecraft:pig".to_string(),
            "minecraft:zombie".to_string(),
            "minecraft:cow".to_string(),
            "minecraft:sheep".to_string(),
        ];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 1,
            type_id: 1,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 5.0,
            y_rot: 90.0,
            y_head_rot: 60.0,
            data: 0,
        }));
        // a pig: the SECOND drawn body (the quadruped mesh the kind's
        // own branch speaks — the registry name rides the projection)
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 8,
            uuid: 2,
            type_id: 0,
            x: 30.0,
            y: 64.0,
            z: 32.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        let mut view = LiveView {
            model: m,
            side: 1,
        };
        // a cow: the THIRD drawn body (the bovine mesh the kind's own
        // branch speaks — the registry name rides the projection)
        view.model.apply(PlayEvent::Spawn(EntitySpawn {
            id: 9,
            uuid: 3,
            type_id: 2,
            x: 50.0,
            y: 64.0,
            z: 52.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 180.0,
            y_head_rot: 180.0,
            data: 0,
        }));
        // a sheep: the FOURTH drawn body (the ovine mesh + the eat
        // fold the kind's own branch speaks — the registry name rides
        // the projection)
        view.model.apply(PlayEvent::Spawn(EntitySpawn {
            id: 10,
            uuid: 4,
            type_id: 3,
            x: 70.0,
            y: 64.0,
            z: 72.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 270.0,
            y_head_rot: 270.0,
            data: 0,
        }));
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.mobs.len(), 4, "the zombie AND the pig AND the cow AND the sheep render v2");
        // THE ID KEYS THE LOOKUP (the entities' walk order is the
        // store's own — the id names the body, never the position)
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.type_name, "minecraft:zombie");
        assert_eq!((z.x, z.y, z.z), (10.0, 64.0, 12.0));
        assert_eq!((z.yaw, z.pitch, z.head_yaw), (90.0, 5.0, 60.0));
        assert_eq!(z.health, None, "no accessor spoken: the honest no-opinion");
        // the pig's own word rides the SAME projection (the type name
        // verbatim, the pose the server's own)
        let p = upd.mobs.iter().find(|m| m.id == 8).unwrap();
        assert_eq!(p.type_name, "minecraft:pig");
        assert_eq!((p.x, p.y, p.z), (30.0, 64.0, 32.0));
        // the cow's own word rides the SAME projection (the type name
        // verbatim, the pose the server's own)
        let c = upd.mobs.iter().find(|m| m.id == 9).unwrap();
        assert_eq!(c.type_name, "minecraft:cow");
        assert_eq!((c.x, c.y, c.z), (50.0, 64.0, 52.0));
        assert_eq!((c.yaw, c.head_yaw), (180.0, 180.0));
        // the sheep's own word rides the SAME projection (the type
        // name verbatim, the pose the server's own)
        let s = upd.mobs.iter().find(|m| m.id == 10).unwrap();
        assert_eq!(s.type_name, "minecraft:sheep");
        assert_eq!((s.x, s.y, s.z), (70.0, 64.0, 72.0));
        assert_eq!((s.yaw, s.head_yaw), (270.0, 270.0));
        // the metadata's own health word (LivingEntity's DATA_HEALTH_ID
        // 9 — the FLOAT accessor the Set Entity Data store keeps; the
        // clinit defineId walk's own order FLAGS 8 then HEALTH 9)
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 9,
                serializer: 3,
                value: mc_protocol::play::EntityDataEntry::Float(6.0),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.health, Some(6.0), "the server's word rides");
        // THE WOOL BYTE'S OWN RIDE (Sheep's DATA_WOOL_ID 18 — the raw
        // byte the projection carries, the SHEEP's own gate the read
        // speaks): the zombie's index-18 traffic is data the wool word
        // never asks for, the sheep's own byte rides verbatim
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 18,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x7F),
            }],
        }));
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 10,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 18,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x1E),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.wool_byte, 0, "the zombie's index-18 traffic the wool never asks for");
        let s = upd.mobs.iter().find(|m| m.id == 10).unwrap();
        assert_eq!(s.wool_byte, 0x1E, "the sheep's own byte rides verbatim");
        // THE CUSTOM NAME'S OWN RIDE (Entity's DATA_CUSTOM_NAME 2 — the
        // OPTIONAL_COMPONENT the store keeps, the plain text the
        // projection extracts): the zombie's accessor-2 traffic is the
        // ENTITY's own word (the name is generic data — checkMagicName
        // is every body's read), the sheep's structured form's `text`
        // key the same extract speaks
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 2,
                serializer: 6,
                value: mc_protocol::play::EntityDataEntry::OptionalComponent(Some(
                    mc_protocol::nbt::Nbt::String("Dinnerbone".into()),
                )),
            }],
        }));
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 10,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 2,
                serializer: 6,
                value: mc_protocol::play::EntityDataEntry::OptionalComponent(Some(
                    mc_protocol::nbt::Nbt::Compound(vec![(
                        "text".into(),
                        mc_protocol::nbt::Nbt::String("jeb_".into()),
                    )]),
                )),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(
            z.custom_name.as_deref(),
            Some("Dinnerbone"),
            "the TAG_String the projection carries verbatim"
        );
        let s = upd.mobs.iter().find(|m| m.id == 10).unwrap();
        assert_eq!(
            s.custom_name.as_deref(),
            Some("jeb_"),
            "the compound's text key the extract speaks"
        );
        // THE UNNAMED'S OWN SILENCE (the accessor never spoken, the
        // None default the projection carries — the pig's word)
        let p = upd.mobs.iter().find(|m| m.id == 8).unwrap();
        assert_eq!(p.custom_name, None, "the silence the unnamed speaks");
        // the absent-optional arm (the flag byte alone — the server
        // unnamed the entity): the None rides
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 2,
                serializer: 6,
                value: mc_protocol::play::EntityDataEntry::OptionalComponent(None),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.custom_name, None, "the empty optional the None speaks");
        // THE NAMEPLATE'S VISIBILITY BIT (the accessor 3's Boolean —
        // Entity.shouldShowName's own first arm the raw walk speaks:
        // `isCustomNameVisible()` IS the gate): the raised bit arms
        // the tag, the absent byte keeps the named body's silence,
        // the false the disarm the byte speaks
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 3,
                serializer: 8,
                value: mc_protocol::play::EntityDataEntry::Bool(true),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert!(z.name_visible, "the raised bit the projection carries");
        let s = upd.mobs.iter().find(|m| m.id == 10).unwrap();
        assert!(
            !s.name_visible,
            "the sheep's absent byte the named silence keeps"
        );
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 3,
                serializer: 8,
                value: mc_protocol::play::EntityDataEntry::Bool(false),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert!(!z.name_visible, "the false the disarm speaks");
        // THE MOBS' OWN FLASH (the Hurt Animation's other arm — the
        // mailbox the foreign ids' packets arm): the zombie's id ships
        // the 10-tick window, the pig's silence stays the honest 0
        view.model.apply(PlayEvent::Hurt(mc_protocol::HurtAnimation {
            entity_id: 7,
            yaw: -20.0,
        }));
        view.model.apply(PlayEvent::Hurt(mc_protocol::HurtAnimation {
            entity_id: 8,
            yaw: 0.0,
        }));
        view.model.apply(PlayEvent::Hurt(mc_protocol::HurtAnimation {
            entity_id: 7,
            yaw: -20.0,
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.hurt_time, 10, "the packet's own window");
        // the pig's own flash rides ITS lane (the hit's own id — the
        // two windows never mix)
        let p = upd.mobs.iter().find(|m| m.id == 8).unwrap();
        assert_eq!(p.hurt_time, 10, "the pig's own hit ships its own window");
        // the drain speaks after the ship (the mailbox's own law —
        // the mob's tick owns the countdown, the stale arm never
        // re-arms the flash the window already spent)
        assert_eq!(view.model.drain_entity_hurts().get(&7), Some(&10));
        assert!(view.model.entity_hurts.is_empty(), "the mailbox spent");
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(z.hurt_time, 0, "the shipped arm never re-arms");
        // THE VOICES' OWN SHIP (the Entity Sound mailbox): the named
        // arm rides the view (the registry name verbatim), the id
        // outside the sound_event table ships UNNAMED and the
        // projection honestly drops it, the drain empties the mailbox
        view.model.registry.sound_events =
            vec!["minecraft:entity.zombie.ambient".to_string()];
        view.model.apply(PlayEvent::EntitySound(mc_protocol::EntitySoundPacket {
            entity_id: 7,
            sound: mc_protocol::ConsumableSound::Registry(0),
            volume: 1.0,
            pitch: 0.85,
            seed: 9,
        }));
        view.model.apply(PlayEvent::EntitySound(mc_protocol::EntitySoundPacket {
            entity_id: 7,
            sound: mc_protocol::ConsumableSound::Registry(17), // outside the table
            volume: 1.0,
            pitch: 1.0,
            seed: 9,
        }));
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.voices.len(), 1, "the unnamed arm is the honest no-voice");
        assert_eq!(upd.voices[0].entity_id, 7);
        assert_eq!(upd.voices[0].name, "minecraft:entity.zombie.ambient");
        assert_eq!(upd.voices[0].volume, 1.0);
        assert_eq!(upd.voices[0].pitch, 0.85);
        view.model.drain_entity_sounds();
        let upd = view.refresh(example_mapper);
        assert!(upd.voices.is_empty(), "the shipped voice never re-ships");
    }

    /// THE SOUND VARIANTS' OWN WORDS the wire slots carry (the
    /// *_SOUND_VARIANT holders the sound slots resolve through the
    /// synced tables — the kind gates the visual variants' words keep,
    /// the never-spoken slots the honest classic the voice lanes wear).
    #[test]
    fn the_sound_variant_words_the_wire_slots_speak() {
        use mc_protocol::play::{EntitySpawn, SetEntityDataEntry};
        let mut m = WorldModel::new();
        m.registry.entity_types = vec![
            "minecraft:pig".to_string(),
            "minecraft:zombie".to_string(),
            "minecraft:chicken".to_string(),
            "minecraft:cow".to_string(),
        ];
        m.registry.pig_sound_variants = vec!["minecraft:classic".to_string(), "minecraft:big".to_string()];
        m.registry.chicken_sound_variants = vec!["minecraft:classic".to_string(), "minecraft:picky".to_string()];
        m.registry.cow_sound_variants = vec!["minecraft:classic".to_string(), "minecraft:moody".to_string()];
        for (id, uuid, type_id, z) in [
            (7, 1u128, 1i32, 12.0),  // the zombie — the gate refuses
            (11, 3u128, 2i32, 32.0), // the chicken — the slot-19 word
            (12, 4u128, 0i32, 52.0), // the pig — the slot-20 word
            (13, 5u128, 3i32, 72.0), // the cow — the slot-19 word
        ] {
            m.apply(PlayEvent::Spawn(EntitySpawn {
                id,
                uuid,
                type_id,
                x: 10.0,
                y: 64.0,
                z,
                movement: [0.0; 3],
                x_rot: 0.0,
                y_rot: 0.0,
                y_head_rot: 0.0,
                data: 0,
            }));
        }
        let mut view = LiveView { model: m, side: 1 };
        // the never-spoken slots: the honest classic the silence keeps
        let upd = view.refresh(example_mapper);
        assert!(
            upd.mobs.iter().all(|m| m.pig_sound_variant.is_none()
                && m.chicken_sound_variant.is_none()
                && m.cow_sound_variant.is_none()),
            "the fresh spawns the sound slots never spoke"
        );
        // THE SOUND SLOTS' OWN RIDE (the holder ids the synced tables
        // resolve — the index-1 word the big/picky/moody names wear)
        for (id, index, serializer, value) in [
            (7, crate::mob::PIG_DATA_SOUND_VARIANT_ID, mc_protocol::play::entity_data_serializers::PIG_SOUND_VARIANT, mc_protocol::play::EntityDataEntry::PigSoundVariant(1)),
            (11, crate::mob::CHICKEN_DATA_SOUND_VARIANT_ID, mc_protocol::play::entity_data_serializers::CHICKEN_SOUND_VARIANT, mc_protocol::play::EntityDataEntry::ChickenSoundVariant(1)),
            (12, crate::mob::PIG_DATA_SOUND_VARIANT_ID, mc_protocol::play::entity_data_serializers::PIG_SOUND_VARIANT, mc_protocol::play::EntityDataEntry::PigSoundVariant(1)),
            (13, crate::mob::COW_DATA_SOUND_VARIANT_ID, mc_protocol::play::entity_data_serializers::COW_SOUND_VARIANT, mc_protocol::play::EntityDataEntry::CowSoundVariant(1)),
        ] {
            view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
                id,
                entries: vec![SetEntityDataEntry {
                    index,
                    serializer,
                    value,
                }],
            }));
        }
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert!(
            z.pig_sound_variant.is_none(),
            "the zombie's pig-slot traffic the gate refuses"
        );
        let c = upd.mobs.iter().find(|m| m.id == 11).unwrap();
        assert_eq!(
            c.chicken_sound_variant.as_deref(),
            Some("minecraft:picky"),
            "the chicken's slot-19 holder the synced table resolves"
        );
        assert_eq!(c.pig_sound_variant, None, "the chicken's body the pig word never asks for");
        let pg = upd.mobs.iter().find(|m| m.id == 12).unwrap();
        assert_eq!(
            pg.pig_sound_variant.as_deref(),
            Some("minecraft:big"),
            "the pig's slot-20 holder the synced table resolves"
        );
        assert_eq!(pg.cow_sound_variant, None, "the pig's body the cow word never asks for");
        let cw = upd.mobs.iter().find(|m| m.id == 13).unwrap();
        assert_eq!(
            cw.cow_sound_variant.as_deref(),
            Some("minecraft:moody"),
            "the cow's slot-19 holder the synced table resolves"
        );
    }

    /// THE CHICKEN VARIANT'S OWN RIDE (the CHICKEN_VARIANT holder the
    /// slot-18 entry carries — the CHICKEN's own gate the read speaks,
    /// the synced registry's id the name resolves): the zombie's
    /// index-18 traffic is data the variant word never asks for, the
    /// chicken's own holder id rides the arrival-order table's name,
    /// the never-spoken accessor the honest None keeps
    #[test]
    fn the_projection_carries_the_chicken_variant_word() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        // the synced registry: type id 1 = zombie, id 2 = chicken; the
        // variant table's arrival order (the ids the wire's holder
        // varints reference) — cold 0, warm 1, temperate 2
        m.registry.entity_types = vec![
            "minecraft:pig".to_string(),
            "minecraft:zombie".to_string(),
            "minecraft:chicken".to_string(),
            "minecraft:cow".to_string(),
        ];
        m.registry.chicken_variants = vec![
            "minecraft:cold".to_string(),
            "minecraft:warm".to_string(),
            "minecraft:temperate".to_string(),
        ];
        m.registry.pig_variants = vec![
            "minecraft:cold".to_string(),
            "minecraft:warm".to_string(),
            "minecraft:temperate".to_string(),
        ];
        m.registry.cow_variants = vec![
            "minecraft:cold".to_string(),
            "minecraft:warm".to_string(),
            "minecraft:temperate".to_string(),
        ];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 1,
            type_id: 1, // the zombie — the index-18 traffic the gate refuses
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 11,
            uuid: 3,
            type_id: 2, // the chicken — the variant's own body
            x: 30.0,
            y: 64.0,
            z: 32.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 12,
            uuid: 4,
            type_id: 0, // the pig — the slot-19 holder's own body
            x: 50.0,
            y: 64.0,
            z: 52.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 13,
            uuid: 5,
            type_id: 3, // the cow — the slot-18 holder's own body
            x: 70.0,
            y: 64.0,
            z: 72.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        let mut view = LiveView { model: m, side: 1 };
        // the never-spoken accessor: the honest Temperate default both
        // bodies' silence keeps
        let upd = view.refresh(example_mapper);
        let c = upd.mobs.iter().find(|m| m.id == 11).unwrap();
        assert_eq!(
            c.chicken_variant, None,
            "the silence the honest temperate default keeps"
        );
        // THE HOLDER'S OWN RIDE (the CHICKEN_VARIANT serializer the
        // wire id 30 names — the bias-zero registry id the decode
        // keeps, the synced table's name the projection resolves):
        // the zombie's slot-18 traffic the gate refuses, the chicken's
        // own holder rides verbatim
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::CHICKEN_DATA_VARIANT_ID,
                serializer: mc_protocol::play::entity_data_serializers::CHICKEN_VARIANT,
                value: mc_protocol::play::EntityDataEntry::ChickenVariant(0),
            }],
        }));
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 11,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::CHICKEN_DATA_VARIANT_ID,
                serializer: mc_protocol::play::entity_data_serializers::CHICKEN_VARIANT,
                value: mc_protocol::play::EntityDataEntry::ChickenVariant(0),
            }],
        }));
        // THE PIG'S OWN SLOT (19 — the BOOST slot the pig's variant
        // index keeps apart) AND THE COW'S (18): the holder ids the
        // synced tables resolve
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 12,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::PIG_DATA_VARIANT_ID,
                serializer: mc_protocol::play::entity_data_serializers::PIG_VARIANT,
                value: mc_protocol::play::EntityDataEntry::PigVariant(1),
            }],
        }));
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 13,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::COW_DATA_VARIANT_ID,
                serializer: mc_protocol::play::entity_data_serializers::COW_VARIANT,
                value: mc_protocol::play::EntityDataEntry::CowVariant(0),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let z = upd.mobs.iter().find(|m| m.id == 7).unwrap();
        assert_eq!(
            z.chicken_variant, None,
            "the zombie's index-18 traffic the variant word never asks for"
        );
        let c = upd.mobs.iter().find(|m| m.id == 11).unwrap();
        assert_eq!(
            c.chicken_variant.as_deref(),
            Some("minecraft:cold"),
            "the holder id the synced table's name resolves"
        );
        let pg = upd.mobs.iter().find(|m| m.id == 12).unwrap();
        assert_eq!(
            pg.pig_variant.as_deref(),
            Some("minecraft:warm"),
            "the pig's slot-19 holder the synced table resolves"
        );
        assert_eq!(pg.cow_variant, None, "the pig's body the cow word never asks for");
        let cw = upd.mobs.iter().find(|m| m.id == 13).unwrap();
        assert_eq!(
            cw.cow_variant.as_deref(),
            Some("minecraft:cold"),
            "the cow's slot-18 holder the synced table resolves"
        );
        assert_eq!(cw.pig_variant, None, "the cow's body the pig word never asks for");
    }

    /// THE HORSE'S OWN VARIANT INT (the DATA_ID_TYPE_VARIANT packed
    /// int the slot-19 entry carries — the class-tree walk the
    /// HORSE_DATA_TYPE_VARIANT_ID doc banks): the wire int the
    /// projection splits through the getVariant/getMarkings folds
    /// (the low byte the coat, the high byte the spots — the
    /// setVariantAndMarkings pair the 26.2 bytecode speaks), the
    /// HORSE's own kind gate the read keeps (the other bodies'
    /// index-19 traffic the word never asks for), the never-spoken
    /// accessor the honest 0 pair the ctor's iconst_0 default wears.
    #[test]
    fn the_projection_carries_the_horse_variant_int() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        // the synced registry: type id 0 = horse, id 1 = sheep — the
        // horse the packed int's own body, the sheep the OTHER
        // branch's
        m.registry.entity_types =
            vec!["minecraft:horse".to_string(), "minecraft:sheep".to_string()];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 9,
            uuid: 1,
            type_id: 0,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 10,
            uuid: 2,
            type_id: 1,
            x: 30.0,
            y: 64.0,
            z: 32.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        let mut view = LiveView { model: m, side: 1 };
        // the never-spoken accessor: the honest 0 pair both bodies'
        // silence keeps (WHITE + NONE the ctor's iconst_0 wears)
        let upd = view.refresh(example_mapper);
        let h = upd.mobs.iter().find(|m| m.id == 9).unwrap();
        assert_eq!(h.horse_variant, 0, "the silence the honest WHITE keeps");
        assert_eq!(h.horse_markings, 0, "the silence the honest NONE keeps");
        // THE PACKED INT's own ride (the chestnut coat + the black
        // dots the setVariantAndMarkings fold packs — the 2 | 4 << 8
        // int the wire carries): the low byte the variant split
        // wears, the high byte the markings
        view.model
            .apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
                id: 9,
                entries: vec![mc_protocol::play::SetEntityDataEntry {
                    index: crate::mob::HORSE_DATA_TYPE_VARIANT_ID,
                    serializer: mc_protocol::play::entity_data_serializers::INT,
                    value: mc_protocol::play::EntityDataEntry::Int(2 | 4 << 8),
                }],
            }));
        // the sheep's index-19 traffic: the data the horse word never
        // asks for — the gate the other branch keeps
        view.model
            .apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
                id: 10,
                entries: vec![mc_protocol::play::SetEntityDataEntry {
                    index: crate::mob::HORSE_DATA_TYPE_VARIANT_ID,
                    serializer: mc_protocol::play::entity_data_serializers::INT,
                    value: mc_protocol::play::EntityDataEntry::Int(6 | 3 << 8),
                }],
            }));
        let upd = view.refresh(example_mapper);
        let h = upd.mobs.iter().find(|m| m.id == 9).unwrap();
        assert_eq!(h.horse_variant, 2, "the low byte the coat id wears");
        assert_eq!(h.horse_markings, 4, "the high byte the spots id wears");
        let s = upd.mobs.iter().find(|m| m.id == 10).unwrap();
        assert_eq!(
            s.horse_variant, 0,
            "the sheep's index-19 traffic the gate refuses"
        );
        assert_eq!(s.horse_markings, 0, "the gate the other body keeps");
    }

    /// THE SPIDER'S OWN CLIMB WORD (the DATA_FLAGS_ID 16 byte's bit 0x1
    /// the isClimbing get speaks — the class-tree walk the monster
    /// branch wears, the AgeableMob pair the branch never takes): the
    /// wire byte the projection decodes, the SPIDER's own gate the
    /// read keeps (the animals' index-16 traffic is the BABY Boolean
    /// the climb word never asks for), the never-spoken accessor the
    /// honest flat crawl keeps.
    #[test]
    fn the_spider_climb_word_the_wire_byte_rides() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        // the synced registry: type id 0 = spider, id 1 = sheep
        m.registry.entity_types = vec![
            "minecraft:spider".to_string(),
            "minecraft:sheep".to_string(),
        ];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 11,
            uuid: 1,
            type_id: 0,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 90.0,
            y_head_rot: 90.0,
            data: 0,
        }));
        // a sheep: the OTHER branch's body (the index-16 traffic the
        // climb word never asks for — the gate the decode keeps)
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 12,
            uuid: 2,
            type_id: 1,
            x: 30.0,
            y: 64.0,
            z: 32.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        let mut view = LiveView { model: m, side: 1 };
        // the never-spoken accessor: the honest flat crawl both bodies
        // wear
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.mobs.len(), 2, "the spider AND the sheep project v1");
        let s = upd.mobs.iter().find(|m| m.id == 11).unwrap();
        assert_eq!(s.type_name, "minecraft:spider", "the fifth wire body rides");
        assert!(!s.climbing, "the silence the flat crawl keeps");
        // the wall's press: the flags byte's bit 0x1 the climb word
        // arms; the sheep's index-16 traffic (the AgeableMob BABY
        // Boolean the monster branch never carries) the climb gate
        // never reads
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 11,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::SPIDER_DATA_FLAGS_ID,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x01),
            }],
        }));
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 12,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::SPIDER_DATA_FLAGS_ID,
                serializer: 1,
                value: mc_protocol::play::EntityDataEntry::Bool(true),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let s = upd.mobs.iter().find(|m| m.id == 11).unwrap();
        assert!(s.climbing, "the wall's press the flag arms");
        assert!(
            !upd.mobs.iter().find(|m| m.id == 12).unwrap().climbing,
            "the animals' index-16 traffic the climb word never asks for"
        );
        // the flag dies: the open air the byte's cleared bit wears
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 11,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::SPIDER_DATA_FLAGS_ID,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x00),
            }],
        }));
        let upd = view.refresh(example_mapper);
        let s = upd.mobs.iter().find(|m| m.id == 11).unwrap();
        assert!(!s.climbing, "the open air the flag dies");
    }

    /// THE BABY WORD'S OWN RIDE (the slot-16 Boolean the zombie's own
    /// DATA_BABY_ID and the AgeableMob pair's first accessor wear —
    /// the TWO families' walks the SAME slot lands, the SPIDER's own
    /// flags byte the gate keeps apart): the wire bit the projection
    /// decodes, the never-spoken accessor the honest adult keeps.
    #[test]
    fn the_baby_word_the_wire_bit_rides() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        // the synced registry: type id 0 = zombie, id 1 = sheep,
        // id 2 = spider (the slot's own THIRD wearer the gate names)
        m.registry.entity_types = vec![
            "minecraft:zombie".to_string(),
            "minecraft:sheep".to_string(),
            "minecraft:spider".to_string(),
        ];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 21,
            uuid: 1,
            type_id: 0,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 90.0,
            y_head_rot: 90.0,
            data: 0,
        }));
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 22,
            uuid: 2,
            type_id: 1,
            x: 30.0,
            y: 64.0,
            z: 32.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 23,
            uuid: 3,
            type_id: 2,
            x: 50.0,
            y: 64.0,
            z: 52.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 180.0,
            y_head_rot: 180.0,
            data: 0,
        }));
        let mut view = LiveView { model: m, side: 1 };
        // the never-spoken accessor: the honest adult all three wear
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.mobs.len(), 3, "the zombie AND the sheep AND the spider project v2");
        for id in [21, 22, 23] {
            assert!(
                !upd.mobs.iter().find(|m| m.id == id).unwrap().baby,
                "the silence the adult keeps for {id}"
            );
        }
        // the baby word: the zombie's own accessor AND the animals'
        // pair's first both ride the slot-16 Boolean true
        for id in [21, 22] {
            view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
                id,
                entries: vec![mc_protocol::play::SetEntityDataEntry {
                    index: crate::mob::AGEABLE_DATA_BABY_ID,
                    serializer: 1,
                    value: mc_protocol::play::EntityDataEntry::Bool(true),
                }],
            }));
        }
        // the spider's slot-16 word is its OWN FLAGS BYTE (the Byte
        // serializer the climb word decodes): the Boolean match never
        // reads it, the honest adult the gate keeps
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 23,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::SPIDER_DATA_FLAGS_ID,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x01),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(
            upd.mobs.iter().find(|m| m.id == 21).unwrap().baby,
            "the zombie's own accessor the bit arms"
        );
        assert!(
            upd.mobs.iter().find(|m| m.id == 22).unwrap().baby,
            "the animals' pair's first the bit arms"
        );
        assert!(
            !upd.mobs.iter().find(|m| m.id == 23).unwrap().baby,
            "the spider's flags byte the baby word never asks for"
        );
        assert!(
            upd.mobs.iter().find(|m| m.id == 23).unwrap().climbing,
            "the spider's own byte the climb word still wears"
        );
        // the false bit: the grow-up's own word the wire re-speaks
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 21,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: crate::mob::AGEABLE_DATA_BABY_ID,
                serializer: 1,
                value: mc_protocol::play::EntityDataEntry::Bool(false),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(
            !upd.mobs.iter().find(|m| m.id == 21).unwrap().baby,
            "the grown-up the false bit wears"
        );
    }

    /// THE WIRE ARROWS' PROJECTION (the Add Entity store's
    /// `minecraft:arrow` bodies — the flight lane's own spawn words):
    /// the pose AND the motion ride the snapshot verbatim, the
    /// non-arrow types stay outside the lane (the mobs' own word),
    /// the arrow-less refresh ships the honest empty.
    #[test]
    fn refresh_projects_the_wire_arrows() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        // the synced registry: type id 0 = zombie (the drawn body the
        // mob lane keeps), id 1 = arrow (the shot the flight lane
        // serves)
        m.registry.entity_types = vec![
            "minecraft:zombie".to_string(),
            "minecraft:arrow".to_string(),
        ];
        // the zombie rides the MOB lane (never the shots')
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 1,
            type_id: 0,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 90.0,
            y_head_rot: 90.0,
            data: 0,
        }));
        // the arrow rides the SHOT lane — the pose AND the motion the
        // spawn word's own fields keep (the LP Vec3 the server's
        // shootFromRotation spoke)
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 300,
            uuid: 2,
            type_id: 1,
            x: 15.0,
            y: 66.4,
            z: 12.0,
            movement: [-2.4, 0.05, 0.0],
            x_rot: -1.2,
            y_rot: -90.0,
            y_head_rot: -90.0,
            data: 7,
        }));
        let mut view = LiveView {
            model: m,
            side: 1,
        };
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.mobs.len(), 1, "the zombie rides the mob lane");
        assert_eq!(upd.arrows.len(), 1, "the arrow rides the shot lane");
        let a = &upd.arrows[0];
        assert_eq!(a.id, 300);
        assert_eq!((a.x, a.y, a.z), (15.0, 66.4, 12.0));
        assert_eq!((a.vx, a.vy, a.vz), (-2.4, 0.05, 0.0));
        assert_eq!((a.yaw, a.pitch), (-90.0, -1.2));
        // THE DESPAWN: the Remove Entities truth drops the shot — the
        // next refresh ships the honest empty (the flight lane's own
        // missing-id walk the caller speaks)
        view.model
            .apply(PlayEvent::EntitiesRemoved(vec![300]));
        let upd = view.refresh(example_mapper);
        assert!(upd.arrows.is_empty(), "the removed shot never re-ships");
    }

    /// THE CRIT BYTE'S OWN PROJECTION (AbstractArrow.ID_FLAGS — the
    /// accessor 15 the class tree lands, the BYTE serializer, bit
    /// 0x01 the setFlag-mask law speaks): the server's setCritArrow
    /// arm rides the projection verbatim, the OTHER bit and the
    /// byte's ABSENCE the plain-shot silence keep.
    #[test]
    fn the_arrows_view_reads_the_crit_byte() {
        use mc_protocol::play::{EntityDataEntry, EntityDataSet, EntitySpawn, SetEntityDataEntry};
        let mut m = WorldModel::new();
        m.registry.entity_types = vec!["minecraft:arrow".to_string()];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 300,
            uuid: 2,
            type_id: 0,
            x: 15.0,
            y: 66.4,
            z: 12.0,
            movement: [-2.4, 0.05, 0.0],
            x_rot: -1.2,
            y_rot: -90.0,
            y_head_rot: -90.0,
            data: 0,
        }));
        let mut view = LiveView {
            model: m,
            side: 1,
        };
        // THE BYTE'S ABSENCE: the plain shot the metadata never spoke
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.arrows.len(), 1);
        assert!(
            !upd.arrows[0].crit,
            "the silent byte the plain shot keeps"
        );
        // THE CRIT ARM: the tracker's sync the setCritArrow bit rides
        view.model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 300,
            entries: vec![SetEntityDataEntry {
                index: crate::mob::ARROW_DATA_FLAGS_ID,
                serializer: mc_protocol::play::entity_data_serializers::BYTE,
                value: EntityDataEntry::Byte(0x01),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(upd.arrows[0].crit, "the crit bit the projection arms");
        // THE OTHER BIT: the 0x02 noPhysics mask the trail never arms
        view.model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 300,
            entries: vec![SetEntityDataEntry {
                index: crate::mob::ARROW_DATA_FLAGS_ID,
                serializer: mc_protocol::play::entity_data_serializers::BYTE,
                value: EntityDataEntry::Byte(0x02),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(
            !upd.arrows[0].crit,
            "the noPhysics bit the trail never arms"
        );
        // THE CLEARED BYTE: the server's own setCritArrow(false) —
        // the plain shot the projection speaks again
        view.model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 300,
            entries: vec![SetEntityDataEntry {
                index: crate::mob::ARROW_DATA_FLAGS_ID,
                serializer: mc_protocol::play::entity_data_serializers::BYTE,
                value: EntityDataEntry::Byte(0x00),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(!upd.arrows[0].crit, "the cleared byte the plain shot speaks");
    }

    /// THE FIREWORKS VIEW READS THE SHOT-AT-ANGLE WORD (the Set Entity
    /// Data accessor 10 — the BOOLEAN serializer the render's axis
    /// walk reads): the rocket-type body the projection names, the
    /// spawn word's motion the sim lane's flight banks, the accessor's
    /// absence the honest billboard keeps (false — the dispenser's
    /// plain shot), the TRUE word the axis lane arms, the FALSE word
    /// the billboard answers again. The OTHER types stay outside (the
    /// arrow body the projection never names).
    #[test]
    fn the_fireworks_view_reads_the_shot_at_angle_word() {
        use mc_protocol::play::{EntityDataEntry, EntityDataSet, EntitySpawn, SetEntityDataEntry};
        let mut m = WorldModel::new();
        m.registry.entity_types = vec![
            "minecraft:arrow".to_string(),
            "minecraft:firework_rocket".to_string(),
        ];
        // the rocket rides the store beside an arrow (the lanes' own
        // contrast — the arrow body the firework projection never
        // names)
        assert!(m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 300,
            uuid: 1,
            type_id: 1,
            x: 15.0,
            y: 66.4,
            z: 12.0,
            movement: [0.13, 0.94, -0.31],
            x_rot: -85.0,
            y_rot: 22.5,
            y_head_rot: 22.5,
            data: 0,
        })));
        assert!(m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 301,
            uuid: 2,
            type_id: 0,
            x: 0.0,
            y: 64.0,
            z: 0.0,
            movement: [1.0, 0.0, 0.0],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        })));
        let mut view = LiveView {
            model: m,
            side: 1,
        };
        // THE BYTE'S ABSENCE: the plain shot the metadata never spoke
        let upd = view.refresh(example_mapper);
        assert_eq!(upd.fireworks.len(), 1, "the rocket body the projection names");
        assert!(
            !upd.fireworks[0].shot_at_angle,
            "the silent byte the plain billboard keeps"
        );
        assert_eq!(upd.fireworks[0].id, 300);
        assert_eq!(
            (upd.fireworks[0].vx, upd.fireworks[0].vy, upd.fireworks[0].vz),
            (0.13, 0.94, -0.31),
            "the spawn word's motion the flight banks"
        );
        // THE TRUE WORD: the crossbow's own shot the axis lane arms
        view.model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 300,
            entries: vec![SetEntityDataEntry {
                index: crate::mob::FIREWORK_DATA_SHOT_AT_ANGLE_ID,
                serializer: mc_protocol::play::entity_data_serializers::BOOLEAN,
                value: EntityDataEntry::Bool(true),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(upd.fireworks[0].shot_at_angle, "the axis word the projection arms");
        // THE FALSE WORD: the dispenser's plain shot the billboard
        // answers again
        view.model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 300,
            entries: vec![SetEntityDataEntry {
                index: crate::mob::FIREWORK_DATA_SHOT_AT_ANGLE_ID,
                serializer: mc_protocol::play::entity_data_serializers::BOOLEAN,
                value: EntityDataEntry::Bool(false),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(!upd.fireworks[0].shot_at_angle, "the plain word the billboard keeps");
    }

    /// THE BURNING WORD'S PROJECTION (the shared-flags accessor —
    /// index 0, the BYTE serializer, bit 0: `Entity.isOnFire`'s own
    /// `getSharedFlag(0)` the 26.2 bytecode speaks): the flag rides
    /// the projection verbatim, the other bits never ignite, the
    /// accessor never spoken is the honest unburnt.
    #[test]
    fn the_projection_carries_the_burning_word() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        m.registry.entity_types = vec!["minecraft:zombie".to_string()];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 1,
            type_id: 0,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 5.0,
            y_rot: 90.0,
            y_head_rot: 60.0,
            data: 0,
        }));
        let mut view = LiveView {
            model: m,
            side: 1,
        };
        // no accessor spoken: the honest unburnt (the silence never
        // ignites)
        let upd = view.refresh(example_mapper);
        assert!(!upd.mobs[0].on_fire, "the silence never ignites");
        // the shared-flags accessor's bit 0: the burning word rides
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x01),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(upd.mobs[0].on_fire, "the flag's own bit speaks");
        // the OTHER bits never ignite (bit 1 crouching, bit 3 sprinting
        // — the byte's own word, the bit-0 mask the query speaks)
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x0A),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(!upd.mobs[0].on_fire, "the other bits never ignite");
        // the douse: bit 0 clear — the flag's own drop
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x00),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(!upd.mobs[0].on_fire, "the douse rides the same lane");
    }

    /// THE CROUCH WORD'S PROJECTION (the same shared-flags accessor —
    /// bit 1: `Entity.isCrouching`'s own `getSharedFlag(0) & 2`): the
    /// flag rides the projection verbatim, the FIRE's own bit never
    /// bends the mob, the accessor never spoken is the honest stand.
    #[test]
    fn the_projection_carries_the_crouch_word() {
        use mc_protocol::play::EntitySpawn;
        let mut m = WorldModel::new();
        m.registry.entity_types = vec!["minecraft:zombie".to_string()];
        m.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 1,
            type_id: 0,
            x: 10.0,
            y: 64.0,
            z: 12.0,
            movement: [0.0; 3],
            x_rot: 5.0,
            y_rot: 90.0,
            y_head_rot: 60.0,
            data: 0,
        }));
        let mut view = LiveView {
            model: m,
            side: 1,
        };
        // no accessor spoken: the honest stand (the silence never
        // crouches)
        let upd = view.refresh(example_mapper);
        assert!(!upd.mobs[0].crouching, "the silence never crouches");
        // the shared-flags accessor's bit 1: the crouch word rides
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x02),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(upd.mobs[0].crouching, "the flag's own bit bends");
        // the FIRE's own bit never bends the mob (bit 0 — the byte's
        // own word, the bit-1 mask the query speaks)
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x01),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(!upd.mobs[0].crouching, "the fire's bit never bends");
        // both words at once: each query reads its own mask (0x03 —
        // burning AND crouching, the bits' independence)
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x03),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(upd.mobs[0].crouching, "the two words ride together");
        assert!(upd.mobs[0].on_fire, "the fire's word rides too");
        // the stand: bit 1 clear — the flag's own drop
        view.model.apply(PlayEvent::EntityData(mc_protocol::play::EntityDataSet {
            id: 7,
            entries: vec![mc_protocol::play::SetEntityDataEntry {
                index: 0,
                serializer: 0,
                value: mc_protocol::play::EntityDataEntry::Byte(0x00),
            }],
        }));
        let upd = view.refresh(example_mapper);
        assert!(!upd.mobs[0].crouching, "the stand rides the same lane");
    }

    #[test]
    fn materialize_carries_the_models_day_tick() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        // no clock yet: the view is day (None), and the grid is fresh
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(world.day_tick, None, "no Set Time: the honest day");
        // the server's Set Time lands in the view: midnight total ticks
        m.apply(PlayEvent::Time(mc_protocol::play::parse_set_time(
            &mc_protocol::play::test_support::set_time_packet(5, &[(0, 18_000, 0.0, 1.0)]),
        ).expect("set time parses")));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.day_tick,
            Some(18_000),
            "the view carries the clock's day tick for the mesher's SkyFactor"
        );
    }

    #[test]
    fn materialize_carries_the_models_ambient_light() {
        // the lightmap's AmbientColor base rides the SAME snapshot: the
        // model's dimension resolves through the built-in
        // visual/ambient_light_color table; no dimension pinned (or an
        // unknown custom one) keeps None — the mesher reads the
        // bytecode-default black, the pre-ambient arithmetic.
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(world.ambient_light, None, "no dimension: no opinion");
        // the overworld's stated floor lands on the view
        m.apply(PlayEvent::Respawn(SpawnInfo {
            dimension_type_id: 0,
            dimension: "minecraft:overworld".to_string(),
            portal_cooldown: 0,
        }));
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.ambient_light,
            Some([0x0a, 0x0a, 0x0a]),
            "the view carries the dimension's ambient base for the mesher"
        );
    }

    #[test]
    fn materialize_carries_the_models_block_light_tint() {
        // the lightmap's BlockLightTint rides the SAME snapshot (the
        // ambient's sibling): the model's dimension resolves through the
        // built-in visual/block_light_tint column; no dimension pinned
        // (or an unknown custom one) keeps None — the mesher reads the
        // bytecode default #FFD88C (the corrected blue 140). No vanilla
        // dimension states the tint, so the stamped verdict is the
        // absent shape end to end; a stated one rides the synced entry.
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(world.block_light_tint, None, "no dimension: no opinion");
        // the built-in nether lands the None shape (no vanilla statement)
        m.apply(PlayEvent::Respawn(SpawnInfo {
            dimension_type_id: 0,
            dimension: "minecraft:the_nether".to_string(),
            portal_cooldown: 0,
        }));
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.block_light_tint, None,
            "the built-in table states no tint — the default's shape"
        );
        // a custom server's stated tint lands on the view verbatim
        m.registry.dimension_types.push(mc_protocol::DimensionTypeEntry {
            name: "minecraft:custom".into(),
            min_y: -64,
            height: 384,
            default_clock: None,
            timelines: None,
            ambient_light_color: None,
            skybox: None,
            fog_start_distance: None,
            fog_end_distance: None,
            cloud_fog_end_distance: None,
            block_light_tint: Some([0x30, 0x28, 0x21]),
            sky_light_color: None,
            sky_light_factor: None,
            night_vision_color: None,
        });
        m.current_dimension = Some("minecraft:custom".to_string());
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.block_light_tint,
            Some([0x30, 0x28, 0x21]),
            "the view carries the stated tint for the mesher"
        );
    }

    #[test]
    fn materialize_carries_the_models_sky_light_factor() {
        // the stated sky-light factor rides the SAME snapshot (the
        // fold's multiply-base): the model's dimension resolves through
        // the built-in visual/sky_light_factor column. THE VANILLA
        // SHAPE this round discovered: the built-in NETHER states 0.0
        // (its sky term pinned to zero), the overworlds state None —
        // the mesher's exact f32 identity.
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.sky_light_factor, None,
            "no dimension: the default 1.0's shape"
        );
        // the built-in nether lands the stated 0.0 — the jar's own verdict
        m.apply(PlayEvent::Respawn(SpawnInfo {
            dimension_type_id: 0,
            dimension: "minecraft:the_nether".to_string(),
            portal_cooldown: 0,
        }));
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.sky_light_factor,
            Some(0.0),
            "the view carries the nether's stated 0.0 for the mesher's fold"
        );
    }

    #[test]
    fn materialize_carries_the_models_sky_light_color() {
        // the stated sky-light color rides the SAME snapshot (the
        // lightmap family's transport): the model's dimension resolves
        // through the built-in visual/sky_light_color column. THE REAL
        // JAR'S SHAPE: the built-in END states #ac60cd (the moonlight
        // pair), the overworlds state None — the mesher's white
        // identity.
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.sky_light_color, None,
            "no dimension: the white default's shape"
        );
        // the built-in end lands the stated #ac60cd — the jar's own
        // verdict, raw channel bytes for the mesher's integer fold
        m.apply(PlayEvent::Respawn(SpawnInfo {
            dimension_type_id: 0,
            dimension: "minecraft:the_end".to_string(),
            portal_cooldown: 0,
        }));
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.sky_light_color,
            Some([0xac, 0x60, 0xcd]),
            "the view carries the end's stated #ac60cd for the mesher's fold"
        );
    }

    #[test]
    fn materialize_carries_the_models_night_vision_color() {
        // the stated night-vision color rides the SAME snapshot (the
        // lightmap family's transport): the model's dimension resolves
        // through the built-in visual/night_vision_color column. NO
        // vanilla dimension states it — the built-in rows are all None —
        // so the view's absent shape is the bytecode default's verdict
        // (#999999 gray, read by the mesher UNDER the factor 0.0), and
        // a custom server's stated entry lands VERBATIM.
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.night_vision_color, None,
            "no dimension: the #999999 default's shape"
        );
        // a synced custom entry is the server's truth: it lands on the
        // view raw, the shader's stated base for the day the factor lifts
        m.registry.dimension_types.push(mc_protocol::DimensionTypeEntry {
            name: "minecraft:custom".into(),
            min_y: -64,
            height: 384,
            default_clock: None,
            timelines: None,
            ambient_light_color: None,
            skybox: None,
            fog_start_distance: None,
            fog_end_distance: None,
            cloud_fog_end_distance: None,
            block_light_tint: None,
            sky_light_color: None,
            sky_light_factor: None,
            night_vision_color: Some([0x18, 0x10, 0x28]),
        });
        m.current_dimension = Some("minecraft:custom".to_string());
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        assert_eq!(
            world.night_vision_color,
            Some([0x18, 0x10, 0x28]),
            "the view carries the stated custom night-vision color verbatim"
        );
    }

    #[test]
    fn materialize_carries_the_models_biome_layer() {
        let mut m = WorldModel::new();
        // the synced table: id 0 plains (the baked water default), id 1
        // a swamp-named element with the REAL swamp climate (0.8, 0.9)
        // and water color — the wire id IS the arrival order
        let mut swamp = biome_entry("minecraft:swamp");
        swamp.downfall = 0.9;
        swamp.effects.water_color = 0x617B64;
        m.registry.biomes = vec![biome_entry("minecraft:plains"), swamp];
        // one column arrives (single-valued biome wire id 1 = the SECOND
        // element, the mock sections' convention)
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, example_mapper);
        let layer = world.biomes.as_ref().expect("the biome layer rides the window");
        assert_eq!(layer.tints.len(), 2, "one quad per synced element");
        assert_eq!(
            layer.tints[0],
            [Some(0x91BD59), Some(0x77AB2F), Some(4_159_204), Some(0xA37546)],
            "plains: the climate sample IS the baked constants (the equivalence); dry rides the climate verdict"
        );
        assert_eq!(
            layer.tints[1],
            [Some(0x6AC44E), Some(0x45B421), Some(0x617B64), Some(0xA36946)],
            "swamp climate (0.8, 0.9): the REAL grid samples (the modifier stays unconsumed); dry rides its climate"
        );
        // the column's vertical extent (one section, y 0..15) resolved the
        // single-valued id everywhere; above it the honest UNKNOWN
        for y in 0..16usize {
            let idx = y * CHUNK_X * CHUNK_Z;
            assert_eq!(layer.ids[0][idx], 1, "y {y} inside the column");
        }
        assert_eq!(
            layer.ids[0][20 * CHUNK_X * CHUNK_Z],
            BIOME_UNKNOWN,
            "above the column's extent: no opinion"
        );
        // the tint is one face_tint away from the mesher's fold
        assert_eq!(
            world.face_tint(WATER, 0, 0, 8, 0),
            Some(0x617B64),
            "wire id 1 -> the second element's water color (differs from baked)"
        );
        assert_eq!(
            world.face_tint(WATER, 0, 0, 20, 0),
            None,
            "above the extent: the baked look"
        );
    }

    #[test]
    fn runtime_mapper_resolves_through_the_generated_table() {
        // GENERATED facts from the official 26.2 registry (block_ids.rs):
        // the real global state ids of the palette blocks
        assert_eq!(runtime_mapper(0), AIR, "air");
        assert_eq!(runtime_mapper(1), STONE, "stone = global id 1, generated");
        assert_eq!(runtime_mapper(9), GRASS, "grass_block snowy=false (its default state)");
        assert_eq!(runtime_mapper(10), DIRT, "dirt = global id 10, generated");
        assert_eq!(runtime_mapper(86), WATER, "water level=0");
        assert_eq!(runtime_mapper(118), SAND);
        assert_eq!(runtime_mapper(137), LOG, "oak_log axis=y");
        assert_eq!(runtime_mapper(252), LEAVES);
        // state details collapse: any state of a palette block maps
        assert_eq!(runtime_mapper(90), WATER, "water level=4");
        assert_eq!(runtime_mapper(136), LOG, "oak_log axis=x");
        // the generated members — real ids pinned from block_ids.rs
        assert_eq!(runtime_mapper(2), GRANITE, "granite = global id 2, generated");
        assert_eq!(runtime_mapper(4), DIORITE, "diorite = global id 4");
        assert_eq!(runtime_mapper(6), ANDESITE, "andesite = global id 6");
        assert_eq!(runtime_mapper(85), BEDROCK, "bedrock = global id 85");
        assert_eq!(runtime_mapper(124), GRAVEL, "gravel = global id 124");
        assert_eq!(runtime_mapper(133), COAL_ORE, "coal_ore = global id 133");
        assert_eq!(runtime_mapper(131), IRON_ORE, "iron_ore = global id 131");
        assert_eq!(runtime_mapper(129), GOLD_ORE, "gold_ore = global id 129");
        assert_eq!(runtime_mapper(27_790), COPPER_ORE, "copper_ore = global id 27790");
        assert_eq!(runtime_mapper(563), LAPIS_ORE, "lapis_ore = global id 563");
        assert_eq!(runtime_mapper(5_307), DIAMOND_ORE, "diamond_ore = global id 5307");
        assert_eq!(runtime_mapper(9_573), EMERALD_ORE, "emerald_ore = global id 9573");
        assert_eq!(runtime_mapper(6_997), NETHERRACK, "netherrack = global id 6997");
        // THE TORCH'S OWN ARM (the dev-32 round — the floor torch's
        // single state the generated table banks; the wall torch the
        // separate block the honest AIR keeps — the wall-attach
        // property the state lane never extracts)
        assert_eq!(runtime_mapper(3_370), TORCH, "torch = global id 3370");
        assert_eq!(runtime_mapper(3_371), AIR, "wall_torch the palette refuses");
        // THE FIRE KINDS' OWN ARMS (the autopush-515 round — the
        // generated table's rows the kinds land through: fire's 512
        // age states ride the 3375..3887 range, soul fire the single
        // 3887 the blockstate's own no-property row keeps)
        assert_eq!(runtime_mapper(3_375), FIRE, "fire age=0 (its default state)");
        assert_eq!(runtime_mapper(3_886), FIRE, "fire age=15 collapses");
        assert_eq!(runtime_mapper(3_631), FIRE, "any state collapses");
        assert_eq!(runtime_mapper(3_887), SOUL_FIRE, "soul_fire the single state");
        // the twelfth-audit kind: pale_oak_leaves (states 448..476) maps
        // and carries NO tint slot (the audited BlockColors verdict)
        assert_eq!(runtime_mapper(448), PALE_LEAVES, "pale_oak_leaves distance=0 persistent=true");
        assert_eq!(runtime_mapper(475), PALE_LEAVES, "any state collapses");
        // the thirteenth-audit kind: ALL 16 leaf_litter states (facing x
        // segment_amount, the half-open 30339..30355 range in the generated
        // table) ride ONE kind — the flat ground cover
        assert_eq!(runtime_mapper(30_339), LEAF_LITTER, "leaf_litter first state");
        assert_eq!(runtime_mapper(30_354), LEAF_LITTER, "leaf_litter last state");
        assert_eq!(runtime_mapper(30_347), LEAF_LITTER, "any state collapses");
        assert_eq!(runtime_mapper(30_355), AIR, "the range is half-open: moss_block");
        // deepslate carries an axis property — any state collapses (the
        // same policy as oak_log); redstone_ore has the lit state
        assert_eq!(runtime_mapper(30_416), DEEPSLATE, "deepslate axis=x");
        assert_eq!(runtime_mapper(30_418), DEEPSLATE, "deepslate axis=z");
        assert_eq!(runtime_mapper(30_419), COBBLED_DEEPSLATE, "cobbled_deepslate");
        assert_eq!(runtime_mapper(6_882), REDSTONE_ORE, "redstone_ore lit=true");
        // blocks the palette has no member for stay truthful holes
        assert_eq!(runtime_mapper(3), AIR, "polished_granite renders as air");
        assert_eq!(runtime_mapper(14), AIR, "cobblestone renders as air");
        assert_eq!(runtime_mapper(32_365), AIR, "past the table edge: air");
    }

    #[test]
    fn generated_palette_members_carry_real_atlas_tiles_and_mesh() {
        // the regenerated atlas carries official textures for every new
        // member (all full cubes — the mesher treats them as opaque)
        for kind in [
            GRANITE, DIORITE, ANDESITE, DEEPSLATE, COBBLED_DEEPSLATE, GRAVEL, BEDROCK,
            COAL_ORE, COPPER_ORE, IRON_ORE, GOLD_ORE, REDSTONE_ORE, LAPIS_ORE, DIAMOND_ORE,
            EMERALD_ORE, NETHERRACK,
        ] {
            assert!((kind as usize) < atlas::N_KINDS, "{} inside the atlas", NAME_OF[kind as usize]);
            for face in 0..6 {
                assert_ne!(
                    atlas::FACE_TILES[kind as usize][face],
                    atlas::TILE_NONE,
                    "{} face {} has a real tile",
                    NAME_OF[kind as usize],
                    face
                );
            }
        }
        // a world with the new blocks meshes through the textured path:
        // place them ABOVE the generated terrain (heights 8..=14) so every
        // face borders air and is actually meshed
        let mut w = World::new(1, 7);
        for (i, &kind) in [
            GRANITE, DIORITE, ANDESITE, DEEPSLATE, COBBLED_DEEPSLATE, GRAVEL, BEDROCK,
            COAL_ORE, COPPER_ORE, IRON_ORE, GOLD_ORE, REDSTONE_ORE, LAPIS_ORE, DIAMOND_ORE,
            EMERALD_ORE, NETHERRACK,
        ]
        .iter()
        .enumerate()
        {
            // the chunks field is pub; World::set is scene-generation-internal
            w.chunks[0][i + 0 * CHUNK_X + 20 * CHUNK_X * CHUNK_Z] = kind;
        }
        let quads = crate::mesher::mesh_world(&w, None);
        assert!(quads.iter().any(|q| q.tile != atlas::TILE_NONE
            && q.pts.iter().all(|p| (p[1] - 21.0).abs() < f32::EPSILON)),
            "new members' open-sky top faces mesh with real atlas tiles");
    }

    #[test]
    fn name_of_matches_the_palette_order() {
        // world.rs NAME_OF and the generated atlas REGISTRY_NAMES describe
        // the same ids in the same order — the compile-time mirror. The
        // KIND_NAMES the RESOLVER's own word keeps (the half-kind suffixes
        // the blockstate's half=upper variants ride); the REGISTRY_NAMES
        // the dig/drop/sound lanes' word (the double plants' shared base
        // rows both halves speak — the autopush-413 round).
        assert_eq!(NAME_OF, mc_registry::generated::atlas::REGISTRY_NAMES);
    }

    #[test]
    fn leaf_litter_variant_decodes_the_real_state_ids() {
        // the generated table's real ids: facing OUTER (north, south,
        // west, east — the registry order) x segment_amount INNER; the
        // packing is 1 + facing + (segment - 1) * 4 with the blockstate's
        // y-rotation order north/east/south/west = 0..=3
        assert_eq!(leaf_litter_variant(30339), 1, "north, segment 1");
        assert_eq!(leaf_litter_variant(30340), 5, "north, segment 2");
        assert_eq!(leaf_litter_variant(30341), 9, "north, segment 3");
        assert_eq!(leaf_litter_variant(30342), 13, "north, segment 4");
        assert_eq!(leaf_litter_variant(30343), 3, "south, segment 1");
        assert_eq!(leaf_litter_variant(30346), 15, "south, segment 4");
        assert_eq!(leaf_litter_variant(30347), 4, "west, segment 1");
        assert_eq!(leaf_litter_variant(30350), 16, "west, segment 4");
        assert_eq!(leaf_litter_variant(30351), 2, "east, segment 1");
        assert_eq!(leaf_litter_variant(30354), 14, "east, segment 4");
        // outside the block: the no-opinion byte
        assert_eq!(leaf_litter_variant(1), 0, "stone");
        assert_eq!(leaf_litter_variant(0), 0, "air");
    }

    #[test]
    fn materialize_decodes_the_leaf_litter_variant_into_the_grid() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![leaf_litter_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, runtime_mapper);
        assert_eq!(world.get(2, 3, 4), LEAF_LITTER, "the kind through the mapper");
        let idx = 2 + 4 * CHUNK_X + 3 * CHUNK_X * CHUNK_Z;
        assert_eq!(
            world.variants.as_ref().expect("materialize always builds it")[0][idx],
            1,
            "north, segment_amount 1 -> the variant byte 1"
        );
        // every other cell: the no-opinion byte
        assert_eq!(world.variants.as_ref().unwrap()[0][0], 0, "air carries none");
    }

    #[test]
    fn bubble_column_variant_decodes_the_real_state_ids() {
        // GENERATED facts from the official 26.2 registry (block_ids.rs):
        // the bubble_column pair — 15294 (`drag=true`, the whirlpool),
        // 15295 (`drag=false`, the upward)
        assert_eq!(bubble_column_variant(15294), 1, "drag=true -> the whirlpool's 1");
        assert_eq!(bubble_column_variant(15295), 2, "drag=false -> the upward's 2");
        // outside the block: the no-opinion byte
        assert_eq!(bubble_column_variant(86), 0, "water");
        assert_eq!(bubble_column_variant(15293), 0, "cave_air");
        assert_eq!(bubble_column_variant(0), 0, "air");
    }

    #[test]
    fn runtime_mapper_speaks_the_bubble_column_water_word() {
        // the WATER tag's own family: the column's two states ride the
        // single water word (the mesher's liquid lane the look renders,
        // the boat's under-water read the same family keeps counting)
        assert_eq!(runtime_mapper(15294), WATER, "drag=true");
        assert_eq!(runtime_mapper(15295), WATER, "drag=false");
        assert_eq!(runtime_mapper(15296), AIR, "past the pair: polished_granite_stairs");
    }

    #[test]
    fn furnace_variant_decodes_the_real_state_ids() {
        // the generated table's real ids (5327..=5334, the furnace's
        // whole state ladder): facing OUTER (north, south, west, east —
        // the registry order) x lit INNER; the packing is 1 + facing
        // with the blockstate's y-rotation order
        // north/east/south/west = 0..=3, the LIT bit the byte never
        // carries (the mapper's kind split reads it)
        assert_eq!(furnace_variant(5327), 1, "north, lit=true");
        assert_eq!(furnace_variant(5328), 1, "north, lit=false (the default)");
        assert_eq!(furnace_variant(5329), 3, "south, lit=true");
        assert_eq!(furnace_variant(5330), 3, "south, lit=false");
        assert_eq!(furnace_variant(5331), 4, "west, lit=true");
        assert_eq!(furnace_variant(5332), 4, "west, lit=false");
        assert_eq!(furnace_variant(5333), 2, "east, lit=true");
        assert_eq!(furnace_variant(5334), 2, "east, lit=false");
        // outside the block: the no-opinion byte
        assert_eq!(furnace_variant(1), 0, "stone");
        assert_eq!(furnace_variant(0), 0, "air");
    }

    #[test]
    fn runtime_mapper_splits_the_furnace_kinds_the_lit_bit_reads() {
        // the furnace's own arms (the autopush-601 round): the LIT bit
        // the state's own property the kind split reads — the burning
        // furnace the FURNACE_LIT kind the emission's 13 banks, the
        // unlit the FURNACE kind the world's own furnaces land through
        assert_eq!(runtime_mapper(5328), FURNACE, "north+unlit, the default state");
        assert_eq!(runtime_mapper(5330), FURNACE, "south+unlit");
        assert_eq!(runtime_mapper(5327), FURNACE_LIT, "north+lit");
        assert_eq!(runtime_mapper(5333), FURNACE_LIT, "east+lit");
    }

    #[test]
    fn the_trio_the_variant_bytes_the_mapper_kinds_wear() {
        // THE TRIO'S OWN FACING BYTES (the dev-26 round — the generated
        // table's real ids: the smoker 20754..=20761, the blast furnace
        // 20762..=20769, the SAME facing OUTER x lit INNER order the
        // furnace's own ladder keeps [north, south, west, east], the
        // SAME 1..=4 packing the orientable decode speaks)
        assert_eq!(smoker_variant(20754), 1, "smoker north, lit=true");
        assert_eq!(smoker_variant(20755), 1, "smoker north, lit=false");
        assert_eq!(smoker_variant(20756), 3, "smoker south");
        assert_eq!(smoker_variant(20758), 4, "smoker west");
        assert_eq!(smoker_variant(20760), 2, "smoker east");
        assert_eq!(blast_furnace_variant(20762), 1, "blast north, lit=true");
        assert_eq!(blast_furnace_variant(20763), 1, "blast north, lit=false");
        assert_eq!(blast_furnace_variant(20764), 3, "blast south");
        assert_eq!(blast_furnace_variant(20766), 4, "blast west");
        assert_eq!(blast_furnace_variant(20768), 2, "blast east");
        // THE CROSS-GATE (the furnace's own fn the blast/smoker ids the
        // no-opinion keeps — the block name the gate answers)
        assert_eq!(furnace_variant(20763), 0, "the blast id the furnace gate refuses");
        assert_eq!(blast_furnace_variant(5328), 0, "the furnace id the blast gate refuses");
        assert_eq!(smoker_variant(20763), 0, "the blast id the smoker gate refuses");
        // THE DISPATCH (the orientable walk the three fns answer — the
        // first non-zero byte the materialize layer stamps)
        assert_eq!(orientable_variant(5331), 4, "the furnace's west the dispatch answers");
        assert_eq!(orientable_variant(20758), 4, "the smoker's west");
        assert_eq!(orientable_variant(20766), 4, "the blast's west");
        assert_eq!(orientable_variant(1), 0, "stone no opinion");
        // THE MAPPER'S OWN KIND SPLIT (the LIT bit the same law keeps —
        // the lit kinds the emission-13 rows bank, the unlit the world's
        // own blocks land through)
        assert_eq!(runtime_mapper(20755), SMOKER, "smoker north+unlit");
        assert_eq!(runtime_mapper(20754), SMOKER_LIT, "smoker north+lit");
        assert_eq!(runtime_mapper(20763), BLAST_FURNACE, "blast north+unlit");
        assert_eq!(runtime_mapper(20762), BLAST_FURNACE_LIT, "blast north+lit");
    }

    #[test]
    fn materialize_decodes_the_furnace_facing_into_the_grid() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![furnace_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, runtime_mapper);
        assert_eq!(world.get(2, 3, 4), FURNACE, "the unlit kind through the mapper");
        assert_eq!(world.get(5, 7, 6), FURNACE_LIT, "the lit kind through the mapper");
        let idx = |x: usize, y: usize, z: usize| x + z * CHUNK_X + y * CHUNK_X * CHUNK_Z;
        let variants = world.variants.as_ref().expect("materialize always builds it");
        assert_eq!(variants[0][idx(2, 3, 4)], 1, "the north facing the byte 1 banks");
        assert_eq!(variants[0][idx(5, 7, 6)], 2, "the east facing the byte 2 banks");
        // every other cell: the no-opinion byte
        assert_eq!(variants[0][0], 0, "air carries none");
    }

    #[test]
    fn materialize_decodes_the_bubble_column_drag_bit_into_the_grid() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![bubble_column_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 1, 0, runtime_mapper);
        // the column's states ride the WATER word the family keeps
        assert_eq!(world.get(2, 3, 4), WATER, "the whirlpool's kind");
        assert_eq!(world.get(5, 7, 6), WATER, "the upward's kind");
        // the drag bit rides the variant byte the same walk stamps
        assert_eq!(world.variant(2, 3, 4), 1, "drag=true -> the whirlpool's 1");
        assert_eq!(world.variant(5, 7, 6), 2, "drag=false -> the upward's 2");
        // every other cell: the no-opinion byte (air AND the accessor's
        // honest arms — the no-layer world speaks 0 through the get path)
        assert_eq!(world.variant(0, 0, 0), 0, "air carries none");
        assert_eq!(world.variant(2, 40, 4), 0, "outside the grid: none");
    }

    #[test]
    fn materialize_maps_blocks_through_the_callers_mapper() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 3,
            z: -2,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        // window origin (1,-3): chunk (3,-2) sits at grid (2, 1)
        let world = materialize(&m, (1, -3), 4, 0, example_mapper);
        assert_eq!(world.chunks_per_side, 4);
        // column-local stone (0,0,0) -> grid chunk (2,1) local (0,0,0)
        // -> world grid coords (2*16, 0, 1*16)
        assert_eq!(world.get(32, 0, 16), STONE, "stone through the mapper");
        assert_eq!(world.get(35, 1, 18), DIRT, "dirt (3,1,2) of the column");
        assert_eq!(world.get(33, 0, 16), AIR, "air stays air");
        // a column outside the window never appears
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 10,
            z: 10,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (1, -3), 4, 0, example_mapper);
        assert_eq!(world.get(32, 0, 16), STONE, "window content unchanged");
        assert_eq!(world.get(0, 0, 0), AIR, "outside window stays air");
    }

    #[test]
    fn missing_columns_and_short_columns_stay_air() {
        let mut m = WorldModel::new();
        // a one-section column: 16 blocks tall, sky above in the grid
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        let world = materialize(&m, (0, 0), 2, 0, example_mapper);
        assert_eq!(world.get(0, 0, 0), STONE);
        assert_eq!(world.get(0, 15, 0), AIR, "column top slice is air blocks");
        assert_eq!(world.get(0, 16, 0), AIR, "above the short column: sky");
        assert_eq!(world.get(0, 47, 0), AIR, "grid top: sky");
        // an empty model: the whole window is fresh air
        let empty = WorldModel::new();
        let world = materialize(&empty, (5, 5), 2, 0, example_mapper);
        assert!(world
            .chunks
            .iter()
            .all(|c| c.iter().all(|&b| b == AIR)));
    }

    #[test]
    fn mapper_sees_raw_ids_and_y_base_drives_the_copy() {
        let mut m = WorldModel::new();
        m.apply(PlayEvent::Chunk(ChunkColumn {
            x: 0,
            z: 0,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        }));
        // the mapper receives every resolved id verbatim (air included) —
        // nothing is pre-filtered, the caller owns the full decision
        let mut seen = Vec::new();
        let world = materialize(&m, (0, 0), 1, 0, |id| {
            if !seen.contains(&id) {
                seen.push(id);
            }
            example_mapper(id)
        });
        seen.sort_unstable();
        assert_eq!(seen, vec![0, 1, 10], "raw global ids reach the mapper");
        assert_eq!(world.get(0, 0, 0), STONE);
        // the caller owns the vertical anchor. With min_y known, an
        // explicit y_base = min_y reproduces the old bottom-anchored copy
        // (world-y queries shift back through block() — the min_y-stable
        // property, now spelled out at the call site)
        m.min_y = Some(-64);
        let world = materialize(&m, (0, 0), 1, -64, example_mapper);
        assert_eq!(world.get(0, 0, 0), STONE, "y_base = min_y: bottom anchor");
        assert_eq!(world.get(3, 1, 2), DIRT);
        assert_eq!(world.get(0, 16, 0), AIR);
        // anchor ABOVE the one-section column: the window slid up, the
        // column content is below the view (the truthful render)
        let world = materialize(&m, (0, 0), 1, -48, example_mapper);
        assert_eq!(world.get(0, 0, 0), AIR, "world -48..0: the section is below");
        // anchor BELOW it: the content slides up into view
        let world = materialize(&m, (0, 0), 1, -80, example_mapper);
        assert_eq!(world.get(0, 16, 0), STONE, "world -64 at grid 16");
        assert_eq!(world.get(3, 17, 2), DIRT);
    }

    #[test]
    fn snapshot_y_base_anchors_the_player_and_clamps_to_the_world_floor() {
        let p = |y: f64| PlayerPosition {
            teleport_id: 0,
            x: 0.0,
            y,
            z: 0.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        };
        // no layout knowledge: the deterministic column-local copy (0),
        // whatever the teleport says — never a guess
        assert_eq!(snapshot_y_base(&p(64.0), None), 0);
        assert_eq!(snapshot_y_base(&p(-59.0), None), 0);
        // overworld: feet 64 anchor at grid 16 -> the window base 48
        assert_eq!(snapshot_y_base(&p(64.0), Some(-64)), 48);
        assert_eq!(snapshot_y_base(&p(64.7), Some(-64)), 48, "floor before the math");
        // near the world floor the clamp holds the window on solid ground:
        // feet -60 cannot sit at grid 16 (base -76 < min_y) -> base -64,
        // the feet land at grid 4 instead
        assert_eq!(snapshot_y_base(&p(-60.0), Some(-64)), -64);
        assert_eq!(snapshot_y_base(&p(-48.0), Some(-64)), -64, "exactly the anchor's reach");
        // nether layout (min_y 0): the same math over its own floor
        assert_eq!(snapshot_y_base(&p(40.0), Some(0)), 24);
    }

    #[test]
    fn snapshot_camera_converts_the_vanilla_pose_into_the_grid_frame() {
        let pose = |yaw: f32, pitch: f32| PlayerPosition {
            teleport_id: 1,
            x: 8.5,
            y: 64.0,
            z: -3.25,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw,
            pitch,
            flags: 0,
        };
        // without layout knowledge there is NO pose: the grid is
        // column-local then and the player's world y means nothing in it
        // — the honest state is "no pose", never a guess
        assert!(snapshot_camera(&pose(0.0, 0.0), None, 5).is_none());

        // grid-local placement: (8.5, -3.25) sits in chunk (0,-1), so the
        // 5x5 window origin is (-2,-3) and the eye lands at
        // (8.5+32, feet 64 - base 48 + eye, -3.25+48)
        let cam = snapshot_camera(&pose(0.0, 0.0), Some(-64), 5).expect("pose with layout");
        assert_eq!(cam.pos.x, 8.5 - (-2 * 16) as f32, "grid x over the window origin");
        assert_eq!(cam.pos.y, 64.0 - 48.0 + PLAYER_EYE_HEIGHT, "feet anchor 16 up + the standing eye");
        assert_eq!(cam.pos.z, -3.25 - (-3 * 16) as f32, "grid z over the window origin");
        // vanilla yaw 0 = facing south (+Z) -> camera yaw pi (0 = -Z);
        // the camera then looks exactly along +Z
        assert_eq!(cam.yaw, std::f32::consts::PI);
        assert_eq!(cam.pitch, 0.0);
        assert_eq!(cam.forward().z, 1.0, "south is +Z");
        assert!(cam.forward().x.abs() < 1e-6, "no sideways drift");
        // vanilla yaw 270 = east (+X): the camera faces +X exactly like
        // the procedural camera's FRAC_PI_2 east-facing default
        let cam = snapshot_camera(&pose(270.0, 0.0), Some(-64), 5).unwrap();
        assert_eq!(cam.yaw, 270.0f32.to_radians() + std::f32::consts::PI);
        assert_eq!(cam.forward().x, 1.0, "east is +X");
        assert!(cam.forward().z.abs() < 1e-6);
        // vanilla yaw 180 = north (-Z) -> camera yaw 0
        let cam = snapshot_camera(&pose(180.0, 0.0), Some(-64), 5).unwrap();
        assert_eq!(cam.forward().z, -1.0, "north is -Z");
        // vanilla pitch positive = DOWN: camera pitch flips the sign
        let cam = snapshot_camera(&pose(0.0, 30.0), Some(-64), 5).unwrap();
        assert_eq!(cam.pitch, -30.0f32.to_radians());
        assert!(cam.forward().y < 0.0, "vanilla +30 looks 30 degrees down");
        // near the world floor the clamp slides the feet up the grid
        // (y_base clamped at min_y) and the eye rides along
        let low = PlayerPosition { y: -60.0, ..pose(0.0, 0.0) };
        let cam = snapshot_camera(&low, Some(-64), 5).unwrap();
        assert_eq!(
            cam.pos.y,
            -60.0 - -64.0 as f32 + PLAYER_EYE_HEIGHT,
            "feet at grid 4 through the clamp, eye 1.62 above"
        );
    }

    #[test]
    fn materialize_snapshot_anchors_the_window_on_the_player_feet() {
        // the join_snapshot with the registry knowledge (overworld -64)
        // and a vanilla-shaped column: 7 air sections below, the
        // stone/dirt section at index 7 — the terrain sits at world y
        // 48..63, right under the teleport's feet y 64 (a real vanilla
        // join burst is exactly this: surface terrain under the spawn)
        let mut snap = join_snapshot();
        // a REAL overworld join: the vanilla dimension name rides with the
        // synced vanilla layout (the base fixture's mock name would not
        // resolve through this table)
        snap.info.dimensions = vec!["minecraft:overworld".to_string()];
        snap.info.current_dimension = "minecraft:overworld".to_string();
        snap.registry = RegistryData {
            command_argument_types: Vec::new(),
            jukebox_songs: Vec::new(),
            chat_types: Vec::new(),
            dimension_types: vec![mc_protocol::DimensionTypeEntry {
                name: "minecraft:overworld".to_string(),
                min_y: -64,
                height: 384,
                default_clock: Some("minecraft:overworld".into()),
                timelines: None,
            ambient_light_color: None,
            skybox: None,
            fog_start_distance: None,
            fog_end_distance: None,
            cloud_fog_end_distance: None,
            block_light_tint: None,
            sky_light_color: None,
            sky_light_factor: None,
            night_vision_color: None,
            }],
            biomes: Vec::new(),
            biome_tags: Vec::new(),
            world_clocks: Vec::new(),
            entity_types: Vec::new(),
            entity_type_tags: Vec::new(),
            sound_events: Vec::new(),
            chicken_variants: Vec::new(),
            pig_variants: Vec::new(),
            cow_variants: Vec::new(),
            chicken_sound_variants: Vec::new(),
            pig_sound_variants: Vec::new(),
            cow_sound_variants: Vec::new(),
            timelines: Vec::new(),
            timeline_tags: Vec::new(),
        };
        snap.chunks[0].sections = (0..7)
            .map(|_| air_section())
            .chain(std::iter::once(stone_dirt_section()))
            .collect();
        // base = 64 - 16 = 48: the stone surface lands at grid y 0 and
        // the feet row (world 64) is sky
        let world = materialize_snapshot_view(snap.clone(), 5, example_mapper).world;
        assert_eq!(world.get(32, 0, 32), STONE, "world y 48 = feet 64 - anchor 16");
        assert_eq!(world.get(35, 1, 34), DIRT, "dirt one above the stone");
        assert_eq!(world.get(32, 16, 32), AIR, "the feet row is sky in this mock");
        assert_eq!(world.get(32, 47, 32), AIR, "sky up to the grid top");
        // the window FOLLOWS the player: a teleport 7 blocks higher slides
        // the view up — the surface slides out below (the truthful render,
        // no surface guess) and the real generated mapper resolves the
        // mock's example ids the same way
        let mut higher = snap;
        higher.player.y = 71.0;
        let world = materialize_snapshot_view(higher, 5, runtime_mapper).world;
        assert_eq!(world.get(32, 0, 32), AIR, "world 48 is now 7 below the window");
        assert_eq!(world.get(35, 1, 34), AIR);
    }

    /// A join milestone shaped like the e2e mock's: one real section at
    /// chunk (3,-2) (stone@(0,0,0), dirt@(3,1,2)) and the player standing
    /// inside the centered chunk (a real vanilla join burst is exactly
    /// this — the spawn position inside the view-distance center).
    fn join_snapshot() -> WorldSnapshot {
        WorldSnapshot {
            info: WorldInfo {
                entity_id: 17,
                hardcore: false,
                // a MOCK layout (one bare section) — NOT vanilla-shaped, so
                // it must not claim the vanilla name: the built-in
                // dimension table now answers a bare "minecraft:overworld"
                // with the real min_y -64 (the skip-sync fallback) and the
                // window would shift under the terrain
                dimensions: vec!["mock:test".to_string()],
                view_distance: 8,
                simulation_distance: 8,
                portal_cooldown: 300,
                current_dimension: "mock:test".to_string(),
            },
            player: PlayerPosition {
                teleport_id: 42,
                x: 56.5,
                y: 64.0,
                z: -27.25,
                dx: 0.0,
                dy: 0.0,
                dz: 0.0,
                yaw: 90.0,
                pitch: 0.0,
                flags: 0,
            },
            chunks: vec![ChunkColumn {
                x: 3,
                z: -2,
                sections: vec![stone_dirt_section()],
                light: ChunkLight::default(),
            }],
            registry: RegistryData::default(),
        }
    }

    #[test]
    fn snapshot_window_origin_centers_the_player_chunk() {
        let p = |x: f64, z: f64| PlayerPosition {
            teleport_id: 0,
            x,
            y: 64.0,
            z,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        };
        // floor before the shift: the negative half-plane stays honest
        assert_eq!(
            snapshot_window_origin(&p(56.5, -27.25), 5),
            (1, -4),
            "player chunk (3,-2) centers the 5x5 window"
        );
        assert_eq!(
            snapshot_window_origin(&p(-0.5, 15.9), 5),
            (-3, -2),
            "floor(-0.5) = -1 -> chunk (-1,0); floor(15.9) = 15 -> chunk (0,0)"
        );
        assert_eq!(snapshot_window_origin(&p(0.0, 0.0), 5), (-2, -2));
    }

    #[test]
    fn materialize_snapshot_builds_the_player_centered_join_world() {
        // player at (56.5, -27.25) -> chunk (3,-2) -> origin (1,-4): the
        // mock column sits at grid chunk (2,2)
        let world = materialize_snapshot_view(join_snapshot(), 5, example_mapper).world;
        assert_eq!(world.chunks_per_side, 5);
        assert_eq!(world.get(32, 0, 32), STONE, "stone of column (3,-2)");
        assert_eq!(world.get(35, 1, 34), DIRT, "dirt at column-local (3,1,2)");
        // the REAL generated mapper resolves the mock's ids too — the
        // mock's example ids (1=stone, 10=dirt) coincide with the real
        // registry facts, and the mapper now proves it from the table
        let real_world = materialize_snapshot_view(join_snapshot(), 5, runtime_mapper).world;
        assert_eq!(real_world.get(32, 0, 32), STONE, "stone through the generated table");
        assert_eq!(real_world.get(35, 1, 34), DIRT, "dirt through the generated table");
    }

    /// THE WIRE'S OWN DIAL THE MATERIALIZED WORLD WEARS (javap 26.2
    /// `handleChangeDifficulty` — the levelData pair the packet banks,
    /// the materialize walk the model's wire bank reads): the absent
    /// packet the default Normal word wears, the packet's pair the
    /// World's difficulty + lock answers (the idMapper's reverse walk
    /// the of_id lane keeps).
    #[test]
    fn materialize_wears_the_wires_own_difficulty_dial() {
        let mut model = WorldModel::new();
        // the absent lane (no packet ever arrived — the join's world
        // before the server's first sync): the vanilla ClientLevelData's
        // own default NORMAL the honest word keeps
        let world = materialize(&model, (0, 0), 1, 0, runtime_mapper);
        assert_eq!(
            world.difficulty,
            crate::difficulty::Difficulty::Normal,
            "the absent packet the default Normal word wears"
        );
        assert!(
            !world.difficulty_locked,
            "the absent packet the unlocked world keeps"
        );
        // the packet's pair lands (the server's Peaceful + locked word —
        // the byId table's reverse walk the materialize speaks)
        assert!(model.apply(PlayEvent::ChangeDifficulty(
            mc_protocol::play::ChangeDifficultyWord { difficulty: 0, locked: true }
        )));
        let world = materialize(&model, (0, 0), 1, 0, runtime_mapper);
        assert_eq!(
            world.difficulty,
            crate::difficulty::Difficulty::Peaceful,
            "the wire's Peaceful id the of_id walk answers"
        );
        assert!(
            world.difficulty_locked,
            "the wire's locked bit the materialized World wears"
        );
    }

    /// The join milestone shaped like the e2e mock's AND like a real
    /// overworld join: the registry knowledge (overworld min_y -64) plus
    /// a vanilla-shaped column — 7 air sections below, the stone/dirt
    /// section at index 7, so the terrain sits at world y 48..63 right
    /// under the teleport's feet y 64 (the player-anchored window then
    /// shows the surface, not deepslate).
    fn surface_snapshot() -> WorldSnapshot {
        let mut snap = join_snapshot();
        // a REAL overworld join: the vanilla dimension name rides with the
        // synced vanilla layout (the base fixture's mock name would not
        // resolve through this table)
        snap.info.dimensions = vec!["minecraft:overworld".to_string()];
        snap.info.current_dimension = "minecraft:overworld".to_string();
        snap.registry = RegistryData {
            command_argument_types: Vec::new(),
            jukebox_songs: Vec::new(),
            chat_types: Vec::new(),
            dimension_types: vec![mc_protocol::DimensionTypeEntry {
                name: "minecraft:overworld".to_string(),
                min_y: -64,
                height: 384,
                default_clock: Some("minecraft:overworld".into()),
                timelines: None,
            ambient_light_color: None,
            skybox: None,
            fog_start_distance: None,
            fog_end_distance: None,
            cloud_fog_end_distance: None,
            block_light_tint: None,
            sky_light_color: None,
            sky_light_factor: None,
            night_vision_color: None,
            }],
            biomes: Vec::new(),
            biome_tags: Vec::new(),
            world_clocks: Vec::new(),
            entity_types: Vec::new(),
            entity_type_tags: Vec::new(),
            sound_events: Vec::new(),
            chicken_variants: Vec::new(),
            pig_variants: Vec::new(),
            cow_variants: Vec::new(),
            chicken_sound_variants: Vec::new(),
            pig_sound_variants: Vec::new(),
            cow_sound_variants: Vec::new(),
            timelines: Vec::new(),
            timeline_tags: Vec::new(),
        };
        snap.chunks[0].sections = (0..7)
            .map(|_| air_section())
            .chain(std::iter::once(stone_dirt_section()))
            .collect();
        snap
    }

    #[test]
    fn live_view_first_refresh_equals_the_one_shot_snapshot_view() {
        // the live view's FIRST refresh is exactly the one-shot snapshot
        // view: same window decisions, same grid, same pose — going live
        // never changes the join frame's shape (the pixel contract of the
        // first world screen survives the live view switch bit for bit)
        let snap = surface_snapshot();
        let one_shot = materialize_snapshot_view(snap.clone(), 5, example_mapper);
        let live = LiveView::from_snapshot(snap, 5);
        let first = live.refresh(example_mapper);
        assert_eq!(first.world.chunks_per_side, one_shot.world.chunks_per_side);
        assert_eq!(
            first.world.chunks, one_shot.world.chunks,
            "bit-identical grid: the live model's first refresh IS the snapshot"
        );
        let (a, b) = (first.camera.expect("pose"), one_shot.camera.expect("pose"));
        assert_eq!((a.pos.x, a.pos.y, a.pos.z), (b.pos.x, b.pos.y, b.pos.z));
        assert_eq!((a.yaw, a.pitch), (b.yaw, b.pitch));
    }

    #[test]
    fn the_snapshot_view_carries_the_open_container() {
        // the join's own state: no window is open — the container lane
        // rides `None` (the one-shot and the live first refresh agree)
        let snap = surface_snapshot();
        let one_shot = materialize_snapshot_view(snap.clone(), 5, example_mapper);
        assert!(one_shot.container.is_none(), "a fresh join opens no window");
        let mut live = LiveView::from_snapshot(snap, 5);
        assert!(live.refresh(example_mapper).container.is_none());

        // the server opens the chest (window 5, generic_9x3) and fills
        // it — the projection rides EVERY refresh from here on
        live.apply(PlayEvent::ScreenOpened(mc_protocol::play::OpenScreen {
            container_id: 5,
            menu_type_id: crate::world_model::MENU_TYPE_CHEST, // generic_9x3, the chest
            title_nbt: vec![0x0A, 0x00],
        }));
        live.apply(PlayEvent::ContainerFilled(mc_protocol::play::ContainerContent {
            container_id: 5,
            state_id: 11,
            items: vec![
                mc_protocol::play::ItemStack {
                    count: 3,
                    item_id: 745,
                    patch: mc_protocol::play::ComponentPatch::default(),
                },
                mc_protocol::play::ItemStack {
                    count: 0,
                    item_id: 0,
                    patch: mc_protocol::play::ComponentPatch::default(),
                },
            ],
            carried_item: mc_protocol::play::ItemStack {
                count: 9,
                item_id: 33,
                patch: mc_protocol::play::ComponentPatch::default(),
            },
        }));
        let view = live.refresh(example_mapper);
        let c = view.container.expect("the open window rides the view");
        assert_eq!(c.id, 5);
        assert_eq!(c.menu_type_id, 2, "the chest's menu id rides verbatim");
        assert_eq!(c.slots, vec![(745, 3), (0, 0)], "the store's slots, verbatim pairs");
        assert_eq!(c.carried, (33, 9), "the cursor stack rides the projection");

        // the store DROPS (the Container Close): the lane closes — the
        // next refresh reports no window, the screen side's cue
        live.apply(PlayEvent::ContainerClosed(mc_protocol::play::ContainerClose {
            container_id: 5,
        }));
        assert!(live.refresh(example_mapper).container.is_none(), "the close lands");
    }

    #[test]
    fn the_snapshot_view_extracts_the_bundle_rows() {
        // the set-slot sync's projection: the slots whose component
        // patch carries the `bundle_contents` value ride the view's
        // bundle_rows — the menu slot id keyed with the entries'
        // (id, count) pairs in wire order; the plain slots and the
        // absence of the component stay rowless
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        live.apply(PlayEvent::ScreenOpened(mc_protocol::play::OpenScreen {
            container_id: 5,
            menu_type_id: crate::world_model::MENU_TYPE_CHEST,
            title_nbt: vec![0x0A, 0x00],
        }));
        let bundle = mc_registry::item_id_by_name("bundle").expect("the bundle the table keeps");
        let bundle_patch = mc_protocol::play::ComponentPatch {
            added: vec![(
                mc_protocol::play::data_component_types::BUNDLE_CONTENTS,
                mc_protocol::play::ComponentValue::BundleContents(vec![
                    mc_protocol::play::BundleEntry {
                        item_id: 926,
                        count: 12,
                        patch: mc_protocol::play::ComponentPatch::default(),
                    },
                    mc_protocol::play::BundleEntry {
                        item_id: 921,
                        count: 5,
                        patch: mc_protocol::play::ComponentPatch::default(),
                    },
                ]),
            )],
            removed: Vec::new(),
        };
        let empty_bundle_patch = mc_protocol::play::ComponentPatch {
            added: vec![(
                mc_protocol::play::data_component_types::BUNDLE_CONTENTS,
                mc_protocol::play::ComponentValue::BundleContents(Vec::new()),
            )],
            removed: Vec::new(),
        };
        let stack = |count, item_id, patch| mc_protocol::play::ItemStack {
            count,
            item_id,
            patch,
        };
        live.apply(PlayEvent::ContainerFilled(mc_protocol::play::ContainerContent {
            container_id: 5,
            state_id: 11,
            items: vec![
                stack(0, 0, Default::default()), // the empty grid heads
                stack(0, 0, Default::default()),
                stack(0, 0, Default::default()),
                stack(0, 0, Default::default()),
                stack(1, bundle, bundle_patch),   // slot 4: the loaded bundle
                stack(7, 745, Default::default()), // slot 5: the plain stack
                stack(1, bundle, empty_bundle_patch), // slot 6: the EMPTY bundle
            ],
            carried_item: stack(0, 0, Default::default()),
        }));
        let view = live.refresh(example_mapper);
        let c = view.container.expect("the open window rides the view");
        assert_eq!(
            c.bundle_rows,
            vec![(4, vec![(926, 12), (921, 5)]), (6, Vec::new())],
            "the bundle-bearing slots the extraction keys, wire order"
        );
    }

    #[test]
    fn the_window0_store_projection_rides_the_view() {
        // the player's OWN inventory window: the store the window-0
        // sync feeds projects BOTH lanes — the slots keyed by the
        // menu id (the index IS the id, the never-spoken tail the
        // (0, 0) emptiness keeps) and the bundle rows the patches
        // carry (the same extraction the chest lane speaks)
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        let bundle = mc_registry::item_id_by_name("bundle").expect("the bundle the table keeps");
        let bundle_patch = mc_protocol::play::ComponentPatch {
            added: vec![(
                mc_protocol::play::data_component_types::BUNDLE_CONTENTS,
                mc_protocol::play::ComponentValue::BundleContents(vec![
                    mc_protocol::play::BundleEntry {
                        item_id: 926,
                        count: 12,
                        patch: mc_protocol::play::ComponentPatch::default(),
                    },
                ]),
            )],
            removed: Vec::new(),
        };
        let stack = |count, item_id, patch| mc_protocol::play::ItemStack {
            count,
            item_id,
            patch,
        };
        // the window-0 full snapshot: the loaded bundle rides the
        // main grid's second cell (menu id 10), a plain stack the
        // first cell (menu id 9) — the InventoryMenu numbering, the
        // never-spoken heads the empty pairs keep
        let mut items = vec![stack(0, 0, Default::default()); 9];
        items.push(stack(7, 745, Default::default())); // slot 9: the plain stack
        items.push(stack(1, bundle, bundle_patch)); // slot 10: the loaded bundle
        live.apply(PlayEvent::ContainerFilled(mc_protocol::play::ContainerContent {
            container_id: crate::world_model::INVENTORY_WINDOW_ID,
            state_id: 3,
            items,
            carried_item: stack(0, 0, Default::default()),
        }));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.inventory_slots[9],
            (745, 7),
            "the plain stack the menu id keys"
        );
        assert_eq!(
            view.inventory_slots[10],
            (bundle, 1),
            "the bundle the menu id keys"
        );
        assert_eq!(
            view.inventory_slots[40],
            (0, 0),
            "the never-spoken tail the emptiness keeps"
        );
        assert_eq!(
            view.inventory_bundles,
            vec![(10, vec![(926, 12)])],
            "the bundle rows the patches carry"
        );
    }

    #[test]
    fn the_window0_potion_kinds_projection_rides_the_view() {
        // the wire's potion stacks the patch's POTION_CONTENTS the
        // kind answers: the window-0 store the SAME projection the
        // slots wear — the kinded stack the menu id the seat keeps,
        // the plain stack the NONE the absent component keeps, the
        // EMPTY-optional potion (the false byte the potion field
        // speaks) the same NONE keeps, the hotbar row's seats the
        // menu ids 36..45 the array wears
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        let potion = mc_registry::item_id_by_name("potion").expect("the potion the table keeps");
        let potion_patch = |potion_id: Option<i32>| mc_protocol::play::ComponentPatch {
            added: vec![(
                mc_protocol::play::data_component_types::POTION_CONTENTS,
                mc_protocol::play::ComponentValue::PotionContents(
                    mc_protocol::play::PotionContents {
                        potion: potion_id,
                        custom_color: None,
                        custom_effects: Vec::new(),
                        custom_name: None,
                    },
                ),
            )],
            removed: Vec::new(),
        };
        let stack = |count, item_id, patch| mc_protocol::play::ItemStack {
            count,
            item_id,
            patch,
        };
        // slot 9 the STRONG SWIFTNESS seat (kind 15 the bootstrap
        // row), slot 10 the plain stack (the absent component), slot
        // 11 the EMPTY-optional potion, slot 38 the hotbar's kinded
        // row — the InventoryMenu numbering, the never-spoken heads
        // the empty pairs keep
        let mut items = vec![stack(0, 0, Default::default()); 9];
        items.push(stack(1, potion, potion_patch(Some(15))));
        items.push(stack(7, 745, Default::default()));
        items.push(stack(1, potion, potion_patch(None)));
        while items.len() < 38 {
            items.push(stack(0, 0, Default::default()));
        }
        items.push(stack(1, potion, potion_patch(Some(15))));
        live.apply(PlayEvent::ContainerFilled(
            mc_protocol::play::ContainerContent {
                container_id: crate::world_model::INVENTORY_WINDOW_ID,
                state_id: 3,
                items,
                carried_item: stack(0, 0, Default::default()),
            },
        ));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.inventory_slots[9],
            (potion, 1),
            "the kinded potion the menu id keys"
        );
        assert_eq!(
            view.inventory_potion_kinds[9], 15,
            "the strong swiftness row the patch's own seat"
        );
        assert_eq!(
            view.inventory_potion_kinds[10],
            crate::brewing_sim::POTION_KIND_NONE,
            "the plain stack the absent component the NONE keeps"
        );
        assert_eq!(
            view.inventory_potion_kinds[11],
            crate::brewing_sim::POTION_KIND_NONE,
            "the EMPTY optional the false byte the same NONE keeps"
        );
        assert_eq!(
            view.inventory_potion_kinds[38], 15,
            "the hotbar row's seat the menu id keys"
        );
        assert_eq!(
            view.inventory_potion_kinds[40],
            crate::brewing_sim::POTION_KIND_NONE,
            "the never-spoken tail the NONE keeps"
        );
    }

    #[test]
    fn the_carried_cursor_potion_kind_rides_the_view() {
        // the autopush-344 round — the Set Content packet's carriedItem
        // the patch the SAME walk the slots wear: the kinded carried
        // stack the cursor's own kind answers, the plain carried the
        // NONE the absent component keeps, the EMPTY-optional potion
        // (the false byte the potion field speaks) the same NONE
        // keeps, and the EMPTY cursor the NONE the silence keeps
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        let potion = mc_registry::item_id_by_name("potion").expect("the potion the table keeps");
        let potion_patch = |potion_id: Option<i32>| mc_protocol::play::ComponentPatch {
            added: vec![(
                mc_protocol::play::data_component_types::POTION_CONTENTS,
                mc_protocol::play::ComponentValue::PotionContents(
                    mc_protocol::play::PotionContents {
                        potion: potion_id,
                        custom_color: None,
                        custom_effects: Vec::new(),
                        custom_name: None,
                    },
                ),
            )],
            removed: Vec::new(),
        };
        let stack = |count, item_id, patch| mc_protocol::play::ItemStack {
            count,
            item_id,
            patch,
        };
        // the carried cursor the STRONG SWIFTNESS seat rides (kind 15
        // the bootstrap row the slots' own test wears), the slots all
        // plain — the cursor the only kinded seat the walk reads
        let mut items = vec![stack(0, 0, Default::default()); 9];
        items.push(stack(7, 745, Default::default()));
        while items.len() < 46 {
            items.push(stack(0, 0, Default::default()));
        }
        live.apply(PlayEvent::ContainerFilled(
            mc_protocol::play::ContainerContent {
                container_id: crate::world_model::INVENTORY_WINDOW_ID,
                state_id: 3,
                items,
                carried_item: stack(1, potion, potion_patch(Some(15))),
            },
        ));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.inventory_carried,
            (potion, 1),
            "the carried pair the projection keys"
        );
        assert_eq!(
            view.inventory_carried_potion_kind, 15,
            "the carried potion the patch's own kind answers"
        );
        // the kindless carried: the plain stack the cursor holds — the
        // absent component the NONE keeps
        live.apply(PlayEvent::ContainerFilled(
            mc_protocol::play::ContainerContent {
                container_id: crate::world_model::INVENTORY_WINDOW_ID,
                state_id: 4,
                items: vec![stack(7, 745, Default::default()); 46],
                carried_item: stack(3, 745, Default::default()),
            },
        ));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.inventory_carried_potion_kind,
            crate::brewing_sim::POTION_KIND_NONE,
            "the plain carried the absent component the NONE keeps"
        );
        // the EMPTY-optional potion: the false byte the potion field
        // speaks — the same NONE the optional's own silence keeps
        live.apply(PlayEvent::ContainerFilled(
            mc_protocol::play::ContainerContent {
                container_id: crate::world_model::INVENTORY_WINDOW_ID,
                state_id: 5,
                items: vec![stack(7, 745, Default::default()); 46],
                carried_item: stack(1, potion, potion_patch(None)),
            },
        ));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.inventory_carried_potion_kind,
            crate::brewing_sim::POTION_KIND_NONE,
            "the EMPTY optional the false byte the same NONE keeps"
        );
        // the EMPTY cursor: the silence the NONE keeps
        live.apply(PlayEvent::ContainerFilled(
            mc_protocol::play::ContainerContent {
                container_id: crate::world_model::INVENTORY_WINDOW_ID,
                state_id: 6,
                items: vec![stack(7, 745, Default::default()); 46],
                carried_item: stack(0, 0, Default::default()),
            },
        ));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.inventory_carried_potion_kind,
            crate::brewing_sim::POTION_KIND_NONE,
            "the empty cursor the silence keeps"
        );
    }

    #[test]
    fn live_view_streams_chunks_and_follows_the_player() {
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        // the join view: the mock column at grid chunk (2,2), stone at
        // (32, 0, 32) (world y 48 = feet 64 - anchor 16), pose from
        // teleport 42
        let view = live.refresh(example_mapper);
        assert_eq!(view.world.get(32, 0, 32), STONE);
        let cam0 = view.camera.expect("join pose");
        assert_eq!(cam0.pos.x, 56.5 - 16.0, "grid x over origin (1,-4)");

        // a second column streams in NEXT DOOR (chunk (3,-1) -> grid
        // (2,3)): the SAME model absorbs it, the refreshed window shows it
        let second_col = ChunkColumn {
            x: 3,
            z: -1,
            sections: (0..7)
                .map(|_| air_section())
                .chain(std::iter::once(stone_dirt_section()))
                .collect(),
            light: ChunkLight::default(),
        };
        assert!(live.apply(PlayEvent::Chunk(second_col)));
        let w = live.refresh(example_mapper).world;
        assert_eq!(w.get(32, 0, 32), STONE, "the join column is still there");
        assert_eq!(w.get(32, 0, 48), STONE, "the streamed column landed next door");

        // an unload drops it again — the model is the CURRENT world
        assert!(live.apply(PlayEvent::UnloadChunk { x: 3, z: -1 }));
        assert_eq!(live.refresh(example_mapper).world.get(32, 0, 48), AIR);

        // probes never dirty the view (nothing world-state-shaped arrived)
        assert!(!live.apply(PlayEvent::KeepAlive(3)));
        assert!(!live.apply(PlayEvent::ChunkBatch));

        // a new teleport re-anchors the window AND the pose: the player
        // moves one chunk east (x 56.5 -> 72.5, chunk 3 -> 4) — the
        // window origin slides to (2,-4), the join column moves to grid
        // chunk (1,2) and the camera rides the server's new pose
        assert!(live.apply(PlayEvent::Position(PlayerPosition {
            teleport_id: 43,
            x: 72.5,
            y: 64.0,
            z: -27.25,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw: 180.0,
            pitch: 0.0,
            flags: 0,
        })));
        let view = live.refresh(example_mapper);
        assert_eq!(
            view.world.get(16, 0, 32),
            STONE,
            "the join column slid one grid chunk west with the window"
        );
        let cam = view.camera.expect("the pose follows the teleport");
        assert_eq!(cam.pos.x, 72.5 - 32.0, "grid x over the NEW origin (2,-4)");
        assert_eq!(
            cam.yaw,
            180.0f32.to_radians() + std::f32::consts::PI,
            "the server's new look direction"
        );
    }

    #[test]
    fn snapshot_view_carries_the_biome_at_the_player() {
        // the synced biome table (ids 0/1) + the player's section
        // (index 8, world y 64..79): the player's cell (2,0,1) — local
        // x 8, z 5, y row 0 — carries swamp (id 1), everything else
        // plains (id 0)
        let mut cells = [0u32; 64];
        cells[6] = 1;
        let mut snap = surface_snapshot();
        snap.registry.biomes = vec![biome_entry("minecraft:plains"), biome_entry("minecraft:swamp")];
        snap.chunks[0].sections.push(biome_cells_section(&[0, 1], &cells));
        // the one-shot materialize fills the SAME field (the join
        // worker's milestone ship reads it)
        let one_shot = materialize_snapshot_view(snap.clone(), 5, example_mapper);
        assert_eq!(
            one_shot.biome.as_deref(),
            Some("minecraft:swamp"),
            "the biome at the teleport's feet, through the synced names"
        );
        let mut live = LiveView::from_snapshot(snap, 5);
        let first = live.refresh(example_mapper);
        assert_eq!(first.biome, one_shot.biome, "first refresh == one-shot, biome too");
        // four blocks up: the NEXT y cell (local y 6 -> cell row 1) —
        // the biome follows the pose like the window and the camera do
        let pose = live.model.player.clone().expect("pose");
        assert!(live.apply(PlayEvent::Position(PlayerPosition {
            teleport_id: 43,
            y: 70.0,
            ..pose
        })));
        let second = live.refresh(example_mapper);
        assert_eq!(
            second.biome.as_deref(),
            Some("minecraft:plains"),
            "a new teleport re-reads the biome at the new pose"
        );
        // the synced names gone: the model is in the SKIP-SYNC state —
        // the bare vanilla id 0 now walks the BUILT-IN wire order and
        // names badlands, the same fallback the tint quads ride. The
        // honest None survives for ids the vanilla order never names and
        // for syncs that DID arrive (world_model pins both).
        live.model.registry.biomes.clear();
        assert_eq!(
            live.refresh(example_mapper).biome.as_deref(),
            Some("minecraft:badlands"),
            "the skip-sync fallback names the bare vanilla wire id"
        );
    }

    /// The first-person hand's lane: the store's SELECTED hotbar stack
    /// rides the view — the filled-but-not-selected slots do not, the
    /// selection's move re-reads the slice, the empty slot is the bare
    /// arm's None.
    #[test]
    fn the_selected_hotbar_rides_the_view_as_the_held_stack() {
        use mc_protocol::play::{parse_set_container_slot, parse_set_held_slot};
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        // the store silent: the bare arm
        assert_eq!(live.refresh(example_mapper).held, None);
        // a diamond lands at the hotbar's slot 3 (the USE_ROW's window
        // numbering 39) — but the selection still sits at slot 0
        let mut p = Vec::new();
        write_varint(&mut p, clientbound::CONTAINER_SET_SLOT);
        write_varint(&mut p, 0); // window 0 — the player's inventory
        write_varint(&mut p, 1); // state id
        p.extend_from_slice(&(USE_ROW_SLOT_START as i16 + 3).to_be_bytes());
        write_varint(&mut p, 12); // the count
        write_varint(&mut p, 926); // the diamond's wire id
        write_varint(&mut p, 0); // patch: none added
        write_varint(&mut p, 0); // patch: none removed
        let s = parse_set_container_slot(&p).unwrap();
        assert!(live.apply(PlayEvent::ContainerSlotSet(s)));
        assert_eq!(
            live.refresh(example_mapper).held,
            None,
            "filled but not selected — the hand does not guess"
        );
        // the selection moves to slot 3: the diamond rides the view
        let mut p = Vec::new();
        write_varint(&mut p, clientbound::SET_HELD_SLOT);
        write_varint(&mut p, 3);
        let s = parse_set_held_slot(&p).unwrap();
        assert!(live.apply(PlayEvent::HeldSlotSet(s)));
        assert_eq!(live.refresh(example_mapper).held, Some((926, 12)));
        // the selection moves to the EMPTY slot 4: the bare arm returns
        let mut p = Vec::new();
        write_varint(&mut p, clientbound::SET_HELD_SLOT);
        write_varint(&mut p, 4);
        let s = parse_set_held_slot(&p).unwrap();
        assert!(live.apply(PlayEvent::HeldSlotSet(s)));
        assert_eq!(live.refresh(example_mapper).held, None);
    }

    /// The HUD's lane: the store's WHOLE hotbar row rides the view —
    /// verbatim in the inventory window's own order (never re-ordered
    /// by the selection: the highlight is the highlight's business),
    /// the never-spoken tail the `(0, 0)` emptiness, and a clearing
    /// Set Slot updates the row in place.
    #[test]
    fn the_hotbar_row_rides_the_view_for_the_hud() {
        use mc_protocol::play::{parse_set_container_slot, parse_set_held_slot};
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        // the store silent: the all-empty row (the chrome-only HUD)
        assert_eq!(live.refresh(example_mapper).hotbar, [(0, 0); 9]);
        // the wire speaks: an apple lands at hotbar slot 0 (the USE_ROW's
        // window numbering 36), a diamond at slot 3 (39) — the row reads
        // them at their OWN indexes while the selection still sits at 0
        for (window_slot, wire_id, count) in
            [(USE_ROW_SLOT_START, 921i32, 5i32), (USE_ROW_SLOT_START + 3, 926, 12)]
        {
            let mut p = Vec::new();
            write_varint(&mut p, clientbound::CONTAINER_SET_SLOT);
            write_varint(&mut p, 0); // window 0 — the player's inventory
            write_varint(&mut p, 1); // state id
            p.extend_from_slice(&(window_slot as i16).to_be_bytes());
            write_varint(&mut p, count);
            write_varint(&mut p, wire_id);
            write_varint(&mut p, 0); // patch: none added
            write_varint(&mut p, 0); // patch: none removed
            let s = parse_set_container_slot(&p).unwrap();
            assert!(live.apply(PlayEvent::ContainerSlotSet(s)));
        }
        let row = live.refresh(example_mapper).hotbar;
        assert_eq!(row[0], (921, 5), "the apple at its own index");
        assert_eq!(row[3], (926, 12), "the diamond at its own index");
        assert_eq!(row[8], (0, 0), "the never-spoken tail stays empty");
        // the selection moves to slot 3: the ROW DOES NOT MOVE — the
        // highlight is the selection's own business (the held lane's
        // test pins the hand's re-read; the HUD's order is the store's)
        let mut p = Vec::new();
        write_varint(&mut p, clientbound::SET_HELD_SLOT);
        write_varint(&mut p, 3);
        let s = parse_set_held_slot(&p).unwrap();
        assert!(live.apply(PlayEvent::HeldSlotSet(s)));
        let row = live.refresh(example_mapper).hotbar;
        assert_eq!(row[0], (921, 5));
        assert_eq!(row[3], (926, 12));
        // a clearing Set Slot empties the diamond's seat in place
        let mut p = Vec::new();
        write_varint(&mut p, clientbound::CONTAINER_SET_SLOT);
        write_varint(&mut p, 0); // window 0
        write_varint(&mut p, 2); // state id
        p.extend_from_slice(&((USE_ROW_SLOT_START + 3) as i16).to_be_bytes());
        write_varint(&mut p, 0); // the wire's own emptiness
        write_varint(&mut p, 0);
        write_varint(&mut p, 0);
        write_varint(&mut p, 0);
        let s = parse_set_container_slot(&p).unwrap();
        assert!(live.apply(PlayEvent::ContainerSlotSet(s)));
        let row = live.refresh(example_mapper).hotbar;
        assert_eq!(row[3], (0, 0), "the cleared slot empties in place");
        assert_eq!(row[0], (921, 5), "the rest of the row stands");
    }

    #[test]
    fn live_view_respawn_crosses_the_dimension() {
        // the vanilla crossing: Respawn re-pins the layout (the nether's
        // min_y 0), DROPS the old dimension's level (the columns clear —
        // overworld blocks re-read under the nether min_y would be pure
        // fiction) and the window truthfully shows air until the new
        // dimension's own chunks stream in, which then anchor on the new
        // pose — the full arc, the same model the screen renders
        let mut snap = surface_snapshot();
        snap.registry.dimension_types.push(mc_protocol::DimensionTypeEntry {
            name: "minecraft:the_nether".to_string(),
            min_y: 0,
            height: 256,
            default_clock: None,
            timelines: None,
        ambient_light_color: None,
        skybox: None,
        fog_start_distance: None,
        fog_end_distance: None,
        cloud_fog_end_distance: None,
        block_light_tint: None,
        sky_light_color: None,
        sky_light_factor: None,
        night_vision_color: None,
        });
        // the synced biome table BOTH dimensions share (a real vanilla
        // server streams the whole worldgen/biome registry): plains 0,
        // crimson_forest 1 — and the player's own overworld section
        // (world y 64..79) carries the overworld biome's cells
        snap.registry.biomes = vec![
            biome_entry("minecraft:plains"),
            biome_entry("minecraft:crimson_forest"),
        ];
        snap.chunks[0]
            .sections
            .push(biome_cells_section(&[0], &[0u32; 64]));
        let mut live = LiveView::from_snapshot(snap, 5);
        // the overworld join view stands (stone at grid y 0, feet-anchored)
        // and the biome at the player's feet is the spawn biome's NAME
        let join = live.refresh(example_mapper);
        assert_eq!(join.world.get(32, 0, 32), STONE);
        assert_eq!(
            join.biome.as_deref(),
            Some("minecraft:plains"),
            "the overworld biome resolves through the synced names"
        );
        assert_eq!(live.model.min_y, Some(-64));
        assert_eq!(live.model.loaded_chunks(), 1);
        // THE CROSSING: Respawn to the nether
        assert!(live.apply(PlayEvent::Respawn(SpawnInfo {
            dimension_type_id: 1,
            dimension: "minecraft:the_nether".to_string(),
            portal_cooldown: 60,
        })));
        assert_eq!(live.model.min_y, Some(0), "the nether layout re-pins");
        assert_eq!(live.model.loaded_chunks(), 0, "the overworld level dropped");
        let mid = live.refresh(example_mapper);
        assert!(
            mid.world.chunks.iter().all(|c| c.iter().all(|&b| b == AIR)),
            "the mid-transition window is honestly all air (the loading state)"
        );
        assert!(mid.biome.is_none(), "no biome without a loaded column");
        // the nether's own chunk + spawn teleport land: the window
        // re-anchors on the NEW dimension — the stone at nether world 0
        // sits at grid y 0 again (feet 0, anchor 0 through the clamp)
        assert!(live.apply(PlayEvent::Chunk(ChunkColumn {
            x: 3,
            z: -2,
            sections: vec![stone_dirt_section()],
            light: ChunkLight::default(),
        })));
        assert!(live.apply(PlayEvent::Position(PlayerPosition {
            teleport_id: 44,
            x: 56.5,
            y: 0.0,
            z: -27.25,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw: 90.0,
            pitch: 0.0,
            flags: 0,
        })));
        let nether = live.refresh(example_mapper);
        assert_eq!(
            nether.world.get(32, 0, 32),
            STONE,
            "the nether column under the nether min_y, feet-anchored like the join"
        );
        let cam = nether.camera.expect("the nether pose drives the camera");
        assert_eq!(cam.pos.y, PLAYER_EYE_HEIGHT, "feet world 0, base 0, the standing eye");
        assert_eq!(
            nether.biome.as_deref(),
            Some("minecraft:crimson_forest"),
            "the crossing resolves the NETHER's own biome at the new pose — \
             the shipped change re-fires the music situation (screens layer)"
        );
    }

    #[test]
    fn live_view_without_a_pose_materializes_the_honest_window() {
        // no teleport ever arrived: the deterministic window (origin
        // 0,0), the layout-known y base or column-local 0, NO camera —
        // the honest state, never a guess
        let mut live = LiveView::from_snapshot(surface_snapshot(), 5);
        live.model.player = None; // the model field is pub: tests may strip the pose
        let view = live.refresh(example_mapper);
        assert!(view.camera.is_none(), "no pose known, no pose shipped");
        assert!(view.biome.is_none(), "no pose known, no biome shipped");
        // origin (0,0) covers chunks 0..=4 / 0..=4 — the join column at
        // (3,-2) is OUTSIDE it: the window is honestly all air
        assert!(view
            .world
            .chunks
            .iter()
            .all(|c| c.iter().all(|&b| b == AIR)));
    }

    /// The pickup prediction's semantics table — the vanilla
    /// `AbstractContainerMenu.doClick` PICKUP (button 0) over the
    /// believed (item_id, count) pairs: place, pick up, merge-to-ceiling,
    /// the full-slot refusal, the swap, and the both-empty no-op. These
    /// are the LOCAL belief's laws (the server's corrections replace it
    /// wholesale — the container lane's own contract).
    #[test]
    fn the_pickup_prediction_rides_the_vanilla_table() {
        // both empty — nothing to do
        assert_eq!(predict_pickup((0, 0), (0, 0)), ((0, 0), (0, 0)));
        // an empty cursor picks up the whole stack
        assert_eq!(predict_pickup((926, 12), (0, 0)), ((0, 0), (926, 12)));
        // a held stack places whole into an empty slot
        assert_eq!(predict_pickup((0, 0), (926, 12)), ((926, 12), (0, 0)));
        // the same item merges up to the ceiling — the remainder rides
        assert_eq!(predict_pickup((926, 60), (926, 12)), ((926, 64), (926, 8)));
        // the merge that empties the cursor is the (0, 0) sentinel
        assert_eq!(predict_pickup((926, 60), (926, 4)), ((926, 64), (0, 0)));
        // a full slot takes nothing (the vanilla pickup's own refusal)
        assert_eq!(predict_pickup((926, 64), (926, 5)), ((926, 64), (926, 5)));
        // different items swap
        assert_eq!(predict_pickup((926, 12), (921, 3)), ((921, 3), (926, 12)));
        // the ceiling is the default 64 — the component-carried true
        // maxes are the store's future lanes (the doc's own honesty)
        assert_eq!(ITEM_MAX_STACK_DEFAULT, 64);
    }

    /// THE STACK CEILING'S OWN TABLE (javap 26.2 `Items.<clinit>` —
    /// the jar's `getMaxStackSize` law the clinit walk banks): the
    /// eggs and the snowball and the pearl and the signs the SIXTEEN
    /// keep, the tools and the armor and the filled buckets and the
    /// boats and the minecarts the ONE speak, the plain cargo the 64
    /// default wears — and the merges and the quick-moves the
    /// ceilings obey (the egg the 16 caps).
    #[test]
    fn the_stack_ceiling_the_item_law_wears() {
        // THE SIXTEEN FAMILY (the clinit's own stacksTo(16) pairing)
        let egg = mc_registry::item_id_by_name("egg").expect("the egg the wire order carries");
        assert_eq!(item_max_stack(egg), 16);
        let snowball =
            mc_registry::item_id_by_name("snowball").expect("the snowball the order carries");
        assert_eq!(item_max_stack(snowball), 16);
        let pearl =
            mc_registry::item_id_by_name("ender_pearl").expect("the pearl the order carries");
        assert_eq!(item_max_stack(pearl), 16);
        let bucket =
            mc_registry::item_id_by_name("bucket").expect("the bucket the order carries");
        assert_eq!(item_max_stack(bucket), 16);
        let sign = mc_registry::item_id_by_name("oak_sign").expect("the sign the order carries");
        assert_eq!(item_max_stack(sign), 16);
        let hanging = mc_registry::item_id_by_name("oak_hanging_sign")
            .expect("the hanging sign the order carries");
        assert_eq!(item_max_stack(hanging), 16);
        let armor_stand = mc_registry::item_id_by_name("armor_stand")
            .expect("the stand the order carries");
        assert_eq!(item_max_stack(armor_stand), 16);
        let honey = mc_registry::item_id_by_name("honey_bottle")
            .expect("the bottle the order carries");
        assert_eq!(item_max_stack(honey), 16);
        let written = mc_registry::item_id_by_name("written_book")
            .expect("the book the order carries");
        assert_eq!(item_max_stack(written), 16);

        // THE ONE FAMILY (the durability body's own 1 + the helper
        // families the tool and armor walks carry)
        for name in [
            "diamond_pickaxe",
            "netherite_sword",
            "iron_axe",
            "stone_shovel",
            "golden_hoe",
            "diamond_helmet",
            "leather_chestplate",
            "elytra",
            "shield",
            "bow",
            "crossbow",
            "trident",
            "mace",
            "fishing_rod",
            "shears",
            "flint_and_steel",
            "water_bucket",
            "lava_bucket",
            "milk_bucket",
            "minecart",
            "oak_boat",
            "potion",
            "saddle",
            "cake",
            "bundle",
            "totem_of_undying",
            "writable_book",
            "enchanted_book",
        ] {
            let id = mc_registry::item_id_by_name(name)
                .unwrap_or_else(|| panic!("{name} the wire order carries"));
            assert_eq!(item_max_stack(id), 1, "{name} the ONE speaks");
        }

        // THE 64 DEFAULT (the plain cargo the constructor keeps)
        for name in ["stone", "dirt", "iron_ingot", "oak_planks", "compass", "bread"] {
            let id = mc_registry::item_id_by_name(name)
                .unwrap_or_else(|| panic!("{name} the wire order carries"));
            assert_eq!(item_max_stack(id), 64, "{name} the default wears");
        }
        // the unknown id the honest default keeps (the registry's None)
        assert_eq!(item_max_stack(-1), 64);
        assert_eq!(item_max_stack(i32::MAX), 64);

        // THE MERGE OBEYS (the egg the 16 caps — the slot at 10 takes
        // 6, the rest rides the cursor)
        assert_eq!(
            predict_pickup((egg, 10), (egg, 10)),
            ((egg, 16), (egg, 4)),
            "the egg merge the ceiling stops"
        );
        // the full egg slot takes nothing
        assert_eq!(
            predict_pickup((egg, 16), (egg, 5)),
            ((egg, 16), (egg, 5)),
            "the full egg slot the refusal wears"
        );
        // THE QUICK-MOVE OBEYS (the shift the whole stack moves — the
        // egg row the 16 caps, the remainder the first empty speaks)
        let mut slots = vec![(0, 0); 64];
        slots[0] = (egg, 10);
        slots[40] = (egg, 12);
        let changed = predict_quick_move(&slots, 0);
        assert!(
            changed.contains(&(40, (egg, 16))),
            "the egg row the 16 caps: {changed:?}"
        );
        assert!(
            changed.contains(&(0, (0, 0))),
            "the source emptied: {changed:?}"
        );
        assert!(
            changed.contains(&(62, (egg, 6))),
            "the remainder the first empty keeps: {changed:?}"
        );
    }

    /// The right-press prediction's semantics table — the doClick
    /// PICKUP buttonnum != 0 branch over the believed pairs: the
    /// CEILING-half take, the place-one, the move-one, and the
    /// refusals (a different item never swaps on the right press).
    #[test]
    fn the_right_press_prediction_rides_the_vanilla_table() {
        // both empty — nothing to do
        assert_eq!(predict_pickup_right((0, 0), (0, 0)), ((0, 0), (0, 0)));
        // an empty cursor takes the CEILING half: 12 -> 6 + 6
        assert_eq!(predict_pickup_right((926, 12), (0, 0)), ((926, 6), (926, 6)));
        // the odd count rounds UP: 5 -> 3 taken, 2 left
        assert_eq!(predict_pickup_right((926, 5), (0, 0)), ((926, 2), (926, 3)));
        // the single empties the slot
        assert_eq!(predict_pickup_right((926, 1), (0, 0)), ((0, 0), (926, 1)));
        // a held stack places ONE — the last item empties the cursor
        assert_eq!(predict_pickup_right((0, 0), (926, 12)), ((926, 1), (926, 11)));
        assert_eq!(predict_pickup_right((0, 0), (926, 1)), ((926, 1), (0, 0)));
        // the same item with room moves ONE
        assert_eq!(predict_pickup_right((926, 12), (926, 5)), ((926, 13), (926, 4)));
        // the move that empties the cursor is the sentinel
        assert_eq!(predict_pickup_right((926, 12), (926, 1)), ((926, 13), (0, 0)));
        // a different item NEVER swaps on the right press
        assert_eq!(predict_pickup_right((926, 12), (921, 3)), ((926, 12), (921, 3)));
        // a full slot takes nothing
        assert_eq!(predict_pickup_right((926, 64), (926, 5)), ((926, 64), (926, 5)));
    }

    /// The QUICK_MOVE (shift-click) prediction's semantics table — the
    /// doClick third branch over the FULL believed menu: the
    /// grid-to-mirror lane fills from the END (the hotbar first), the
    /// mirror-to-grid lane fills slot 0 forward, the same-item merge
    /// precedes the empty-slot fill, and the cursor never moves.
    #[test]
    fn the_quick_move_prediction_rides_the_vanilla_table() {
        // the empty source: nothing to move, no belief entries
        let m = vec![(0, 0); 63];
        assert!(predict_quick_move(&m, 2).is_empty());
        // the grid -> the mirror, the hotbar first: the empty mirror's
        // first tried slot is the menu's 62 (the fillFromEnd order)
        let mut m = vec![(0, 0); 63];
        m[2] = (926, 30);
        assert_eq!(
            predict_quick_move(&m, 2),
            vec![(2, (0, 0)), (62, (926, 30))],
            "the whole stack rides, the source emptied"
        );
        // the merge pass precedes the empty fill: the same-item stack
        // takes what fits up to the ceiling
        let mut m = vec![(0, 0); 63];
        m[2] = (926, 24);
        m[50] = (926, 40);
        assert_eq!(
            predict_quick_move(&m, 2),
            vec![(2, (0, 0)), (50, (926, 64))],
            "the merge filled the ceiling, no empty slot touched"
        );
        // the merge then the remainder: what the ceiling refused rides
        // the hotbar's last slot (the pass order's own number)
        let mut m = vec![(0, 0); 63];
        m[2] = (926, 50);
        m[50] = (926, 40);
        assert_eq!(
            predict_quick_move(&m, 2),
            vec![(2, (0, 0)), (50, (926, 64)), (62, (926, 26))],
            "the merge, then the remainder's empty fill"
        );
        // a different item is refused by the merge pass — the empty
        // fill takes the whole stack
        let mut m = vec![(0, 0); 63];
        m[2] = (926, 30);
        m[55] = (921, 3);
        assert_eq!(
            predict_quick_move(&m, 2),
            vec![(2, (0, 0)), (62, (926, 30))],
            "the apple's slot untouched"
        );
        // the mirror -> the grid, slot 0 forward: the vanilla's own
        // fillFromEnd=false order
        let mut m = vec![(0, 0); 63];
        m[30] = (921, 12);
        assert_eq!(predict_quick_move(&m, 30), vec![(30, (0, 0)), (0, (921, 12))]);
        // the mirror's merge fills the grid's low slots first
        let mut m = vec![(0, 0); 63];
        m[30] = (921, 12);
        m[5] = (921, 60);
        assert_eq!(
            predict_quick_move(&m, 30),
            vec![(30, (0, 0)), (5, (921, 64)), (0, (921, 8))],
            "the merge into the grid's slot 5, the remainder at slot 0"
        );
        // no room anywhere (every destination slot is a different full
        // item): the stack stays, the belief did not move
        let mut m = vec![(921, 64); 63];
        m[2] = (926, 64);
        assert!(predict_quick_move(&m, 2).is_empty());
        // the overfill cap: the empty slot takes at most the ceiling —
        // the remainder STAYS in the source (the server repairs the
        // store's future component maxes)
        let mut m = vec![(0, 0); 63];
        m[2] = (926, 64);
        m[50] = (926, 60);
        assert_eq!(
            predict_quick_move(&m, 2),
            vec![(2, (0, 0)), (50, (926, 64)), (62, (926, 60))],
            "the merge took 4, the empty fill took the 60"
        );
    }

    /// THE FURNACE'S OWN QUICK-MOVE WALK (javap 26.2
    /// AbstractFurnaceMenu.quickMoveStack — the routing arms + the
    /// moveItemStackTo's two passes the predictor models).
    #[test]
    fn the_furnace_quick_move_the_routing_the_passes_wear() {
        let raw_iron = mc_registry::item_id_by_name("raw_iron").unwrap();
        let coal = mc_registry::item_id_by_name("coal").unwrap();
        let iron_ingot = mc_registry::item_id_by_name("iron_ingot").unwrap();
        let dirt = mc_registry::item_id_by_name("dirt").unwrap();
        // THE SMELTABLE ARM (the hotbar source the INPUT slot takes —
        // the canSmelt the routing's own arm speaks, reverse=false)
        let mut m = vec![(0, 0); 39];
        m[35] = (raw_iron, 10);
        assert_eq!(
            predict_furnace_quick_move(&m, 35),
            vec![(35, (0, 0)), (0, (raw_iron, 10))],
            "the smeltable the input takes"
        );
        // THE FUEL ARM (the coal the FUEL slot takes)
        let mut m = vec![(0, 0); 39];
        m[30] = (coal, 7);
        assert_eq!(
            predict_furnace_quick_move(&m, 30),
            vec![(30, (0, 0)), (1, (coal, 7))],
            "the fuel the fuel slot takes"
        );
        // THE NON-SPECIAL HOTBAR ARM (the dirt neither smelts nor
        // burns — the main rows the walk takes, slot 3 forward)
        let mut m = vec![(0, 0); 39];
        m[30] = (dirt, 4);
        assert_eq!(
            predict_furnace_quick_move(&m, 30),
            vec![(30, (0, 0)), (3, (dirt, 4))],
            "the hotbar's plain stack the main rows take"
        );
        // THE MAIN ARM (a plain main-row stack the hotbar takes)
        let mut m = vec![(0, 0); 39];
        m[3] = (dirt, 4);
        assert_eq!(
            predict_furnace_quick_move(&m, 3),
            vec![(3, (0, 0)), (30, (dirt, 4))],
            "the main's plain stack the hotbar takes"
        );
        // THE MERGE (the input's room the pass-1 walk fills — the
        // partial the remainder keeps: 60 + 10 -> 64 + 6)
        let mut m = vec![(0, 0); 39];
        m[0] = (raw_iron, 60);
        m[35] = (raw_iron, 10);
        assert_eq!(
            predict_furnace_quick_move(&m, 35),
            vec![(35, (raw_iron, 6)), (0, (raw_iron, 64))],
            "the merge filled the input, the remainder stayed"
        );
        // THE FULL-INPUT REFUSAL (the merge the full stack never
        // speaks, no empty in 0..1 — the moved flag false, the EMPTY
        // vec the walk wears)
        let mut m = vec![(0, 0); 39];
        m[0] = (raw_iron, 64);
        m[35] = (raw_iron, 5);
        assert!(
            predict_furnace_quick_move(&m, 35).is_empty(),
            "the full input the walk refuses"
        );
        // THE RESULT'S REVERSE WALK (the hotbar rows first: the merge
        // the pass-1 walk speaks into slot 38's partial stack, the
        // pass-2 the NEXT hotbar slot takes — the break the goto 328
        // speaks)
        let mut m = vec![(0, 0); 39];
        m[2] = (iron_ingot, 3);
        m[38] = (iron_ingot, 62);
        assert_eq!(
            predict_furnace_quick_move(&m, 2),
            vec![
                (2, (0, 0)),
                (38, (iron_ingot, 64)),
                (37, (iron_ingot, 1)),
            ],
            "the result the hotbar's partial merge took, the one-empty pass the tail"
        );
        // THE EMPTY SOURCE (the hasItem gate the walk never enters)
        assert!(predict_furnace_quick_move(&[(0, 0); 39], 10).is_empty());
    }

    #[test]
    fn the_sidebar_projection_sorts_and_caps() {
        use crate::world_model::{ObjectiveState, ScoreState};
        use mc_protocol::{
            DisplayObjectiveUpdate, ObjectiveUpdate, PlayEvent, ScoreUpdate, OBJECTIVE_METHOD_ADD,
            RENDER_TYPE_INTEGER,
        };
        let mut model = WorldModel::new();
        assert!(
            model.apply(PlayEvent::Objective(ObjectiveUpdate {
                objective: "money".into(),
                method: OBJECTIVE_METHOD_ADD,
                display: Some("Coins".into()),
                render_type: RENDER_TYPE_INTEGER,
            })),
            "the objective add"
        );
        assert!(
            model.apply(PlayEvent::DisplayObjective(DisplayObjectiveUpdate {
                slot: 1,
                objective: "money".into(),
            })),
            "the sidebar slot set"
        );
        assert!(model.apply(PlayEvent::Score(ScoreUpdate {
            owner: "Amy".into(),
            objective: "money".into(),
            score: 5,
            display: None,
        })));
        assert!(model.apply(PlayEvent::Score(ScoreUpdate {
            owner: "bob".into(),
            objective: "money".into(),
            score: 10,
            display: None,
        })));
        assert!(model.apply(PlayEvent::Score(ScoreUpdate {
            owner: "Zed".into(),
            objective: "money".into(),
            score: 10,
            display: Some("Zed Inc.".into()),
        })));
        // the hidden holder (the '#' convention) drops; a foreign
        // objective's row never rides this sidebar
        model.objectives.insert(
            "hidden".into(),
            ObjectiveState { display: String::new(), render_type: 0 },
        );
        model.scores.insert(
            ("#server_ticks".into(), "money".into()),
            ScoreState { value: 999, display: None },
        );
        model.scores.insert(
            ("Amy".into(), "hidden".into()),
            ScoreState { value: 777, display: None },
        );

        let sb = sidebar_view(&model).expect("the slot speaks");
        assert_eq!(sb.title, "Coins");
        let names: Vec<(&str, i32)> =
            sb.lines.iter().map(|l| (l.name.as_str(), l.score)).collect();
        // the value-DESCENDING order; the 10-tie breaks case-insensitive
        // on the OWNER ascending (bob < zed — the comparator's own law)
        assert_eq!(
            names,
            vec![("bob", 10), ("Zed Inc.", 10), ("Amy", 5)],
            "the display override names the row, the tie rides the owner ci"
        );

        // the cap: 17 rows walk out 15 (the stream's own limit)
        for i in 0..17 {
            model.scores.insert(
                (format!("holder{i:02}"), "money".into()),
                ScoreState { value: i, display: None },
            );
        }
        let sb = sidebar_view(&model).unwrap();
        assert_eq!(sb.lines.len(), crate::world_view::SIDEBAR_ROW_CAP, "the cap");
        assert_eq!(sb.lines[0].score, 16, "the top row is the max");

        // the silent slot: the display cleared (or the objective gone)
        // is the honest None — never an empty guess
        model.display_slots.remove(&1);
        assert!(sidebar_view(&model).is_none(), "no slot, no sidebar");
        model.display_slots.insert(1, "ghost".into());
        assert!(sidebar_view(&model).is_none(), "no objective, no sidebar");
    }

    #[test]
    fn the_ride_projection_keeps_the_boat_anchor() {
        use mc_protocol::play::EntitySpawn;
        use mc_protocol::{PlayEvent, SetPassengers};
        let mut model = WorldModel::new();
        // the login pins the local entity id; the registry names the
        // population the family gate reads (type id 0 = the boat, id 1
        // = the zombie — the honest contrast the gate needs)
        model.apply(PlayEvent::WorldInfo(WorldInfo {
            entity_id: 1,
            hardcore: false,
            dimensions: vec!["minecraft:overworld".to_string()],
            view_distance: 8,
            simulation_distance: 8,
            portal_cooldown: 300,
            current_dimension: "minecraft:overworld".to_string(),
        }));
        model.registry.entity_types =
            vec!["minecraft:boat".to_string(), "minecraft:zombie".to_string()];
        for (id, type_id) in [(1, 1), (7, 0), (8, 1), (9, 0)] {
            model.apply(PlayEvent::Spawn(EntitySpawn {
                id,
                uuid: id as u128,
                type_id,
                x: 10.0,
                y: 64.0,
                z: -20.0,
                movement: [0.0; 3],
                x_rot: 0.0,
                y_rot: 90.0,
                y_head_rot: 0.0,
                data: 0,
            }));
        }
        // THE HONEST SILENCE: no belief yet — the walk owns the player
        assert_eq!(ride_view(&model), None, "nothing carries yet");

        // THE FAMILY GATE: the mount lands on the ZOMBIE (the belief
        // accepts it — the vanilla handler only checks existence) but
        // the projection refuses the anchor (the boat family only)
        model.apply(PlayEvent::SetPassengers(SetPassengers {
            vehicle: 8,
            passengers: vec![1],
        }));
        assert_eq!(ride_view(&model), None, "a zombie is no boat");

        // THE SINGLE-RIDER ANCHOR: boat 7 carries the player — the
        // attachment = Vec3(0, height/3, 0.0), the seat x 0.0, the yaw
        // rotation of a zero offset never moves it
        model.apply(PlayEvent::SetPassengers(SetPassengers {
            vehicle: 7,
            passengers: vec![1],
        }));
        let ride = ride_view(&model).expect("the boat carries");
        let ride_height = (BOAT_DIMENSIONS_HEIGHT / 3.0) as f64;
        assert_eq!(
            (ride.feet_x, ride.feet_y, ride.feet_z),
            (10.0, 64.0 + ride_height, -20.0),
            "the single rider sits over the keel, the ride height above"
        );
        assert_eq!(ride.vehicle_yaw, 90.0, "the mount snap's source");

        // THE MULTI-RIDER SEATS: boat 9 carries boat 7's mate in the
        // front seat and the player behind — the front seat of a
        // multi-rider list at +0.2, the player's second seat at −0.6,
        // the offsets rotated by −yaw (90° folds the local x into the
        // world z, the cos/sin the vanilla Vec3.yRot speaks)
        model.apply(PlayEvent::SetPassengers(SetPassengers {
            vehicle: 9,
            passengers: vec![7, 1],
        }));
        let ride = ride_view(&model).expect("the boat carries two");
        let theta = -90.0f64 * std::f64::consts::PI / 180.0;
        let (sin, _cos) = theta.sin_cos();
        let lx = BOAT_BACK_SEAT_OFFSET as f64;
        assert!(
            (ride.feet_x - 10.0).abs() < 1e-9,
            "the rotated x: x·cos + z·sin with x=−0.6, z=0, cos(−90°)=0"
        );
        assert!(
            (ride.feet_y - (64.0 + ride_height)).abs() < 1e-9,
            "the ride height the height/3 law keeps"
        );
        assert!(
            (ride.feet_z - (-20.0 + (-lx) * sin)).abs() < 1e-9,
            "the rotated z: −x·sin + z·cos (sin(−90°) = −1 flips the sign)"
        );

        // THE FRONT SEAT'S OWN OFFSET (the index-0 rider's +0.2 the
        // projection ships when the PLAYER holds it)
        model.apply(PlayEvent::SetPassengers(SetPassengers {
            vehicle: 9,
            passengers: vec![1, 7],
        }));
        let ride = ride_view(&model).expect("the player holds the front seat");
        let lx = BOAT_FRONT_SEAT_OFFSET as f64;
        assert!(
            (ride.feet_z - (-20.0 + (-lx) * sin)).abs() < 1e-9,
            "the +0.2 front seat rotated with the boat"
        );
    }

    #[test]
    fn the_boat_name_parse_keeps_the_family_bits() {
        use crate::world_view::boat_family_parts;
        // THE FOUR SHAPES (the 26.2 registry's per-wood entity types —
        // the wood the name itself speaks)
        assert_eq!(
            boat_family_parts("minecraft:oak_boat"),
            Some(("boat", false, "oak"))
        );
        assert_eq!(
            boat_family_parts("minecraft:bamboo_raft"),
            Some(("raft", false, "bamboo"))
        );
        assert_eq!(
            boat_family_parts("minecraft:oak_chest_boat"),
            Some(("boat", true, "oak"))
        );
        assert_eq!(
            boat_family_parts("minecraft:bamboo_chest_raft"),
            Some(("raft", true, "bamboo"))
        );
        // THE CHEST SUFFIX READS FIRST (every *_chest_boat ends with
        // *_boat too — the plain walk the wood would corrupt)
        let (_, chest, wood) = boat_family_parts("minecraft:dark_oak_chest_boat").unwrap();
        assert!(chest, "the chest bit the suffix speaks");
        assert_eq!(wood, "dark_oak", "the wood the chest-first walk keeps");
        // THE BARE NAMES REFUSE (the pre-split naming — no wood, no
        // texture, no render; the ride anchor still carries them)
        assert_eq!(boat_family_parts("minecraft:boat"), None);
        assert_eq!(boat_family_parts("minecraft:chest_boat"), None);
        // no prefix, no family — the registry's own names verbatim
        assert_eq!(boat_family_parts("boat"), None);
        assert_eq!(boat_family_parts("minecraft:zombie"), None);
        assert_eq!(boat_family_parts("minecraft:pig"), None);
    }

    #[test]
    fn the_boat_projection_walks_the_family_store() {
        use crate::world_view::boats_view;
        use mc_protocol::play::EntitySpawn;
        use mc_protocol::{PlayEvent, WorldInfo};
        let mut model = WorldModel::new();
        model.apply(PlayEvent::WorldInfo(WorldInfo {
            entity_id: 1,
            hardcore: false,
            dimensions: vec!["minecraft:overworld".to_string()],
            view_distance: 8,
            simulation_distance: 8,
            portal_cooldown: 300,
            current_dimension: "minecraft:overworld".to_string(),
        }));
        // the registry names the family: 0 the oak boat, 1 the zombie
        // (the honest contrast), 2 the bamboo raft, 3 the oak chest
        // boat, 4 the BARE boat (the pre-split name the render refuses)
        model.registry.entity_types = vec![
            "minecraft:oak_boat".to_string(),
            "minecraft:zombie".to_string(),
            "minecraft:bamboo_raft".to_string(),
            "minecraft:oak_chest_boat".to_string(),
            "minecraft:boat".to_string(),
        ];
        for (id, type_id, y, yaw) in [
            (7, 0, 64.0, 90.0f32),
            (8, 1, 65.0, 0.0),
            (9, 2, 66.0, 180.0),
            (10, 3, 67.0, 270.0),
            (11, 4, 68.0, 0.0),
        ] {
            model.apply(PlayEvent::Spawn(EntitySpawn {
                id,
                uuid: id as u128,
                type_id,
                x: 10.0,
                y,
                z: -20.0,
                movement: [0.0; 3],
                x_rot: 0.0,
                y_rot: yaw,
                y_head_rot: 0.0,
                data: 0,
            }));
        }
        let boats = boats_view(&model);
        assert_eq!(boats.len(), 3, "the zombie AND the bare boat stay out");
        let oak = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(
            (oak.x, oak.y, oak.z, oak.yaw),
            (10.0, 64.0, -20.0, 90.0),
            "the pose the snapshot verbatim keeps"
        );
        assert!(!oak.raft, "the oak boat rides the railed hull");
        assert!(!oak.chest, "the plain boat carries no chest");
        assert_eq!(oak.wood, "oak", "the wood the name speaks");
        let raft = boats.iter().find(|b| b.id == 9).unwrap();
        assert!(raft.raft, "the bamboo raft rides the plank deck");
        assert_eq!(raft.wood, "bamboo", "the raft's own wood");
        let chest = boats.iter().find(|b| b.id == 10).unwrap();
        assert!(chest.chest, "the chest variant's own bit");
        assert!(!chest.raft, "the chest boat rides the railed hull");
        assert_eq!(chest.wood, "oak", "the chest boat's own wood");
    }

    #[test]
    fn the_boat_paddles_speak_the_wire_booleans_and_the_rider_gate() {
        use crate::world_view::{boats_view, BOAT_DATA_PADDLE_LEFT, BOAT_DATA_PADDLE_RIGHT};
        use mc_protocol::play::{EntityDataSet, SetEntityDataEntry, EntitySpawn};
        use mc_protocol::{EntityDataEntry as Val, PlayEvent, WorldInfo};
        let mut model = WorldModel::new();
        model.registry.entity_types = vec!["minecraft:oak_boat".to_string()];
        model.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 7,
            type_id: 0,
            x: 1.0,
            y: 64.0,
            z: -2.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 45.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        // THE ACCESSOR INDICES (the defineId walk's own count: Entity's
        // eight base + VehicleEntity's hurt/hurtDir/damage 8/9/10, the
        // boat's own paddles 11/12 the clinit order speaks)
        assert_eq!(BOAT_DATA_PADDLE_LEFT, 11);
        assert_eq!(BOAT_DATA_PADDLE_RIGHT, 12);
        // THE SILENCE (no wire word, no riders): both paddles rest
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert!(
            !boat.paddle_left && !boat.paddle_right,
            "the silence never rows"
        );
        // THE BOOLEANS WITHOUT THE GATE (the empty rider list — the
        // controlling passenger the getPaddleState gate demands): the
        // wire's true booleans still refuse
        model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 7,
            entries: vec![
                SetEntityDataEntry {
                    index: BOAT_DATA_PADDLE_LEFT,
                    serializer: 8,
                    value: Val::Bool(true),
                },
                SetEntityDataEntry {
                    index: BOAT_DATA_PADDLE_RIGHT,
                    serializer: 8,
                    value: Val::Bool(true),
                },
            ],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert!(
            !boat.paddle_left && !boat.paddle_right,
            "no controlling passenger, no row — the gate holds"
        );
        // THE GATE OPENS (the rider boards — the Set Passengers belief
        // the mount law keeps): the wire's booleans speak
        model.apply(PlayEvent::SetPassengers(mc_protocol::SetPassengers {
            vehicle: 7,
            passengers: vec![1],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert!(
            boat.paddle_left && boat.paddle_right,
            "the rower aboard, the wire's own booleans speak"
        );
        // THE ONE-SIDED WORD (the left boolean false again — the A-key
        // turn the right paddle rows): the per-side walk stays honest
        model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 7,
            entries: vec![SetEntityDataEntry {
                index: BOAT_DATA_PADDLE_LEFT,
                serializer: 8,
                value: Val::Bool(false),
            }],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert!(
            !boat.paddle_left && boat.paddle_right,
            "the right paddle rows alone"
        );
        // THE RIDE'S OWN ID (the projection's word — the paddle clock's
        // key, the input override's target)
        model.info = Some(WorldInfo {
            entity_id: 1,
            hardcore: false,
            dimensions: vec!["minecraft:overworld".to_string()],
            view_distance: 8,
            simulation_distance: 8,
            portal_cooldown: 300,
            current_dimension: "minecraft:overworld".to_string(),
        });
        let ride = crate::world_view::ride_view(&model).expect("the ride resolves");
        assert_eq!(ride.vehicle_id, 7, "the vehicle's own id the ride ships");
        assert_eq!(
            ride.feet_y,
            64.0 + (0.562f32 / 3.0) as f64,
            "the ride height rides too (the f32 fold the constant keeps)"
        );
    }

    #[test]
    fn the_bubble_time_reads_the_third_accessor() {
        use crate::world_view::{boats_view, BOAT_DATA_BUBBLE_TIME};
        use mc_protocol::play::{EntityDataSet, SetEntityDataEntry, EntitySpawn};
        use mc_protocol::{EntityDataEntry as Val, PlayEvent};
        // THE ACCESSOR'S OWN INDEX (the defineId walk's third boat word:
        // the paddles 11/12 the clinit's own order speaks, the bubble
        // time 13 the Integer serializer the floatBoat arms)
        assert_eq!(BOAT_DATA_BUBBLE_TIME, 13);
        let mut model = WorldModel::new();
        model.registry.entity_types = vec!["minecraft:oak_boat".to_string()];
        model.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 7,
            type_id: 0,
            x: 1.0,
            y: 64.0,
            z: -2.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        // THE SILENCE (no wire word): the projection's 0 the absent
        // accessor keeps — the no-column hull never rocks
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(boat.bubble_time, 0, "the silence the 0 keeps");
        // THE ARMED WORD (the server's floatBoat sets the tick count —
        // the Integer the Set Entity Data carries)
        model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 7,
            entries: vec![SetEntityDataEntry {
                index: BOAT_DATA_BUBBLE_TIME,
                serializer: 1,
                value: Val::Int(60),
            }],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(boat.bubble_time, 60, "the column's tick count speaks");
        // THE WRONG-TYPE WORD (a boolean at the accessor the Bool
        // variant carries): the honest 0 the type mismatch keeps
        model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 7,
            entries: vec![SetEntityDataEntry {
                index: BOAT_DATA_BUBBLE_TIME,
                serializer: 8,
                value: Val::Bool(true),
            }],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(boat.bubble_time, 0, "the type mismatch the silence keeps");
    }

    #[test]
    fn the_hurt_trio_reads_the_vehicle_accessors() {
        use crate::world_view::{boats_view, BOAT_DATA_DAMAGE, BOAT_DATA_HURT, BOAT_DATA_HURTDIR};
        use mc_protocol::play::{EntityDataSet, SetEntityDataEntry, EntitySpawn};
        use mc_protocol::{EntityDataEntry as Val, PlayEvent};
        // THE ACCESSOR ARITHMETIC (the VehicleEntity clinit's own three —
        // the defineId walk's own count the doc comment speaks: Entity's
        // eight base accessors 0..7, then the trio 8/9/10, then the
        // boat's own three 11..13 the paddles/bubble pins keep)
        assert_eq!(BOAT_DATA_HURT, 8, "the INT the hurt() arms at 10");
        assert_eq!(BOAT_DATA_HURTDIR, 9, "the INT the hit's negate flips");
        assert_eq!(BOAT_DATA_DAMAGE, 10, "the FLOAT the amount's ×10 ramps");
        let mut model = WorldModel::new();
        model.registry.entity_types = vec!["minecraft:oak_boat".to_string()];
        model.apply(PlayEvent::Spawn(EntitySpawn {
            id: 7,
            uuid: 7,
            type_id: 0,
            x: 1.0,
            y: 64.0,
            z: -2.0,
            movement: [0.0; 3],
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        }));
        // THE SILENCE (no wire word): the projection's defaults the
        // define's own values keep — time 0, dir +1 (the define's own
        // initial the never-hit hull keeps), damage 0.0
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(boat.hurt_time, 0, "the never-hit silence the 0 keeps");
        assert_eq!(boat.hurt_dir, 1, "the define's own +1 the default keeps");
        assert_eq!(boat.damage, 0.0, "the no-damage rest the 0.0 keeps");
        // THE HIT'S OWN WORDS (the server's hurt() walk — time 10, the
        // first hit's negate flips the +1 default to −1, the damage the
        // amount's ×10 ramps at 90.0 — each the Set Entity Data's own
        // serializer: INT 1 / INT 1 / FLOAT 3)
        model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 7,
            entries: vec![
                SetEntityDataEntry {
                    index: BOAT_DATA_HURT,
                    serializer: 1,
                    value: Val::Int(10),
                },
                SetEntityDataEntry {
                    index: BOAT_DATA_HURTDIR,
                    serializer: 1,
                    value: Val::Int(-1),
                },
                SetEntityDataEntry {
                    index: BOAT_DATA_DAMAGE,
                    serializer: 3,
                    value: Val::Float(90.0),
                },
            ],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(boat.hurt_time, 10, "the hit's arm the wire speaks");
        assert_eq!(boat.hurt_dir, -1, "the first hit's flip the negate keeps");
        assert_eq!(boat.damage, 90.0, "the amount's ramp the ×10 speaks");
        // THE WRONG-TYPE WORDS (a float at HURT, an int at DAMAGE — the
        // variant mismatch the honest defaults keep)
        model.apply(PlayEvent::EntityData(EntityDataSet {
            id: 7,
            entries: vec![
                SetEntityDataEntry {
                    index: BOAT_DATA_HURT,
                    serializer: 3,
                    value: Val::Float(1.0),
                },
                SetEntityDataEntry {
                    index: BOAT_DATA_DAMAGE,
                    serializer: 1,
                    value: Val::Int(5),
                },
            ],
        }));
        let boats = boats_view(&model);
        let boat = boats.iter().find(|b| b.id == 7).unwrap();
        assert_eq!(boat.hurt_time, 0, "the type mismatch the 0 keeps");
        assert_eq!(boat.damage, 0.0, "the type mismatch the 0.0 keeps");
    }

    #[test]
    fn the_below_name_projection_rides_the_holder() {
        use crate::world_model::string_uuid;
        use mc_protocol::{
            DisplayObjectiveUpdate, ObjectiveUpdate, PlayEvent, ScoreUpdate, OBJECTIVE_METHOD_ADD,
            RENDER_TYPE_INTEGER,
        };
        let mut model = WorldModel::new();
        let mob_uuid = (0x550e8400e29b41d4u128 << 64) | 0xa716446655440000u128;
        assert!(
            model.apply(PlayEvent::Objective(ObjectiveUpdate {
                objective: "deaths".into(),
                method: OBJECTIVE_METHOD_ADD,
                display: Some("Deaths".into()),
                render_type: RENDER_TYPE_INTEGER,
            })),
            "the objective add"
        );
        // the silent slot: no BELOW_NAME display — the honest None
        assert_eq!(below_name_view(&model, mob_uuid), None, "no slot, no line");
        // the slot speaks but the entity's row is absent — still None
        assert!(
            model.apply(PlayEvent::DisplayObjective(DisplayObjectiveUpdate {
                slot: mc_protocol::DISPLAY_SLOT_BELOW_NAME,
                objective: "deaths".into(),
            })),
            "the below-name slot set"
        );
        assert_eq!(
            below_name_view(&model, mob_uuid),
            None,
            "no row, no line"
        );
        // the row lands (the holder the stringUUID law formats): the
        // text the score + space + the objective's display speak
        assert!(model.apply(PlayEvent::Score(ScoreUpdate {
            owner: string_uuid(mob_uuid),
            objective: "deaths".into(),
            score: 42,
            display: None,
        })));
        assert_eq!(
            below_name_view(&model, mob_uuid).as_deref(),
            Some("42 Deaths"),
            "the NO_STYLE component's own words"
        );
        // a foreign holder's row never rides this entity's line
        assert!(model.apply(PlayEvent::Score(ScoreUpdate {
            owner: "someone-else".into(),
            objective: "deaths".into(),
            score: 999,
            display: None,
        })));
        assert_eq!(below_name_view(&model, mob_uuid).as_deref(), Some("42 Deaths"));
    }

    #[test]
    fn the_player_list_projection_sorts_and_caps() {
        use mc_protocol::{
            DisplayObjectiveUpdate, ObjectiveUpdate, PlayEvent, PlayerEntryPatch, PlayerInfoUpdate,
            ScoreUpdate, OBJECTIVE_METHOD_ADD, RENDER_TYPE_INTEGER,
        };
        let mut model = WorldModel::new();
        // the silent overlay: the join's own empty shape
        let empty = player_list_view(&model);
        assert_eq!(empty.rows.len(), 0);
        assert_eq!(empty.header, "");
        // the entries: order asc rides first, the spectator sinks, the
        // unlisted never render, the names tiebreak case-sensitive
        let patch = |uuid: u128, name: &str, gm: Option<u8>, listed: bool| PlayerEntryPatch {
            uuid,
            name: Some(name.into()),
            game_mode: gm,
            listed: Some(listed),
            latency: None,
            display_name: None,
            list_order: Some(0),
        };
        assert!(model.apply(PlayEvent::PlayerInfoUpdate(PlayerInfoUpdate {
            entries: vec![
                patch(1, "Zed", None, true),
                patch(2, "SpectatorBot", Some(3), true),
                patch(3, "Alpha", None, true),
                patch(4, "Hidden", None, false),
            ],
        })));
        // the list-order key: Alpha re-sorts FIRST on order 3
        assert!(model.apply(PlayEvent::PlayerInfoUpdate(PlayerInfoUpdate {
            entries: vec![PlayerEntryPatch {
                uuid: 3,
                name: None,
                game_mode: None,
                listed: None,
                latency: None,
                display_name: None,
                list_order: Some(-3),
            }],
        })));
        let list = player_list_view(&model);
        let names: Vec<&str> = list.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Alpha", "Zed", "SpectatorBot"],
            "the order asc, the non-spectators' name asc, the spectator sinks, the unlisted drops"
        );
        assert_eq!(list.rows[2].game_mode, 3, "the spectator's mode rides the row");

        // THE SCORE COLUMN (the LIST slot's own lane): the objective
        // the slot names, the row the player's NAME holds (the
        // ScoreHolder.fromGameProfile law — players score by name)
        assert!(model.apply(PlayEvent::Objective(ObjectiveUpdate {
            objective: "kills".into(),
            method: OBJECTIVE_METHOD_ADD,
            display: Some("Kills".into()),
            render_type: RENDER_TYPE_INTEGER,
        })));
        assert!(model.apply(PlayEvent::DisplayObjective(DisplayObjectiveUpdate {
            slot: 0, // the LIST slot
            objective: "kills".into(),
        })));
        assert!(model.apply(PlayEvent::Score(ScoreUpdate {
            owner: "Zed".into(),
            objective: "kills".into(),
            score: 7,
            display: None,
        })));
        let list = player_list_view(&model);
        let zed = list.rows.iter().find(|r| r.name == "Zed").unwrap();
        assert_eq!(zed.score, Some(7), "the name-holder's row rides");
        let alpha = list.rows.iter().find(|r| r.name == "Alpha").unwrap();
        assert_eq!(alpha.score, None, "no row, no score — the honest None");

        // THE CAP (the limit(80L) the stream speaks): 85 listed entries
        // truncate to 80
        let mut flood = Vec::new();
        for i in 0..85u128 {
            flood.push(patch(100 + i, &format!("Player{i:03}"), None, true));
        }
        model.apply(PlayEvent::PlayerInfoUpdate(PlayerInfoUpdate { entries: flood }));
        assert_eq!(player_list_view(&model).rows.len(), 80, "the stream's own limit");
    }

    #[test]
    fn the_player_roster_the_tab_belief_speaks() {
        use mc_protocol::{PlayEvent, PlayerEntryPatch, PlayerInfoUpdate};
        let mut model = WorldModel::new();
        // the silent roster: the join's own empty shape
        let empty = player_list_view(&model);
        assert_eq!(empty.names.len(), 0, "no entries, no names");
        // the roster the EVERY-entry law keeps — the LISTED filter the
        // overlay's rows wear never rides this lane (the
        // getOnlinePlayerNames walk: the connection's own map, the
        // suggestions' source)
        let patch = |uuid: u128, name: &str, listed: bool| PlayerEntryPatch {
            uuid,
            name: Some(name.into()),
            game_mode: None,
            listed: Some(listed),
            latency: None,
            display_name: None,
            list_order: Some(0),
        };
        assert!(model.apply(PlayEvent::PlayerInfoUpdate(PlayerInfoUpdate {
            entries: vec![
                patch(1, "Zed", true),
                patch(2, "Hidden", false),
                patch(3, "Alice", true),
            ],
        })));
        let list = player_list_view(&model);
        assert_eq!(
            list.names,
            vec!["Alice", "Hidden", "Zed"],
            "the unlisted entry the roster still banks — the map's every name the walk sorts"
        );
        assert_eq!(
            list.rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["Alice", "Zed"],
            "the rows the LISTED filter keeps"
        );
        // the removal the roster's own shrink answers (the
        // handlePlayerInfoRemove walk the map's drop keeps)
        assert!(model.apply(PlayEvent::PlayerInfoRemove(mc_protocol::PlayerInfoRemove {
            uuids: vec![2],
        })));
        let list = player_list_view(&model);
        assert_eq!(
            list.names,
            vec!["Alice", "Zed"],
            "the removal the roster drops"
        );
    }

    /// THE VITALS VIEW'S OWN OFFLINE SIM (the attribute rows' held
    /// stack's fold the lift wears): the server's row the authority
    /// keeps, the row's SILENCE the held stack's own efficiency the
    /// answer serves (the set-slot lane's ENCHANTMENTS patch the
    /// store banks), the neither state the 0.0 identity keeps.
    #[test]
    fn the_mining_efficiency_the_row_or_the_held_fold_wears() {
        use mc_protocol::play::data_component_types as d;
        use mc_protocol::play::enchantments;
        use mc_protocol::{ComponentPatch, ComponentValue, ContainerSetSlot, ItemStack};

        let mut model = WorldModel::new();
        // THE NEITHER STATE: no row, no held stack — the 0.0 identity
        model.apply(PlayEvent::WorldInfo(WorldInfo {
            entity_id: 17,
            hardcore: false,
            dimensions: vec!["minecraft:overworld".to_string()],
            view_distance: 8,
            simulation_distance: 8,
            portal_cooldown: 300,
            current_dimension: "minecraft:overworld".to_string(),
        }));
        let v = health_view(&model);
        assert!(
            (v.mining_efficiency - 0.0).abs() < 1e-9,
            "the neither state the 0.0 keeps"
        );
        // THE ROW'S OWN SILENCE, THE HELD STACK'S OWN SPEAK: the
        // enchanted stack rides the held slot, the lift the fold's
        // E3 10.0 answers (the server's row never landed)
        model.apply(PlayEvent::ContainerSlotSet(ContainerSetSlot {
            container_id: 0,
            state_id: 1,
            slot: 36,
            item: ItemStack {
                count: 1,
                item_id: 745,
                patch: ComponentPatch {
                    added: vec![(
                        d::ENCHANTMENTS,
                        ComponentValue::Enchantments(vec![(enchantments::EFFICIENCY, 3)]),
                    )],
                    removed: Vec::new(),
                },
            },
        }));
        let v = health_view(&model);
        assert!(
            (v.mining_efficiency - 10.0).abs() < 1e-9,
            "the held stack's E3 the fold's 10.0 wears"
        );
        // THE ROW'S OWN AUTHORITY: the server's row lands, the lift
        // the row's 26.0 keeps — the held fold the or_else's law
        // never fires
        model.apply(PlayEvent::EntityAttributes(mc_protocol::UpdateAttributes {
            entity_id: 17,
            entries: vec![mc_protocol::AttributeSnapshot {
                attribute_id: mc_protocol::play::attributes::MINING_EFFICIENCY,
                base: 0.0,
                modifiers: vec![mc_protocol::play::AttributeModifier {
                    id: "minecraft:efficiency".to_string(),
                    amount: 26.0,
                    operation: 0,
                }],
            }],
        }));
        let v = health_view(&model);
        assert!(
            (v.mining_efficiency - 26.0).abs() < 1e-9,
            "the row the authority, the held fold the silence keeps"
        );
    }
}
