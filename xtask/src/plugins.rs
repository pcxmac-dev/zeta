use super::runner;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn check(name: &str, result: &Output) -> Result<(), String> {
    if result.status.success()
        && result
            .stdout
            .split(|b| *b == b'\n')
            .any(|line| line == b"T76-PASS")
        && result.stderr.is_empty()
    {
        Ok(())
    } else {
        Err(format!(
            "FAIL {name} ({})",
            runner::summary(result.status, &result.stdout, &result.stderr)
        ))
    }
}

#[test]
fn plugin_failure_reports_no_child_output() {
    let mut result = Output {
        status: std::process::ExitStatus::default(),
        stdout: b"private-out\nT76-PASS\n".into(),
        stderr: b"private-err".into(),
    };
    let message = check("fixture", &result).unwrap_err();
    assert!(message.starts_with("FAIL fixture"));
    assert!(!message.contains("private"));
    result.stderr.clear();
    assert!(check("fixture", &result).is_ok());
    result.stdout = b"T76-PASS suffix".into();
    assert!(check("fixture", &result).is_err());
}

// The fizsh launcher installs these scripts together under its private ZDOTDIR.
fn fizsh_layout(source: &Path, home: &Path) -> io::Result<()> {
    for item in source.read_dir()? {
        let file = item?.path();
        if file.extension().is_some_and(|ext| ext == "zsh") {
            let mut destination = home.to_owned();
            let name = file.file_name().unwrap();
            if let Some(kind) = name
                .to_str()
                .and_then(|s| s.strip_suffix("-highlighter.zsh"))
            {
                destination = destination.join("highlighters").join(kind);
                fs::create_dir_all(&destination)?;
            }
            fs::copy(&file, destination.join(name))?;
        }
    }
    for file in [".fizshrc", ".version", ".revision-hash"] {
        fs::write(home.join(file), [])?;
    }
    Ok(())
}

pub fn run() -> io::Result<bool> {
    let reference = env::var_os("REFDIR").map(PathBuf::from);
    let zeta = super::build_bins(false)?.join(format!("zeta{}", env::consts::EXE_SUFFIX));
    let test = std::path::absolute(xtask::test_dir())?;
    let forks = env::var_os("ZETA_PLUGIN_DIR")
        .map(PathBuf::from)
        .or_else(|| test.parent()?.parent().map(Path::to_owned))
        .ok_or_else(|| {
            io::Error::other("set ZETA_PLUGIN_DIR to the directory containing the plugin checkouts")
        })?;
    let mut passed = 0;
    let mut failed = 0;
    let mut skipped = 0;
    for (name, entry, assertion) in [
        (
            "zsh-autosuggestions",
            "zsh-autosuggestions.plugin.zsh",
            r#"[[ ${precmd_functions[(Ie)_zsh_autosuggest_start]} -gt 0 ]] && _zsh_autosuggest_start && (( $+functions[_zsh_autosuggest_bound_1_self-insert] ))"#,
        ),
        (
            "zsh-syntax-highlighting",
            "zsh-syntax-highlighting.plugin.zsh",
            r#"(( $+functions[_zsh_highlight_highlighter_main_paint] && $+widgets[zle-line-pre-redraw] )) && [[ $preexec_functions == *_zsh_highlight_preexec_hook* ]]"#,
        ),
        (
            "zsh-completions",
            "zsh-completions.plugin.zsh",
            r#"[[ ${fpath[-1]:t} == src && -f ${fpath[-1]}/_age ]]"#,
        ),
        (
            "zsh-history-substring-search",
            "zsh-history-substring-search.plugin.zsh",
            r#"(( $+widgets[history-substring-search-up] && $+widgets[history-substring-search-down] && $+functions[history-substring-search-up] ))"#,
        ),
        (
            "zaw",
            "zaw.zsh",
            r#"(( $+widgets[zaw] && $+widgets[zaw-select-src] && ${#zaw_sources} ))"#,
        ),
        (
            "zsh-apple-touchbar",
            "zsh-apple-touchbar.plugin.zsh",
            r#"(( $+widgets[first_view] )) && [[ $precmd_functions == *precmd_apple_touchbar* ]]"#,
        ),
        (
            "fizsh",
            "scripts/fizshrc.zsh",
            r#"(( $+widgets[history-substring-search-up] && $+functions[_zsh_highlight] && $+functions[compdef] ))"#,
        ),
        (
            "antigen",
            "antigen.zsh",
            r#"(( $+functions[antigen] )) && -antigen-interactive-mode && antigen version"#,
        ),
        (
            "powerline",
            "powerline/bindings/zsh/powerline.zsh",
            r#"(( $+widgets[zle-keymap-select] )) && [[ $precmd_functions == *_powerline_set_main_keymap_name* && $precmd_functions == *_powerline_set_jobnum* ]]"#,
        ),
    ] {
        if name == "zsh-apple-touchbar" && !cfg!(target_os = "macos") {
            println!("SKIP {name} (requires macOS and an iTerm2 Touch Bar)");
            skipped += 1;
            continue;
        }
        let home = tempfile::tempdir()?;
        if let Some(reference) = &reference {
            for rc in ["zshenv", "zshrc"] {
                fs::copy(
                    reference.join(format!("{rc}.reference")),
                    home.path().join(format!(".{rc}")),
                )?;
            }
            // -ic uses pipes. Install the editor context before .zshrc loads
            // plugins, as the PTY startup path does before reading that file.
            use io::Write;
            writeln!(
                fs::OpenOptions::new()
                    .append(true)
                    .open(home.path().join(".zshenv"))?,
                "\nsetopt zle; zmodload zsh/zle"
            )?;
        }
        let plugin = forks.join(name);
        let entry = std::path::absolute(plugin.join(entry))?;
        if !entry.is_file() {
            println!("FAIL {name} (missing entry point)");
            failed += 1;
            continue;
        }
        let mut cmd = Command::new(&zeta);
        runner::isolate(&mut cmd, home.path());
        cmd.env("ZSH_FORKS", std::path::absolute(&forks)?);
        match name {
            "fizsh" => {
                fizsh_layout(&plugin.join("scripts"), home.path())?;
                cmd.env("_fizsh_F_DOT_DIR", home.path());
            }
            "antigen" => {
                fs::create_dir_all(home.path().join(".antigen/bundles"))?;
                cmd.env("ANTIGEN_CACHE", "false")
                    .env("ADOTDIR", home.path().join(".antigen"));
            }
            "powerline" => {
                // Exercise the binding's prompt-enabled configuration without a renderer.
                cmd.env("POWERLINE_CONFIG_COMMAND", "true")
                    .env("POWERLINE_COMMAND", "powerline");
            }
            _ => {}
        }
        let supplied_by_rc = reference.is_some()
            && matches!(
                name,
                "zsh-autosuggestions"
                    | "zsh-history-substring-search"
                    | "zsh-syntax-highlighting"
                    | "powerline"
            );
        let load = if supplied_by_rc {
            ""
        } else {
            "source \"$T76_ENTRY\" && "
        };
        let code =
            format!("setopt zle; zmodload zsh/zle; {load}{{ {assertion} }} && print T76-PASS");
        cmd.env("ZETA_ZSH_TEST_DIR", &test)
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("LOCALAPPDATA", home.path().join("local"))
            .env("TERM", "xterm")
            .env("T76_ENTRY", entry)
            .args([if reference.is_some() { "-ic" } else { "-fic" }, &code])
            .stdin(Stdio::null());
        let result = runner::capture(&mut cmd, None)?;
        if let Err(message) = check(name, &result) {
            println!("{message}");
            failed += 1;
        } else {
            println!("PASS {name}");
            passed += 1;
        }
    }
    println!("{passed} passed, {failed} failed, {skipped} skipped");
    Ok(failed == 0)
}
