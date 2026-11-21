pub struct Command {
    pub usage: &'static str,
    pub what: &'static str,
    pub control: bool,
    pub settles: bool,
}

const fn read(usage: &'static str, what: &'static str) -> Command {
    Command {
        usage,
        what,
        control: false,
        settles: false,
    }
}

const fn change(usage: &'static str, what: &'static str) -> Command {
    Command {
        usage,
        what,
        control: true,
        settles: false,
    }
}

const fn steer(usage: &'static str, what: &'static str) -> Command {
    Command {
        usage,
        what,
        control: true,
        settles: true,
    }
}

pub const COMMANDS: &[Command] = &[
    read(
        "pair [CODE]",
        "pair this PC with the code shown at boot when developer mode turned on",
    ),
    read("ping", "check the connection and the pairing"),
    read("machines", "list the machines this PC is paired with"),
    read(
        "wait [--timeout S]",
        "wait until the machine answers (after a reboot)",
    ),
    read("state", "the app state as JSON: screen, popup, playback"),
    read(
        "tree [--find TEXT] [--targets] [--json]",
        "visible UI elements with screen bounds; --targets lists only what can be tapped, named by the text inside",
    ),
    read(
        "shot [-o FILE] [--scale S]",
        "save a screenshot (default .local/shots/) and print its path",
    ),
    read(
        "until COND... [--timeout S]",
        "wait until every condition holds (default 10 s); see CONDITIONS",
    ),
    read("expect COND...", "fail unless every condition holds now"),
    read(
        "logs [-f] [--since S|last] [--source app,journal] [--errors] [--grep TEXT]",
        "the log report; --since S: lines from the last S seconds, timed; last: since this PC's previous command; -f follows",
    ),
    read(
        "events [--json] [--no-logs] [--until KIND] [--timeout S]",
        "stream changes as they happen: screen, popup, playback, problem log lines, crashes, app up/down",
    ),
    read(
        "crashes [ID]",
        "app crashes devd saw (reason, last state, log); one in full with ID",
    ),
    read(
        "perf [--window S] [--watch]",
        "CPU, memory, wakeups and repaints over a window (default 1 s)",
    ),
    read(
        "idle [--secs S] [--max-cpu P] [--max-wakeups N]",
        "fail unless the app is idle: no repaints, no video draws, little CPU and few wakeups (default 10 s)",
    ),
    read(
        "run FILE [--var NAME=VALUE]...",
        "run a flow: one dev command per line, # comments, ${NAME} variables, sleep S; stops at the first failure with a screenshot, the state and the logs",
    ),
    read(
        "control on|off|status",
        "Remote control: on asks on the device unless it is on already",
    ),
    steer(
        "key CHORD... [--repeat N]",
        "e.g. down, ret, esc, ctrl+a, playpause",
    ),
    steer(
        "pad BUTTON...",
        "virtual gamepad: a b x y lb rb lt rt start select up down left right; a+ holds a, a- lets it go",
    ),
    steer("type TEXT", "typed through the app, any layout"),
    steer(
        "click X Y|LABEL [--right] [--double]",
        "mouse; LABEL is matched against `tree`",
    ),
    steer("tap X Y|LABEL", "touch"),
    steer("hold X Y|LABEL [--ms N]", "long press"),
    steer(
        "drag X1 Y1 X2 Y2 [--ms N]",
        "mouse drag; swipe takes the same with touch",
    ),
    steer("swipe X1 Y1 X2 Y2 [--ms N]", "touch swipe"),
    steer(
        "scroll DY [--dx DX] [--at X Y]",
        "wheel; positive DY is down",
    ),
    steer(
        "input JSON",
        "raw input steps, see crates/devd/src/remote.rs",
    ),
    steer(
        "player play PATH|URL | pause | resume | toggle | seek S|+S|-S | audio ID|off | sub ID|off",
        "control playback",
    ),
    steer("restart", "restart the app and wait for the new one"),
    change(
        "exec CMD...",
        "run as root, print the output, fail on non-zero",
    ),
    change("reboot | poweroff", "the whole machine"),
    change(
        "push [--bundle DIR] [--advertise HOST]",
        "install dist/update, reboot into it and wait until the trial boot is kept",
    ),
    change(
        "push-app [--bin FILE]",
        "build mio and swap it in RAM; reverts if it does not start",
    ),
    change("revert-app", "go back to the image's mio"),
    change(
        "push-devd [--bin FILE]",
        "build mio-devd and swap it in RAM",
    ),
    change("revert-devd", "go back to the image's mio-devd"),
    change(
        "put LOCAL REMOTE [--mode 755]",
        "write a file on the machine (RAM)",
    ),
    change("files", "list files written with put"),
    change(
        "revert-files [PATH]",
        "put back what put replaced (all, or one path)",
    ),
    change(
        "snapshot list | save NAME [--replace] | restore NAME | delete NAME",
        "the profile of this machine; restore keeps .before-restore",
    ),
    change(
        "fault net-off|dns-off|slow-net [MS]|usb-pull|disk-full [FREE_MIB] [--for S]",
        "break something on purpose; undone after --for seconds (default 60, 0 = until cleared); devd stays reachable",
    ),
    change(
        "faults [clear [KIND]]",
        "list the faults that are on, or undo them",
    ),
];

pub const CONDITIONS: &str = "Conditions (until, expect) look at `state`:
  screen=Settings          a field equals a value (also !=, >, <, >=, <=)
  playing.position>5       dotted paths reach into the JSON
  modal.title~pair         ~ is case-insensitive contains
  modal  !modal  playing   a field is set (or, with !, not set)
  text:Skip opening        something on screen is labelled so (!text: for gone)
  up  down                 the app answers (or not)";

pub fn text() -> String {
    let mut out = String::from(
        "Usage: cargo x dev [--host HOST[:PORT]|vm] [--shot] [-q] [--no-settle] <command>\n\n",
    );
    let mut section = |title: &str, pick: &dyn Fn(&Command) -> bool| {
        out.push_str(title);
        out.push('\n');
        for c in COMMANDS.iter().filter(|c| pick(c)) {
            out.push_str(&format!("  {}\n      {}\n", c.usage, c.what));
        }
        out.push('\n');
    };
    section("Read only:", &|c| !c.control);
    section(
        "With Remote control on (Settings, About; or `control on`):",
        &|c| c.control,
    );
    out.push_str(CONDITIONS);
    out.push_str(
        "\n\nSteering commands wait until the screen settles and print the state in one line;
-q skips the line, --no-settle skips the wait, --shot also saves a screenshot.
The host defaults to the last real machine used, then mio.local; `--host vm` is the
VM from `cargo x vm --dev`. Pairings are kept in .local/dev/pairings.json
(MIO_DEV_PAIRINGS changes it). `help --json` prints this as JSON.",
    );
    out
}

pub fn json() -> serde_json::Value {
    serde_json::json!({
        "usage": "cargo x dev [--host HOST[:PORT]|vm] [--shot] [-q] [--no-settle] <command>",
        "commands": COMMANDS.iter().map(|c| serde_json::json!({
            "usage": c.usage,
            "what": c.what,
            "needs_remote_control": c.control,
            "settles_and_prints_state": c.settles,
        })).collect::<Vec<_>>(),
        "conditions": CONDITIONS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_listed_once() {
        let mut names: Vec<&str> = COMMANDS
            .iter()
            .map(|c| c.usage.split_whitespace().next().unwrap())
            .collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before);
        assert!(text().contains("revert-devd"));
        assert_eq!(json()["commands"].as_array().unwrap().len(), COMMANDS.len());
    }
}
