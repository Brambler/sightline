//! Makes the key for the published list of add-ons, and signs the list
//! (`docs/addon-list.md`). Start it through `tools/addon-list/sign.ps1`, which
//! asks for the passphrase without showing it.

use std::io::BufRead;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use sightline_addons::manifest::OFFERED;
use sightline_addons::sign::{Scratch, Signer, make_key, public_key, sign_list};

const USAGE: &str = "\
sign-addon-list new-key <new key file>
    Make a key. The passphrase comes on two lines of the standard input.
sign-addon-list public <key file>
    Show the half of the key that goes into Sightline.
sign-addon-list sign <key file> <list.json> <packages> <signed before | first> <new file>
    Check a list and sign it. The passphrase comes on the standard input.";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn line() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().lock().read_line(&mut s)?;
    let s = s
        .trim_end_matches(['\r', '\n'])
        .trim_start_matches('\u{feff}');
    ensure!(!s.is_empty(), "no passphrase on the standard input");
    Ok(s.to_owned())
}

/// As it is written in `sightline-app`'s `addons.rs`.
fn show(public: &[u8; 32]) {
    let hex: String = public.iter().map(|b| format!("{b:02x}")).collect();
    println!("The public half, which goes into Sightline:\n{hex}");
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        ["new-key", file] => {
            let (one, two) = (line()?, line()?);
            ensure!(one == two, "The two passphrases aren't the same.");
            show(&make_key(Path::new(file), &one)?);
        }
        ["public", file] => show(&public_key(Path::new(file))?),
        ["sign", key, list, packages, before, out] => {
            ensure!(!Path::new(out).exists(), "{out} is already there");
            let key = Signer::open(Path::new(key), &line()?)?;
            let scratch = Scratch::new()?;
            let said = sign_list(
                &key,
                Path::new(list),
                (*before != "first").then(|| Path::new(before)),
                Path::new(packages),
                scratch.dir(),
                &OFFERED,
                Path::new(out),
            )
            .context("Nothing was signed")?;
            said.iter().for_each(|l| println!("{l}"));
            println!("Signed: {out}");
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
