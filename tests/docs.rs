//! Documentation consistency.
//!
//! Documentation drifts because nothing fails when it does. These tests read the
//! shipped files the way a reader does and compare them with the code: the
//! version in the badges, the command table, the internal anchors, and the
//! relative links in the README. They are cheap and they catch the two mistakes
//! that actually happen — a version bump that misses a page, and a link to a
//! section that was renamed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    let path = root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every `id="…"` in an HTML file.
fn ids(html: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for chunk in html.split("id=\"").skip(1) {
        if let Some(end) = chunk.find('"') {
            out.insert(chunk[..end].to_string());
        }
    }
    out
}

/// Every `href="#…"` in an HTML file.
fn anchors(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in html.split("href=\"#").skip(1) {
        if let Some(end) = chunk.find('"') {
            out.push(chunk[..end].to_string());
        }
    }
    out
}

#[test]
fn the_version_is_the_same_everywhere_it_is_published() {
    let version = env!("CARGO_PKG_VERSION");
    for page in ["README.md", "docs/index.html", "Cargo.toml"] {
        let text = read(page);
        assert!(
            text.contains(version),
            "{page} does not mention the current version {version}"
        );
        // A stale version is any other `0.x.y` badge-like string.
        for (i, line) in text.lines().enumerate() {
            if let Some(start) = line.find("v0.") {
                let rest = &line[start + 1..];
                let candidate: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                if candidate.split('.').count() == 3 {
                    assert_eq!(
                        candidate,
                        version,
                        "{page}:{} says v{candidate}, the crate is {version}",
                        i + 1
                    );
                }
            }
        }
    }
}

#[test]
fn the_command_table_lists_every_command() {
    use vibe::commands::Command;

    let text = read("docs/commands.md");
    for cmd in Command::ALL {
        assert!(
            text.contains(&format!("`{}`", cmd.id())),
            "docs/commands.md is missing {} ({})",
            cmd.title(),
            cmd.id()
        );
    }

    // The prose count has to agree with the registry, or a reader counts 73
    // rows under a sentence that says 71.
    let claimed = text
        .split("lists all ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse::<usize>().ok())
        .expect("docs/commands.md states how many commands there are");
    assert_eq!(
        claimed,
        Command::ALL.len(),
        "docs/commands.md says {claimed} commands, the registry has {}",
        Command::ALL.len()
    );
}

#[test]
fn the_manual_covers_every_section_it_advertises() {
    let html = read("docs/manual.html");
    let present = ids(&html);
    for anchor in anchors(&html) {
        assert!(
            present.contains(&anchor),
            "docs/manual.html links to #{anchor}, which does not exist"
        );
    }
    // The table of contents is the promise; every entry must resolve.
    assert!(
        anchors(&html).len() >= 15,
        "the manual lost its table of contents"
    );
}

#[test]
fn the_landing_page_anchors_resolve() {
    let html = read("docs/index.html");
    let present = ids(&html);
    for anchor in anchors(&html) {
        assert!(
            present.contains(&anchor),
            "docs/index.html links to #{anchor}, which does not exist"
        );
    }
}

#[test]
fn the_readme_links_point_at_files_that_exist() {
    let readme = read("README.md");
    let mut checked = 0;
    for chunk in readme.split("](").skip(1) {
        let Some(end) = chunk.find(')') else { continue };
        let target = &chunk[..end];
        if target.starts_with("http") || target.starts_with('#') {
            continue;
        }
        let path = target.split('#').next().unwrap_or(target);
        let full = root().join(path);
        assert!(
            full.exists(),
            "README links to {path}, which does not exist"
        );
        checked += 1;
    }
    assert!(checked >= 5, "the README stopped linking to its documents");
}

#[test]
fn the_manual_links_to_the_pages_it_sits_beside() {
    let html = read("docs/manual.html");
    // The site is served from `docs/`, so a sibling page is a bare name.
    assert!(html.contains("index.html"));
    assert!(Path::new(&root().join("docs/index.html")).exists());
    assert!(Path::new(&root().join("docs/logo-v.svg")).exists());
}
