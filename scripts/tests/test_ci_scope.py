"""No Python packages; exercise routing, Git ranges and the real PowerShell selector."""
import importlib.util
import copy
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import hashlib
import shutil
import unittest
import zipfile
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("ci_scope", Path(__file__).parents[1] / "ci_scope.py")
ci = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ci)


class ScopeTests(unittest.TestCase):
    def test_main_candidate_can_only_expand_coverage(self):
        event = {"ref": "refs/heads/main", "head_commit": {"message": "[ci full] qualify"}}
        for scope in ("sync", "rust-source", "full"):
            self.assertEqual(ci.candidate_scope(scope, "push", event), "full")
        self.assertEqual(ci.candidate_scope("security", "schedule", event), "security")
        for head in (None, {}, {"message": "mention [ci full] in text"}):
            self.assertEqual(ci.candidate_scope("rust-source", "push", dict(event, head_commit=head)),
                             "rust-source")

    def test_nested_node_package_keeps_install_test_and_lockfile_cache(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        node = jobs["node"]
        self.assertIn("node-version: '22'", node)
        self.assertIn("cache-dependency-path: '**/package-lock.json'", node)
        self.assertIn('cd "$(dirname "$pkg")"', node)
        self.assertIn("npm ci\n", node)
        self.assertIn("npm test\n", node)
        out = ci.outputs_for("full", ["Cargo.toml", "plugins/asas/service/package.json"])
        self.assertEqual(out["node_package_json"], "plugins/asas/service/package.json")
        self.assertEqual(out["has_node"], "true")

    def test_pr_only_reviewed_prose_is_light(self):
        for name in ci.PROSE_ONLY:
            self.assertEqual(ci.select_scope("pull_request", {}, [name]), "docs")
        self.assertEqual(ci.select_scope("pull_request", {}, sorted(ci.PROSE_ONLY)), "docs")

    def test_main_sync_is_light_but_pr_code_dependencies_unknown_docs_are_full(self):
        for name in ("docs/NOVORUDP_BOUNDARY.md", "docs/new.md", "docs/config.json",
                     "docs/example.rs", "Cargo.lock", "runtime/Cargo.toml", "aoem/sdk.json",
                     "scripts/ci_scope.py", ".github/workflows/ci.yml", "new/file", "crates/a/lib.rs"):
            with self.subTest(name=name):
                self.assertEqual(ci.select_scope("pull_request", {}, ["AGENTS.md", name]), "full")
                scope = {
                    "Cargo.lock": "rust-source",
                    "crates/a/lib.rs": "rust-source",
                    "runtime/Cargo.toml": "full",
                }.get(name, "sync")
                self.assertEqual(ci.select_scope("push", {"ref": "refs/heads/main"}, ["AGENTS.md", name]), scope)
        for name in ("docs/NOVORUDP_SHARED_CLIENT_HANDOFF.md",
                     "artifacts/audit/run/candidate-manifest.json", "artifacts/audit/run/evidence.zip"):
            self.assertEqual(ci.select_scope("push", {"ref": "refs/heads/main"}, [name]), "sync")
        for ref in (None, "refs/heads/other", "refs/tags/candidate"):
            self.assertEqual(ci.select_scope("push", {"ref": ref}, ["AGENTS.md"]), "full")

    def test_empty_unknown_and_missing_diff_fail_closed(self):
        for event in ("push", "pull_request", "unexpected"):
            for paths in (None, []):
                self.assertEqual(ci.select_scope(event, {"ref": "refs/heads/main"}, paths), "full")

    def test_dispatch_and_schedules(self):
        self.assertEqual(ci.select_scope("workflow_dispatch", {}), "full")
        self.assertEqual(ci.select_scope("workflow_dispatch", {"inputs": {"profile": "unknown"}}), "full")
        self.assertEqual(ci.select_scope("workflow_dispatch", {"inputs": {"profile": "security"}}), "security")
        self.assertEqual(ci.select_scope("workflow_dispatch", {"inputs": {"profile": "recovery"}}), "recovery")
        self.assertEqual(ci.select_scope("push", {"ref": "refs/heads/main", "inputs": {"profile": "full"}}, ["crates/a/lib.rs"]), "rust-source")
        self.assertEqual(ci.select_scope("schedule", {"schedule": ci.DAILY_SECURITY}), "security")
        self.assertEqual(ci.select_scope("schedule", {"schedule": "47 3 * * 0"}), "full")
        self.assertEqual(ci.select_scope("schedule", {}), "full")

    def test_outputs_never_claim_unrun_product_tests(self):
        tracked = ["Cargo.toml", "runtime/Cargo.toml", "scripts/a.py", "package.json"]
        for scope in ("sync", "docs", "security", "recovery", "full", "rust-source"):
            out = ci.outputs_for(scope, tracked)
            for name in ("has_rust", "has_python", "has_node", "full"):
                self.assertEqual(out[name], str(scope == "full").lower())
            self.assertEqual(out["security"], str(scope in ("security", "full")).lower())
            self.assertEqual(out["recovery"], str(scope in ("recovery", "full")).lower())
            self.assertEqual(out["rust_source"], str(scope == "rust-source").lower())

    def test_rust_source_gate_compiles_real_node_and_ctl_on_both_platforms(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        gate = jobs["rust_source"]
        self.assertIn("if: needs.detect.outputs.rust_source == 'true'", gate)
        self.assertIn("os: [ubuntu-24.04, windows-latest]", gate)
        self.assertIn("cargo check --locked --workspace --lib", gate)
        self.assertIn("--bin novovm-node --bin novovmctl --features iroh-transport", gate)
        self.assertIn('if ($listed -notcontains "\${test}: test")'.replace("\\$", "$"), gate)
        self.assertIn("-- --exact", gate)
        required = re.search(r"^    needs: \[([^\]]+)\]$", jobs["result"], re.M).group(1).split(", ")
        self.assertIn("rust_source", required)

    def test_zero_or_invalid_base_rejected(self):
        for base in (None, "0" * 40, "--help"):
            with self.assertRaises(ValueError):
                ci.changed_paths("push", {"before": base, "after": "a" * 40})

    def test_missing_manifest_cannot_silently_skip_rust(self):
        with self.assertRaises(ValueError):
            ci.outputs_for("full", ["runtime/Cargo.toml"])

    def test_summary_rejects_skipped_cancelled_failed_selected_jobs(self):
        for scope in ("sync", "docs", "security", "recovery", "full", "rust-source"):
            out = ci.outputs_for(scope, ["Cargo.toml", "scripts/a.py", "package.json"])
            needs = {"detect": {"result": "success", "outputs": out}}
            for job, key in {"lan_script_launch": "full", "runtime_modules": "full",
                             "runtime_modules_release": "full",
                             "native_transport_qualification": "full",
                             "native_auth_relation": "full",
                             "native_recovery": "recovery",
                             "rust": "has_rust", "rust_source": "rust_source", "rust_security": "security",
                             "python": "has_python", "node": "has_node"}.items():
                needs[job] = {"result": "success" if out[key] == "true" else "skipped"}
            self.assertEqual(ci.validate_results(needs), scope)
            for job in needs:
                original = needs[job]["result"]
                for wrong in ("cancelled", "failure", "skipped", "success", "in_progress", "queued"):
                    if wrong != original:
                        changed = copy.deepcopy(needs)
                        changed[job]["result"] = wrong
                        with self.assertRaises(ValueError):
                            ci.validate_results(changed)
                missing = copy.deepcopy(needs)
                del missing[job]
                if job != "detect":
                    with self.assertRaisesRegex(ValueError, job):
                        ci.validate_results(missing)

    def test_explicit_full_push_is_not_superseded_by_source_sync(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        groups = [line for line in workflow.splitlines() if "group: ci-" in line and "'auto'" in line]
        self.assertGreaterEqual(len(groups), 7)
        for group in groups:
            with self.subTest(group=group):
                self.assertIn("github.event_name == 'push' && startsWith(github.event.head_commit.message, '[ci full] ')", group)
                self.assertIn("&& github.run_id || 'auto'", group)

    def test_h0_qualification_stays_local_and_requires_both_startup_outcomes(self):
        root = Path(__file__).parents[2]
        workflow = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        for name in ("rust", "native_transport_qualification"):
            with self.subTest(job=name):
                job = jobs[name]
                self.assertEqual(job.count("uses: ./.github/actions/h0-library"), 1)
                self.assertIn("github.ref == 'refs/heads/main' && github.event_name != 'pull_request'", job)
                self.assertIn("H0_BUILD_DIGEST: ${{ steps.h0.outputs.digest }}", job)
                self.assertEqual(job.count("./scripts/ci-uca-startup.ps1"), 1)
        action = (root / ".github/actions/h0-library/action.yml").read_text(encoding="utf-8")
        pin = re.search(r"^        ref: ([0-9a-f]{40})$", action, re.M).group(1)
        self.assertIn(f"(git rev-parse HEAD) -cne '{pin}'", action)
        self.assertIn("persist-credentials: false", action)
        self.assertIn("cargo build --locked", action)
        self.assertNotIn("upload-artifact", action)
        script = (root / "scripts/ci-uca-startup.ps1").read_text(encoding="utf-8")
        self.assertLess(script.index("actual_uca_startup_rejects_manifest_only_before_database_open"),
                        script.index("Get-FileHash"))
        for test in ("actual_uca_startup_three_pins_reopen_and_legacy_asset_rejection",
                     "actual_uca_startup_protected_windows_keys_and_cold_reopen"):
            self.assertLess(script.index("throw 'H0 qualification artifact digest mismatch'"),
                            script.index(test))

    def test_rocksdb_header_compatibility_is_linux_only_and_preserves_native_gate(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        native = jobs["native_transport_qualification"]
        flag = "CXXFLAGS_x86_64_unknown_linux_gnu=-include cstdint"
        self.assertEqual(workflow.count(flag), 1)
        self.assertIn("os: [ubuntu-latest, windows-latest]", native)
        self.assertIn("if: needs.detect.outputs.full == 'true'", native)
        step = native.split("- name: Supply cstdint for the bundled RocksDB Linux build", 1)[1]
        compatibility, build = step.split("- name: Build the actual native authentication executable", 1)
        self.assertIn("if: runner.os == 'Linux'", compatibility)
        self.assertIn(f"run: echo '{flag}' >> \"$GITHUB_ENV\"", compatibility)
        self.assertIn("cargo build -p novovm-node --bin novovm-product-nat --locked", build)
        self.assertIn("cargo test -p novovmctl --test native_identity_cli --locked -- --include-ignored --test-threads=1 --nocapture", build)
        self.assertIn("Actual original startup authority pins and durable cold reopen", build)
        self.assertIn("Actual original relay service and custody owners", build)

    def test_current_native_recovery_keeps_real_process_gates_and_fail_closed_aggregation(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        recovery = jobs["native_recovery"]
        self.assertIn("options: [full, security, recovery]", workflow)
        self.assertIn("branches: [main]", workflow)
        self.assertIn("recovery: ${{ steps.detect.outputs.recovery }}", jobs["detect"])
        self.assertIn("needs: detect\n", recovery)
        self.assertIn("if: needs.detect.outputs.recovery == 'true'\n", recovery)
        self.assertIn("runs-on: ubuntu-24.04\n", recovery)
        self.assertIn("runs-on: ubuntu-24.04\n", jobs["rust"])
        self.assertIn("ci-native-recovery-${{ github.ref }}-", recovery)
        self.assertIn("cancel-in-progress: false", recovery)
        self.assertIn("Swatinem/rust-cache@v2", recovery)
        self.assertIn('git lfs pull --include="$env:NATIVE_RUNTIME_CANDIDATE_ROOT/linux/libaoem_ffi.so" --exclude=""', recovery)
        self.assertNotIn("lfs: true", recovery)
        self.assertIn("./scripts/ci-native-runtime-candidate.ps1 -Platform linux-x86_64 -GitHubEnvironment", recovery)
        for group in ("native_only_", "native_uca_process_"):
            command = f'cargo test -p novovm-node --lib {group} --locked -- --ignored --nocapture --test-threads=1'
            self.assertEqual(recovery.count(command), 1)
            self.assertIn(group + ' --locked -- --ignored --list', recovery)
            self.assertNotIn(command, jobs["rust"])
        for name in ("native_only_genesis_transactions_queries_and_cold_recovery",
                     "native_only_status_readiness_survives_first_query_timeout",
                     "native_only_minority_and_pending_signature_conflict_recover",
                     "native_only_recovery_late_lowest_validator_original_database_and_minority",
                     "native_only_recovery_late_highest_validator_original_database_and_minority",
                     "native_only_a_a_b_real_honest_signers_recover_and_restart",
                     "native_uca_process_late_validator_interrupted_catchup_respend_and_cold_recovery"):
            self.assertIn(f"grep -q '{name}: test'", recovery)
        for value in ("timeout-minutes: 15", "timeout-minutes: 10", "NOVOVM_ALLOW_LEGACY_HOST_EXECUTION: '0'",
                      "cargo build -p novovm-node --bin novovm-node --bin novovm-native-client --locked",
                      "cargo test -p novovm-node --lib --locked --no-run",
                      'test -x "$target_dir/debug/novovm-node"',
                      'test -x "$target_dir/debug/novovm-native-client"',
                      'echo "NOVOVM_RESIDENT_NODE_BINARY=$target_dir/debug/novovm-node" >> "$GITHUB_ENV"',
                      'test "$NOVOVM_AOEM_TEST_LIBRARY" = "$NOVOVM_AOEM_DLL"',
                      'test "$NOVOVM_AOEM_MANIFEST" = "$NOVOVM_AOEM_TEST_MANIFEST"',
                      'test "$AOEM_DLL_MANIFEST" = "$NOVOVM_AOEM_TEST_MANIFEST"',
                      'test -f "$AOEM_DLL_MANIFEST"',
                      "export AOEM_DLL_MANIFEST_REQUIRED=1", "set -euo pipefail",
                      "if: always()", "name: native-process-recovery",
                      "target/native-product-rpc/**/recovery-report.json",
                      "target/native-product-rpc/**/native-aab-report.json",
                      "target/native-product-rpc/**/uca-recovery-report.json",
                      "target/native-product-rpc/**/*.stdout.log",
                      "target/native-product-rpc/**/*.stderr.log"):
            with self.subTest(value=value):
                self.assertIn(value, recovery)
        for retired in ("fresh_genesis_main_nodes_continue_three_heights_without_restart",
                        "fresh_record_transfers_conflict_failure_serial_parity",
                        "product_mainline_overlay::tests",
                        "novovm-local-readiness.py"):
            self.assertNotIn(retired, workflow)
        self.assertNotIn("NOVOVM_ALLOW_LEGACY_HOST_EXECUTION: '1'", recovery)
        self.assertNotIn("--test native_candidate_node_cli", recovery)
        # Shared pool/RPC and neutral CLI process-exit checks were not retired.
        for group in ("fresh_pool_tests", "native_fresh_rpc"):
            command = f'cargo test -p novovm-node --lib {group} --locked -- --test-threads=1'
            self.assertEqual(jobs["rust"].count(command), 1)
            self.assertNotIn(group, recovery)
        self.assertIn("--test native_candidate_node_cli --locked -- --test-threads=1", jobs["rust"])
        self.assertIn("name: fresh-ingress-related-evidence", jobs["rust"])
        self.assertIn("${{ runner.temp }}/nuas-native-service.log", jobs["rust"])
        self.assertIn("target/runtime-rebuild/consensus-tests/uca-native-services/**/report.json", jobs["rust"])
        required = re.search(r"^    needs: \[([^\]]+)\]$", jobs["result"], re.M).group(1).split(", ")
        self.assertIn("native_recovery", required)
        out = ci.outputs_for("full", ["Cargo.toml"])
        out["recovery"] = "false"
        with self.assertRaisesRegex(ValueError, "contradicts"):
            ci.validate_results({"detect": {"result": "success", "outputs": out}})

    def test_retired_wss_mainchain_readiness_runner_is_not_an_active_entry(self):
        root = Path(__file__).parents[2]
        self.assertFalse((root / "scripts/novovm-local-readiness.py").exists())
        self.assertFalse((root / "scripts/tests/test_local_readiness.py").exists())

    def test_current_native_short_gates_enumerate_required_tests(self):
        root = Path(__file__).parents[2]
        gate = (root / "crates/novovm-node/src/bin/supervm-mainline-gate.rs").read_text(encoding="utf-8")
        for field in ("test_native_transport_source_binding", "test_native_collector_evidence"):
            self.assertIn(field + ": bool", gate)
            self.assertIn("gate." + field + " = true", gate)
        for retired in ("test_product_mainline_overlay_lifecycle", "test_authenticated_seal_ingress_quarantine",
                        '"native_seal_service_cli"', '"product_mainline_"'):
            self.assertNotIn(retired, gate)
        for required in ("original_transport_rejects_unbound_local_and_remote_identities",
                         "original_udp_split_keys_preserve_signed_evidence_and_reject_transport_forgery",
                         "hostile_signed_domain_wrong_lane_and_bad_signature_cannot_become_evidence",
                         "two_of_four_do_not_certify_three_same_value_do",
                         "duplicate_and_equivocation_never_add_weight_or_overwrite_the_first_vote",
                         "every_context_field_is_pinned_and_context_advancement_rejects_old_votes",
                         "retired_wss_mainchain_selection_fails_before_opening_state"):
            self.assertIn(required, gate)
        self.assertIn('.args(["--", "--list"])', gate)
        self.assertIn('line.strip_suffix(": test") == Some(*expected)', gate)
        self.assertIn('bail!("Step {name} did not enumerate required test: {expected}")', gate)
        self.assertIn('if !listing.status.success()', gate)
        self.assertIn('if !status.success()', gate)
        workflow = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertIn("grep -q 'native_archive_control_duplicates_preserve_distinct_votes_and_retry_after_delivery: test'", workflow)

    def test_manual_recovery_summary_cannot_claim_full_qualification(self):
        with tempfile.TemporaryDirectory() as temp:
            event = Path(temp) / "event.json"
            output = Path(temp) / "output"
            summary = Path(temp) / "summary"
            event.write_text(json.dumps({"inputs": {"profile": "recovery"}}), encoding="utf-8")
            with patch.dict(os.environ, {"GITHUB_EVENT_NAME": "workflow_dispatch",
                                         "GITHUB_EVENT_PATH": str(event),
                                         "GITHUB_OUTPUT": str(output),
                                         "GITHUB_STEP_SUMMARY": str(summary)}), patch.object(ci, "git", return_value=b"Cargo.toml\0"):
                ci.main()
            self.assertIn("scope=recovery\n", output.read_text())
            self.assertIn("full=false\n", output.read_text())
            self.assertIn("Current NovoRUDP recovery only", summary.read_text())
            self.assertIn("Not release qualification", summary.read_text())

    def test_runtime_split_retains_both_platforms_and_independent_budgets(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        for job, group in (("runtime_modules", "ci-runtime-"),
                           ("runtime_modules_release", "ci-runtime-release-")):
            with self.subTest(job=job):
                block = jobs[job]
                self.assertIn("needs: detect\n", block)
                self.assertIn("if: needs.detect.outputs.full == 'true'\n", block)
                self.assertIn("os: [ubuntu-latest, windows-latest]\n", block)
                self.assertIn("fail-fast: false\n", block)
                self.assertIn("timeout-minutes: 15\n", block)
                self.assertIn("group: " + group + "${{ matrix.os }}-${{ github.ref }}-", block)
                self.assertIn("&& github.run_id || 'auto'", block)
                self.assertIn("cancel-in-progress: true\n", block)
                self.assertIn("rustup toolchain install 1.100.1", block)
        required = re.search(r"^    needs: \[([^\]]+)\]$", jobs["result"], re.M).group(1).split(", ")
        self.assertIn("runtime_modules", required)
        self.assertIn("runtime_modules_release", required)
        self.assertIn("if: always()\n", jobs["result"])

    def test_runtime_split_retains_complete_debug_and_release_commands(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        debug, release = jobs["runtime_modules"], jobs["runtime_modules_release"]
        for command in (
            "./scripts/tests/workspace-isolation.tests.ps1",
            "./runtime/check-isolation.ps1",
            "cargo fmt --manifest-path runtime/Cargo.toml --all -- --check",
            "cargo clippy --manifest-path runtime/Cargo.toml --workspace --all-targets --locked -- -D warnings",
            "cargo clippy --manifest-path runtime/Cargo.toml -p novovm-host --lib --no-default-features --locked -- -D warnings",
            "cargo test --manifest-path runtime/Cargo.toml --workspace --locked",
        ):
            with self.subTest(command=command):
                self.assertEqual(debug.count(command), 1)
                self.assertNotIn(command, release)
        command = "cargo test --manifest-path runtime/Cargo.toml --workspace --release --locked -- --include-ignored --test-threads=1"
        self.assertEqual(release.count(command), 1)
        self.assertNotIn(command, debug)
        self.assertNotRegex(release, r"\s--ignored(?:\s|$)")
        for value in ("aoem/linux/core/bin/libaoem_ffi.so", "aoem/windows/core/bin/aoem_ffi.dll",
                      'git lfs pull --include="$env:AOEM_TEST_BINARY" --exclude=""',
                      "$env:NOVOVM_AOEM_TEST_LIBRARY = (Resolve-Path $env:AOEM_TEST_BINARY).Path",
                      "exit $LASTEXITCODE"):
            self.assertIn(value, release)

    def test_native_signature_input_is_separate_and_all_existing_gates_remain(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        native = jobs["native_transport_qualification"]
        self.assertIn("needs: detect\n", native)
        self.assertIn("if: needs.detect.outputs.full == 'true'\n", native)
        self.assertIn("os: [ubuntu-latest, windows-latest]\n", native)
        self.assertIn("fail-fast: false\n", native)
        self.assertIn("--test native_identity_cli --locked -- --include-ignored", native)
        for name in ("actual_runtime_qualification_uses_original_owner_without_keys_or_state",
                     "actual_runtime_qualification_rejects_selected_library_without_batch_capability",
                     "actual_protected_nat_executables_authenticate_and_reconnect_on_the_same_udp_port",
                     "--test rendezvous_process", "--test rendezvous_owner_process",
                     "--test bootstrap_publisher_process", "--test bootstrap_mirror_process",
                     "linux_custody_and_listener_restart", "Formal SDK counterexample identity changed"):
            self.assertIn(name, native)
        for contract in ("[IO.Directory]::CreateDirectory($credentialRoot, $directoryMode)",
                         "[IO.FileMode]::CreateNew", "[IO.FileAccess]::Write", "$options.UnixCreateMode =",
                         "[Security.Cryptography.RandomNumberGenerator]::GetBytes(32)",
                         "$credentialStream.Write($credentialBytes, 0, $credentialBytes.Length)",
                         "} finally {", "Remove-Item Env:CREDENTIALS_DIRECTORY"):
            self.assertIn(contract, native)
        self.assertNotIn('python3 -c "import os,secrets', native)
        self.assertLess(native.index("Remove-Item Env:CREDENTIALS_DIRECTORY"),
                        native.index("--bin novovm-rendezvous-service linux_custody_and_listener_restart"))
        required = re.search(r"^    needs: \[([^\]]+)\]$", jobs["result"], re.M).group(1).split(", ")
        self.assertIn("native_transport_qualification", required)
        rust = jobs["rust"]
        formal = rust.index('export NOVOVM_AOEM_TEST_LIBRARY="$PWD/aoem/linux/core/bin/libaoem_ffi.so"')
        resident = rust.index("cargo test -p aoem-bindings --lib resident")
        pin = rust.index("ci-native-runtime-candidate.ps1 -Platform linux-x86_64")
        current = rust.index("cargo test -p novovm-node --lib native_pipeline")
        self.assertLess(formal, resident)
        self.assertLess(resident, pin)
        self.assertLess(pin, current)
        self.assertNotIn('export NOVOVM_AOEM_TEST_LIBRARY="$PWD/aoem/linux/core/bin/libaoem_ffi.so"', rust[pin:])
        for command in ("private-profile-ffi", "native_successor_",
                        "actual_mldsa_uca_initialized_spend_respend_journal_recovery"):
            self.assertIn(command, rust)
        for command in ("native_only_", "native_uca_process_"):
            self.assertIn(command, jobs["native_recovery"])
            self.assertNotIn(command, rust)
        self.assertNotIn("ci-native-runtime-candidate", jobs["runtime_modules_release"])
        self.assertIn('test "$NOVOVM_AOEM_MANIFEST" = "$NOVOVM_AOEM_TEST_MANIFEST"', rust[pin:])
        self.assertIn('export AOEM_DLL_MANIFEST_REQUIRED=1', rust[pin:])

    def test_original_script_matrix_covers_windows_package_and_adapter_contracts(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        block = jobs["lan_script_launch"]
        self.assertIn("os: [ubuntu-latest, windows-latest]", block)
        for command in ("./scripts/tests/linux-package-safety.tests.ps1",
                        "./scripts/tests/linux-package-build-failure.tests.ps1",
                        "./scripts/tests/linux-package-assembly.tests.ps1\n"):
            self.assertIn(command, block)
        windows = re.search(r"if \(\$IsWindows\) \{(.*?)\n          \}", block, re.S).group(1)
        for command in ("./scripts/tests/linux-package-assembly.tests.ps1 -Target x86_64-pc-windows-msvc",
                        "./scripts/tests/windows-relay-install.tests.ps1",
                        "./scripts/tests/windows-node-network.tests.ps1"):
            self.assertEqual(windows.count(command), 1)

    def test_missing_history_and_malformed_event_select_full(self):
        for raw in ("{broken", "null", "[]", json.dumps({"before": [], "after": "b" * 40}),
                    json.dumps({"before": "a" * 40, "after": "b" * 40})):
            with tempfile.TemporaryDirectory() as temp:
                event = Path(temp) / "event.json"
                output = Path(temp) / "output"
                summary = Path(temp) / "summary"
                event.write_text(raw, encoding="utf-8")
                def unavailable(*args):
                    if args[0] == "ls-files":
                        return b"Cargo.toml\0"
                    raise subprocess.CalledProcessError(128, "git")
                with patch.dict(os.environ, {"GITHUB_EVENT_NAME": "push",
                                             "GITHUB_EVENT_PATH": str(event),
                                             "GITHUB_OUTPUT": str(output),
                                             "GITHUB_STEP_SUMMARY": str(summary)}), patch.object(ci, "git", side_effect=unavailable):
                    ci.main()
                self.assertIn("scope=full\n", output.read_text())

    def test_summary_rejects_inconsistent_full_claim(self):
        for scope in ("sync", "docs"):
            out = ci.outputs_for(scope, ["Cargo.toml"])
            out["scope"] = "full"
            with self.assertRaisesRegex(ValueError, "contradicts"):
                ci.validate_results({"detect": {"result": "success", "outputs": out}})
        with self.assertRaisesRegex(ValueError, "unknown"):
            ci.outputs_for("unreviewed", ["Cargo.toml"])

    def test_git_push_range_and_rename_cannot_hide_code(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            def git(*args):
                return subprocess.check_output(["git", "-C", temp, *args], stderr=subprocess.PIPE)
            git("init")
            git("config", "user.name", "CI fixture")
            git("config", "user.email", "fixture@example.invalid")
            (root / "logic.rs").write_text("original", encoding="utf-8")
            git("add", ".")
            git("commit", "-m", "base")
            base = git("rev-parse", "HEAD").decode().strip()
            (root / "logic.rs").rename(root / "AGENTS.md")
            git("add", "-A")
            git("commit", "-m", "rename code to reviewed prose")
            head = git("rev-parse", "HEAD").decode().strip()
            with patch.object(ci, "git", side_effect=git):
                paths = ci.changed_paths("push", {"before": base, "after": head})
                self.assertCountEqual(paths, ["logic.rs", "AGENTS.md"])
                self.assertEqual(ci.select_scope("push", {"ref": "refs/heads/main"}, paths), "rust-source")
                self.assertEqual(ci.select_scope("pull_request", {}, paths), "full")
                pr = {"pull_request": {"base": {"sha": base}, "head": {"sha": head}}}
                self.assertCountEqual(ci.changed_paths("pull_request", pr), paths)
                # A later docs-only commit must not hide earlier code changes
                # in the same push. Also exercise a genuine prose-only range.
                (root / "AGENTS.md").write_text("updated prose", encoding="utf-8")
                git("add", ".")
                git("commit", "-m", "prose")
                final = git("rev-parse", "HEAD").decode().strip()
                whole = ci.changed_paths("push", {"before": base, "after": final})
                self.assertEqual(ci.select_scope("push", {"ref": "refs/heads/main"}, whole), "rust-source")
                self.assertEqual(ci.select_scope("pull_request", {}, whole), "full")
                prose = ci.changed_paths("push", {"before": head, "after": final})
                self.assertEqual(ci.select_scope("pull_request", {}, prose), "docs")

    def test_full_gate_keeps_original_auth_workflow_without_push_duplicates(self):
        root = Path(__file__).parents[2]
        workflow = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        jobs = dict(re.findall(r"^  (\w+):\n(.*?)(?=^  \w+:\n|\Z)", workflow, re.M | re.S))
        self.assertIn("if: needs.detect.outputs.full == 'true'", jobs["native_auth_relation"])
        self.assertIn("uses: ./.github/workflows/native-auth-relation.yml", jobs["native_auth_relation"])
        self.assertIn("native_auth_relation]", jobs["result"])
        self.assertIn("if: always() && needs.detect.outputs.full == 'true'", jobs["candidate"])
        self.assertIn("needs: [detect, result]", jobs["candidate"])
        self.assertIn('test "$SCOPE_RESULT" = success', jobs["candidate"])
        self.assertIn("SOURCE_SHA: ${{ github.sha }}", jobs["candidate"])
        auth = (root / ".github/workflows/native-auth-relation.yml").read_text(encoding="utf-8")
        self.assertIn("  workflow_call:", auth)
        self.assertIn("  workflow_dispatch:", auth)
        self.assertNotRegex(auth, re.compile(r"^  (push|pull_request):", re.M))
        self.assertIn("cargo test --manifest-path proofs/native-auth/Cargo.toml --workspace --locked", auth)
        self.assertIn("cargo clippy --manifest-path proofs/native-auth/Cargo.toml --workspace --all-targets --locked -- -D warnings", auth)

    def test_sync_checks_syntax_evidence_crc_deletions_and_propagates_failure(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            script = root / "scripts/check.py"
            script.parent.mkdir()
            script.write_text("print('valid')\n", encoding="utf-8")
            manifest = root / "Cargo.toml"
            manifest.write_text('[package]\nname="example"\n', encoding="utf-8")
            evidence = root / "artifacts/audit/example"
            evidence.mkdir(parents=True)
            report = evidence / "result.json"
            report.write_text('{"accepted": false}', encoding="utf-8")
            archive = evidence / "evidence.zip"
            with zipfile.ZipFile(archive, "w") as handle:
                handle.writestr("original.log", b"original evidence")
            paths = [str(p.relative_to(root)).replace("\\", "/") for p in (script, manifest, report, archive)]
            paths.append("deleted.md")
            original = Path.cwd()
            try:
                os.chdir(root)
                with patch.object(ci, "change_range", return_value=("a" * 40, "b" * 40)), patch.object(ci, "git") as git:
                    ci.check_sync("push", {}, paths)
                    git.assert_called_once_with("diff", "--check", "a" * 40, "b" * 40, "--")
                    for file, invalid in ((script, b"def broken("), (manifest, b"[broken"),
                                          (report, b"{broken"), (archive, b"not a ZIP")):
                        saved = file.read_bytes()
                        try:
                            file.write_bytes(invalid)
                            with self.assertRaises((ValueError, SyntaxError, zipfile.BadZipFile)):
                                ci.check_sync("push", {}, paths)
                        finally:
                            file.write_bytes(saved)
                    saved = archive.read_bytes()
                    try:
                        # Valid ZIP structure, corrupted stored payload: exercise CRC,
                        # not just the malformed-header rejection above.
                        self.assertIn(b"original evidence", saved)
                        archive.write_bytes(saved.replace(b"original evidence", b"modified evidence"))
                        with self.assertRaisesRegex(ValueError, "Corrupt evidence ZIP"):
                            ci.check_sync("push", {}, paths)
                    finally:
                        archive.write_bytes(saved)
                    with patch.object(ci, "git", side_effect=subprocess.CalledProcessError(2, "git")):
                        with self.assertRaises(subprocess.CalledProcessError):
                            ci.check_sync("push", {}, paths)
            finally:
                os.chdir(original)

    def test_sync_main_runs_checks_before_outputs_and_never_claims_full(self):
        with tempfile.TemporaryDirectory() as temp:
            event = Path(temp) / "event.json"
            output = Path(temp) / "output"
            summary = Path(temp) / "summary"
            event.write_text(json.dumps({"ref": "refs/heads/main"}), encoding="utf-8")
            env = {"GITHUB_EVENT_NAME": "push", "GITHUB_EVENT_PATH": str(event),
                   "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary)}
            with patch.dict(os.environ, env), patch.object(ci, "changed_paths", return_value=["deny.toml"]), patch.object(ci, "git", return_value=b"Cargo.toml\0"), patch.object(ci, "check_sync") as check:
                check.side_effect = ValueError("bad evidence")
                with self.assertRaisesRegex(ValueError, "bad evidence"):
                    ci.main()
                self.assertFalse(output.exists())
                check.side_effect = None
                ci.main()
                self.assertIn("scope=sync\n", output.read_text())
                self.assertIn("full=false\n", output.read_text())
                self.assertIn("NOT EXECUTED. Not release qualification", summary.read_text())


class RuntimeCandidateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.helper = Path(__file__).parents[1] / "ci-native-runtime-candidate.ps1"
        self.pwsh = shutil.which("pwsh")
        if not self.pwsh:
            self.fail("PowerShell is required to test the actual cross-platform CI selector")
        self.manifest = {"schema_version": 1,
                         "scope": "isolated_native_transport_mldsa65_core_candidates_not_shipped_sdk",
                         "entries": [],
                         "platforms": {}}
        for platform, library in (("windows-x86_64", "windows/aoem_ffi.dll"),
                                  ("linux-x86_64", "linux/libaoem_ffi.so")):
            header = library.rsplit("/", 1)[0] + "/aoem.h"
            for name, data in ((library, b"fixture-not-an-executable"), (header, b"fixture header")):
                path = self.root / name
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(data)
            self.manifest["platforms"][platform] = {
                "library": library, "sha256": hashlib.sha256((self.root / library).read_bytes()).hexdigest(),
                "header": header, "header_sha256": hashlib.sha256((self.root / header).read_bytes()).hexdigest(),
                "source": {"base_commit": "a" * 40, "overlay_sha256": "b" * 64, "lock_sha256": "c" * 64},
                "features": ["mldsa"]}
            capabilities = dict.fromkeys(("execute_ops_v2", "semantic_graph_v3", "storage_provider_wire_v1"), True)
            if platform == "windows-x86_64":
                capabilities.update(dict.fromkeys(("compute_checked_integer_resources_v7",
                    "compute_checked_integer_binary_result_v1", "compute_checked_integer_dataflow_v1",
                    "compute_checked_integer_composition_v1"), True))
            self.manifest["entries"].append({"name": "core", "platform": platform, "dll": library,
                "sha256": self.manifest["platforms"][platform]["sha256"], "abi_expected": 1,
                "capabilities_required": capabilities})

    def run_helper(self, platform="linux-x86_64", *extra, env=None):
        (self.root / "manifest.json").write_text(json.dumps(self.manifest), encoding="utf-8")
        # The fixture needs only local files and does not use a console or
        # PowerShell's optional startup/update services on the hosted runner.
        child_env = dict(os.environ if env is None else env,
                         POWERSHELL_TELEMETRY_OPTOUT="1", POWERSHELL_UPDATECHECK="Off")
        return subprocess.run([self.pwsh, "-NoLogo", "-NoProfile", "-NonInteractive",
                               "-File", str(self.helper),
                               "-CandidateRoot", str(self.root), "-Platform", platform, *extra],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True,
                              encoding="utf-8", env=child_env, timeout=20)

    def test_pins_both_platforms_without_claiming_runtime_qualification(self):
        for platform in self.manifest["platforms"]:
            with self.subTest(platform=platform):
                output = self.run_helper(platform)
                self.assertEqual(output.returncode, 0, output.stderr)
                report = json.loads(output.stdout)
                self.assertEqual(report["sha256"], self.manifest["platforms"][platform]["sha256"])
                self.assertFalse(report["runtime_kat_executed"])
                self.assertEqual(Path(report["library"]), self.root / self.manifest["platforms"][platform]["library"])

    def test_corruption_identity_drift_and_missing_provenance_are_rejected(self):
        original = copy.deepcopy(self.manifest)
        for field, value in (("library", "../unreviewed.so"), ("sha256", "A" * 64),
                             ("header_sha256", "0" * 64), ("features", []), ("source", {})):
            with self.subTest(field=field):
                self.manifest = copy.deepcopy(original)
                self.manifest["platforms"]["linux-x86_64"][field] = value
                self.assertNotEqual(self.run_helper().returncode, 0)
        self.manifest = original
        (self.root / "linux/libaoem_ffi.so").write_bytes(b"changed artifact")
        self.assertNotEqual(self.run_helper().returncode, 0)

    def test_ci_selects_same_pinned_library_for_default_and_explicit_consumers(self):
        for platform in self.manifest["platforms"]:
            with self.subTest(platform=platform):
                output_file = self.root / (platform + ".github-env")
                env = dict(os.environ, GITHUB_ENV=str(output_file),
                           AOEM_DLL_MANIFEST=str(self.root / "wrong-inherited-manifest.json"))
                output = self.run_helper(platform, "-GitHubEnvironment", env=env)
                self.assertEqual(output.returncode, 0, output.stderr)
                lines = dict(line.split("=", 1) for line in
                             output_file.read_text(encoding="utf-8-sig").splitlines())
                self.assertEqual(lines["NOVOVM_AOEM_TEST_LIBRARY"], lines["NOVOVM_AOEM_DLL"])
                self.assertEqual(Path(lines["NOVOVM_AOEM_TEST_MANIFEST"]), self.root / "manifest.json")
                self.assertEqual(lines["NOVOVM_AOEM_MANIFEST"], lines["NOVOVM_AOEM_TEST_MANIFEST"])
                # AoemExecFacade::open loads bindings before a configured node
                # can apply NOVOVM_* aliases. Its canonical loader must be pinned too.
                self.assertEqual(lines["AOEM_DLL_MANIFEST"], lines["NOVOVM_AOEM_TEST_MANIFEST"])
                self.assertTrue(Path(lines["AOEM_DLL_MANIFEST"]).is_file())
                self.assertEqual(lines["NOVOVM_NATIVE_RUNTIME_SHA256"],
                                 self.manifest["platforms"][platform]["sha256"])

    def test_runtime_descriptor_cannot_drift_from_the_candidate_or_weaken_existing_checks(self):
        original = copy.deepcopy(self.manifest)
        for field, value in (("dll", "windows/aoem_ffi.dll"), ("sha256", "0" * 64),
                             ("abi_expected", 2), ("capabilities_required", {"execute_ops_v2": True})):
            with self.subTest(field=field):
                self.manifest = copy.deepcopy(original)
                self.manifest["entries"][1][field] = value
                self.assertNotEqual(self.run_helper().returncode, 0)
        self.manifest = copy.deepcopy(original)
        self.manifest["entries"].append(copy.deepcopy(self.manifest["entries"][1]))
        self.assertNotEqual(self.run_helper().returncode, 0)

    def test_invalid_hash_never_exports_ci_environment(self):
        for platform in self.manifest["platforms"]:
            with self.subTest(platform=platform):
                self.manifest["platforms"][platform]["sha256"] = "0" * 64
                entry = next(item for item in self.manifest["entries"] if item["platform"] == platform)
                entry["sha256"] = "0" * 64
                output_file = self.root / (platform + ".rejected-env")
                output = self.run_helper(platform, "-GitHubEnvironment",
                                         env=dict(os.environ, GITHUB_ENV=str(output_file)))
                self.assertNotEqual(output.returncode, 0)
                self.assertIn("SHA-256 mismatch", output.stderr)
                self.assertFalse(output_file.exists())


if __name__ == "__main__":
    unittest.main()
