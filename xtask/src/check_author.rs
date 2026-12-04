//! `cargo xtask check-author`: owner identity rule (2026-10-28). Only the owner's email may
//! commit: the author and committer idents git will use for the pending commit must both carry
//! it, resolved exactly as a commit resolves them (`git var ..._IDENT`: config + env). The source
//! is public, so it holds the SHA-256 of the address, not the address. (docs/dev-scripts.md#check-author).

use crate::util;
use sha2::{Digest, Sha256};
use std::path::Path;

/// SHA-256 of the only email allowed to commit (owner rule, 2026-10-28): since 2026-12-04 the
/// owner's GitHub noreply address.
const ALLOWED_SHA256: &str = "916d0f159cf285a5c71dd68cde96efcf2980ef7a900db24aeedcb6359f6ebec9";

fn sha256(email: &str) -> String {
    format!("{:x}", Sha256::digest(email))
}

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let cwd = Path::new(".");
    let author = ident_email(cwd, "GIT_AUTHOR_IDENT")?;
    let committer = ident_email(cwd, "GIT_COMMITTER_IDENT")?;
    match verdict(&author, &committer, ALLOWED_SHA256) {
        Ok(()) => {
            println!("check-author ok: {author}");
            Ok(0)
        }
        Err(refused) => {
            println!("check-author: {refused} (docs/dev-scripts.md#check-author)");
            Ok(1)
        }
    }
}

/// The email git will use for the pending commit (config + env), parsed from the ident.
fn ident_email(cwd: &Path, var: &str) -> Result<String, String> {
    let ident = util::git(cwd, &["var", var]).map_err(|e| format!("git var {var} failed: {e}"))?;
    parse_email(ident.trim()).ok_or_else(|| format!("git var {var} has no <email>: {ident}"))
}

/// The `<...>` email of a git ident line (`Name <email> timestamp tz`).
fn parse_email(ident: &str) -> Option<String> {
    let open = ident.rfind('<')?;
    let close = open + ident[open..].find('>')?;
    let email = ident[open + 1..close].trim();
    (!email.is_empty()).then(|| email.to_string())
}

/// Ok when both idents carry the email whose SHA-256 is `allowed`, else the refusal reason.
fn verdict(author: &str, committer: &str, allowed: &str) -> Result<(), String> {
    for (role, email) in [("author", author), ("committer", committer)] {
        if sha256(email) != allowed {
            return Err(format!(
                "committing as {role} <{email}> is refused; this repo takes commits only from the owner's address (git config user.email)"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "owner@example.com";

    #[test]
    fn parses_the_email_of_an_ident_line() {
        assert_eq!(
            parse_email("Sun <owner@example.com> 1769616000 +0700").as_deref(),
            Some("owner@example.com")
        );
    }

    #[test]
    fn an_ident_without_an_email_is_refused() {
        assert_eq!(parse_email("no brackets here"), None);
        assert_eq!(parse_email("Sun <> 1769616000 +0700"), None);
    }

    #[test]
    fn the_owners_email_passes_for_both_roles() {
        assert!(verdict(OWNER, OWNER, &sha256(OWNER)).is_ok());
        assert_eq!(ALLOWED_SHA256.len(), sha256(OWNER).len());
    }

    #[test]
    fn any_other_email_is_refused_with_the_role_named() {
        let err = verdict("intruder@example.invalid", OWNER, &sha256(OWNER)).unwrap_err();
        assert!(
            err.contains("committing as author <intruder@example.invalid> is refused"),
            "wrong reason: {err}"
        );
        let err = verdict(OWNER, "other@example.invalid", &sha256(OWNER)).unwrap_err();
        assert!(
            err.contains("committing as committer <other@example.invalid> is refused"),
            "wrong reason: {err}"
        );
    }

    /// A fresh temp git repo whose local config carries `email` (global config never touched).
    fn repo_with_email(tag: &str, email: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("xtask-check-author-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        util::git(&dir, &["init", "-q"]).unwrap();
        util::git(&dir, &["config", "user.name", "Tester"]).unwrap();
        util::git(&dir, &["config", "user.email", email]).unwrap();
        dir
    }

    #[test]
    fn ident_email_reads_the_configured_email_for_both_roles() {
        let dir = repo_with_email("both", "someone@example.invalid");
        assert_eq!(
            ident_email(&dir, "GIT_AUTHOR_IDENT").unwrap(),
            "someone@example.invalid"
        );
        assert_eq!(
            ident_email(&dir, "GIT_COMMITTER_IDENT").unwrap(),
            "someone@example.invalid"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ident_email_errors_when_the_ident_has_no_email() {
        let dir = repo_with_email("empty", "");
        let err = ident_email(&dir, "GIT_AUTHOR_IDENT").unwrap_err();
        assert!(
            err.starts_with("git var GIT_AUTHOR_IDENT has no <email>:"),
            "wrong error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ident_email_errors_when_git_var_fails() {
        let dir = repo_with_email("bogus", OWNER);
        let err = ident_email(&dir, "GIT_NO_SUCH_IDENT").unwrap_err();
        assert!(
            err.starts_with("git var GIT_NO_SUCH_IDENT failed:"),
            "wrong error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_rejects_an_unknown_option() {
        let err = run(Path::new("."), &["--bogus".to_string()]).unwrap_err();
        assert_eq!(err, "unknown option \"--bogus\"");
    }

    #[test]
    fn run_exit_code_follows_the_resolved_idents() {
        // The cwd's identity is whatever this checkout resolves: the exit code must be 0
        // exactly when both idents carry the owner's email, 1 otherwise.
        let cwd = Path::new(".");
        let owner = sha256(&ident_email(cwd, "GIT_AUTHOR_IDENT").unwrap()) == ALLOWED_SHA256
            && sha256(&ident_email(cwd, "GIT_COMMITTER_IDENT").unwrap()) == ALLOWED_SHA256;
        assert_eq!(run(Path::new("."), &[]).unwrap(), if owner { 0 } else { 1 });
    }
}
