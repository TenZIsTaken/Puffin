//! A second, independently selectable mesh binary. The ordinary translation
//! remains the authority for all descriptors and the indexed suffix.
use super::{HostShader, HwStage, UserData, bitcode::opt, shader::Shader};
use std::cell::RefCell;

#[derive(Debug)]
pub struct ProjectedMesh {
    pub dxil: Vec<u8>,
    /// Additional physical words at index base.user_data.len() + ordinal.
    /// Each source is (title root slot, entry of the final t252 list).
    pub entries: Vec<(u8, u32)>,
    /// Full width including any final padding, measured in DWORDs.
    pub width: u32,
}

struct Request {
    words: Vec<UserData>,
    cost: u32,
    attempted: bool,
    result: Option<(Vec<(u8, u32)>, u32)>,
}

thread_local! {
    static SIBLING: RefCell<Option<Request>> = const { RefCell::new(None) };
}

pub(super) fn apply(shader: &mut Shader) -> bool {
    SIBLING.with_borrow_mut(|slot| {
        let Some(request) = slot else { return false };
        if std::mem::replace(&mut request.attempted, true) {
            // Retry under another lowering must not inherit the first map.
            request.result = None;
            return false;
        }
        let Some(entries) = opt::table_projection::project(shader, &request.words, request.cost)
        else {
            return false;
        };
        request.result = Some((entries, shader.user_data.next_multiple_of(4)));
        true
    })
}

/// Re-emit under the caller's original translation settings. Never cache
/// this binary as the base shader. The host must have a complete mirror
/// of every referenced placement before it can select this sibling.
pub fn project_mesh_tables(source: &[u8], base: &HostShader) -> Option<ProjectedMesh> {
    if base.stage != HwStage::Ms
        || base.indexed_srv_inputs()?.is_empty()
        || !base
            .user_data
            .iter()
            .enumerate()
            .all(|(i, w)| i == w.index as usize)
        || SIBLING.with_borrow(Option::is_some)
        || super::mesh_link::columns_active()
        || larp_core::host::on_wine()
    {
        return None;
    }
    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            SIBLING.set(None);
        }
    }
    SIBLING.set(Some(Request {
        words: base.user_data.clone(),
        cost: base.root_dwords(),
        attempted: false,
        result: None,
    }));
    let _scope = Scope;
    let mut candidate = super::translate(source).ok()?;
    let (entries, width) = SIBLING.take()?.result?;
    let dxil = std::mem::take(&mut candidate.dxil);
    let mut metadata = base.clone();
    metadata.dxil.clear();
    if candidate != metadata
        || dxil.is_empty()
        || entries.is_empty()
        || (base.user_data.len() + entries.len()).next_multiple_of(4) != width as usize
        || base.root_dwords() - base.user_data_dwords() + width > super::stage_root_cap(HwStage::Ms)
    {
        return None;
    }
    Some(ProjectedMesh {
        dxil,
        entries,
        width,
    })
}
