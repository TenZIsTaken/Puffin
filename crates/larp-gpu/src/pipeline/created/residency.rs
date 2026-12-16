//! Optional proof alongside the ordinary replay readers. Always return
//! precisely the records the lenient readers accepted, even on failure.
//! Only a complete unambiguous stream may guide speculative retention.

use super::*;

pub(in crate::pipeline) fn list(trusted: &mut bool) -> Vec<Listed> {
    if !*trusted {
        return super::list();
    }
    let bytes = super::super::blobs::dir()
        .and_then(|dir| std::fs::read(dir.join(FILE)).ok())
        .unwrap_or_default();
    let (list, used) = parse(&bytes);
    *trusted = used == bytes.len() as u64 && complete(&bytes, &list).is_some();
    list
}

fn complete(bytes: &[u8], list: &[Listed]) -> Option<()> {
    if !(1..=200_000).contains(&list.len()) || bytes.len() > 128 << 20 {
        return None;
    }
    let mut input = Reader(bytes.strip_prefix(TAG)?);
    for record in list {
        let n = input.u32()? as usize;
        let raw = input.bytes(n)?;
        let flag = *raw.get(1 + 9 * record.shaders.len())?;
        let kind = record.shaders.as_slice();
        match (&record.state, kind) {
            (None, [("compute", _)]) if flag == 0 && n == 11 => {}
            (Some(stream), [("vertex" | "mesh", _)] | [("vertex" | "mesh", _), ("pixel", _)])
                if flag == 1 && n <= 64 << 10 =>
            {
                history::state(&stream.bytes)?;
                // A permissive decode could otherwise manufacture zero
                // render targets from missing or truncated state.
                let mut at = Reader(&stream.bytes);
                let mut seen = 0u32;
                while !at.0.is_empty() {
                    let (k, _) = at.subobject()?;
                    seen |= 1 << k;
                }
                if [8, 9, 10, 21, 17, 14, 15, 16].iter().any(|&k| seen & (1 << k) == 0) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    input.0.is_empty().then_some(())
}

pub(in crate::pipeline) fn containers(
    trusted: &mut bool,
    list: &[Listed],
    drawn: &HashSet<String>,
    masks: &HashSet<String>,
) -> HashMap<String, StoredShader> {
    if !*trusted {
        return super::containers();
    }
    *trusted = false;
    let Some(dir) = super::super::blobs::dir() else { return HashMap::new() };
    let Ok(file) = std::fs::File::open(dir.join(SHADERS_FILE)) else { return HashMap::new() };
    let len = file.metadata().ok().map(|m| m.len());
    let (stored, used) = parse_shaders(BufReader::with_capacity(IO_BUFFER, file), None).unwrap_or_default();
    let agrees = |file: &str, expected: &HashSet<String>| {
        let path = dir.join(file);
        path.metadata().is_ok_and(|m| m.len() <= 16 << 20)
            && std::fs::read(path).ok().and_then(|b| history::keys(&b).ok()).as_ref() == Some(expected)
    };
    *trusted = len == Some(used) && used <= 512 << 20
        && valid_sources(list, &stored, used).is_some()
        && agrees(DRAWN_FILE, drawn) && agrees(QUADS_FILE, masks);
    stored
}

fn valid_sources(list: &[Listed], stored: &HashMap<String, StoredShader>, used: u64) -> Option<()> {
    use larp_shader::{Container, FourCC};
    if !(1..=65_536).contains(&stored.len()) {
        return None;
    }
    let mut stages = HashMap::new();
    let mut bytes = SHADERS_TAG.len() as u64;
    for (name, shader) in stored {
        let StoredShader::Bytes(_, body) = shader else { return None };
        if !(1..=16 << 20).contains(&body.len()) {
            return None;
        }
        bytes += 4 + body.len() as u64;
        let c = Container::parse(body).ok()?;
        let native = larp_shader::native_programs(c.part(FourCC::DXIL)?.data).ok()?;
        let mut named = native.iter().filter_map(|p| crate::shader_replace::stage_name(p.stage));
        let stage = named.next()?;
        if named.any(|s| s != stage) {
            return None;
        }
        stages.insert(name.as_str(), stage);
    }
    // parse_shaders keeps the last duplicate. Requiring the whole
    // length of unique records also excludes every short-name alias.
    (used == bytes && list.iter().flat_map(|p| &p.shaders)
        .all(|(stage, name)| stages.get(name.as_str()).copied() == Some(*stage))).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_residency_declines_bad_history_without_shortening_replay() {
        let mut bytes = TAG.to_vec();
        bytes.extend_from_slice(&11u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let (one, _) = parse(&bytes);
        assert!(complete(&bytes, &one).is_some());
        bytes.push(0);
        let (prefix, _) = parse(&bytes);
        assert_eq!(prefix.len(), 1);
        assert!(complete(&bytes, &prefix).is_none());
        bytes[8] = 12;
        let (extra, _) = parse(&bytes);
        assert_eq!(extra.len(), 1);
        assert!(complete(&bytes, &extra).is_none());
        bytes.pop();
        bytes[8] = 11;
        bytes[13] = 0;
        *bytes.last_mut().unwrap() = 1;
        let (missing, _) = parse(&bytes);
        assert_eq!(missing.len(), 1);
        assert!(complete(&bytes, &missing).is_none());
    }
}
