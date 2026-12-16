//! Give identical root-view sets the same physical order. The binder still
//! walks the logical vectors in the translator's original order. In particular
//! no descriptor lookup, refresh, hazard or lifetime operation moves.
//!
//! Each invocation covers just one register class of one stage. Root constants,
//! explicit promoted tables, static samplers and other stages stay in place.
//! Reordering a D3D12 parameter moves the whole parameter including visibility,
//! range pointer, register space, type and volatility. Table storage stays put.

use super::OnceLock;
use smallvec::SmallVec;

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_ROOT_ORDER").as_deref() == Ok("1"))
}

type View = (u8, u32);
type PromotedCbv = (u8, u32, u32);
type PromotedSrv = (u8, u8, u32, u32, u32);

/// Two orders of one canonical signature are equivalent for root constants
/// and directly addressed, explicitly volatile data. Static data might have
/// changed since the previous set. Force a fresh setter at every transition
/// that would formerly have selected a different root.
#[derive(Default, Copy, Clone, Debug)]
pub(crate) struct History {
    pub(crate) class: u32,
    pub(crate) volatile: u64,
}

impl History {
    pub(crate) fn switch(self, previous: &mut u32) -> bool {
        if *previous == self.class {
            return self.class == u32::MAX;
        }
        *previous = self.class;
        true
    }
}

pub(super) struct Builder([u8; 64]);

impl Builder {
    pub(super) fn new() -> Self {
        Self([0; 64])
    }

    pub(super) fn finish(&self, params: &[super::D3D12_ROOT_PARAMETER1]) -> History {
        use super::*;
        let class = intern(self.0);
        let mut volatile = 0;
        for (i, p) in params.iter().enumerate() {
            if matches!(
                p.ParameterType,
                D3D12_ROOT_PARAMETER_TYPE_SRV | D3D12_ROOT_PARAMETER_TYPE_UAV
            ) {
                // SAFETY: this is a root descriptor, never a table or constants.
                let flags = unsafe { p.Anonymous.Descriptor.Flags };
                if flags == D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE {
                    volatile |= 1_u64 << i;
                }
            }
        }
        History { class, volatile }
    }
}

/// Equality is exact, never equality of hashes. Only a small ID is stored per
/// PSO. An overfull table forces conservative switches even on repeats.
fn intern(mapping: [u8; 64]) -> u32 {
    use std::collections::HashMap;
    use std::sync::Mutex;
    if mapping == [0; 64] {
        return 0;
    }
    static IDS: OnceLock<Mutex<HashMap<[u8; 64], u32>>> = OnceLock::new();
    let mut ids = IDS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(id) = ids.get(&mapping) {
        return *id;
    }
    if ids.len() >= 4096 {
        return u32::MAX;
    }
    let next = ids.len() as u32 + 1;
    ids.insert(mapping, next);
    next
}

impl Builder {
    /// Require a bijection before writing anything, including in release builds.
    /// Older shared system SRVs refer to another stage and consumed no parameter
    /// here. New ones have two references (ordinary and shared), but only one
    /// physical parameter. Keep the shared lookup valid for the next stage.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn canonicalize<T: Copy>(
        &mut self,
        params: &mut [T],
        first: usize,
        slots: &[u8],
        srv: bool,
        views: &mut [View],
        cbvs: &mut [PromotedCbv],
        srvs: &mut [PromotedSrv],
        shared: &mut [View],
    ) -> bool {
        let end = params.len();
        if first >= end || end > 64 || end - first < 2 || slots.len() > 64 {
            return false;
        }
        let n = end - first;
        let mut emitted = SmallVec::<[u8; 16]>::new();
        for &slot in slots {
            if srv
                && shared
                    .iter()
                    .any(|&(s, p)| s == slot && (p as usize) < first)
            {
                continue;
            }
            emitted.push(slot);
        }
        if emitted.len() != n || emitted.windows(2).all(|w| w[0] <= w[1]) {
            return false;
        }

        let current = first as u32..end as u32;
        let mut covered = 0_u64;
        let mut claim = |index: u32, expect: Option<u8>| {
            if !current.contains(&index) {
                return false;
            }
            let at = index as usize - first;
            if covered & (1 << at) != 0 || expect.is_some_and(|s| s != emitted[at]) {
                return false;
            }
            covered |= 1 << at;
            true
        };
        for &(slot, index) in views.iter() {
            if srv && (index as usize) < first && shared.contains(&(slot, index)) {
                continue;
            }
            if !claim(index, Some(slot)) {
                return false;
            }
        }
        // Promoted CBVs have no register in their binding tuple. Their physical
        // order, like the other emitted views, is defined by the source slot list.
        for &(_, _, index) in cbvs.iter() {
            if index as usize >= first && (srv || !claim(index, None)) {
                return false;
            }
        }
        for &(ordinal, _, _, _, index) in srvs.iter() {
            if (index as usize) < first {
                continue;
            }
            let Some(slot) = larp_shader::emit::PROMOTED_SRV_BASE.checked_add(ordinal) else {
                return false;
            };
            if !srv || !claim(index, Some(slot)) {
                return false;
            }
        }
        if covered.count_ones() as usize != n
            || shared
                .iter()
                .any(|&(s, p)| p as usize >= first && (!srv || !views.contains(&(s, p))))
        {
            return false;
        }
        let mut order = (0..n).collect::<SmallVec<[usize; 16]>>();
        order.sort_unstable_by_key(|&old| emitted[old]);
        if order.windows(2).any(|w| emitted[w[0]] == emitted[w[1]]) {
            return false;
        }

        let mut dest = [0u8; 64];
        for (new, &old) in order.iter().enumerate() {
            dest[old] = (first + new) as u8;
            // Zero denotes an unchanged index even in groups with no permutation.
            self.0[first + old] = dest[old] ^ (first + old) as u8;
        }
        let update = |index: &mut u32| {
            if current.contains(index) {
                *index = u32::from(dest[*index as usize - first]);
            }
        };
        let values = &mut params[first..];
        // Move complete parameters in place using the inverse permutation.
        for start in 0..n {
            let mut hole = start;
            let saved = values[hole];
            while order[hole] != start {
                let next = order[hole];
                values[hole] = values[next];
                order[hole] = hole;
                hole = next;
            }
            values[hole] = saved;
            order[hole] = hole;
        }
        for (_, p) in views.iter_mut().chain(shared) {
            update(p);
        }
        for (_, _, p) in cbvs {
            update(p);
        }
        for (_, _, _, _, p) in srvs {
            update(p);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Serialize actual D3D12 1.1 roots, including a table pointer and an
    /// ALL-visible system SRV. This is a CPU serialization check only.
    #[test]
    fn actual_serializations_coalesce_only_exact_register_sets() {
        use super::super::*;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        let range = D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 99,
            RegisterSpace: ROOT_CBV_SPACE,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let make = |slots: [u8; 3], change: bool, reorder: bool| {
            let mut params = vec![D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: USER_DATA_SPACE,
                        Num32BitValues: 8,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_MESH,
            }];
            let mut shared = vec![];
            let mut views = vec![];
            for &slot in &slots {
                let at = params.len() as u32;
                views.push((slot, at));
                if slot == 252 {
                    shared.push((slot, at));
                }
                params.push(if slot == 99 {
                    D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                NumDescriptorRanges: 1,
                                pDescriptorRanges: &range,
                            },
                        },
                        ShaderVisibility: D3D12_SHADER_VISIBILITY_MESH,
                    }
                } else {
                    D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                                ShaderRegister: u32::from(slot),
                                RegisterSpace: ROOT_CBV_SPACE,
                                Flags: if slot == 252 || change {
                                    D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE
                                } else {
                                    D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
                                },
                            },
                        },
                        ShaderVisibility: if slot == 252 {
                            D3D12_SHADER_VISIBILITY_ALL
                        } else {
                            D3D12_SHADER_VISIBILITY_MESH
                        },
                    }
                });
            }
            let mut builder = Builder::new();
            if reorder {
                builder.canonicalize(
                    &mut params,
                    1,
                    &slots,
                    true,
                    &mut views,
                    &mut [],
                    &mut [],
                    &mut shared,
                );
            }
            let history = builder.finish(&params);
            assert_eq!(root_param_dwords(&params), 13);
            for (&slot, &(reg, at)) in slots.iter().zip(&views) {
                assert_eq!(slot, reg);
                let param = params[at as usize];
                if slot == 99 {
                    assert_eq!(
                        param.ParameterType,
                        D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE
                    );
                    // SAFETY: matching table arm, range remains live.
                    assert_eq!(
                        unsafe { param.Anonymous.DescriptorTable.pDescriptorRanges },
                        &range as *const _
                    );
                } else {
                    assert_eq!(param.ParameterType, D3D12_ROOT_PARAMETER_TYPE_SRV);
                    // SAFETY: matching descriptor arm.
                    assert_eq!(
                        unsafe { param.Anonymous.Descriptor.ShaderRegister },
                        u32::from(slot)
                    );
                }
                assert_eq!(
                    history.volatile & (1 << at) != 0,
                    slot == 252 || (slot != 99 && change)
                );
            }
            let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
                Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,
                Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                    Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                        NumParameters: params.len() as u32,
                        pParameters: params.as_ptr(),
                        NumStaticSamplers: 0,
                        pStaticSamplers: std::ptr::null(),
                        Flags: root_flags(false, true, true, false, true),
                    },
                },
            };
            let mut blob: Option<ID3DBlob> = None;
            // SAFETY: all pointed-to storage remains alive until serialization returns.
            unsafe { D3D12SerializeVersionedRootSignature(&desc, &mut blob, None) }.unwrap();
            let blob = blob.unwrap();
            // SAFETY: the blob owns these readable bytes until after the copy.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                )
            }
            .to_vec();
            (bytes, history.class)
        };
        let original = make([3, 99, 252], false, false);
        let mut identities = std::collections::HashSet::new();
        for slots in [
            [3, 99, 252],
            [3, 252, 99],
            [99, 3, 252],
            [99, 252, 3],
            [252, 3, 99],
            [252, 99, 3],
        ] {
            let (bytes, class) = make(slots, false, true);
            assert_eq!(bytes, original.0);
            assert!(identities.insert(class));
            assert_ne!(make(slots, true, true).0, original.0);
            assert_ne!(
                make(slots.map(|s| if s == 3 { 4 } else { s }), false, true).0,
                original.0
            );
            assert_eq!(make(slots, false, false).0 == original.0, slots.is_sorted());
        }
    }
    #[test]
    fn equivalent_orders_share_ids_and_only_explicitly_volatile_views_can_persist() {
        use super::super::*;
        let descriptor = |kind, flags| D3D12_ROOT_PARAMETER1 {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 0,
                    RegisterSpace: 1,
                    Flags: flags,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let volatile = D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE;
        let params = [
            descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, volatile),
            descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV, volatile),
            descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, volatile),
            descriptor(
                D3D12_ROOT_PARAMETER_TYPE_SRV,
                D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
            ),
            D3D12_ROOT_PARAMETER1::default(),
        ];
        let run = |mut slots: [u8; 3]| {
            let mut builder = Builder::new();
            let mut refs = [(slots[0], 0), (slots[1], 1), (slots[2], 2)];
            let source = slots;
            builder.canonicalize(
                &mut slots,
                0,
                &source,
                true,
                &mut refs,
                &mut [],
                &mut [],
                &mut [],
            );
            builder.finish(&params)
        };
        let control = run([1, 2, 3]);
        assert_eq!(control.class, 0);
        assert_eq!(control.volatile, 5);
        let x = run([2, 3, 1]);
        let y = run([3, 1, 2]);
        assert_ne!(x.class, control.class);
        assert_ne!(x.class, y.class);
        assert_eq!(x.class, run([2, 3, 1]).class);
        assert_eq!(x.volatile, 5);
    }

    #[test]
    fn every_order_preserves_binding_sequence_and_parameter_metadata() {
        fn check(slots: &mut [u8], start: usize) {
            if start != slots.len() {
                for i in start..slots.len() {
                    slots.swap(start, i);
                    check(slots, start + 1);
                    slots.swap(start, i);
                }
                return;
            }
            // Treat each view as an opaque full parameter (including flags,
            // visibility, type, and descriptor or range identity).
            let value = |s: u8| (s, 1 + s % 3, u64::from(s) << 34);
            let prefix = [value(19), value(4)];
            let mut params = prefix.to_vec();
            params.extend(slots.iter().copied().map(value));
            let mut views: Vec<_> = slots
                .iter()
                .enumerate()
                .map(|(i, &s)| (s, 2 + i as u32))
                .collect();
            let mut shared = vec![(19, 0), *views.iter().find(|a| a.0 == 252).unwrap()];
            let changed = Builder::new().canonicalize(
                &mut params,
                2,
                slots,
                true,
                &mut views,
                &mut [],
                &mut [],
                &mut shared,
            );
            assert_eq!(changed, !slots.is_sorted());
            assert_eq!(&params[..2], &prefix);
            assert!(params[2..].is_sorted());
            for (&slot, &(logical, index)) in slots.iter().zip(&views) {
                assert_eq!(slot, logical);
                assert_eq!(params[index as usize], value(slot));
            }
            assert_eq!(shared, [(19, 0), (252, 7)]);
        }
        check(&mut [255, 252, 3, 0, 20, 249, 11], 0);
    }

    #[test]
    fn both_stages_reuse_the_same_system_srv() {
        let mut params = vec![255, 252, 3];
        let mut shared = [(255, 0), (252, 1)];
        let mut a = [(255, 0), (252, 1), (3, 2)];
        assert!(Builder::new().canonicalize(
            &mut params,
            0,
            &[255, 252, 3],
            true,
            &mut a,
            &mut [],
            &mut [],
            &mut shared
        ));
        assert_eq!(a, [(255, 2), (252, 1), (3, 0)]);
        assert_eq!(shared, [(255, 2), (252, 1)]);
        params.extend_from_slice(&[11, 1, 7]);
        let mut b = [(11, 3), (255, 2), (1, 4), (252, 1), (7, 5)];
        assert!(Builder::new().canonicalize(
            &mut params,
            3,
            &[11, 255, 1, 252, 7],
            true,
            &mut b,
            &mut [],
            &mut [],
            &mut shared
        ));
        assert_eq!(params, [3, 252, 255, 1, 7, 11]);
        assert_eq!(b, [(11, 5), (255, 2), (1, 3), (252, 1), (7, 4)]);
        assert_eq!(shared, [(255, 2), (252, 1)]);
    }

    #[test]
    fn promotion_metadata_is_logical_while_destinations_are_physical() {
        let mut params = vec![250, 3, 1];
        let mut cbvs = [(2, 104, 0)];
        let mut views = [(3, 1), (1, 2)];
        assert!(Builder::new().canonicalize(
            &mut params,
            0,
            &[250, 3, 1],
            false,
            &mut views,
            &mut cbvs,
            &mut [],
            &mut []
        ));
        assert_eq!(cbvs, [(2, 104, 2)]);
        let reg = larp_shader::emit::PROMOTED_SRV_BASE;
        assert!(reg > 3);
        params.extend_from_slice(&[reg, 3, 1]);
        let mut srvs = [(0, 8, 128, 2048, 3)];
        let mut srv = [(3, 4), (1, 5)];
        assert!(Builder::new().canonicalize(
            &mut params,
            3,
            &[reg, 3, 1],
            true,
            &mut srv,
            &mut cbvs,
            &mut srvs,
            &mut []
        ));
        assert_eq!(srvs, [(0, 8, 128, 2048, 5)]);
        assert_eq!(params, [1, 3, 250, 1, 3, reg]);
        assert_eq!(srv, [(3, 4), (1, 3)]);
        params.extend_from_slice(&[255, 252]);
        let mut uav = [(255, 6), (252, 7)];
        assert!(Builder::new().canonicalize(
            &mut params,
            6,
            &[255, 252],
            false,
            &mut uav,
            &mut cbvs,
            &mut srvs,
            &mut [(255, 4)]
        ));
        assert_eq!(cbvs, [(2, 104, 2)]);
        assert_eq!(srvs, [(0, 8, 128, 2048, 5)]);
        assert_eq!(uav, [(255, 7), (252, 6)]);
    }
    #[test]
    fn duplicate_missing_and_foreign_destinations_decline_without_mutation() {
        for (slots, old) in [
            ([4, 3, 1], [(4, 0), (1, 1), (3, 2)]),
            ([4, 3, 1], [(4, 1), (3, 2), (1, 2)]),
            ([4, 3, 1], [(4, 1), (3, 2), (1, 4)]),
            ([4, 3, 4], [(4, 1), (3, 2), (4, 3)]),
        ] {
            let mut params = [70, slots[0], slots[1], slots[2]];
            let mut fresh = old;
            assert!(!Builder::new().canonicalize(
                &mut params,
                1,
                &slots,
                true,
                &mut fresh,
                &mut [],
                &mut [],
                &mut []
            ));
            assert_eq!(params, [70, slots[0], slots[1], slots[2]]);
            assert_eq!(fresh, old);
        }
        let mut params = [4, 3, 1];
        let mut missing = [(4, 0), (1, 2)];
        assert!(!Builder::new().canonicalize(
            &mut params,
            0,
            &[4, 3, 1],
            false,
            &mut missing,
            &mut [],
            &mut [],
            &mut []
        ));
        assert_eq!(params, [4, 3, 1]);
        assert_eq!(missing, [(4, 0), (1, 2)]);
    }

    #[test]
    fn bounded_by_the_signature_limit() {
        for count in 0..=65 {
            let slots: Vec<_> = (0..count).rev().collect();
            let mut params = slots.clone();
            let mut views: Vec<_> = slots
                .iter()
                .enumerate()
                .map(|(i, &s)| (s, i as u32))
                .collect();
            assert_eq!(
                Builder::new().canonicalize(
                    &mut params,
                    0,
                    &slots,
                    false,
                    &mut views,
                    &mut [],
                    &mut [],
                    &mut []
                ),
                (2..=64).contains(&count)
            );
            for &(s, i) in &views {
                assert_eq!(params[i as usize], s);
            }
        }
    }
}
