//! Strict reader for the offline command only. Live startup deliberately
//! accepts a truncated tail. Publishing a new offline manifest must not.
use super::*;
use anyhow::{Context, Result, ensure};
use std::fs::{self, File};

const FILES: [(&str, u64); 4] = [
    (FILE, 128 << 20),
    (SHADERS_FILE, 512 << 20),
    (DRAWN_FILE, 16 << 20),
    (QUADS_FILE, 16 << 20),
];

pub(in crate::pipeline) struct Catalog {
    pub(in crate::pipeline) records: Vec<Listed>,
    pub(in crate::pipeline) shaders: HashMap<String, StoredShader>,
    pub(in crate::pipeline) drawn: HashSet<String>,
    pub(in crate::pipeline) quads: HashSet<String>,
    pub(in crate::pipeline) proof: Proof,
}

pub(in crate::pipeline) struct Proof(Vec<blake3::Hash>);

impl Proof {
    pub(in crate::pipeline) fn check(&self, dir: &Path) -> Result<()> {
        for ((file, cap), digest) in FILES.into_iter().zip(&self.0) {
            let mut check = blake3::Hasher::new();
            check.update_reader(File::open(dir.join(file))?.take(cap + 1))?;
            ensure!(&check.finalize() == digest, "history changed: {file}");
        }
        Ok(())
    }
}

fn read(dir: &Path, index: usize, proof: &mut Proof) -> Result<Vec<u8>> {
    let (name, cap) = FILES[index];
    let path = dir.join(name);
    let size = fs::symlink_metadata(&path)?;
    ensure!(size.is_file() && size.len() <= cap, "invalid {name} file");
    let mut bytes = Vec::with_capacity(size.len() as usize);
    File::open(path)?.take(cap + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == size.len(),
        "{name} changed during read"
    );
    let hash = blake3::hash(&bytes);
    println!("history file={name} bytes={} blake3={hash}", bytes.len());
    proof.0.push(hash);
    Ok(bytes)
}

pub(super) fn keys(bytes: &[u8]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for line in std::str::from_utf8(bytes)?.lines() {
        ensure!(
            line.len() == 32
                && line.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && out.insert(line.to_owned()),
            "invalid or repeated history key"
        );
    }
    Ok(out)
}

fn records(
    data: &[u8],
    tag: &[u8; 8],
    count: usize,
    size: usize,
    mut visit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut at = Reader(data.strip_prefix(tag).context("wrong history tag")?);
    let mut n = 0;
    while !at.0.is_empty() {
        let len = at.u32().context("truncated record length")? as usize;
        ensure!(
            n < count && (1..=size).contains(&len),
            "record count or size outside history bounds"
        );
        visit(at.bytes(len).context("truncated history record")?)
            .with_context(|| format!("record {n}"))?;
        n += 1;
    }
    ensure!(n != 0, "empty catalog");
    Ok(())
}

fn layout(data: &[u8]) -> Option<()> {
    let mut at = Reader(data);
    let n = at.u32()?;
    if n > 32 {
        return None;
    }
    for _ in 0..n {
        let length = at.u32()? as usize;
        if !(1..=255).contains(&length) || at.bytes(length)?.contains(&0) {
            return None;
        }
        at.bytes(8)?; // semantic index and format
        if at.u32()? >= 32 {
            return None;
        }
        at.bytes(12)?; // offset, input class, step
    }
    at.0.is_empty().then_some(())
}

// Check the exact payload sizes before Stream::decode can interpret any bytes.
// A zero-padded subobject or a layout silently omitted by a lenient reader is
// insufficient evidence of the captured PSO state.
pub(super) fn state(data: &[u8]) -> Option<()> {
    let mut at = Reader(data);
    let mut seen = 0u32;
    while !at.0.is_empty() {
        let (kind, bytes) = at.subobject()?;
        if !matches!(kind, 8..=17 | 21) || seen & (1 << kind) != 0 {
            return None;
        }
        seen |= 1 << kind;
        if kind == INPUT_LAYOUT {
            layout(bytes)?;
        } else if super::super::subobject(kind)?.0 != bytes.len() + 4
            || (kind == 15 && u32::from_le_bytes(bytes.get(32..36)?.try_into().ok()?) > 8)
        {
            return None;
        }
    }
    Some(())
}

fn check_record(body: &[u8], stages: &HashMap<String, &'static str>) -> Result<()> {
    let (shaders, graphics) = header(body).context("bad shader list")?;
    let mut first = 0;
    let mut pixel = 0;
    for (stage, hash) in &shaders {
        ensure!(
            stages.get(hash) == Some(stage),
            "missing shader or wrong stage {stage} {hash}"
        );
        first += usize::from(matches!(*stage, "vertex" | "mesh"));
        pixel += usize::from(*stage == "pixel");
    }
    let header_size = 2 + 9 * shaders.len();
    match graphics {
        None => ensure!(
            shaders.len() == 1 && shaders[0].0 == "compute" && body.len() == header_size,
            "expected a single compute stage"
        ),
        Some(bytes) => {
            ensure!(
                body[header_size - 1] == 1
                    && first == 1
                    && pixel <= 1
                    && shaders.len() == first + pixel,
                "expected mesh or vertex and optional pixel"
            );
            state(bytes).context("invalid graphics state")?;
        }
    }
    Ok(())
}

pub(in crate::pipeline) fn load(dir: &Path) -> Result<Catalog> {
    use larp_shader::{Container, FourCC};
    let mut proof = Proof(Vec::new());
    let pipelines = read(dir, 0, &mut proof)?;
    let mut shaders = HashMap::new();
    let mut stages = HashMap::new();
    records(
        &read(dir, 1, &mut proof)?,
        SHADERS_TAG,
        65_536,
        16 << 20,
        |bytes| {
            let hash = blake3::hash(bytes);
            let name = hash.to_hex()[..16].to_owned();
            let container = Container::parse(bytes)?;
            let dxil = container.part(FourCC::DXIL).context("missing DXIL")?;
            let native = larp_shader::native_programs(dxil.data)?;
            let stage = native
                .iter()
                .find_map(|p| crate::shader_replace::stage_name(p.stage))
                .context("unsupported shader stage")?;
            ensure!(
                stages.insert(name.clone(), stage).is_none(),
                "ambiguous shader hash {name}"
            );
            shaders.insert(name, StoredShader::Bytes(hash, bytes.to_vec()));
            Ok(())
        },
    )?;
    let drawn = keys(&read(dir, 2, &mut proof)?)?;
    let quads = keys(&read(dir, 3, &mut proof)?)?;
    records(&pipelines, TAG, 200_000, 64 << 10, |body| {
        check_record(body, &stages)
    })?;
    let (records, used) = parse(&pipelines);
    ensure!(
        used == pipelines.len() as u64,
        "history parser did not consume all records"
    );
    let compute = records.iter().filter(|r| r.state.is_none()).count();
    println!(
        "history checked records={} compute={compute} graphics={} containers={} drawn={} quad_keys={}",
        records.len(),
        records.len() - compute,
        shaders.len(),
        drawn.len(),
        quads.len()
    );
    Ok(Catalog {
        records,
        shaders,
        drawn,
        quads,
        proof,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_checks_framing_and_keys_instead_of_accepting_a_prefix() {
        let mut bytes = [TAG.as_slice(), &[1, 0, 0, 0, 55]].concat();
        assert!(records(&bytes, TAG, 1, 1, |_| Ok(())).is_ok());
        assert!(records(&bytes, SHADERS_TAG, 1, 1, |_| Ok(())).is_err());
        bytes.extend_from_slice(&[1, 0, 0, 0]);
        assert!(records(&bytes, TAG, 2, 1, |_| Ok(())).is_err());
        bytes.push(4);
        assert!(records(&bytes, TAG, 1, 1, |_| Ok(())).is_err());
        assert!(records(&bytes, TAG, 2, 0, |_| Ok(())).is_err());
        let key = "b".repeat(32);
        assert!(keys(format!("{key}\r\n").as_bytes()).is_ok());
        assert!(keys(format!("{key}\n{key}").as_bytes()).is_err());
        assert!(keys(format!("{key}\npartial").as_bytes()).is_err());
    }

    #[test]
    fn history_rejects_wrong_stage_short_subobject_and_broken_input_layout() {
        let mut body = vec![1, 5];
        body.extend_from_slice(&1u64.to_le_bytes());
        body.push(0);
        let mut stages = HashMap::from([("0000000000000001".to_owned(), "compute")]);
        assert!(check_record(&body, &stages).is_ok());
        stages.insert("0000000000000001".to_owned(), "vertex");
        assert!(check_record(&body, &stages).is_err());
        body[1] = 0;
        body[10] = 1;
        body.extend_from_slice(&[9, 0, 0, 0, 4, 0, 0, 0, 255, 255, 255, 255]);
        assert!(check_record(&body, &stages).is_ok());
        body[15] = 3;
        body.pop();
        assert!(check_record(&body, &stages).is_err());
        assert!(layout(&[1, 0, 0, 0]).is_none());
        assert!(layout(&[0, 0, 0, 0, 0]).is_none());
    }
}
