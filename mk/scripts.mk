# The self-tests and the suites that live under `scripts/`. These files decide what the gates report and whether they report it at all: `scripts/gate.py` answers a repeated heavy command with a stored verdict, and `scripts/scoped_runner.py` decides which packages a scoped gate measures, so a wrong answer in either lands on an unrelated check rather than on the thing that is wrong.
#
# One target per suite, and one CI step per suite in each job, because `make` stops at the first failing command. A single target running all of them reports one failure even when three suites are broken, and the check list shows one status where there is one per suite. A suite may run in a second job when that job checks it on another operating system, and `scripts/ci_parity_check.py` lists those suites in one place, so a new one has to be added on purpose. Three of them had no step in CI on master and nothing ran them there; the others were steps of their own, and kept their names.
#
# What each one is, taken from its own file. `gate.py` answers whether to run a heavy command and what verdict to store, so its suite is the one that matters most here. `lint_scope_check.py` reads the Makefile, `mk/*.mk`, the workflows and the root manifest, and refuses a clippy run that could select fewer crates than the file claims it selects. `toolchain_pin_check.py` refuses a workflow that installs a compiler other than the pin. The two are separate files because they answer unrelated questions and a reader debugging one should not have to read the other to find out which file to open. `workflow_expression_check.py` refuses a `run:` body that holds a `${{ ... }}` expression, which the engine expands before the shell sees the line, so the command text is not the text in the file. `span_verify.py` is not machinery: it is the reference span-grounding check that `extract_quality.py` imports, and running it directly executes the self-check in its `__main__`. `test_phase_timer.py` and the `test_precommit*.py` files are suites for the phase timer and the pre-commit runner. `coverage_surface_check.py` reads the coverage commands in the Makefile and `mk/*.mk`, the workflows and the gate's own two command builders, and refuses a shape that could no longer measure one run and report it once: a per-package run nothing keeps inside its selection, one command doing both jobs at once, and a report step whose merge one malformed buffer can end. `gate_boundary_check.py` is the admission tripwire: its subject is every crate, so it runs here rather than as a `#[test]` a scoped closure may not reach. `env_mutation_check.py` is the same shape of tripwire for process-global environment mutation in any crate. `fuzz_target_check.py` refuses a cargo-fuzz build that names no `--target`, and runs in the workflow expression suite, because that suite already reads the `run:` bodies.
#
#  make scripts-check                   all of them, stopping at the first failure
#  make scripts-check-precommit         one of them, named
scripts-check: scripts-check-gate scripts-check-scoped-runner \
	scripts-check-lint-scope scripts-check-toolchain-pin \
	scripts-check-workflow-expressions scripts-check-span \
	scripts-check-phase-timer \
	scripts-check-precommit scripts-check-coverage-surface \
	scripts-check-coverage-policy scripts-check-gate-boundary \
	scripts-check-gate-install scripts-check-quick \
	scripts-check-ci-parity scripts-check-compose-model \
	scripts-check-changelog scripts-check-prose \
	scripts-check-env-mutation scripts-check-exec-tempdir \
	scripts-check-lockfile-diff scripts-check-git-hygiene \
	scripts-check-prompt-surface scripts-check-release-gate \
	scripts-check-diff-sentry-filter scripts-check-diff-scan-allow \
	scripts-check-workflow-trust \
	scripts-check-claude-plugin scripts-check-hermes-plugin scripts-check-harness-live \
	scripts-check-policy-checkers

scripts-check-gate:
	python3 scripts/gate.py --self-test

# The scoped runner's own tests, including the source matcher that decides a no-code file. It is the gate CI runs, so a break in its selection or its judgement would land on every other check.
scripts-check-scoped-runner:
	python3 scripts/scoped_runner.py --self-test

scripts-check-lint-scope:
	python3 scripts/lint_scope_check.py --self-test
	python3 scripts/lint_scope_check.py

# The admission gate-boundary tripwires. Their subject is every `.rs` file under `crates/`, so they must run on every change rather than only when the scoped closure happens to reach `clio-store`; a `#[test]` there could not promise that, which is why this is a script. Reads source only; runs no build.
scripts-check-gate-boundary:
	python3 scripts/gate_boundary_check.py --self-test
	python3 scripts/gate_boundary_check.py

scripts-check-toolchain-pin:
	python3 scripts/toolchain_pin_check.py --self-test
	python3 scripts/toolchain_pin_check.py

# Whether every `run:` body reads the way the runner reads it: no `${{ ... }}` expression, and every cargo-fuzz build names its target triple. The fuzz check is a file of its own because it answers another question. It runs here, not as a CI step of its own, because ci.yml is over the 450-line limit and this step already reads the run bodies. Reads the workflows, the Makefile, mk/*.mk and scripts/*.sh; runs no build. The runner check, which refuses a macOS runner in any workflow but release.yml, reads the same workflows and runs here for the same reason.
scripts-check-workflow-expressions:
	python3 scripts/workflow_expression_check.py --self-test
	python3 scripts/workflow_expression_check.py
	python3 scripts/fuzz_target_check.py --self-test
	python3 scripts/fuzz_target_check.py
	python3 scripts/workflow_runner_check.py --self-test
	python3 scripts/workflow_runner_check.py

scripts-check-span:
	python3 scripts/span_verify.py

scripts-check-phase-timer:
	python3 scripts/test_phase_timer.py

scripts-check-precommit:
	python3 scripts/test_precommit.py
	python3 scripts/test_precommit_scopes.py
	python3 scripts/test_precommit_shim.py
	python3 scripts/test_precommit_all_files.py
	python3 scripts/test_pre_push.py

# Whether the coverage surface can still measure one run and report it once. The test/report split gives hygiene steps a boundary: remove old selected binaries before building, drop unreadable buffers and foreign binaries before the report, and use a merge mode that isolates a bad buffer; the package diagnostic builds in its own instrumented directory. These protections are invisible to a passing run, which is why nothing else in the tree would notice their removal. Runs no build and no coverage command.
scripts-check-coverage-surface:
	python3 scripts/coverage_surface_check.py --self-test
	python3 scripts/coverage_surface_check.py

# Whether the tree still holds exactly one coverage rule. The four rules that were not this one all arrived in changes about something else, and nothing stopped them, so this states the rule as shapes that must not come back: a threshold flag handed to the coverage tool, a retired mechanism by name, a second threshold constant, a second place a line percentage is compared, and prose that reads as a live second criterion. It is a lint over a closed list, not a proof, and its own header says where it cannot see. Runs no build and no coverage command.
scripts-check-coverage-policy:
	python3 scripts/coverage_policy_check.py --self-test
	python3 scripts/coverage_policy_check.py

# Whether the gate installer tells the truth about a shim it just linked. A symlink that comes after the real tool on PATH never runs, and the installer used to print a success line for it. This pins the NOT ACTIVE message and the non-zero exit, with a controlled PATH so the answer is the same on any host. It also pins that the gate installer creates a missing destination without group or other write under umask 002, and refuses a destination, or the nearest existing parent of a missing one, that group or other can write to. The third command covers the release installer with a generated keypair swapped into a copy of the script: it drives `main` end to end against a fixture release, installs only when the signature verifies, and refuses a signature over other bytes or a missing, empty, or non-regular signature file. That key is not the tree key; the release job is what compares the signing secret with the key built into `scripts/install.sh`. It also covers the step that writes the binary: an entry planted where the install stages the file is left untouched, a directory group or other can write to, or that another account owns, is refused before anything is downloaded, links on the way to the install directory are resolved once and the binary is written through the resolved path, and both the GNU and the BSD `stat` output are read as the octal mode. The fourth command covers the key pin: the installer installs only when the fingerprint list from agentmemoir.com, or CLIO_RELEASE_KEY_SHA256, holds its key, refuses an unlisted key and an unreachable list before it downloads anything from the release, and the tree states one fingerprint in the installer, the release workflow, and the signing doc. A keypair is generated for every case, so this runs with no network and no host key material.
scripts-check-gate-install:
	python3 scripts/test_gate_install.py
	python3 scripts/test_gate_install_profiles.py
	python3 scripts/test_install_manifest.py
	python3 scripts/test_install_dir.py
	sh scripts/test_gate_shim_trust.sh
	python3 scripts/test_install_key_pin.py

# Whether CI runs every suite `scripts-check` runs, and nothing else. A suite added here with no step in the workflow runs on a developer's machine and nowhere else, which is how the gate installer check and the Quick check went unrun. It also names the suites that run in more than one job, so a second runner is added on purpose. It also runs the self-test of `ci_gate.py`, which decides the required check `pr-ok`: the result table, the path matching, and that `pr-ok` needs every job in ci.yml. It runs here, not as a CI step of its own, to keep ci.yml under the 450-line limit. Reads this file and the workflow; runs no build.
.PHONY: scripts-check-ci-parity
scripts-check-ci-parity:
	python3 scripts/ci_parity_check.py --self-test
	python3 scripts/ci_parity_check.py
	python3 scripts/ci_gate.py --self-test

# Whether the Makefile's compose path still refuses to start the extract service
# without its model. `make compose up` runs `docker compose` itself, so the
# check inside the CLI does not run there, and a rename of the profile, of the
# arch overlay, or of the model file would otherwise break the guard with
# nothing to report it. Runs a stand-in engine: no container and no build.
scripts-check-compose-model:
	python3 scripts/test_compose_extract_model.py

# Whether every changelog fragment is named and written to the rule, and whether
# a change to product code carries one. Reads the fragments and, when
# CHANGELOG_BASE names the diff base (CI sets it from the scoped base), the
# diff; runs no build.
scripts-check-changelog:
	python3 scripts/changelog_fragments.py --self-test
	python3 scripts/changelog_fragments.py --check

# Whether prose stays one paragraph per line, so the reader's viewer does the
# wrapping. Reports indented continuations and consecutive prose lines outside
# fenced blocks, HTML comments, and YAML frontmatter. Runs no build.
scripts-check-prose:
	python3 scripts/check_prose.py --self-test
	python3 scripts/check_prose.py

# Whether a Rust source file mutates the process-global environment. Its subject
# is every crate, like the gate-boundary tripwires, so it runs here rather than
# as a `#[test]` a scoped closure may not reach; a `set_var` in a test races
# every test running beside it. Reads source only; runs no build.
scripts-check-env-mutation:
	python3 scripts/env_mutation_check.py --self-test
	python3 scripts/env_mutation_check.py

# The executable-directory helper: parallel probes of one directory do not
# collide (issue #323). The test lives beside the helper it checks.
scripts-check-exec-tempdir:
	python3 scripts/exec_tempdir_selftest.py

# Whether the lockfile summary a pull request publishes names the crates that actually moved. The summary workflow reads two revisions with `git show` and compares them at the crate level, because a textual diff of a sorted, checksum-carrying file hides which crate went from which version to which. Its fixtures cover the added, removed, and updated rows, a name that holds two versions, a malformed lockfile, and a bad argument. Runs no build.
scripts-check-lockfile-diff:
	python3 scripts/lockfile_diff.py --self-test

# Whether git holds a case-only path collision, a binary above the configured size limit, or a branch with no common ancestor with its base. macOS checks out a case-insensitive volume by default, so two tracked paths that differ only by case silently lose one of them; the binary is copied into every clone and every release archive; and the branch collapses `git blame` when it merges. The self-test creates its own repositories, so no host's filesystem decides the answer. The live check runs in the First Defence workflow, where the base branch is known. Runs no build.
scripts-check-git-hygiene:
	python3 scripts/git_hygiene_check.py --self-test

# Whether the summary of an MCP tool surface change names the tools and the parameters that moved. The snapshot the Rust test holds honest is read at two revisions with `git show`, because a diff of a committed schema pack is a wall of JSON and says nothing about which tool gained a parameter; the summary workflow is a job of its own, gated by a path filter, so this step is the only place its rules run on every change. The fixtures cover the added, removed, and changed rows, the description cut, and every failure exit. Runs no build.
scripts-check-prompt-surface:
	python3 scripts/prompt_surface_diff.py --self-test

# Whether the release workflow publishes only a commit master and CI accepted. A tag can name any commit, so the gate job must check that master holds the commit and that the CI and scoped coverage push runs on it succeeded, every other job must need the gate, and the job that reads the signing key must run in an environment. It also checks that `server.json` names the workspace version and that version's MCPB bundle, and builds a bundle from fake archives to check that its manifest, its hash and its launcher agree. It also runs the guard steps of the workflow that publishes to the MCP Registry, with stand-ins for `gh` and `curl`. Reads the workflows, `server.json`, and `Cargo.toml`; runs no build.
scripts-check-release-gate:
	python3 scripts/release_gate_check.py --self-test
	python3 scripts/release_gate_check.py
	python3 scripts/server_version_check.py
	python3 scripts/test_mcpb_bundle.py
	python3 scripts/test_release_macos.py
	python3 scripts/test_publish_mcp.py

# The malicious-diff scan reads its input through this filter, so the filter and the one installer line it drops have a test of their own.
scripts-check-diff-sentry-filter:
	python3 scripts/test_diff_sentry_filter.py

# The malicious-diff scan allowances: which findings a code owner's pull request comment allows, and which stay failures. The scan reads the decision from the base branch, so this suite is the only place its tests run on every change. Runs no build.
scripts-check-diff-scan-allow:
	python3 scripts/test_diff_scan_allow.py

# Whether a pull request policy check runs its checker and reads its allow-list from the base branch, and whether the coverage report job takes its verdict from the job result. A pull request can edit the files it is checked by, so a policy read from its checkout passes itself. It also runs the `/run-codeql` and `/coverage-full` gate steps with a stub `gh`: each admits a pull request only when its head is in this repository, and the `coverage-full.yml` checkouts take the commit the gate step read. Reads the workflows; runs no build.
scripts-check-workflow-trust:
	python3 scripts/workflow_trust_check.py --self-test
	python3 scripts/workflow_trust_check.py
	python3 scripts/test_command_gates.py

# The SessionStart hook of the Claude Code plugin in hooks/: it recalls memory when Clio answers, and lets the session start when Clio is missing or fails. Runs a stand-in clio: no store and no build.
scripts-check-claude-plugin:
	python3 scripts/test_claude_plugin_hook.py

# The live harness runner in scripts/harness-live: how it starts each CLI, keeps the key out of its output, and judges its isolation. No harness CLI starts and no model is called.
.PHONY: scripts-check-harness-live
scripts-check-harness-live:
	python3 scripts/harness-live/test_run.py

# The pull request checks run their scripts from the base branch, so this runs the pull request's own copies. Runs no build.
.PHONY: scripts-check-policy-checkers
scripts-check-policy-checkers:
	python3 scripts/golden_version_check.py --self-test
	python3 scripts/dco_check.py --self-test
	python3 scripts/check_new_urls.py /dev/null .github/domain-allowlist.txt

# The Hermes Agent memory provider plugin under integrations/, against stand-ins for the Hermes SDK and the clio command. Runs no build.
.PHONY: scripts-check-hermes-plugin
scripts-check-hermes-plugin:
	PYTHONDONTWRITEBYTECODE=1 python3 integrations/hermes/tests/test_provider.py
