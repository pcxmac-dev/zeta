//! Minimal external fixture for upstream chunks on machines without Unix
//! utilities. Installed in a temporary directory by exec-corpus.
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
};

fn main() -> io::Result<()> {
    let mut args = env::args();
    let exe = args.next().unwrap();
    let args: Vec<_> = args.collect();
    match Path::new(&exe).file_stem().and_then(|s| s.to_str()) {
        Some("mkdir") => {
            for name in args {
                fs::create_dir(name)?;
            }
        }
        Some("rm") if args.first().is_some_and(|s| s == "-rf") => {
            for name in &args[1..] {
                fs::remove_dir_all(name)?;
            }
        }
        Some("touch") => {
            for file in args {
                fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(file)?;
            }
        }
        Some("cat") => {
            let mut out = io::stdout().lock();
            if args.is_empty() {
                io::copy(&mut io::stdin().lock(), &mut out)?;
            }
            for f in args {
                io::copy(&mut fs::File::open(f)?, &mut out)?;
            }
        }
        Some("rm") if args.first().is_some_and(|s| s == "-f") => {
            for name in &args[1..] {
                if let Err(e) = fs::remove_file(name)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e);
                }
            }
        }
        Some("rm") => {
            for name in args {
                fs::remove_file(name)?;
            }
        }
        // X03 needs a BRE made of two literal strings separated by .* .
        Some("grep") if args.len() == 1 => {
            let (prefix, suffix) = args[0]
                .split_once(".*")
                .ok_or_else(|| io::Error::other("expected two literals separated by .*"))?;
            let prefix = prefix.replace(r"\\", r"\");
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            let mut out = io::stdout().lock();
            let mut found = false;
            for line in input.split_inclusive('\n') {
                if line
                    .split_once(&prefix)
                    .is_some_and(|(_, rest)| rest.contains(suffix))
                {
                    out.write_all(line.as_bytes())?;
                    found = true;
                }
            }
            if !found {
                std::process::exit(1);
            }
        }
        Some("sed") if args.len() == 1 => {
            let fields: Vec<_> = args[0].split('/').collect();
            let ["s", from, to, flags] = fields[..] else {
                return Err(io::Error::other("expected a literal substitution"));
            };
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            let mut out = io::stdout().lock();
            for line in input.split_inclusive('\n') {
                let line = match flags {
                    "g" => line.replace(from, to),
                    "" => line.replacen(from, to, 1),
                    _ => return Err(io::Error::other("unknown substitution flag")),
                };
                out.write_all(line.as_bytes())?;
            }
        }
        // Portable counterpart of the small executable made by A05's %prep.
        Some("tstcmd") => io::stdout().write_all(b"This is top\n")?,
        _ => return Err(io::Error::other("unknown fixture invocation")),
    }
    Ok(())
}
