//! Reads administrative commands from stdin.

use crossbeam_channel::{Receiver, unbounded};
use lambda_engine::Command;
use lambda_world::BlockPos;
use std::io::BufRead;

const HELP: &str = "commands: status | save | stop | get <x> <y> <z> | set <x> <y> <z> <block> | give <item> [count]";

/// A command typed at the console.
pub enum ConsoleCommand {
    Stop,
    Engine(Command),
}

/// Starts reading commands; they arrive on the returned channel.
pub fn spawn() -> Receiver<ConsoleCommand> {
    let (tx, rx) = unbounded();
    std::thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                match parse(&line) {
                    Ok(Some(command)) => {
                        if tx.send(command).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => log::warn!("{e}\n{HELP}"),
                }
            }
        })
        .expect("spawn console thread");
    rx
}

fn parse(line: &str) -> Result<Option<ConsoleCommand>, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let pos = |args: &[&str]| -> Result<BlockPos, String> {
        let [x, y, z] = args else { return Err("expected <x> <y> <z>".into()) };
        let n = |s: &str| s.parse::<i32>().map_err(|e| format!("`{s}`: {e}"));
        Ok(BlockPos::new(n(x)?, n(y)?, n(z)?))
    };
    Ok(Some(ConsoleCommand::Engine(match words.as_slice() {
        [] => return Ok(None),
        ["help"] => {
            log::info!("{HELP}");
            return Ok(None);
        }
        ["status"] => Command::Status,
        ["save"] => Command::Save,
        ["stop"] => return Ok(Some(ConsoleCommand::Stop)),
        ["get", rest @ ..] => Command::GetBlock(pos(rest)?),
        ["set", rest @ .., block] if rest.len() == 3 => Command::SetBlock(pos(rest)?, (*block).to_owned()),
        ["give", item] => Command::Give { item: (*item).to_owned(), count: 1 },
        ["give", item, count] => {
            let count = count.parse().map_err(|e| format!("`{count}`: {e}"))?;
            Command::Give { item: (*item).to_owned(), count }
        }
        _ => return Err(format!("unknown command `{line}`")),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_console_commands_and_rejects_bad_input() {
        assert!(matches!(parse(""), Ok(None)));
        assert!(matches!(parse("   "), Ok(None)));
        assert!(matches!(parse("stop"), Ok(Some(ConsoleCommand::Stop))));
        assert!(matches!(parse("status"), Ok(Some(ConsoleCommand::Engine(Command::Status)))));
        assert!(matches!(parse("save"), Ok(Some(ConsoleCommand::Engine(Command::Save)))));
        assert!(matches!(
            parse("get 1 -2 3"),
            Ok(Some(ConsoleCommand::Engine(Command::GetBlock(p)))) if p == BlockPos::new(1, -2, 3)
        ));
        assert!(matches!(
            parse("set 1 2 3 granite"),
            Ok(Some(ConsoleCommand::Engine(Command::SetBlock(p, b)))) if p == BlockPos::new(1, 2, 3) && b == "granite"
        ));
        assert!(matches!(
            parse("give dirt"),
            Ok(Some(ConsoleCommand::Engine(Command::Give { item, count: 1 }))) if item == "dirt"
        ));
        assert!(matches!(
            parse("give dirt 64"),
            Ok(Some(ConsoleCommand::Engine(Command::Give { item, count: 64 }))) if item == "dirt"
        ));
        assert!(parse("get 1 2").is_err());
        assert!(parse("give dirt -5").is_err());
        assert!(parse("nonsense").is_err());
    }
}
