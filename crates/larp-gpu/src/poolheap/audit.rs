//! Read-only alias projections. Exact mapped bytes are a candidate filter,
//! never a proof that GPU lifetimes, transitions and initialization agree.
//! Keep the observation outside the allocator's choice of layout.

use super::{AliasPolicy, Member, PAGE, STATE, castable_info, state};
use std::collections::HashMap;
use std::sync::LazyLock;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R11G11B10_FLOAT;

pub(super) fn enabled() -> bool {
    static ENABLED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("LARP_ALIAS_AUDIT").as_deref() == Ok("1")
            && std::env::var("LARP_MEM_LOG").as_deref() == Ok("1")
    });
    *ENABLED
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Request {
    None,
    Seen,
    Mismatch,
}

impl Request {
    fn observe(self, matches: bool) -> Self {
        if matches && self != Self::Mismatch { Self::Seen } else { Self::Mismatch }
    }
}

// A second request for the same description is usually another lookup.
// Do not count it as another host resource. Conflicting descriptions make
// the member ambiguous for the rest of its life.
pub(super) fn requested(address: usize, desc: &D3D12_RESOURCE_DESC) {
    let mut g = state();
    if let Some(member) = g.as_mut().and_then(|s| s.members.get_mut(&address)) {
        member.request = member.request.observe(member.desc == *desc);
    }
}

type Page = [usize; 2];
type Span = (Page, usize, usize);

// Include both ends within each physical page, in virtual address order.
// A missing page cannot be removed from the key or filled by a neighbor.
fn coverage(from: usize, to: usize, pages: &[(usize, Page)]) -> Option<Vec<Span>> {
    if from >= to {
        return None;
    }
    let mut at = from & !(PAGE - 1);
    let first = pages.partition_point(|&(a, _)| a < at);
    let mut spans = Vec::new();
    for &(a, id) in &pages[first..] {
        if a != at {
            return None;
        }
        let next = a.checked_add(PAGE)?;
        spans.push((id, from.saturating_sub(a), to.min(next) - a));
        if next >= to {
            return Some(spans);
        }
        at = next;
    }
    None
}

// Exact byte union across partial, repeated and overlapping page spans.
fn union_bytes(mut spans: Vec<Span>) -> u64 {
    spans.sort_unstable();
    let (mut last, mut end, mut bytes) = (None, 0, 0u64);
    for (page, lo, hi) in spans {
        if last != Some(page) {
            end = 0;
            last = Some(page);
        }
        bytes += hi.saturating_sub(lo.max(end)) as u64;
        end = end.max(hi);
    }
    bytes
}

#[derive(Default, Debug)]
struct Projection {
    unrequested: usize,
    excluded: usize,
    observed: usize,
    guest_bytes: u64,
    unique_bytes: u64,
    host_bytes: u64,
    protected_bytes: u64,
    same_span_bytes: u64,
    same_desc_bytes: u64,
}

// Each group is charged its largest member. Calculate the reduction
// first for matching spans, then for matching descriptions and casts
// within those spans. Never sum the two reductions.
fn project(
    members: &[(usize, Member)],
    pages: &[(usize, Page)],
    own: &[i32],
    host_size: impl Fn(&Member) -> Option<u64>,
) -> Projection {
    let mut out = Projection::default();
    let mut covered = Vec::new();
    let mut groups: HashMap<Vec<Span>, Vec<(&Member, u64)>> = HashMap::new();
    for (start, member) in members {
        if member.request == Request::None {
            out.unrequested += 1;
            continue;
        }
        let Some(spans) = coverage(*start, member.end, pages) else {
            out.excluded += 1;
            continue;
        };
        let Some(bytes) = (member.request == Request::Seen).then(|| host_size(member)).flatten() else {
            out.excluded += 1;
            continue;
        };
        covered.extend_from_slice(&spans);
        out.observed += 1;
        out.guest_bytes += (member.end - start) as u64;
        out.host_bytes += bytes;
        let desc = &member.desc;
        let protected = |f| f == DXGI_FORMAT_R11G11B10_FLOAT.0 || own.contains(&f);
        if protected(desc.Format.0) || member.casts.iter().any(|&f| protected(f as i32))
            || (desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL).0 != 0
        {
            out.protected_bytes += bytes;
            continue;
        }
        let group = groups.entry(spans).or_default();
        let largest = group.iter().map(|&(_, n)| n).max().unwrap_or(0);
        out.same_span_bytes += bytes.min(largest);
        if let Some((_, n)) = group.iter_mut().find(|(m, _)| m.desc == *desc && m.casts == member.casts) {
            out.same_desc_bytes += bytes.min(*n);
            *n = bytes.max(*n);
        } else {
            group.push((member, bytes));
        }
    }
    out.unique_bytes = union_bytes(covered);
    out
}

// Never block an allocation while querying the driver or mapping table.
// A snapshot excludes old generations. Discard it if a reset intervenes.
pub(crate) fn sample() {
    if !enabled() {
        return;
    }
    let Some(host) = crate::host::host() else { return };
    let placement = crate::regions::pool_placements();
    for (from, to) in crate::regions::pool_ranges() {
        let (members, sharing) = {
            let Ok(g) = STATE.try_lock() else { return };
            let Some(s) = g.as_ref() else { return };
            let members = s.members.range(from..to)
                .filter(|(_, m)| m.placement == placement)
                .map(|(&a, m)| (a, m.clone()))
                .collect::<Vec<_>>();
            let sharing = s.layouts.iter().any(|l| l.placement == placement && l.range == (from, to));
            (members, sharing)
        };
        let Some(pages) = crate::regions::pool_pages(from, to) else { continue };
        let p = project(&members, &pages, &AliasPolicy::current().own, |m| {
            if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
                return Some(m.desc.Width); // Already rounded to a D3D12 tile.
            }
            // SAFETY: plain query on an owned copy of the description.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                return None;
            }
            let castable = if m.casts.is_empty() { 0 } else { castable_info(host, &m.desc, &m.casts)?.0 };
            Some(info.SizeInBytes.max(castable))
        });
        if placement != crate::regions::pool_placements() {
            return;
        }
        tracing::info!(
            placement, sharing, observed = p.observed,
            unrequested = p.unrequested, excluded = p.excluded,
            guest_bytes = p.guest_bytes, unique_bytes = p.unique_bytes,
            host_bytes = p.host_bytes, protected_bytes = p.protected_bytes,
            same_span_bytes = p.same_span_bytes, same_desc_bytes = p.same_desc_bytes,
            "alias pool demand projection"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(from: usize, to: usize, width: u64) -> (usize, Member) {
        (from, Member {
            object: 0,
            placement: 1,
            end: to,
            desc: super::super::buffer_desc(width),
            casts: Box::default(),
            request: Request::Seen,
        })
    }

    #[test]
    fn holes_and_conflicting_or_missing_requests_cannot_contribute() {
        assert!(Request::None.observe(true).observe(true) == Request::Seen);
        assert!(Request::Seen.observe(false).observe(true) == Request::Mismatch);
        let pages = [(0, [1, 8]), (2 * PAGE, [1, 9])];
        for (from, to) in [(0, 0), (PAGE, PAGE + 1), (0, 3 * PAGE), (2 * PAGE, 3 * PAGE + 1)] {
            assert_eq!(coverage(from, to, &pages), None);
        }
        let mut rows = [
            member(0, PAGE, 1),
            member(1, PAGE, 2),
            member(PAGE, 2 * PAGE, 3),
            member(2 * PAGE, 3 * PAGE, 4),
        ];
        rows[0].1.request = Request::None;
        rows[1].1.request = Request::Mismatch;
        let p = project(&rows, &pages, &[], |m| {
            assert_eq!(m.desc.Width, 4);
            None
        });
        assert_eq!((p.unrequested, p.excluded, p.observed), (1, 3, 0));
        assert_eq!((p.guest_bytes, p.unique_bytes, p.host_bytes), (0, 0, 0));
    }

    #[test]
    fn partial_and_reordered_pages_only_affect_the_byte_union() {
        let (a, b) = ([0, 0], [1, 0]);
        let pages = [(0, a), (PAGE, b), (2 * PAGE, b), (3 * PAGE, a)];
        assert_eq!(coverage(2, PAGE + 7, &pages), Some(vec![(a, 2, PAGE), (b, 0, 7)]));
        let rows = [
            member(0, 2 * PAGE, 1),
            member(2 * PAGE, 4 * PAGE, 1),
            member(3, 2 * PAGE, 1),
            member(4, 2 * PAGE - 1, 1),
        ];
        let p = project(&rows, &pages, &[], |_| Some(2 * PAGE as u64));
        assert_eq!(p.guest_bytes, (8 * PAGE - 8) as u64);
        assert_eq!(p.unique_bytes, 2 * PAGE as u64);
        assert_eq!((p.same_span_bytes, p.same_desc_bytes), (0, 0));
    }

    #[test]
    fn repeated_spans_use_one_maximum_and_keep_format_protections() {
        let pages = (0..8).map(|i| (i * PAGE, [1, 2])).collect::<Vec<_>>();
        let mut rows = [1, 3, 3, 2, 3, 1, 3, 3].into_iter().enumerate()
            .map(|(i, width)| member(i * PAGE, (i + 1) * PAGE, width))
            .collect::<Vec<_>>();
        rows[4].1.casts = Box::new([28]);
        rows[5].1.desc.Format = DXGI_FORMAT_R11G11B10_FLOAT;
        rows[6].1.casts = Box::new([26]);
        rows[7].1.desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        for _ in 0..2 {
            let p = project(&rows, &pages, &[], |m| Some(m.desc.Width));
            assert_eq!(p.observed, 8);
            assert_eq!(p.host_bytes, 19);
            assert_eq!(p.protected_bytes, 7);
            assert_eq!(p.same_span_bytes, 12 - 3);
            assert_eq!(p.same_desc_bytes, 3);
            assert_eq!(p.unique_bytes, PAGE as u64);
            rows.reverse();
        }
    }
}
