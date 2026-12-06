//! Standalone fake worker, compiled without any dependencies or USB access.
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    thread,
    time::Duration,
};

fn field(input: &str, key: &str) -> String {
    let key = format!("\"{key}\":");
    let value = input.split_once(&key).unwrap().1.trim_start();
    assert!(value.starts_with('"'));
    let mut chars = value[1..].chars();
    let mut result = String::new();
    while let Some(character) = chars.next() {
        match character {
            '"' => return result,
            '\\' => match chars.next().unwrap() {
                '"' => result.push('"'),
                '\\' => result.push('\\'),
                '/' => result.push('/'),
                'n' => result.push('\n'),
                'r' => result.push('\r'),
                't' => result.push('\t'),
                'b' => result.push('\u{8}'),
                'f' => result.push('\u{c}'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    result.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                }
                other => panic!("unsupported JSON escape {other}"),
            },
            character => result.push(character),
        }
    }
    panic!("unterminated JSON field")
}

fn output(line: &str) {
    println!("{line}");
    std::io::stdout().flush().unwrap();
}

fn main() {
    assert_eq!(
        std::env::args().nth(1).as_deref(),
        Some("--internal-adb-worker")
    );
    let mut reader = BufReader::new(std::io::stdin());
    let mut input = String::new();
    reader.read_line(&mut input).unwrap();
    let operation = field(&input, "operation");
    let marker = PathBuf::from(field(&input, "key_dir")).join("late-worker-write");
    if operation == "terminal" {
        output(
            r#"{"type":"event","event":{"kind":"log","phase":"terminal_ready","text":"Ready"}}"#,
        );
        let mut resizes = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            match field(&line, "type").as_str() {
                "input" => output(&format!(
                    "{{\"type\":\"event\",\"event\":{{\"kind\":\"terminal\",\"data\":\"{}\"}}}}",
                    field(&line, "data")
                )),
                "resize" => resizes += 1,
                "close" => break,
                _ => panic!("unknown terminal control"),
            }
        }
        output(&format!(
            r#"{{"type":"result","value":{{"exit_code":0,"resizes":{resizes}}}}}"#
        ));
    } else if operation == "shell" {
        match field(&input, "command").as_str() {
            "ok" => {
                output(r#"{"type":"event","event":{"kind":"stdout","text":"hello"}}"#);
                output(
                    r#"{"type":"result","value":{"stdout":"hello","stderr":"","exit_code":null,"truncated":false}}"#,
                );
            }
            "typed-error" => {
                output(
                    r#"{"type":"error","error":{"code":"unauthorized","message":"Approve this computer"}}"#,
                );
                std::process::exit(1);
            }
            "malformed" => {
                output("not JSON");
                thread::sleep(Duration::from_secs(3));
                fs::write(marker, b"must be killed").unwrap();
            }
            "result-then-hang" => {
                output(r#"{"type":"result","value":{}}"#);
                thread::sleep(Duration::from_secs(3));
                fs::write(marker, b"must be killed").unwrap();
            }
            "oversized" => {
                print!("{}", "x".repeat(24 * 1024 * 1024 + 1));
                std::io::stdout().flush().unwrap();
                thread::sleep(Duration::from_secs(3));
                fs::write(marker, b"must be killed").unwrap();
            }
            _ => panic!("unknown scenario"),
        }
    } else if operation == "pull" || operation == "screenshot" {
        let destination = PathBuf::from(field(&input, "destination"));
        let source = if operation == "screenshot" {
            "/png".to_owned()
        } else {
            field(&input, "source")
        };
        fs::write(&destination, b"partial").unwrap();
        output(
            r#"{"type":"event","event":{"kind":"progress","phase":"pull","completed":7,"total":8}}"#,
        );
        if source == "/slow" {
            thread::sleep(Duration::from_secs(1));
            fs::write(marker, b"must be killed").unwrap();
        } else if source == "/fail" {
            output(r#"{"type":"error","error":{"code":"transfer","message":"Disconnected"}}"#);
            std::process::exit(1);
        } else if source == "/mismatch" {
            output(r#"{"type":"result","value":{"bytes":100,"path":"stage"}}"#);
        } else if source == "/png" {
            let png: Vec<u8> = include!("png.rs");
            fs::write(destination, &png).unwrap();
            output(&format!("{{\"type\":\"result\",\"value\":{{\"bytes\":{},\"path\":\"stage\",\"preview_url\":null}}}}", png.len()));
        } else {
            fs::write(destination, b"complete").unwrap();
            output(r#"{"type":"result","value":{"bytes":8,"path":"stage"}}"#);
        }
    } else {
        panic!("unknown operation");
    }
}
