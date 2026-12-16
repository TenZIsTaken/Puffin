//! Optional diagnostic ledger for SRVs written to the two physical regions
//! of one CPU shadow. The ledger never acquires a new resource by address.
//! Keep only weak owners until a live recording proves the exact slot.
use super::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use windows::core::Interface;

#[derive(Clone)]
enum Owner {
    Buffer(Weak<crate::shadow::Shadow>),
    Texture(Weak<crate::resource::HostTexture>),
    Event(Weak<crate::texevents::Hosted>),
}

struct Entry {
    owner: Owner,
    identity: usize,
    view: [u32; 10],
    shift: u32,
}

struct Generation<T> {
    next: u64,
    map: HashMap<u32, (u64, T)>,
}

impl<T> Default for Generation<T> {
    fn default() -> Self {
        Self { next: 0, map: HashMap::new() }
    }
}

impl<T> Generation<T> {
    fn replace(&mut self, index: u32, entry: T) {
        let Some(next) = self.next.checked_add(1) else {
            self.map.remove(&index);
            return;
        };
        self.next = next;
        self.map.insert(index, (next, entry));
    }

    fn erase(&mut self, first: u32, n: u32) {
        for index in first..first.saturating_add(n) {
            self.map.remove(&index);
        }
    }
}

#[derive(Default)]
pub(super) struct Ledger(Mutex<Generation<Entry>>);

pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| cfg!(all(windows, not(feature = "diagnostics")))
        && std::env::var_os("LARP_FULLSCREEN_PHYSICAL").is_some_and(|v| v == "1")
        && std::env::var_os("LARP_FULLSCREEN_TWIN").is_some()
        && std::env::var_os("LARP_FULLSCREEN_CAPTURE").is_some())
}

impl Ledger {
    pub(super) fn requested() -> Option<Arc<Self>> {
        enabled().then(Arc::default)
    }
}

impl ViewShadow {
    pub(super) fn forget(&self, index: u32, n: u32) {
        if let Some(ledger) = &self.ledger
            && let Some(offset) = Self::offset(self.first, index)
            && let Ok(mut table) = ledger.0.lock()
        {
            table.erase(index, n.min(Self::LEN - offset));
        }
    }

    pub(super) fn writer(&self, index: u32) -> Option<Writer<'_>> {
        let ledger = self.ledger.as_deref()?;
        Self::offset(self.first, index)?;
        self.forget(index, 1);
        Some(Writer { ledger, index })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Writer<'a> {
    ledger: &'a Ledger,
    index: u32,
}

// Do not read struct padding or the unused tail of a union. The same
// logical fields identify a byte-offset buffer and its element equivalent.
fn canonical(d: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> Option<[u32; 10]> {
    let mut words = [0; 10];
    words[..3].copy_from_slice(&[u32::try_from(d.Format.0).ok()?,
        u32::try_from(d.ViewDimension.0).ok()?, d.Shader4ComponentMapping]);
    // SAFETY: read only the tag-selected D3D12 union member.
    unsafe {
        match d.ViewDimension {
            D3D12_SRV_DIMENSION_BUFFER => {
                let b = d.Anonymous.Buffer;
                if b.StructureByteStride != 0 || b.NumElements == 0 {
                    return None;
                }
                words[4..9].copy_from_slice(&[b.FirstElement as u32,
                    (b.FirstElement >> 32) as u32, b.NumElements, 0, b.Flags.0 as u32]);
            }
            D3D12_SRV_DIMENSION_TEXTURE1D => {
                let t = d.Anonymous.Texture1D;
                words[4..7].copy_from_slice(&[t.MostDetailedMip, t.MipLevels, t.ResourceMinLODClamp.to_bits()]);
            }
            D3D12_SRV_DIMENSION_TEXTURE2D => {
                let t = d.Anonymous.Texture2D;
                words[4..8].copy_from_slice(&[t.MostDetailedMip, t.MipLevels, t.PlaneSlice,
                    t.ResourceMinLODClamp.to_bits()]);
            }
            D3D12_SRV_DIMENSION_TEXTURE2DARRAY => {
                let t = d.Anonymous.Texture2DArray;
                words[4..10].copy_from_slice(&[t.MostDetailedMip, t.MipLevels, t.FirstArraySlice,
                    t.ArraySize, t.PlaneSlice, t.ResourceMinLODClamp.to_bits()]);
            }
            D3D12_SRV_DIMENSION_TEXTURE3D => {
                let t = d.Anonymous.Texture3D;
                words[4..7].copy_from_slice(&[t.MostDetailedMip, t.MipLevels, t.ResourceMinLODClamp.to_bits()]);
            }
            _ => return None,
        }
    }
    Some(words)
}

impl Writer<'_> {
    fn store(self, owner: Owner, resource: &ID3D12Resource, d: &D3D12_SHADER_RESOURCE_VIEW_DESC, shift: u32) {
        let Some(view) = canonical(d) else { return };
        if let Ok(mut table) = self.ledger.0.lock() {
            table.replace(self.index, Entry { owner, identity: resource.as_raw() as usize, view, shift });
        }
    }

    pub(super) fn buffer(self, s: &Arc<crate::shadow::Shadow>, d: &D3D12_SHADER_RESOURCE_VIEW_DESC, shift: u32) {
        self.store(Owner::Buffer(Arc::downgrade(s)), &s.buffer, d, shift)
    }

    pub(super) fn texture(self, t: &Arc<crate::resource::HostTexture>, d: &D3D12_SHADER_RESOURCE_VIEW_DESC) {
        self.store(Owner::Texture(Arc::downgrade(t)), &t.texture, d, 0)
    }

    pub(super) fn event(self, e: &Arc<crate::texevents::Hosted>, r: &ID3D12Resource, d: &D3D12_SHADER_RESOURCE_VIEW_DESC) {
        self.store(Owner::Event(Arc::downgrade(e)), r, d, 0)
    }
}

pub(crate) enum Lease {
    Buffer(Arc<crate::shadow::Shadow>),
    Texture(Arc<crate::resource::HostTexture>),
    Event(Arc<crate::texevents::Hosted>),
}

impl Lease {
    pub(crate) fn resource(&self) -> Option<&ID3D12Resource> {
        match self {
            Self::Buffer(s) => Some(&s.buffer),
            Self::Texture(t) => Some(&t.texture),
            // Only recorded after this exact Hosted successfully returned
            // its immutable OnceLock. No allocation or drain can be started.
            Self::Event(e) => e.texture(crate::texevents::Maker::Slot),
        }
    }
}

pub(crate) struct Published {
    pub(crate) generation: u64,
    pub(crate) owner: Lease,
    pub(crate) view: [u32; 10],
    pub(crate) shift: u32,
}

impl HostHeap {
    /// Recording and staging ownership are checked separately by the
    /// caller. A descriptor observation alone never proves a live slot.
    pub(crate) fn physical_srv(&self, index: u32) -> Option<Published> {
        let ledger = self.shadow.as_ref()?.ledger.as_ref()?;
        let (generation, owner, identity, view, shift) = {
            let table = ledger.0.lock().ok()?;
            let (g, e) = table.map.get(&index)?;
            (*g, e.owner.clone(), e.identity, e.view, e.shift)
        };
        let owner = match owner {
            Owner::Buffer(s) => Lease::Buffer(s.upgrade()?),
            Owner::Texture(t) => Lease::Texture(t.upgrade()?),
            Owner::Event(e) => Lease::Event(e.upgrade()?),
        };
        if owner.resource()?.as_raw() as usize != identity || u32::from(self.slot_shift(index)) != shift
            || ledger.0.lock().ok()?.map.get(&index)?.0 != generation
        {
            return None;
        }
        Some(Published { generation, owner, view, shift })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_invalidates_released_replaced_and_exhausted_slots() {
        let mut g = Generation::default();
        for i in 17..25 { g.replace(i, false); }
        let first = g.map[&17].0;
        g.erase(18, 6);
        assert_eq!(g.map.len(), 2);
        assert!(g.map.contains_key(&24));
        g.replace(17, true);
        assert!(g.map[&17].0 > first && g.map[&17].1);
        g.next = u64::MAX;
        g.replace(17, false);
        assert!(!g.map.contains_key(&17));
    }

    #[test]
    fn captures_only_semantic_fields_and_all_array_ranges() {
        let mut d = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R16_UNORM, ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
            Shader4ComponentMapping: 5768, ..Default::default()
        };
        d.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_SRV {
            MostDetailedMip: 1, MipLevels: 2, FirstArraySlice: 3, ArraySize: 32,
            PlaneSlice: 0, ResourceMinLODClamp: 0.25,
        };
        assert_eq!(canonical(&d), Some([56, 5, 5768, 0, 1, 2, 3, 32, 0, 0.25f32.to_bits()]));
        d.ViewDimension = D3D12_SRV_DIMENSION_UNKNOWN;
        assert!(canonical(&d).is_none());
        d.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
        d.Anonymous.Buffer = D3D12_BUFFER_SRV {
            FirstElement: 1u64 << 33, NumElements: 5, StructureByteStride: 0,
            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
        };
        assert_eq!(&canonical(&d).unwrap()[4..], &[0, 2, 5, 0, 1, 0]);
    }
}
