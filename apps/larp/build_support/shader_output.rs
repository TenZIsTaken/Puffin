use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0).
// Older replacements inline the heap bounds. Keep the four constants in
// sync with descriptor::host::title_end and view_heap_layout.hlsli. Match
// unsigned tokens only, preserving identifiers and floating-point literals.
fn wide_source(source: &str) -> String {
    let separator = |c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.';
    let mut out = String::with_capacity(source.len());
    for token in source.split_inclusive(separator) {
        let word = token.trim_end_matches(separator);
        out.push_str(match word {
            "1000000u" => "2097152u",
            "999999u" => "2097151u",
            "606782u" => "1703934u",
            "606783u" => "1703935u",
            _ => word,
        });
        out.push_str(&token[word.len()..]);
    }
    out
}

/// Stage the wide HLSL and its includes together. Sidecars are independent
/// of the heap layout. Keep their original paths for the normal copy step.
pub fn stage_wide_sources(dir: &Path, files: &mut [PathBuf]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    for path in files {
        if !matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("hlsl" | "hlsli" | "h")
        ) {
            continue;
        }
        let source = wide_source(&fs::read_to_string(&*path)?);
        let dest = dir.join(path.file_name().unwrap());
        if fs::read_to_string(&dest).ok().as_ref() != Some(&source) {
            fs::write(&dest, source)?;
        }
        *path = dest;
    }
    Ok(())
}

/// Only update a folder created by this build. The loader scans regular
/// files, so keep temporary files inside the marker directory.
pub fn stage(dir: &Path, built: &[PathBuf]) -> io::Result<bool> {
    let marker = dir.join(".puffin-build");
    match fs::create_dir(dir) {
        Ok(()) => fs::create_dir(&marker)?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if !marker.is_dir() || dir.is_symlink() || marker.is_symlink() {
                return Ok(false);
            }
        }
        Err(e) => return Err(e),
    }
    for source in built {
        let name = source.file_name().unwrap();
        let dest = dir.join(name);
        let bytes = fs::read(source)?;
        if fs::read(&dest).is_ok_and(|current| current == bytes) {
            continue;
        }
        let part = marker.join(name);
        fs::write(&part, bytes)?;
        fs::rename(part, dest)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metal_wide_sources_rewrite_only_heap_literals_and_keep_sidecars() {
        let root = std::env::temp_dir().join(format!("puffin-wide-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let src = root.join("0123456789abcdef.compute.hlsl");
        let header = root.join("view_heap_layout.hlsli");
        let sidecars = ["views", "interface", "cbvs", "srvs", "tsrvs", "tuavs"]
            .map(|ext| src.with_extension(ext));
        let original = "min(999999u,606782u) _606783u 1606783u 1.999999u 606783u";
        fs::write(&src, original).unwrap();
        fs::write(&header, "#define LARP_VIEW_HEAP_SIZE 1000000u\n").unwrap();
        let mut files = vec![src.clone(), header.clone()];
        files.extend_from_slice(&sidecars);
        let staged = root.join("staged");
        stage_wide_sources(&staged, &mut files).unwrap();
        assert_eq!(files[0], staged.join(src.file_name().unwrap()));
        assert_eq!(fs::read_to_string(&src).unwrap(), original);
        assert_eq!(
            fs::read_to_string(&files[0]).unwrap(),
            "min(2097151u,1703934u) _606783u 1606783u 1.999999u 1703935u"
        );
        assert_eq!(
            fs::read_to_string(&files[1]).unwrap(),
            "#define LARP_VIEW_HEAP_SIZE 2097152u\n"
        );
        assert_eq!(&files[2..], &sidecars);
        fs::remove_dir_all(root).unwrap();
    }
}
