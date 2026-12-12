//! Wall time to the last terminal write. The quiet interval confirms settlement.
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const KEYS: &[u8] = b"echo history-li";
const LIMIT: Duration = Duration::from_millis(2);
type Packet = (Instant, Vec<u8>);

fn forward(mut output: impl Read, tx: mpsc::SyncSender<Packet>) {
    let mut buf = [0; 8192];
    while let Ok(n) = output.read(&mut buf) {
        if n == 0 {
            break;
        }
        if tx.try_send((Instant::now(), buf[..n].to_vec())).is_err() {
            // A lost timestamp invalidates this run. Disconnect the receiver
            // immediately, then keep draining through ConPTY shutdown.
            drop(tx);
            let _ = io::copy(&mut output, &mut io::sink());
            break;
        }
    }
}

fn settled(
    rx: &Receiver<Packet>,
    input: &mut fs::File,
    start: Instant,
    startup: bool,
) -> io::Result<Duration> {
    let quiet = Duration::from_millis(if startup { 600 } else { 150 });
    let deadline = start + Duration::from_secs(if startup { 60 } else { 5 });
    let mut bytes = Vec::new();
    let mut last: Option<Instant> = None;
    let mut ready = !startup;
    loop {
        let end = last
            .filter(|_| ready)
            .map_or(deadline, |t| (t + quiet).min(deadline));
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok((now, chunk)) => {
                if now < start {
                    return Err(io::Error::other("unsolicited output between keys"));
                }
                last = Some(now);
                bytes.extend(chunk);
                if bytes.ends_with(b"\x1b[c") {
                    input.write_all(b"\x1b[?62;22c")?;
                }
                ready |= bytes.windows(8).any(|s| s == b"\x1b[?2004h");
                if bytes.windows(14).any(|s| s == b"abort compinit") {
                    return Err(io::Error::other(
                        "compinit rejected the fixture directory permissions",
                    ));
                }
                // Keep only the suffix needed to detect a split marker.
                bytes.drain(..bytes.len().saturating_sub(13));
            }
            Err(RecvTimeoutError::Timeout) if ready && end < deadline => {
                return Ok(last.unwrap() - start);
            }
            Err(_) => return Err(io::Error::other("missing or unsettled terminal output")),
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("terminal did not settle"));
        }
    }
}
struct Sample {
    start: Duration,
    keys: Vec<Duration>,
    child: Option<Vec<Duration>>,
}

#[derive(Clone, Copy)]
struct Trial {
    gap_ms: u64,
    long_path: bool,
    overlap: bool,
}

// Three reference sessions, the Windows preparation race, two typing rates,
// and a long-PATH stress case at the faster rate.
fn trials() -> impl Iterator<Item = Trial> {
    [(150, false, false); 3]
        .into_iter()
        .chain(cfg!(windows).then_some((150, false, true)))
        .chain([(50, false, false), (20, false, false), (20, true, false)])
        .map(|(gap_ms, long_path, overlap)| Trial {
            gap_ms,
            long_path,
            overlap,
        })
}

fn bench_path(home: &Path, long_path: bool) -> io::Result<std::ffi::OsString> {
    let mut paths = Vec::new();
    if long_path {
        for index in 0..64 {
            let dir = home.join(format!("bin-{index}"));
            fs::create_dir(&dir)?;
            paths.push(dir);
        }
        #[cfg(windows)]
        for index in 0..2 {
            let dir = home.join(format!("crowded-{index}"));
            fs::create_dir(&dir)?;
            // Bare-name probes match prefix.* here, then have to rule out
            // each PATHEXT suffix. None of these files is an executable.
            for n in 0..512 {
                let prefix = ["e", "ec", "ech", "echo"][n % 4];
                fs::File::create(dir.join(format!("{prefix}.fixture-{n}")))?;
            }
            // The PTY starts in home. A relative entry must always be probed
            // live, even on a local notification-capable volume.
            paths.push(PathBuf::from(dir.file_name().unwrap()));
        }
        #[cfg(unix)]
        if Path::new("/mnt/c/Windows").is_dir() {
            paths.extend(
                [
                    "/mnt/c/Windows",
                    "/mnt/c/Windows/System32",
                    "/mnt/c/Program Files",
                ]
                .map(PathBuf::from),
            );
        }
    }
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    env::join_paths(paths).map_err(io::Error::other)
}

fn fast_reader_times(rx: &Receiver<Packet>, sends: &[Instant]) -> io::Result<Vec<Duration>> {
    let last_key = *sends.last().unwrap();
    let deadline = last_key + Duration::from_secs(5);
    let mut keys = vec![Duration::MAX; sends.len()];
    let mut quiet_end = deadline;
    loop {
        match rx.recv_timeout(
            quiet_end
                .min(deadline)
                .saturating_duration_since(Instant::now()),
        ) {
            Ok((when, _)) => {
                let index = sends
                    .partition_point(|&sent| sent <= when)
                    .checked_sub(1)
                    .ok_or_else(|| io::Error::other("unsolicited output before fast typing"))?;
                keys[index] = when - sends[index];
                if when >= last_key {
                    quiet_end = when + Duration::from_millis(150);
                }
            }
            Err(RecvTimeoutError::Timeout) if quiet_end < deadline => return Ok(keys),
            Err(_) => return Err(io::Error::other("missing or unsettled final key output")),
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("terminal did not settle"));
        }
    }
}

fn seed_history(home: &Path, repeated: bool) -> io::Result<()> {
    let mut history = fs::File::create(home.join(".zsh_history"))?;
    let command = if repeated { "print" } else { "echo" };
    for i in 1..=400 {
        writeln!(history, ": {i}:0;{command} history-line-{i}")?;
    }
    Ok(())
}

fn verify_requests(bytes: &[u8]) -> io::Result<()> {
    let mut requests = bytes.split(|&b| b == b'\n');
    let mut previous = 0;
    for n in 1..=KEYS.len() {
        let record = requests.next().unwrap_or_default();
        let record = record.strip_suffix(b"\r").unwrap_or(record);
        let request = record.iter().position(|&b| b == b':').and_then(|end| {
            let pid = std::str::from_utf8(&record[..end])
                .ok()?
                .parse::<u32>()
                .ok()?;
            let fresh = pid != 0 && pid != previous;
            previous = pid;
            fresh.then_some(&record[end + 1..])
        });
        if request != Some(&KEYS[..n]) {
            return Err(io::Error::other(format!(
                "missing autosuggest request at key {n}"
            )));
        }
    }
    Ok(())
}

impl Trial {
    fn repeated(self) -> bool {
        self.gap_ms < 150
    }
    fn prepare(self, home: &Path, reference: &Path) -> io::Result<std::ffi::OsString> {
        for rc in ["zshrc", "zshenv"] {
            fs::copy(
                reference.join(format!("{rc}.reference")),
                home.join(format!(".{rc}")),
            )?;
        }
        let repeated = self.repeated();
        seed_history(home, repeated)?;
        if repeated {
            // Count actual plugin requests in memory. Write the list once, after timing.
            let mut rc = fs::OpenOptions::new()
                .append(true)
                .open(home.join(".zshrc"))?;
            writeln!(
                rc,
                "\nfunctions -c _zsh_autosuggest_async_request _keybench_request"
            )?;
            writeln!(rc, "typeset -ga _keybench_prefixes")?;
            writeln!(
                rc,
                "_zsh_autosuggest_async_request() {{ _keybench_request \"$@\" && _keybench_prefixes+=(\"${{_ZSH_AUTOSUGGEST_CHILD_PID}}:$BUFFER\"); }}"
            )?;
        }
        bench_path(home, self.long_path)
    }
    fn check_requests(self, home: &Path) -> io::Result<()> {
        if self.repeated() {
            verify_requests(&fs::read(home.join("keybench.requests"))?)?;
        }
        Ok(())
    }
}

fn measure(
    shell: &OsStr,
    reference: &Path,
    forks: &Path,
    cache: &Path,
    powerline: bool,
    child_clock: bool,
    trial: Trial,
) -> io::Result<Sample> {
    let home = tempfile::tempdir()?;
    let path = trial.prepare(home.path(), reference)?;
    let render_path = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
    };
    let home_var = render_path(home.path());
    let plugins = render_path(forks);
    let stamps = home.path().join("writes.bin");
    if child_clock {
        fs::File::create(&stamps)?;
    }
    let ready = home.path().join("preparing");
    let env = [
        ("PATH", Some(path.as_os_str())),
        (
            "ZETA_KEYBENCH_PREPARE",
            trial.overlap.then(|| ready.as_os_str()),
        ),
        (
            "ZETA_KEYBENCH_STAMPS",
            child_clock.then(|| stamps.as_os_str()),
        ),
        ("HOME", Some(OsStr::new(&home_var))),
        ("ZDOTDIR", Some(OsStr::new(&home_var))),
        ("XDG_CACHE_HOME", Some(cache.as_os_str())),
        ("LOCALAPPDATA", Some(cache.as_os_str())),
        ("ZSH_FORKS", Some(OsStr::new(&plugins))),
        ("TERM", Some(OsStr::new("xterm-256color"))),
        ("NO_POWERLINE", (!powerline).then(|| OsStr::new("1"))),
        ("ZETA_TRACE_KEYS", None),
        ("ARGV0", None),
    ];
    let start = Instant::now();
    #[cfg(windows)]
    let mut windows = Vec::new();
    let mut drain = None;
    let sample = zeta_exec::drive_pty(shell, home.path(), &env, |output, input| {
        let (tx, rx) = mpsc::sync_channel(128);
        drain = Some(thread::spawn(move || forward(output, tx)));
        let result = (|| {
            let start = settled(&rx, input, start, true)?;
            if trial.overlap {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !ready.is_file() {
                    if Instant::now() >= deadline {
                        return Err(io::Error::other("editor did not reach standby preparation"));
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            }
            let mut keys = Vec::new();
            let mut sends = Vec::new();
            for (index, &key) in KEYS.iter().enumerate() {
                let sent = Instant::now();
                #[cfg(windows)]
                let begin = zeta_exec::zle::performance_nanos();
                input.write_all(&[key])?;
                sends.push(sent);
                if trial.gap_ms == 150 {
                    keys.push(settled(&rx, input, sent, false)?);
                } else if index + 1 < KEYS.len() {
                    thread::sleep(
                        (sent + Duration::from_millis(trial.gap_ms))
                            .saturating_duration_since(Instant::now()),
                    );
                }
                #[cfg(windows)]
                windows.push(begin);
            }
            if trial.gap_ms != 150 {
                // Attribute output using the reader timestamps, even if ConPTY
                // delivers several writes together. An empty window fails the gate.
                keys = fast_reader_times(&rx, &sends)?;
            }
            #[cfg(windows)]
            windows.push(zeta_exec::zle::performance_nanos());
            Ok(Sample {
                start,
                keys,
                child: None,
            })
        })()?;
        // Append a redirection to the measured command. Its output verifies the
        // complete edit after the final sample without warming up the first key.
        let check = b" > \"$ZDOTDIR/keybench.buffer\"; (( $+functions[compdef] && $+functions[_zsh_autosuggest_bound_1_self-insert] && $+functions[_zsh_highlight_highlighter_main_paint] && $+widgets[history-substring-search-up] )) && [[ ${history[(r)*history-line-400]} = *history-line-400 ]] && print -r -- $POWERLINE_COMMAND > $ZDOTDIR/keybench.state; print -rl -- \"${_keybench_prefixes[@]}\" > \"$ZDOTDIR/keybench.requests\"; exit 0";
        input.write_all(b"\x1b[200~")?;
        input.write_all(check)?;
        input.write_all(b"\x1b[201~\r")?;
        Ok(result)
    });
    if let Some(reader) = drain {
        reader
            .join()
            .map_err(|_| io::Error::other("terminal reader failed"))?;
    }
    let sample = sample?;
    if fs::read_to_string(home.path().join("keybench.buffer"))?.trim_end() != "history-li" {
        return Err(io::Error::other(
            "the entered command did not reproduce the measured input",
        ));
    }
    trial.check_requests(home.path())?;
    let state = fs::read_to_string(home.path().join("keybench.state")).map_err(|_| {
        io::Error::other("reference history, completion or editor plugins failed to initialize")
    })?;
    if powerline != (state.trim() == "_pl_render") {
        return Err(io::Error::other(
            "Powerline did not initialize in the requested mode",
        ));
    }
    #[cfg(windows)]
    let sample = if child_clock {
        Sample {
            child: Some(child_latencies(
                &fs::read(stamps)?,
                &windows
                    .windows(2)
                    .map(|w| (w[0], w[1] - 1))
                    .collect::<Vec<_>>(),
            )?),
            ..sample
        }
    } else {
        sample
    };
    Ok(sample)
}

#[cfg(any(windows, test))]
fn child_latencies(bytes: &[u8], windows: &[(u64, u64)]) -> io::Result<Vec<Duration>> {
    let (chunks, remainder) = bytes.as_chunks::<8>();
    if !remainder.is_empty() {
        return Err(io::Error::other("incomplete child write stamp"));
    }
    let stamps: Vec<_> = chunks.iter().map(|c| u64::from_le_bytes(*c)).collect();
    windows
        .iter()
        .map(|&(begin, end)| {
            stamps
                .iter()
                .copied()
                .rev()
                .find(|t| (begin..=end).contains(t))
                .map(|t| Duration::from_nanos(t - begin))
                .ok_or_else(|| io::Error::other("missing child write within key interval"))
        })
        .collect()
}

impl Sample {
    fn accumulate(&self, worst: &mut [Duration]) -> io::Result<()> {
        #[cfg(windows)]
        let times = self
            .child
            .as_ref()
            .ok_or_else(|| io::Error::other("missing Windows child clock"))?;
        #[cfg(not(windows))]
        let times = &self.keys;
        if times.len() != worst.len() || times.contains(&Duration::MAX) {
            return Err(io::Error::other("missing measured key window"));
        }
        for (w, &time) in worst.iter_mut().zip(times) {
            *w = (*w).max(time);
        }
        Ok(())
    }
}

// Worst per key across two runs on 006628b with the relative crowded PATH trial, in microseconds.
// Keep D44 wherever already achieved. Else allow 25% timing variation.
fn key_limit(index: usize, powerline: bool) -> Duration {
    let baseline_us = if cfg!(windows) {
        let samples = [
            [
                7568, 6139, 6288, 4036, 933, 889, 980, 1127, 1276, 1126, 1286, 952, 1105, 1049,
                1321,
            ],
            [
                7496, 6680, 6926, 3468, 1280, 1074, 1001, 2390, 1378, 1271, 1087, 1606, 1172, 1233,
                1239,
            ],
        ];
        samples[usize::from(powerline)][index]
    } else if cfg!(target_os = "linux") {
        [4700, 3100, 3200, 4100].get(index).copied().unwrap_or(1500)
    } else {
        2000
    };
    let baseline = Duration::from_micros(baseline_us);
    if baseline <= LIMIT {
        LIMIT
    } else {
        baseline + baseline / 4
    }
}

pub(super) fn run() -> io::Result<bool> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let reference = env::var_os("REFDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("xtask/tests/keybench"));
    let forks = env::var_os("ZSH_FORKS")
        .or_else(|| env::var_os("ZETA_PLUGIN_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                env::var_os("HOME")
                    .or_else(|| env::var_os("USERPROFILE"))
                    .unwrap_or_default(),
            )
            .join("zsh-forks")
        });
    let forks = std::path::absolute(forks)?;
    for name in [
        "zsh-completions/src",
        "zsh-syntax-highlighting/zsh-syntax-highlighting.zsh",
        "zsh-history-substring-search/zsh-history-substring-search.zsh",
        "zsh-autosuggestions/zsh-autosuggestions.zsh",
        "powerline/scripts/powerline-render",
    ] {
        fs::metadata(forks.join(name))
            .map_err(|e| io::Error::other(format!("ZSH_FORKS/{name}: {e}")))?;
    }
    let target = root.join("target");
    let binary = if let Some(exe) = env::var_os("ZETA_KEYBENCH_BIN") {
        std::path::absolute(exe)?
    } else {
        let ok = Command::new(env!("CARGO"))
            .current_dir(root)
            .args([
                "build",
                "--locked",
                "--release",
                "-p",
                "zeta",
                "--target-dir",
            ])
            .arg(&target)
            .status()?;
        if !ok.success() {
            return Err(io::Error::other("release build failed"));
        }
        target
            .join("release")
            .join(format!("zeta{}", env::consts::EXE_SUFFIX))
    };
    let zsh = env::var_os("ZETA_KEYBENCH_ZSH").or_else(|| {
        cfg!(unix).then(|| env::var_os("ZETA_ORACLE_ZSH").unwrap_or_else(|| "zsh".into()))
    });
    let cache = tempfile::tempdir()?;
    run_trials(
        binary.as_os_str(),
        zsh.as_deref(),
        |shell, powerline, child_clock, trial| {
            measure(
                shell,
                &reference,
                &forks,
                cache.path(),
                powerline,
                child_clock,
                trial,
            )
        },
    )
}

fn run_trials(
    binary: &OsStr,
    zsh: Option<&OsStr>,
    measure: impl Fn(&OsStr, bool, bool, Trial) -> io::Result<Sample>,
) -> io::Result<bool> {
    let mut pass = true;
    for powerline in [false, true] {
        let mut worst = vec![Duration::ZERO; KEYS.len()];
        let mut slowest_start = Duration::ZERO;
        for (index, trial) in trials().enumerate() {
            let run = index + 1;
            println!("gap={} ms long_path={}", trial.gap_ms, trial.long_path);
            let sample = measure(binary, powerline, cfg!(windows), trial)?;
            if trial.overlap {
                println!("Standby preparation overlap trial");
            }
            println!(
                "Powerline={powerline} run={run} start={:.3} ms",
                sample.start.as_secs_f64() * 1000.
            );
            println!(
                "  reader (ms): {}",
                sample
                    .keys
                    .iter()
                    .map(|t| if *t == Duration::MAX {
                        "missing".into()
                    } else {
                        format!("{:.3}", t.as_secs_f64() * 1000.)
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            if let Some(times) = &sample.child {
                println!(
                    "  child (ms): {}",
                    times
                        .iter()
                        .map(|t| format!("{:.3}", t.as_secs_f64() * 1000.))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
            slowest_start = slowest_start.max(sample.start);
            let mut primary = [Duration::ZERO; KEYS.len()];
            sample.accumulate(&mut primary)?;
            for (w, &t) in worst.iter_mut().zip(&primary) {
                *w = (*w).max(t);
            }
            if primary
                .iter()
                .enumerate()
                .any(|(i, &t)| t > key_limit(i, powerline))
            {
                // Repeat the same configuration in a fresh shell. A scheduler
                // outlier in one window should not fail an unchanged binary.
                let mut repeat = [Duration::ZERO; KEYS.len()];
                measure(binary, powerline, cfg!(windows), trial)?.accumulate(&mut repeat)?;
                for (i, (&first, &second)) in primary.iter().zip(&repeat).enumerate() {
                    let limit = key_limit(i, powerline);
                    if first > limit {
                        let confirmed = second > limit;
                        println!(
                            "  recheck key {}: {:.3} / {:.3} ms, limit {:.3} ms, confirmed={confirmed}",
                            i + 1,
                            first.as_secs_f64() * 1000.,
                            second.as_secs_f64() * 1000.,
                            limit.as_secs_f64() * 1000.
                        );
                        pass &= !confirmed;
                    }
                }
            }
        }
        for (i, (&key, t)) in KEYS.iter().zip(&worst).enumerate() {
            let limit = key_limit(i, powerline);
            println!(
                "{:2} {:?} {:.3} ms (D44 {}, gate {:.3} ms)",
                i + 1,
                char::from(key),
                t.as_secs_f64() * 1000.,
                if *t <= LIMIT { "met" } else { "open" },
                limit.as_secs_f64() * 1000.
            );
        }
        if let Some(zsh) = zsh {
            let mut native = Duration::ZERO;
            for _ in 0..3 {
                native =
                    native.max(measure(zsh, powerline, false, trials().next().unwrap())?.start);
            }
            println!("worst startup: zeta {slowest_start:?}, zsh {native:?}");
            pass &= slowest_start <= native;
        } else {
            eprintln!("startup comparison unavailable: set ZETA_KEYBENCH_ZSH to a native zsh");
        }
    }
    Ok(pass)
}

#[cfg(test)]
#[test]
fn full_benchmark_queue_drains_without_printing_the_transcript() {
    let (tx, rx) = mpsc::sync_channel(1);
    let start = Instant::now();
    let mut stream = &b"private-marker".repeat(4096)[..];
    forward(&mut stream, tx);
    assert!(stream.is_empty());
    let mut input = tempfile::tempfile().unwrap();
    assert_eq!(
        settled(&rx, &mut input, start, true)
            .unwrap_err()
            .to_string(),
        "missing or unsettled terminal output"
    );
    let (tx, rx) = mpsc::channel();
    for bytes in [b"abort comp".as_slice(), b"init"] {
        tx.send((Instant::now(), bytes.to_vec())).unwrap();
    }
    assert!(
        settled(&rx, &mut input, start, true)
            .unwrap_err()
            .to_string()
            .starts_with("compinit rejected")
    );
}

#[cfg(test)]
#[test]
fn settling_uses_the_last_output_timestamp_and_excludes_quiet_time() {
    let start = Instant::now() - Duration::from_secs(1);
    let (tx, rx) = mpsc::channel();
    let mut input = tempfile::tempfile().unwrap();
    for latency in [LIMIT, LIMIT + Duration::from_micros(1)] {
        tx.send((start + Duration::from_micros(50), vec![b'e']))
            .unwrap();
        tx.send((start + latency, vec![b'c'])).unwrap();
        assert_eq!(settled(&rx, &mut input, start, false).unwrap(), latency);
    }
}

#[test]
fn child_gate_uses_last_write_in_each_key_window() {
    let bytes = [2u64, 101, 150, 222, 300].map(u64::to_le_bytes).concat();
    assert_eq!(
        child_latencies(&bytes, &[(100, 190), (200, 250)]).unwrap(),
        [Duration::from_nanos(50), Duration::from_nanos(22)]
    );
    assert!(child_latencies(&bytes, &[(250, 280)]).is_err());
    assert!(child_latencies(&bytes[1..], &[]).is_err());
}

#[test]
fn gate_uses_the_platform_clock_and_keeps_the_worst_sample() {
    let sample = Sample {
        start: Duration::ZERO,
        keys: vec![LIMIT * 4, LIMIT * 5],
        child: Some(vec![LIMIT, LIMIT * 2]),
    };
    let mut worst = [LIMIT * 3, Duration::ZERO];
    sample.accumulate(&mut worst).unwrap();
    if cfg!(windows) {
        assert_eq!(worst, [LIMIT * 3, LIMIT * 2]);
        assert!(
            Sample {
                child: None,
                ..sample
            }
            .accumulate(&mut worst)
            .is_err()
        );
    } else {
        assert_eq!(worst, [LIMIT * 4, LIMIT * 5]);
    }
}

#[test]
fn gate_exercises_fast_keys_and_long_path() {
    let cases: Vec<_> = trials().map(|t| (t.gap_ms, t.long_path)).collect();
    for expected in [(20, false), (50, false), (150, false), (20, true)] {
        assert!(cases.contains(&expected));
    }
}

#[test]
fn long_path_trial_searches_real_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let path = bench_path(tmp.path(), true).unwrap();
    let dirs: Vec<_> = env::split_paths(&path).take(64).collect();
    #[cfg(windows)]
    {
        for (i, dir) in env::split_paths(&path).skip(64).take(2).enumerate() {
            assert_eq!(dir, PathBuf::from(format!("crowded-{i}")));
            let dir = tmp.path().join(dir);
            assert_eq!(dir.read_dir().unwrap().count(), 512);
            assert!(dir.join("ec.fixture-1").is_file());
        }
        assert_eq!(
            env::split_paths(&path).nth(65).unwrap(),
            PathBuf::from("crowded-1")
        );
    }
    assert_eq!(dirs.len(), 64);
    for (i, dir) in dirs.iter().enumerate() {
        assert_eq!(dir, &tmp.path().join(format!("bin-{i}")));
        assert!(dir.is_dir());
    }
}

#[test]
fn fast_gate_keeps_late_output_and_exposes_a_missing_key_window() {
    let start = Instant::now() - Duration::from_secs(1);
    let sends = [
        start,
        start + Duration::from_millis(20),
        start + Duration::from_millis(40),
    ];
    let (tx, rx) = mpsc::channel();
    for millis in [1, 41, 55] {
        tx.send((start + Duration::from_millis(millis), vec![b'x']))
            .unwrap();
    }
    assert_eq!(
        fast_reader_times(&rx, &sends).unwrap(),
        [
            Duration::from_millis(1),
            Duration::MAX,
            Duration::from_millis(15)
        ]
    );
}

#[test]
fn fast_trial_needs_a_new_suggestion_for_each_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    seed_history(tmp.path(), true).unwrap();
    let history = fs::read_to_string(tmp.path().join(".zsh_history")).unwrap();
    for line in history.lines() {
        assert!(
            !line
                .split_once(';')
                .unwrap()
                .1
                .as_bytes()
                .starts_with(&KEYS[..1])
        );
    }
    let all = (1..=KEYS.len())
        .map(|n| [format!("{}:", 41 + n).as_bytes(), &KEYS[..n]].concat())
        .collect::<Vec<_>>()
        .join(&b'\n');
    verify_requests(&all).unwrap();
    assert!(verify_requests(&[b"42:e\n42:ec".as_slice(), &all[10..]].concat()).is_err());
    assert!(verify_requests(b"42:e\n").is_err());
    for prefix in [b"0:".as_slice(), b":", b"bad:"] {
        let invalid = [prefix, &all[3..]].concat();
        assert!(verify_requests(&invalid).is_err());
    }
}

#[test]
fn gate_preserves_met_targets_and_bounds_slower_prefixes() {
    assert_eq!(key_limit(4, false), LIMIT);
    #[cfg(windows)]
    {
        assert_eq!(key_limit(0, false), Duration::from_micros(7568) * 5 / 4);
        assert_eq!(key_limit(2, true), Duration::from_micros(6926) * 5 / 4);
        assert_eq!(key_limit(13, false), LIMIT);
    }
    #[cfg(target_os = "linux")]
    assert_eq!(key_limit(0, true), Duration::from_micros(5875));
}

#[test]
fn measured_trials_wire_history_requests_and_live_path_together() {
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keybench");
    for trial in trials() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let path = trial.prepare(home, &reference).unwrap();
        let rc = fs::read_to_string(home.join(".zshrc")).unwrap();
        assert_eq!(
            rc.contains("functions -c _zsh_autosuggest_async_request"),
            trial.gap_ms < 150
        );
        let hist = fs::read_to_string(home.join(".zsh_history")).unwrap();
        assert_eq!(hist.contains(";print history-line-400"), trial.gap_ms < 150);
        assert_eq!(trial.check_requests(home).is_err(), trial.gap_ms < 150);
        #[cfg(windows)]
        assert_eq!(
            env::split_paths(&path).any(|p| p == Path::new("crowded-1") && home.join(p).is_dir()),
            trial.long_path
        );
        #[cfg(not(windows))]
        let _ = path;
    }
}

#[test]
fn trial_exit_accepts_the_baseline_and_rejects_a_single_key_regression() {
    for (index, over) in [(0, false), (0, true), (4, true)] {
        let outcome = run_trials(OsStr::new("zeta"), None, |_, powerline, _, _| {
            let mut times = vec![LIMIT; KEYS.len()];
            times[index] = key_limit(index, powerline) + Duration::from_nanos(u64::from(over));
            Ok(Sample {
                start: Duration::ZERO,
                keys: times.clone(),
                child: Some(times),
            })
        })
        .unwrap();
        assert_eq!(outcome, !over);
    }
}

#[test]
fn an_isolated_key_spike_is_remeasured_in_the_same_trial() {
    let calls = std::cell::Cell::new(0);
    let pass = run_trials(OsStr::new("zeta"), None, |_, powerline, _, trial| {
        let mut times = vec![Duration::ZERO; KEYS.len()];
        if powerline && trial.long_path {
            let n = calls.get();
            calls.set(n + 1);
            if n == 0 {
                times[4] = LIMIT * 2;
            }
        }
        Ok(Sample {
            start: Duration::ZERO,
            keys: times.clone(),
            child: Some(times),
        })
    })
    .unwrap();
    assert!(pass);
    assert_eq!(calls.get(), 2);
}

#[test]
fn missing_windows_cannot_pass_on_a_retry() {
    for times in [vec![Duration::MAX], vec![]] {
        let sample = Sample {
            start: Duration::ZERO,
            keys: times.clone(),
            child: Some(times),
        };
        assert!(sample.accumulate(&mut [Duration::ZERO]).is_err());
    }
}
