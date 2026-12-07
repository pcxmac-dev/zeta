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

/// A whole line of five equals signs separates independent shell inputs.
pub fn case_chunks(name: &str, input: &[u8]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut start = 1;
    let mut code = Vec::new();
    for (i, physical) in input.split_inclusive(|b| *b == b'\n').enumerate() {
        let content = physical.strip_suffix(b"\n").unwrap_or(physical);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        if content == b"=====" {
            if !code.is_empty() {
                chunks.push(Chunk {
                    id: format!("{name}:{start}"),
                    code: std::mem::take(&mut code),
                });
            }
            start = i + 2;
        } else {
            code.extend_from_slice(content);
            if physical.ends_with(b"\n") {
                code.push(b'\n');
            }
        }
    }
    if !code.is_empty() {
        chunks.push(Chunk {
            id: format!("{name}:{start}"),
            code,
        });
    }
    chunks
}

pub fn test_dir() -> PathBuf {
    if let Some(dir) = env::var_os("ZRSH_ZSH_TEST_DIR") {
        return dir.into();
    }
    // The dispatch worktree sits one level below the Liminal source root.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../zsh-forks/zsh/Test")
}
pub fn suite_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = vec![];
    for entry in fs::read_dir(dir).map_err(|e| {
        io::Error::new(
            e.kind(),
            "set ZRSH_ZSH_TEST_DIR to the fork's Test directory",
        )
    })? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "ztst") && path.is_file() {
            files.push(path)
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(io::Error::other("no .ztst suites found"));
    }
    Ok(files)
}

pub fn corpus() -> io::Result<Vec<Chunk>> {
    let mut all = vec![];
    for file in suite_files(&test_dir())? {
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
    fn splits_whole_marker_lines_and_preserves_shell_inputs() {
        let cases = case_chunks("review", b"=====\r\n# comment\r\n\r\n <<E\r\n \xff\r\nE\r\n=====\r\n=====x\n =====\n======\n=====\n'open");
        assert_eq!(cases.len(), 3);
        assert_eq!(
            (&cases[0].id[..], cases[0].code.as_slice()),
            ("review:2", &b"# comment\n\n <<E\n \xff\nE\n"[..])
        );
        assert_eq!(cases[1].id, "review:8");
        assert_eq!(cases[1].code, b"=====x\n =====\n======\n");
        assert_eq!(cases[2].id, "review:12");
        assert_eq!(cases[2].code, b"'open");
        assert!(case_chunks("empty", b"=====\n=====").is_empty());
    }

    #[test]
    fn all_review_inputs_are_present() {
        for (name, data, count) in [
            (
                "cases",
                &include_bytes!("../tests/cases/cases.txt")[..],
                193,
            ),
            (
                "cases2",
                &include_bytes!("../tests/cases/cases2.txt")[..],
                172,
            ),
            (
                "cases3",
                &include_bytes!("../tests/cases/cases3.txt")[..],
                188,
            ),
        ] {
            assert_eq!(case_chunks(name, data).len(), count, "{name}");
        }
    }

    #[test]
    fn extracts_scripts_including_nonzero_status_and_setup() {
        let chunks=chunks("suite",b"%prep\r\n  mkdir tmp\r\n%test\n  false\n# skipped\n    :\n1d:status\n> output\n? error\n\n%clean\n  cleanup");
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[1].id, "suite:4");
        assert_eq!(chunks[1].code, b"  false\n    :");
    }
}
