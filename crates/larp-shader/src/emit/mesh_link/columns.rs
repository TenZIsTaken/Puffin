//! Independent pair specialization on D3D12. Remove vertex outputs and
//! pack interior holes only where both translations agree on the original
//! signature. No reassignment of registers, narrowing of system values or
//! clip analysis. A second comparison enforces the *predicted* new signatures.
use super::{
    Container, FourCC, HostShader, ShaderError, SigElement, link_mesh_read, mesh_requires_link,
    u32_at,
};
use crate::emit::bitcode::Kept;

thread_local! {
    static COLUMNS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(in crate::emit) fn active() -> bool {
    COLUMNS.get()
}

type Check<T> = Result<T, ShaderError>;

fn mismatch() -> ShaderError {
    ShaderError::Unsupported {
        offset: 0,
        what: "a mesh/pixel pair outside the column link contract",
    }
}

fn signature(c: &Container<'_>, tag: FourCC) -> Check<Vec<SigElement>> {
    let part = c.part(tag).ok_or_else(mismatch)?.data;
    let base = u32_at(part, 4)? as usize;
    let count = u32_at(part, 0)? as usize;
    if base != 8 || count > 128 || part.len() < base + 32 * count {
        return Err(mismatch());
    }
    let mut elements = crate::emit::signature(part)?;
    for (n, e) in elements.iter_mut().enumerate() {
        let at = base + n * 32;
        let mask = part[at + 24];
        if mask == 0 || mask > 15 || mask != ((1u8 << e.cols) - 1) << e.col {
            return Err(mismatch());
        }
        // OSG reports never-written components, ISG reports read components.
        let used = part[at + 25];
        e.usage = ((if tag == FourCC::OSG1 { !used } else { used }) & mask) >> e.col;
    }
    Ok(elements)
}

fn same(a: &SigElement, b: &SigElement) -> bool {
    a.index == b.index && a.name.eq_ignore_ascii_case(&b.name)
}

fn generic(e: &SigElement) -> bool {
    e.kind == 0
        && !e
            .name
            .get(..3)
            .is_some_and(|s| s.eq_ignore_ascii_case("SV_"))
}

fn unique(elements: &[SigElement]) -> bool {
    elements.iter().enumerate().all(|(at, element)| {
        !generic(element) || !elements[..at].iter().any(|other| same(element, other))
    })
}

struct Plan {
    vertex: Vec<SigElement>,
    inputs: Vec<SigElement>,
    bytes: u64,
}

impl Plan {
    fn derive(mut vertex: Vec<SigElement>, mut inputs: Vec<SigElement>, count: u32) -> Check<Self> {
        if count == 0 || count > 256 || !unique(&vertex) || !unique(&inputs) {
            return Err(mismatch());
        }
        // Limit the initial path to one-to-one generic varyings. Primitive
        // semantics, partial declarations and ambiguous matching stay base.
        if inputs.iter().filter(|e| generic(e)).count()
            != vertex.iter().filter(|e| generic(e)).count()
        {
            return Err(mismatch());
        }
        let mut removed = 0;
        for o in vertex.iter_mut().filter(|e| generic(e)) {
            let i = inputs
                .iter_mut()
                .find(|i| generic(i) && same(o, i))
                .ok_or_else(mismatch)?;
            if o.row.is_none()
                || o.half
                || i.half
                || o.row != i.row
                || o.col != i.col
                || o.cols != i.cols
                || o.comp != i.comp
                || i.usage & !o.usage != 0
            {
                return Err(mismatch());
            }
            let kept = Kept::of(0, i.usage);
            removed += u64::from(o.cols - kept.width());
            o.cols = kept.width();
            i.cols = o.cols;
            o.usage = kept.moved(o.usage);
            i.usage = kept.moved(i.usage);
        }
        vertex.retain(|o| o.cols != 0);
        inputs.retain(|i| i.cols != 0);
        Ok(Self {
            vertex,
            inputs,
            bytes: removed * 4 * u64::from(count).next_multiple_of(32),
        })
    }

    fn inspect(mesh: &[u8], pixel: &[u8]) -> Check<Self> {
        let m = Container::parse(mesh)?;
        let p = Container::parse(pixel)?;
        let limits = u32_at(m.part(FourCC::PSV0).ok_or_else(mismatch)?.data, 16)?;
        if mesh_requires_link(mesh)?
            || !super::outputs(&m, FourCC::ISG1)?.is_empty()
            || super::outputs(&m, FourCC::PSG1)?.iter().any(generic)
        {
            return Err(mismatch());
        }
        Self::derive(
            signature(&m, FourCC::OSG1)?,
            signature(&p, FourCC::ISG1)?,
            limits & 0xffff,
        )
    }

    fn verify(&self, original: &[u8], mesh: &HostShader, pixel: &HostShader) -> Check<()> {
        let old = Container::parse(original)?;
        let new = Container::parse(&mesh.dxil)?;
        let ps = Container::parse(&pixel.dxil)?;
        let part = |c: &Container<'_>| c.part(FourCC::PSV0).and_then(|p| u32_at(p.data, 16).ok());
        if self.vertex != signature(&new, FourCC::OSG1)?
            || self.inputs != signature(&ps, FourCC::ISG1)?
            || part(&old) != part(&new)
            || old.part(FourCC::PSG1).map(|p| p.data) != new.part(FourCC::PSG1).map(|p| p.data)
            || mesh_requires_link(&mesh.dxil)?
        {
            return Err(mismatch());
        }
        Ok(())
    }
}

/// Potential reduction of the per-group D3D12 output count, in bytes.
/// This does not measure hardware allocation or imply a speedup.
pub fn mesh_column_savings(ms: &[u8], ps: &[u8]) -> Check<u64> {
    Ok(Plan::inspect(ms, ps)?.bytes)
}

/// Compile a new pair under a shared component map. Callers must additionally
/// check both unchanged root ABIs and perform real pipeline validation.
/// A zero opportunity returns None without invoking either translator.
pub fn link_mesh_columns(
    source: &[u8],
    pixel: &[u8],
    ms: &[u8],
    ps: &[u8],
    quad: bool,
) -> Check<Option<(HostShader, HostShader, u64)>> {
    let plan = Plan::inspect(ms, ps)?;
    if plan.bytes == 0 {
        return Ok(None);
    }
    if larp_core::host::on_macos()
        || active()
        || super::INPUTS.with_borrow(Option::is_some)
        || super::UNREAD_OUT.with_borrow(Option::is_some)
        || super::IDLE_CLIP_OUT.get()
    {
        return Err(mismatch());
    }
    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            COLUMNS.set(false);
        }
    }
    COLUMNS.set(true);
    let _scope = Scope;
    let (linked, consumer) = link_mesh_read(source, pixel, ps, quad)?;
    plan.verify(ms, &linked, &consumer)?;
    Ok(Some((linked, consumer, plan.bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varying(index: u32, usage: u8) -> SigElement {
        SigElement {
            name: "TEXCOORD".into(),
            index,
            kind: 0,
            comp: 9,
            interp: 0,
            row: Some(index),
            col: 0,
            cols: 4,
            usage,
            half: false,
        }
    }

    #[test]
    fn interior_holes_and_unused_outputs_preserve_system_values_and_rows() {
        let mut clip = varying(1, 1);
        clip.name = "SV_ClipDistance".into();
        clip.kind = 6;
        let original = vec![varying(0, 15), clip.clone(), varying(2, 15), varying(3, 15)];
        let plan = Plan::derive(
            original,
            vec![clip.clone(), varying(0, 11), varying(2, 0), varying(3, 6)],
            33,
        )
        .unwrap();
        assert_eq!(plan.bytes, 7 * 4 * 64);
        assert_eq!(plan.vertex[1], clip);
        assert_eq!(plan.inputs[0], clip);
        assert_eq!(plan.vertex[0].cols, 3);
        assert_eq!(plan.inputs[1].usage, 7);
        assert_eq!(plan.vertex[2].row, Some(3));
        assert_eq!(plan.inputs[2].usage, 3);
        assert_eq!(plan.vertex.len(), 3);
    }

    #[test]
    fn all_partial_masks_retain_exact_count() {
        for mask in 1..=15u8 {
            let plan = Plan::derive(vec![varying(0, 15)], vec![varying(0, mask)], 128).unwrap();
            assert_eq!(plan.bytes, u64::from(4 - mask.count_ones()) * 512);
            assert_eq!(plan.inputs, plan.vertex);
            assert_eq!(plan.inputs[0].cols, mask.count_ones() as u8);
            assert_eq!(plan.inputs[0].usage, (1 << mask.count_ones()) - 1);
        }
    }

    #[test]
    fn disallow_inconsistent_or_ambiguous_varyings() {
        let x = varying(0, 15);
        for y in [
            SigElement {
                row: Some(1),
                ..x.clone()
            },
            SigElement {
                col: 1,
                ..x.clone()
            },
            SigElement {
                half: true,
                ..x.clone()
            },
            SigElement {
                cols: 3,
                ..x.clone()
            },
            SigElement {
                comp: 4,
                ..x.clone()
            },
            SigElement {
                index: 1,
                ..x.clone()
            },
        ] {
            assert!(Plan::derive(vec![x.clone()], vec![y], 128).is_err());
        }
        assert!(Plan::derive(vec![varying(0, 13)], vec![x.clone()], 128).is_err());
        let duplicates = vec![x.clone(), x];
        assert!(Plan::derive(duplicates.clone(), duplicates, 128).is_err());
    }

    #[test]
    fn failed_link_restores_normal_translation() {
        assert!(!active());
        assert!(link_mesh_columns(&[], &[], &[], &[], false).is_err());
        assert!(!active());
    }
}
