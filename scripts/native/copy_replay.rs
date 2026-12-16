//! CPU-only buffer-copy planning. Build directly with rustc, linking the
//! existing BLAKE3 rlib. No D3D12 objects, mapped bytes or guest pointers.
#[path = "../../crates/larp-gpu/src/host/copy_stream.rs"]
mod production;

use production::Upload;
use std::hint::black_box;
use std::time::Instant;

type Result<T> = std::result::Result<T, &'static str>;

struct List {
    frame: u32,
    ids: usize,
    batches: Vec<Vec<Upload>>,
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (field, rest) = input.split_at_checked(N).ok_or("short field")?;
    *input = rest;
    Ok(field.try_into().unwrap())
}

fn word(input: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(take(input)?))
}

fn parse(data: &[u8]) -> Result<Vec<List>> {
    if !(64..=10_000_000).contains(&data.len()) {
        return Err("bad trace size");
    }
    let (mut input, hash) = data.split_at(data.len() - 32);
    if blake3::hash(input).as_bytes() != hash {
        return Err("invalid digest");
    }
    let legacy = match &take::<8>(&mut input)? {
        b"PFCP0001" => true,
        b"PFCP0002" => false,
        _ => return Err("invalid version"),
    };
    let first = u64::from_le_bytes(take(&mut input)?);
    if first == 0 || first.checked_add(64).is_none() || word(&mut input)? != 64 {
        return Err("invalid coverage");
    }
    let mut lists = Vec::new();
    let (mut seen, mut total) = (0, 0usize);
    loop {
        let frame = word(&mut input)?;
        if frame == u32::MAX {
            break;
        }
        if frame >= 64 || frame + 1 < seen || frame > seen || lists.len() >= 8192 {
            return Err("missing or unordered list");
        }
        seen = frame + 1;
        let count = word(&mut input)?;
        let ids = word(&mut input)? as usize;
        let max_batches = if legacy { 2 } else { 3 };
        if !(1..=max_batches).contains(&count)
            || !(2..=2 * 65536 * count as usize).contains(&ids)
            || ids > input.len() / 18
        {
            return Err("invalid list");
        }
        let mut role = vec![0u8; ids];
        let mut batches = Vec::new();
        for batch in 0..count {
            let n = word(&mut input)? as usize;
            total += n;
            if !(1..=65536).contains(&n) || total > 262144 || n > input.len() / 36 {
                return Err("invalid count");
            }
            let mut rows = Vec::with_capacity(n);
            for _ in 0..n {
                let class = word(&mut input)? as usize;
                let to = word(&mut input)? as usize;
                let from = word(&mut input)? as usize;
                let at = u64::from_le_bytes(take(&mut input)?);
                let offset = u64::from_le_bytes(take(&mut input)?);
                let len = u64::from_le_bytes(take(&mut input)?);
                if class > 3
                    || to >= ids
                    || from >= ids
                    || to == from
                    || len == 0
                    || at.checked_add(len).is_none()
                    || offset.checked_add(len).is_none()
                    || (role[to] != 0 && role[to] != batch as u8 + 1)
                    || (role[from] != 0 && role[from] != u8::MAX)
                {
                    return Err("invalid upload");
                }
                if legacy && count == 2
                    && ((batch == 0 && !matches!(class, 1 | 2)) || (batch == 1 && class != 0))
                {
                    return Err("invalid pair");
                }
                role[to] = batch as u8 + 1;
                role[from] = u8::MAX;
                rows.push(Upload {
                    class,
                    to,
                    from,
                    at,
                    offset,
                    len,
                });
            }
            batches.push(rows);
        }
        if role.contains(&0) {
            return Err("non-dense IDs");
        }
        if !legacy && !production::phase_order(&batches) {
            return Err("invalid phase order");
        }
        if legacy && count == 2 {
            let fed = batches[1][0].to;
            if batches[0].len() * batches[1].len() > 4096
                || batches[0].iter().any(|c| c.to == fed)
                || batches[1].iter().any(|c| c.to != fed)
            {
                return Err("incorrect grouping");
            }
        }
        lists.push(List {
            frame,
            ids,
            batches,
        });
    }
    if seen != 64
        || word(&mut input)? as usize != lists.len()
        || word(&mut input)? as usize != total
        || !input.is_empty()
    {
        return Err("incomplete trace");
    }
    Ok(lists)
}

fn production_plan(rows: &[Upload], out: &mut Vec<Upload>) {
    let get = |i: usize| rows[i];
    let plan = production::prepare(rows.len(), get);
    if plan.is_empty() {
        return;
    }
    plan.emit(get, |i, at, offset, len| {
        out.push(Upload {
            at,
            offset,
            len,
            ..rows[i]
        });
    });
}

// An engine retaining resource IDs can maintain a current write map for
// each buffer. Later writes cut or replace the intersecting pieces. Both
// append and whole-buffer replacement are constant time for an empty or
// single-span map. Retain scratch storage across batches.
#[derive(Default)]
struct Engine {
    maps: Vec<Vec<Upload>>,
    used: Vec<usize>,
}

fn store(map: &mut Vec<Upload>, next: Upload) {
    let end = next.at + next.len;
    if map.last().is_none_or(|last| last.at + last.len <= next.at) {
        map.push(next);
        return;
    }
    if next.at <= map[0].at && map.last().is_some_and(|last| last.at + last.len <= end) {
        map.clear();
        map.push(next);
        return;
    }
    let a = map.partition_point(|old| old.at + old.len <= next.at);
    let b = a + map[a..].partition_point(|old| old.at < end);
    if a == b {
        map.insert(a, next);
        return;
    }
    let (lo, hi) = (map[a], map[b - 1]);
    let head = (lo.at < next.at).then(|| Upload {
        len: next.at - lo.at,
        ..lo
    });
    let tail = (end < hi.at + hi.len).then(|| Upload {
        at: end,
        len: hi.at + hi.len - end,
        offset: hi.offset + (end - hi.at),
        ..hi
    });
    map.splice(a..b, head.into_iter().chain([next]).chain(tail));
}

fn push(out: &mut Vec<Upload>, row: Upload) {
    if let Some(last) = out.last_mut()
        && last.to == row.to
        && last.from == row.from
        && last.class == row.class
        && last.at + last.len == row.at
        && last.offset + last.len == row.offset
    {
        last.len += row.len;
    } else {
        out.push(row);
    }
}

impl Engine {
    fn plan(&mut self, rows: &[Upload], ids: usize, out: &mut Vec<Upload>) {
        if self.maps.len() < ids {
            self.maps.resize_with(ids, Vec::new);
        }
        for &row in rows {
            let map = &mut self.maps[row.to];
            if map.is_empty() {
                self.used.push(row.to);
            }
            store(map, row);
        }
        for id in self.used.drain(..) {
            for row in self.maps[id].drain(..) {
                push(out, row);
            }
        }
    }
}

fn canonical(mut rows: Vec<Upload>) -> Result<Vec<Upload>> {
    rows.sort_unstable_by_key(|c| (c.to, c.at));
    if rows
        .windows(2)
        .any(|w| w[0].to == w[1].to && w[0].at + w[0].len > w[1].at)
    {
        return Err("overlapping planned rows");
    }
    let mut out = Vec::new();
    for row in rows {
        push(&mut out, row);
    }
    Ok(out)
}

fn verify(lists: &[List]) -> Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    let mut engine = Engine::default();
    for list in lists {
        for x in [list.frame, list.batches.len() as u32, list.ids as u32] {
            hash.update(&x.to_le_bytes());
        }
        for rows in &list.batches {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            production_plan(rows, &mut a);
            engine.plan(rows, list.ids, &mut b);
            let expected = canonical(b)?;
            if canonical(a)? != expected {
                return Err("copy semantics mismatch");
            }
            hash.update(&(expected.len() as u32).to_le_bytes());
            for c in expected {
                for word in [c.class, c.to, c.from] {
                    hash.update(&(word as u32).to_le_bytes());
                }
                for value in [c.at, c.offset, c.len] {
                    hash.update(&value.to_le_bytes());
                }
            }
        }
    }
    Ok(hash.finalize())
}

#[cfg(windows)]
fn cycles() -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> isize;
        fn QueryThreadCycleTime(handle: isize, cycles: *mut u64) -> i32;
    }
    let mut n = 0;
    // SAFETY: the pseudo-handle refers to this thread and n is writable.
    (unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n) } != 0).then_some(n)
}

#[cfg(not(windows))]
fn cycles() -> Option<u64> {
    None
}

fn measure<const ENGINE: bool>(lists: &[List], repeats: usize) -> (u128, Option<u64>, usize) {
    let mut maps = Engine::default();
    let mut out = Vec::new();
    let mut sent = 0;
    let before = cycles();
    let start = Instant::now();
    for _ in 0..repeats {
        for list in black_box(lists) {
            for rows in &list.batches {
                out.clear();
                if ENGINE {
                    maps.plan(rows, list.ids, &mut out);
                } else {
                    production_plan(rows, &mut out);
                }
                sent += black_box(out.as_slice()).len();
            }
        }
    }
    let elapsed = start.elapsed().as_nanos();
    (elapsed, before.and_then(|x| cycles()?.checked_sub(x)), sent)
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("expected PFCP0001 or PFCP0002 .vku path")?;
    let repeats = args
        .next()
        .map_or(Ok(32usize), |s| s.to_string_lossy().parse())?;
    if !(1..=1024).contains(&repeats)
        || args.next().is_some()
        || std::fs::metadata(&path)?.len() > 10_000_000
    {
        return Err("expected a bounded file and 1..1024 repeats".into());
    }
    let bytes = std::fs::read(path)?;
    let lists = parse(&bytes)?;
    let hash = verify(&lists)?;
    let inputs = lists
        .iter()
        .flat_map(|l| &l.batches)
        .map(Vec::len)
        .sum::<usize>();
    println!(
        "input_blake3={} output_blake3={hash} lists={} rows={inputs} frames=64",
        blake3::hash(&bytes[..bytes.len() - 32]),
        lists.len()
    );
    let run = |mode| match mode {
        b'A' => measure::<false>(&lists, repeats),
        _ => measure::<true>(&lists, repeats),
    };
    for mode in *b"ABBA" {
        black_box(run(mode));
    }
    println!("arm,frames,ns,cycles,commands");
    for mode in *b"ABBABAABBAABABBA" {
        let (ns, cycles, sent) = run(mode);
        println!(
            "{},{},{ns},{},{sent}",
            mode as char,
            repeats * 64,
            cycles.map(|n| n.to_string()).unwrap_or_default()
        );
    }
    if verify(&lists)? != hash {
        return Err("postflight mismatch".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase_trace(magic: &[u8; 8], order: &[usize]) -> Vec<u8> {
        let mut bytes = Vec::from(*magic);
        bytes.extend(7u64.to_le_bytes());
        bytes.extend(64u32.to_le_bytes());
        let drains = [
            vec![(0u32, 1u32, 0u64, 0u64, 8u64)],
            vec![(3, 2, 0, 16, 12)],
            vec![(1, 3, 0, 32, 4), (2, 3, 4, 36, 4)],
        ];
        let mut rows = 0u32;
        for frame in 0..64u32 {
            for n in [frame, order.len() as u32, 4] {
                bytes.extend(n.to_le_bytes());
            }
            let mut indices = order.to_vec();
            if frame % 2 != 0 {
                indices.rotate_left(1);
            }
            for i in indices {
                bytes.extend((drains[i].len() as u32).to_le_bytes());
                for &(class, to, at, offset, len) in &drains[i] {
                    for n in [class, to, 0] {
                        bytes.extend(n.to_le_bytes());
                    }
                    for n in [at, offset, len] {
                        bytes.extend(n.to_le_bytes());
                    }
                    rows += 1;
                }
            }
        }
        for n in [u32::MAX, 64, rows] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(*blake3::hash(&bytes).as_bytes());
        bytes
    }

    #[test]
    fn phase_trace_matches_capture_and_independent_last_writer_digest() {
        let trace = phase_trace(b"PFCP0002", &[0, 1, 2]);
        let lists = parse(&trace).unwrap();
        assert_eq!(lists.len(), 64);
        assert!(lists.iter().all(|l| l.batches.len() == 3 && l.ids == 4));
        assert_eq!(
            verify(&lists).unwrap().to_hex().as_str(),
            "e4654a06da2b79e5c754cb928b4c07f8608068cb6a5ed5115e83e177727fa46c"
        );
        assert!(parse(&phase_trace(b"PFCP0001", &[0, 1, 2])).is_err());
        assert!(parse(&phase_trace(b"PFCP0002", &[0, 2, 1])).is_err());
        assert!(parse(&phase_trace(b"PFCP0002", &[0, 1, 1, 2])).is_err());
        assert!(parse(&phase_trace(b"PFCP0003", &[0, 1, 2])).is_err());
    }

    #[test]
    fn synthetic_copy_layout_matches_the_independent_reference_digest() {
        let lists: Vec<_> = (0..64)
            .map(|frame| List {
                frame,
                ids: 3,
                batches: vec![vec![
                    Upload {
                        class: 0,
                        to: 2,
                        from: 0,
                        at: 64,
                        offset: 96,
                        len: 128,
                    },
                    Upload {
                        class: 0,
                        to: 2,
                        from: 1,
                        at: 96,
                        offset: 4,
                        len: 256,
                    },
                ]],
            })
            .collect();
        assert_eq!(
            verify(&lists).unwrap().to_hex().as_str(),
            "8dfa1b04932124036156b371c9f06403c246cf06b8ef8e0c40442ddcdb3fd5b0"
        );
        let mut bytes = Vec::from(*b"PFCP0001");
        bytes.extend(7u64.to_le_bytes());
        bytes.extend(64u32.to_le_bytes());
        for l in &lists {
            for n in [l.frame, 1, 3, 2] {
                bytes.extend(n.to_le_bytes());
            }
            for c in &l.batches[0] {
                for n in [c.class, c.to, c.from] {
                    bytes.extend((n as u32).to_le_bytes());
                }
                for n in [c.at, c.offset, c.len] {
                    bytes.extend(n.to_le_bytes());
                }
            }
        }
        for n in [u32::MAX, 64, 128] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(*blake3::hash(&bytes).as_bytes());
        assert_eq!(
            verify(&parse(&bytes).unwrap()).unwrap(),
            verify(&lists).unwrap()
        );
        bytes[30] ^= 1;
        assert!(parse(&bytes).is_err());
        let pos = bytes.len() - 32;
        let hash = blake3::hash(&bytes[..pos]);
        bytes[pos..].copy_from_slice(hash.as_bytes());
        assert!(parse(&bytes).is_err());
    }

    #[test]
    fn differential_against_byte_owners_and_production() {
        let mut seed = 123u64;
        let mut next = |n| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) % n
        };
        let mut native = Engine::default();
        for _ in 0..500 {
            let mut rows = Vec::new();
            let mut owners = [[None; 256]; 4];
            for _ in 0..next(100) + 1 {
                let to = next(4) as usize;
                let from = next(3) as usize + 4;
                let at = next(256);
                let len = 1 + next(256 - at);
                let offset = next(300);
                let class = next(4) as usize;
                for i in 0..len {
                    owners[to][(at + i) as usize] = Some((from, offset + i, class));
                }
                rows.push(Upload {
                    to,
                    from,
                    at,
                    len,
                    offset,
                    class,
                });
            }
            let (mut a, mut b) = (Vec::new(), Vec::new());
            native.plan(&rows, 7, &mut b);
            production_plan(&rows, &mut a);
            for c in &b {
                for i in 0..c.len {
                    assert_eq!(
                        owners[c.to][(c.at + i) as usize].take(),
                        Some((c.from, c.offset + i, c.class))
                    );
                }
            }
            assert!(owners.iter().flatten().all(Option::is_none));
            assert_eq!(canonical(a).unwrap(), canonical(b).unwrap());
        }
    }
}
