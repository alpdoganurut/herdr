//! `herdr message` (fork): a program the user registered in
//! `[[messages.sources]]` messages agents as that source, asks what became
//! of a message, or shows the user a card (`messages.send_external`,
//! `messages.status`, `messages.notify_external`); `herdr message token`
//! creates or rotates the source's token file.
//!
//! Made for programs outside herdr (launchd, cron): it needs no `HERDR_*`
//! environment (the socket is found from `HOME`) and refuses to run inside
//! a herdr pane, where agents use agents_send_message. The token is read
//! from the token file (`--token-file`, else `HERDR_SOURCE_TOKEN_FILE`,
//! else the source's `token_file`, else its default path) and never
//! printed.

use std::io::Read;
use std::path::PathBuf;

use crate::api::schema::messages::{
    MessagesNotifyExternalParams, MessagesSendExternalParams, MessagesStatusParams, SourceToken,
};
use crate::api::schema::{AgentNoticeKind, Method, Request};

/// The token file variable a caller may set instead of `--token-file`.
pub(crate) const TOKEN_FILE_ENV_VAR: &str = "HERDR_SOURCE_TOKEN_FILE";

/// The most bytes read from stdin or a file for a text or data argument
/// (the server's caps are smaller and answer `too_large`).
const MAX_INPUT_BYTES: u64 = 1 << 20;

pub(crate) const EXIT_CODES: &str = "\
Exit codes (with --json, stdout holds {\"code\", \"message\"} for an error):
  0   ok
  1   failed (any other error)
  2   usage
  3   server_unavailable   no herdr server answers on the socket
  4   unsupported          the server is older and lacks messages.*
  10  unknown_source       no usable [[messages.sources]] entry by that name
  11  bad_token            the token file is missing, unreadable, too open, or wrong
  12  from_pane            run inside a herdr pane or under herdr, or herdr cannot place
                           the process (always on Windows); agents use agents_send_message
  13  target_not_allowed   --to is not in the source's targets
  14  target_missing       the target runs no agent now
  15  target_suspended     the target agent is suspended (show a card instead)
  16  rate_limited         the source's budget or the loop guard (loop_guard)
  17  too_large            text over 2 KiB, data over 4 KiB, or the whole message over 7 500 bytes
  18  target_ambiguous     a role:<role> target matches several agents
  19  not_deliverable      no_message_reader or quiet_unsupported
  20  not_found            status: no such message from this source (in the last day)
  21  source_backlog       16 messages of this source are still waiting; retry later
  22  queue_full           herdr's queue or the agent's quiet store is full";

pub(crate) const USAGE: &str = "\
usage: herdr message send --as <source> --to <target> [--quiet] [--data <text|@file|->]
                          [--text-file <path|->] [--token-file <path>] [--json] [<text>... | -]
       herdr message status --as <source> [--token-file <path>] [--json] <id>
       herdr message notify --as <source> --title <title> [--kind info|question|done|warning]
                            [--token-file <path>] [--json] [<body>...]
       herdr message token <source> [--rotate]

For programs the user registered in config.toml ([[messages.sources]]), run
outside herdr panes. `send` messages one of the source's targets as that
source (typed in when the agent is free, else queued for up to 2 h; --quiet
stores it for a Claude agent's next prompt); the text comes from the
arguments, `-` (stdin) or --text-file. `status` says what became of a sent
message: queued, stored, delivered, expired or failed. `notify` shows the
user a card from the source. `token` creates the source's token file (mode
600) or, with --rotate, replaces its token; it prints only the path.";

/// The exit code of an error code.
pub(crate) fn exit_code(code: &str) -> i32 {
    match code {
        "server_unavailable" => 3,
        "unsupported" => 4,
        "unknown_source" => 10,
        "bad_token" => 11,
        "from_pane" => 12,
        "target_not_allowed" => 13,
        "target_missing" => 14,
        "target_suspended" => 15,
        "rate_limited" | "loop_guard" => 16,
        "too_large" => 17,
        "target_ambiguous" => 18,
        "no_message_reader" | "quiet_unsupported" => 19,
        "not_found" => 20,
        "source_backlog" => 21,
        "queue_full" => 22,
        _ => 1,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Input {
    Inline(String),
    Stdin,
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Common {
    source: Option<String>,
    token_file: Option<PathBuf>,
    json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Parsed {
    Help,
    Send {
        common: Common,
        to: String,
        quiet: bool,
        text: Input,
        data: Option<Input>,
    },
    Status {
        common: Common,
        id: String,
    },
    Notify {
        common: Common,
        title: String,
        kind: AgentNoticeKind,
        body: Option<String>,
    },
    Token {
        source: String,
        rotate: bool,
    },
}

fn input_of(value: &str) -> Input {
    match value {
        "-" => Input::Stdin,
        _ => match value.strip_prefix('@') {
            Some(path) if !path.is_empty() => Input::File(PathBuf::from(path)),
            _ => Input::Inline(value.to_string()),
        },
    }
}

fn parse(args: &[String]) -> Result<Parsed, String> {
    let Some((verb, rest)) = args.split_first() else {
        return Err("a subcommand is required".into());
    };
    if matches!(verb.as_str(), "-h" | "--help" | "help") {
        return Ok(Parsed::Help);
    }
    let mut common = Common::default();
    let mut to = None;
    let mut quiet = false;
    let mut rotate = false;
    let mut title = None;
    let mut kind = AgentNoticeKind::Info;
    let mut text_file: Option<Input> = None;
    let mut data = None;
    let mut words: Vec<String> = Vec::new();
    let mut literal = false;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if literal {
            words.push(arg.clone());
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(value) => Ok(value),
                None => iter
                    .next()
                    .cloned()
                    .ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match flag {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--" => literal = true,
            "--json" if inline.is_none() => common.json = true,
            "--quiet" if inline.is_none() && verb == "send" => quiet = true,
            "--rotate" if inline.is_none() && verb == "token" => rotate = true,
            "--as" => common.source = Some(value("--as")?),
            "--token-file" => common.token_file = Some(PathBuf::from(value("--token-file")?)),
            "--to" if verb == "send" => to = Some(value("--to")?),
            "--data" if verb == "send" => data = Some(input_of(&value("--data")?)),
            "--text-file" if verb == "send" => {
                let path = value("--text-file")?;
                text_file = Some(match path.as_str() {
                    "-" => Input::Stdin,
                    _ => Input::File(PathBuf::from(path)),
                });
            }
            "--title" if verb == "notify" => title = Some(value("--title")?),
            "--kind" if verb == "notify" => {
                let raw = value("--kind")?;
                kind = AgentNoticeKind::parse(&raw).ok_or_else(|| {
                    format!("--kind {raw:?}: one of info, question, done, warning")
                })?;
            }
            "-" => words.push(arg.clone()),
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unknown option {other} for herdr message {verb}"));
            }
            _ => words.push(arg.clone()),
        }
    }
    let source = |common: &Common| {
        common
            .source
            .clone()
            .filter(|source| !source.trim().is_empty())
            .ok_or_else(|| "--as <source> is required".to_string())
    };
    match verb.as_str() {
        "send" => {
            source(&common)?;
            let to = to
                .filter(|to| !to.trim().is_empty())
                .ok_or_else(|| "--to <target> is required".to_string())?;
            let text = match (text_file, words.as_slice()) {
                (Some(_), [_, ..]) => {
                    return Err("give the text once: arguments, - or --text-file".into())
                }
                (Some(input), []) => input,
                (None, [dash]) if dash == "-" && !literal => Input::Stdin,
                (None, []) => return Err("the message text is required".into()),
                (None, words) => Input::Inline(words.join(" ")),
            };
            if text == Input::Stdin && data == Some(Input::Stdin) {
                return Err("stdin can hold the text or the data, not both".into());
            }
            Ok(Parsed::Send {
                common,
                to,
                quiet,
                text,
                data,
            })
        }
        "status" => {
            source(&common)?;
            match words.as_slice() {
                [id] => Ok(Parsed::Status {
                    id: id.clone(),
                    common,
                }),
                _ => Err("one message id is required".into()),
            }
        }
        "notify" => {
            source(&common)?;
            let title = title
                .filter(|title| !title.trim().is_empty())
                .ok_or_else(|| "--title <title> is required".to_string())?;
            let body = (!words.is_empty()).then(|| words.join(" "));
            Ok(Parsed::Notify {
                common,
                title,
                kind,
                body,
            })
        }
        "token" => {
            if common.source.is_some() || common.token_file.is_some() || common.json {
                return Err("herdr message token takes only <source> and --rotate".into());
            }
            match words.as_slice() {
                [source] => Ok(Parsed::Token {
                    source: source.clone(),
                    rotate,
                }),
                _ => Err("one source name is required".into()),
            }
        }
        other => Err(format!("unknown subcommand {other}")),
    }
}

fn read_input(input: &Input) -> Result<String, String> {
    let read_limited = |reader: &mut dyn Read, what: &str| {
        let mut bytes = Vec::new();
        reader
            .take(MAX_INPUT_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("cannot read {what}: {err}"))?;
        String::from_utf8(bytes).map_err(|_| format!("{what} is not UTF-8 text"))
    };
    match input {
        Input::Inline(text) => Ok(text.clone()),
        Input::Stdin => read_limited(&mut std::io::stdin().lock(), "stdin"),
        Input::File(path) => {
            let mut file = std::fs::File::open(path)
                .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
            read_limited(&mut file, &path.display().to_string())
        }
    }
}

/// How a run ended, before printing.
#[derive(Debug)]
enum Outcome {
    Ok(serde_json::Value),
    Err { code: String, message: String },
}

fn fail(code: &str, message: impl Into<String>) -> Outcome {
    Outcome::Err {
        code: code.to_string(),
        message: message.into(),
    }
}

/// The token file a source call reads: `--token-file`, the env var, the
/// source's `token_file` in config.toml, else its default path.
fn token_path(source: &str, flag: Option<&PathBuf>) -> PathBuf {
    if let Some(path) = flag {
        return path.clone();
    }
    if let Some(path) = std::env::var_os(TOKEN_FILE_ENV_VAR).filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let config = crate::config::Config::load().config;
    config
        .messages
        .source(source)
        .map(|source| source.token_file)
        .unwrap_or_else(|| crate::config::default_token_path(source))
}

fn token_of(source: &str, flag: Option<&PathBuf>) -> Result<SourceToken, Outcome> {
    let path = token_path(source, flag);
    crate::app::external_messages::token::read_token(&path)
        .map(SourceToken)
        .map_err(|err| {
            // A source this config does not register is the clearer word
            // (the server decides with its own config either way).
            if crate::config::Config::load()
                .config
                .messages
                .source(source)
                .is_none()
            {
                return fail(
                    "unknown_source",
                    format!(
                        "no usable [[messages.sources]] entry named {source:?} in {}",
                        crate::config::config_path().display()
                    ),
                );
            }
            fail("bad_token", format!("{}: {}", path.display(), err.detail()))
        })
}

/// Whether an error says the server does not know the method.
fn unknown_method(code: &str, message: &str) -> bool {
    code == "not_implemented" || message.contains("unknown variant")
}

fn call(id: &str, method: Method) -> Outcome {
    let request = Request {
        id: id.into(),
        method,
    };
    let response = match super::send_request(&request) {
        Ok(response) => response,
        Err(err) => return fail("server_unavailable", err.to_string()),
    };
    if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
        let code = error["code"].as_str().unwrap_or("failed");
        let message = error["message"].as_str().unwrap_or("").to_string();
        if unknown_method(code, &message) {
            return fail(
                "unsupported",
                format!("this herdr server has no messages.* methods (update it): {message}"),
            );
        }
        return fail(code, message);
    }
    let mut result = response["result"].clone();
    if let Some(object) = result.as_object_mut() {
        object.remove("type");
    }
    Outcome::Ok(result)
}

fn run_parsed(parsed: Parsed) -> Outcome {
    match parsed {
        Parsed::Help => Outcome::Ok(serde_json::Value::Null),
        Parsed::Token { source, rotate } => run_token(&source, rotate),
        Parsed::Send {
            common,
            to,
            quiet,
            text,
            data,
        } => {
            let source = common.source.clone().unwrap_or_default();
            let text = match read_input(&text) {
                Ok(text) => text,
                Err(message) => return fail("usage", message),
            };
            let data = match data.as_ref().map(read_input).transpose() {
                Ok(data) => data,
                Err(message) => return fail("usage", message),
            };
            let token = match token_of(&source, common.token_file.as_ref()) {
                Ok(token) => token,
                Err(outcome) => return outcome,
            };
            call(
                "cli:message:send",
                Method::MessagesSendExternal(MessagesSendExternalParams {
                    source,
                    token,
                    to,
                    text,
                    data,
                    quiet,
                }),
            )
        }
        Parsed::Status { common, id } => {
            let source = common.source.clone().unwrap_or_default();
            let token = match token_of(&source, common.token_file.as_ref()) {
                Ok(token) => token,
                Err(outcome) => return outcome,
            };
            call(
                "cli:message:status",
                Method::MessagesStatus(MessagesStatusParams { source, token, id }),
            )
        }
        Parsed::Notify {
            common,
            title,
            kind,
            body,
        } => {
            let source = common.source.clone().unwrap_or_default();
            let token = match token_of(&source, common.token_file.as_ref()) {
                Ok(token) => token,
                Err(outcome) => return outcome,
            };
            call(
                "cli:message:notify",
                Method::MessagesNotifyExternal(MessagesNotifyExternalParams {
                    source,
                    token,
                    title,
                    body,
                    kind,
                }),
            )
        }
    }
}

/// `herdr message token <source> [--rotate]`: the source must be in
/// config.toml; prints only the token file's path.
fn run_token(source: &str, rotate: bool) -> Outcome {
    let loaded = crate::config::Config::load();
    let Some(registered) = loaded.config.messages.source(source) else {
        let mut message = format!(
            "no usable [[messages.sources]] entry named {source:?} in {}",
            crate::config::config_path().display()
        );
        let problems = loaded.config.messages.diagnostics();
        if !problems.is_empty() {
            message.push_str(&format!(" ({})", problems.join("; ")));
        }
        return fail("unknown_source", message);
    };
    let default_dir = crate::config::default_token_path(source)
        .parent()
        .map(std::path::Path::to_path_buf);
    match crate::app::external_messages::token::write_token(
        &registered.token_file,
        rotate,
        default_dir.as_deref(),
    ) {
        Ok(write) => Outcome::Ok(serde_json::json!({
            "path": registered.token_file.display().to_string(),
            "written": match write {
                crate::app::external_messages::token::TokenWrite::Created => "created",
                crate::app::external_messages::token::TokenWrite::Rotated => "rotated",
                crate::app::external_messages::token::TokenWrite::Kept => "kept",
            },
        })),
        Err(err) => fail(
            "failed",
            format!("cannot write {}: {err}", registered.token_file.display()),
        ),
    }
}

/// `herdr message …`: see [`USAGE`] and [`EXIT_CODES`].
pub fn run(args: &[String]) -> std::io::Result<i32> {
    let parsed = match parse(args) {
        Ok(Parsed::Help) => {
            println!("{USAGE}\n\n{EXIT_CODES}");
            return Ok(0);
        }
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("herdr message: {message}\n{USAGE}");
            return Ok(2);
        }
    };
    let json = match &parsed {
        Parsed::Send { common, .. }
        | Parsed::Status { common, .. }
        | Parsed::Notify { common, .. } => common.json,
        _ => false,
    };
    let verb = args.first().cloned().unwrap_or_default();
    // Agents message with agents_send_message: a pane is never a source.
    if !matches!(parsed, Parsed::Token { .. }) {
        if let Some(pane) = super::target::caller_pane_id() {
            return Ok(report(
                json,
                &verb,
                fail(
                    "from_pane",
                    format!("run outside herdr panes (HERDR_PANE_ID is {pane}); agents use agents_send_message"),
                ),
            ));
        }
    }
    Ok(report(json, &verb, run_parsed(parsed)))
}

/// Print an outcome; its exit code.
fn report(json: bool, verb: &str, outcome: Outcome) -> i32 {
    match outcome {
        Outcome::Ok(result) => {
            if json {
                println!("{result}");
            } else {
                println!("{}", human(verb, &result));
            }
            0
        }
        Outcome::Err { code, message } => {
            let exit = if code == "usage" { 2 } else { exit_code(&code) };
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "code": code, "message": message })
                );
            } else {
                eprintln!("herdr message {verb}: {code}: {message}");
            }
            exit
        }
    }
}

fn human(verb: &str, result: &serde_json::Value) -> String {
    let text = |key: &str| result[key].as_str().unwrap_or("").to_string();
    let reason = result["reason"]
        .as_str()
        .map(|reason| format!(" ({reason})"))
        .unwrap_or_default();
    match verb {
        "send" => format!(
            "{} {} to {} ({}){reason}",
            text("outcome"),
            text("id"),
            text("to_name"),
            text("to_pane")
        ),
        "status" => format!(
            "{} {}: {} for {} ({}){reason}",
            text("id"),
            text("state"),
            text("outcome"),
            text("to_name"),
            text("to_pane")
        ),
        "notify" => match text("outcome").as_str() {
            "deduped" => format!("deduped: card {} refreshed", text("id")),
            _ => format!("shown: card {}", text("id")),
        },
        "token" => match text("written").as_str() {
            "kept" => {
                eprintln!(
                    "herdr message token: the token file exists; --rotate replaces its token"
                );
                text("path")
            }
            _ => text("path"),
        },
        _ => result.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn send_takes_text_from_arguments_stdin_or_a_file() {
        let parsed = parse(&args(&[
            "send",
            "--as",
            "slack-relay",
            "--to=lead",
            "--quiet",
            "--data",
            "@/tmp/d.json",
            "--json",
            "deploy",
            "failed",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            Parsed::Send {
                common: Common {
                    source: Some("slack-relay".into()),
                    token_file: None,
                    json: true,
                },
                to: "lead".into(),
                quiet: true,
                text: Input::Inline("deploy failed".into()),
                data: Some(Input::File("/tmp/d.json".into())),
            }
        );
        let stdin = parse(&args(&["send", "--as", "s", "--to", "lead", "-"])).unwrap();
        assert!(matches!(
            stdin,
            Parsed::Send {
                text: Input::Stdin,
                ..
            }
        ));
        let file = parse(&args(&[
            "send",
            "--as",
            "s",
            "--to",
            "lead",
            "--text-file",
            "/tmp/t",
        ]))
        .unwrap();
        assert!(matches!(
            file,
            Parsed::Send {
                text: Input::File(_),
                ..
            }
        ));
        let piped = parse(&args(&[
            "send",
            "--as",
            "s",
            "--to",
            "lead",
            "--text-file=-",
            "--data",
            "x",
        ]))
        .unwrap();
        assert!(matches!(
            piped,
            Parsed::Send {
                text: Input::Stdin,
                data: Some(Input::Inline(_)),
                ..
            }
        ));
        let literal = parse(&args(&[
            "send", "--as", "s", "--to", "lead", "--", "-", "--x",
        ]))
        .unwrap();
        assert!(matches!(literal, Parsed::Send { text: Input::Inline(ref t), .. } if t == "- --x"));
    }

    #[test]
    fn bad_invocations_are_usage_errors() {
        for bad in [
            &["send", "--to", "lead", "hi"][..],
            &["send", "--as", "s", "hi"],
            &["send", "--as", "s", "--to", "lead"],
            &[
                "send",
                "--as",
                "s",
                "--to",
                "lead",
                "--text-file",
                "/t",
                "hi",
            ],
            &["send", "--as", "s", "--to", "lead", "--data", "-", "-"],
            &["send", "--as", "s", "--to", "lead", "--rotate", "hi"],
            &["status", "--as", "s"],
            &["status", "--as", "s", "a", "b"],
            &["notify", "--as", "s", "body"],
            &["notify", "--as", "s", "--title", "t", "--kind", "loud"],
            &["token"],
            &["token", "s", "--as", "x"],
            &["shout"],
            &[],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(parse(&args(&["--help"])), Ok(Parsed::Help));
        assert_eq!(
            parse(&args(&["token", "slack-relay", "--rotate"])),
            Ok(Parsed::Token {
                source: "slack-relay".into(),
                rotate: true
            })
        );
    }

    #[test]
    fn every_error_class_has_its_own_exit_code() {
        let codes = [
            "server_unavailable",
            "unsupported",
            "unknown_source",
            "bad_token",
            "from_pane",
            "target_not_allowed",
            "target_missing",
            "target_suspended",
            "rate_limited",
            "too_large",
            "target_ambiguous",
            "no_message_reader",
            "not_found",
            "source_backlog",
            "queue_full",
        ];
        let exits: std::collections::BTreeSet<i32> =
            codes.iter().map(|code| exit_code(code)).collect();
        assert_eq!(exits.len(), codes.len());
        assert!(!exits.contains(&0) && !exits.contains(&1) && !exits.contains(&2));
        assert_eq!(exit_code("loop_guard"), exit_code("rate_limited"));
        assert_eq!(
            exit_code("quiet_unsupported"),
            exit_code("no_message_reader")
        );
        assert_eq!(exit_code("something_new"), 1);
        for code in codes {
            assert!(EXIT_CODES.contains(code), "{code} is documented");
        }
    }
}
