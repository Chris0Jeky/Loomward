//! `worktrees report REPO...` and `worktrees recheck WORKTREE` (LW-160, docs/56): read-only retirement
//! evidence for linked Git worktrees. Loomward removes nothing; a candidate names the owner's plain
//! `git worktree remove`, to run only after a fresh `recheck`.
use loomward_worktrees::{recheck, render_text, report, Options, Verdict, MAX_JOBS};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) const USAGE: &str = "worktrees report REPO... [--idle-days N] [--max-seconds N] [--brief] [--jobs N] [--text] | worktrees recheck WORKTREE [--idle-days N]";

struct Asked {
    options: Options,
    text: bool,
    /// An option was given that `recheck` does not take.
    report_only: bool,
    paths: Vec<PathBuf>,
}

/// What follows `report` or `recheck`.
fn read(args: &[String]) -> Result<Asked, String> {
    let mut options = Options::default();
    let mut text = false;
    let mut report_only = false;
    let mut paths = Vec::new();
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--idle-days" => {
                let v = rest.next().ok_or(USAGE)?;
                options.idle_days = v
                    .parse::<f64>()
                    .ok()
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .ok_or("--idle-days needs a number of days, zero or more")?;
            }
            "--text" => text = true,
            "--max-seconds" => {
                let v = rest.next().ok_or(USAGE)?;
                let seconds = v
                    .parse()
                    .ok()
                    .filter(|n| (1..=super::MAX_SCAN_SECONDS).contains(n))
                    .ok_or("--max-seconds must be a whole number from 1 to 86400")?;
                options.deadline = Some(Instant::now() + Duration::from_secs(seconds));
                report_only = true;
            }
            "--brief" => {
                options.brief = true;
                report_only = true;
            }
            "--jobs" => {
                let v = rest.next().ok_or(USAGE)?;
                options.jobs = v
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_JOBS).contains(n))
                    .ok_or(format!(
                        "--jobs must be a whole number from 1 to {MAX_JOBS}"
                    ))?;
                report_only = true;
            }
            flag if flag.starts_with("--") => {
                return Err(format!("unknown option {flag}; {USAGE}"))
            }
            path => paths.push(PathBuf::from(path)),
        }
    }
    Ok(Asked {
        options,
        text,
        report_only,
        paths,
    })
}

/// Rendered output and exit status: `report` exits 0; `recheck` exits 0 only for a retire candidate, else 1.
pub(super) fn run(args: &[String]) -> Result<(String, u8), String> {
    let Asked {
        options,
        text,
        report_only,
        paths,
    } = read(args)?;
    match args.first().map(String::as_str) {
        Some("report") if !paths.is_empty() => {
            let r = report(&paths, options);
            let out = if text {
                render_text(&r)
            } else {
                serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?
            };
            Ok((out, 0))
        }
        Some("recheck") if paths.len() == 1 && !text && !report_only => {
            let w = recheck(&paths[0], options)?;
            let status = u8::from(w.verdict != Verdict::RetireCandidate);
            Ok((
                serde_json::to_string_pretty(&w).map_err(|e| e.to_string())?,
                status,
            ))
        }
        _ => Err(format!("usage: {USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_option_of_a_report_reaches_it() {
        let read = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            super::read(&args).unwrap()
        };
        let plain = read(&["report", "repo"]);
        assert!(plain.options.deadline.is_none() && !plain.options.brief && !plain.report_only);
        assert_eq!(plain.options.jobs, 1);
        let asked = read(&[
            "report",
            "repo",
            "--max-seconds",
            "600",
            "--brief",
            "--jobs",
            "4",
        ]);
        let left = asked.options.deadline.unwrap() - Instant::now();
        assert!((500..=600).contains(&left.as_secs()), "{left:?}");
        assert!(asked.options.brief && asked.report_only);
        assert_eq!(asked.options.jobs, 4);
        assert_eq!(asked.paths, [PathBuf::from("repo")]);
    }
}
