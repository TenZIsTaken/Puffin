//! CPU-only archive of actual ordinary and packed siblings for an
//! independent decoder. Operate only on a new private output directory.
use super::{HashSet, HwStage, RootType, USER_ZERO, emit, recorded};
use emit::validator::Validator;
use std::io::Write;

#[test]
#[ignore = "archived unlinked MS+PS pairs, fresh output, isolated process and Windows SDK"]
fn archived_inline_pairs() {
    let relative = match std::env::var_os("LARP_TEST_INLINE_RELATIVE") {
        None => false,
        Some(v) if v == "1" => true,
        _ => panic!("LARP_TEST_INLINE_RELATIVE must be 1 or unset"),
    };
    let choose = if relative {
        emit::pack_inline_relative
    } else {
        emit::pack_inline
    };
    let mut sdk = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    emit::set_view_heap_limit(999_999);
    emit::set_view_title_limit(606_782);
    assert_eq!(emit::heap_view_slot(), 606_783);
    let list = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let pairs = list
        .split(',')
        .map(|s| s.split_once('+').unwrap())
        .collect::<Vec<_>>();
    assert!((1..=128).contains(&pairs.len()));
    assert_eq!(pairs.len(), pairs.iter().collect::<HashSet<_>>().len());
    let keys = pairs
        .iter()
        .flat_map(|&(a, b)| [a, b])
        .collect::<HashSet<_>>();
    assert!(keys.iter().all(|k| {
        k.len() == 16
            && k.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }));
    let data = recorded(&keys);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_INLINE_DIR").unwrap());
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut accepted = 0;
    for &(ms, ps) in &pairs {
        let pair = format!("{ms}+{ps}");
        let src = [&data[ms], &data[ps]];
        let shaders = src.map(|s| emit::translate(s).unwrap());
        assert_eq!(shaders[0].stage, HwStage::Ms);
        assert_eq!(shaders[1].stage, HwStage::Ps);
        for shader in &shaders {
            sdk.validate(&mut shader.dxil.clone()).unwrap();
        }
        let usage =
            [0usize, 1].map(|i| emit::inspect_inline(src[i], &shaders[i], &shaders[i].dxil));
        let plan = usage[0]
            .as_ref()
            .zip(usage[1].as_ref())
            .and_then(|(m, p)| choose(m, p));
        let Some(plan) = plan else {
            eprintln!("inline-declined {pair}");
            continue;
        };
        let [mw, pw] = plan.widths();
        assert_eq!([mw, pw], shaders.each_ref().map(|s| s.user_data_dwords()));
        let packed = plan.width();
        assert!(packed <= mw + pw && mw + pw <= 64);
        eprintln!("inline-pair {pair} widths={mw},{pw} packed={packed}");
        for (i, tag) in ["ms", "ps"].into_iter().enumerate() {
            let base = &shaders[i];
            let selected = &base.dxil;
            let packed = emit::packed_inline_stage(src[i], base, selected, &plan).unwrap();
            sdk.validate(&mut packed.clone()).unwrap();
            let mut shed = base.clone();
            shed.dxil.clear();
            assert_eq!(
                emit::packed_inline_stage(src[i], &shed, selected, &plan).as_ref(),
                Some(&packed),
            );
            assert!(emit::packed_inline_stage(src[1 - i], base, selected, &plan).is_none());
            let mut wrong = selected.clone();
            wrong[0] ^= 1;
            assert!(emit::packed_inline_stage(src[i], &shed, &wrong, &plan).is_none());
            shed.user_data[0].slot ^= 1;
            assert!(emit::packed_inline_stage(src[i], &shed, selected, &plan).is_none());
            assert!(emit::translate(src[i]).unwrap() == *base);
            let mask = base
                .user_data
                .iter()
                .fold(0u64, |acc, w| acc | 1u64 << w.index);
            let zero = base
                .user_data
                .iter()
                .find(|w| w.root == RootType::Other(USER_ZERO))
                .unwrap()
                .index;
            let moves = plan
                .moves(i)
                .iter()
                .map(|(s, d)| format!("{s}:{d}"))
                .collect::<Vec<_>>()
                .join(",");
            let suffix = if relative {
                match plan.bias(i) {
                    Some((dst, value)) => {
                        assert!(value > 0 && plan.moves(i).contains(&(zero as u8, dst)));
                        format!(" bias={dst}:{value}")
                    }
                    None => " bias=none".to_owned(),
                }
            } else {
                assert!(plan.bias(i).is_none());
                String::new()
            };
            eprintln!(
                "inline-stage {pair} {tag} mask={mask:016x} zero={zero} moves={moves}{suffix}"
            );
            for (label, bytes) in [("base", selected), ("packed", &packed)] {
                let name = format!("{ms}.{ps}.{tag}.{label}.dxil");
                std::fs::File::create_new(dir.join(name))
                    .unwrap()
                    .write_all(bytes)
                    .unwrap();
            }
        }
        accepted += 1;
    }
    eprintln!("inline-total checked={} accepted={accepted}", pairs.len());
    assert!(accepted > 0);
}
