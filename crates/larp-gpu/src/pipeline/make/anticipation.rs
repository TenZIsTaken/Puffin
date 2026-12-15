//! Test-only metadata export for held-out PSO anticipation experiments.
//! This code never creates a device or resolves a shader container. The
//! selector inputs are frozen before any held-out log is opened in Python.

use super::super::{blobs, created};
use super::{SIBLING_LIMIT, cut_limit, drawn_history, key_of, metal_preload};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

fn id<T: Eq + std::hash::Hash>(ids: &mut HashMap<T, usize>, value: T) -> usize {
    let next = ids.len() + 1;
    *ids.entry(value).or_insert(next)
}

fn export(
    list: &[created::Listed],
    drawn: &HashSet<String>,
    masks: &HashSet<String>,
    mut out: impl Write,
) -> io::Result<()> {
    let siblings = created::sibling_keys(list, drawn, SIBLING_LIMIT);
    // Existing related-state ranker, using metadata only. No shader entry
    // points are read, so this is not the full Mac preload policy.
    let (_, related) = metal_preload::rank(list, drawn, masks, &HashMap::new(), 512, true);
    let rank: HashMap<String, usize> = related.keys.into_iter()
        .enumerate()
        .filter_map(|(i, (key, mask))| (!mask).then_some((key, i + 1)))
        .collect();
    let mut families = HashMap::new();
    let mut producers = HashMap::new();
    let mut pixels = HashMap::new();
    let mut states = HashMap::new();
    let mut keys = HashSet::new();
    let mut cuts = 0;
    writeln!(out, "index\tkey\tknown\tdepth\tstate\tfamily\tproducer\tpixel\tcut\tsibling\trelated")?;
    for (index, record) in list.iter().enumerate() {
        let stages = record.shaders.as_slice();
        if stages.is_empty() || matches!(stages, [only] if only.0 == "compute") {
            continue;
        }
        let g = record.graphics();
        let key = key_of(stages.iter().map(|(s, h)| (*s, h.as_str())), g.as_deref());
        if !keys.insert(key.clone()) {
            continue;
        }
        let known = drawn_history(&key, drawn, masks).0;
        let depth = g.as_ref().is_some_and(|g| g.is_depth_tested_geometry());
        let state = g.as_ref().map_or(0, |g| id(&mut states, blake3::hash(g.describe().as_bytes())));
        let family = id(&mut families, stages);
        let producer = stages.iter().find(|s| matches!(s.0, "mesh" | "vertex"))
            .map_or(0, |s| id(&mut producers, s));
        let pixel = stages.iter().find(|s| s.0 == "pixel").map_or(0, |s| id(&mut pixels, s));
        // Upper bounds in list order. Real admission can lose a race to
        // live creation or be refused under memory pressure.
        let eligible = !known && g.as_ref().is_none_or(|g| g.targets.NumRenderTargets != 0)
            && !stages.iter().any(|s| crate::draw::BAKE_PIXEL_SHADERS.contains(&s.1.as_str()));
        let cut = eligible && cuts < cut_limit(
            stages.iter().map(|(s, h)| (*s, h.as_str())),
            || g.as_ref().is_none_or(|g| g.targets.NumRenderTargets == 0),
        );
        cuts += usize::from(cut);
        let sibling = eligible && siblings.contains(&key);
        let related = rank.get(&key).copied().unwrap_or_default();
        writeln!(out, "{index}\t{key}\t{}\t{}\t{state}\t{family}\t{producer}\t{pixel}\t{}\t{}\t{related}",
            u8::from(known), u8::from(depth), u8::from(cut), u8::from(sibling))?;
    }
    writeln!(out, "#end\t{}\t{}\t{}\t{}", list.len(), keys.len(), drawn.len(), masks.len())?;
    out.flush()
}

#[test]
fn export_is_deterministic_and_keeps_history_out_of_candidates() {
    use created::Listed;
    let make = |name: &str| Listed::test_graphics(vec![
        ("mesh", name.to_owned()), ("pixel", "shared-pixel".to_owned()),
    ]);
    let list = [make("first"), make("first"), make("second")];
    let mut bytes = Vec::new();
    let drawn = HashSet::from([list[0].key()]);
    export(&list, &drawn, &HashSet::new(), &mut bytes).unwrap();
    let mut repeat = Vec::new();
    export(&list, &drawn, &HashSet::new(), &mut repeat).unwrap();
    assert_eq!(bytes, repeat);
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("shared-pixel"));
    let rows: Vec<Vec<_>> = text.lines().map(|r| r.split('\t').collect()).collect();
    assert_eq!(rows[1][2], "1");
    assert_eq!(&rows[1][8..], &["0", "0", "0"]);
    assert_eq!(rows[2][0], "2");
    assert_eq!(rows[1][7], rows[2][7]);
    assert_ne!(rows[1][6], rows[2][6]);
    assert_eq!(rows[3], ["#end", "3", "2", "1", "0"]);
}

#[test]
#[ignore = "requires a frozen metadata cache and a private output path, run alone"]
fn frozen_catalog() -> io::Result<()> {
    let dir = PathBuf::from(std::env::var_os("LARP_TEST_PSO_CACHE").expect("path to frozen pipelines"));
    let path = PathBuf::from(std::env::var_os("LARP_TEST_PSO_CATALOG").expect("new private TSV"));
    let dir = dir.canonicalize()?;
    let parent = path.parent().expect("absolute path").canonicalize()?;
    assert!(!parent.starts_with(&dir), "keep results outside the seed");
    assert!(blobs::dir().is_none(), "run this ignored test alone");
    for name in ["created-pipelines.bin", "drawn-pipelines.txt", "quad-pipelines.txt"] {
        assert!(dir.join(name).is_file(), "missing seed metadata");
    }
    blobs::use_pipeline_cache(dir);
    let list = created::list();
    let drawn = created::drawn();
    let quads = created::quads();
    assert!(!list.is_empty() && !drawn.is_empty(), "need creation and draw history");
    let file = std::fs::File::create_new(path)?;
    export(&list, &drawn, &quads, BufWriter::new(file))
}
