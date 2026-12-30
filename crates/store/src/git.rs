use crate::redact;
use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, str::FromStr, sync::LazyLock};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Git {
    pub branch: Option<String>,
    pub pull_requests: BTreeSet<PullRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PullRequest(String);

impl FromStr for PullRequest {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        static REPOSITORY: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i-u)^[a-z0-9_-]+/[a-z0-9_.-]+$").unwrap());
        let error = "expected OWNER/REPO#N or a GitHub pull request URL";
        let (repo, number) = match value.strip_prefix("https://github.com/") {
            Some(path) => path
                .split(['?', '#'])
                .next()
                .unwrap()
                .trim_end_matches('/')
                .split_once("/pull/")
                .and_then(|(repo, suffix)| match suffix.split_once('/') {
                    None => Some((repo, suffix)),
                    Some((number, "files" | "changes" | "checks" | "commits")) => {
                        Some((repo, number))
                    }
                    _ => None,
                }),
            None => value.split_once('#'),
        }
        .context(error)?;
        ensure!(
            REPOSITORY.is_match(repo) && !repo.ends_with("/.") && !repo.ends_with("/.."),
            error
        );
        ensure!(number.bytes().all(|b| b.is_ascii_digit()), error);
        let number = number.parse::<u64>().context(error)?;
        ensure!(number > 0, error);
        let mut link = format!("https://github.com/{repo}/pull/{number}");
        ensure!(!redact::text(&mut link)?, error);
        Ok(Self(link.to_ascii_lowercase()))
    }
}
