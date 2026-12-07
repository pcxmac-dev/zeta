// Follows zsh Test/ztst.zsh (ZTST_getline and ZTST_getchunk); zsh's licence applies, see LICENSE.md.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub struct Chunk {
    pub id: String,
    pub code: Vec<u8>,
}
/// ztst ignores column-one comments even inside chunks. It retains leading
/// indentation and joins physical lines with one newline and no final newline.
pub fn chunks(name: &str, input: &[u8]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut current: Option<Chunk> = None;
    let mut active = false;
    for (i, line) in input.split(|b| *b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"#") {
            continue;
        }
        if active
            && line.first().is_some_and(|b| matches!(b, b' ' | b'\t'))
            && line.iter().any(|b| !matches!(b, b' ' | b'\t'))
        {
            let chunk = current.get_or_insert_with(|| Chunk {
                id: format!("{name}:{}", i + 1),
                code: vec![],
            });
            if !chunk.code.is_empty() {
                chunk.code.push(b'\n')
            }
            chunk.code.extend_from_slice(line);
        } else {
            if let Some(chunk) = current.take() {
                chunks.push(chunk)
            }
            if line.starts_with(b"%") {
                active = matches!(
                    line.split(|b| b.is_ascii_whitespace()).next(),
                    Some(b"%prep" | b"%test" | b"%clean")
                );
            }
        }
    }
    if let Some(chunk) = current {
        chunks.push(chunk)
    }
    chunks
}

pub fn test_dir() -> PathBuf {
    if let Some(dir) = env::var_os("ZRSH_ZSH_TEST_DIR") {
        return dir.into();
    }
    // The dispatch worktree sits one level below the Liminal source root.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .join("zsh-forks/zsh/Test")
}
pub fn corpus() -> io::Result<Vec<Chunk>> {
    let mut files = vec![];
    for entry in fs::read_dir(test_dir()).map_err(|e| {
        io::Error::new(
            e.kind(),
            "set ZRSH_ZSH_TEST_DIR to the fork's Test directory",
        )
    })? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "ztst") {
            files.push(path)
        }
    }
    files.sort();
    let mut all = vec![];
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy();
        all.extend(chunks(&name, &fs::read(&file)?))
    }
    if all.is_empty() {
        return Err(io::Error::other("no ztst chunks found"));
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_scripts_including_nonzero_status_and_setup() {
        let chunks=chunks("suite",b"%prep\r\n  mkdir tmp\r\n%test\n  false\n# skipped\n    :\n1d:status\n> output\n? error\n\n%clean\n  cleanup");
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[1].id, "suite:4");
        assert_eq!(chunks[1].code, b"  false\n    :");
    }
}
