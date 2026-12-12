//! PlaceDown5683C0/PickUp5687F0 relookup and Recalc(-1) after a cell's
//! content changes, shared by Foot and Structure Mark.
//! The resident catalog currently admits ordinary nonanimated/non-Tunnel
//! cells in bridge theaters. Unsupported constructors remain an explicit
//! runtime Recalc gap; the caller retains the preceding list/raw writes.

use super::navigation::{self, NavigationCaches};
use super::sim_navigation_rebuild::rebuild_dynamic_navigation;
use super::{ObjectSubstrate, StructureNavigationCells};
use crate::map::resolved_terrain::{ResolvedTerrainGrid, TrackRecalcStamp};
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::ares_firestorm::{
    FirestormHouses, ares_firestorm_cell_impassable, marked_firestorm_wall_powered,
};
use crate::sim::bridge_state::BridgeRuntimeState;
use crate::sim::cell_rect::PlayfieldBounds;
use crate::sim::intern::StringInterner;
use crate::sim::overlay_grid::OverlayGrid;
use crate::sim::pathfinding::PathGrid;
use crate::sim::pathfinding::zone_map::ZoneGrid;

/// Compute the global input-version stamp for [`recalculate_track_cell`].
#[inline]
pub(crate) fn track_recalc_stamp(
    playfield_bounds: Option<PlayfieldBounds>,
    terrain: &ResolvedTerrainGrid,
) -> TrackRecalcStamp {
    TrackRecalcStamp {
        playfield_bounds,
        terrain_writes: terrain.cells_writes(),
    }
}

/// Pure read-only check returning `true` when `recalculate_track_cell` at
/// `coord` is guaranteed to be a complete no-op (leaves terrain, overlay,
/// `shared_cell_dummy`, zone grid, and path grid unchanged).
///
/// This reads only live state (never the transient `TrackRecalcClean` memo),
/// so pure-vs-deferred phase routing is strictly history-independent across
/// continuous runs, clones, and save/load restores.
#[allow(clippy::too_many_arguments)]
pub(crate) fn track_cell_recalc_is_clean(
    playfield_bounds: Option<PlayfieldBounds>,
    zone_grid: Option<&ZoneGrid>,
    path_grid: Option<&PathGrid>,
    structure_navigation_cells: &StructureNavigationCells,
    terrain: &ResolvedTerrainGrid,
    overlays: &OverlayGrid,
    registry: &OverlayTypeRegistry,
    coord: (u16, u16),
) -> bool {
    if !terrain.has_bridge_recalc_catalog() {
        return true;
    }
    let Some(index) = terrain.native_fixed_cell_index(coord.0 as i16, coord.1 as i16) else {
        return true;
    };
    let cell = &terrain.cells()[index];
    let real_coord = (cell.rx, cell.ry);
    let Some(overlay) = overlays.finalized_map_cell(real_coord.0, real_coord.1) else {
        return true;
    };
    if !terrain.recalc_resident_bridge_cell_is_noop(index, overlay, registry, playfield_bounds) {
        return false;
    }
    nav_caches_current_for_cell(
        zone_grid,
        path_grid,
        structure_navigation_cells,
        terrain,
        overlays,
        cell,
        real_coord,
    )
}

#[inline]
fn nav_caches_current_for_cell(
    zone_grid: Option<&ZoneGrid>,
    path_grid: Option<&PathGrid>,
    structure_navigation_cells: &StructureNavigationCells,
    terrain: &ResolvedTerrainGrid,
    overlays: &OverlayGrid,
    cell: &crate::map::resolved_terrain::ResolvedTerrainCell,
    real_coord: (u16, u16),
) -> bool {
    if zone_grid.is_some_and(|zones| {
        !zones.base_cell_attributes_current(terrain, real_coord.0, real_coord.1)
    }) {
        return false;
    }
    if let Some(path) = path_grid {
        if path.width() != terrain.width() || path.height() != terrain.height() {
            return false;
        }
        let structure_blocked = structure_navigation_cells.contains(real_coord);
        if !path.resolved_cell_is_current(cell, Some(overlays), structure_blocked) {
            return false;
        }
    }
    true
}

pub(crate) fn recalculate_track_cell(
    playfield_bounds: Option<PlayfieldBounds>,
    zone_grid_slot: &mut Option<ZoneGrid>,
    path_grid_slot: &mut Option<std::sync::Arc<PathGrid>>,
    structure_navigation_cells: &StructureNavigationCells,
    resolved_terrain: &mut Option<ResolvedTerrainGrid>,
    overlay_grid: &mut Option<OverlayGrid>,
    coord: (u16, u16),
    registry: Option<&OverlayTypeRegistry>,
    firestorm_impassable: bool,
) {
    if let Err(error) = recalculate_placement_cell(
        playfield_bounds,
        zone_grid_slot,
        path_grid_slot,
        structure_navigation_cells,
        resolved_terrain,
        overlay_grid,
        coord,
        registry,
        firestorm_impassable,
    ) {
        log::warn!("ordinary movement Recalc publication at {coord:?} failed: {error}");
    }
}

/// PlaceDown5684E1/5684FF and PickUp568911/56892F finish each cell's
/// Recalc47D2B0 before visiting the next one. A changed footprint also
/// updates the path view when the resident tile inputs are unavailable.
pub(super) fn recalculate_building_cell(
    playfield_bounds: Option<PlayfieldBounds>,
    substrate: &ObjectSubstrate,
    interner: &StringInterner,
    zone_grid_slot: &mut Option<ZoneGrid>,
    path_grid_slot: &mut Option<std::sync::Arc<PathGrid>>,
    structure_navigation_cells: &mut StructureNavigationCells,
    resolved_terrain: &mut Option<ResolvedTerrainGrid>,
    bridge_state: Option<&BridgeRuntimeState>,
    overlay_grid: &mut Option<OverlayGrid>,
    coord: (u16, u16),
    rules: &RuleSet,
    firestorm: Option<&FirestormHouses>,
) {
    let Some(terrain) = resolved_terrain.as_ref() else {
        return;
    };
    // Building453D60/453DC0 writes ground occupation even for a bridge
    // member. Recheck both lists so an overlapping structure keeps its
    // blockers when another leaves. A bib is not a movement blocker.
    let installed = path_grid_slot.is_some() || zone_grid_slot.is_some();
    let blocked = installed
        && substrate
            .occupancy
            .get(coord.0, coord.1)
            .is_some_and(|list| {
                list.as_slice()
                    .iter()
                    .filter(|entry| entry.is_building)
                    .filter_map(|entry| substrate.entities.get(entry.entity_id))
                    .any(|entity| {
                        navigation::marked_structure_movement_cells(entity, interner, rules)
                            .any(|cell| terrain.allocated_cell_coord(cell) == Some(coord))
                    })
            });
    if installed {
        structure_navigation_cells.publish(coord, blocked);
    }
    let impassable = rules.ares()
        && match firestorm {
            Some(houses) => {
                houses.any_active()
                    && ares_firestorm_cell_impassable(
                        &substrate.occupancy,
                        &substrate.entities,
                        interner,
                        Some(terrain),
                        houses,
                        coord.0,
                        coord.1,
                        rules,
                    )
            }
            None => marked_firestorm_wall_powered(&substrate.occupancy, &substrate.entities, coord),
        };
    let result = recalculate_placement_cell(
        playfield_bounds,
        zone_grid_slot,
        path_grid_slot,
        structure_navigation_cells,
        resolved_terrain,
        overlay_grid,
        coord,
        Some(rules.overlay_registry()),
        impassable,
    );
    let result = match result {
        Ok(true) => return,
        Ok(false) => {
            let Some(terrain) = resolved_terrain.as_ref() else {
                return;
            };
            let Some(cell) = terrain.cell(coord.0, coord.1) else {
                return;
            };
            navigation::publish_current_path_cell(
                path_grid_slot,
                terrain,
                overlay_grid.as_ref(),
                cell,
                blocked,
            )
        }
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        log::warn!("Placement navigation publication at {coord:?} failed: {error}");
        let _ = rebuild_dynamic_navigation(
            playfield_bounds,
            &substrate.entities,
            interner,
            zone_grid_slot,
            path_grid_slot,
            structure_navigation_cells,
            resolved_terrain.as_ref(),
            bridge_state,
            overlay_grid.as_ref(),
            rules,
        );
    }
}

/// Return whether the resident pass ran or its live outputs were already current.
/// Only a completed Recalc publishes class and height to Map+68 (47D571).
fn recalculate_placement_cell(
    playfield_bounds: Option<PlayfieldBounds>,
    zone_grid_slot: &mut Option<ZoneGrid>,
    path_grid_slot: &mut Option<std::sync::Arc<PathGrid>>,
    structure_navigation_cells: &StructureNavigationCells,
    resolved_terrain: &mut Option<ResolvedTerrainGrid>,
    overlay_grid: &mut Option<OverlayGrid>,
    coord: (u16, u16),
    registry: Option<&OverlayTypeRegistry>,
    firestorm_impassable: bool,
) -> Result<bool, String> {
    let Some(registry) = registry else {
        return Ok(false);
    };
    let Some(terrain) = resolved_terrain.as_ref() else {
        return Ok(false);
    };
    let Some(index) = terrain.native_fixed_cell_index(coord.0 as i16, coord.1 as i16) else {
        return Ok(false);
    };
    let Some(overlays) = overlay_grid.as_ref() else {
        return Ok(false);
    };
    let cell = &terrain.cells()[index];
    let coord = (cell.rx, cell.ry);
    let Some(overlay) = overlays.finalized_map_cell(coord.0, coord.1) else {
        return Ok(false);
    };
    let stamp_before = track_recalc_stamp(playfield_bounds, terrain);
    // Unobservable serial memo hit: only cells whose cardinal and cliff-back
    // neighbors are all real (never touching `shared_cell_dummy`) and whose
    // live zone/path caches are already current may skip the recalc.
    if !terrain.has_bridge_recalc_catalog() {
        return Ok(false);
    }
    if !firestorm_impassable
        && terrain.is_track_recalc_clean(stamp_before, index, overlay)
        && nav_caches_current_for_cell(
            zone_grid_slot.as_ref(),
            path_grid_slot.as_deref(),
            structure_navigation_cells,
            terrain,
            overlays,
            cell,
            coord,
        )
    {
        return Ok(true);
    }
    // Building Mark publishes its movement blockers synchronously. A Foot's
    // Recalc keeps that presence at the real receiver, including foundation aliases.
    let structure_blocked = structure_navigation_cells.contains(coord);
    let neighbors_real = terrain.recalc_neighbors_are_real(index);
    let terrain = resolved_terrain.as_mut().unwrap();
    let outcome =
        match terrain.recalc_resident_bridge_cell(index, overlay, -1, registry, playfield_bounds) {
            Ok(outcome) => outcome,
            Err(error) => {
                log::warn!("Placement Recalc at {coord:?} is not admitted: {error}");
                return Ok(false);
            }
        };
    // A Recalc that leaves the cell's pair as it is takes neither the
    // overlay grid nor, for a current cell, the navigation caches for
    // writing (`util::forked`).
    if !overlay_grid
        .as_ref()
        .unwrap()
        .holds_finalized_map_cell(coord.0, coord.1, outcome.finalized)
    {
        overlay_grid.as_mut().unwrap().write_finalized_map_cell(
            coord.0,
            coord.1,
            outcome.finalized,
        );
    }
    // RecalcZoneType483D94 also tests an active Firestorm.Wall. The
    // resident tile pass has no object list.
    if firestorm_impassable {
        terrain.recalc_zone_type_with_buildings_at(coord, true);
    }
    NavigationCaches {
        zones: &mut *zone_grid_slot,
        path: &mut *path_grid_slot,
        overlays: overlay_grid.as_ref(),
        playfield_bounds,
    }
    .publish_recalculated_cell_with_presence(terrain, coord, structure_blocked)?;
    // Only memoize interior cells that observed a fixed point (left terrain,
    // overlay, and shared_cell_dummy untouched).
    let stamp_after = track_recalc_stamp(playfield_bounds, terrain);
    if !firestorm_impassable
        && neighbors_real
        && stamp_after == stamp_before
        && outcome.finalized == overlay
    {
        terrain.mark_track_recalc_clean(stamp_after, index, overlay);
    }
    Ok(true)
}
