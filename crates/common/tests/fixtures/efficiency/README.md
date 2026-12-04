Real captures (redacted: no emails, account ids or tokens): git_status, git_diff, git_log, cargo_test_pass, cargo_clippy_warn. All other files are hand-written in the real shape of each tool.
`tests/efficiency.rs` loads them through `fixture()`: CRLF becomes LF (a Windows checkout may
convert), `<ESC>` becomes byte 0x1b and `<CR>` becomes byte 0x0d, so the files stay plain text.

| file | tool class | shape |
|---|---|---|
| cargo_build_error.txt | Exec | colored `cargo build` with two `error[E....]` blocks |
| cargo_test_fail.txt | Exec | `cargo test` with 2 FAILED tests in the middle and a failures block at the end |
| npm_install.txt | Exec | `npm install` warnings, then an `npm ERR!` block |
| cr_progress.txt | Exec | CR progress bar redraws |
| code_search_hits.txt | Search | real `code_search` shape: `Found N matches`, `<path>:` + `  Line N: <content>`, 108 lines, 3 error-shaped lines |
| glob_files.txt | Search | real `glob` shape: `Found N file(s) matching pattern ...` then bare paths, 91 lines |
| json_blob.json | Mcp | pretty-printed JSON array |
| repeat_log.txt | Exec | long run of one repeated line |
| git_status.txt | Exec | real `git status` (long format) of this worktree: staged, unstaged and untracked sections with hint lines |
| git_diff.txt | Exec | real `git diff` patch of an earlier commit of this repo (6 files, `index` and `---`/`+++` lines), author data none |
| git_log.txt | Exec | real default-format `git log` of 8 commits of this repo, emails replaced by `dev@example.test`, one subject holds the word `errors` |
| cargo_build_deps_error.txt | Exec | `cargo build` with 33 `Compiling` lines, two `error[E....]` blocks, one `warning` block and `could not compile`; hand-written in the real shape |
| cargo_test_pass.txt | Exec | real `cargo test -p common --test all efficiency` of this worktree (30 `Compiling` lines, 25 `... ok` tests, Doc-tests), paths shortened to `/work/demo` |
| cargo_clippy_warn.txt | Exec | real `cargo clippy -p common --lib` output of this worktree: `Checking` lines and three `warning` blocks, paths shortened |
| pytest_fail.txt | Exec | `pytest` with a header, progress lines, one `ERRORS` and one `FAILURES` section and the short summary; hand-written in the real shape |
| pytest_verbose_pass.txt | Exec | `pytest -v` all passing: header, 18 `PASSED` lines, result line; hand-written |
| npm_install_ok.txt | Exec | `npm ci` success: 7 `npm warn deprecated` lines, `npm notice` block, one peer warn, `added N packages`, funding and audit text; hand-written |
| npm_install_error.txt | Exec | `npm install` that ends in an `npm error` ERESOLVE block (npm 10 wording), deprecations and notices before it; hand-written |
| pnpm_install.txt | Exec | `pnpm install`: `Progress:` lines, `Packages: +N` bar, `WARN deprecated` lines, summary, `Done in`; hand-written |
| docker_build_error.txt | Exec | `docker build` (BuildKit plain progress) with `[internal]` steps, layer transfer lines and a failing `RUN npm run build` step with the `ERROR: failed to solve` block; hand-written |
