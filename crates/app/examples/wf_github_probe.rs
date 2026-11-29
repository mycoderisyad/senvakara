//! Manual check of the GitHub client (WF-IMPL-14, ADR-032) against a real repository with a
//! real fine-grained token; it cannot be automated, because no token lives in the repo or CI.
//! It prints the repository's visibility, the branch's newest commit and newest GitHub
//! Actions run, and the repository's deploy keys (title and read-only only). It changes
//! nothing unless `SV_GITHUB_ADD_KEY` holds a public key line, which it then registers
//! read-only (or reports as already there).
//!
//! Everything comes from the environment, never from argv, and the token is never printed:
//!   SV_GITHUB_REPO     owner/name, for example octo-org/shop-api (required)
//!   SV_GITHUB_BRANCH   branch, default main
//!   SV_GITHUB_TOKEN    fine-grained token with Metadata, Contents and Actions read, plus
//!                      Administration read (and write for SV_GITHUB_ADD_KEY) (required)
//!   SV_GITHUB_ADD_KEY  optional `ssh-ed25519 AAAA... comment` line to register read-only
//! In PowerShell, so the token stays out of the shell history:
//!   $env:SV_GITHUB_REPO = "octo-org/shop-api"
//!   $env:SV_GITHUB_TOKEN = Read-Host -MaskInput "token"
//!   cargo run -p senvakara-app --example wf_github_probe
//!   Remove-Item Env:SV_GITHUB_TOKEN
//! A deploy key added this way is removed on GitHub (Settings, Deploy keys).

use anyhow::{Context, Result};
use senvakara_adapters_github::{Client, RepoName, RunState};
use senvakara_app::Secret;

fn main() -> Result<()> {
    let repo = std::env::var("SV_GITHUB_REPO").context("set SV_GITHUB_REPO to owner/name")?;
    let repo = RepoName::parse(&repo).map_err(anyhow::Error::msg)?;
    let branch = std::env::var("SV_GITHUB_BRANCH").unwrap_or_else(|_| "main".into());
    let token = Secret::new(
        std::env::var("SV_GITHUB_TOKEN").context("set SV_GITHUB_TOKEN to an access token")?,
    );
    let client = Client::new();

    let info = client.repo(&token, &repo)?;
    let visibility = if info.private { "private" } else { "public" };
    println!(
        "repository: {} ({visibility}, default branch {})",
        info.full_name, info.default_branch
    );

    let commit = client.head(&token, &repo, &branch)?;
    println!(
        "{branch}: {} {} ({})",
        commit.sha,
        commit.message,
        commit.date.as_deref().unwrap_or("no date")
    );
    // A second ask must come back from the ETag cache with the same answer.
    let again = client.head(&token, &repo, &branch)?;
    println!("asked again: same commit = {}", again.sha == commit.sha);

    match client.latest_run(&token, &repo, &branch) {
        Ok(Some(run)) => {
            let state = match &run.state {
                RunState::Queued => "queued".to_string(),
                RunState::Running => "running".to_string(),
                RunState::Passed => "passed".to_string(),
                RunState::Failed(conclusion) => format!("failed ({conclusion})"),
                RunState::Other(status) => format!("other ({status})"),
            };
            println!("newest run: {} {state} {}", run.name, run.url);
        }
        Ok(None) => println!("newest run: none on {branch}"),
        Err(error) => println!("newest run: not readable: {error}"),
    }

    match client.deploy_keys(&token, &repo) {
        Ok(keys) => {
            println!("deploy keys: {}", keys.len());
            for key in &keys {
                println!("  {} (read-only: {})", key.title, key.read_only);
            }
        }
        Err(error) => println!("deploy keys: not readable: {error}"),
    }

    if let Ok(public_key) = std::env::var("SV_GITHUB_ADD_KEY") {
        let (key, added) =
            client.ensure_deploy_key(&token, &repo, "Senvakara: wf_github_probe", &public_key)?;
        let what = if added { "added" } else { "already there" };
        println!(
            "deploy key {what}: {} (read-only: {})",
            key.title, key.read_only
        );
    }
    Ok(())
}
