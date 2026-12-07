// TIMEFMT follows Src/jobs.c. Copyright (c) 1992-1997 Paul Falstad.
// See LICENSE.md.
use super::*;
use std::{fmt::Write as _, time::Instant};
fn format_time(format: &str, label: &str, elapsed: f64, user: f64, system: f64) -> String {
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(mut key) = chars.next() else {
            out.push('%');
            break;
        };
        let modifier = if "*mun".contains(key) && chars.peek().is_some_and(|&c| "UES".contains(c)) {
            let m = key;
            key = chars.next().unwrap();
            Some(m)
        } else {
            None
        };
        match key {
            '%' => out.push('%'),
            'J' => out.push_str(label),
            'P' => {
                let _ = write!(
                    out,
                    "{}%",
                    if elapsed > 0. {
                        ((user + system) * 100. / elapsed) as u64
                    } else {
                        0
                    }
                );
            }
            'U' | 'E' | 'S' => {
                let v = match key {
                    'U' => user,
                    'S' => system,
                    _ => elapsed,
                };
                match modifier {
                    Some('m') => {
                        let _ = write!(out, "{:.0}ms", v * 1e3);
                    }
                    Some('u') => {
                        let _ = write!(out, "{:.0}us", v * 1e6);
                    }
                    Some('n') => {
                        let _ = write!(out, "{:.0}ns", v * 1e9);
                    }
                    Some('*') => {
                        let sec = v as u64;
                        if sec >= 3600 {
                            let _ =
                                write!(out, "{}:{:02}:{:06.3}", sec / 3600, sec / 60 % 60, v % 60.);
                        } else if sec >= 60 {
                            let _ = write!(out, "{}:{:06.3}", sec / 60, v % 60.);
                        } else {
                            let _ = write!(out, "{v:.3}");
                        }
                    }
                    _ => {
                        let _ = write!(out, "{v:.2}s");
                    }
                }
            }
            c => {
                out.push('%');
                out.push(c);
            }
        }
    }
    out
}
impl<'a> Shell<'a> {
    pub(super) fn timed(
        &mut self,
        pipeline: Option<&'a Pipeline<'a>>,
        fds: &Descriptors,
    ) -> Result<i32> {
        let start = Instant::now();
        let initial = if pipeline.is_some() {
            platform::cpu_times()?
        } else {
            [0.; 4]
        };
        if let Some(p) = pipeline {
            self.eval_pipeline(p, fds);
        }
        let status = pipeline.map_or(0, |_| self.last);
        let end = platform::cpu_times()?;
        let cpu: Vec<_> = end
            .iter()
            .zip(initial)
            .map(|(b, a)| (b - a).max(0.))
            .collect();
        let elapsed = start.elapsed().as_secs_f64();
        let fmt = self
            .get("TIMEFMT")
            .map(Data::scalar)
            .unwrap_or_else(|| b"%J  %U user %S system %P cpu %*E total".to_vec());
        let print = |label: &str, user: f64, system: f64| {
            writeln!(
                platform::file(fds, 2)?,
                "{}",
                format_time(&String::from_utf8_lossy(&fmt), label, elapsed, user, system)
            )
        };
        let shell_only = pipeline.is_none_or(|p| {
            let [cmd] = p.commands.as_slice() else {
                return false;
            };
            match &cmd.form {
                Form::Subshell(_) => false,
                Form::Simple(parts) => parts
                    .iter()
                    .find_map(|part| match part {
                        Part::Word(name) => Some(*name),
                        _ => None,
                    })
                    .is_none_or(|name| {
                        builtins::BUILTINS.contains(&name)
                            || self.functions.contains_key(name.as_bytes())
                    }),
                _ => true,
            }
        });
        if shell_only {
            print("shell", cpu[0], cpu[1])?;
            print("children", cpu[2], cpu[3])?;
        } else {
            print(pipeline.unwrap().source, cpu[0] + cpu[2], cpu[1] + cpu[3])?;
        }
        Ok(status)
    }
}
#[cfg(test)]
#[test]
fn timefmt_units_share_one_measurement() {
    assert_eq!(
        format_time("%J %U %*S %mE %uE %nE %P %% %m%mm", "job", 2., 0.5, 0.25),
        "job 0.50s 0.250 2000ms 2000000us 2000000000ns 37% % %m%mm"
    );
}
