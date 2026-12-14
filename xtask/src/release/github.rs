use serde_json::Value;
use std::{process::Command, time::Duration};

pub(super) fn repository(url: &str) -> Option<&str> {
    let repo = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?
    .trim_end_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let (owner, name) = repo.split_once('/')?;
    [owner, name]
        .iter()
        .all(|part| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        .then_some(repo)
}

pub(super) fn api(repo: &str, path: &str) -> Result<Value, String> {
    let output = Command::new("gh")
        .args([
            "api",
            "--hostname",
            "github.com",
            &format!("repos/{repo}/{path}"),
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .output()
        .map_err(|e| format!("GitHub CLI unavailable: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
}

pub(super) fn readiness(repo: &str) -> Result<String, String> {
    let workflow = api(repo, "actions/workflows/release.yml")?;
    let state = workflow["state"].as_str().unwrap_or("unknown");
    let signing = match api(repo, "environments/release") {
        Ok(env)
            if env["protection_rules"]
                .as_array()
                .is_some_and(|rules| rules.iter().any(|r| r["type"] == "required_reviewers")) =>
        {
            "approval required"
        }
        Ok(_) => "missing approval rule",
        Err(_) => "approval rule unavailable",
    };
    Ok(format!("Workflow {state}  ·  Signing {signing}"))
}

fn matching_run<'a>(runs: &'a Value, tag: &str, head: &str) -> Option<&'a Value> {
    runs["workflow_runs"]
        .as_array()?
        .iter()
        .find(|r| r["head_branch"] == tag && r["head_sha"] == head && r["event"] == "push")
}

fn progress(run: &Value, jobs: &Value) -> String {
    let mut lines = vec![format!(
        "Release  {}",
        run["status"].as_str().unwrap_or("?")
    )];
    if run["status"] == "waiting"
        || jobs["jobs"].as_array().is_some_and(|jobs| {
            jobs.iter()
                .any(|j| j["name"] == "sign" && j["status"] == "waiting")
        })
    {
        lines.push(
            "Waiting for environment approval. Review the signing job in GitHub Actions.".into(),
        );
    }
    for job in jobs["jobs"].as_array().into_iter().flatten() {
        let status = job["conclusion"]
            .as_str()
            .or_else(|| job["status"].as_str())
            .unwrap_or("unknown");
        let step = job["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["status"] == "in_progress")
            .and_then(|s| s["name"].as_str())
            .unwrap_or("");
        lines.push(format!(
            "  {status:12} {}  {step}",
            job["name"].as_str().unwrap_or("?")
        ));
    }
    lines.join("\n")
}

pub(super) fn origin() -> Result<String, String> {
    let url = super::git(&["remote", "get-url", "--push", "origin"])?;
    repository(&url)
        .map(str::to_owned)
        .ok_or("origin is not a github.com repository".into())
}

pub(super) fn history(repo: &str) -> Result<Vec<String>, String> {
    let releases = api(repo, "releases?per_page=30")?;
    let runs = api(
        repo,
        "actions/workflows/release.yml/runs?event=push&per_page=100",
    )?;
    let mut pages = vec![];
    for release in releases.as_array().ok_or("invalid release history")? {
        let Some(tag) = release["tag_name"].as_str() else {
            continue;
        };
        let Ok(v) = super::version(tag) else { continue };
        let status = runs["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["head_branch"] == tag)
            .and_then(|r| r["conclusion"].as_str().or_else(|| r["status"].as_str()))
            .unwrap_or("unknown");
        let files = super::artifacts::assets(release)?;
        let size = |name: &str| {
            files
                .iter()
                .find(|a| a["name"] == name)
                .and_then(|a| a["size"].as_u64())
                .map_or_else(|| "missing".into(), super::artifacts::size)
        };
        let kind = if release["draft"] == true {
            "DRAFT"
        } else if release["prerelease"] == true {
            "Preview"
        } else {
            "Stable"
        };
        pages.push(format!(
            "{tag}   {kind}   Workflow {status}\nRoot {}   Compressed {}\n{}\n\n{}",
            size("root.img"),
            size(&format!("mio-{v}.img.xz")),
            release["html_url"].as_str().unwrap_or(""),
            release["body"].as_str().unwrap_or("")
        ));
    }
    if pages.is_empty() {
        return Err("no releases found".into());
    }
    Ok(pages)
}

pub(super) fn retry(repo: &str, tag: &str, head: &str) -> Result<(), String> {
    let runs = api(
        repo,
        &format!("actions/workflows/release.yml/runs?event=push&head_sha={head}&per_page=100"),
    )?;
    let run = matching_run(&runs, tag, head).ok_or("no matching release run")?;
    if run["conclusion"] != "failure" {
        return Err("only a failed release can be retried".into());
    }
    let id = run["id"].as_u64().ok_or("missing run ID")?;
    let releases = api(repo, "releases?per_page=100")?;
    if let Some(release) = releases
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["tag_name"] == tag)
    {
        if release["draft"] != true {
            return Err("this release has already been published".into());
        }
        println!("Found unfinished draft for {tag}.");
    }
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Err("retry requires interactive confirmation".into());
    }
    println!(
        "Retry failed jobs for {repo} {tag}, run {id}. This can publish the release. Type {tag} to confirm."
    );
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    if answer.trim() != tag {
        return Err("retry cancelled".into());
    }
    crate::run(std::process::Command::new("gh").args([
        "run",
        "rerun",
        &id.to_string(),
        "--failed",
        "--repo",
        repo,
    ]))?;
    println!("Resume with cargo x release --watch-tag {tag}");
    Ok(())
}

pub(super) fn watch(repo: &str, tag: &str, head: &str, verify: bool) -> Result<(), String> {
    let path =
        format!("actions/workflows/release.yml/runs?event=push&head_sha={head}&per_page=100");
    let mut last = String::new();
    let mut id = None;
    println!("Waiting for {repo} {tag}. Ctrl+C stops monitoring only.");
    for attempt in 0.. {
        let run = if let Some(id) = id {
            api(repo, &format!("actions/runs/{id}"))?
        } else {
            let runs = api(repo, &path)?;
            let Some(run) = matching_run(&runs, tag, head) else {
                if attempt >= 24 {
                    return Err(format!(
                        "no matching run yet; see https://github.com/{repo}/actions/workflows/release.yml"
                    ));
                }
                std::thread::sleep(Duration::from_secs(5));
                continue;
            };
            println!("{}", run["html_url"].as_str().unwrap_or(""));
            run.clone()
        };
        let number = run["id"].as_u64().ok_or("missing workflow run ID")?;
        id = Some(number);
        let jobs = api(repo, &format!("actions/runs/{number}/jobs?per_page=100"))?;
        let report = progress(&run, &jobs);
        if last != report {
            println!("{report}");
            last = report;
        }
        if run["status"] == "completed" {
            if run["conclusion"] != "success" {
                return Err(format!(
                    "workflow finished with {}. Review the draft with cargo x release history and retry failed jobs with cargo x release retry {tag}",
                    run["conclusion"]
                ));
            }
            let release = api(repo, &format!("releases/tags/{tag}"))?;
            if release["draft"] != false {
                return Err("workflow finished but release is still a draft".into());
            }
            println!("Published {}", release["html_url"].as_str().unwrap_or(tag));
            return if verify {
                super::artifacts::verify(repo, tag)
            } else {
                Ok(())
            };
        }
        std::thread::sleep(Duration::from_secs(15));
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn watches_only_the_matching_tag_and_commit() {
        let runs = json!({"workflow_runs":[
            {"event":"push","head_branch":"v1.0.0","head_sha":"other"},
            {"event":"push","head_branch":"v1.0.0-rc.1","head_sha":"abc"},
            {"id":5,"event":"push","head_branch":"v1.0.0","head_sha":"abc","status":"waiting"}
        ]});
        let run = matching_run(&runs, "v1.0.0", "abc").unwrap();
        assert_eq!(run["id"], 5);
        let jobs = json!({"jobs":[{"name":"flasher / build","status":"in_progress","steps":[{"name":"Build","status":"in_progress"}]}]});
        let status = progress(run, &jobs);
        assert!(
            status.contains("approval")
                && status.contains("flasher / build")
                && status.contains("Build")
        );
        assert_eq!(
            repository("git@github.com:heyngra/Mio.git"),
            Some("heyngra/Mio")
        );
        assert_eq!(repository("https://elsewhere.com/a/b"), None);
    }
}
