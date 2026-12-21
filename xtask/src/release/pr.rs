use super::{git, github};
use serde_json::Value;
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

pub(super) fn branch(tag: &str) -> String {
    format!("release/{tag}")
}

fn subject(tag: &str) -> String {
    format!("chore: release {tag}")
}

pub(super) fn notes_path(tag: &str) -> PathBuf {
    crate::root()
        .join(".local/release")
        .join(format!("{tag}.md"))
}

pub(super) fn save_notes(tag: &str, body: &str) -> Result<(), String> {
    let path = notes_path(tag);
    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    fs::create_dir_all(path.parent().unwrap())
        .and_then(|()| fs::write(&path, format!("{}\n", body.trim())))
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) fn load_notes(tag: &str) -> Result<String, String> {
    let path = notes_path(tag);
    fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn gh(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut child = Command::new("gh")
        .current_dir(crate::root())
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("GitHub CLI unavailable: {e}"))?;
    let written = child
        .stdin
        .take()
        .unwrap()
        .write_all(input.unwrap_or_default().as_bytes());
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    written.map_err(|e| format!("cannot write to gh: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub(super) fn find(repo: &str, tag: &str) -> Result<Option<Value>, String> {
    let list = gh(
        &[
            "pr",
            "list",
            "--repo",
            repo,
            "--head",
            &branch(tag),
            "--base",
            "master",
            "--state",
            "all",
            "--json",
            "number,state,url,headRefOid,isCrossRepository",
        ],
        None,
    )?;
    let list: Vec<Value> = serde_json::from_str(&list).map_err(|e| e.to_string())?;
    Ok(list.into_iter().find(|pr| pr["isCrossRepository"] != true))
}

fn open_release(list: &[Value]) -> Option<&str> {
    list.iter()
        .find(|pr| {
            pr["isCrossRepository"] != true
                && pr["headRefName"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("release/v"))
        })
        .and_then(|pr| pr["url"].as_str())
}

pub(super) fn ensure_none_open(repo: &str) -> Result<(), String> {
    let list = gh(
        &[
            "pr",
            "list",
            "--repo",
            repo,
            "--base",
            "master",
            "--state",
            "open",
            "--limit",
            "100",
            "--json",
            "url,headRefName,isCrossRepository",
        ],
        None,
    )?;
    let list: Vec<Value> = serde_json::from_str(&list).map_err(|e| e.to_string())?;
    match open_release(&list) {
        Some(url) => Err(format!(
            "a release pull request is already open: {url}\nMerge or close it first"
        )),
        None => Ok(()),
    }
}

pub(super) fn confirm_base(
    remote: &str,
    head: &str,
    master: &str,
    scripted: bool,
) -> Result<(), String> {
    if head == master {
        return Ok(());
    }
    let short = |sha: &str| sha.chars().take(10).collect::<String>();
    let difference = format!(
        "HEAD {} differs from {remote}/master {}",
        short(head),
        short(master)
    );
    if scripted || !io::stdin().is_terminal() {
        return Err(format!(
            "{difference}; check out {remote}/master or run interactively to confirm"
        ));
    }
    println!("{difference}. Release from HEAD anyway? [y/N]");
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        return Err("release cancelled".into());
    }
    Ok(())
}

pub(super) fn ensure_free(remote: Option<&str>, tag: &str) -> Result<(), String> {
    let branch = branch(tag);
    if git(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("refs/heads/{branch}"),
    ])
    .is_ok()
    {
        return Err(format!(
            "{branch} already exists. Use cargo x release resume {tag}, or delete it with git branch -D {branch}"
        ));
    }
    if let Some(remote) = remote
        && !git(&["ls-remote", "--heads", remote, &branch])?.is_empty()
    {
        return Err(format!(
            "{remote}/{branch} is left from an earlier attempt. Delete it with git push {remote} --delete {branch}"
        ));
    }
    Ok(())
}

pub(super) fn create_branch(tag: &str, head: &str) -> Result<(), String> {
    let commit = git(&[
        "commit-tree",
        &format!("{head}^{{tree}}"),
        "-p",
        head,
        "-m",
        &subject(tag),
    ])?;
    git(&["branch", "--no-track", &branch(tag), &commit])?;
    Ok(())
}

pub(super) fn resumable(tag: &str, head: &str) -> Result<(), String> {
    let branch = branch(tag);
    let reference = format!("refs/heads/{branch}");
    if git(&["rev-parse", "--verify", &format!("{reference}^")])? != head
        || git(&["log", "-1", "--format=%s", &reference])? != subject(tag)
    {
        return Err(format!("resume requires {branch} to be cut from HEAD"));
    }
    Ok(())
}

pub(super) fn open(repo: &str, remote: &str, tag: &str, body: &str) -> Result<String, String> {
    let branch = branch(tag);
    git(&["push", "--set-upstream", remote, &branch])?;
    gh(
        &[
            "pr",
            "create",
            "--repo",
            repo,
            "--base",
            "master",
            "--head",
            &branch,
            "--title",
            &format!("Mio {tag}"),
            "--body-file",
            "-",
        ],
        Some(body),
    )
}

pub(super) fn published(repo: &str, tag: &str) -> Result<String, String> {
    let release = github::api(repo, &format!("releases/tags/{tag}"))?;
    if release["draft"] != false {
        return Err("the release is still a draft".into());
    }
    Ok(release["html_url"].as_str().unwrap_or(tag).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_our_own_release_branches_count_as_open() {
        let list = [
            json!({"url":"a","headRefName":"feat/x","isCrossRepository":false}),
            json!({"url":"b","headRefName":"release/v1.0.0","isCrossRepository":true}),
        ];
        assert_eq!(open_release(&list), None);
        let ours = [json!({"url":"c","headRefName":"release/v1.0.0","isCrossRepository":false})];
        assert_eq!(open_release(&ours), Some("c"));
    }
}
