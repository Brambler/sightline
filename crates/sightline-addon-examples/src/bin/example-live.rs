//! A live-channel add-on: prints what the running Sightline has open.
//! Written from docs/addons.md.
//!
//! Its setup shows how an add-on puts itself into another app: here that is
//! a pretend one, a file `example-app.json` in its own data folder.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["setup", what @ ("list" | "undo")] => setup(what),
        ["setup", "do", "app"] => setup("do"),
        ["setup", "do", "name"] => setup("name"),
        ["status"] => match status() {
            Ok(s) => {
                println!("{s}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        _ => ExitCode::from(2),
    }
}

fn setup(what: &str) -> ExitCode {
    let (Some(data), Ok(me)) = (
        std::env::var_os("SIGHTLINE_ADDON_DATA"),
        std::env::current_exe(),
    ) else {
        return ExitCode::from(2);
    };
    let data = PathBuf::from(data);
    let (file, name) = (data.join("example-app.json"), data.join("name.txt"));
    let mut error = None;
    match what {
        "do" => drop(fs::write(
            &file,
            json!({"command": me, "args": ["status"]}).to_string(),
        )),
        // What the player typed comes as one line on standard input. A
        // Sightline that doesn't know `ask` sends nothing.
        "name" => {
            let mut line = String::new();
            let read = std::io::stdin().take(1024).read_to_string(&mut line);
            match line.trim() {
                "" => error = Some("Type a name first."),
                _ if read.is_err() => error = Some("That name can't be read."),
                typed => drop(fs::write(&name, typed)),
            }
        }
        "undo" => {
            let _ = fs::remove_file(&file);
            let _ = fs::remove_file(&name);
        }
        _ => {}
    }
    let there = file.is_file();
    let (row, registered) = if there {
        (
            json!({"id": "app", "label": "Example app", "state": "ok", "detail": "Knows about Sightline"}),
            json!([{"app": "Example app", "what": "an entry for example-live.exe"}]),
        )
    } else {
        (
            json!({"id": "app", "label": "Example app", "state": "todo", "detail": "Not connected", "action": "Connect"}),
            json!([]),
        )
    };
    let called = match fs::read_to_string(&name) {
        Ok(n) => {
            json!({"id": "name", "label": "Its name there", "state": "ok", "detail": n, "blocks": false,
                        "action": "Change", "ask": "Another name"})
        }
        Err(_) => json!({"id": "name", "label": "Its name there", "state": "todo", "blocks": false,
                         "action": "Save", "ask": "A name"}),
    };
    let mut answer =
        json!({"format": "sightline-setup", "rows": [row, called], "registered": registered});
    // Something else is where the entry should be, so nobody can tell what is
    // there. Sightline then keeps the list it has.
    if file.is_dir() {
        answer.as_object_mut().unwrap().remove("registered");
    }
    if let Some(error) = error {
        answer["error"] = json!(error);
    }
    if what == "undo" && there {
        answer["error"] = json!("Not everything was taken out. Close Example app and try again.");
    }
    println!("{answer}");
    ExitCode::SUCCESS
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Ask every Sightline that says it is there until one answers.
fn status() -> Result<Value, String> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA isn't set")?;
    let dir = PathBuf::from(base).join("Sightline").join("remote");
    let files =
        fs::read_dir(dir).map_err(|_| "Sightline isn't running, or no add-on may connect.")?;
    let mut why = "Sightline isn't running, or no add-on may connect.".to_owned();
    for f in files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
    {
        match ask(&f.path()) {
            Ok(s) => return Ok(s),
            Err(e) => why = e,
        }
    }
    Err(why)
}

/// What a refusal means, in this program's own words.
fn refused(code: &str) -> String {
    match code {
        "restart_needed" => "This add-on was updated. Restart the app that uses it.",
        "old_copy_runs" => {
            "An older copy of this add-on is still running. Close every app that uses it, then \
             open this one again."
        }
        "changed" => {
            "This add-on's program was changed. Choose Repair in Sightline, under Settings > \
             Add-ons."
        }
        "not_installed" => {
            "Sightline doesn't know this copy. Install it or switch it on under Settings > Add-ons."
        }
        "not_checked" => "Sightline couldn't check this add-on. Try again.",
        _ => "Sightline refused.",
    }
    .into()
}

fn ask(file: &std::path::Path) -> Result<Value, String> {
    let text = |e: std::io::Error| e.to_string();
    let found: Value =
        serde_json::from_slice(&fs::read(file).map_err(text)?).map_err(|e| e.to_string())?;
    let (port, token) = (found["port"].as_u64(), found["token"].as_str());
    let (Some(port), Some(token)) = (port.and_then(|p| u16::try_from(p).ok()), token) else {
        return Err("Sightline's file isn't one this program knows.".into());
    };
    let stream = TcpStream::connect(("127.0.0.1", port)).map_err(text)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(text)?;
    let mut lines = BufReader::new(stream);
    let mut call = |id: u64, req: Value| -> Result<Value, String> {
        let line = json!({"id": id, "req": req}).to_string() + "\n";
        lines.get_mut().write_all(line.as_bytes()).map_err(text)?;
        let mut answer = String::new();
        (&mut lines)
            .take(1024 * 1024)
            .read_line(&mut answer)
            .map_err(text)?;
        let v: Value = serde_json::from_str(&answer).map_err(|_| "Sightline didn't answer.")?;
        if v["id"] != id {
            return Err("Sightline answered something else.".into());
        }
        match v["result"].get("ok") {
            Some(ok) => Ok(ok.clone()),
            // Nobody has proved to be Sightline yet, so its words aren't shown.
            None => Err(refused(v["result"]["err"]["code"].as_str().unwrap_or(""))),
        }
    };
    // Both ends show that they know the token without sending it.
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let mut random = [0; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| "no random numbers")?;
    let nonce = hex(&random);
    let proof = hex(hmac::sign(&key, format!("sightline client {nonce}").as_bytes()).as_ref());
    let hello = call(
        1,
        json!({"cmd": "hello", "nonce": nonce, "proof": proof, "protocol": 2}),
    )?;
    let theirs = hex(hmac::sign(&key, format!("sightline server {nonce}").as_bytes()).as_ref());
    if hello["proof"] != theirs {
        return Err("That program isn't Sightline.".into());
    }
    call(2, json!({"cmd": "status"}))
}
