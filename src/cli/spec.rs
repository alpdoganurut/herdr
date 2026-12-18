use std::io::Write;

use clap::{Arg, ArgAction, Command, ValueHint};

mod completion;
mod machine;

pub(super) fn command() -> Command {
    let command = Command::new("herdr")
        .about("terminal workspace manager for AI coding agents")
        .disable_help_flag(true)
        .disable_version_flag(true)
        .arg(help_flag())
        .arg(option("session", "NAME").help("Use or create a named persistent session"))
        .arg(option("machine", "LABEL-OR-ID").help("Run an API command on a saved SSH machine"))
        .arg(option("remote", "TARGET").help("Attach through SSH to a remote Herdr server"))
        .arg(
            option("remote-keybindings", "MODE")
                .value_parser(["local", "server"])
                .help("Choose local or server keybindings for remote attach"),
        )
        .arg(flag("handoff").help("Opt into live handoff for update or remote attach"))
        .arg(flag("default-config").help("Print default configuration and exit"))
        .arg(flag("skill").help("Print the agent skill file and exit"))
        .arg(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::SetTrue)
                .help("Print version and exit"),
        )
        .subcommand(completion::command())
        .subcommand(update_command())
        .subcommand(status_command())
        .subcommand(config_command())
        .subcommand(channel_command())
        .subcommand(machine::command())
        .subcommand(server_command())
        .subcommand(api_command())
        .subcommand(workspace_command())
        .subcommand(worktree_command())
        .subcommand(tab_command())
        .subcommand(notification_command())
        .subcommand(agent_command())
        .subcommand(pane_command())
        .subcommand(terminal_command())
        .subcommand(session_command())
        .subcommand(news_command())
        .subcommand(team_command())
        .subcommand(notes_command())
        .subcommand(message_command())
        .subcommand(browser_command())
        .subcommand(integration_command())
        .subcommand(plugin_command());
    configure_help(command, 0)
}

fn configure_help(command: Command, depth: usize) -> Command {
    let command = if depth == 0 {
        command
    } else {
        command.disable_help_flag(false)
    };
    let command = if depth == 1 && command.has_subcommands() {
        command.after_help(super::AGENT_HELP_FOOTER)
    } else {
        command
    };
    command
        .disable_help_subcommand(true)
        .mut_subcommands(|subcommand| configure_help(subcommand, depth + 1))
}

pub(super) fn print_requested_help(args: &[String]) -> std::io::Result<bool> {
    let mut stdout = std::io::stdout().lock();
    write_requested_help(args, &mut stdout, crate::platform::begin_cli_output)
}

fn write_requested_help(
    args: &[String],
    output: &mut impl Write,
    before_write: impl FnOnce(),
) -> std::io::Result<bool> {
    let Some(help_index) = args
        .iter()
        .position(|arg| matches!(arg.as_str(), "--help" | "-h"))
    else {
        return Ok(false);
    };
    if help_index < 2 {
        return Ok(false);
    }
    if args[1..help_index].iter().any(|arg| arg == "--") {
        return Ok(false);
    }

    let mut root = command();
    root.build();
    let mut selected = &mut root;
    let mut path = vec!["herdr".to_string()];
    for segment in &args[1..help_index] {
        if selected.find_subcommand(segment).is_none() {
            break;
        }
        path.push(segment.clone());
        selected = selected
            .find_subcommand_mut(segment)
            .expect("subcommand checked immediately before mutable lookup");
    }
    if path.len() == 1 || help_index != path.len() {
        return Ok(false);
    }

    selected.set_bin_name(path.join(" "));
    before_write();
    selected.write_long_help(&mut *output)?;
    writeln!(output)?;
    Ok(true)
}

fn update_command() -> Command {
    Command::new("update")
        .about("Download and install the latest version")
        .arg(flag("handoff").help("Try live handoff after installing"))
}

fn status_command() -> Command {
    Command::new("status")
        .about("Show local client and running server status")
        .arg(json_flag())
        .subcommand(
            Command::new("server")
                .about("Show running server status")
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("client")
                .about("Show local client status")
                .arg(json_flag()),
        )
}

fn config_command() -> Command {
    Command::new("config")
        .about("Manage local configuration")
        .subcommand(Command::new("check").about("Validate config.toml and print diagnostics"))
        .subcommand(Command::new("reset-keys").about("Reset custom keybindings"))
}

fn channel_command() -> Command {
    Command::new("channel")
        .about("Manage stable and preview update channels")
        .subcommand(Command::new("show").about("Print the configured update channel"))
        .subcommand(
            Command::new("set").about("Choose the update channel").arg(
                Arg::new("channel")
                    .value_name("CHANNEL")
                    .required(true)
                    .value_parser(["stable", "preview"]),
            ),
        )
}

fn server_command() -> Command {
    let command = Command::new("server")
        .about("Run or control the headless server")
        .subcommand(super::server::live_handoff_command())
        .subcommand(Command::new("stop").about("Stop the running server"))
        .subcommand(Command::new("reload-config").about("Reload config in the running server"))
        .subcommand(
            Command::new("agent-manifests")
                .about("Show active agent detection manifests")
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("update-agent-manifests")
                .about("Fetch and reload agent detection manifests")
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("reload-agent-manifests")
                .about("Reload local agent detection manifest overrides"),
        )
        // Fork (perf watch).
        .subcommand(
            Command::new("perf")
                .about("Show the running server's frame, render and stall counters")
                .arg(json_flag())
                .arg(flag("reset").help("Zero the counters after reading them")),
        );
    #[cfg(windows)]
    let command = command.arg(
        flag("allow-unelevated-clients")
            .help("Allow ordinary same-account clients to control this elevated server"),
    );
    command
}

fn api_command() -> Command {
    Command::new("api")
        .about("Inspect socket API metadata and live runtime state")
        .subcommand(Command::new("snapshot").about("Print the live session snapshot"))
        .subcommand(
            Command::new("schema")
                .about("Print or write the bundled API schema")
                .arg(json_flag())
                .arg(path_option("output", "PATH")),
        )
}

fn workspace_command() -> Command {
    super::workspace_bindings::command()
}

fn worktree_command() -> Command {
    super::worktree::command()
}

/// The help of `herdr tab mute|unmute|dnd`.
const QUIET_TARGET_HELP: &str = "TARGET: a tab id, pane id, agent name or tab label (agents.set_quiet). A muted tab raises none of herdr's own notifications (toasts, sounds, bells, reminders; agent cards still show). In do not disturb, other agents' messages to the tab's agents are stored quietly and urgent ones are refused; your own typing is untouched. Run from an agent's pane, the agent acts as itself: only its own team's tabs (the coordinator in its user's turn), never the coordinator's tab.";

pub(super) fn tab_command() -> Command {
    // Fork: color, important, remind, mute, unmute, dnd, closed and reopen (run by
    // src/cli/tab.rs before the upstream bindings parse).
    super::tab::command()
        .subcommand(
            Command::new("color")
                .about("Set or clear a tab's color tag")
                .override_usage("herdr tab color <TAB_ID> <COLOR>")
                .arg(required("tab_id", "TAB_ID"))
                .arg(required("color", "COLOR").value_parser([
                    "red", "orange", "yellow", "green", "cyan", "blue", "purple", "none",
                ]))
                .after_help(
                    "Tags the tab with a named theme color (tab.set_color); `none` clears it. The color is stored with the tab, persists across server restarts and follows the tab when it moves to another space. The `tabs` sidebar layout draws the tab's name in the color.",
                ),
        )
        .subcommand(
            Command::new("important")
                .about("Mark or unmark a tab as important")
                .override_usage("herdr tab important <TAB_ID> <on|off>")
                .arg(required("tab_id", "TAB_ID"))
                .arg(required("state", "STATE").value_parser(["on", "off"]))
                .after_help(
                    "Marks the tab important (tab.set_reminder); `off` removes the mark. While an important tab's agent sits finished (unseen) or blocked, the client reminds you every ui.idle_reminder_minutes until you focus the tab. The mark is stored with the tab, persists across server restarts and follows the tab when it moves to another space.",
                ),
        )
        .subcommand(
            Command::new("remind")
                .about("Set or clear a tab's scheduled reminder")
                .override_usage("herdr tab remind <TAB_ID> <off|5m|10m|30m|1h|6h|daily>")
                .arg(required("tab_id", "TAB_ID"))
                .arg(required("every", "EVERY").value_parser([
                    "off", "5m", "10m", "30m", "1h", "6h", "daily",
                ]))
                .after_help(
                    "Sets the tab's scheduled reminder (tab.set_reminder); `off` clears it. The client reminds you about the tab every interval, whatever its agent is doing, or daily at ui.daily_reminder_time; a reminder due while the tab is focused is skipped. The interval is stored with the tab, persists across server restarts and follows the tab when it moves to another space.",
                ),
        )
        .subcommand(
            Command::new("mute")
                .about("Mute herdr's notifications from tabs")
                .override_usage("herdr tab mute <TARGET>...")
                .arg(Arg::new("target").value_name("TARGET").num_args(1..).required(true))
                .after_help(QUIET_TARGET_HELP),
        )
        .subcommand(
            Command::new("unmute")
                .about("Unmute herdr's notifications from tabs")
                .override_usage("herdr tab unmute <TARGET>...")
                .arg(Arg::new("target").value_name("TARGET").num_args(1..).required(true))
                .after_help(QUIET_TARGET_HELP),
        )
        .subcommand(
            Command::new("dnd")
                .about("Turn tabs' do not disturb on or off")
                .override_usage("herdr tab dnd <on|off> <TARGET>...")
                .arg(required("state", "STATE").value_parser(["on", "off"]))
                .arg(Arg::new("target").value_name("TARGET").num_args(1..).required(true))
                .after_help(QUIET_TARGET_HELP),
        )
        .subcommand(
            Command::new("closed")
                .about("List recently closed agent sessions")
                .override_usage("herdr tab closed [--json]")
                .arg(json_flag())
                .after_help(
                    "Lists the agent sessions of recently closed tabs, newest first (session.closed_list): number, tab label (else the agent), group, directory and how long ago it closed. Closing a tab, pane or space that holds a live or suspended agent session records it; plain shells, tabs moved to another group and server shutdowns do not. The server keeps the newest 100 in closed-sessions.json next to session.json.",
                ),
        )
        .subcommand(
            Command::new("reopen")
                .about("Reopen a recently closed agent session")
                .override_usage("herdr tab reopen <N|ID|SESSION_ID_PREFIX>")
                .arg(required("session", "N|ID|SESSION_ID_PREFIX"))
                .after_help(
                    "Reopens a session from `herdr tab closed` by its number, its record id or a unique prefix of its session id (session.closed_reopen): a new tab in the original group (the first space when that group is gone) with the tab's label, color and reminders, in the pane's directory, running the agent's native resume command. A deleted native transcript is put back from the transcript backup store first. The record is removed once the tab is open.",
                ),
        )
}

fn notification_command() -> Command {
    super::notification::command()
}

pub(super) fn agent_command() -> Command {
    // Fork: wrap, notify, suspend, activate, restart, handoff, transcripts
    // and timers (run by src/cli/agent.rs before the upstream bindings parse).
    super::agent::command()
        .subcommand(
            Command::new("wrap")
                .about("Run claude or codex with what [agents] adds (tools, instructions, browser steering)")
                .override_usage("herdr agent wrap <claude|codex> [--print] [--] [ARG]...")
                .arg(Arg::new("agent").value_parser(["claude", "codex"]).required(true))
                .arg(flag("print").help("Print the binary and argv instead of running it"))
                .arg(
                    Arg::new("args")
                        .num_args(0..)
                        .allow_hyphen_values(true)
                        .trailing_var_arg(true),
                )
                .after_help(
                    "Per launch: --no-herdr (before a --) or HERDR_NO_WRAP=1 runs the agent as typed.",
                ),
        )
        .subcommand(
            Command::new("notify")
                .about("Show your user an agent card from this pane until they dismiss it or visit its tab")
                .override_usage("herdr agent notify <TITLE> [--body TEXT] [--kind KIND] [--json]")
                .arg(required("title", "TITLE"))
                .arg(option("body", "TEXT"))
                .arg(option("kind", "KIND").value_parser(["info", "question", "done", "warning"]))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("suspend")
                .about("Ask a running agent to exit while its pane keeps the native session")
                .override_usage("herdr agent suspend <TARGET> [--force]")
                .arg(required("target", "TARGET"))
                .arg(flag("force"))
                .after_help(
                    "The agent must be running with a known native session reference and a resume plan (currently Claude Code). Herdr submits the agent's exit command, then terminates and finally kills the foreground job if it does not exit. The pane reports `suspended`, keeps its name, and survives server restarts without being relaunched. Subagents Claude ended on an API error (a usage limit) report no stop; herdr reads their transcripts at a suspend and stops counting them.\n\n--force exits it anyway when it works, waits on a dialog (Esc first) or has subagents or background tasks running (they end with it). It is the user's only: from a shell pane, or by the coordinator in a turn the user started; any other agent gets `force_user_only`.\n\nnext: herdr agent activate <TARGET>",
                ),
        )
        .subcommand(
            Command::new("activate")
                .about("Relaunch a suspended agent in its own pane")
                .override_usage("herdr agent activate <TARGET>")
                .arg(required("target", "TARGET"))
                .after_help(
                    "The pane must be back at its interactive shell prompt. Herdr runs the stored native resume command in that pane and restores the agent name.\n\nnext: herdr agent wait <TARGET>",
                ),
        )
        .subcommand(
            Command::new("restart")
                .about("Exit an idle agent and relaunch it in place with its native resume command")
                .override_usage("herdr agent restart <TARGET> [--force]")
                .arg(required("target", "TARGET"))
                .arg(flag("force"))
                .after_help(
                    "Suspends the agent like `agent suspend`, then relaunches it in the same pane with its native resume command as soon as its exit is observed and the shell prompt is back; no `agent activate` is needed. A working agent is refused (`agent_working`), as are blocked (`agent_blocked`) and suspended (`agent_suspended`) ones, and ones with subagents (`agent_subagents_running`) or background tasks (`background_tasks_running`) running; subagents Claude ended on an API error no longer count. If the relaunch cannot happen (the agent had to be killed, or the shell never returns) the pane stays suspended.\n\n--force restarts it anyway, as `agent suspend --force` (the user's only: from a shell pane, or by the coordinator in a turn the user started), and relaunches it even when the exit needed a kill.\n\nnext: herdr agent wait <TARGET>",
                ),
        )
        .subcommand(
            Command::new("cd")
                .about("Move an idle Claude Code agent's session to another directory (its /cd)")
                .override_usage("herdr agent cd <TARGET> <DIR>")
                .arg(required("target", "TARGET"))
                .arg(required("dir", "DIR"))
                .after_help(
                    "Types `/cd <DIR>` (DIR made absolute against this shell's directory, canonicalized) into the idle Claude Code agent's prompt and returns once typed (`agent_change_dir_accepted`). When Claude answers `Moved to <DIR>` the pane's directory becomes DIR, and later suspends, restarts and restores resume the session there; if Claude refuses (or you decline its trust question), a notice says why and the pane's directory stays. Without an answer within 10 s a notice says it is not confirmed yet, and herdr still applies a confirmation that comes within 5 minutes. Herdr changes no Claude configuration: local MCP servers and untracked project files stay with the old directory (the plus:cd skill reports them). Refused: a missing directory (`change_dir_cwd_invalid`), an agent that is not a local Claude Code (`agent_not_movable`), a suspended one (`agent_suspended`: activate it first), a working or blocked one, while you type in it, while another change waits (`agent_change_dir_pending`).\n\nnext: herdr agent read <TARGET>",
                ),
        )
        .subcommand(
            Command::new("handoff")
                .about("Have a Claude agent write a handoff, then compact it")
                .override_usage("herdr agent handoff <TARGET>")
                .arg(required("target", "TARGET"))
                .after_help(
                    "Herdr copies the agent's transcript and, once the agent is free (idle, its user not typing), asks it to write a handoff to <state dir>/handoffs/<session>/<UTC time>/handoff.md ([agents.handoff] command, or herdr's own prompt). When the file is written (or after 10 minutes, a mechanical handoff by herdr), herdr types /compact; after the compaction the agent is pointed back at the handoff and the transcript. Inside an agent, `herdr agent handoff` on its own pane always works; another agent's needs its user's turn. Returns at once with the run's directory (outcome `started`, or `already_running`).\n\nnext: herdr agent read <TARGET>",
                ),
        )
        .subcommand(
            Command::new("transcripts")
                .about("List backed-up native agent transcripts")
                .override_usage("herdr agent transcripts [--json]")
                .arg(json_flag())
                .after_help(
                    "Reads the backup store under the session directory (agent-transcripts/) directly; no server is needed. Each row shows the agent, session id, size, backup time, and whether the agent's own transcript file is currently present or missing. Backups are written for open and suspended agent panes while session.backup_agent_transcripts is enabled and are never deleted by Herdr.",
                ),
        )
        .subcommand(
            Command::new("rebind")
                .about("Bind a Claude agent's pane to the session its own process runs")
                .override_usage("herdr agent rebind <TARGET> [--session <ID>] [--force]")
                .arg(required("target", "TARGET"))
                .arg(option("session", "ID"))
                .arg(flag("force"))
                .after_help(
                    "One agent session id is bound to one pane. Without --session, herdr derives the session from the pane's own foreground Claude process: the session its command line names (--resume, --session-id; else the pane's recorded one), advanced along that session's transcript `continued-in` chain (a backgrounded or forked conversation). A session another pane holds is taken only when that pane's own process names another session (that pane is then re-bound to it) or with --force; a session parked in another pane is never taken (`session_parked`). Refused: a suspended agent (`agent_parked`), a pane without a local Claude Code (`not_claude`), a session herdr cannot derive (`session_unknown`: pass --session), a session held elsewhere without evidence (`session_held`). Queued and quiet messages follow only when the new session continues the pane's old one. Logged in the server log. Run it from a shell pane or the TUI; an agent's own pane is refused.\n\nnext: herdr agent get <TARGET>",
                ),
        )
        .subcommand(
            Command::new("timers")
                .about("List agents' loops, crons, one-shot wakes and the background work they wait on")
                .override_usage("herdr agent timers [TARGET] [--json]")
                .arg(Arg::new("target").value_name("TARGET"))
                .arg(json_flag())
                .after_help(
                    "Without TARGET: every agent of this server with a schedule or a wait, soonest fire first. TARGET is an agent name, pane id, tab id or tab label (a tab lists its agents). Each agent: its tab label and group, then one line per schedule (kind, next fire in local time, `~` when herdr computed it from the cron expression because Claude jitters recurring jobs, `due` once passed; the schedule; the prompt or wake reason) and per wait (shell, monitor, workflow, a subagent waiting on its own task; since when; what). --json prints the agents.timers result. Claude Code agents report these through the Claude integration (v18: reinstall for exact next fire times).",
                ),
        )
}

fn pane_command() -> Command {
    super::pane::command()
}

fn terminal_command() -> Command {
    Command::new("terminal")
        .about("Attach to or observe raw terminal streams")
        .subcommand(
            Command::new("attach")
                .about("Attach directly to a terminal stream")
                .arg(required("terminal_id", "TERMINAL_ID"))
                .arg(flag("takeover")),
        )
        .subcommand(
            Command::new("session")
                .about("Work with terminal sessions")
                .subcommand(
                    Command::new("control")
                        .about("Control a terminal stream")
                        .arg(required("target", "TARGET"))
                        .arg(flag("takeover"))
                        .arg(option("cols", "N"))
                        .arg(option("rows", "N")),
                )
                .subcommand(
                    Command::new("observe")
                        .about("Observe a terminal stream")
                        .arg(required("target", "TARGET"))
                        .arg(option("cols", "N"))
                        .arg(option("rows", "N")),
                ),
        )
        .subcommand(super::title::command())
}

fn browser_tab_arg() -> Arg {
    Arg::new("tab")
        .value_name("TAB")
        .required(false)
        .help("Tab id (t3 or main:t3); default: this pane's current tab")
}

fn browser_common(command: Command) -> Command {
    browser_common_without_timeout(command)
        .arg(option("timeout", "MS").help("Deadline for this operation"))
}

fn browser_common_without_timeout(command: Command) -> Command {
    command
        .arg(option("profile", "NAME").help("Browser profile (new = a fresh temporary one)"))
        .arg(
            option("pane", "PANE_ID")
                .help("Attribute the call to this pane instead of HERDR_PANE_ID"),
        )
        .arg(json_flag())
}

/// Verbs whose positional is required take the tab as `--tab` in the spec
/// (the parser also accepts a leading `t3`, but clap forbids an optional
/// positional before a required one).
fn browser_tab_option() -> Arg {
    option("tab", "TAB").help("Tab id (t3 or main:t3); default: this pane's current tab")
}

fn browser_command() -> Command {
    let verb =
        |name: &'static str, about: &'static str| browser_common(Command::new(name).about(about));
    Command::new("browser")
        .about("Drive the browser herdr runs for agents (shared with the user); browser.run and friends")
        .long_about(
            "The browser herdr runs for agents and the user shares: the herdr+ companion browser (the herdr+ window when [browser] window = true). Read loop: `browser open URL` (page card), then `browser read` (paged markdown, follow the next: offset) or `browser find TEXT`; `browser snapshot` for structure (refs eN); `browser screenshot` to see it. Each pane has a current tab (set by open/use or --tab). The user logs in by hand (`browser focus`, then ask). Every call is logged with the calling pane (`browser status`, `browser log`).",
        )
        .subcommand(
            verb("open", "Open a URL in a new background tab and make it the current tab")
                .arg(Arg::new("url").value_name("URL").required(true))
                .arg(flag("focus").help("Also select the tab and raise the window"))
                .arg(option("wait", "STATE").value_parser(["domcontentloaded", "load", "networkidle"])),
        )
        .subcommand(
            verb("navigate", "Navigate the current tab to a URL")
                .arg(browser_tab_option())
                .arg(Arg::new("url").value_name("URL").required(true))
                .arg(option("wait", "STATE").value_parser(["domcontentloaded", "load", "networkidle"])),
        )
        .subcommand(verb("back", "Go back in the current tab").arg(browser_tab_arg()))
        .subcommand(verb("forward", "Go forward in the current tab").arg(browser_tab_arg()))
        .subcommand(verb("reload", "Reload the current tab").arg(browser_tab_arg()))
        .subcommand(
            verb("read", "Read the current tab as paged markdown, text, an aria snapshot or html")
                .arg(browser_tab_arg())
                .arg(option("format", "FORMAT").value_parser(["markdown", "text", "snapshot", "html"]))
                .arg(option("selector", "CSS"))
                .arg(option("ref", "REF").help("Aria ref (e12) from a snapshot"))
                .arg(option("offset", "N"))
                .arg(option("max", "N").help("Characters per page"))
                .arg(flag("all").help("Everything, no paging"))
                .arg(flag("interactive").help("Snapshot: only actionable nodes"))
                .arg(option("out", "FILE").help("Write everything to FILE")),
        )
        .subcommand(
            verb("snapshot", "Aria snapshot with refs (read --format snapshot)")
                .arg(browser_tab_arg())
                .arg(flag("interactive"))
                .arg(option("selector", "CSS"))
                .arg(option("ref", "REF"))
                .arg(option("offset", "N"))
                .arg(option("max", "N")),
        )
        .subcommand(
            verb("find", "Find text or /regex/ in the current tab's markdown")
                .arg(browser_tab_option())
                .arg(Arg::new("query").value_name("TEXT").required(true).num_args(1..))
                .arg(option("max", "N"))
                .arg(option("context", "CHARS")),
        )
        .subcommand(
            verb("links", "List the current tab's links")
                .arg(browser_tab_arg())
                .arg(option("filter", "TEXT"))
                .arg(option("max", "N")),
        )
        .subcommand(
            verb("screenshot", "Screenshot the current tab to shots/ (or --out)")
                .arg(browser_tab_arg())
                .arg(flag("full"))
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS"))
                .arg(option("format", "FORMAT").value_parser(["jpeg", "png"]))
                .arg(option("out", "PATH"))
                .arg(flag("front").help("Select the tab and raise the window first")),
        )
        .subcommand(
            verb("console", "Console messages since attach")
                .arg(browser_tab_arg())
                .arg(option("level", "LEVEL").value_parser(["error", "warn", "all"]))
                .arg(option("since", "SEQ"))
                .arg(option("max", "N")),
        )
        .subcommand(
            verb("network", "Network requests since attach (no bodies)")
                .arg(browser_tab_arg())
                .arg(flag("failed"))
                .arg(option("match", "SUBSTR"))
                .arg(option("type", "TYPE"))
                .arg(option("since", "SEQ"))
                .arg(option("max", "N")),
        )
        .subcommand(
            browser_common_without_timeout(
                Command::new("wait").about("Wait for text, a selector, a URL or a load state"),
            )
                .arg(browser_tab_arg())
                .arg(option("text", "TEXT"))
                .arg(option("gone", "TEXT"))
                .arg(option("selector", "CSS"))
                .arg(option("url", "GLOB"))
                .arg(option("load", "STATE").value_parser(["domcontentloaded", "load", "networkidle"]))
                .arg(option("timeout", "SECONDS")),
        )
        .subcommand(
            verb("scroll", "Scroll the current tab")
                .arg(browser_tab_arg())
                .arg(option("to", "WHERE").help("top, bottom or a ref eN"))
                .arg(option("by", "PX")),
        )
        .subcommand(
            verb("eval", "Evaluate a JavaScript expression in the current tab")
                .arg(browser_tab_option())
                .arg(Arg::new("expr").value_name("EXPR").required(true).num_args(1..))
                .arg(option("max", "N")),
        )
        .subcommand(
            verb("dialog", "Accept or dismiss the open dialog")
                .arg(browser_tab_option())
                .arg(Arg::new("action").value_name("ACTION").required(true).value_parser(["accept", "dismiss"]))
                .arg(Arg::new("text").value_name("TEXT").required(false).num_args(0..)),
        )
        .subcommand(verb("tabs", "List open tabs with who opened and last used them").arg(flag("mine")))
        .subcommand(verb("use", "Make a tab the current tab").arg(Arg::new("tab").value_name("TAB").required(true)))
        .subcommand(
            verb("click", "Click an element by aria ref or CSS selector")
                .arg(browser_tab_arg())
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS")),
        )
        .subcommand(
            verb("type", "Type text into an element key by key")
                .arg(browser_tab_option())
                .arg(Arg::new("text").value_name("TEXT").required(true).num_args(1..))
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS"))
                .arg(flag("submit").help("Press Enter after the text"))
                .arg(flag("clear").help("Empty the field first")),
        )
        .subcommand(
            verb("fill", "Set an input's value at once")
                .arg(browser_tab_option())
                .arg(Arg::new("text").value_name("TEXT").required(true).num_args(1..))
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS")),
        )
        .subcommand(
            verb("press", "Press a key on an element or the focused one")
                .arg(browser_tab_option())
                .arg(Arg::new("key").value_name("KEY").required(true))
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS")),
        )
        .subcommand(
            verb("select", "Pick an option of a select by value or label")
                .arg(browser_tab_option())
                .arg(Arg::new("value").value_name("VALUE").required(true))
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS")),
        )
        .subcommand(
            verb("hover", "Hover an element by aria ref or CSS selector")
                .arg(browser_tab_arg())
                .arg(option("ref", "REF"))
                .arg(option("selector", "CSS")),
        )
        .subcommand(
            verb("batch", "Run a JSON array of steps (stdin or --file) on the current tab")
                .arg(browser_tab_arg())
                .arg(option("file", "FILE").help("Steps file; default: stdin"))
                .arg(flag("continue").help("Keep going after a failing step"))
                .arg(option("final", "WHAT").value_parser(["snapshot", "screenshot"]))
                .arg(flag("close-opened").help("Close the tabs the batch opened after the final step"))
                .arg(flag("no-animate").help("Skip the activity cursor's glide between steps")),
        )
        .subcommand(verb("close", "Close the current tab").arg(browser_tab_arg()))
        .subcommand(verb("focus", "Select the tab and raise the window for the user").arg(browser_tab_arg()))
        // Fork (companion browser).
        .subcommand(
            verb("show", "Show a local HTML file in a sandboxed tab of your session; it reloads when the file changes")
                .arg(Arg::new("file").value_name("FILE.html").required(true).value_hint(ValueHint::FilePath))
                .arg(flag("allow-network").help("Let the page reach the network (blocked by default)"))
                .arg(flag("page-api").help("Give the page window.herdr.send to message you (companion only, not with --allow-network)"))
                .arg(flag("no-watch").help("Do not reload when the file changes"))
                .arg(flag("focus").help("Also show the tab and raise the window"))
                .arg(option("title", "TITLE")),
        )
        .subcommand(Command::new("status").about("Browser, sidecar, profiles, tabs and recent activity").arg(json_flag()))
        .subcommand(
            Command::new("log")
                .about("Browser activity, newest first")
                .arg(Arg::new("count").short('n').value_name("N").required(false))
                .arg(option("pane", "PANE_ID"))
                .arg(option("tab", "TAB"))
                .arg(json_flag()),
        )
        .subcommand(Command::new("start").about("Start a profile's browser now").arg(option("profile", "NAME")).arg(json_flag()))
        .subcommand(Command::new("stop").about("Close a profile's browser (or every running one)").arg(option("profile", "NAME")).arg(flag("all")).arg(json_flag()))
        // Fork (companion launcher): the companion browser herdr runs.
        .subcommand(
            Command::new("companion")
                .about("The companion browser herdr runs: status, start, stop, restart, focus, its log")
                .subcommand(Command::new("status").about("State, pid, uptime, restarts, version, last error").arg(json_flag()))
                .subcommand(Command::new("start").about("Start it (from a pane: in the background)").arg(json_flag()))
                .subcommand(Command::new("stop").about("Quit it (one started by hand is only detached)").arg(json_flag()))
                .subcommand(Command::new("restart").about("Stop, then start (applies an installed update; clears a give-up)").arg(json_flag()))
                .subcommand(Command::new("focus").about("Bring its window up (from a plain terminal: with the keyboard)").arg(json_flag()))
                .subcommand(Command::new("log").about("Its log").arg(option("lines", "N"))),
        )
        // Fork (sidecar health): restart herdr's browser driver.
        .subcommand(
            Command::new("sidecar")
                .about("herdr's browser driver (the Playwright sidecar)")
                .subcommand(Command::new("restart").about("Restart it now (the browsers and their tabs stay; the next call attaches again)").arg(json_flag())),
        )
        .subcommand(
            Command::new("profile")
                .about("List, create or delete browser profiles")
                .subcommand(Command::new("list").about("List profiles").arg(json_flag()))
                .subcommand(Command::new("create").about("Create a profile (--temp marks it temporary)").arg(Arg::new("name").value_name("NAME").required(true)).arg(flag("temp")))
                .subcommand(Command::new("delete").about("Move a profile to the Trash (not the default, not a running one)").arg(Arg::new("name").value_name("NAME").required(true))),
        )
        .subcommand(
            Command::new("setup")
                .about("Install the Playwright sidecar (npm ci) and register the MCP server for Claude Code and/or Codex")
                .arg(flag("claude").help("Register with Claude Code (user scope)"))
                .arg(flag("codex").help("Register in Codex's config.toml with the pane variables forwarded"))
                .arg(flag("shell").help("Only write the managed shell file and add one guarded line to ~/.zshrc (plain codex/claude in herdr+ panes → herdr agent wrap); plain setup never edits ~/.zshrc"))
                .arg(flag("remove").help("With --shell: take the line out of ~/.zshrc again"))
                .arg(flag("no-mcp"))
                .arg(option("node", "PATH"))
                .arg(flag("companion").help("Install the companion browser instead: its app files, Electron (asks before the ~115 MB download) and, on macOS, the herdr+ companion app"))
                .arg(flag("yes").help("With --companion: answer yes to the download")),
        )
        .subcommand(
            Command::new("wrap")
                .about("Alias of `herdr agent wrap` (older managed shell files call it)")
                .arg(Arg::new("agent").value_parser(["codex", "claude"]).required(true))
                .arg(Arg::new("args").num_args(0..).allow_hyphen_values(true).trailing_var_arg(true)),
        )
        .subcommand(
            Command::new("install-chromium")
                .about("Install a branded copy of a built Chromium.app (name, icon; ad-hoc signed) that \"auto\" finds first")
                .arg(Arg::new("app").value_name("CHROMIUM_APP").required(true))
                .arg(option("icon", "PNG|ICNS"))
                .arg(option("name", "NAME"))
                .arg(option("dest", "DIR")),
        )
        .subcommand(Command::new("doctor").about("Check the browser setup: executable, node, sidecar, MCP registration, server"))
        .subcommand(Command::new("mcp").about("Serve the browser tools over stdio MCP (started by Claude Code)"))
}

/// `herdr team` (fork teams).
fn team_command() -> Command {
    let group = || Arg::new("group").value_name("GROUP");
    let pane = || Arg::new("pane").value_name("PANE").required(true);
    Command::new("team")
        .about("Inspect and change teams (team groups of agents)")
        .long_about(
            "A team is a group whose agents work together: every agent started in it joins, is named after its role and may message its teammates. GROUP is a group id (w3), label or number; PANE a pane id (w3:p1). The command line acts as the user, so the changing commands do not run from a pane whose agent is running (agents use the agents_team tool).",
        )
        .subcommand(
            Command::new("list")
                .about("Show every team")
                .override_usage("herdr team list [--json]")
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("get")
                .about("Show a group's team (default: this pane's group)")
                .override_usage("herdr team get [GROUP] [--json]")
                .arg(group())
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("make")
                .about("Mark a group as a team; its agents join")
                .override_usage("herdr team make GROUP [--purpose TEXT] [--json]")
                .arg(group().required(true))
                .arg(option("purpose", "TEXT"))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("disband")
                .about("Unmark a team group (agents keep their names)")
                .override_usage("herdr team disband GROUP [--json]")
                .arg(group().required(true))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("purpose")
                .about("Set a team's purpose (empty text clears it)")
                .override_usage("herdr team purpose GROUP TEXT [--json]")
                .arg(group().required(true))
                .arg(Arg::new("text").value_name("TEXT").num_args(0..))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("role")
                .about("Set a member's role; its agent is renamed after it")
                .override_usage("herdr team role PANE ROLE [--json]")
                .arg(pane())
                .arg(Arg::new("role").value_name("ROLE").num_args(0..))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("join")
                .about("Add a pane to its group's team")
                .override_usage("herdr team join PANE [--role ROLE] [--json]")
                .arg(pane())
                .arg(option("role", "ROLE"))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("leave")
                .about("Remove a member (it is not auto-joined again)")
                .override_usage("herdr team leave PANE [--json]")
                .arg(pane())
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("hook")
                .about("Claude's per-turn team hook (reads the hook JSON on stdin; always exits 0)")
                .override_usage("herdr team hook"),
        )
}

fn news_command() -> Command {
    Command::new("news")
        .about("Run and inspect the AI news desk")
        .subcommand(
            Command::new("run")
                .about("Start a news run now")
                .override_usage("herdr news run")
                .long_about(
                    "Starts one run of the bundled news runner in the News tab of the first space (news.run): the tab is created when missing, the page viewer is quit when showing, and `python3 <home>/bin/news_run.py --home <home> --trigger manual` is typed into its shell. Refused while a run is in flight. Works whether or not [news] enabled is set; enabled only turns on the schedule.",
                ),
        )
        .subcommand(
            Command::new("status")
                .about("Show the news schedule, the run in flight and the last runs")
                .override_usage("herdr news status [--json]")
                .arg(json_flag())
                .long_about(
                    "Prints whether scheduled runs are on, the scheduled times and quiet hours, the news home, the News tab, the next scheduled run, the run in flight and the last five runs with their outcome, duration, cost, turns and edition (news.status).",
                ),
        )
        .subcommand(
            Command::new("log")
                .about("Show the last news runs from the run log")
                .override_usage("herdr news log [N] [--json]")
                .arg(Arg::new("count").value_name("N").required(false))
                .arg(json_flag())
                .long_about(
                    "Prints the newest N runs (default 10) from <home>/runs/index.jsonl, newest first, with the editor's summary and any validation errors. On a remote target (or when the home is not on this machine) the server's own history is shown instead (the newest 50, as news.status reports them).",
                ),
        )
        .subcommand(
            Command::new("open")
                .about("Focus the News tab, or show a past edition")
                .override_usage("herdr news open [--edition N]")
                .arg(
                    Arg::new("edition")
                        .long("edition")
                        .value_name("N")
                        .required(false),
                )
                .long_about(
                    "Focuses the News tab (news.open), creating it in the first space with the page viewer when it is gone. With --edition N the viewer is quit with `q` and reopened on that edition; refused while a run is in flight.",
                ),
        )
        .subcommand(
            Command::new("history")
                .about("List the published editions")
                .override_usage("herdr news history [--days N] [--json]")
                .arg(Arg::new("days").long("days").value_name("N").required(false))
                .arg(json_flag())
                .long_about(
                    "Lists every edition from <home>/editions/index.json, oldest first (news.history): number, local time, trigger, story count and whether the page changed. --days N keeps the last N local days.",
                ),
        )
        .subcommand(
            Command::new("times")
                .about("Show or set the local times of the scheduled runs")
                .override_usage("herdr news times [HH:MM ...] [--clear]")
                .arg(
                    Arg::new("times")
                        .value_name("HH:MM")
                        .num_args(0..)
                        .required(false),
                )
                .arg(Arg::new("clear").long("clear").action(ArgAction::SetTrue))
                .long_about(
                    "Without arguments lists news.times with the next run marked (news.get). With times, writes them to news.times in the config file, sorted and without duplicates, and reloads it (news.set_times); --clear empties the list, so no scheduled run starts while `enabled` stays as it is. Each time is a local 24-hour HH:MM.",
                ),
        )
        .subcommand(
            Command::new("enable")
                .about("Turn scheduled news runs on")
                .override_usage("herdr news enable")
                .long_about(
                    "Writes news.enabled = true to the config file and reloads it (news.set_enabled); the schedule starts from the next due slot.",
                ),
        )
        .subcommand(
            Command::new("disable")
                .about("Turn scheduled news runs off")
                .override_usage("herdr news disable")
                .long_about(
                    "Writes news.enabled = false to the config file and reloads it (news.set_enabled); `herdr news run` still works.",
                ),
        )
}

fn notes_command() -> Command {
    Command::new("notes")
        .about("Claude's SessionStart notes recall (the notes page is edited in the info pane)")
        .subcommand(
            Command::new("hook")
                .about("Claude's SessionStart notes recall hook (reads the hook JSON on stdin; always exits 0)")
                .override_usage("herdr notes hook"),
        )
}

/// Fork (external sources): `herdr message` for registered programs
/// (parsed by src/cli/message.rs; the spec gives help and completion).
fn message_command() -> Command {
    let source = || {
        option("as", "SOURCE")
            .required(true)
            .help("The [[messages.sources]] name this program is registered as")
    };
    let token_file = || {
        path_option("token-file", "PATH").help(
            "The source's token file (else HERDR_SOURCE_TOKEN_FILE, else the source's token_file, else <config dir>/sources/<source>.token)",
        )
    };
    let json =
        || json_flag().help("Print the result, or {code, message} for an error, as JSON on stdout");
    Command::new("message")
        .about("Message agents as a registered external source (programs outside herdr)")
        .long_about(super::message::USAGE)
        .after_long_help(super::message::EXIT_CODES)
        .subcommand(
            Command::new("send")
                .about("Message one of the source's targets as that source")
                .override_usage("herdr message send --as <source> --to <target> [--quiet] [--data <text|@file|->] [--text-file <path|->] [--token-file <path>] [--json] [<text>... | -]")
                .long_about("Messages an agent the source's `targets` list allows (an agent name, pane id, tab label or role:<role>, exactly as configured), labelled as the external source. Typed in when the agent is free, else queued for up to 2 h; --quiet stores it for a Claude agent's next prompt. A suspended agent is refused (target_suspended): show a card with `herdr message notify` instead. The text comes from the arguments, `-` (stdin) or --text-file; --data adds quoted untrusted content (text, @file or - for stdin). Refused inside herdr panes.")
                .after_long_help(super::message::EXIT_CODES)
                .arg(source())
                .arg(option("to", "TARGET").required(true).help("One entry of the source's targets"))
                .arg(flag("quiet").help("Store it for the agent's next prompt instead of typing it in (Claude agents)"))
                .arg(option("data", "TEXT|@FILE|-").help("Attached content, shown quoted as untrusted data (at most 4 KiB)"))
                .arg(path_option("text-file", "PATH|-").help("Read the text from a file, or - for stdin"))
                .arg(token_file())
                .arg(json())
                .arg(Arg::new("text").value_name("TEXT").num_args(0..).help("The message (at most 2 KiB); - reads stdin")),
        )
        .subcommand(
            Command::new("status")
                .about("Say what became of a message the source sent")
                .override_usage("herdr message status --as <source> [--token-file <path>] [--json] <id>")
                .long_about("Answers queued, stored, delivered, expired or failed (with the message log's own outcome and a reason) for a message id `herdr message send` printed, for up to a day.")
                .after_long_help(super::message::EXIT_CODES)
                .arg(source())
                .arg(token_file())
                .arg(json())
                .arg(required("id", "ID")),
        )
        .subcommand(
            Command::new("notify")
                .about("Show the user a card from the source")
                .override_usage("herdr message notify --as <source> --title <title> [--kind info|question|done|warning] [--token-file <path>] [--json] [<body>...]")
                .long_about("Shows the user a card labelled with the source until they dismiss it (a click dismisses it too). Counts against the source's budget and the card limits.")
                .after_long_help(super::message::EXIT_CODES)
                .arg(source())
                .arg(option("title", "TITLE").required(true).help("One line, at most 80 characters"))
                .arg(option("kind", "KIND").value_parser(["info", "question", "done", "warning"]).help("The card's accent (default info)"))
                .arg(token_file())
                .arg(json())
                .arg(Arg::new("body").value_name("BODY").num_args(0..).help("At most 3 lines and 280 characters")),
        )
        .subcommand(
            Command::new("token")
                .about("Create a source's token file, or rotate its token")
                .override_usage("herdr message token <source> [--rotate]")
                .long_about("Creates the token file of a source registered in config.toml (mode 600, its directory 700) and prints only its path; an existing file is kept unless --rotate replaces its token. The token itself is never printed.")
                .arg(required("source", "SOURCE"))
                .arg(flag("rotate").help("Replace the existing token")),
        )
}

fn session_command() -> Command {
    Command::new("session")
        .about("Manage named persistent sessions")
        .subcommand(Command::new("list").about("List sessions").arg(json_flag()))
        .subcommand(
            Command::new("attach")
                .about("Attach to a session")
                .arg(required("name", "NAME")),
        )
        .subcommand(
            Command::new("stop")
                .about("Stop a session")
                .arg(required("name", "NAME"))
                .arg(json_flag()),
        )
        .subcommand(
            Command::new("delete")
                .about("Delete a stopped session")
                .arg(required("name", "NAME"))
                .arg(json_flag()),
        )
}

fn integration_command() -> Command {
    Command::new("integration")
        .about("Manage built-in agent integrations")
        .subcommand(
            Command::new("install")
                .about("Install an integration")
                .arg(integration_target_arg()),
        )
        .subcommand(
            Command::new("uninstall")
                .about("Uninstall an integration")
                .arg(integration_target_arg()),
        )
        .subcommand(
            Command::new("status")
                .about("Show integration status")
                .arg(flag("outdated-only")),
        )
}

fn plugin_command() -> Command {
    super::plugin::command()
}

fn integration_target_arg() -> Arg {
    Arg::new("target")
        .value_name("TARGET")
        .required(true)
        .value_parser(integration_target_values())
}

fn integration_target_values() -> Vec<&'static str> {
    let mut values: Vec<&'static str> = crate::api::schema::IntegrationTarget::ALL
        .into_iter()
        .map(crate::integration::integration_target_label)
        .collect();
    values.extend_from_slice(crate::integration::EXPERIMENTAL_INTEGRATION_TARGET_LABELS);
    values
}

fn json_flag() -> Arg {
    flag("json")
}

fn help_flag() -> Arg {
    Arg::new("help")
        .short('h')
        .long("help")
        .action(ArgAction::SetTrue)
        .help("Show help")
}

fn flag(name: &'static str) -> Arg {
    Arg::new(name).long(name).action(ArgAction::SetTrue)
}

fn option(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value_name)
        .action(ArgAction::Set)
}

fn path_option(name: &'static str, value_name: &'static str) -> Arg {
    option(name, value_name).value_hint(ValueHint::AnyPath)
}

fn required(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name).value_name(value_name).required(true)
}

#[cfg(test)]
mod tests {
    use clap::{Arg, Command};

    fn command_path<'a>(cmd: &'a Command, path: &[&str]) -> &'a Command {
        let mut current = cmd;
        for name in path {
            current = current
                .get_subcommands()
                .find(|subcommand| subcommand.get_name() == *name)
                .unwrap_or_else(|| panic!("missing command path segment {name}"));
        }
        current
    }

    fn option_values(cmd: &Command, option: &str) -> Vec<String> {
        let arg = cmd
            .get_arguments()
            .find(|arg| arg.get_long() == Some(option))
            .unwrap_or_else(|| panic!("missing --{option}"));
        arg.get_value_parser()
            .possible_values()
            .into_iter()
            .flatten()
            .map(|value| value.get_name().to_string())
            .collect()
    }

    fn has_option(cmd: &Command, option: &str) -> bool {
        cmd.get_arguments()
            .any(|arg| arg.get_long() == Some(option))
    }

    fn option_arg<'a>(cmd: &'a Command, option: &str) -> &'a Arg {
        cmd.get_arguments()
            .find(|arg| arg.get_long() == Some(option))
            .unwrap_or_else(|| panic!("missing --{option}"))
    }

    fn argument<'a>(cmd: &'a Command, id: &str) -> &'a Arg {
        cmd.get_arguments()
            .find(|arg| arg.get_id() == id)
            .unwrap_or_else(|| panic!("missing argument {id}"))
    }

    fn collect_subcommand_paths(
        cmd: &Command,
        path: &mut Vec<String>,
        paths: &mut Vec<Vec<String>>,
    ) {
        for subcommand in cmd.get_subcommands() {
            path.push(subcommand.get_name().to_string());
            paths.push(path.clone());
            collect_subcommand_paths(subcommand, path, paths);
            path.pop();
        }
    }

    fn assert_command_descriptions(cmd: &Command, path: &mut Vec<String>) {
        if !path.is_empty() {
            assert!(
                cmd.get_about().is_some(),
                "missing completion description for {}",
                path.join(" ")
            );
        }
        for subcommand in cmd.get_subcommands() {
            path.push(subcommand.get_name().to_string());
            assert_command_descriptions(subcommand, path);
            path.pop();
        }
    }

    #[test]
    fn spec_describes_all_completion_commands() {
        let cmd = super::command();
        assert_command_descriptions(&cmd, &mut Vec::new());
    }

    #[test]
    fn spec_passes_clap_invariants() {
        super::command().debug_assert();
    }

    #[test]
    fn every_spec_subcommand_renders_short_and_long_help() {
        let mut paths = Vec::new();
        collect_subcommand_paths(&super::command(), &mut Vec::new(), &mut paths);

        for path in paths {
            for flag in ["-h", "--help"] {
                let mut args = vec!["herdr".to_string()];
                args.extend(path.iter().cloned());
                args.push(flag.to_string());
                let mut output = Vec::new();
                assert!(
                    super::write_requested_help(&args, &mut output, || {}).unwrap(),
                    "help was not handled for herdr {} {flag}",
                    path.join(" ")
                );
                let output = String::from_utf8(output).unwrap();
                assert!(
                    output.contains(&format!("Usage: herdr {}", path.join(" "))),
                    "unexpected help for herdr {}: {output}",
                    path.join(" ")
                );
            }
        }
    }

    #[test]
    fn spec_includes_completion_alias_and_shells() {
        let cmd = super::command();
        let completion = command_path(&cmd, &["completion"]);
        assert!(completion
            .get_all_aliases()
            .any(|alias| alias == "completions"));
        let shells = completion
            .get_arguments()
            .find(|arg| arg.get_id() == "shell")
            .unwrap()
            .get_value_parser()
            .possible_values()
            .unwrap()
            .map(|value| value.get_name().to_string())
            .collect::<Vec<_>>();
        assert!(shells.contains(&"zsh".to_string()));
        assert!(shells.contains(&"fish".to_string()));
    }

    #[test]
    fn spec_matches_all_integration_targets() {
        let cmd = super::command();
        let install = command_path(&cmd, &["integration", "install"]);
        let mut expected: Vec<String> = crate::api::schema::IntegrationTarget::ALL
            .map(crate::integration::integration_target_label)
            .map(str::to_string)
            .to_vec();
        expected.extend(
            crate::integration::EXPERIMENTAL_INTEGRATION_TARGET_LABELS
                .iter()
                .map(|label| (*label).to_string()),
        );
        assert_eq!(
            argument(install, "target")
                .get_value_parser()
                .possible_values()
                .unwrap()
                .map(|value| value.get_name().to_string())
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn spec_marks_runtime_required_options_as_required() {
        for (path, options) in [
            (&["workspace", "report-metadata"][..], &["source"][..]),
            (&["pane", "neighbor"][..], &["direction"][..]),
            (&["pane", "focus"][..], &["direction"][..]),
            (&["pane", "resize"][..], &["direction"][..]),
            (&["pane", "report-agent"][..], &["source", "agent"][..]),
            (
                &["pane", "report-agent-session"][..],
                &["source", "agent"][..],
            ),
            (&["pane", "release-agent"][..], &["source", "agent"][..]),
            (&["pane", "report-metadata"][..], &["source"][..]),
        ] {
            let cmd = command_path(&super::command(), path).clone();
            for option in options {
                assert!(
                    option_arg(&cmd, option).is_required_set(),
                    "herdr {} --{option} should be required",
                    path.join(" ")
                );
            }
        }
    }

    #[test]
    fn agent_prompt_until_requires_wait() {
        let error = super::command()
            .try_get_matches_from([
                "herdr", "agent", "prompt", "reviewer", "hello", "--until", "idle",
            ])
            .unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn agent_rename_requires_exactly_one_name_or_clear() {
        for valid in [
            &["herdr", "agent", "rename", "reviewer", "worker"][..],
            &["herdr", "agent", "rename", "reviewer", "--clear"][..],
        ] {
            assert!(super::command().try_get_matches_from(valid).is_ok());
        }
        for invalid in [
            &["herdr", "agent", "rename", "reviewer"][..],
            &["herdr", "agent", "rename", "reviewer", "worker", "--clear"][..],
        ] {
            assert!(super::command().try_get_matches_from(invalid).is_err());
        }

        let mut help = Vec::new();
        super::write_requested_help(
            &[
                "herdr".to_string(),
                "agent".to_string(),
                "rename".to_string(),
                "--help".to_string(),
            ],
            &mut help,
            || {},
        )
        .unwrap();
        assert!(String::from_utf8(help)
            .unwrap()
            .contains("Usage: herdr agent rename <TARGET> <NAME>|--clear"));
    }

    #[test]
    fn worktree_json_compatibility_flag_stays_out_of_public_help() {
        let cmd = super::command();
        for subcommand in ["list", "create", "open", "remove"] {
            let worktree_command = command_path(&cmd, &["worktree", subcommand]);
            assert!(option_arg(worktree_command, "json").is_hide_set());
            assert!(
                !worktree_command
                    .clone()
                    .render_long_help()
                    .to_string()
                    .contains("--json"),
                "herdr worktree {subcommand} should not advertise --json"
            );
        }
    }

    #[test]
    fn spec_includes_nested_plugin_pane_open_options() {
        let cmd = super::command();
        let open = command_path(&cmd, &["plugin", "pane", "open"]);
        assert!(open
            .get_arguments()
            .any(|arg| arg.get_long() == Some("entrypoint")));
        assert!(option_values(open, "placement").contains(&"zoomed".to_string()));
    }

    #[test]
    fn spec_keeps_agent_wait_status_free() {
        let cmd = super::command();
        let wait = command_path(&cmd, &["agent", "wait"]);
        assert!(!has_option(wait, "status"));
        assert_eq!(
            option_values(wait, "until"),
            ["idle", "working", "blocked", "done", "unknown", "suspended"]
        );
        assert!(has_option(wait, "timeout"));
    }

    #[test]
    fn spec_matches_refactored_agent_and_pane_commands() {
        let cmd = super::command();
        assert!(cmd
            .get_subcommands()
            .all(|subcommand| subcommand.get_name() != "wait"));

        let agent = command_path(&cmd, &["agent"]);
        assert!(agent
            .get_subcommands()
            .any(|subcommand| subcommand.get_name() == "send-keys"));
        assert!(agent
            .get_subcommands()
            .any(|subcommand| subcommand.get_name() == "wait"));
        assert!(agent
            .get_subcommands()
            .all(|subcommand| subcommand.get_name() != "send"));

        let pane = command_path(&cmd, &["pane"]);
        assert!(pane
            .get_subcommands()
            .any(|subcommand| subcommand.get_name() == "wait-output"));
    }

    #[test]
    fn spec_includes_pane_read_raw_flag() {
        let cmd = super::command();
        let pane_read = command_path(&cmd, &["pane", "read"]);
        assert!(has_option(pane_read, "raw"));
    }

    #[test]
    fn spec_matches_pane_split_direction_flag() {
        let cmd = super::command();
        let pane_split = command_path(&cmd, &["pane", "split"]);
        assert!(has_option(pane_split, "direction"));
        assert!(!has_option(pane_split, "split"));
        assert_eq!(option_values(pane_split, "direction"), ["right", "down"]);
    }

    #[test]
    fn spec_models_agent_start_target_and_trailing_args() {
        let cmd = super::command();
        let agent_start = command_path(&cmd, &["agent", "start"]);
        assert!(has_option(agent_start, "kind"));
        assert_eq!(
            option_values(agent_start, "kind"),
            crate::detect::Agent::ALL
                .map(crate::detect::agent_label)
                .map(str::to_string)
        );
        assert!(has_option(agent_start, "pane"));
        for legacy in ["cwd", "workspace", "tab", "split", "focus", "env", "argv"] {
            assert!(!has_option(agent_start, legacy), "legacy option --{legacy}");
        }
        assert!(agent_start
            .get_arguments()
            .any(|arg| arg.get_id() == "agent_args"));
    }

    #[test]
    fn spec_models_fork_agent_wrap_and_notify() {
        let cmd = super::command();
        let wrap = command_path(&cmd, &["agent", "wrap"]);
        assert!(has_option(wrap, "print"));
        assert!(wrap.get_arguments().any(|arg| arg.get_id() == "args"));
        let notify = command_path(&cmd, &["agent", "notify"]);
        assert!(has_option(notify, "body"));
        assert_eq!(
            option_values(notify, "kind"),
            ["info", "question", "done", "warning"]
        );
        command_path(&cmd, &["browser", "wrap"]);
    }

    #[test]
    fn spec_models_agent_suspend_and_activate_targets() {
        let cmd = super::command();
        for name in ["suspend", "activate", "restart", "handoff", "cd"] {
            let command = command_path(&cmd, &["agent", name]);
            let target = command
                .get_arguments()
                .find(|arg| arg.get_id() == "target")
                .unwrap_or_else(|| panic!("agent {name} is missing its TARGET argument"));
            assert!(target.is_required_set(), "agent {name} target is optional");
            assert!(!has_option(command, "pane"), "agent {name} takes no --pane");
            assert!(!has_option(command, "kind"), "agent {name} takes no --kind");
        }
        let agent_wait = command_path(&cmd, &["agent", "wait"]);
        assert!(option_values(agent_wait, "until").contains(&"suspended".to_string()));
    }

    #[test]
    fn spec_models_tab_color_values() {
        let cmd = super::command();
        let color = command_path(&cmd, &["tab", "color"]);
        let values: Vec<String> = color
            .get_arguments()
            .find(|arg| arg.get_id() == "color")
            .expect("tab color takes a COLOR argument")
            .get_value_parser()
            .possible_values()
            .into_iter()
            .flatten()
            .map(|value| value.get_name().to_string())
            .collect();
        let mut expected: Vec<String> = crate::api::schema::TabColor::ALL
            .iter()
            .map(|color| color.name().to_string())
            .collect();
        expected.push("none".into());
        assert_eq!(values, expected);
    }

    #[test]
    fn spec_models_tab_closed_and_reopen() {
        let cmd = super::command();
        let closed = command_path(&cmd, &["tab", "closed"]);
        assert!(has_option(closed, "json"));
        let reopen = command_path(&cmd, &["tab", "reopen"]);
        assert!(reopen
            .get_arguments()
            .any(|arg| arg.get_id() == "session" && arg.is_required_set()));
    }

    #[test]
    fn spec_models_team_verbs() {
        let cmd = super::command();
        let team = command_path(&cmd, &["team"]);
        let mut verbs: Vec<_> = team.get_subcommands().map(|c| c.get_name()).collect();
        verbs.sort_unstable();
        assert_eq!(
            verbs,
            ["disband", "get", "hook", "join", "leave", "list", "make", "purpose", "role"]
        );
        assert!(has_option(command_path(&cmd, &["team", "make"]), "purpose"));
        assert!(has_option(command_path(&cmd, &["team", "join"]), "role"));
        assert!(argument(command_path(&cmd, &["team", "leave"]), "pane").is_required_set());
    }

    #[test]
    fn spec_models_news_run_status_and_log() {
        let cmd = super::command();
        assert!(command_path(&cmd, &["news", "run"])
            .get_arguments()
            .next()
            .is_none());
        assert!(has_option(command_path(&cmd, &["news", "status"]), "json"));
        let log = command_path(&cmd, &["news", "log"]);
        assert!(has_option(log, "json"));
        assert!(log
            .get_arguments()
            .any(|arg| arg.get_id() == "count" && !arg.is_required_set()));
    }

    #[test]
    fn spec_models_news_open_history_enable_and_disable() {
        let cmd = super::command();
        assert!(has_option(command_path(&cmd, &["news", "open"]), "edition"));
        let history = command_path(&cmd, &["news", "history"]);
        assert!(has_option(history, "days"));
        assert!(has_option(history, "json"));
        for name in ["enable", "disable"] {
            assert!(command_path(&cmd, &["news", name])
                .get_arguments()
                .next()
                .is_none());
        }
    }

    #[test]
    fn spec_models_news_times() {
        let cmd = super::command();
        let times = command_path(&cmd, &["news", "times"]);
        assert!(has_option(times, "clear"));
        assert!(times
            .get_arguments()
            .any(|arg| arg.get_id() == "times" && !arg.is_required_set()));
    }

    #[test]
    fn spec_models_notes_verbs() {
        let cmd = super::command();
        let notes = command_path(&cmd, &["notes"]);
        let verbs: Vec<&str> = notes.get_subcommands().map(|sub| sub.get_name()).collect();
        assert_eq!(verbs, ["hook"]);
        assert!(cmd
            .get_subcommands()
            .all(|sub| sub.get_name() != "checkpoint"));
    }

    #[test]
    fn spec_models_browser_verbs_and_lifecycle() {
        let cmd = super::command();
        let open = command_path(&cmd, &["browser", "open"]);
        assert!(open
            .get_arguments()
            .any(|arg| arg.get_id() == "url" && arg.is_required_set()));
        assert!(has_option(open, "profile"));
        assert!(has_option(open, "json"));
        let read = command_path(&cmd, &["browser", "read"]);
        assert!(has_option(read, "offset"));
        assert!(has_option(read, "format"));
        assert!(read
            .get_arguments()
            .any(|arg| arg.get_id() == "tab" && !arg.is_required_set()));
        assert!(has_option(command_path(&cmd, &["browser", "wait"]), "text"));
        assert!(has_option(command_path(&cmd, &["browser", "log"]), "pane"));
        assert!(has_option(
            command_path(&cmd, &["browser", "setup"]),
            "node"
        ));
        assert!(has_option(command_path(&cmd, &["browser", "click"]), "ref"));
        assert!(command_path(&cmd, &["browser", "type"])
            .get_arguments()
            .any(|arg| arg.get_id() == "text" && arg.is_required_set()));
        assert!(has_option(
            command_path(&cmd, &["browser", "batch"]),
            "file"
        ));
        command_path(&cmd, &["browser", "profile", "delete"]);
        command_path(&cmd, &["browser", "mcp"]);
        command_path(&cmd, &["browser", "doctor"]);
        // Fork (companion launcher)
        for verb in ["status", "start", "stop", "restart", "focus", "log"] {
            command_path(&cmd, &["browser", "companion", verb]);
        }
        // Fork (sidecar health)
        command_path(&cmd, &["browser", "sidecar", "restart"]);
        assert!(has_option(
            command_path(&cmd, &["browser", "setup"]),
            "companion"
        ));
    }

    #[test]
    fn spec_models_tab_remind_values() {
        let cmd = super::command();
        let values = |path: &[&str], id: &str| -> Vec<String> {
            command_path(&cmd, path)
                .get_arguments()
                .find(|arg| arg.get_id() == id)
                .expect("argument")
                .get_value_parser()
                .possible_values()
                .into_iter()
                .flatten()
                .map(|value| value.get_name().to_string())
                .collect()
        };
        let mut expected = vec!["off".to_string()];
        expected.extend(
            crate::api::schema::TabRemindInterval::ALL
                .iter()
                .map(|interval| interval.name().to_string()),
        );
        assert_eq!(values(&["tab", "remind"], "every"), expected);
        assert_eq!(values(&["tab", "important"], "state"), ["on", "off"]);
        assert_eq!(values(&["tab", "dnd"], "state"), ["on", "off"]);
        for verb in ["mute", "unmute", "dnd"] {
            assert!(command_path(&cmd, &["tab", verb])
                .get_arguments()
                .any(|arg| arg.get_id() == "target"));
        }
    }

    #[test]
    fn spec_models_agent_transcripts_as_a_local_listing() {
        let cmd = super::command();
        let transcripts = command_path(&cmd, &["agent", "transcripts"]);
        assert!(
            !transcripts
                .get_arguments()
                .any(|arg| arg.get_id() == "target"),
            "agent transcripts takes no target"
        );
        assert!(has_option(transcripts, "json"));
        assert!(!has_option(transcripts, "pane"));
        assert!(long_help(&["agent", "transcripts"]).contains("agent-transcripts/"));
    }

    fn long_help(path: &[&str]) -> String {
        let mut args = vec!["herdr".to_string()];
        args.extend(path.iter().map(|segment| segment.to_string()));
        args.push("--help".to_string());
        let mut output = Vec::new();
        assert!(
            super::write_requested_help(&args, &mut output, || {}).unwrap(),
            "help was not handled for herdr {}",
            path.join(" ")
        );
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn agent_resources_appear_on_command_groups_but_not_leaf_commands() {
        for group in ["agent", "pane", "workspace", "terminal"] {
            let help = long_help(&[group]);
            assert!(
                help.contains(super::super::AGENT_HELP_FOOTER),
                "herdr {group} is missing agent resources: {help}"
            );
        }

        let leaf = long_help(&["agent", "wait"]);
        assert!(
            !leaf.contains(super::super::AGENT_HELP_FOOTER),
            "leaf help should stay focused: {leaf}"
        );
    }

    #[test]
    fn next_step_hints_render_without_replacing_existing_after_help() {
        let agent_start = long_help(&["agent", "start"]);
        assert!(
            agent_start.contains("The pane must be at its interactive shell prompt."),
            "agent start dropped its existing after_help: {agent_start}"
        );
        assert!(
            agent_start.contains("next: herdr agent prompt <TARGET> <TEXT> --wait"),
            "agent start is missing its next-step hint: {agent_start}"
        );

        let pane_send_text = long_help(&["pane", "send-text"]);
        assert!(
            pane_send_text.contains(
                "next: herdr pane run <PANE_ID> <COMMAND> sends text and Enter in one call"
            ),
            "pane send-text is missing its next-step hint: {pane_send_text}"
        );
    }

    #[test]
    fn completion_generation_succeeds_for_every_supported_shell() {
        for shell in [
            clap_complete::Shell::Bash,
            clap_complete::Shell::Elvish,
            clap_complete::Shell::Fish,
            clap_complete::Shell::PowerShell,
            clap_complete::Shell::Zsh,
        ] {
            let mut cmd = super::command();
            let mut output = Vec::new();
            clap_complete::generate(shell, &mut cmd, "herdr", &mut output);
            assert!(!output.is_empty(), "empty {shell:?} completion output");
        }
    }
}
