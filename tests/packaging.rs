//! Keeps the Claude Code plugin packaging consistent with the crate and the portable contract.

use std::fs;
use std::path::Path;

use serde_json::Value;

fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn json(relative: &str) -> Value {
    serde_json::from_str(&read(relative))
        .unwrap_or_else(|error| panic!("parse {relative}: {error}"))
}

#[test]
fn plugin_version_matches_the_crate_version() {
    let manifest = json(".claude-plugin/plugin.json");
    assert_eq!(manifest["name"], "academic-literature-mining");
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn marketplace_lists_this_repository_as_the_plugin() {
    let marketplace = json(".claude-plugin/marketplace.json");
    let plugins = marketplace["plugins"].as_array().expect("plugins array");
    assert_eq!(plugins.len(), 1);
    assert_eq!(
        plugins[0]["name"],
        json(".claude-plugin/plugin.json")["name"]
    );
    assert_eq!(plugins[0]["source"], "./");
}

#[test]
fn skill_name_matches_the_plugin_name() {
    // A root SKILL.md without a name would be named after the plugin cache directory.
    let skill = read("SKILL.md");
    let frontmatter = skill
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map(|(frontmatter, _)| frontmatter)
        .expect("SKILL.md frontmatter");
    assert!(
        frontmatter
            .lines()
            .any(|line| line == "name: academic-literature-mining")
    );
}

#[test]
fn claude_search_worker_repeats_the_portable_prompt_and_stays_sandboxed() {
    let agent = read("agents/academic-search-worker.md");
    let (frontmatter, body) = agent
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .expect("agent frontmatter");
    let prompt = read("assets/search-subagent-prompt.md");
    assert!(
        body.contains(prompt.trim()),
        "agents/academic-search-worker.md must contain assets/search-subagent-prompt.md verbatim"
    );
    // The worker reads untrusted pages, so it gets web tools only: nothing that can read a
    // project .env, write a file, or run a command.
    assert!(
        frontmatter
            .lines()
            .any(|line| line == "tools: WebSearch, WebFetch")
    );
    assert!(
        frontmatter
            .lines()
            .any(|line| line == "name: academic-search-worker")
    );
}

#[test]
fn compose_keeps_paper_data_relocatable_outside_the_skill_directory() {
    let compose = read("docker-compose.yml");
    assert!(compose.contains("${LITMINE_PROJECTS_DIR:-./projects}/${LITMINE_PROJECT:?"));
    assert!(
        read(".env.example")
            .lines()
            .any(|line| line == "LITMINE_PROJECTS_DIR=")
    );
}
