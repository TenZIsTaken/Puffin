//! One physical root per pair of PSOs. Exercise the command stream contract
//! independently of the renderer's binding cache. The first use initializes
//! even on a projected draw. Omitted changes never become physical bindings.
use super::*;

// Select from the ordinary and projected twins in each biased input group.
// A and B differ in one live DWORD. P means the projected PSO.
const A: usize = 0;
const PA: usize = 1;
const B: usize = 4;
const PB: usize = 3;
const CYCLE: [usize; 15] = [A, PB, PB, B, PA, B, PA, B, PA, A, PB, PB, A, PB, B];

struct Step {
    fresh: bool,
    switch: bool,
    setters: u8,
    rewrite: Option<bool>,
}

fn sequence(data: &mut Inputs) -> (Vec<Row>, Vec<Step>) {
    let changed: Vec<Row> = data.raw.iter().map(|r| r.map(|x| x ^ 0x4000)).collect();
    let groups = std::mem::take(&mut data.strips);
    let packets = std::mem::take(&mut data.cbv);
    let mut steps = Vec::new();
    for (g, group) in groups.chunks_exact(BIASED_PER_TURN).enumerate() {
        let turn = g / SHAPES.len();
        let shape = g % SHAPES.len();
        let dims @ (m, p, n) = SHAPES[shape];
        let bias = std::array::from_fn(|k| (turn + 3 * k) % 4);
        let mut previous = None;
        let mut bound = [None; 4];
        for (i, mut choice) in CYCLE.into_iter().enumerate() {
            if i == 0 && turn % 2 == 1 {
                choice = PA;
            }
            let s = &group[choice];
            assert_eq!(s.shape, shape);
            assert_eq!(s.projected, matches!(choice, PA | PB));
            let mut setters = 0u8;
            for (k, held) in bound[..n].iter_mut().enumerate() {
                let next = Some(s.roots[k]);
                if held.is_none() || (!s.projected && *held != next) {
                    setters |= 1 << k;
                    *held = next;
                }
            }
            // Independently specify the required physical view and writes.
            // 5, 7 and 12 resume at the held VA. 3, 9 and 14 must restore
            // exactly the one omitted address, including after GPU updates.
            let physical = if matches!(i, 3..=8 | 14) { B } else { A };
            let writes = match i {
                0 => (1 << n) - 1,
                3 | 9 | 14 => 1 << (turn % n),
                _ => 0,
            };
            assert_eq!(setters, writes);
            for k in 0..n {
                assert_eq!(bound[k], Some(group[physical].roots[k]));
            }
            let updated = (7..11).contains(&i);
            let raw = if updated { &changed } else { &data.raw };
            let packet = packets[s.record];
            let expected = oracle(dims, &packet, raw, s.roots, bias);
            assert_eq!(
                diff(&expected, &s.expected),
                if updated { 8 * n } else { 0 }
            );
            let physical_output = oracle(dims, &packet, raw, group[physical].roots, bias);
            let omitted = matches!(i, 1 | 2 | 4 | 6 | 8 | 10 | 11 | 13);
            assert_eq!(diff(&expected, &physical_output), usize::from(omitted));

            // Ordinary fallback ignores the suffix. Feed the *other* valid
            // address there so a missed PSO change cannot pass by accident.
            let publish = if s.projected {
                choice
            } else if choice == A {
                B
            } else {
                A
            };
            let published = packets[group[publish].record];
            assert_eq!(published[..m + p], packet[..m + p]);
            for k in 0..n {
                let addr = group[publish].roots[k] + bias[k];
                assert_eq!(published[m + p + k] as usize, addr * 4);
                assert!(addr + 36 + 2 * k <= data.raw.len() * 64);
            }
            let projected_output = oracle(dims, &published, raw, group[publish].roots, bias);
            assert_eq!(
                diff(&expected, &projected_output),
                usize::from(!s.projected)
            );
            data.strips.push(Strip {
                shape,
                projected: s.projected,
                record: data.cbv.len(),
                roots: s.roots,
                expected,
            });
            data.cbv.push(published);
            steps.push(Step {
                fresh: i == 0,
                switch: previous != Some(s.projected),
                setters,
                rewrite: match i {
                    0 if g == 0 => Some(false),
                    7 => Some(true),
                    11 => Some(false),
                    _ => None,
                },
            });
            previous = Some(s.projected);
        }
    }
    assert_eq!(steps.len(), SHAPES.len() * TURNS * CYCLE.len());
    (changed, steps)
}

#[test]
fn fallbacks_and_in_place_updates_are_observable() {
    let mut data = inputs(true);
    let (_, steps) = sequence(&mut data);
    for (strips, commands) in data
        .strips
        .chunks_exact(CYCLE.len())
        .zip(steps.chunks_exact(CYCLE.len()))
    {
        let n = SHAPES[strips[0].shape].2;
        for (i, j) in [(5, 7), (6, 8), (10, 11), (9, 12)] {
            assert_eq!(strips[i].roots, strips[j].roots);
            assert_eq!(diff(&strips[i].expected, &strips[j].expected), 8 * n);
        }
        assert!(commands[1..].iter().all(|s| !s.fresh));
        assert!(commands[7].switch && commands[7].rewrite == Some(true));
        assert!(!commands[11].switch && commands[11].rewrite == Some(false));
        assert!(commands[12].switch && commands[12].setters == 0);
    }
}

pub(super) struct Shared {
    pub(super) source: ID3D12Resource,
    images: [ID3D12Resource; 2],
    steps: Vec<Step>,
}

impl Shared {
    pub(super) fn new(device: &ID3D12Device, data: &mut Inputs) -> Self {
        let (changed, steps) = sequence(data);
        let images = [upload(device, &data.raw), upload(device, &changed)];
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
            ..Default::default()
        };
        let mut source = None;
        // SAFETY: private DEFAULT buffer with the same extent as each upload.
        unsafe {
            let desc = images[0].GetDesc();
            assert_eq!(desc.Width, (SOURCE_ROWS * PITCH) as u64);
            assert_eq!(images[1].GetDesc().Width, desc.Width);
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut source,
                )
                .unwrap();
        }
        Self {
            source: source.unwrap(),
            images,
            steps,
        }
    }

    pub(super) fn bind(
        &self,
        list: &ID3D12GraphicsCommandList6,
        y: usize,
        strip: &Strip,
        root: &ID3D12RootSignature,
        state: &ID3D12PipelineState,
    ) {
        let step = &self.steps[y];
        // SAFETY: one direct list, no intervening users. Only the volatile PS
        // views read this buffer. All heap entries and physical addresses
        // stay fixed over copies and all resources survive the direct fence.
        unsafe {
            if let Some(changed) = step.rewrite {
                let read = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
                let write = D3D12_RESOURCE_STATE_COPY_DEST;
                let transition = |before, after| {
                    let barrier = D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: ManuallyDrop::new(Some(self.source.clone())),
                                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                StateBefore: before,
                                StateAfter: after,
                            }),
                        },
                    };
                    list.ResourceBarrier(std::slice::from_ref(&barrier));
                    let part = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
                    drop(ManuallyDrop::into_inner(part.pResource));
                };
                if y != 0 {
                    transition(read, write);
                }
                list.CopyBufferRegion(
                    &self.source,
                    0,
                    &self.images[changed as usize],
                    0,
                    (SOURCE_ROWS * PITCH) as u64,
                );
                transition(write, read);
            }
            if step.fresh {
                list.SetGraphicsRootSignature(root);
            }
            let base = self.source.GetGPUVirtualAddress();
            for (k, &at) in strip.roots[..SHAPES[strip.shape].2].iter().enumerate() {
                if step.setters & (1 << k) != 0 {
                    assert!(at % 4 == 0 && at + 3 + 36 + 2 * k <= SOURCE_ROWS * 64);
                    list.SetGraphicsRootShaderResourceView(
                        1 + k as u32,
                        base.checked_add((at * 4) as u64).unwrap(),
                    );
                }
            }
            if step.switch {
                list.SetPipelineState(state);
            }
        }
    }

    pub(super) fn report(&self, actual: &[Row]) {
        let groups = SHAPES.len() * TURNS;
        assert_eq!(actual.len(), groups * CYCLE.len() + 2);
        let setters: u32 = self.steps.iter().map(|s| s.setters.count_ones()).sum();
        eprintln!(
            "shared fed roots={groups} strips={} setters={setters} omitted_changes={} restored={} same_va_fallbacks={} gpu_rewrites={} guard_rows=2 dwords={}",
            self.steps.len(),
            groups * 8,
            groups * 3,
            groups * 3,
            groups * 2,
            actual.len() * 64
        );
    }
}
