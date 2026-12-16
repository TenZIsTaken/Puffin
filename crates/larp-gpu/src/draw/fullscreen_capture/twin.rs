//! Replay the grading draw twice to one private render target before the
//! original draw. Both passes start with identical target bytes. Never
//! change the game's descriptors, command-list heaps or displayed pixels.
use super::*;
use super::super::{At, Built, PERSISTENT_FAST, Source};
use crate::descriptor::host::grade_bundle::GradeBundle;
use crate::descriptor::{self, DecodedRecord, View};
use crate::pipeline::host::grade::{self, Parameter};
use windows::Win32::Graphics::Direct3D12::*;

pub(super) const PADDED: [u64; 3] = [85 * 16, 5 * 16, 4 * 16];

/// The bind that supplied t252 kept a CPU copy. Never trust a new read
/// of a mutable guest table unless it agrees with the placed list. A
/// cached stage-specific substitution can still say Source::Table,
/// so its underlying built list must have the exact same placement.
pub(super) fn staged_words(
    state: &State,
    list: u64,
    heap: usize,
    chunk: usize,
    base: u32,
) -> Option<[u32; 3]> {
    let (_, words) = placed(state, list, heap, chunk, 1, base, None)?;
    Some([*words.get(42)?, words[41], words[40]])
}

pub(super) fn standing(state: &State, at: At) -> Option<&Built> {
    Some(match at {
        At::Slot(slot) => state.table_slots[0].get(usize::from(slot))?.built.as_ref(),
        At::Persistent(i) if (i as usize) < PERSISTENT_FAST => {
            state.persistent_fast.get(i as usize)?.as_deref()?
        }
        At::Persistent(i) => state.persistent.get(&i)?.as_ref(),
    })
}

/// Optional live stamp is mandatory for the packed descriptor indices.
/// Preserve the older three-CBV trial's independent admission check.
pub(super) fn placed(
    state: &State,
    list: u64,
    heap: usize,
    chunk: usize,
    slot: u8,
    base: u32,
    live: Option<u64>,
) -> Option<(u64, &[u32])> {
    let scratch = state.scratch.tables.as_deref()?;
    let mut found = scratch.starts.iter().filter(|p| p.slot == slot);
    let p = found.next()?;
    if found.next().is_some()
        || p.chunk != chunk
        || chunk == 0
        || p.len == 0
        || p.offset.checked_mul(8)? != u64::from(base)
    {
        return None;
    }
    let words = match p.source {
        Source::Own(start) => scratch.words.get(start..start.checked_add(p.len)?)?,
        Source::Table(at) => {
            let built = standing(state, at)?;
            if !built.made
                || live.is_some_and(|serial| (built.part, built.live) != (state.part, serial))
                || built.list != list
                || built.heap != heap
                || built.chunk != chunk
                || built.offset != p.offset
                || built.words.len() != p.len
            {
                return None;
            }
            &built.words[..]
        }
    };
    Some((p.offset, words))
}

pub(super) struct Images {
    variant: grade::Variant,
    packed: Option<compact::Proof>,
    bundle: Option<(u32, u32)>,
    heap_start: u64,
    expected: [u32; 3],
    aligned: [bool; 3],
    repeat: Copy,
    trial: Copy,
}

// Keep the exact high-bit encoding of the three addresses. A guest CBV
// at record time alone cannot tell what t252 contained during execution.
fn inline_word(range: (u64, u64), address: u64, size: u32, needed: u64) -> Option<u32> {
    let offset = address.checked_sub(range.0)?;
    if u64::from(size) < needed
        || address.checked_add(u64::from(size))? > range.1
        || offset.checked_add(needed)? > larp_shader::emit::CONSTANTS_REACH
        || !offset.is_multiple_of(16)
    {
        return None;
    }
    Some(larp_shader::emit::BYTES_IN_HEAP | u32::try_from(offset / 16).ok()?)
}

pub(super) struct Constants {
    pub(super) word: u32,
    pub(super) address: u64,
    gpu: u64,
    pub(super) shadow: &'static crate::shadow::Shadow,
}

pub(super) fn constants(state: &State) -> Option<[Constants; 3]> {
    let &Root::Table(base) = state.graphics.get(1)? else {
        return None;
    };
    if state.heaps[0] == 0 || state.host_heaps != state.heaps {
        return None;
    }
    let heap = descriptor::heap(state.heaps[0] as This);
    let host = heap.host()?;
    let range = host.bound_heap_range()?;
    let resolve = |i: usize| {
        let handle = base.checked_add(32 * u64::from(ENTRIES[i].1))?;
        if heap.handle(heap.index(handle)?)? != handle {
            return None;
        }
        let (address, size) = match descriptor::record_from_words(descriptor::record_words(handle))?
        {
            DecodedRecord::Constant(address, size) => (address, size),
            DecodedRecord::Staged(r) => match descriptor::view_of_record(&r)? {
                View::Constant(address, size) => (address, size),
                _ => return None,
            },
        };
        let word = inline_word(range, address, size, PADDED[i])?;
        let shadow = crate::heapfeed::copy_holding(address, u64::from(size))?;
        let offset = shadow.offset_in(address)?;
        // The ordinary range is also published on a failed or unverified
        // descriptor creation. Require the exact fixed buffer's receipt.
        #[cfg(all(windows, not(feature = "diagnostics")))]
        if u64::from(host.fed_raw_offset(shadow, address, size, PADDED[i])?) != offset {
            return None;
        }
        if offset != address - range.0 || shadow.left(address) < PADDED[i] {
            return None;
        }
        Some(Constants {
            word,
            address,
            gpu: shadow.gpu(address),
            shadow,
        })
    };
    Some([resolve(0)?, resolve(1)?, resolve(2)?])
}

enum Value<'a> {
    Srv(u64),
    Cbv(u64),
    Table(u64),
    Words(&'a [u32]),
}

fn snapshot<'a>(params: &[Parameter], args: &'a RootArgs) -> Option<Vec<Value<'a>>> {
    if args.generation == 0 || args.params.iter().skip(params.len())
        .any(|had| had.kind != 0 && had.generation == args.generation)
    {
        return None;
    }
    params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let at = i as u32;
            let value = |kind| Some(argument(args, at, kind)?.value);
            Some(match p {
                Parameter::Srv => Value::Srv(value(Arg::Srv)?),
                Parameter::Cbv => Value::Cbv(value(Arg::Cbv)?),
                Parameter::Table => Value::Table(value(Arg::Table)?),
                Parameter::Constants(n) => {
                    let had = argument(args, at, Arg::Constants)?;
                    if *n == 0 || u32::from(had.len) != *n {
                        return None;
                    }
                    let start = usize::from(had.first);
                    Value::Words(args.words.get(start..start + *n as usize)?)
                }
            })
        })
        .collect()
}

fn apply(
    list: &ID3D12GraphicsCommandList,
    root: &ID3D12RootSignature,
    pso: &ID3D12PipelineState,
    stable: &[Value<'_>],
    extra: &[u64],
) {
    // SAFETY: all values were checked against the common parameter prefix
    // under the same descriptor heaps. Only the twin has three extra CBVs.
    unsafe {
        list.SetPipelineState(pso);
        list.SetGraphicsRootSignature(root);
        for (i, value) in stable.iter().enumerate() {
            let index = i as u32;
            match value {
                Value::Srv(v) => list.SetGraphicsRootShaderResourceView(index, *v),
                Value::Cbv(v) => list.SetGraphicsRootConstantBufferView(index, *v),
                Value::Table(v) => list
                    .SetGraphicsRootDescriptorTable(index, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: *v }),
                Value::Words(words) => list.SetGraphicsRoot32BitConstants(
                    index,
                    words.len() as u32,
                    words.as_ptr().cast(),
                    0,
                ),
            }
        }
        for (i, &v) in extra.iter().enumerate() {
            list.SetGraphicsRootConstantBufferView((stable.len() + i) as u32, v);
        }
    }
}

struct Pair {
    texture: ID3D12Resource,
    _views: ID3D12DescriptorHeap,
    original: D3D12_CPU_DESCRIPTOR_HANDLE,
    private: D3D12_CPU_DESCRIPTOR_HANDLE,
}

impl Pair {
    fn allocate(
        real: &ID3D12Resource,
        rtv: Option<D3D12_RENDER_TARGET_VIEW_DESC>,
        twin: &grade::Twin,
    ) -> Option<Self> {
        let device = &crate::host::host()?.device;
        // SAFETY: live target already validated as a single mip, slice and sample.
        let mut desc = unsafe { real.GetDesc() };
        if !desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)
            || desc.Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN
            || rtv.as_ref().map_or(desc.Format, |d| d.Format) != twin.format
        {
            return None;
        }
        if let Some(r) = rtv {
            if r.ViewDimension != D3D12_RTV_DIMENSION_TEXTURE2D {
                return None;
            }
            // SAFETY: dimension checked above.
            let plane = unsafe { r.Anonymous.Texture2D };
            if plane.MipSlice != 0 || plane.PlaneSlice != 0 {
                return None;
            }
        }
        desc.Alignment = 0;
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            NumDescriptors: 2,
            ..Default::default()
        };
        // SAFETY: descriptors refer to exactly matching supported resources
        // and the two consecutive CPU handles are private to this recording.
        unsafe {
            let mut copy: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    None,
                    &mut copy,
                )
                .ok()?;
            let texture = copy?;
            crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &props, &texture);
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&heap_desc).ok()?;
            let original = views.GetCPUDescriptorHandleForHeapStart();
            let step = device.GetDescriptorHandleIncrementSize(heap_desc.Type) as usize;
            let private = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: original.ptr.checked_add(step)?,
            };
            let view = rtv.as_ref().map(std::ptr::from_ref);
            device.CreateRenderTargetView(real, view, original);
            device.CreateRenderTargetView(&texture, view, private);
            Some(Self {
                texture,
                _views: views,
                original,
                private,
            })
        }
    }

    fn draw(&self, list: &HostList, real: &ID3D12Resource, draw: Draw) {
        let [src, src_back] = barriers::around(
            real,
            [0; 6],
            barriers::state_layout(4),
            barriers::ACCESS_COPY_SOURCE,
        );
        let [dst, dst_back] = barriers::around(
            &self.texture,
            [0; 6],
            barriers::state_layout(4),
            barriers::ACCESS_COPY_DEST,
        );
        barriers::record_textures(&list.list, &[src, dst]);
        // SAFETY: equal shape and format. Both resources live through retirement.
        unsafe { list.list.CopyResource(&self.texture, real) };
        barriers::record_textures(&list.list, &[src_back, dst_back]);
        // SAFETY: the original physical IA views remain bound on this list.
        // The exact arguments were checked against the retained views. Neither
        // the private RTV nor the root/PSO switch changes vertex or index state.
        unsafe {
            list.list
                .OMSetRenderTargets(1, Some(&self.private), false, None);
            draw.issue(&list.list);
            list.list
                .OMSetRenderTargets(1, Some(&self.original), false, None);
        }
    }
}

fn bias_word([a, b, c]: [u32; 3]) -> u32 {
    a | (b << 8) | (c << 16)
}

fn apply_bundle(list: &ID3D12GraphicsCommandList, prefix: u32, lease: &GradeBundle) {
    // SAFETY: the pinned bundle root appends three CBVs, a bias word
    // and one range of 23 SRVs in the currently bound view heap.
    unsafe {
        list.SetGraphicsRoot32BitConstant(prefix + 3, bias_word(lease.shifts()), 0);
        list.SetGraphicsRootDescriptorTable(prefix + 4, lease.gpu());
    }
}

pub(super) fn record(
    state: &State,
    p: &HostPipeline,
    list: &HostList,
    real: &ID3D12Resource,
    shape: Shape,
    staged: [u32; 3],
    packet: Option<compact::Proof>,
    draw: Draw,
    lease: &mut GradeLease,
) -> Result<Images, &'static str> {
    let twin = p.grade.as_deref().ok_or("pipeline")?;
    if list.compute || !state.topology_set || !draw.supported(state.topology, state.host_topology)
        || p.rects != crate::pipeline::host::RectMode::None
    {
        return Err("topology");
    }
    let stable = snapshot(&twin.parameters, &state.sent.args[0]).ok_or("root arguments")?;
    let cbvs = constants(state).ok_or("inline constants")?;
    if cbvs.each_ref().map(|c| c.word) != staged {
        return Err("changed constant records");
    }
    let targets = Pair::allocate(real, state.target_views[0].desc(), twin).ok_or("target copy")?;
    let mut extra = [0; 4];
    let mut table = None;
    let packed = match twin.variant {
        grade::Variant::Constants => None,
        grade::Variant::Compact => {
            let packet = packet.ok_or("missing authoritative slot lists")?;
            extra[3] = packet.gpu;
            Some(packet)
        }
        grade::Variant::Bundle => {
            if !binding_contract(&p.stages[1]) {
                return Err("grading shader binding contract");
            }
            let packet = packet.ok_or("missing original descriptor sources")?;
            table = Some(bundle::publish(state, list, &packet.packet)?);
            Some(packet)
        }
    };
    let mut aligned = [false; 3];
    for (i, c) in cbvs.iter().enumerate() {
        // Aligned CBVs are direct references into the single retained fed
        // buffer. Otherwise use an ordered GPU copy into list-local memory.
        // No CPU mapping or duplicate descriptor initialization.
        aligned[i] = c.gpu.is_multiple_of(256)
            && c.shadow.room(c.address) >= PADDED[i].next_multiple_of(256);
        extra[i] = if aligned[i] {
            c.gpu
        } else {
            list.card_constants(c.shadow, c.address, PADDED[i])
                .ok_or("constant copy")?
        };
        if extra[i] == 0 || !extra[i].is_multiple_of(256) {
            return Err("alignment");
        }
    }
    list.keep(&targets.texture);
    list.keep(&twin.root);
    list.keep(&twin.pso);
    list.keep(real);
    // No fallible exit while the title's PSO or root differs. Record the
    // control first so a failed control copy cannot leave the twin bound.
    targets.draw(list, real, draw);
    let repeat = copy(list, &targets.texture, shape).ok_or("repeat readback")?;
    *lease = table;
    apply(&list.list, &twin.root, &twin.pso, &stable, &extra[..twin.variant.count() as usize]);
    if let Some(held) = lease.as_deref() {
        apply_bundle(&list.list, stable.len() as u32, held);
    }
    targets.draw(list, real, draw);
    apply(&list.list, &p.root, &p.pso, &stable, &[]);
    let trial = copy(list, &targets.texture, shape).ok_or("trial readback")?;
    Ok(Images {
        variant: twin.variant,
        packed,
        bundle: lease.as_deref().map(|b| (b.first(), bias_word(b.shifts()))),
        heap_start: cbvs[0].shadow.span().0,
        expected: cbvs.map(|c| c.word),
        aligned,
        repeat,
        trial,
    })
}

impl Images {
    pub(super) fn save(self, dir: &Path, report: &mut String) -> io::Result<()> {
        writeln!(
            report,
            "twin_heap_start={}\ntwin_expected={:?}\ntwin_direct={:?}\ntwin_blake3={}",
            self.heap_start,
            self.expected,
            self.aligned,
            self.variant.digest()
        )
        .map_err(io::Error::other)?;
        if let Some(packet) = self.packed {
            packet.save(report)?;
        }
        if let Some((first, bias)) = self.bundle {
            writeln!(report, "twin_bundle_first={first}\ntwin_bundle_count=23\ntwin_bundle_bias={bias}")
                .map_err(io::Error::other)?;
        }
        for (name, image) in [("repeat", self.repeat), ("trial", self.trial)] {
            let file = std::fs::File::create_new(dir.join(format!("{name}.bin")))?;
            let digest = image.write(file)?;
            writeln!(report, "{name}_blake3={digest}").map_err(io::Error::other)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod device;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_preflight_uses_the_placed_words_only() {
        use super::super::super::{At, Placed, Source};
        let mut state = State::default();
        let check = |s: &State| staged_words(s, 77, 33, 99, 1024);
        let own = || Placed {
            slot: 1,
            source: Source::Own(2),
            len: 43,
            chunk: 99,
            offset: 128,
        };
        let scratch = state.scratch.tables.get_or_insert_with(Default::default);
        scratch.words.extend(0..45);
        scratch.starts.push(own());
        assert_eq!(check(&state), Some([44, 43, 42]));
        assert_eq!(staged_words(&state, 77, 33, 98, 1024), None);
        assert_eq!(staged_words(&state, 77, 33, 99, 1025), None);
        state.scratch.tables.as_mut().unwrap().starts.push(own());
        assert_eq!(check(&state), None);
        let scratch = state.scratch.tables.as_mut().unwrap();
        scratch.starts.pop();
        scratch.starts[0].source = Source::Table(At::Slot(1));
        assert_eq!(check(&state), None);
        state.table_slots[0].resize_with(2, Default::default);
        let built = state.built_mut(false, At::Slot(1));
        built.made = true;
        built.list = 77;
        built.heap = 33;
        built.words.extend(10..53);
        built.offset = 128;
        built.chunk = 99;
        assert_eq!(check(&state), Some([52, 51, 50]));
        assert_eq!(staged_words(&state, 78, 33, 99, 1024), None);
        state.built_mut(false, At::Slot(1)).offset = 124;
        assert_eq!(check(&state), None);
    }
    #[test]
    fn requires_the_whole_original_view_inside_the_published_range() {
        let range = (0x1000, 0x3000);
        assert_eq!(inline_word(range, 0x1110, 256, 80), Some(0x8000_0011));
        assert_eq!(inline_word(range, 0x2f00, 256, 80), Some(0x8000_01f0));
        for address in [0x0ff0, 0x1101, 0x2f10, u64::MAX - 15] {
            assert!(inline_word(range, address, 256, 80).is_none());
        }
        assert!(inline_word(range, 0x1100, 72, 80).is_none());
        assert!(inline_word((0, u64::MAX), larp_shader::emit::CONSTANTS_REACH, 256, 80).is_none());
    }

    #[test]
    fn root_rebinding_requires_the_entire_live_signature() {
        let mut args = RootArgs::default();
        args.begin();
        args.change(0, Arg::Table, 1024);
        args.change(1, Arg::Cbv, 256);
        args.change(2, Arg::Srv, 512);
        args.changed_words(3, &[1, 2, 3, 4]);
        args.changed_words(3, &[1, 5, 3, 4]);
        let expected = [
            Parameter::Table,
            Parameter::Cbv,
            Parameter::Srv,
            Parameter::Constants(4),
        ];
        let values = snapshot(&expected, &args).unwrap();
        assert!(matches!(
            values.as_slice(),
            [
                Value::Table(1024),
                Value::Cbv(256),
                Value::Srv(512),
                Value::Words([1, 5, 3, 4])
            ]
        ));
        assert!(snapshot(&[Parameter::Srv], &args).is_none());
        assert!(snapshot(&expected[..3], &args).is_none());
        let mut wrong = expected;
        wrong[3] = Parameter::Constants(3);
        assert!(snapshot(&wrong, &args).is_none());
        args.words.pop();
        assert!(snapshot(&expected, &args).is_none());
        args.begin();
        assert!(snapshot(&expected, &args).is_none());
    }
}
