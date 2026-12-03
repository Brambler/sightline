//! Lists demos under folders with their map and patch against the installed
//! game's, read-only and without file names (they can name players). Dev
//! only.
//!
//! ```text
//! cargo run -p sightline-app --example demo_patches -- <dir>... [--first-current | --pick <n>]
//! ```
//!
//! Searches each folder and its subfolders for `.dem` files. With
//! `--first-current` it prints only the path of the largest demo from the
//! installed patch, with `--pick <n>` only the path of row `n` (for a script
//! to pass on, not for a person to read).

use std::path::{Path, PathBuf};

use anyhow::Result;
use sightline_demo::read_header;
use sightline_hlae::launch::InstallPaths;
use sightline_hlae::patch::installed_game_patch;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.iter().any(|a| a == "--first-current");
    let game = installed_game_patch(&InstallPaths::default())?;
    let mut demos = Vec::new();
    let dirs = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && (*i == 0 || args[i - 1] != "--pick"));
    for (_, dir) in dirs {
        walk(Path::new(dir), 0, &mut demos);
    }
    let mut rows = Vec::new();
    for p in demos {
        let size = std::fs::metadata(&p).map_or(0, |m| m.len());
        let (map, patch) = match read_header(&p) {
            Ok(h) => (h.map_name, h.patch_version),
            Err(_) => ("(unreadable)".into(), None),
        };
        rows.push((p, size, map, patch));
    }
    let pick = args
        .iter()
        .position(|a| a == "--pick")
        .and_then(|i| args.get(i + 1))
        .and_then(|n| n.parse::<usize>().ok());
    if let Some(i) = pick {
        if let Some((p, ..)) = rows.get(i) {
            print!("{}", p.display());
        }
        return Ok(());
    }
    if first {
        if let Some((p, ..)) = rows
            .iter()
            .filter(|r| r.3 == Some(game.number))
            .max_by_key(|r| r.1)
        {
            print!("{}", p.display());
        }
        return Ok(());
    }
    println!("game patch {}", game.number);
    for (i, (_, size, map, patch)) in rows.iter().enumerate() {
        let tag = if *patch == Some(game.number) {
            "current"
        } else {
            ""
        };
        println!(
            "{i:3} {:8.1} MB  {map:20} patch {:>6} {tag}",
            *size as f64 / 1e6,
            patch.map_or("-".into(), |p| p.to_string())
        );
    }
    Ok(())
}

fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() && !ft.is_symlink() {
            walk(&p, depth + 1, out);
        } else if ft.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dem")) {
            out.push(p);
        }
    }
}
