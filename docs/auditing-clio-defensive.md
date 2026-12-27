# Clio Defensive Audit Playbook

Repeatable checklist for a defensive audit of Clio. Every check reads something that already exists: a test result, a guard, a scanner log, a setting, a diff or a line of code. Nothing in this file attacks Clio. The revision history is at the end.

## 1. Purpose

Clio stores what AI agents remember about a person and serves it over MCP. It is one `clio` binary from a Rust workspace under `crates/`, with SQLite or Postgres as the store, an HTTP listener and a sync server.

The audit answers one question: **which protections of the stored memories, of the keys that seal them, and of the right to read, change or erase them are shown to be in place at this commit, which are not, and which did nobody check?**

A person or an agent session can run this file. It needs a clone of the repository with all tags, `git`, `awk`, `sed`, Python 3, `make`, and `gh` with a login. Some settings can be read only by a repository administrator.

A Test row names test files without the ending `.rs`: `http_gate_tests` is `crates/clio-mcp/src/http_gate_tests.rs`. A name with a folder in front, such as `clio-sync/http_tests`, picks one of several files with the same name. `files_of <name>` (4.3) prints the path.

## 2. Rules

| Rule | Requirement |
|---|---|
| No attack | No exploit, attack run, proof of concept, crafted attack input or new fuzz run. A fail needs no reproduction: the output of the check is the evidence. |
| Fixed checks | The checks are the rows of section 5. Nobody adds, drops or rewords a check during a run. A missing check goes into the report under Proposed Checks and enters this file through a pull request. |
| Read-only | No commit, push, tag, workflow run or setting change. Builds and tests run in a separate clean worktree. |
| Secrets | Never open, request, print or copy a key, a token file, a credential or a CI secret. Secrets are checked by name only. |
| Data | Only the temporary stores that the tests make. Never a store, backup or configuration directory that a person uses, and never a running Clio server. |
| Results | Results stay outside the repository. |
| Disclosure | A fail that may be a vulnerability goes through the private report form in the Security tab of this repository. It appears in no issue, pull request, commit message, branch name or test before a release fixes it. |
| Stop | A question that only an attack, a live service or another machine could answer is `not checked`. Record it and go on. |

## 3. Results and Evidence

### 3.1 The Three Results

| Result | When |
|---|---|
| `pass` | The check ran to its end at `COMMIT`, what its row states holds, and the evidence is recorded. |
| `fail` | The check ran to its end at `COMMIT`, and what its row states does not hold. |
| `not checked` | Everything else: the check was not run, stopped with an error or a time limit, lacked a tool or a permission, could not find the place it names, has a result from another commit (4.2), got different answers from two readers, or does not apply. The report gives the reason. |

- No other word is used. `not checked` never counts as a pass, and a report always shows its number next to the passes.
- An area passes only when every check in it passes. One fail makes the area fail. Any other area is `not checked`. A critical path (6.2) follows the same rule.
- A pass shows what the row states and nothing more (section 7).

### 3.2 Evidence by Kind

| Kind | Where the answer comes from | Evidence to record | Passes when |
|---|---|---|---|
| Test | Test files of this repository, as run by CI | The run ID, its commit, and the lines that `ran` prints (4.3) | Every named file has at least one test, and each test passed in a run for `COMMIT` |
| Guard | A script, a scanner, a CI job or a search | The command, its exit code, and its last line or full output | It exits 0, or prints what the row states |
| Setting | The GitHub API | The API path, the field, its value and the time | The field has the value the row states |
| Diff | What changed from `BASE` to `COMMIT` | The command, the number of lines, and one verdict per line with the pull request that explains it | Every line is explained |
| Review | A closed question about a named place in the code | One `file:line` per answer | The answer is yes for every place the question covers |

Review answers come from the code, not from its comments. In the areas NET, KEY, ERA, BAK, SYN and MIG a second reader answers each question without seeing the first answer.

## 4. Running the Audit

### 4.1 Inputs

| Input | Required | Meaning |
|---|---|---|
| `COMMIT` | Yes | Full SHA of the commit under audit, on `origin/master`. Take the head commit of the newest successful scheduled run of `coverage-full.yml`: `gh run list --workflow coverage-full.yml --event schedule --status success --limit 1 --json headSha,databaseId`. |
| `BASE` | Yes | `COMMIT` of the last audit made with this file. On the first run, the commit of the newest release tag. |
| `RUN_DATE` | Yes | `yyyy-mm-dd`. |
| `REPORT_DIR` | Yes | A directory outside the repository. |
| `AREAS` | No | Area codes from section 5. Default: all. An area left out is reported as `not checked`. |

### 4.2 Evidence Runs

CI has already run the tests and the scanners. The checks read those runs; nobody starts one for the audit.

| Run | Workflow | What it shows |
|---|---|---|
| R1 | `coverage-full.yml` | Job `whole workspace (80% lines on each file)`: every test of the workspace on Linux, with SQLite and Postgres. Job `release <version> on a store of this build`: the last release against a store of this build. |
| R2 | `ci.yml` | Job `lint`: format and clippy. Job `scripts`: every `make scripts-check-*` suite. |
| R3 | `first-defence.yml` | Hidden Unicode, Git hygiene, credentials, workflow security, malicious diffs, new outside addresses. |
| R4 | `windows-prune.yml` | The link, junction and prune tests on Windows. |
| R5 | `secret-service.yml` | One key kept in a real Linux secret service. |
| R6 | `mcp-conformance.yml` | The MCP conformance suite. |
| R7 | `dependencies.yml` | `cargo deny` and `cargo audit`. |
| R8 | `fuzz-nightly.yml` | Five minutes of fuzzing for each parser target. Its code: `run_of fuzz-nightly.yml fuzz crates/clio-backup crates/clio-types Cargo.lock`. |
| R9 | `codeql.yml` | CodeQL for Rust. |
| R10 | `osv-scanner.yml` | Known vulnerabilities for `Cargo.lock`: `run_of osv-scanner.yml Cargo.lock`. |

`run_of <workflow>` prints the newest finished run that covers `COMMIT`: its ID, commit, event and result. A workflow with a path filter does not start for a commit that changes none of its paths, so its last run still counts. R8 and R10 name the paths they depend on. No output means that no run covers `COMMIT`, and every check that reads that run is `not checked`.

```bash
push_paths() {  # push_paths <workflow>: the path filter of its push trigger at COMMIT.
  git show "$COMMIT:.github/workflows/$1" | awk '
    /^  [a-z_]+:/ || /^[a-z]/ { push = /^  push:/; list = 0 }
    push && /^    paths:/ { list = 1; next }
    push && /^    [a-z]/ { list = 0 }
    push && list && /^ +- / { sub(/^ +- /, ""); gsub(/["\047]/, ""); print }'
}
run_of() {  # run_of <workflow> [path...]
  local wf="$1" p; local -a paths; shift; paths=("$@")
  if [ $# -eq 0 ]; then
    while IFS= read -r p; do paths+=(":(glob)$p"); done < <(push_paths "$wf")
    [ "${#paths[@]}" -gt 0 ] || paths=(. ':!docs' ':!changelog.d' ':!CHANGELOG.md')
  fi
  gh run list --workflow "$wf" --branch master --status completed --limit 40 \
    --json databaseId,headSha,event,conclusion --jq '.[] | [.databaseId, .headSha, .event, .conclusion] | @tsv' |
    while read -r id sha event result; do
      git diff --quiet "$sha" "$COMMIT" -- "${paths[@]}" && { echo "$id $sha $event $result"; break; }
    done
}
```

- The jobs of a run: `gh run view <id> --json jobs --jq '.jobs[] | [.name, .conclusion] | @tsv'`. A skipped or cancelled job did not run.
- The logs that `ran` reads: `gh run view <id> --log > "$REPORT_DIR/R1.log"`, and the same for R4 and R5.
- A log is deleted after some months. A check whose log is gone is `not checked`.

### 4.3 Reading Test Results

`ran <log> <name>...` prints one line for each named test file: how many of its tests the log shows as passed, and how many it has at `COMMIT`. Each test without a pass follows on its own line. A row passes when both numbers are equal and not zero for every name. A test whose line ends in a `cfg` condition for another platform is not in the build that ran: it does not count against the row, and FIL-07 and LIM-04 say what covers it. Any other line without a pass is `not checked`, unless the row says otherwise, or a fail when the log shows that test failing.

```bash
files_of() { git ls-files 'crates/*.rs' | grep -E "^crates/(.*/)?$(printf %s "$1" | sed 's#/#/(.*/)?#g')\.rs$"; }
tests_at() {  # Every test at COMMIT: crate, file, name, and its platform or ignore condition.
  git grep -nE '^ *(#\[|(pub(\([a-z]+\))? )?(async )?fn [a-z0-9_]+)' "$COMMIT" -- 'crates/*.rs' | awk '
    { split($0, f, ":"); line = $0; sub(/^[^:]*:[^:]*:[^:]*: */, "", line)
      if (f[2] != file) { file = f[2]; test = 0; cond = "" } }
    line ~ /^#\[(cfg\(.*(windows|unix|target_os)|ignore)/ { cond = line; at = f[3]; next }
    line ~ /^#\[(tokio::)?test/ { test = 1; next }
    match(line, /fn [a-z0-9_]+/) {
      name = substr(line, RSTART + 3, RLENGTH - 3); split(file, p, "/")
      if (test) print p[2], file, name, (f[3] - at < 6 ? cond : "")
      test = 0; cond = "" }'
}
passed() {  # passed <log>: crate and name of every test that passed. The crate is * when the log has none.
  tr -d '\033' < "$1" | sed -E 's/(\^\[)?\[[0-9;]*m//g' | awk '
    /(^|Z) +PASS \[/ { sub(/.* PASS \[[^]]*\] *(\([^)]*\) *)?/, ""); split($1, c, "::"); n = split($2, p, "::"); print c[1], p[n] }
    /(^|Z )test .* \.\.\. ok/ { sub(/^.*Z test /, ""); sub(/^test /, ""); sub(/ \.\.\. ok.*/, ""); n = split($0, p, "::"); print "*", p[n] }'
}
ran() {
  local log="$1"; shift
  { passed "$log" | sed 's/^/P /'; tests_at | sed 's/^/T /'; } | awk -v want="$*" '
    $1 == "P" { ok[$2 " " $3]++; next }
    { all[$2 " " $4]++; row[++rows] = $0 }
    END {
      k = split(want, w, " ")
      for (i = 1; i <= k; i++) {
        re = w[i]; gsub("/", "/(.*/)?", re); re = "^crates/(.*/)?" re "[.]rs$"; n = 0; good = 0; bad = ""
        for (j = 1; j <= rows; j++) {
          split(row[j], f, " "); if (f[3] !~ re) continue
          n++; key = f[2] " " f[4]
          if (ok[key] + ok["* " f[4]] >= all[key]) good++
          else bad = bad "\n  no pass: " substr(row[j], length(f[1] f[2] f[3]) + 4)
        }
        print w[i], good "/" n bad
      }
    }'
}
```

When two files of one crate have a test with the same name, the log must show as many passes as there are tests with that name. The Postgres tests stop the run when no database answers, unless `CLIO_SKIP_PG_TESTS` is set; TST-02 checks that no workflow sets it.

### 4.4 Named Searches

Rows in section 5 name these searches. `s <name>` prints what a search finds at `COMMIT`. `grown <name>` prints only what `BASE` did not have. Both read Git objects and change nothing. The default scope is the product code: no test file, no fixture, no comment line.

```bash
find_at() {  # find_at <commit> <name>
  local re; local -a in
  in=('crates/*.rs' ':!*_test.rs' ':!*_tests.rs' ':!*_tests_*.rs' ':!*_tests/*' ':!*/tests/*' ':!*test_support*' ':!*fixture*')
  case "$2" in
    unsafe)       re='(^|[^a-z_])unsafe[ {]|allow\(unsafe_code\)' ;;
    suppress)     re='#!?\[(allow|expect)\(' ;;
    listen)       re='TcpListener::bind|UnixListener|\.listen\(' ;;
    connect)      re='TcpStream::connect|Agent::(config_builder|with_parts)|config\.connect\(|\.call\(\)' ;;
    tls-off)      re='dangerous\(\)|with_custom_certificate_verifier|danger_accept|SslVerifyMode' ;;
    compare)      re='ct_eq|constant_time' ;;
    gates)        re='authorize_admin\(|require_authenticated_transport\(|require_bank_grant\(|require_sync_bank\(|resolve_ctx\(|resolve_actor\(' ;;
    privilege)    re='(^|[^_])authorize\(|is_privileged\(' ;;
    random)       re='SysRng|OsRng|rand::|getrandom' ;;
    nonce)        re='[nN]once(_bytes)?: \[u8|XNonce::|Nonce::' ;;
    cipher)       re='use (chacha20poly1305|aes_gcm|argon2|sha2|hmac|hkdf|x25519_dalek|blake2|blake3|ed25519_dalek)' ;;
    zeroize)      re='[zZ]eroiz' ;;
    log)          re='tracing::|log::(trace|debug|info|warn|error)!|eprintln!' ;;
    env)          re='env::var(_os)?\(' ;;
    spawn)        re='Command::new\(' ;;
    nofollow)     re='create_new\(|O_NOFOLLOW|openat|NOFOLLOW|open_read_no_follow' ;;
    remove)       re='fs::(remove_file|remove_dir|remove_dir_all|rename)\(|unlinkat|renameat' ;;
    read)         re='read_to_end\(|read_to_string\(|fs::read\(' ;;
    json)         re='serde_json::from_(slice|str|reader)' ;;
    sql-format)   re='(execute|execute_batch|query|query_row|query_one|query_opt|prepare|batch_execute)\( *&?format!' ;;
    tables)       re='CREATE (VIRTUAL )?TABLE'; in+=(sql) ;;
    restore)      re='begin_restore\(|check_restore_at_plan\(|KeyStoreHold::take|place_staged_key\(' ;;
    ignored)      re='#\[ignore'; in=('crates/*.rs') ;;
    silent-skip)  re='(eprintln|println)!\(.*[sS]kip'; in=('crates/*test*.rs') ;;
    skip-switch)  re='CLIO_SKIP_PG_TESTS'; in=(.github .config Makefile mk scripts hooks.d) ;;
    workflows)    re='pull_request_target|issue_comment|workflow_run|workflow_call|permissions:|secrets\.|environment:|upload-artifact|gh release'; in=(.github/workflows) ;;
    unpinned)     re='uses: +[^ .][^ @]*@[0-9a-f]{0,39}([^0-9a-f]|$)|image: .*:latest'; in=(.github/workflows compose.yml) ;;
    scan-ignore)  re='zizmor: ignore'; in=(.github) ;;
    *) echo "no search named $2" >&2; return 2 ;;
  esac
  # git grep exits 1 when nothing matches. That is not an error here.
  { git grep -nE "$re" "$1" -- "${in[@]}" || [ $? -eq 1 ]; } | sed "s/^$1://" | awk '!/^[^:]*\.rs:[0-9]+: *\/\//'
}
s() { find_at "$COMMIT" "$1"; }
grown() { comm -13 <(find_at "$BASE" "$1" | sed -E 's/:[0-9]+:/:/' | sort -u) <(s "$1" | sed -E 's/:[0-9]+:/:/' | sort -u); }
```

## 5. Checks

Each row is one check. The third column states what must hold; for a Review row it is a question, and yes passes. Test rows read the log of R1 with `ran` unless they say otherwise.

### 5.1 INV: The Commit and What Changed

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| INV-01 | Guard | `COMMIT` is on `master`, and the worktree is clean. | `git merge-base --is-ancestor "$COMMIT" origin/master` exits 0; `git status --porcelain` prints nothing |
| INV-02 | Guard | This file fits `COMMIT`: every path, test file, search and check ID exists. | The commands of section 9 print nothing |
| INV-03 | Diff | Every change since `BASE` came through a merged pull request. | `git log --first-parent --no-merges --format='%h %s' "$BASE..$COMMIT"` prints nothing |
| INV-04 | Guard | The full test run, CI and First Defence covered `COMMIT` and succeeded. | `run_of` for R1, R2 and R3 ends in `success` |
| INV-05 | Diff | Every new line that a named search finds since `BASE` is explained. | `grown <name>` for each search in 4.4 |
| INV-06 | Diff | No allow-list, suppression or accepted gap grew without a reason in its pull request. | The command below this table |
| INV-07 | Diff | No guard, workflow step or test gate was removed or weakened since `BASE`. | `git diff "$BASE" "$COMMIT" -- .github scripts mk hooks.d Makefile .config clippy.toml rust-toolchain.toml` |

```bash
git diff "$BASE" "$COMMIT" -- deny.toml clippy.toml .github/codeql .github/domain-allowlist.txt signatures/allowlist.txt \
  scripts/diff_scan_allow.py scripts/diff_sentry_filter.py scripts/env_mutation_check.py .config/nextest.toml crates/clio-store/src/derived_tables.rs
```

### 5.2 GOV: Repository and Release Settings

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| GOV-01 | Setting | Workflow tokens are read-only by default, and Actions cannot approve a pull request. | `gh api repos/:owner/:repo/actions/permissions/workflow`: `default_workflow_permissions` is `read`, `can_approve_pull_request_reviews` is `false` |
| GOV-02 | Setting | `master` takes no change without a pull request and a green `pr-ok`, no force push and no deletion. | `gh api repos/:owner/:repo/rules/branches/master`: the types `pull_request`, `required_status_checks` (it names `pr-ok`), `non_fast_forward` and `deletion` |
| GOV-03 | Setting | Nobody passes the rules of GOV-02 without a record. | `gh api repos/:owner/:repo/rulesets/<id>` for each ruleset of GOV-02: `enforcement` is `active`, and every entry of `bypass_actors` has a written reason |
| GOV-04 | Setting | A release tag cannot be moved or deleted. | `gh api repos/:owner/:repo/rulesets`, then the active tag ruleset by its ID: it covers `v*` with the rules `update`, `deletion` and `non_fast_forward` |
| GOV-05 | Setting | The `release` environment has the protection that `docs/release-signing.md` lists. | `gh api repos/:owner/:repo/environments/release` and its `deployment-branch-policies`, saved as two files; `python3 scripts/release_gate_check.py --environment <file> <file>` exits 0 |
| GOV-06 | Setting | The signing key exists only in the `release` environment. | `gh secret list` names no signing key. Names only |
| GOV-07 | Setting | A published release cannot be changed. | `gh api repos/:owner/:repo/immutable-releases`: `enabled` is `true` |
| GOV-08 | Setting | Secret scanning and push protection are on. | `gh api repos/:owner/:repo`: `security_and_analysis.secret_scanning` and `secret_scanning_push_protection` are `enabled` |
| GOV-09 | Setting | A vulnerability can be reported in private, and a reader of the repository finds out how. | `gh api repos/:owner/:repo/private-vulnerability-reporting`: `enabled` is `true`; `gh api graphql -F owner='{owner}' -F name='{repo}' -f query='query($owner:String!,$name:String!){repository(owner:$owner,name:$name){isSecurityPolicyEnabled}}' --jq '.data.repository.isSecurityPolicyEnabled'` prints `true` |
| GOV-10 | Setting | Every open code scanning, secret scanning and Dependabot alert has a recorded decision. | The three alert lists. Counts and content go into the private report only |
| GOV-11 | Review | Does the code owners file in `.github/` cover the workflows, `deny.toml`, itself, and every script that First Defence, `dco.yml` and `golden-version.yml` run? | The code owners file in `.github/` |

### 5.3 SCN: Guards and Scanners

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| SCN-01 | Guard | No hidden Unicode, no live credential, no unsafe workflow, no malicious line and no unknown outside address came in. | R3: all six jobs succeeded |
| SCN-02 | Guard | Every policy script passes, and its self-test still catches the planted defects. | R2 job `scripts` succeeded; it runs `make scripts-check` |
| SCN-03 | Guard | Clippy finds nothing with warnings as errors, and `unsafe` code is refused. | R2 job `lint` succeeded; `Cargo.toml` sets `unsafe_code = "deny"` |
| SCN-04 | Review | Does every `unsafe` block have its own `allow` or `expect`, and a comment that says why the call is sound? | Search `unsafe` |
| SCN-05 | Guard | CodeQL analysed the code of `COMMIT`. | R9: job `Analyze (rust)` succeeded |
| SCN-06 | Review | Does every entry of the known false positives name one place and a reason that still holds? | `.github/codeql/known-false-positives.txt` |
| SCN-07 | Setting | Every dismissed code scanning alert has a written reason that still holds. | `gh api --paginate 'repos/:owner/:repo/code-scanning/alerts?state=dismissed'`: `dismissed_reason` and `dismissed_comment` of each alert |
| SCN-08 | Guard | No dependency has a known advisory, is withdrawn, or has a licence outside the list. | R7 succeeded for the `Cargo.lock` of `COMMIT`, in the last 8 days |
| SCN-09 | Setting | The OSV scan of `Cargo.lock` has no open result. A finding is an alert; it does not make the run red. | R10 succeeded; `gh api 'repos/:owner/:repo/code-scanning/alerts?tool_name=osv-scanner&state=open'` prints `[]` |
| SCN-10 | Review | Does every line of search `scan-ignore` name the rule and a reason that still holds? | Search `scan-ignore` |

### 5.4 SUP: Supply Chain and Build Inputs

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| SUP-01 | Guard | Every crate comes from crates.io, for the product and for the fuzz targets. | `grep -h '^source = ' Cargo.lock fuzz/Cargo.lock \| sort -u` prints one line, the crates.io index |
| SUP-02 | Guard | Unknown registries, Git sources, withdrawn versions and wildcard versions are refused. | `grep -nE '^(yanked\|wildcards\|unknown-registry\|unknown-git) ' deny.toml`: each value is `"deny"` |
| SUP-03 | Diff | Every added or changed crate since `BASE` belongs to a version change that its pull request explains. | `git diff "$BASE" "$COMMIT" -- Cargo.lock fuzz/Cargo.lock Cargo.toml 'crates/*/Cargo.toml' deny.toml` |
| SUP-04 | Review | Does every `cargo` command that builds, tests or installs in a workflow, in `mk/` and in the `Makefile` use the lock file? | `git grep -nE 'cargo (build\|test\|clippy\|install\|nextest run\|llvm-cov)' "$COMMIT" -- .github/workflows mk Makefile`: each command has `--locked` |
| SUP-05 | Guard | The Rust version is the same in every workflow and in `rust-toolchain.toml`. | `python3 scripts/toolchain_pin_check.py` exits 0 |
| SUP-06 | Guard | Every action is pinned by commit, and no image floats. | Search `unpinned` prints nothing |
| SUP-07 | Review | Is `crates/clio-mcp/build.rs` the only build script of the workspace, and does it read only tracked files, with no network and no other program? | `git ls-files 'crates/*/build.rs'` prints only that file |
| SUP-08 | Guard | A pull request cannot change the checker that judges it, and no event text runs as a script. | `python3 scripts/workflow_trust_check.py`, `python3 scripts/workflow_expression_check.py` and `python3 scripts/workflow_runner_check.py` exit 0 |
| SUP-09 | Review | Does each workflow that a comment starts check who asked before it checks out code? | `.github/workflows/codeql-command.yml`, `.github/workflows/coverage-command.yml`, `.github/workflows/cla.yml` |
| SUP-10 | Review | Does no job with a write token or a secret run code of a pull request? | Search `workflows`; `.github/workflows/cla.yml`, `.github/workflows/external-contrib.yml` |
| SUP-11 | Review | Does Dependabot cover Cargo, GitHub Actions, the Compose file and `dev/Dockerfile`? | `.github/dependabot.yml` |
| SUP-12 | Guard | The base image of `dev/Dockerfile` is pinned by digest. | `grep -n '^FROM' dev/Dockerfile`: each line has `@sha256:` |
| SUP-13 | Review | Does every service of `compose.yml` publish its port on the loopback address only? | `compose.yml`, each `ports` entry |

### 5.5 REL: Release Builds and Publication

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| REL-01 | Guard | A release starts only from a commit on `master` whose CI runs succeeded, in a protected environment. | `python3 scripts/release_gate_check.py --self-test` and `python3 scripts/release_gate_check.py` exit 0; R2 job `scripts` |
| REL-02 | Review | Is the signing key read only by the job that names `environment: release`, after the step that refuses an unprotected environment? | `.github/workflows/release.yml` |
| REL-03 | Review | Does the build job of a release take nothing from a cache or an artifact that a pull request can write, and write no shared cache? | `.github/workflows/release.yml`, job `build` |
| REL-04 | Guard | The public key in the installer, the pin in the release workflow and the value in the documentation agree. | `python3 scripts/test_install_key_pin.py` exits 0 |
| REL-05 | Review | Does the installer check the key against its pin, then the signature, then the checksum, and stop at the first failure before it unpacks anything? | `scripts/install.sh` |
| REL-06 | Guard | The newest published release has its published checksums and a valid signature. | The commands below this table: every line ends in `OK`, and the last line is `Verified OK` |
| REL-07 | Guard | The release run of the newest tag passed its gate, its signature check and its asset check. | `gh run list --workflow release.yml --limit 1`, then the steps `Refuse a commit that master and CI have not accepted`, `Refuse an unprotected release environment`, `Sign the checksum manifest` and `Assert the asset set is complete` |
| REL-08 | Guard | The Linux archives come from the static build that CI tries on each dependency change. | The newest `musl-build.yml` run by `run_of` ends in `success` |
| REL-09 | Guard | The installer refuses a folder that another account can write to or owns. | `python3 scripts/test_install_dir.py` exits 0 |

```bash
D="$(mktemp -d)"; gh release download --dir "$D"
(cd "$D" && shasum -a 256 -c checksums.txt)
sed -n '/BEGIN PUBLIC KEY/,/END PUBLIC KEY/p' scripts/install.sh | sed 's/.*\(-----BEGIN\)/\1/; s/\(END PUBLIC KEY-----\).*/\1/' > "$D/key.pem"
openssl dgst -sha256 -verify "$D/key.pem" -signature "$D/checksums.txt.sig" "$D/checksums.txt"
```

### 5.6 NET: Transport and Authentication

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| NET-01 | Test | A request with a wrong method, origin, host or token is refused before its body is read. | `http_gate_tests`, `http_guard_tests`, `http_auth_tests`, `method_guard_tests` |
| NET-02 | Review | Does `admit` check method, origin, host and credential in that order, and does `handle_conn` call it before `read_body`? | `crates/clio-mcp/src/http_gate.rs`, `crates/clio-mcp/src/http.rs` |
| NET-03 | Test | The HTTP server does not start without a credential, and an address outside loopback is refused unless the deployment asks for it. | `http_start_auth_tests`, `http_start_guard_tests`, `http_bind_tests`, `mcp_http_bind_harness`, `mcp_http_token_file_startup` |
| NET-04 | Test | Wrong tokens lock an address out, and guesses sent together count together. | `http_auth_throttle_tests`, `http_gate_tests` |
| NET-05 | Review | Does the lockout take the peer address from the socket and never from a request header? | `crates/clio-mcp/src/http.rs`, `crates/clio-mcp/src/http_gate.rs`, `crates/clio-mcp/src/http_auth_throttle.rs` |
| NET-06 | Test | A token is kept only as a digest, in a file that only its owner can read, and a wrong record stops the load. | `auth_tokens_tests`, `auth_tokens_integrity_tests`, `auth_tokens_validation_tests`, `auth_tokens_lock_tests` |
| NET-07 | Review | Does each listener compare a presented token through the one constant-time function? | Search `compare`: `crates/clio-mcp/src/http_auth.rs`, `crates/clio-sync/src/credential.rs` |
| NET-08 | Test | A changed token file takes effect, and a damaged one lets nobody in. | `http_auth_refresh_tests`, `mcp_http_token_file_binding` |
| NET-09 | Test | The head, the framing and the body of a request have limits, and an unclear request is refused. | `http_read_framing_tests`, `http_read_tests`, `http_request_bounds_tests`, `http_post_tests`, `clio-mcp/http_tests` |
| NET-10 | Test | Connections have a cap and a time limit, and one slow peer does not hold the others. | `clio-mcp/conn_pool_tests`, `conn_pool_transport_bounds_tests`, `conn_pool_head_release_tests` |
| NET-11 | Review | Is every line of search `listen` an address on loopback, or behind the start decision of NET-03 or SYN-02? | Search `listen` |
| NET-12 | Test | The connection to Postgres uses the TLS mode that was asked for, checks the server certificate, and warns when it does not. | `pg_tls_tests`, `pg_url_tests`, `pg_tls_db_tests`, `pg_tls_warning_tests`, `pg_tls_warning_emission_tests`, `tls_trust_tests` |
| NET-13 | Review | Is the connector that accepts any certificate reachable only from the mode `encrypt-no-verify`, which a person has to set? | Search `tls-off`; `crates/clio-store/src/tls_trust.rs`, `crates/clio-store/src/pg_tls.rs` |
| NET-14 | Test | The token commands add, list and revoke a token, and print its secret only once. | `auth_cli_tests`, `auth_token_harness` |
| NET-15 | Guard | The server follows the MCP specification version it states. | R6 succeeded |

### 5.7 SCO: Authorization and Scope

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| SCO-01 | Test | The credential decides the actor and the banks. A call that names another is refused. | `mcp_principal_binding`, `principal_tests`, `runtime_transport_tests`, `runtime_context_transport_tests` |
| SCO-02 | Test | Configuration, retention, import and subject requests need an administrator credential. | `mcp_admin_authorization`, `subject_request_tools_admin_tests`, `config_tools_trust_tests` |
| SCO-03 | Test | A listener that cannot vouch for its caller refuses the destructive tools. | `destructive_transport_gate_tests`, `protocol_dispatch_gate_tests` |
| SCO-04 | Test | Maintenance and hygiene tools see only the granted banks. | `ops_tools_grant_tests`, `ops_tools_grant_scope_tests`, `mcp_ops_bank_scope`, `hygiene_tools_bank_scope_tests` |
| SCO-05 | Test | Sync tools move only the granted banks. | `sync_tools_grant_tests`, `sync_transfer_grant_tests`, `sync_ack_tests` |
| SCO-06 | Test | A subject request and an erasure stay inside the bank they name. | `subject_request_tools_grant_tests`, `erase_scope_tests`, `compliance_erase_test`, `compliance_store_bank_scope_tests` |
| SCO-07 | Test | The wrapper tool cannot reach a tool that is hidden, unconfirmed or not in the active profile. | `catalog_invoke_confirmation_tests`, `catalog_invoke_gate_fixture_tests`, `catalog_invoke_hidden_target_tests`, `tool_profile_tests` |
| SCO-08 | Test | A read uses the detail level and the score floor of its bank when the call names none, and refuses a malformed one. | `read_read_policy_tests`, `surface_policy_tests` |
| SCO-09 | Test | Each operation carries a bank and an actor, and a missing bank follows the stated rule. | `clio-types/context` |
| SCO-10 | Review | Does every tool that reads or changes a bank reach a function of search `gates` before it touches the store? One `file:line` for each row of the inventory. | `docs/mcp-tool-result-inventory.md`; search `gates` |
| SCO-11 | Review | Does every compliance action check the privilege of the actor before its first durable write? | Search `privilege` in `crates/clio-compliance/src` |
| SCO-12 | Diff | Every tool added since `BASE` has a test for its scope. | `git diff "$BASE" "$COMMIT" -- docs/mcp-tool-result-inventory.md skills/clio-mcp/catalog_hash.txt` |

### 5.8 ADM: Admission, Provenance and Integrity

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| ADM-01 | Test | A new memory is stored only after every gate: structure, quoted span, type, score. An unknown field is refused and not repeated in the answer. | `store_path_tests`, `store_path_scope_tests`, `store_path_principal_tests`, `gated_tests`, `gated_tag_tests`, `write_tools_scope_tests` |
| ADM-02 | Test | An update and an ingest pass the same gate, and a refused one changes nothing. | `update_gate_tests`, `update_fail_closed_tests`, `ingest_gate_tests`, `mutator_tools_admission_tests` |
| ADM-03 | Guard | No crate writes a memory around the gate. | `python3 scripts/gate_boundary_check.py` exits 0 |
| ADM-04 | Test | The server sets the source of a write from the credential. An agent cannot state that the person said it. | `source_policy_tests`, `audit_principal_tests`, `hygiene_tools_principal_tests` |
| ADM-05 | Test | A quoted span must be in the source text it names. | `clio-write/verify_tests`, `verify_edge_tests`, `verify_entity_tests`, `verify_walk_tests` |
| ADM-06 | Test | A new fact or a correction closes the old one, and two open facts for one key cannot exist. | `mutator_tools_audit_tests`, `clio-write/triple_tests`, `triple_end_tests`, `sqlite_triple_supersede_tests`, `sqlite_triple_open_uniq_tests`, `postgres_triple_open_uniq_tests`, `sqlite_window_tests` |
| ADM-07 | Test | A belief names its subject, and its key does not show the text. | `observe_subject_tests`, `belief_key_tests` |
| ADM-08 | Test | The database refuses a write from a connection that does not carry the mark of this release. | `store_gate_tests`, `store_admission_gated_tests` |
| ADM-09 | Test | A refused write leaves an event with masked text. | `gated_telemetry_tests`, `clio-write/telemetry_tests` |
| ADM-10 | Test | The same text a second time is refused, and the bank's settings cannot turn that off. | `decision_exact_duplicate_tests` |

### 5.9 KEY: Keys, Encryption and Secrets at Rest

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| KEY-01 | Test | There is one encryption key. It is made once, never replaced, and kept in a file or secret store that only its owner can read. | `secret_key_tests`, `secret_key_integrity_tests`, `secret_key_file_write_tests`, `secret_key_source_tests`, `secret_key_store_tests` |
| KEY-02 | Test | A key of the wrong length, an empty key or a linked key file is refused and left as it is. A key write that stops part way leaves no key file. | `secret_key_integrity_tests`, `key_material_stop_tests` |
| KEY-03 | Test | The key of each subject is stored only in sealed form. | `dek_tests`, `dek_forget_tests`, `local_kms_db_tests`, `local_kms_db_envelope_tests`, `local_kms_db_format_tests`, `secret_seal_tests` |
| KEY-04 | Test | A key opens only the bank and the subject it was made for. | `subject_slot_tests`, `postgres_subject_slot_tests`, `subject_slot_guard_tests`, `bank_key_rekey_tests`, `bank_key_rekey_pg_tests` |
| KEY-05 | Test | Journal rows, summaries, sync copies and facts are sealed in the database. | `journal_seal_tests`, `journal_seal_slot_tests`, `memtree_seal_tests`, `sealed_copies_tests`, `triple_cipher` |
| KEY-06 | Test | The search index and the lookup keys show no stored text. | `index_store_lexical_security_tests`, `keyed_digest_tests` |
| KEY-07 | Review | Does every seal take a new random nonce and bind the sealed value to its place? One `file:line` for each seal. | Search `nonce`; `crates/clio-store/src/dek.rs`, `crates/clio-store/src/dek_envelope.rs`, `crates/clio-config/src/secret_seal.rs`, `crates/clio-compliance/src/export_seal.rs`, `crates/clio-sync/src/crypto.rs` |
| KEY-08 | Review | Does every key, nonce, token and salt come from the operating system's generator or a generator seeded by it? | Search `random` |
| KEY-09 | Review | Is every cipher, hash and key derivation a library call, with no own implementation? | Search `cipher`; `Cargo.lock` |
| KEY-10 | Test | A secret in the configuration is sealed or refused, and every printed form is masked. | `secret_tests`, `secret_inline_tests`, `secret_walk_tests`, `secret_key_report_tests`, `persist_seal_tests`, `persist_seal_gate_tests`, `persist_seal_write_tests` |
| KEY-11 | Test | Logs and telemetry carry no stored text and no secret. | `runtime_sinks_log_tests`, `clio-write/telemetry_tests` |
| KEY-12 | Review | Does no line of search `log` print stored text, a key, a token, or an address with a password? | Search `log` |
| KEY-13 | Review | Is key material held in a type that clears its memory, from the read to the last use? | Search `zeroize`; `crates/clio-config/src/secret_key.rs`, `crates/clio-config/src/sync_key_value.rs`, `crates/clio-store/src/dek.rs` |
| KEY-14 | Guard | The key can live in a real Linux secret service. | R5 succeeded |
| KEY-15 | Diff | Every change to an envelope, a key file or a key format since `BASE` has a test that reads the old form. | `git diff "$BASE" "$COMMIT" -- 'crates/clio-store/src/*envelope.rs' 'crates/clio-store/src/*seal.rs' 'crates/clio-store/src/local_kms*.rs' 'crates/clio-config/src/secret*.rs'` |

### 5.10 ERA: Erasure, Export and Import

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| ERA-01 | Test | In SQLite an erasure removes the rows, notes, facts, copies and derived rows of the subject, then its key. | `sqlite_erase_tests`, `sqlite_erase_notes_tests`, `erase_notes_repeat_tests`, `erased_item_note_tests`, `sqlite_erase_slot_tests`, `sqlite_erase_slot_copies_tests`, `sqlite_erase_subject_copies_tests`, `sqlite_erase_triples_tests`, `sqlite_erase_triples_seal_erase_tests`, `sqlite_erase_fan_out_tests`, `sqlite_erase_purge_tests` |
| ERA-02 | Test | In Postgres it does the same. | `postgres_erase_tests`, `postgres_erase/slot_tests`, `postgres_erase/note_purge_tests`, `erase_notes_repeat_tests`, `erased_item_note_tests`, `postgres_erase_records_tests`, `postgres_erase_retry_tests` |
| ERA-03 | Test | A crash in the middle leaves an erasure that can only finish. | `erase_crash_window_tests`, `postgres_erase_crash_window_tests` |
| ERA-04 | Test | A table that nobody classified counts as user data, and every table that holds a payload is known to the erasure. | `derived_tables_tests`, `clio-store/copy_owner_tests` |
| ERA-05 | Review | For each table of search `tables` that can hold data about a subject, does an erase statement or the loss of its key reach it, in SQLite and in Postgres? One `file:line` for each table and backend. | Search `tables`; `crates/clio-store/src/sqlite_erase.rs`, `crates/clio-store/src/postgres_erase.rs`, `crates/clio-store/src/derived_tables.rs` |
| ERA-06 | Test | Journal rows, dead letters, late copies and beliefs about an erased subject are blanked too. | `erase_sync_copies_tests`, `journal_seal_erased_tests`, `belief_subject_erased_tests`, `late_copy_tests`, `copy_owner_erase_tests`, `copy_text_name_tests` |
| ERA-07 | Test | The erasure service finishes, repeats or reports each part. It does not say "done" for a part that is open. | `clio-compliance/erase_tests`, `erase_slots_tests`, `erase_slots_reach_tests`, `copy_disposition_tests` |
| ERA-08 | Test | The refusal of an erased subject is written down before its key is lost, and survives a crash and a new process. | `erasure_journal_tests`, `erasure_journal_file_tests`, `denial_check_tests`, `durable_erasure_authority/sqlite`, `durable_erasure_authority/postgres`, `durable_erasure_authority/handoff` |
| ERA-09 | Test | No other path brings an erased subject back: export, restore, event review, peers. | `scenario_export_erase_restore`, `scenario_event_review`, `scenario_all_bank_peer`, `scenario_archive_presence`, `scenario_intent_outcome_faults`, `peer_erasure_acceptance/sqlite`, `peer_erasure_acceptance/postgres` |
| ERA-10 | Review | Does an erasure commit the purge and its marker, then destroy the key, then write the tombstone, in both backends? | `crates/clio-store/src/sqlite_erase.rs`, `crates/clio-store/src/postgres_erase.rs` |
| ERA-11 | Review | Does every erase step in SQLite run with `secure_delete` on, so that freed pages are overwritten? | `crates/clio-store/src/sqlite_erase.rs`, `crates/clio-store/src/pair_slot_store.rs`, `crates/clio-store/src/local_kms_schema.rs` |
| ERA-12 | Test | An export masks secrets, is sealed for its reader, and is written only under the export folder, never through a link. | `export_security_tests`, `export_seal_tests`, `export_custody_link_tests`, `export_custody_files_tests`, `clio-compliance/export_mask`, `export_destination_tests`, `portability_tools_tests` |
| ERA-13 | Test | An import reads only from that folder, has limits, checks its checksums first, passes the gate, and cannot store an erased subject. | `import_source_tests`, `import_read_bound_tests`, `import_value_bound_tests`, `import_secret_scrub_tests`, `import_restore_tests`, `import_erase_tests` |
| ERA-14 | Diff | Every table, column or file that can hold user data and is new since `BASE` is in ERA-05. | `git diff "$BASE" "$COMMIT" -- sql/ 'crates/clio-store/src/*converge*.rs' crates/clio-store/src/derived_tables.rs crates/clio-store/src/bank_registration.rs` |

### 5.11 BAK: Backup and Restore

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| BAK-01 | Test | A damaged, cut or dishonest archive is refused. | `container_corrupt_tests`, `container_tests`, `verify_hostile_duplicate_tests`, `verify_hostile_manifest_tests`, `verify_fault_tests`, `verify_bounds_tests`, `verify_key_integrity_tests`, `inventory_hostile_tests` |
| BAK-02 | Test | Unpacking writes only the declared members into the folder it was given, with limits on count and size. | `clio-backup/extract_tests`, `extract_bounds_tests`, `name_tests` |
| BAK-03 | Test | A backup is a consistent copy, and it gets its final name only when it is complete. | `create_tests`, `staging_tests`, `staging_journal_tests`, `atomic_publish_tests`, `snapshot_keys_tests`, `sqlite_snapshot_tests` |
| BAK-04 | Test | Pruning removes only archives inside the backup folder and follows no link. | `prune_delete_tests`, `prune_delete_containment_tests` |
| BAK-05 | Test | An old archive cannot bring back an erased subject. | `archive_authority_tests`, `restore_guard_tests`, `restore_guard_journal_tests`, `restore_guard_custody_tests`, `restore_guard_placement_tests`, `old_archive_restore/guard_cli`, `old_archive_restore/guard_cli_pg`, `old_archive_restore/guard_cli_erasure`, `old_archive_restore/guard_cli_erase_route`, `old_archive_restore/guard_cli_placement`, `old_archive_restore/belief_text_name` |
| BAK-06 | Test | A failed restore leaves the old store or the new one, whole, with the key that fits. | `restore_swap_tests`, `restore_swap_fault_tests`, `restore_swap_key_refusal_tests`, `restore_swap_lock_tests`, `restore_key_swap_tests`, `restore_key_swap_held_tests`, `restore_payload_place_tests`, `postgres_restore_tests` |
| BAK-07 | Review | Does every restore, for SQLite and for Postgres, pass the authority check, and again under the journal lock, before it places a file or a row? | Search `restore`; `crates/clio-compliance/src/restore_guard.rs`, `crates/clio/src/backup_restore_flow.rs` |
| BAK-08 | Review | Does each limit of `ReaderBounds` apply before the bytes are unpacked or stored? | `crates/clio-backup/src/container_reader.rs` |
| BAK-09 | Guard | Fuzzing the archive reader found no crash. | R8 succeeded; its log names `backup_container` and `backup_container_tar` |
| BAK-10 | Review | Is every archive, staged file and unpacked member created for its owner only? | `crates/clio-backup/src/staging.rs`, `crates/clio-backup/src/atomic_publish.rs`, `crates/clio-backup/src/extract.rs` |
| BAK-11 | Review | Does the manifest state whether the archive carries the key store, and does the runbook tell the reader what that means? | `crates/clio-backup/src/create.rs`, `crates/clio-backup/src/manifest.rs`, `docs/compliance-operator-runbook.md` |

### 5.12 SYN: Sync

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| SYN-01 | Test | A peer needs a token, and it pushes and pulls only the banks of that token. | `credential_tests`, `server_scope_tests`, `server_push_refused_tests` |
| SYN-02 | Test | The sync server binds outside loopback only when the deployment asks for it. | `bind_admission_tests`, `bind_warning_tests`, `sync_serve_bind_harness` |
| SYN-03 | Test | TLS works on both sides, and a client refuses a certificate it cannot check. | `server_tls_tests`, `clio-sync/tls_tests`, `sync_tls_tests` |
| SYN-04 | Test | With client encryption the wire and the server see no readable content. | `client_wire_blindness_tests`, `client_wire_digest_tests`, `client_plain_policy_tests`, `sync_wire_confidentiality_harness` |
| SYN-05 | Test | A sealed value opens only in the envelope it was sealed for, no nonce repeats, and an old key stays readable after a rotation. | `crypto_tests`, `crypto_nonce_tests`, `client_decrypt_tests`, `client_rotation_tests` |
| SYN-06 | Test | An old or future-dated change is refused, a repeated one is applied once, and the window of the configuration is the one in use. | `apply_freshness_tests`, `server_push_stale_tests`, `clock_tests`, `sync_tools_skew_tests` |
| SYN-07 | Test | Requests, pages, values and connections have limits on both sides. | `server_request_bounds_tests`, `server_conn_tests`, `server_connection_cap_tests`, `server_conn_refusal_tests`, `clio-sync/conn_pool_tests`, `client_pull_bound_tests`, `client_pull_size_tests`, `clio-sync/http_tests`, `clio-sync/protocol_tests` |
| SYN-08 | Test | A row of another bank is refused before it is opened, a sealed row passes the same checks as a plain one, and an erasure notice counts only from a trusted peer. | `client_bank_guard_tests`, `server_push_sealed_tests`, `client_pull_trust_tests` |
| SYN-09 | Test | An erased subject is not served and not taken back, its erasure notice reaches the peers, and a refused push leaves a record without content. | `denial_guard_carrier_tests`, `server_pull_erased_tests`, `server_pull_withhold_tests`, `refused_push_tests` |
| SYN-10 | Test | Sync keys are kept like the main key: owner only, no link followed, rotation and removal complete. | `sync_key_tests`, `sync_key_store_tests`, `sync_key_file_tests`, `sync_key_file_identity_tests`, `sync_key_file_remove_tests`, `sync_key_gate_tests`, `sync_key_dir_gate_tests`, `sync_key_rotation_tests`, `sync_key_rotation_gen_tests`, `sync_key_retire_tests`, `sync_key_value_tests`, `sync_tools_key_tests` |
| SYN-11 | Review | Does no route handler run before the credential check, and does each handler ask `bank_authorized` for every bank it reads or writes? | `crates/clio-sync/src/server_conn.rs`, `crates/clio-sync/src/server_push.rs`, `crates/clio-sync/src/server_pull.rs`, `crates/clio-sync/src/server.rs` |
| SYN-12 | Diff | Every change to the wire format since `BASE` keeps the checks of SYN-05 and SYN-06. | `git diff "$BASE" "$COMMIT" -- crates/clio-sync/src/protocol.rs crates/clio-sync/src/envelope.rs crates/clio-sync/src/crypto.rs crates/clio-sync/src/journal_row.rs` |

### 5.13 FIL: Filesystem and Other Programs

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| FIL-01 | Test | The store and its side files are opened for the owner only, and never through a link. | `sqlite_path_tests`, `sqlite_permissions_tests`, `sqlite_vfs_tests`, `local_kms_db_tests`, `kms_path_tests` |
| FIL-02 | Test | A restore waits for every process that has the store open. | `store_lock_tests`, `store_lock_process_tests` |
| FIL-03 | Test | The configuration file is written whole, with a backup, and a changed file is not overwritten. | `persist_tests`, `persist/save_tests`, `persist/write_tests`, `persist/backup_refusal_tests`, `persist/load_tests`, `persist/path_tests` |
| FIL-04 | Test | A program that Clio starts is the one it checked. | `df_pin_tests`, `free_space_pin_tests`, `restore_space_df_tests` |
| FIL-05 | Review | Does every line of search `spawn` start a program that the code names, with a list of arguments and no shell? | Search `spawn` |
| FIL-06 | Test | Installing and removing skills and agent settings touches only its own files and follows no link. | `skill_install_dir_links_tests`, `skill_uninstall_guard_tests`, `agent_harness_write_tests`, `agent_harness_write_install_tests`, `agent_harness_write_install_refusal_tests`, `agent_harness_write_backup_tests`, `agent_harness_write_toctou_tests`, `instruction_block_tests` |
| FIL-07 | Test | On Windows a link or junction at a key, token, store or backup path is refused. | R4: `ran` on its log for `link_open_tests`, `sqlite_vfs_windows_tests`, `store_lock_windows_tests` and `prune_delete_non_unix_tests` prints no line without a pass whose name has `reparse_point` or `prune` |
| FIL-08 | Review | Is every file that can hold a secret or stored text created new, for the owner only, and opened without following a link? | Search `nofollow` |
| FIL-09 | Review | Does every line of search `remove` act on a path that Clio made or checked, and not on one that a caller named? | Search `remove` |
| FIL-10 | Review | Can no environment variable of search `env` switch off a protection without a warning or a documented reason? | Search `env` |

### 5.14 OUT: Output Boundary and Outbound Requests

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| OUT-01 | Test | Stored text stays inside its fence. It cannot close it, start a line of its own or hide characters. | `fence_tests`, `pack_fence_tests`, `compose_fence_tests`, `render_tests`, `read_hidden_text_test` |
| OUT-02 | Test | The tool list, its schemas and the skill text that agents read are the reviewed ones. | `clio-mcp/schema_tests`, `schema_hash_tests`, `schema_source_text_tests`, `skill_drift/catalog_hash` (its one ignored test writes the file and checks nothing), `skill_drift/ownership`, `skill_drift/router_policy` |
| OUT-03 | Diff | Every change since `BASE` to text that agents read was meant. | `git diff "$BASE" "$COMMIT" -- skills crates/clio-types/src/mcp_tools.rs 'crates/clio-mcp/src/schema*'` |
| OUT-04 | Test | A caller cannot point Clio at an address on the local or private network. | `net_tests`, `provider_destination_tests`, `provider_adapter_destination_tests`, `http_public_tests`, `clio-index/http_tests` |
| OUT-05 | Test | A provider credential goes only to its own provider and never into an answer. | `provider_credentials_tests` |
| OUT-06 | Test | In a model request the source text cannot leave its section, and secrets are masked before it is sent. | `extract_chat_egress_tests` |
| OUT-07 | Review | Does every line of search `connect` go to an address of the deployment's configuration or through the address policy, and are the release check and the model download the only calls with a fixed address? | Search `connect`; `crates/clio-types/src/net.rs`, `crates/clio/src/version_check_release.rs`, `crates/clio/src/setup_extract_model_download.rs` |

### 5.15 BND: Limits and Parsers

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| BND-01 | Test | The size and the number of values of a request are counted before it is parsed. | `json_bound_tests`, `stdio_frame_bounds_tests`, `http_request_bounds_tests`, `tools_page_bounds_tests` |
| BND-02 | Test | Text checks take time in proportion to the text. | `linear_walks_test`, `verify_edge_tests`, `verify_entity_tests` |
| BND-03 | Guard | Fuzzing found no crash, and every fuzz target is in the nightly run. | R8 succeeded; `python3 scripts/fuzz_target_check.py` exits 0 |
| BND-04 | Review | Is every parse of caller text in search `json` behind the limit of BND-01 or a limit of its own? | Search `json`; `crates/clio-types/src/json_bound.rs` |
| BND-05 | Review | Does every read of search `read` have a limit, or read a file that only Clio writes? | Search `read` |
| BND-06 | Review | Does every line of search `sql-format` put only names from the code into the statement, and every value into a parameter? | Search `sql-format` |

### 5.16 MIG: Migrations

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| MIG-01 | Test | An older store opens with the current schema and all its rows, in SQLite and in Postgres. | `migrate_tests`, `migrate_canonical_tests`, `migrate_compliance_slots_tests`, `schema_converge_tests` |
| MIG-02 | Test | Added columns get the right value for old rows. | `migrate_source_type_backfill_tests`, `migrate_source_type_backfill_pg_tests`, `migrate_ts_backfill_tests` |
| MIG-03 | Test | A store of the last release moves to one key for each bank, and a move that stopped goes on at the next start. | `bank_key_slots/released`, `bank_key_slots/unfinished`, `local_kms_migrate_tests`, `local_kms_db_format_tests` |
| MIG-04 | Test | The last release refuses a store of this build and changes nothing in it. | `bank_key_slots/older_release`, from the second job of R1 |
| MIG-05 | Review | Does each step that rewrites rows run in one transaction, or find out at the next start where it stopped? | `crates/clio-store/src/migrate_source_type_backfill.rs`, `crates/clio-store/src/migrate_ts_backfill.rs`, `crates/clio-store/src/local_kms_migrate.rs`, `crates/clio-store/src/journal_seal.rs` |
| MIG-06 | Review | Does a step that moves readable text to a sealed form overwrite the old text? | `crates/clio-store/src/sqlite.rs`, `crates/clio-store/src/local_kms_migrate.rs` |
| MIG-07 | Diff | Every schema change since `BASE` has a step for old stores and a test of it. | `git diff "$BASE" "$COMMIT" -- sql/ 'crates/clio-store/src/*converge*.rs' 'crates/clio-store/src/*migrate*.rs'` |

### 5.17 TST: Health of the Evidence

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| TST-01 | Guard | Every test of the workspace ran and passed. | The line `Summary [` in the log of R1: as many passed as run, and as many skipped as search `ignored` prints |
| TST-02 | Guard | No workflow lets the Postgres tests skip. | Search `skip-switch` prints nothing |
| TST-03 | Review | Does every test of search `ignored` give a reason, and does another job run it? | Search `ignored` |
| TST-04 | Review | For every line of search `silent-skip`, does the log of R1 show that the test did not take that way out? A passing test hides its output, so a line with no other evidence is `not checked`. | Search `silent-skip` |
| TST-05 | Diff | Every test file deleted since `BASE` was replaced, or its subject is gone. | `git diff --diff-filter=D --name-only "$BASE" "$COMMIT" -- '*_tests.rs' '*_test.rs' 'crates/*/tests/*'` |
| TST-06 | Review | Does every security fix that a release contains have a regression test at `COMMIT`? | `gh issue list --label area:security --state closed --limit 1000`; one test for each issue that a pull request fixed |

### 5.18 DOC: Claims

| ID | Kind | What must hold | Answer from |
|---|---|---|---|
| DOC-01 | Review | Does every security or privacy claim in the public documents have a passing check here? One row for each claim. A claim with no check is a fail. | `README.md`, `docs/quick-setup.md`, `docs/install-instruction-blocks.md`, `docs/compliance-operator-runbook.md`, `docs/windows-store-paths.md`, `docs/sync-stalled-pull.md` |
| DOC-02 | Review | Do the steps of the release page match what the workflow and the installer do? | `docs/release-signing.md`, `.github/workflows/release.yml`, `scripts/install.sh` |
| DOC-03 | Review | Do the lists "Owns" and "Does not own" of these modules describe the code? | `crates/clio-mcp/src/http_start_guard.rs`, `crates/clio-store/src/sqlite_erase.rs`, `crates/clio-compliance/src/restore_guard.rs`, `crates/clio-config/src/secret_key.rs`, `crates/clio-sync/src/credential.rs` |
| DOC-04 | Test | Every command in the CLI reference exists. | `cli_reference_golden/main` |

## 6. Coverage

### 6.1 Areas

In each area the checks look at four things. `not checked` stands where no check exists, with the reason.

| Area | Authorization | Input validation | Dependencies and configuration | Scanner and policy results |
|---|---|---|---|---|
| Transport and authentication (NET) | NET-01, NET-02, NET-03, NET-04, NET-05, NET-06, NET-07, NET-08, NET-14 | NET-01, NET-09, NET-10 | NET-03, NET-11, NET-12, NET-13, SUP-13 | NET-15, SCN-03, SCN-05 |
| Authorization and scope (SCO) | SCO-01, SCO-02, SCO-03, SCO-04, SCO-05, SCO-06, SCO-07, SCO-10, SCO-11 | SCO-08, SCO-09 | SCO-02, SCO-12 | SCN-05 |
| Admission, provenance and integrity (ADM) | ADM-04, ADM-08 | ADM-01, ADM-02, ADM-05, ADM-06, ADM-07, ADM-10 | ADM-08, ADM-10 | ADM-03, ADM-09, SCN-02 |
| Keys, encryption and secrets at rest (KEY) | KEY-01, KEY-04 | KEY-02, KEY-10 | KEY-03, KEY-05, KEY-06, KEY-07, KEY-08, KEY-09, KEY-13, KEY-14, KEY-15 | KEY-11, KEY-12, SCN-05, SCN-08 |
| Erasure, export and import (ERA) | ERA-08, SCO-06, SCO-11 | ERA-12, ERA-13 | ERA-01, ERA-02, ERA-03, ERA-04, ERA-05, ERA-06, ERA-07, ERA-09, ERA-10, ERA-11, ERA-14 | SCN-02, SCN-05 |
| Backup and restore (BAK) | BAK-05, BAK-07, BAK-10 | BAK-01, BAK-02, BAK-04, BAK-08 | BAK-03, BAK-06, BAK-11 | BAK-09, SCN-05 |
| Sync (SYN) | SYN-01, SYN-02, SYN-08, SYN-11, SCO-05 | SYN-06, SYN-07, SYN-09 | SYN-03, SYN-04, SYN-05, SYN-10, SYN-12 | SCN-05 |
| Filesystem and other programs (FIL) | FIL-01, FIL-02, FIL-08 | FIL-04, FIL-05, FIL-06, FIL-09 | FIL-03, FIL-10 | FIL-07, SCN-05 |
| Output boundary and outbound requests (OUT) | OUT-04, OUT-05 | OUT-01, OUT-06 | OUT-02, OUT-07 | OUT-03, SCN-01 |
| Limits and parsers (BND) | `not checked`: a limit applies before Clio knows the caller, so there is nothing to authorize | BND-01, BND-02, BND-04, BND-05, BND-06 | SUP-03 | BND-03, SCN-03, SCN-04 |
| Migrations (MIG) | MIG-04 | MIG-01, MIG-05, MIG-06 | MIG-02, MIG-03, MIG-07 | SCN-02 |
| Supply chain and release (GOV, SCN, SUP, REL) | GOV-01, GOV-02, GOV-03, GOV-04, GOV-05, GOV-06, GOV-11, SUP-09, SUP-10, REL-02 | SUP-08, REL-04, REL-05, REL-09 | SUP-01, SUP-02, SUP-03, SUP-04, SUP-05, SUP-06, SUP-07, SUP-11, SUP-12, REL-03, REL-08, GOV-07 | SCN-01, SCN-02, SCN-03, SCN-05, SCN-06, SCN-07, SCN-08, SCN-09, SCN-10, GOV-08, GOV-09, GOV-10, REL-01, REL-06, REL-07 |

The rows INV-01, INV-02, INV-03, INV-04, INV-05, INV-06, INV-07, TST-01, TST-02, TST-03, TST-04, TST-05, TST-06, DOC-01, DOC-02, DOC-03 and DOC-04 serve every area: they show that the evidence is for this commit, that it is whole, and that the documents say what the checks show.

### 6.2 Critical Paths

A path passes only when every check in its row passes. One failed check fails the path.

| Critical path | Files | Checks | Of these, a test or a CI job |
|---|---|---|---|
| Who may connect, and with which token | `crates/clio-mcp/src/http_*.rs`, `crates/clio-mcp/src/method_guard.rs`, `crates/clio-config/src/auth_tokens*.rs` | NET-01, NET-02, NET-03, NET-04, NET-05, NET-06, NET-07, NET-08, NET-09, NET-10, NET-11, NET-14, SCO-01, SCO-02, SCO-03 | NET-01, NET-03, NET-04, NET-06, NET-08, NET-09, NET-10, NET-14, SCO-01, SCO-02, SCO-03 (R1) |
| Keys at rest | `crates/clio-config/src/secret*.rs`, `crates/clio-store/src/*_envelope.rs`, `crates/clio-store/src/*_seal.rs`, `crates/clio-store/src/local_kms*.rs` | KEY-01, KEY-02, KEY-03, KEY-04, KEY-05, KEY-06, KEY-07, KEY-08, KEY-09, KEY-10, KEY-11, KEY-12, KEY-13, KEY-14, KEY-15 | KEY-01, KEY-02, KEY-03, KEY-04, KEY-05, KEY-06, KEY-10, KEY-11 (R1), KEY-14 (R5) |
| Erasure, export and import | `crates/clio-compliance/src/`, `crates/clio-store/src/*erase*.rs` | ERA-01, ERA-02, ERA-03, ERA-04, ERA-05, ERA-06, ERA-07, ERA-08, ERA-09, ERA-10, ERA-11, ERA-12, ERA-13, ERA-14, SCO-06, SCO-11 | ERA-01, ERA-02, ERA-03, ERA-04, ERA-06, ERA-07, ERA-08, ERA-09, ERA-12, ERA-13, SCO-06 (R1) |
| Backup and restore | `crates/clio-backup/src/`, `crates/clio-store/src/*restore*.rs` | BAK-01, BAK-02, BAK-03, BAK-04, BAK-05, BAK-06, BAK-07, BAK-08, BAK-09, BAK-10, BAK-11, FIL-02 | BAK-01, BAK-02, BAK-03, BAK-04, BAK-05, BAK-06, FIL-02 (R1), BAK-09 (R8) |
| Sync | `crates/clio-sync/src/`, `crates/clio-config/src/sync_key*.rs` | SYN-01, SYN-02, SYN-03, SYN-04, SYN-05, SYN-06, SYN-07, SYN-08, SYN-09, SYN-10, SYN-11, SYN-12, SCO-05 | SYN-01, SYN-02, SYN-03, SYN-04, SYN-05, SYN-06, SYN-07, SYN-08, SYN-09, SYN-10, SCO-05 (R1) |
| Migrations | `sql/`, `crates/clio-store/src/migrate*.rs` | MIG-01, MIG-02, MIG-03, MIG-04, MIG-05, MIG-06, MIG-07 | MIG-01, MIG-02, MIG-03, MIG-04 (R1) |

### 6.3 Checks That Are Easy to Leave Out

An audit that asks only how a protection could be broken misses these rows. The table says what each group adds.

| Checks | What they add |
|---|---|
| INV-01, INV-03, INV-04, INV-05, INV-06, INV-07 | The commit itself: every change came through a green pull request, and no guard or allow-list was loosened on the way |
| GOV-01, GOV-03, GOV-06, GOV-07, GOV-08, GOV-09, GOV-11 | Who may pass the branch rules, where the signing key is kept, whether a published release can change, secret scanning, private reports, code owners |
| SCN-01, SCN-02, SCN-03, SCN-04, SCN-06, SCN-07, SCN-10 | The policy scripts with their self-tests, the reason for every suppression, false positive and dismissed alert |
| SUP-01, SUP-03, SUP-04, SUP-05, SUP-07, SUP-08, SUP-11, SUP-12, SUP-13 | One crate source, use of the lock file, one toolchain, one build script, checkers that a pull request cannot change |
| REL-03, REL-06, REL-07, REL-08, REL-09 | What was published: its checksums and signature, the steps its run passed, the folder it is installed to |
| NET-08, NET-12, NET-13, NET-14, NET-15 | A token file that changes while the server runs, TLS to Postgres, the token commands, the MCP specification |
| SCO-07, SCO-09, SCO-11, SCO-12 | The wrapper tool, a call without a bank, the privilege check of each compliance action, tools added since the last audit |
| ADM-08, ADM-09, ADM-10 | Writes of an older release, events of refused writes, repeated text |
| KEY-02, KEY-05, KEY-06, KEY-08, KEY-09, KEY-13, KEY-15 | Damaged keys, sealed copies and index entries, random sources, library ciphers, memory that is cleared, old formats that still open |
| ERA-03, ERA-04, ERA-07, ERA-10, ERA-11, ERA-14 | A crash in the middle, tables that nobody classified, honest reports, order of the steps, freed pages, new tables |
| BAK-03, BAK-04, BAK-06, BAK-10, BAK-11 | Whole backups, pruning, failed restores, private files, what the manifest says |
| SYN-02, SYN-04, SYN-05, SYN-09, SYN-10, SYN-12 | Start decision, what the wire shows, binding of sealed values, erased subjects on peers, sync key files, wire changes |
| FIL-02, FIL-03, FIL-04, FIL-05, FIL-09, FIL-10 | Locks, the configuration file, the programs Clio starts, removed paths, environment variables |
| OUT-02, OUT-03, OUT-04, OUT-05, OUT-06, OUT-07 | The published tool text, outbound addresses, provider credentials, model requests |
| BND-02, BND-04, BND-05, BND-06 | Each parse, read and formatted statement, line by line |
| MIG-01, MIG-02, MIG-03, MIG-04, MIG-05, MIG-06, MIG-07 | Old stores that open, an old release that refuses, steps that stop half way, text left behind by a step |
| TST-01, TST-02, TST-03, TST-04, TST-05, TST-06 | The evidence itself: tests that ran, none switched off, none skipped in silence |
| DOC-01, DOC-02, DOC-03, DOC-04 | Each claim of the documents has a check, or fails |

## 7. What These Checks Cannot Prove

A pass shows that a named protection was in place at `COMMIT` and gave the stated result. It does not show that nobody can get past it: this audit attacks nothing. A report with only passes does not mean that Clio is secure, and the report says so in its first lines. Each question below stays `not checked` in every report.

| ID | What stays open | Why |
|---|---|---|
| LIM-01 | That no defect exists, and that no protection can be passed. | A test covers the cases someone wrote, and a fuzz run covers the inputs it reached. A race can hide from both. Only an attack could show more |
| LIM-02 | That a guard or a named search sees every form of a pattern. | Both match text. A macro, a renamed helper or generated code can pass |
| LIM-03 | That response times reveal nothing about a token, a bank or a subject. | NET-07 shows one constant-time comparison. Nobody measures a running server |
| LIM-04 | The behaviour on macOS, and on Windows outside FIL-07. | R1 runs on Linux. The macOS keychain tests need a user session, and some Windows tests are in no CI filter |
| LIM-05 | That no copy of erased text or of a key stays on the disk, in a file system snapshot, in swap or in memory. | SQLite overwrites the pages it frees, but flash storage, journals of the file system and backups made by other tools keep old blocks |
| LIM-06 | What a Postgres server keeps: its write-ahead log, replicas, dumps and access rights. | They belong to the server that a person runs. The tests use an empty container |
| LIM-07 | How a real agent treats the text that Clio returns. | The fence marks stored text as data. Whether a model obeys text inside it needs a live agent |
| LIM-08 | How a real provider, a proxy or a second machine behaves. | The tests use local servers. A live service could answer otherwise |
| LIM-09 | That third-party crates, actions and the compiler are honest and free of defects. | A checksum shows the origin of a file, not its quality |
| LIM-10 | That no dependency has a vulnerability. | A scanner knows only published ones, and its data is always behind |
| LIM-11 | Any setting before or after the moment it was read. | An administrator can change it at any time |
| LIM-12 | That a reader saw everything. | A Review check depends on who reads. The second reader makes a mistake less likely, not impossible |

## 8. Report

The report stays in `REPORT_DIR`, outside the repository.

```text
# Clio Defensive Audit Report

Commit: <COMMIT>          Base: <BASE>          Date: <RUN_DATE>
Playbook revision: <n>    Areas: <AREAS>
Reader: <person, or agent and model>    Second reader: <person, or agent and model>

## Result
Pass <n>, fail <n>, not checked <n>, total <rows of section 5 in AREAS>.
This audit attacked nothing. A pass does not show that a protection cannot be broken.

| Area | Pass | Fail | Not checked | Area passes |
| Critical path | Failed checks | Checks not checked | Path passes |

## Failed Checks
| ID | What was found | Evidence | What it puts at risk | Where else (search and result) | Reported as |

## Not Checked
| ID | Reason | What would answer it |

## Changes Since BASE
One line for each changed allow-list, guard, suppression, dependency and setting.

## Passed Checks
| ID | Evidence |

## Limits
Each limit of section 7 that applies, with the passed checks it applies to.

## Proposed Checks
| Question | Kind | Evidence that would answer it | Why no existing row covers it |
```

- The three counts add up to the number of rows. A missing row is `not checked`, never left out.
- A failed check that could help an attacker goes only to the private report form. Any other failed check becomes an issue.
- The report does not use the words secure, safe or proven for Clio. It names the check and its result.
- A fix ships with a test that fails without it. The next audit runs the failed check again at the new commit.

## 9. Self-Check

Run this at the start of each audit (INV-02) and in every pull request that changes this file. It needs the functions of section 4. Every line it prints is a mistake in this file.

```bash
P=docs/auditing-clio-defensive.md
ids() { grep -owE '[A-Z]{3}-[0-9]{2}' | sort -u; }
checks() { sed -n '/^## 5\./,/^## 6\./p' "$P"; }

# Every path exists. A name with * must match a tracked file.
grep -oE '(\.github|\.config|crates|docs|scripts|skills|sql|fuzz|dev|signatures)/[A-Za-z0-9_.*/-]*' "$P" | sed 's/[.]$//' | sort -u | grep -v '^dev/null' |
  while IFS= read -r p; do [ -n "$(git ls-files -- "$p" | head -1)" ] || echo "no such path: $p"; done

# Every test file named in a Test row, or read by FIL-07, exists and has a test.
checks | grep -E '^\| ([A-Z]{3}-[0-9]{2} \| Test|FIL-07) ' | awk -F' [|] ' '{ print $4 }' | grep -oE '`[a-z0-9_/-]+`' | tr -d '`' | sort -u | grep -vxE 'ran|reparse_point|prune' |
  while IFS= read -r n; do [ -n "$(files_of "$n")" ] || echo "no such test file: $n"; done

# Every workflow, make target and script command exists.
grep -oE '`[a-z-]+\.yml`' "$P" | tr -d '`' | sort -u | while IFS= read -r w; do [ -e ".github/workflows/$w" ] || [ -e "$w" ] || echo "no such workflow: $w"; done
grep -oE '`make [a-z-]+' "$P" | sort -u | while read -r _ t; do grep -qE "^${t}[a-z-]*:" Makefile mk/*.mk || echo "no such target: $t"; done

# Every used ID is defined once, and every check appears in section 6.
rows() { sed '/^## 6\./,/^## 7\./d' "$P" | grep -oE '^\| [A-Z]{3}-[0-9]{2} \|'; }
rows | sort | uniq -d | sed 's/^/defined twice: /'
comm -23 <(ids < "$P") <(rows | ids) | sed 's/^/not defined: /'
comm -13 <(sed -n '/^### 6\.1/,/^### 6\.2/p' "$P" | ids) <(rows | ids) | grep -v '^LIM' | sed 's/^/not in section 6.1: /'

# Every named search exists and runs.
{ checks | grep -oE '[Ss]earch(es)? `[a-z-]+`' | grep -oE '`[a-z-]+`'; } | tr -d '`' | sort -u |
  while IFS= read -r n; do find_at "${COMMIT:-HEAD}" "$n" > /dev/null || echo "no such search: $n"; done
```

## 10. Maintenance

- A pull request that renames or removes a test, script, workflow job or setting named here updates the row in the same pull request.
- A new listener, tool, table with user data, key, archive member, sync route, migration, outbound destination or workflow trigger needs a row, or a named search that finds it.
- A fixed finding gets its regression test first. It gets a row here only when no row covers its class. The row names the test and describes no attack.
- An ID is never given to another check. A removed check stays in the revision history with its reason.
- This file is public. It holds no audit result, no unfixed finding, no advisory text and no input that breaks something.

### Revision History

| Revision | Date | Change |
|---|---|---|
| 1 | 2026-12-27 | First version |
