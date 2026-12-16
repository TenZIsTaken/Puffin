//! Publication proof for the optional private grading table. Admission uses
//! the actual placed words. Never re-resolve a title handle for a copy.
use super::*;
use crate::descriptor::host::grade_bundle::GradeBundle;

#[cfg(all(windows, not(feature = "diagnostics")))]
use super::super::{At, Described, Own, Source, entry_kind};

#[cfg(all(windows, not(feature = "diagnostics")))]
fn single(state: &State, heap: usize, table: usize, k: u32, slot: u32) -> Option<()> {
    // Dynamic batches also contain unwritten space and non-view slots.
    // Require the original built SRV and its own successful held_view.
    let scratch = state.scratch.tables.as_deref()?;
    let mut found = scratch.starts.iter().filter(|p| usize::from(p.slot) == table);
    let p = found.next()?;
    if found.next().is_some()
        || k as usize >= p.len
        || !state.dynamic.iter().any(|&(h, first, len)| {
            h == heap && slot.checked_sub(first).is_some_and(|i| i < len)
        })
        || [&state.singles, &state.bundle_slots].iter().any(|s| {
            s.heap == heap && s.remaining.contains(&slot)
        })
    {
        return None;
    }
    let at = match p.source {
        Source::Table(at) => at,
        Source::Own(start) => {
            if *scratch.words.get(start.checked_add(k as usize)?)? != slot {
                return None;
            }
            // A stage can replace an inline byte address with a real
            // view. Only view_entry inserts this SRV after held_view
            // and readable succeed. Rollback removes its cache entry.
            if state.byte_views.iter().any(|(&(h, _, kind), &view)| {
                h == heap && kind == 0 && view == slot
            }) {
                return Some(());
            }
            // Other words can be copied verbatim into that placement.
            // Reproduce table_lists' selection from immutable state.
            let &Root::Table(base) = state.graphics.get(table)? else { return None };
            let original = state.table_slots[0].get(table)?;
            if base == 0 || base != original.table {
                return None;
            }
            match original.described {
                Described::Transient(_) => At::Slot(p.slot),
                Described::Persistent(i) => At::Persistent(i),
                Described::None => return None,
            }
        }
    };
    let built = twin::standing(state, at)?;
    let entry = usize::from(*built.at.get(k as usize)?).checked_sub(1)?;
    let e = *built.entries.get(entry)?;
    if !built.made
        || built.heap != heap
        || built.part != state.part
        || built.live != state.seen.live
        || built.list != state.seen.list
        || (matches!(p.source, Source::Table(_))
            && (built.chunk != p.chunk || built.offset != p.offset || built.words.len() != p.len))
        || *built.words.get(k as usize)? != slot
        || e & crate::tablefill::INDEX != k
        || entry_kind(e) != larp_shader::ResourceType::Srv
        || Own::of(e) != Own::View
    {
        return None;
    }
    Some(())
}

#[cfg(all(windows, not(feature = "diagnostics")))]
pub(super) fn sources(
    state: &State, list: &HostList, packet: &compact::Packet,
) -> Result<(Arc<crate::descriptor::host::HostHeap>, [u32; 23]), &'static str> {
    use crate::descriptor::{self, stage};
    let heap = state.heaps[0];
    let live = state.live.serial();
    if heap == 0 || state.host_heaps != state.heaps || state.record_view_heap == 0
        || state.kept_list != list.id() || list.id() == 0 || state.seen.list != list.id()
        || state.tables_gone || state.unverified_list_view || live == 0 || state.seen.live != live
    {
        return Err("grading table recording");
    }
    let owner = descriptor::heap(heap as This).published_owner().ok_or("unpublished grading heap")?;
    if owner.heap.as_raw() as usize != state.record_view_heap {
        return Err("changed grading heap");
    }
    let slots: [u32; 23] = packet.words()[..23].try_into().map_err(|_| "grading table length")?;
    for (&slot, &(table, k)) in slots.iter().zip(&ENTRIES[3..]) {
        if let Some(n) = stage::numbered(slot) {
            // Staging published this slot to this heap. The matching live
            // serial prevents a displaced view from being reused.
            if !stage::region_in(&owner.heap) || !state.seen.named.test(n) {
                return Err("unproven staged grading view");
            }
        } else if single(state, heap, table, k, slot).is_none() {
            return Err("unproven dynamic grading view");
        }
    }
    Ok((owner, slots))
}

#[cfg(all(windows, not(feature = "diagnostics")))]
pub(super) fn publish(
    state: &State, list: &HostList, packet: &compact::Packet,
) -> Result<Box<GradeBundle>, &'static str> {
    let (owner, slots) = sources(state, list, packet)?;
    // SAFETY: compact::observe checked all unmodified words against both
    // physical table placements. No state mutator intervened. The staged
    // region and held singles publish via the CPU shadow. The returned
    // lease keeps this exact heap, and State keeps the live serial, slots
    // and backing resources through final reset/release once bound.
    unsafe { GradeBundle::publish(owner, state.record_view_heap, slots) }.map(Box::new)
}

#[cfg(not(all(windows, not(feature = "diagnostics"))))]
pub(super) fn publish(
    _: &State, _: &HostList, _: &compact::Packet,
) -> Result<Box<GradeBundle>, &'static str> {
    Err("grading table requires native replay")
}

#[cfg(all(test, windows, not(feature = "diagnostics")))]
mod tests {
    use super::*;
    use super::super::super::{OWN_SHIFT, OWED, Placed};

    #[test]
    fn a_dynamic_reservation_alone_is_never_a_publication() {
        const SLOT: u32 = 606_810;
        let mut state = State::default();
        let at = At::Slot(0);
        state.table_slots[0].resize_with(1, Default::default);
        state.seen.live = 19;
        state.seen.list = 10;
        let p = Placed { slot: 1, source: Source::Table(at), len: 4, chunk: 77, offset: 48 };
        state.scratch.tables.get_or_insert_with(Default::default).starts.push(p);
        let part = state.part;
        let b = state.built_mut(false, at);
        b.made = true;
        b.list = 10;
        b.live = 19;
        b.part = part;
        b.heap = 2;
        b.chunk = 77;
        b.offset = 48;
        b.words.extend([0, 0, 0, SLOT]);
        b.at.extend([0, 0, 0, 1]);
        let view = 3 | ((Own::View as u32) << OWN_SHIFT);
        b.entries.push(view | OWED);
        let check = |s: &State| single(s, 2, 1, 3, SLOT).is_some();
        assert!(!check(&state));
        // This is a synthetic title heap. Always remove it before drop.
        state.dynamic.push((2, SLOT - 1, 4));
        let results = (|| {
            check(&state).then_some(())?;
            for own in [Own::None, Own::Deferred, Own::Refused, Own::Place] {
                state.built_mut(false, at).entries[0] = 3 | ((own as u32) << OWN_SHIFT);
                (!check(&state)).then_some(())?;
            }
            for bad in [view ^ 1, view | (crate::tablefill::UAV << crate::tablefill::CLASS_SHIFT)] {
                state.built_mut(false, at).entries[0] = bad;
                (!check(&state)).then_some(())?;
            }
            state.built_mut(false, at).entries[0] = view;
            state.singles.heap = 2;
            state.singles.remaining = SLOT..SLOT + 1;
            (!check(&state)).then_some(())?;
            state.bundle_slots = std::mem::take(&mut state.singles);
            (!check(&state)).then_some(())?;
            state.bundle_slots = Default::default();
            check(&state).then_some(())?;
            state.seen.live += 1;
            (!check(&state)).then_some(())?;
            state.seen.live -= 1;
            state.scratch.tables.as_mut()?.starts[0].source = Source::Own(0);
            state.scratch.tables.as_mut()?.words.extend([0, 0, 0, SLOT]);
            (!check(&state)).then_some(())?;
            state.byte_views.insert((2, [1; 4], 1), SLOT);
            state.byte_views.insert((3, [1; 4], 0), SLOT);
            (!check(&state)).then_some(())?;
            state.byte_views.insert((2, [4; 4], 0), SLOT);
            check(&state).then_some(())?;
            state.scratch.tables.as_mut()?.words[3] += 1;
            (!check(&state)).then_some(())
        })();
        state.dynamic.clear();
        assert!(results.is_some());
    }
}
