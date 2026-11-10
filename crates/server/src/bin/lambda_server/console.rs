//! Reads administrative commands from stdin.

use lambda_core::BlockPos;
use lambda_server::{Command, ServerHandle};
use std::io::BufRead;

const HELP: &str = "commands: status | save | stop | get <x> <y> <z> | set <x> <y> <z> <block>";

pub fn spawn(handle: ServerHandle) {
    std::thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                match parse(&line) {
                    Ok(Some(command)) => handle.send(command),
                    Ok(None) => {}
                    Err(e) => println!("{e}\n{HELP}"),
                }
            }
        })
        .expect("spawn console thread");
}

fn parse(line: &str) -> Result<Option<Command>, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let pos = |args: &[&str]| -> Result<BlockPos, String> {
        let [x, y, z] = args else { return Err("expected <x> <y> <z>".into()) };
        let n = |s: &str| s.parse::<i32>().map_err(|e| format!("`{s}`: {e}"));
        Ok(BlockPos::new(n(x)?, n(y)?, n(z)?))
    };
    Ok(Some(match words.as_slice() {
        [] => return Ok(None),
        ["help"] => {
            println!("{HELP}");
            return Ok(None);
        }
        ["status"] => Command::Status,
        ["save"] => Command::Save,
        ["stop"] => Command::Stop,
        ["get", rest @ ..] => Command::GetBlock(pos(rest)?),
        ["set", rest @ .., block] if rest.len() == 3 => Command::SetBlock(pos(rest)?, (*block).to_owned()),
        _ => return Err(format!("unknown command `{line}`")),
    }))
}
