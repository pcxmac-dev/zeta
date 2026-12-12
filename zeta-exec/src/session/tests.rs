use super::*;
use std::{
    fs,
    io::{Read, Seek},
};
use tempfile::{tempdir, tempfile};

fn session(cwd: &std::path::Path) -> Interactive {
    let fds = (0..3)
        .map(|n| (n, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    Interactive::with_io(cwd.to_owned(), fds, true).unwrap()
}
fn submit(s: &mut Interactive, line: &str) {
    assert!(matches!(
        s.submit(line.as_bytes(), false).unwrap(),
        InputResult::Complete
    ));
}
fn stream(s: &Interactive, fd: i32) -> String {
    let mut f = platform::file(&s.fds, fd).unwrap();
    f.rewind().unwrap();
    let mut out = String::new();
    f.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn interactive_and_command_input_expand_startup_global_aliases() {
    let dir = tempdir().unwrap();
    let mut s = session(dir.path());
    submit(&mut s, "alias -g G='; print filtered'");
    submit(&mut s, "print 'G' G word");
    assert_eq!(stream(&s, 1), "G\nfiltered word\n");
    assert_eq!(
        s.shell.history.entries().last().unwrap().command,
        b"print 'G' G word"
    );
    let (status, out, _) = crate::tests::eval_in("print G word", (*s.shell.state).clone());
    assert_eq!((status.last, out.as_str()), (0, "\nfiltered word\n"));
}

#[test]
fn stdin_script_shares_its_offset_with_shell_reads() {
    let dir = tempdir().unwrap();
    let mut s = session(dir.path());
    s.shell.options.remove_id(opt!("interactive"));
    let mut input = platform::file(&s.fds, 0).unwrap();
    input.write_all(b"f() {\nread -r line\nprint -- \"$line\"\n}\nprint $LINENO\nf\nthis is data\nexit 7\nprint unreachable\n").unwrap();
    input.rewind().unwrap();
    s.read_script_input().unwrap();
    assert_eq!(s.shell.last, 7);
    assert_eq!(stream(&s, 1), "5\nthis is data\n");
    assert!(stream(&s, 2).is_empty());
}

#[test]
fn exported_tie_supplies_the_scalar_to_child_environments() {
    let dir = tempdir().unwrap();
    let mut s = session(dir.path());
    submit(
        &mut s,
        "setopt typesettounset; export t77_list=old; typeset -xT T77_LIST t77_list; t77_list=(red green)",
    );
    assert_eq!(
        s.shell.child_environment().get("T77_LIST"),
        Some(std::ffi::OsStr::new("red:green"))
    );
    assert!(!s.shell.current("t77_list").exported);
    assert!(
        s.shell
            .child_environment()
            .names()
            .any(|name| name == "T77_LIST")
    );
}

#[test]
fn interactive_expansion_errors_return_to_the_next_input() {
    let dir = tempdir().unwrap();
    let mut s = session(dir.path());
    submit(&mut s, "f() {\n print ${1:?missing}; print unreachable;\n}");
    submit(&mut s, "f; print unreachable");
    submit(&mut s, "print next");
    assert_eq!(stream(&s, 1), "next\n");
    assert_eq!(stream(&s, 2), "f:1: 1: missing\n");
}

#[test]
fn interactive_expansion_aborts_only_the_execution_context_that_failed() {
    let dir = tempdir().unwrap();
    let mut s = session(dir.path());
    submit(
        &mut s,
        "(print ${x?bad}; print unreachable); print after $?",
    );
    submit(
        &mut s,
        "{ print ${x?bad}; print unreachable; } | true; print stages $pipestatus",
    );
    submit(&mut s, "eval 'print ${x?bad}'; print unreachable");
    submit(&mut s, "print next");
    assert_eq!(stream(&s, 1), "after 1\nstages 1 0\nnext\n");
    assert_eq!(
        stream(&s, 2)
            .lines()
            .filter(|l| l.contains("x: bad"))
            .count(),
        3
    );
}

#[test]
fn exported_case_attributes_preserve_an_unpadded_environment_value() {
    let dir = tempdir().unwrap();
    let mut s = session(dir.path());
    submit(
        &mut s,
        "typeset -R6 -ux fruit=pear; typeset -p fruit; print \"[$fruit]\"",
    );
    assert_eq!(
        s.shell.environment.get("fruit"),
        Some(std::ffi::OsStr::new("PEAR"))
    );
    assert_eq!(stream(&s, 1), "export -R6 -u fruit=pear\n[  PEAR]\n");
}

#[test]
fn editor_can_recall_print_continue_and_accept() {
    let d = tempdir().unwrap();
    let mut s = session(d.path());
    submit(&mut s, "setopt histverify");
    submit(&mut s, "echo one");
    let InputResult::Recall(buf) = s.submit(b"!!", false).unwrap() else {
        panic!("missing recall")
    };
    assert_eq!(buf, b"echo one");
    assert_eq!(s.history().entries().len(), 2);
    submit(&mut s, "echo edited");
    submit(&mut s, "unsetopt histverify");
    let InputResult::Print(buf) = s.submit(b"!2:p", false).unwrap() else {
        panic!("missing print")
    };
    assert_eq!(buf, b"echo one");
    assert!(matches!(
        s.submit(b"if true; then\n", false).unwrap(),
        InputResult::Continue
    ));
    submit(&mut s, "if true; then\necho two\nfi");
    assert_eq!(
        s.history().entries().last().unwrap().command,
        b"if true; then\necho two\nfi"
    );
    submit(&mut s, "unsetopt banghist");
    submit(&mut s, "echo !!");
    assert_eq!(stream(&s, 1), "one\nedited\ntwo\n!!\n");
    assert!(stream(&s, 2).is_empty());
}
#[test]
fn fc_lists_replays_edits_and_restores_contexts() {
    let d = tempdir().unwrap();
    let mut s = session(d.path());
    for line in [
        "echo red red",
        "echo blue",
        " history -nr 1 2",
        " fc -s red=green 1",
        " r green=gold",
        " change() { print 'echo edited' > \"$1\"; }",
        " fc -e change 1",
        " fc -e - 2",
        " fc -p nested 12 4",
        " print $HISTFILE $HISTSIZE $SAVEHIST",
        "echo nested",
        " fc -P",
        " print $HISTSIZE $SAVEHIST",
    ] {
        submit(&mut s, line);
    }
    assert_eq!(stream(&s, 2), "");
    assert_eq!(
        stream(&s, 1),
        "red red\nblue\necho blue\necho red red\ngreen green\ngold gold\nedited\nblue\nnested 12 4\nnested\n30 0\n"
    );
    assert_eq!(fs::read(d.path().join("nested")).unwrap(), b"echo nested\n");
}
#[test]
fn fc_read_write_append_incrementally_and_list_dates() {
    let d = tempdir().unwrap();
    let mut s = session(d.path());
    fs::write(d.path().join("seed"), b": 1609556640:62;echo loaded\n").unwrap();
    for line in [
        " SAVEHIST=10",
        " fc -R seed",
        " fc -RI seed",
        " fc -lnD 1 1",
        " fc -lnd 1 1",
        " fc -lnf 1 1",
        " fc -lni 1 1",
        " fc -lnE 1 1",
        "echo fresh",
        " fc -lnI 1 2",
        " fc -WI new",
        " fc -AI new",
        "echo later",
        " fc -AI new",
        " fc -W full",
        " fc -A full",
    ] {
        submit(&mut s, line);
    }
    let (y, m, dn, h, min) = platform::local_date(1609556640).unwrap();
    assert_eq!(stream(&s, 2), "");
    assert_eq!(
        stream(&s, 1),
        format!(
            "1:02  echo loaded\n{h:02}:{min:02}  echo loaded\n{m}/{dn}/{y} {h:02}:{min:02}  echo loaded\n{y}-{m:02}-{dn:02} {h:02}:{min:02}  echo loaded\n{dn}.{m}.{y} {h:02}:{min:02}  echo loaded\nfresh\necho fresh\nlater\n"
        )
    );
    assert_eq!(
        fs::read(d.path().join("new")).unwrap(),
        b"echo fresh\necho later\n"
    );
    assert_eq!(
        fs::read(d.path().join("full")).unwrap(),
        b"echo loaded\necho fresh\necho later\necho loaded\necho fresh\necho later\n"
    );
}
#[test]
fn lexical_context_prevents_expansion_in_comments_and_heredocs() {
    let d = tempdir().unwrap();
    let mut s = session(d.path());
    submit(&mut s, "setopt interactivecomments");
    submit(&mut s, "print yes # !missing");
    assert!(matches!(
        s.submit(b"<<END\n", false).unwrap(),
        InputResult::Continue
    ));
    assert!(matches!(
        s.submit(b"<<END\n!!\n", false).unwrap(),
        InputResult::Continue
    ));
    submit(&mut s, "<<END\n!!\nEND");
    submit(&mut s, r#"print "$(print '!!')""#);
    submit(&mut s, r"print $'can\'t !!'");
    submit(&mut s, " print -s echo 'two words' three");
    submit(&mut s, "print !!:2");
    assert_eq!(stream(&s, 2), "");
    assert_eq!(stream(&s, 1), "yes\n!!\n!!\ncan't !!\nthree\n");
}
#[test]
fn incremental_append_and_replace_on_exit() {
    let d = tempdir().unwrap();
    let mut s = session(d.path());
    fs::write(d.path().join("history"), b"older\n").unwrap();
    submit(&mut s, " HISTFILE=history SAVEHIST=8");
    submit(&mut s, "echo first");
    assert_eq!(fs::read(d.path().join("history")).unwrap(), b"older\n");
    s.close().unwrap();
    assert_eq!(
        fs::read(d.path().join("history")).unwrap(),
        b"older\necho first\n"
    );
    let mut s = session(d.path());
    submit(&mut s, " HISTFILE=history SAVEHIST=8");
    submit(&mut s, " setopt incappendhistory extendedhistory");
    submit(&mut s, "echo second");
    let data = fs::read_to_string(d.path().join("history")).unwrap();
    assert!(data.starts_with("older\necho first\n: "));
    assert!(data.ends_with(":0;echo second\n"));
    submit(
        &mut s,
        " unsetopt incappendhistory appendhistory extendedhistory",
    );
    s.close().unwrap();
    assert_eq!(
        fs::read(d.path().join("history")).unwrap(),
        b"echo second\n"
    );
}
