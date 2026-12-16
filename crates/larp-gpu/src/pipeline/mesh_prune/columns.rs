//! Native D3D12 paired translation. Use only on the isolated replay path.
//! Program choice must be stable even when the cache fills or is reclaimed.
use super::{
    LINK_STORED, LINKED, Pair, Pruned, Shader, TranslationMode, Variant, same_bindings, translation,
};
use larp_shader::emit;
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use std::time::Instant;

const MAX_PAIRS: usize = 8192;
const MAX_BYTES: u64 = 64 << 20;
static ACCEPTED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

pub(in crate::pipeline) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    cfg!(all(
        target_os = "windows",
        feature = "replay",
        not(feature = "diagnostics")
    )) && *ON.get_or_init(|| {
        !larp_core::host::on_wine()
            && !larp_core::host::on_macos()
            && std::env::var("LARP_MESH_COLUMNS").as_deref() == Ok("1")
    })
}

// Do not mix two translation environments on this path. In particular, a
// declined replacement may still use the unpromoted binding convention.
fn compatible(variant: Variant, mesh: TranslationMode, pixel: TranslationMode) -> bool {
    !variant.fallback
        && !variant.lean
        && !mesh.quad
        && pixel.quad == variant.quad
        && !mesh.unpromoted
        && (TranslationMode {
            quad: variant.quad,
            ..mesh
        }) == pixel
}

fn cacheable(entries: usize, bytes: u64, added: u64) -> bool {
    entries < MAX_PAIRS && bytes.checked_add(added).is_some_and(|n| n <= MAX_BYTES)
}

pub(in crate::pipeline) fn compile(
    ms: &Shader,
    ps: Option<&Shader>,
    variant: Variant,
    ms_bytes: &[u8],
    ps_bytes: &[u8],
) -> Option<Pruned> {
    let ps = ps?;
    if ms_bytes.is_empty() || ps_bytes.is_empty() || variant.lean || variant.fallback {
        return None;
    }
    let m = translation(ms, false, false, false).filter(|t| !t.replaced)?;
    let p = translation(ps, variant.quad, false, false).filter(|t| !t.replaced)?;
    if !compatible(variant, m.mode, p.mode) {
        return None;
    }
    let key = Pair {
        mesh: *blake3::hash(ms_bytes).as_bytes(),
        pixel: *blake3::hash(ps_bytes).as_bytes(),
        mesh_source: *blake3::hash(&ms.container).as_bytes(),
        pixel_source: Some(*blake3::hash(&ps.container).as_bytes()),
        variant,
        mesh_mode: m.mode,
        pixel_mode: Some((p.mode, false)),
    };
    // The native and Metal paths are mutually exclusive within a process.
    // Share reclamation with the existing cache, including negative hits.
    let cached = LINKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(&key).cloned());
    if let Some(value) = cached {
        super::note_link_cache_lookup(true);
        return value;
    }
    let start = Instant::now();
    let result = p.mode.scoped(|| {
        let (mut a, mut b, savings) = emit::link_mesh_columns(
            &ms.container,
            &ps.container,
            ms_bytes,
            ps_bytes,
            variant.quad,
        )
        .ok()??;
        if !same_bindings(&mut a, &m.host) || !same_bindings(&mut b, &p.host) {
            return None;
        }
        Some(Pruned {
            mesh: a.dxil.into(),
            pixel: Some(b.dxil.into()),
            savings,
        })
    });
    let size = result.as_ref().map_or(0, |r| {
        (r.mesh.len() + r.pixel.as_deref().map_or(0, <[u8]>::len)) as u64
    });
    {
        let mut guard = LINKED.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_default();
        let store =
            cacheable(map.len(), LINK_STORED.load(Relaxed), size) && !map.contains_key(&key);
        if store {
            map.insert(key, result.clone());
        }
        super::note_link_cache_miss(start.elapsed(), if store { size } else { 0 });
    }
    super::note_link_cache_lookup(false);
    result
}

pub(in crate::pipeline) fn report(ms: &Shader, pair: &Pruned, accepted: bool) {
    let n = if accepted { &ACCEPTED } else { &REFUSED }.fetch_add(1, Relaxed) + 1;
    if n <= 3 || n.is_multiple_of(250) {
        tracing::info!(n, accepted, mesh = %ms.hash, output_bytes_saved = pair.savings, "mesh column pipeline");
    }
    #[cfg(test)]
    eprintln!(
        "mesh column pipeline mesh={} accepted={accepted} reduction={}",
        ms.hash, pair.savings
    );
}

#[cfg(test)]
pub(in crate::pipeline) fn counts() -> (u64, u64) {
    (ACCEPTED.load(Relaxed), REFUSED.load(Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_mixed_scopes_or_unpromoted_retries() {
        let mode = TranslationMode::default();
        let variant = Variant {
            quad: false,
            lean: false,
            fallback: false,
        };
        assert!(compatible(variant, mode, mode));
        let quad = TranslationMode { quad: true, ..mode };
        assert!(compatible(
            Variant {
                quad: true,
                ..variant
            },
            mode,
            quad
        ));
        assert!(!compatible(variant, mode, quad));
        assert!(!compatible(variant, quad, quad));
        assert!(!compatible(
            Variant {
                lean: true,
                ..variant
            },
            mode,
            mode
        ));
        assert!(!compatible(
            Variant {
                fallback: true,
                ..variant
            },
            mode,
            mode
        ));
        let disabled = TranslationMode {
            indexed_disabled: true,
            ..mode
        };
        assert!(!compatible(variant, mode, disabled));
        let stock = TranslationMode {
            unpromoted: true,
            ..mode
        };
        assert!(!compatible(variant, stock, stock));
    }
    #[test]
    fn positive_and_negative_entries_are_bounded() {
        assert!(cacheable(MAX_PAIRS - 1, MAX_BYTES, 0));
        assert!(!cacheable(MAX_PAIRS, 0, 0));
        assert!(!cacheable(0, MAX_BYTES, 1));
        assert!(!cacheable(1, u64::MAX, 1));
    }
}
