//! Finish one setter span by issuing its direct draw or dispatch on the
//! same native list and state borrow. There is no recording cache here.
//! All arguments, upload decisions, pipeline checks and resources still go
//! through State. In particular, never turn two draws into a single one.

use super::{Commands, Plain, Word, work};
use crate::list::{ChunkCounts, USE_THREAD_DIMENSIONS};

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_THIN_DIRECT").is_some_and(|v| v == "1") && !crate::host::on_wine()
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command {
    Draw(u32, u32, u32, u32),
    Indexed(u32, u32, u32, i32, u32),
    Dispatch(u32, u32, u32, bool),
    Mesh(u32),
}

impl Command {
    /// The same functions and counters as list::state's direct wrappers.
    /// The caller already resolved the worker-owned back list and acquired
    /// its state. None of these operations may reach through with_state.
    #[inline]
    pub(super) fn issue(
        self,
        host: &crate::host::HostList,
        state: &mut crate::draw::State,
        counts: &mut ChunkCounts,
    ) {
        match self {
            Self::Draw(n, instances, first, base) => {
                let _zone = larp_tracy::zone_fine!("list: draw");
                counts.draws += 1;
                state.draw(host, n, instances, first, base);
            }
            Self::Indexed(n, instances, first, base, instance) => {
                let _zone = larp_tracy::zone_fine!("list: draw");
                counts.draws += 1;
                state.draw_indexed(host, n, instances, first, base, instance);
            }
            Self::Dispatch(x, y, z, threads) => {
                let _zone = larp_tracy::zone_fine!("list: dispatch");
                counts.dispatches += 1;
                state.dispatch(host, x, y, z, threads);
            }
            Self::Mesh(x) => {
                let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
                counts.draws += 1;
                state.dispatch_mesh(host, x);
            }
        }
    }
}

/// Called only inside the setter closure. A missing host, abandoned
/// recording, external call, or observation guard cannot enter this path.
/// Inspect one whole command without changing progress on refusal. The
/// ordinary loop polls abandonment *before* executing each 64th command.
#[inline]
pub(super) fn take(
    stream: &mut Commands<'_>,
    calls: &mut u64,
    retired: &mut work::Meter,
) -> Option<Command> {
    if *calls & 63 == 63 {
        return None;
    }
    let (&header, rest) = stream.0.split_first()?;
    let op = header & 0xffff;
    let len = (header >> 16) as usize;
    let (args, tail) = rest.split_at_checked(len)?;
    let command = match *args {
        [n, instances, first, base] if op == Plain::DRAW as u64 => {
            Command::Draw(n as u32, instances as u32, first as u32, base as u32)
        }
        [n, instances, first, base, instance] if op == Plain::DRAW_INDEXED as u64 => {
            Command::Indexed(
                n as u32,
                instances as u32,
                first as u32,
                i32::unword(base),
                instance as u32,
            )
        }
        [x, y, z] if op == Plain::DISPATCH as u64 => {
            Command::Dispatch(x as u32, y as u32, z as u32, false)
        }
        [x, y, z, flags] if op == Plain::DISPATCH_X as u64 => Command::Dispatch(
            x as u32,
            y as u32,
            z as u32,
            flags as u32 & USE_THREAD_DIMENSIONS != 0,
        ),
        // Leave unsupported dimensions, indirect addresses, flags and
        // payloads to the original wrappers including their diagnostics.
        [x, 1, 1] if op == Plain::DISPATCH_MESH as u64 => Command::Mesh(x as u32),
        [x, 0, 0, 0] if op == Plain::DISPATCH_MESH_X as u64 => Command::Mesh(x as u32),
        _ => return None,
    };
    stream.0 = tail;
    *calls += 1;
    retired.note(op);
    Some(command)
}

#[cfg(test)]
mod tests;
