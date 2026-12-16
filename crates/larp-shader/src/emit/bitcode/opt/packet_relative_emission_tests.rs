//! Adapter for synthetic IR only. No guest container or cache lookup.
//! Shader::finish still optimizes, serializes the unmodified shader and
//! invokes the actual packet observer before returning the ordinary bytes.
use super::*;

fn observe_fixture(
    stage: HwStage,
    original: &[u8],
    target: Option<Target>,
    generate: impl FnOnce() -> Vec<u8>,
) -> (Image, Vec<u8>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REQUEST.set(None);
        }
    }
    assert!(!active());
    let _reset = Reset;
    REQUEST.set(Some(Request {
        stage,
        capacity: None,
        selected: *blake3::hash(original).as_bytes(),
        target,
        result: None,
        refused: false,
    }));
    assert!(generate() == original, "sibling changed ordinary emission");
    let request = REQUEST.take().unwrap();
    assert!(!request.refused, "packet observer refused {stage:?}");
    request.result.expect("ordinary emission not observed")
}

pub(in crate::emit::bitcode) fn programs(
    words: [Vec<UserData>; 2],
    masks: [u64; 2],
    generate: impl Fn(usize) -> Vec<u8>,
) -> ([InlinePlan; 2], [[Vec<u8>; 2]; 3]) {
    let ordinary = [generate(0), generate(1)];
    let usages = [0, 1].map(|i| {
        let stage = [HwStage::Ms, HwStage::Ps][i];
        let (image, empty) = observe_fixture(stage, &ordinary[i], None, || generate(i));
        assert!(empty.is_empty() && image.covers(&words[i]));
        assert_eq!(image.dynamic, masks[i]);
        InlineUsage {
            stage,
            image,
            source: [0; 32], // synthetic. Never passed to the public source verifier.
            selected: *blake3::hash(&ordinary[i]).as_bytes(),
        }
    });
    let plans = [
        pack_inline(&usages[0], &usages[1]).unwrap(),
        pack_inline_relative(&usages[0], &usages[1]).unwrap(),
    ];
    let [packed, relative] = plans.each_ref().map(|plan| {
        [0, 1].map(|i| {
            let usage = &usages[i];
            let target = Target {
                image: usage.image,
                moves: plan.moves(i).to_vec(),
                width: plan.width(),
                relative: plan.relative.map(|bias| bias[i]),
            };
            let (image, sibling) = observe_fixture(usage.stage, &ordinary[i], Some(target), || {
                generate(i)
            });
            assert_eq!(image, usage.image);
            assert!(!sibling.is_empty());
            sibling
        })
    });
    (plans, [ordinary, packed, relative])
}
