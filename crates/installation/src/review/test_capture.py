"""Run with python3 -I crates/installation/src/review/test_capture.py."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
import uuid


SCRIPT = Path(__file__).with_name("capture.py").read_text()


class Capture(unittest.TestCase):
    script = SCRIPT

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        home = Path(directory.name)
        self.env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(home),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_EDITOR": "/bin/true",
        }
        self.repo = home / "repo"
        self.repo.mkdir()
        self.git("init", "-b", "main")
        self.git("config", "user.name", "Reviewer")
        self.git("config", "user.email", "review@example.test")
        self.write("a.txt", "a\nb\nc\n")
        self.write("b.txt", "before\n")
        self.write(".gitignore", "*.ignored\n")
        self.root = self.commit("Root")
        self.key = uuid.uuid4().hex

    def git(self, *args, status=0):
        result = subprocess.run(
            ["/usr/bin/git", *args], env=self.env, cwd=self.repo, capture_output=True,
        )
        self.assertEqual(status, result.returncode, result.stderr)
        return result.stdout.strip().decode()

    def write(self, name, value):
        target = self.repo / name
        target.parent.mkdir(exist_ok=True, parents=True)
        target.write_bytes(value if isinstance(value, bytes) else value.encode())

    def commit(self, title):
        self.git("add", "-A")
        self.git("commit", "-m", title)
        return self.git("rev-parse", "HEAD")

    def capture(self, *args, status=0):
        result = subprocess.run(
            ["/usr/bin/python3", "-I", "-c", self.script, args[0], self.key, *args[1:]],
            cwd=self.repo, env=self.env, capture_output=True, timeout=16,
        )
        self.assertEqual(status, result.returncode, result.stderr)
        self.assertEqual(b"", result.stderr)
        self.assertLessEqual(len(result.stdout), 1024 * 1024)
        return result.stdout.strip().decode()

    def before(self):
        self.digest = self.capture("before")
        self.assertRegex(self.digest, r"^[0-9a-f]{64}$")

    def after(self, phase="after"):
        return json.loads(self.capture(phase, self.digest, "main"))

    @staticmethod
    def comparison(view, kind):
        return next(v for v in view["comparisons"] if v["kind"] == kind)

    def test_branch_hint_ignores_stashed_or_carried_edits_on_a_read_only_switch(self):
        self.git("switch", "-c", "review")
        self.write("pr.txt", "already on the PR")
        self.commit("Existing work")
        self.git("switch", "main")
        self.write("a.txt", "pre-existing edit")
        self.before()
        self.git("stash", "push")
        self.git("switch", "review")
        self.assertNotIn("branchFingerprint", self.after())

        self.git("switch", "main")
        self.key = uuid.uuid4().hex
        self.before()
        self.write("b.txt", "edit made on main")
        self.git("switch", "review")
        self.assertNotIn("branchFingerprint", self.after())

    def test_branch_hint_accepts_local_edits_on_an_unchanged_clean_branch(self):
        self.git("switch", "-c", "feature")
        self.before()
        self.write("file.txt", "uncommitted edit")
        self.assertEqual(hashlib.sha256(b"feature").hexdigest(), self.after()["branchFingerprint"])

    def test_branch_hint_after_switch_requires_an_edit_beyond_verified_imports(self):
        self.git("switch", "-c", "feature")
        self.write("old.txt", "already on the PR")
        self.commit("Existing work")
        self.git("switch", "main")
        self.before()
        self.git("switch", "feature")
        self.assertNotIn("branchFingerprint", self.after())
        self.write("new.txt", "this turn")
        self.commit("Additional work")
        view = self.after()
        self.assertEqual(["new.txt"], [file["path"] for file in view["files"]])
        self.assertEqual(hashlib.sha256(b"feature").hexdigest(), view["branchFingerprint"])

    def test_branch_hint_ignores_unverified_imports_on_read_only_checkout(self):
        self.prepare_single_branch_clone()
        self.before()
        self.git("fetch", "origin", "stable")
        self.git("checkout", "-b", "stable", "FETCH_HEAD")
        self.git("fetch", "origin", "main")
        view = self.after()
        self.assertTrue(view["files"])
        self.assertNotIn("branchFingerprint", view)

    def test_branch_hint_requires_changes_on_an_attached_non_base_branch(self):
        self.before()
        self.write("a.txt", "modified")
        self.assertNotIn("branchFingerprint", self.after())
        self.git("switch", "-c", "feature/private-name")
        self.key = uuid.uuid4().hex
        self.before()
        self.assertNotIn("branchFingerprint", self.after())
        self.write("a.txt", "updated")
        self.commit("Local edit")
        view = self.after()
        self.assertNotIn("private-name", json.dumps(view))
        self.assertEqual(hashlib.sha256(b"feature/private-name").hexdigest(),
                         view["branchFingerprint"])
        self.git("checkout", "--detach")
        self.assertNotIn("branchFingerprint", self.after())

    def test_gitlinks_compare_staged_and_committed_pointers_without_reading_nested_files(self):
        old, new = "1" * 40, "2" * 40
        self.git("update-index", "--add", "--cacheinfo", f"160000,{old},component")
        self.git("commit", "-m", "Record submodule")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.write("component/inside.txt", "nested worktree")
        self.before()
        self.git("update-index", "--cacheinfo", f"160000,{new},component")
        staged = self.after("progress")
        self.git("commit", "-m", "Upgrade submodule")
        committed = self.after()
        for view in (staged, self.comparison(staged, "local"), committed,
                     self.comparison(committed, "branch"), self.comparison(committed, "commit")):
            self.assertEqual(["component"], [f["path"] for f in view["files"]])
            change = view["files"][0]
            self.assertEqual("160000", change["newMode"])
            self.assertEqual([f"Subproject commit {old}", f"Subproject commit {new}"],
                             [line["text"] for line in change["lines"]])
            self.assertTrue(any("Submodules" in w for w in view["warnings"]))
        self.assertEqual([], self.comparison(committed, "local")["files"])

    def test_net_from_dirty_start_survives_two_commits_and_interruption(self):
        self.git("update-ref", "refs/remotes/origin/main", self.root)
        self.write("a.txt", "a\ndirty before\nc\n")
        self.git("add", "a.txt")
        self.write("local.txt", "present\n")
        self.before()

        self.write("a.txt", "a\nfirst edit\nc\n")
        interrupted = self.after("progress")
        self.assertEqual("first edit", interrupted["files"][0]["lines"][2]["text"])
        self.commit("First")
        self.write("a.txt", "a\nfinal edit\nc\n")
        self.write("b.txt", "new\n")
        head = self.commit("Second")
        index = (self.repo / ".git/index").read_bytes()
        view = self.after()
        self.assertEqual(index, (self.repo / ".git/index").read_bytes())
        self.assertEqual(self.root, view["base"])
        self.assertEqual(head, view["head"])
        self.assertEqual(["a.txt", "b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual([
            {"oldLine": 1, "oldUnique": True, "newLine": 1, "newUnique": True, "text": "a"},
            {"oldLine": 2, "oldUnique": True, "text": "dirty before"},
            {"newLine": 2, "newUnique": True, "text": "final edit"},
            {"oldLine": 3, "oldUnique": True, "newLine": 3, "newUnique": True, "text": "c"},
        ], view["files"][0]["lines"])
        self.assertFalse(self.comparison(view, "local")["files"])
        self.assertEqual(3, len(self.comparison(view, "branch")["files"]))
        self.assertEqual(self.git("rev-parse", "HEAD^"), self.comparison(view, "commit")["base"])
        # A retry of the same turn must reuse its original authenticated baseline.
        self.assertEqual(view, self.after())
        self.write("a.txt", "a\nretry edit\nc\n")
        retried = self.after()
        self.assertEqual(self.root, retried["base"])
        self.assertEqual("dirty before", retried["files"][0]["lines"][1]["text"])
        self.assertEqual("retry edit", retried["files"][0]["lines"][2]["text"])

    def test_mode_only_change_and_executable_addition_deletion(self):
        self.write("a.txt", "no final LF")
        (self.repo / "b.txt").chmod(0o755)
        base = self.commit("Existing executable")
        self.git("update-ref", "refs/remotes/origin/main", base)
        self.before()
        (self.repo / "a.txt").chmod(0o755)
        (self.repo / "b.txt").unlink()
        self.write("c.txt", "new executable\n")
        (self.repo / "c.txt").chmod(0o755)
        view = self.after("progress")
        changed, deleted, added = view["files"]
        self.assertEqual(("100644", "100755"), (changed["oldMode"], changed["newMode"]))
        self.assertEqual((0, 0), (changed["removed"], changed["added"]))
        self.assertEqual([], changed["lines"])
        self.assertTrue(changed["oldNoNewline"])
        self.assertTrue(changed["newNoNewline"])
        self.assertEqual("100755", deleted["oldMode"])
        self.assertNotIn("newMode", deleted)
        self.assertEqual("100755", added["newMode"])
        self.assertNotIn("oldMode", added)
        self.assertEqual(view["files"], self.comparison(view, "local")["files"])
        self.commit("Change modes")
        final = self.after()
        self.assertEqual(view["files"], final["files"])
        self.assertEqual(view["files"], self.comparison(final, "commit")["files"])
        self.assertEqual(view["files"], self.comparison(final, "branch")["files"])

    def test_mode_uses_index_when_worktree_exec_bit_is_unreliable(self):
        self.git("config", "core.filemode", "false")
        self.before()
        (self.repo / "a.txt").chmod(0o755)
        self.assertEqual([], self.after("progress")["files"])
        self.git("update-index", "--chmod=+x", "b.txt")
        files = self.after()["files"]
        self.assertEqual(["b.txt"], [f["path"] for f in files])
        self.assertEqual(("100644", "100755"), (files[0]["oldMode"], files[0]["newMode"]))

    def test_final_newline_only_change_on_each_side(self):
        self.write("a.txt", "original")
        self.commit("No final LF")
        self.before()
        self.write("a.txt", "original\n")
        self.write("b.txt", "before")
        view = self.after("progress")
        added, removed = view["files"]
        self.assertTrue(added["oldNoNewline"])
        self.assertNotIn("newNoNewline", added)
        self.assertTrue(removed["newNoNewline"])
        self.assertNotIn("oldNoNewline", removed)
        for file, text in ((added, "original"), (removed, "before")):
            self.assertEqual([text, text], [line["text"] for line in file["lines"]])
            self.assertEqual((1, 1), (file["added"], file["removed"]))
        self.commit("Change final LF")
        final = self.after()
        self.assertEqual(view["files"], self.comparison(final, "commit")["files"])

    def test_final_newline_flags_only_for_known_nonempty_text(self):
        self.write("a.txt", "first")
        self.before()
        self.write("a.txt", "second")
        self.write("binary", b"\x00bin")
        self.write("empty", b"")
        self.write("invalid", b"\xff")
        self.write("missing", "no final LF")
        (self.repo / "link").symlink_to("missing")
        files = {f["path"]: f for f in self.after()["files"]}
        self.assertTrue(files["a.txt"]["oldNoNewline"])
        self.assertTrue(files["a.txt"]["newNoNewline"])
        self.assertTrue(files["missing"]["newNoNewline"])
        self.assertNotIn("oldNoNewline", files["missing"])
        self.assertEqual("120000", files["link"]["newMode"])
        for path in ("binary", "empty", "invalid", "link"):
            self.assertNotIn("newNoNewline", files[path])
            self.assertEqual([], files[path]["lines"])

    def test_git_binary_attributes_suppress_text_in_all_comparisons(self):
        self.write(".gitattributes", "*.bundle binary\n*.blob -diff\n*.asset diff=archive\n*.txt diff=plain\n")
        self.git("config", "diff.archive.binary", "true")
        self.git("config", "diff.plain.binary", "auto")
        for path in ("a.bundle", "b.blob", "c.asset", "deleted.bundle", "renamed.blob"):
            self.write(path, "old payload " + path)
        base = self.commit("Binary assets")
        self.git("update-ref", "refs/remotes/origin/main", base)
        self.git("config", "diff.archive.textconv", "touch ran")
        self.git("config", "diff.archive.command", "touch ran")
        self.before()
        for path in ("a.bundle", "b.blob", "c.asset", "added.bundle"):
            self.write(path, "new payload " + path)
        self.git("rm", "deleted.bundle")
        self.git("mv", "renamed.blob", "renamed.txt")
        self.write("visible.txt", "visible change\n")
        self.assertIn("-\t-\ta.bundle", self.git("diff", "--no-ext-diff", "--no-textconv", "--numstat"))
        active = self.after("progress")
        self.commit("Update assets")
        final = self.after()
        self.assertFalse((self.repo / "ran").exists())
        for view in (active, self.comparison(active, "local"), final,
                     self.comparison(final, "branch"), self.comparison(final, "commit")):
            files = {f["path"]: f for f in view["files"]}
            self.assertEqual("visible change", files.pop("visible.txt")["lines"][0]["text"])
            self.assertEqual({"a.bundle", "b.blob", "c.asset", "added.bundle",
                              "deleted.bundle", "renamed.txt"}, set(files))
            self.assertEqual("renamed.blob", files["renamed.txt"]["oldPath"])
            self.assertNotIn("payload", str(view))
            for file in files.values():
                self.assertTrue(file["binary"])
                self.assertFalse(file["truncated"])
                self.assertEqual((0, 0, []), (file["added"], file["removed"], file["lines"]))
                self.assertNotIn("oldNoNewline", file)
                self.assertNotIn("newNoNewline", file)

    def test_binary_classification_is_per_path_and_invalidates_existing_text_anchors(self):
        self.before()
        self.write("data.bundle", "shared content\n")
        self.write("data.txt", "shared content\n")
        text = self.after("progress")["files"][0]
        self.assertTrue(text["lines"])
        self.write(".git/info/attributes", "*.bundle -diff\n")
        binary, visible = self.after()["files"]
        self.assertTrue(binary["binary"])
        self.assertNotEqual(text["fingerprint"], binary["fingerprint"])
        self.assertEqual([], binary["lines"])
        self.assertEqual("shared content", visible["lines"][0]["text"])

    def check_workload_binary_attributes(self):
        self.git("update-ref", "refs/remotes/origin/main", self.root)
        self.before()
        self.write("a.txt", "hidden asset\n")
        self.assertIn("-\t-\ta.txt", self.git("diff", "--no-ext-diff", "--no-textconv", "--numstat"))
        active = self.after("progress")
        self.commit("Update asset")
        final = self.after()
        for view in (active, self.comparison(active, "local"), final,
                     self.comparison(final, "branch"), self.comparison(final, "commit")):
            self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
            self.assertTrue(view["files"][0]["binary"])
            self.assertEqual([], view["files"][0]["lines"])
        self.assertFalse((self.repo / "ran").exists())

    def test_default_xdg_attributes_hide_binary_patches(self):
        self.write(Path(self.env["HOME"]) / ".config/git/attributes", "*.txt binary\n")
        self.check_workload_binary_attributes()

    def test_explicit_workload_attributes_and_binary_flags_do_not_run_drivers(self):
        del self.env["GIT_CONFIG_GLOBAL"]
        home = Path(self.env["HOME"])
        self.env["XDG_CONFIG_HOME"] = str(home / "custom config")
        self.write(home / "custom config/git/config", '[diff "archive"]\n binary = false\n')
        self.write(home / ".gitconfig", "[include]\n path = settings\n")
        self.write(home / "settings", '[core]\n attributesFile = ~/my attributes\n'
                   '[diff "archive"]\n binary = yes\n command = touch ran\n textconv = touch ran\n')
        self.write(home / "my attributes", "*.txt diff=archive\n")
        self.check_workload_binary_attributes()

    def test_repository_attribute_path_and_flags_take_precedence(self):
        home = Path(self.env["HOME"])
        self.write(home / ".gitconfig", '[core]\n attributesFile = ~/global\n[diff "archive"]\n binary = true\n')
        self.write(home / "global", "*.txt binary\n")
        self.write(home / "local", "*.txt diff=archive\n*.bundle -diff\n")
        self.git("config", "core.attributesFile", "~/local")
        self.git("config", "diff.archive.binary", "false")
        self.before()
        self.write("a.txt", "visible text\n")
        self.write("data.bundle", "hidden asset\n")
        text, binary = self.after()["files"]
        self.assertEqual("visible text", text["lines"][-1]["text"])
        self.assertTrue(binary["binary"])
        self.assertEqual([], binary["lines"])

    def check_removed_binary_rule(self, tree_attributes):
        self.write(".gitattributes", "*.bundle binary\n")
        self.write("data.bundle", "committed payload\n")
        base = self.commit("Binary asset")
        self.git("update-ref", "refs/remotes/origin/main", base)
        self.write("data.bundle", "dirty payload\n")
        self.before()
        snapshot = self.repo.parent / ".cairn-review" / (self.key + ".snapshot")
        self.assertEqual({}, json.loads(snapshot.read_text())["contents"])
        self.git("rm", ".gitattributes")
        self.write("data.bundle", "new payload\n")
        self.write("new.bundle", "new text file\n")
        active = self.after("progress")
        self.commit("Remove attributes and update asset")
        final = self.after()
        for view in (active, self.comparison(active, "local"), final,
                     self.comparison(final, "branch"), self.comparison(final, "commit")):
            asset = next(file for file in view["files"] if file["path"] == "data.bundle")
            if tree_attributes or "kind" not in view:
                self.assertTrue(asset["binary"])
            else:
                self.assertTrue(asset["truncated"])
                self.assertIn("cannot verify historical attributes", str(view["warnings"]))
            self.assertEqual([], asset["lines"])
            added = next(file for file in view["files"] if file["path"] == "new.bundle")
            self.assertEqual("new text file", added["lines"][0]["text"])

    def test_binary_preimage_survives_removal_of_attributes_and_dirty_baseline(self):
        help_text = subprocess.run(["/usr/bin/git", "check-attr", "-h"], env=self.env,
                                   cwd=self.repo, capture_output=True)
        self.assertIn(help_text.returncode, (0, 129))
        self.check_removed_binary_rule(tree_attributes=b"--source" in help_text.stdout)

    def test_binary_preimage_without_tree_attribute_support_is_never_displayed(self):
        # Exercise the older Git fallback even on a host with --source.
        self.script = ("__name__ = 'capture'\n" + SCRIPT
                       + "\ntree_attributes_supported = lambda: False\nmain()\n")
        self.check_removed_binary_rule(tree_attributes=False)

    def test_rename_delete_binary_untracked_fingerprint_and_limits(self):
        self.before()
        (self.repo / "a.txt").rename(self.repo / "c.txt")
        (self.repo / "b.txt").unlink()
        self.write("d.bin", b"\0" * 600000)
        self.write("e.txt", "line\n" * 80000)
        self.write("f.txt", "f\n")
        self.write("g.txt", "x" * 600000)
        first = self.after("progress")
        self.write("f.txt", "changed\n")
        view = self.after()
        deleted, moved, binary, large, changed, huge = view["files"]
        self.assertEqual(("a.txt", "c.txt", "renamed"), (
            moved["oldPath"], moved["path"], moved["kind"]))
        self.assertEqual("deleted", deleted["kind"])
        self.assertEqual(1, deleted["removed"])
        self.assertTrue(binary["binary"])
        self.assertFalse(binary["lines"])
        self.assertEqual(80000, large["added"])
        self.assertTrue(large["truncated"])
        self.assertTrue(huge["truncated"])
        self.assertTrue(view["warnings"])
        self.assertNotEqual(first["files"][4]["fingerprint"], changed["fingerprint"])
        self.assertEqual(first["files"][3]["fingerprint"], large["fingerprint"])

    def test_provider_state_never_enters_the_baseline_or_any_comparison(self):
        private = [directory + "/fixture.txt" for directory in
                   (".acp", "nested/.KIRO", ".vibe", ".codex", ".antigravity", ".gemini")]
        self.git("update-ref", "refs/remotes/origin/main", self.root)
        for path in private:
            self.write(path, "private baseline")
        self.before()
        snapshot = self.repo.parent / ".cairn-review" / (self.key + ".snapshot")
        self.assertEqual({}, json.loads(snapshot.read_text())["contents"])
        self.write("visible.txt", "visible addition")
        for path in private:
            self.write(path, "private change")
        active = self.after("progress")
        self.commit("Include provider fixtures")
        final = self.after()
        for view in (active, self.comparison(active, "local"), final,
                     self.comparison(final, "branch"), self.comparison(final, "commit")):
            self.assertEqual(["visible.txt"], [f["path"] for f in view["files"]])
            self.assertNotIn("private change", str(view))

    def test_ignored_replacement_and_overlong_name_are_omitted(self):
        self.before()
        self.git("rm", "--cached", "a.txt")
        self.write(".gitignore", "*.ignored\na.txt\n")
        self.write("a.txt", "private replacement\n")
        self.write(("x" * 200) + "/" + ("y" * 60), "unsupported name\n")
        view = self.after()
        self.assertIn("256 bytes", str(view["warnings"]))
        self.assertNotIn("private replacement", str(view))
        self.assertNotIn("unsupported name", str(view))
        self.assertEqual("deleted", view["files"][1]["kind"])

    def check_user_ignore(self, xdg):
        home = Path(self.env["HOME"])
        config = home / ".config"
        if xdg is not None:
            self.env["XDG_CONFIG_HOME"] = str(xdg)
            self.write(config / "git/ignore", "visible.txt\n")
            if xdg.is_absolute():
                config = xdg
            else:
                self.write(xdg / "git/ignore", "visible.txt\n")
        self.write(config / "git/ignore", "*.private\na.txt\n")
        # Invalid global files must not break capture or suppress XDG ignores.
        self.write(config / "git/config", "[invalid\n")
        self.write(home / ".gitconfig", "[invalid\n")
        self.env["GIT_CONFIG_GLOBAL"] = str(home / ".gitconfig")
        self.assert_private_files_ignored()

    def assert_private_files_ignored(self):
        self.write("original.private", "private baseline\n")
        self.before()
        snapshot = Path(self.env["HOME"]) / ".cairn-review" / (self.key + ".snapshot")
        self.assertNotIn("original.private", snapshot.read_text())
        self.assertEqual({}, json.loads(snapshot.read_text())["contents"])

        self.write("original.private", "private edit\n")
        self.write("nested/new.private", "private addition\n")
        self.write("a.txt", "tracked edit\n")
        self.write("visible.txt", "visible addition\n")
        for phase in ("progress", "after"):
            view = self.after(phase)
            self.assertNotIn("private", str(view))
            for result in (view, self.comparison(view, "local")):
                self.assertEqual(["a.txt", "visible.txt"], [f["path"] for f in result["files"]])

    def test_user_ignore_from_default_config_directory(self):
        self.check_user_ignore(None)

    def test_user_ignore_from_absolute_xdg_config_directory(self):
        self.check_user_ignore(Path(self.env["HOME"]) / "workload config")

    def test_relative_xdg_directory_does_not_redirect_ignore_into_checkout(self):
        self.check_user_ignore(Path(".git/relative"))

    def check_global_excludes(self, legacy):
        home = Path(self.env["HOME"])
        config = home / "workload config"
        self.env["XDG_CONFIG_HOME"] = str(config)
        self.write(config / "git/ignore", "visible.txt\n")
        self.write(home / ".gitignore_global", "*.private\na.txt\n")
        self.write(config / "git/config", "[include]\n path = settings\n")
        self.write(config / "git/settings", "[core]\n excludesFile = ~/.gitignore_global\n")
        if legacy:
            self.write(config / "git/settings", "[core]\n excludesFile = ~/other.ignore\n")
            self.write(home / "other.ignore", "visible.txt\n")
            self.write(home / ".gitconfig", "[include]\n path = ~/profile.cfg\n")
            self.write(home / "profile.cfg", "[core]\n excludesFile = ~/.gitignore_global\n")
        self.write("original.private", "private baseline\n")
        del self.env["GIT_CONFIG_GLOBAL"]
        self.assertEqual("", self.git("ls-files", "--others", "--exclude-standard"))
        # Global settings unrelated to exclusions must never apply to capture.
        with (config / "git/config").open("a") as source:
            source.write("[core]\n fileMode = invalid\n[diff \"external\"]\n command = touch ran\n")
        self.assert_private_files_ignored()
        self.assertFalse((self.repo / "ran").exists())

    def test_explicit_home_excludes_override_xdg_and_other_config_stays_disabled(self):
        self.check_global_excludes(legacy=True)

    def test_explicit_xdg_excludes_follow_relative_includes_and_expand_home(self):
        self.check_global_excludes(legacy=False)

    def test_repository_excludes_override_global_excludes(self):
        home = Path(self.env["HOME"])
        self.write(home / ".gitconfig", "[core]\n excludesFile = ~/.gitignore_global\n")
        self.write(home / ".gitignore_global", "visible.txt\n")
        self.write(home / "project.ignore", "*.private\n")
        self.git("config", "core.excludesFile", str(home / "project.ignore"))
        self.before()
        self.write("new.private", "private addition\n")
        self.write("visible.txt", "visible addition\n")
        view = self.after()
        self.assertEqual(["visible.txt"], [f["path"] for f in view["files"]])
        self.assertNotIn("private", str(view))

    def test_repository_home_excludes_do_not_enable_other_home_includes(self):
        home = Path(self.env["HOME"])
        self.write(home / ".gitignore_global", "*.private\na.txt\n")
        self.git("config", "core.excludesFile", "~/.gitignore_global")
        self.git("config", "include.path", "~/unrelated.config")
        # If repository config can expand HOME, every Git command will fail.
        self.write(home / "unrelated.config", "[invalid\n")
        self.assert_private_files_ignored()

    def prepare_pull(self):
        self.git("clone", "--local", ".", "../client")
        self.write("upstream.txt", "incoming\n")
        self.commit("Upstream")
        self.repo = self.repo.parent / "client"
        self.git("config", "user.name", "Reviewer")
        self.git("config", "user.email", "review@example.test")

    def test_pull_ignoring_present_untracked_paths_preserves_actual_deletions(self):
        self.prepare_pull()
        self.write("local.txt", "old private body\n")
        self.write("nested/old.txt", "nested private body\n")
        self.write("gone.txt", "real deletion\n")
        self.write("../repo/.gitignore", "*.ignored\nlocal.txt\nnested/\ngone.txt\n")
        self.git("-C", "../repo", "commit", "-am", "Ignore local files")
        self.before()
        (self.repo / "gone.txt").unlink()
        self.git("pull")
        self.write("nested/old.txt", "new private body\n")
        view = self.after()
        self.assertEqual([("gone.txt", "deleted")],
                         [(f["path"], f["kind"]) for f in view["files"]])
        self.assertNotIn("private body", str(view))
        self.assertIn("now ignored", str(view["warnings"]))

    def test_pull_revealing_preexisting_ignored_files_warns_about_their_baseline(self):
        self.prepare_pull()
        self.write("nested/hidden.ignored", "preexisting\n")
        self.write("../repo/.gitignore", "")
        self.git("-C", "../repo", "commit", "-am", "Reveal files")
        self.before()
        snapshot = Path(self.env["HOME"]) / ".cairn-review" / (self.key + ".snapshot")
        self.assertNotIn("hidden.ignored", snapshot.read_text())
        self.git("pull", "--ff-only")
        view = self.after()
        self.assertEqual(["nested/hidden.ignored"], [f["path"] for f in view["files"]])
        self.assertIn("may predate the turn", str(view["warnings"]))

    def test_changed_nested_ignore_rules_only_warn_for_newly_visible_paths_in_scope(self):
        self.write("nested/.gitignore", "sub/\n")
        self.write("nested/existing.txt", "already visible\n")
        self.before()
        self.write("nested/.gitignore", "")
        self.write("outside.txt", "unrelated\n")
        self.assertNotIn("may predate", str(self.after("progress")["warnings"]))
        self.write("nested/sub/inside.txt", "possibly preexisting\n")
        self.assertIn("may predate the turn", str(self.after()["warnings"]))

    def test_ignoring_previously_staged_file_does_not_hide_index_removal(self):
        self.write("staged.txt", "reviewable\n")
        self.git("add", "staged.txt")
        self.before()
        self.git("rm", "--cached", "staged.txt")
        self.write(".gitignore", "*.ignored\nstaged.txt\n")
        self.write("staged.txt", "private replacement\n")
        view = self.after()
        self.assertEqual(("staged.txt", "deleted"),
                         (view["files"][-1]["path"], view["files"][-1]["kind"]))
        self.assertNotIn("private replacement", str(view))

    def test_plain_pull_fast_forward_excludes_untouched_upstream_file(self):
        self.prepare_pull()
        self.before()
        self.git("pull")
        self.write("b.txt", "local work\n")
        self.commit("Local work")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_pull_rebase_excludes_untouched_upstream_file(self):
        self.prepare_pull()
        self.before()
        self.write("b.txt", "local work\n")
        self.commit("Local work")
        self.git("pull", "--rebase")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def prepare_multicommit_pull(self, first, second):
        self.prepare_pull()
        self.write("../repo/a.txt", "incoming\nb\nc\n")
        self.git("-C", "../repo", "commit", "-am", "Incoming edit")
        self.write("a.txt", first)
        self.commit("First local edit")
        self.write("a.txt", second)
        self.commit("Second local edit")
        self.before()

    def check_repeated_resolution(self, move):
        last = "local" if move else "c"
        self.prepare_multicommit_pull("local\nb\nc\n", f"a\nb\n{last}\n")
        self.git("pull", "--rebase", status=1)
        self.git("checkout", "--ours", "a.txt")
        self.git("add", "a.txt")
        self.git("rebase", "--continue", status=1)
        if move:
            self.write("a.txt", "incoming\nb\nlocal\n")
        else:
            self.git("checkout", "--ours", "a.txt")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        edit = view["files"][0]
        self.assertEqual((1, 1), (edit["added"], edit["removed"]))
        self.assertEqual(["a", "incoming", "b", last], [line["text"] for line in edit["lines"]])
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertIn("imports excluded", str(view["warnings"]))
        self.assertNotIn("incomplete", str(view["warnings"]))

    def test_pull_rebase_keeps_resolution_when_original_edit_moved(self):
        self.check_repeated_resolution(move=True)

    def test_pull_rebase_keeps_resolution_even_if_both_replayed_commits_disappear(self):
        self.check_repeated_resolution(move=False)

    def test_pull_rebase_clean_repeated_edits_still_exclude_upstream_lines(self):
        self.prepare_multicommit_pull("a\nb\nfirst\n", "a\nb\nsecond\n")
        self.git("pull", "--rebase")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def check_pull_on_other_branch(self, *operation):
        self.prepare_pull()
        self.git("checkout", "-b", "topic")
        self.before()
        self.write("local.txt", "local work\n")
        self.commit("Local work")
        self.git("checkout", "main")
        self.git("pull")
        self.git("checkout", "topic")
        separate = self.after("progress")
        self.assertEqual(["local.txt"], [f["path"] for f in separate["files"]])
        self.assertEqual([], separate["warnings"])

        self.git(*operation, "main")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_pull_on_main_then_rebase_topic(self):
        self.check_pull_on_other_branch("rebase")

    def test_pull_on_main_then_merge_into_topic(self):
        self.check_pull_on_other_branch("merge", "--no-edit")

    def check_repositioned_import(self, reposition, integration):
        self.prepare_pull()
        self.git("switch", "-c", "topic")
        self.write("a.txt", "existing topic change\n")
        self.commit("Topic")
        self.before()
        self.git("switch", "main")
        self.git("fetch", "origin")
        self.git(*reposition, "origin/main")
        self.git("switch", "topic")
        self.git(*integration, "main")
        self.assertEqual([], self.after("progress")["files"])
        self.write("b.txt", "local work\n")
        self.commit("Local work")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_merge_after_switch_repositions_main(self):
        self.check_repositioned_import(("switch", "-C", "main"), ("merge", "--no-edit"))

    def test_rebase_after_switch_repositions_main(self):
        self.check_repositioned_import(("switch", "-C", "main"), ("rebase",))

    def test_merge_after_reset_repositions_main(self):
        self.check_repositioned_import(("reset", "--keep"), ("merge", "--no-edit"))

    def test_rebase_after_reset_repositions_main(self):
        self.check_repositioned_import(("reset", "--keep"), ("rebase",))

    def test_same_branch_reset_keeps_local_suffix(self):
        self.prepare_pull()
        self.before()
        self.git("fetch", "origin")
        self.git("reset", "--keep", "origin/main")
        self.assertEqual([], self.after("progress")["files"])
        self.write("local.txt", "local work\n")
        self.commit("Local work")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def check_history_only_reset(self, *options):
        self.write("a.txt", "previous work\n")
        self.write("previous.txt", "also committed earlier\n")
        old = self.commit("Before the turn")
        self.before()
        self.git("reset", *options, "HEAD^")
        unchanged = self.after("progress")
        self.assertEqual(old, unchanged["base"])
        self.assertEqual([], unchanged["files"])
        self.assertEqual([], unchanged["warnings"])
        local = self.comparison(unchanged, "local")
        self.assertEqual(["a.txt", "previous.txt"], [f["path"] for f in local["files"]])

        self.write("a.txt", "new work\n")
        edited = self.after("progress")
        self.assertEqual(["a.txt"], [f["path"] for f in edited["files"]])
        self.assertEqual(["previous work", "new work"],
                         [line["text"] for line in edited["files"][0]["lines"]])
        self.commit("Recommit with one new edit")
        committed = self.after()
        self.assertEqual(edited["files"], committed["files"])
        self.assertEqual([], self.comparison(committed, "local")["files"])

    def test_soft_reset_to_parent_keeps_original_baseline(self):
        self.check_history_only_reset("--soft")

    def test_default_mixed_reset_to_parent_keeps_original_baseline(self):
        self.check_history_only_reset()

    def test_soft_squash_including_previous_commits_keeps_only_new_work(self):
        self.write("a.txt", "earlier\n")
        self.commit("Earlier work")
        self.write("old.txt", "more earlier work\n")
        self.commit("More earlier work")
        self.before()
        self.write("b.txt", "new work\n")
        self.commit("New work")
        self.git("reset", "--soft", "HEAD~3")
        self.git("commit", "-m", "Squash all three commits")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual([], view["warnings"])

    def test_mixed_reset_and_recommit_preserve_dirty_start(self):
        self.write("a.txt", "committed\n")
        self.commit("Earlier work")
        self.write("a.txt", "dirty before turn\n")
        self.before()
        self.git("reset", "--mixed", "HEAD^")
        self.commit("Recommit including pre-existing dirty changes")
        self.assertEqual([], self.after("progress")["files"])
        self.write("a.txt", "turn edit\n")
        edit = self.after()["files"][0]
        self.assertEqual(["dirty before turn", "turn edit"], [line["text"] for line in edit["lines"]])

    def test_forward_soft_reset_does_not_invent_deletion_of_unapplied_import(self):
        self.prepare_pull()
        self.before()
        self.git("fetch", "origin")
        self.git("reset", "--soft", "origin/main")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual([], clean["warnings"])
        self.write("b.txt", "new work\n")
        self.commit("Retain the original tree and one edit")
        self.assertEqual(["b.txt"], [f["path"] for f in self.after()["files"]])

    def test_soft_reset_to_start_after_pull_keeps_verified_imports(self):
        self.prepare_pull()
        self.before()
        self.git("pull", "--ff-only")
        self.git("reset", "--soft", "HEAD^")
        unchanged = self.after("progress")
        self.assertEqual([], unchanged["files"])
        self.assertIn("imports excluded", str(unchanged["warnings"]))
        self.write("b.txt", "new work\n")
        self.commit("Recommit after pull")
        self.assertEqual(["b.txt"], [f["path"] for f in self.after()["files"]])

    def test_keep_reset_to_start_after_pull_does_not_invent_import_deletion(self):
        self.prepare_pull()
        self.before()
        self.git("pull", "--ff-only")
        self.git("reset", "--keep", "HEAD^")
        self.write("b.txt", "new work\n")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual([], view["warnings"])

    def test_keep_reset_after_pull_and_edit_of_one_restored_path(self):
        self.prepare_pull()
        self.write("../repo/a.txt", "upstream\nb\nc\n")
        self.git("-C", "../repo", "commit", "-am", "Another upstream change")
        self.before()
        self.git("pull", "--ff-only")
        self.git("reset", "--keep", self.root)
        self.write("a.txt", "local\nb\nc\n")
        view = self.after("progress")
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["a", "local"], [line["text"] for line in view["files"][0]["lines"][:2]])
        self.assertEqual([], view["warnings"])
        self.commit("Local edit on restored branch")
        self.assertEqual(view["files"], self.after()["files"])

    def check_forward_reset_with_local_edit(self, option, expected):
        self.prepare_pull()
        self.write("../repo/a.txt", "upstream\nb\nc\n")
        self.git("-C", "../repo", "commit", "-am", "Another upstream change")
        self.before()
        self.git("fetch", "origin")
        self.git("reset", option, "origin/main")
        self.write("a.txt", "local\nb\nc\n")
        view = self.after("progress")
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual([expected, "local"], [line["text"] for line in view["files"][0]["lines"][:2]])
        self.commit("Commit local edit")
        self.assertEqual(view["files"], self.after()["files"])

    def test_forward_soft_reset_with_one_edited_path_preserves_other_paths(self):
        self.check_forward_reset_with_local_edit("--soft", "a")

    def test_forward_mixed_reset_with_one_edited_path_preserves_other_paths(self):
        self.check_forward_reset_with_local_edit("--mixed", "a")

    def test_forward_keep_reset_with_one_edited_path_retains_import(self):
        self.check_forward_reset_with_local_edit("--keep", "upstream")

    def test_forward_reset_with_no_surviving_evidence_reports_ambiguity(self):
        self.prepare_pull()
        self.before()
        self.git("fetch", "origin")
        self.git("reset", "--soft", "origin/main")
        self.write("upstream.txt", "independent local addition\n")
        view = self.after()
        self.assertEqual([("upstream.txt", "added")], [(f["path"], f["kind"]) for f in view["files"]])
        self.assertIn("Reset checkout could not be verified", str(view["warnings"]))

    def test_partial_match_after_forward_reset_keeps_edit_and_reports_ambiguity(self):
        self.prepare_pull()
        self.write("../repo/a.txt", "incoming\n")
        self.git("-C", "../repo", "commit", "-am", "Another upstream change")
        self.before()
        self.git("fetch", "origin")
        self.git("reset", "--soft", "origin/main")
        self.write("a.txt", "incoming\n")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertIn("Reset checkout could not be verified", str(view["warnings"]))

    def prepare_divergent_topic(self):
        self.write("a.txt", "upstream\na\nb\nc\n")
        self.write("only-main.txt", "main\n")
        self.commit("Existing main changes")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "a\nb\ntopic\n")
        self.write("only-topic.txt", "topic\n")
        self.commit("Existing topic changes")

    def check_visited_integration(self, *operation):
        self.prepare_divergent_topic()
        self.before()
        self.git("switch", "main")
        self.git("switch", "topic")
        self.git(*operation, "main")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])

        self.write("a.txt", "upstream\na\nb\nturn edit\n")
        self.commit("Edit after integration")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        edit = view["files"][0]
        self.assertEqual((1, 1), (edit["added"], edit["removed"]))
        self.assertEqual(["topic", "turn edit"], [line["text"] for line in edit["lines"][-2:]])
        self.assertEqual(clean["warnings"], view["warnings"])

    def test_visit_main_before_clean_merge_and_later_edit(self):
        self.check_visited_integration("merge", "--no-edit")

    def test_visit_main_before_clean_rebase_and_later_edit(self):
        self.check_visited_integration("rebase")

    def test_rebase_with_implicit_checkout_matches_explicit_checkout(self):
        self.prepare_divergent_topic()
        self.before()
        self.git("switch", "main")
        self.git("rebase", "main", "topic")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])

        self.write("local.txt", "unrelated edit\n")
        self.commit("Local work")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(clean["warnings"], view["warnings"])

    def test_repeated_implicit_rebases_keep_local_commit_from_original_topic(self):
        self.prepare_divergent_topic()
        self.git("checkout", "-b", "newer", "main")
        self.write("another.txt", "another upstream change\n")
        self.commit("Newer upstream")
        self.git("switch", "topic")
        self.git("branch", "-m", "feature/topic")
        self.before()
        self.write("local.txt", "topic work\n")
        self.commit("Local work")
        self.git("switch", "main")
        self.git("rebase", "main", "feature/topic")
        self.git("switch", "main")
        self.git("rebase", "newer", "feature/topic")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_implicit_rebase_conflict_accepting_upstream_stays_visible(self):
        self.write("a.txt", "upstream\n")
        self.write("only-main.txt", "main\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "topic\n")
        self.write("only-topic.txt", "topic\n")
        self.commit("Existing topic changes")
        self.before()
        self.git("switch", "main")
        self.git("rebase", "main", "topic", status=1)
        active = self.after("progress")
        self.assertEqual(["a.txt"], [f["path"] for f in active["files"]])
        self.assertEqual("conflict", active["files"][0]["kind"])

        self.git("checkout", "--ours", "a.txt")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["topic", "upstream"], [line["text"] for line in view["files"][0]["lines"]])
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertNotIn("incomplete", str(view["warnings"]))

    def test_missing_rebase_branch_history_does_not_guess_from_previous_head(self):
        self.prepare_divergent_topic()
        self.before()
        self.git("switch", "main")
        self.git("rebase", "main", "topic")
        self.git("reflog", "expire", "--expire=now", "refs/heads/topic")
        self.git("update-ref", "ORIG_HEAD", "main")
        self.write("local.txt", "still visible\n")
        view = self.after()
        self.assertIn("local.txt", [f["path"] for f in view["files"]])
        self.assertIn("incomplete", str(view["warnings"]))
        self.assertNotIn("imports excluded", str(view["warnings"]))

    def test_rebase_attribution_survives_branch_rename_chain_and_new_edits(self):
        self.prepare_divergent_topic()
        self.before()
        self.git("rebase", "main")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])
        self.git("branch", "-m", "renamed-topic")
        renamed = self.after("progress")
        self.assertEqual(clean["files"], renamed["files"])
        self.assertEqual(clean["warnings"], renamed["warnings"])
        self.git("branch", "topic", "main")
        self.write("a.txt", "upstream\na\nb\nnew work\n")
        self.commit("Local follow-up")
        self.git("branch", "-m", "feature/final")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        edit = view["files"][0]
        self.assertEqual((1, 1), (edit["added"], edit["removed"]))
        self.assertEqual(["topic", "new work"], [line["text"] for line in edit["lines"][-2:]])
        self.assertEqual(clean["warnings"], view["warnings"])

    def test_rename_after_rebase_while_another_branch_is_checked_out(self):
        self.prepare_divergent_topic()
        self.before()
        self.git("rebase", "main")
        self.git("switch", "main")
        self.git("branch", "-m", "topic", "moved")
        self.git("switch", "moved")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_unverified_rename_does_not_substitute_an_unrelated_branch(self):
        self.prepare_divergent_topic()
        self.before()
        self.git("rebase", "main")
        self.git("branch", "-m", "moved")
        self.git("reflog", "delete", "refs/heads/moved@{0}")
        self.write("b.txt", "local\n")
        view = self.after()
        self.assertIn("b.txt", [f["path"] for f in view["files"]])
        self.assertIn("incomplete", str(view["warnings"]))
        self.assertNotIn("imports excluded", str(view["warnings"]))

    def test_implicit_detached_rebase_uses_terminal_original_tip(self):
        self.prepare_divergent_topic()
        original = self.git("rev-parse", "topic")
        self.git("switch", "main")
        self.before()
        self.git("rebase", "main", original)
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def prepare_detached_rebase(self, replay):
        self.write("upstream.txt", "incoming\n")
        self.commit("Upstream")
        self.git("switch", "--detach", "main^")
        if replay:
            self.write("a.txt", "pre-existing topic work\n")
            self.commit("Topic changes")
        self.before()
        self.git("rebase", "main")

    def test_detached_fast_forward_rebase_keeps_only_subsequent_work(self):
        self.prepare_detached_rebase(replay=False)
        self.write("b.txt", "local\n")
        view = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])
        self.commit("Local work")
        self.assertEqual(view["files"], self.after()["files"])

    def test_detached_rebase_uses_replayed_tip_before_later_commits(self):
        self.prepare_detached_rebase(replay=True)
        self.write("b.txt", "local\n")
        self.commit("First ordinary commit")
        progress = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in progress["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], progress["warnings"])
        self.write("upstream.txt", "follow-up\n")
        self.commit("Edit imported file")
        view = self.after()
        self.assertEqual(["b.txt", "upstream.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["incoming", "follow-up"], [line["text"] for line in view["files"][1]["lines"]])
        self.assertEqual(progress["warnings"], view["warnings"])

    def test_detached_rebase_without_original_tip_reports_incomplete_history(self):
        self.prepare_detached_rebase(replay=True)
        self.git("update-ref", "-d", "ORIG_HEAD")
        self.write("b.txt", "local\n")
        self.commit("Follow-up commit")
        view = self.after()
        self.assertEqual(["b.txt", "upstream.txt"], [f["path"] for f in view["files"]])
        self.assertIn("incomplete", str(view["warnings"]))
        self.assertNotIn("imports excluded", str(view["warnings"]))

    def check_detached_rebase_attachment(self, replay):
        self.prepare_detached_rebase(replay)
        self.write("b.txt", "local\n")
        committed = self.commit("Local work")
        detached = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in detached["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], detached["warnings"])

        self.git("switch", "-c", "ready")
        attached = self.after("progress")
        self.assertEqual(committed, attached["head"])
        self.assertEqual(detached["files"], attached["files"])
        self.assertEqual(detached["warnings"], attached["warnings"])
        self.write("upstream.txt", "local follow-up\n")
        self.commit("Edit imported file after attachment")
        final = self.after()
        self.assertEqual(["b.txt", "upstream.txt"], [f["path"] for f in final["files"]])
        self.assertEqual(["incoming", "local follow-up"], [line["text"] for line in final["files"][1]["lines"]])
        self.assertEqual(detached["warnings"], final["warnings"])

    def test_detached_fast_forward_rebase_can_attach_after_local_commit(self):
        self.check_detached_rebase_attachment(replay=False)

    def test_detached_replayed_topic_can_attach_after_local_commit(self):
        self.check_detached_rebase_attachment(replay=True)

    def test_detached_rebase_attachment_before_local_commit_survives_rename(self):
        self.prepare_detached_rebase(replay=True)
        self.git("checkout", "-b", "ready")
        self.git("branch", "-m", "renamed")
        self.git("switch", "-c", "another")
        self.write("b.txt", "local\n")
        self.commit("Local work")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_detached_rebase_requires_evidence_of_attachment(self):
        self.prepare_detached_rebase(replay=True)
        self.git("switch", "-c", "ready")
        self.git("reflog", "delete", "HEAD@{0}")
        self.write("b.txt", "local\n")
        view = self.after()
        self.assertIn("incomplete", str(view["warnings"]))
        self.assertEqual(["b.txt", "upstream.txt"], [f["path"] for f in view["files"]])

    def test_detached_rebase_does_not_assume_checkout_of_another_commit_is_attachment(self):
        self.prepare_detached_rebase(replay=True)
        self.git("switch", "main")
        view = self.after()
        self.assertIn("incomplete", str(view["warnings"]))
        self.assertNotIn("imports excluded", str(view["warnings"]))

    def prepare_octopus(self, names, shared=False, overlap=False):
        base = self.root
        if shared:
            self.git("switch", "-c", "foundation")
            self.write("shared.txt", "common change\n")
            base = self.commit("Shared branch point")
        for name in names:
            self.git("switch", "-c", name, base)
            self.write(name + ".txt", name + "\n")
            if overlap:
                self.write("a.txt", "one\nb\nc\n" if name == "one" else "a\nb\ntwo\n")
            self.commit("Pre-existing " + name)
        self.git("switch", "main")
        self.before()

    def test_octopus_omitting_original_head_excludes_both_imports(self):
        self.prepare_octopus(["one", "two"])
        self.git("merge", "--no-edit", "one", "two")
        self.assertNotIn(self.root, self.git("rev-list", "--parents", "-1", "HEAD").split()[1:])
        self.write("b.txt", "new work\n")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_octopus_with_shared_history_preserves_edits_before_and_after_merge(self):
        self.prepare_octopus(["one", "two", "three"], shared=True)
        self.write("main.txt", "local contribution\n")
        self.commit("Main changes")
        self.git("merge", "--no-edit", "one", "two", "three")
        self.write("two.txt", "follow-up\n")
        self.commit("Edit imported file")
        view = self.after()
        self.assertEqual(["main.txt", "two.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["two", "follow-up"], [line["text"] for line in view["files"][1]["lines"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_octopus_preserves_new_work_on_an_incoming_branch(self):
        self.prepare_octopus(["one", "two"])
        self.git("switch", "one")
        self.write("one.txt", "local change\n")
        self.commit("Update incoming branch")
        self.git("switch", "main")
        self.git("merge", "--no-edit", "one", "two")
        view = self.after()
        self.assertEqual(["one.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["one", "local change"], [line["text"] for line in view["files"][0]["lines"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_octopus_competing_paths_keep_manual_choice_and_warn(self):
        self.prepare_octopus(["one", "two"], overlap=True)
        self.git("merge", "--no-commit", "one", "two")
        self.git("checkout", "one", "--", "a.txt")
        pending = self.after("progress")
        self.assertEqual(["a.txt"], [f["path"] for f in pending["files"]])
        self.assertIn("Mixed", str(pending["warnings"]))
        self.commit("Keep only the first branch's changes on a.txt")
        view = self.after()
        self.assertEqual(pending["files"], view["files"])
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_pending_octopus_checks_every_parent_before_and_after_commit(self):
        self.prepare_octopus(["one", "two", "three"])
        self.write("b.txt", "local\n")
        self.commit("Local work on main")
        self.git("merge", "--no-commit", "one", "two", "three")
        pending = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in pending["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], pending["warnings"])
        self.commit("Integrate three branches")
        view = self.after()
        self.assertEqual(pending["files"], view["files"])
        self.assertEqual(pending["warnings"], view["warnings"])

    def test_pending_octopus_uses_the_current_worktrees_merge_heads(self):
        self.prepare_octopus(["one", "two"])
        self.git("worktree", "add", "-b", "linked-base", "../linked")
        self.repo = self.repo.parent / "linked"
        self.key = uuid.uuid4().hex
        self.before()
        self.git("merge", "--no-commit", "one", "two")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])
        self.commit("Finish linked octopus")
        self.assertEqual([], self.after()["files"])

    def test_pending_merge_rejects_linked_or_invalid_metadata_as_a_whole(self):
        self.prepare_octopus(["one", "two"])
        self.git("merge", "--no-commit", "one", "two")
        metadata = self.repo / ".git" / "MERGE_HEAD"
        saved = self.repo / ".git" / "saved-merge-heads"
        metadata.rename(saved)
        metadata.symlink_to(saved)
        linked = self.after("progress")
        metadata.unlink()
        metadata.write_bytes(saved.read_bytes() + b"bad entry\n")
        invalid = self.after()
        for view in (linked, invalid):
            self.assertEqual(["one.txt", "two.txt"], [f["path"] for f in view["files"]])
            self.assertIn("incomplete", str(view["warnings"]))
            self.assertNotIn("imports excluded", str(view["warnings"]))

    def test_up_to_date_implicit_rebase_selects_existing_topic(self):
        self.prepare_divergent_topic()
        self.git("switch", "main")
        self.before()
        self.git("rebase", self.root, "topic")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_direct_divergent_checkout_preserves_dirty_baseline_and_actual_deletion(self):
        self.prepare_divergent_topic()
        self.git("switch", "main")
        self.write("b.txt", "dirty before switch\n")
        self.before()
        self.git("switch", "topic")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])
        self.assertEqual(["b.txt"], [f["path"] for f in self.comparison(clean, "local")["files"]])

        self.write("a.txt", "a\nb\nturn edit\n")
        self.write("b.txt", "new work\n")
        self.git("rm", "only-topic.txt")
        view = self.after()
        self.assertEqual(["a.txt", "b.txt", "only-topic.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("topic", view["files"][0]["lines"][-2]["text"])
        self.assertEqual("dirty before switch", view["files"][1]["lines"][0]["text"])
        self.assertEqual("deleted", view["files"][2]["kind"])

    def test_rebase_onto_starting_branch_after_divergent_checkout(self):
        self.prepare_divergent_topic()
        self.git("switch", "main")
        self.before()
        self.git("switch", "topic")
        self.write("local.txt", "local\n")
        self.commit("Local change")
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_visited_branch_conflict_resolution_stays_visible(self):
        self.prepare_divergent_topic()
        self.before()
        self.git("switch", "main")
        self.git("switch", "topic")
        self.write("a.txt", "conflict\n")
        self.commit("Competing edit")
        self.git("merge", "--no-edit", "main", status=1)
        self.git("checkout", "--theirs", "a.txt")
        self.commit("Resolve by accepting incoming changes")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertIn("Mixed", str(view["warnings"]))

    def check_same_file_import(self, operation, dirty=False):
        self.write("a.txt", "upstream\na\nb\nc\n")
        self.commit("Upstream insert")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "a\nb\nprevious topic\n")
        if not dirty:
            self.commit("Existing topic edit")
        self.before()
        self.write("a.txt", "a\nb\nnew topic\n")
        self.commit("New topic edit")
        self.git(*operation, "main")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual((1, 1), (view["files"][0]["added"], view["files"][0]["removed"]))
        self.assertEqual([
            {"oldLine": 1, "oldUnique": True, "newLine": 1, "newUnique": True, "text": "upstream"},
            {"oldLine": 2, "oldUnique": True, "newLine": 2, "newUnique": True, "text": "a"},
            {"oldLine": 3, "oldUnique": True, "newLine": 3, "newUnique": True, "text": "b"},
            {"oldLine": 4, "oldUnique": True, "text": "previous topic"},
            {"newLine": 4, "newUnique": True, "text": "new topic"},
        ], view["files"][0]["lines"])

    def test_merge_preserves_only_new_topic_edit_alongside_upstream_insert(self):
        self.check_same_file_import(["merge", "--no-edit"])

    def test_rebase_preserves_only_new_topic_edit_alongside_upstream_insert(self):
        self.check_same_file_import(["rebase"])

    def test_merge_preserves_dirty_baseline_alongside_upstream_insert(self):
        self.check_same_file_import(["merge", "--no-edit"], dirty=True)

    def prepare_two_imports(self, topic=False):
        self.write("upstream1.txt", "incoming one\n")
        first = self.commit("First upstream change")
        self.write("upstream2.txt", "incoming two\n")
        self.commit("Second upstream change")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        if topic:
            self.write("local.txt", "local work\n")
            self.commit("Local work")
        return first

    def test_consecutive_non_fast_forward_merges(self):
        first = self.prepare_two_imports(topic=True)
        self.git("merge", "--no-edit", first)
        self.git("merge", "--no-edit", "main")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_consecutive_rebases(self):
        first = self.prepare_two_imports(topic=True)
        self.git("rebase", first)
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_interactive_rebase_without_changes_keeps_verified_imports(self):
        self.write("upstream.txt", "incoming\n")
        self.commit("Imported work")
        self.git("switch", "-c", "topic", self.root)
        self.write("a.txt", "earlier\n")
        self.commit("Previous work")
        self.before()
        self.git("rebase", "main")
        self.write("b.txt", "new work\n")
        tip = self.commit("Local work")
        previous = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in previous["files"]])
        self.env["GIT_SEQUENCE_EDITOR"] = "/bin/true"
        self.git("rebase", "-i", "main")
        self.assertEqual(tip, self.git("rev-parse", "HEAD"))
        view = self.after()
        self.assertEqual(previous["files"], view["files"])
        self.assertEqual(previous["warnings"], view["warnings"])

    def test_interactive_autosquash_preserves_previous_imports(self):
        self.prepare_divergent_topic()
        self.before()
        self.write("b.txt", "first\n")
        self.commit("Local work")
        self.write("b.txt", "second\n")
        self.commit("fixup! Local work")
        self.git("rebase", "main")
        previous = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in previous["files"]])
        self.env["GIT_SEQUENCE_EDITOR"] = "/bin/true"
        self.git("rebase", "-i", "--autosquash", "main")
        self.assertEqual("2", self.git("rev-list", "--count", "main..HEAD"))
        view = self.after()
        self.assertEqual(previous["files"], view["files"])
        self.assertEqual(previous["warnings"], view["warnings"])

    def test_two_fast_forwards_exclude_both_imports(self):
        first = self.prepare_two_imports()
        self.git("merge", "--ff-only", first)
        self.git("merge", "--ff-only", "main")
        self.write("local.txt", "local work\n")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_fast_forward_then_rebase_excludes_both_imports(self):
        first = self.prepare_two_imports()
        self.git("merge", "--ff-only", first)
        self.write("local.txt", "local work\n")
        self.commit("Topic work")
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_missing_import_reflog_has_explicit_warning(self):
        first = self.prepare_two_imports()
        self.git("merge", "--ff-only", first)
        self.git("reflog", "expire", "--expire=now", "--all")
        self.git("merge", "--ff-only", "main")
        view = self.after()
        self.assertIn("incomplete", str(view["warnings"]))

    def open_local_checkout(self, branch):
        self.git("clone", "--local", "--no-hardlinks", "--no-checkout", ".", "../client")
        self.repo = self.repo.parent / "client"
        tips = self.git("for-each-ref", "--count=1024",
                        "--format=%(if:equals=commit)%(objecttype)%(then)%(objectname)"
                        "%(else)%(if:equals=commit)%(*objecttype)%(then)%(*objectname)%(end)%(end)",
                        "refs/remotes/origin", "refs/tags")
        self.git("config", "--local", "cairn.reviewInitialTips", "\n".join(tips.split()))
        self.git("checkout", "--force", branch)
        self.git("config", "user.name", "Reviewer")
        self.git("config", "user.email", "review@example.test")

    def check_opened_import(self, *operation):
        self.git("branch", "topic")
        self.write("incoming.txt", "already on main\n")
        self.commit("Existing main commit")
        self.open_local_checkout("topic")
        self.write("local.txt", "local work\n")
        self.commit("Topic work")
        self.git(*operation, "origin/main")
        for digest in ("opened", "opened:" + self.root):
            view = json.loads(self.capture("after", digest, "topic"))
            self.assertEqual(self.root, view["base"])
            self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
            self.assertIn("imports excluded", str(view["warnings"]))
            self.assertNotIn(str(self.repo.parent), str(view))

    def test_opened_older_topic_merge_excludes_cloned_main(self):
        self.check_opened_import("merge", "--no-edit")

    def test_opened_older_topic_rebase_excludes_cloned_main(self):
        self.check_opened_import("rebase")

    def check_opened_secondary_import(self, *operation):
        self.git("checkout", "-b", "release")
        self.write("upstream.txt", "already on release\n")
        self.commit("Existing release commit")
        self.git("checkout", "main")
        self.open_local_checkout("main")
        self.write("local.txt", "local work\n")
        self.commit("Local work")
        self.git(*operation, "origin/release")
        for digest in ("opened", "opened:" + self.root):
            view = json.loads(self.capture("after", digest, "main"))
            self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
            self.assertIn("imports excluded", str(view["warnings"]))

    def test_opened_merge_excludes_cloned_secondary_branch(self):
        self.check_opened_secondary_import("merge", "--no-edit")

    def test_opened_rebase_excludes_cloned_secondary_branch(self):
        self.check_opened_secondary_import("rebase")

    def check_tag_import(self, operation, annotated):
        self.git("checkout", "-b", "release")
        self.write("incoming.txt", "tagged upstream work\n")
        upstream = self.commit("Existing release commit")
        if annotated:
            self.git("tag", "-a", "v1", "-m", "Annotated release")
        else:
            self.git("tag", "v1")
        self.git("tag", "blob", "HEAD:incoming.txt")
        self.git("tag", "-a", "tree", "-m", "Tagged tree", "HEAD^{tree}")
        self.git("checkout", "main")
        self.git("branch", "-D", "release")
        self.write("topic.txt", "earlier topic work\n")
        topic = self.commit("Divergent topic")
        self.open_local_checkout("main")
        self.before()
        snapshot = Path(self.env["HOME"]) / ".cairn-review" / (self.key + ".snapshot")
        self.assertEqual({upstream, topic}, set(json.loads(snapshot.read_text())["known"]))
        tips = self.git("config", "--local", "--get", "cairn.reviewInitialTips")
        self.assertEqual({upstream, topic}, set(tips.splitlines()))

        self.git(*operation, "v1")
        self.git("tag", "-d", "v1")
        digests = (self.digest, "opened", "opened:" + topic)
        for digest in digests:
            clean = json.loads(self.capture("progress", digest, "main"))
            self.assertEqual(topic, clean["base"])
            self.assertEqual([], clean["files"])
            self.assertIn("imports excluded", str(clean["warnings"]))
        self.write("incoming.txt", "local edit\n")
        self.commit("Edit imported file")
        for digest in digests:
            view = json.loads(self.capture("after", digest, "main"))
            self.assertEqual(["incoming.txt"], [f["path"] for f in view["files"]])
            self.assertEqual(["tagged upstream work", "local edit"],
                             [line["text"] for line in view["files"][0]["lines"]])

    def test_merge_lightweight_tag_without_branch(self):
        self.check_tag_import(("merge", "--no-edit"), annotated=False)

    def test_merge_annotated_tag_without_branch(self):
        self.check_tag_import(("merge", "--no-edit"), annotated=True)

    def test_rebase_lightweight_tag_without_branch(self):
        self.check_tag_import(("rebase",), annotated=False)

    def test_rebase_annotated_tag_without_branch(self):
        self.check_tag_import(("rebase",), annotated=True)

    def test_local_open_uses_configured_checkout_after_no_checkout_clone(self):
        self.git("checkout", "-b", "release")
        self.write("release.txt", "released\n")
        release = self.commit("Release")
        self.git("checkout", "main")
        self.open_local_checkout("release")
        self.write("local.txt", "local work\n")
        self.commit("Topic work")
        view = json.loads(self.capture("after", "opened", "release"))
        self.assertEqual(release, view["base"])
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertNotIn(str(self.repo.parent), str(view))

        self.git("reflog", "expire", "--expire=now", "--all")
        retry = json.loads(self.capture("after", "opened:" + release, "release"))
        self.assertEqual(release, retry["base"])
        self.assertEqual(["local.txt"], [f["path"] for f in retry["files"]])
        missing = json.loads(self.capture("after", "opened", "release"))
        self.assertIsNone(missing["base"])
        self.assertTrue(missing["warnings"])
        self.assertFalse(missing["files"])

    def test_read_identity_follows_repeated_hunk_occurrence_across_line_shifts(self):
        block = "a\nb\nc\ndisabled\ne\nf\ng\n"
        original = "first\n" + block + "second\n" + block
        for offset in ("", "upstream insertion\n"):
            self.write("config", offset + original)
            self.commit("Two identical configuration blocks")
            self.key = uuid.uuid4().hex
            self.before()
            for ordinal in (0, 1):
                blocks = [block, block]
                blocks[ordinal] = block.replace("disabled", "enabled")
                self.write("config", offset + "first\n" + blocks[0] + "second\n" + blocks[1])
                lines = self.after("progress")["files"][0]["lines"]
                self.assertEqual(ordinal, lines[0].get("oldOccurrence", 0))

    def test_uniqueness_uses_entire_corresponding_file(self):
        distant = "".join(f"line {i}\n" for i in range(20))
        self.write("a.txt", "duplicate old\ncontext\n" + distant + "duplicate old\nduplicate new\n")
        self.before()
        self.write("a.txt", "duplicate new\ncontext\n" + distant + "duplicate old\nduplicate new\n")
        lines = self.after()["files"][0]["lines"]
        self.assertEqual({"oldLine": 1, "text": "duplicate old"}, lines[0])
        self.assertEqual({"newLine": 1, "text": "duplicate new"}, lines[1])
        self.assertTrue(lines[2]["oldUnique"])
        self.assertTrue(lines[2]["newUnique"])
        self.assertEqual(1, sum(line["text"] == "duplicate new" for line in lines))

    def test_amended_rebased_commit_keeps_only_topic_changes(self):
        self.write("upstream.txt", "incoming\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "topic\n")
        self.commit("Topic")
        self.before()
        self.git("rebase", "main")
        self.write("b.txt", "amended\n")
        self.git("add", "b.txt")
        self.git("commit", "--amend", "--no-edit")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def check_mode_and_text_import(self, operation, topic_mode):
        if topic_mode:
            self.write("a.txt", "incoming\nb\nc\n")
        else:
            (self.repo / "a.txt").chmod(0o755)
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        if topic_mode:
            (self.repo / "a.txt").chmod(0o755)
        else:
            self.write("a.txt", "topic\nb\nc\n")
        self.commit("Earlier topic change")
        self.before()
        self.git(*operation, "main")
        self.assertEqual("", self.git("status", "--porcelain"))
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])

        self.write("a.txt", "local\nb\nc\n")
        edit = self.after("progress")["files"]
        self.assertEqual(["a.txt"], [f["path"] for f in edit])
        self.assertEqual(("100755", "100755"), (edit[0]["oldMode"], edit[0]["newMode"]))
        self.assertEqual(["incoming" if topic_mode else "topic", "local"],
                         [line["text"] for line in edit[0]["lines"][:2]])
        (self.repo / "a.txt").chmod(0o644)
        self.commit("Also remove the executable bit")
        final = self.after()["files"]
        self.assertEqual(("100755", "100644"), (final[0]["oldMode"], final[0]["newMode"]))
        self.assertEqual(edit[0]["lines"], final[0]["lines"])

    def test_merge_text_change_into_executable_topic(self):
        self.check_mode_and_text_import(["merge", "--no-edit"], topic_mode=True)

    def test_rebase_executable_topic_onto_text_change(self):
        self.check_mode_and_text_import(["rebase"], topic_mode=True)

    def test_merge_executable_bit_into_edited_topic(self):
        self.check_mode_and_text_import(["merge", "--no-edit"], topic_mode=False)

    def test_rebase_edited_topic_onto_executable_bit(self):
        self.check_mode_and_text_import(["rebase"], topic_mode=False)

    def test_fast_forward_rename_and_mode_change_preserves_followup(self):
        self.prepare_pull()
        self.git("-C", "../repo", "mv", "a.txt", "renamed.txt")
        (self.repo.parent / "repo" / "renamed.txt").chmod(0o755)
        self.git("-C", "../repo", "commit", "-am", "Rename and make executable")
        self.before()
        self.git("pull", "--ff-only")
        self.assertEqual("", self.git("status", "--porcelain"))
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])

        self.write("renamed.txt", "new work\nb\nc\n")
        files = self.after()["files"]
        self.assertEqual(["renamed.txt"], [f["path"] for f in files])
        self.assertEqual("modified", files[0]["kind"])
        self.assertEqual(("100755", "100755"), (files[0]["oldMode"], files[0]["newMode"]))
        self.assertEqual(["a", "new work"], [line["text"] for line in files[0]["lines"][:2]])

    def test_mode_change_during_turn_survives_upstream_text_import(self):
        self.write("a.txt", "incoming\nb\nc\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        (self.repo / "a.txt").chmod(0o755)
        self.commit("Make executable")
        self.git("merge", "--no-edit", "main")
        files = self.after()["files"]
        self.assertEqual(["a.txt"], [f["path"] for f in files])
        self.assertEqual(("100644", "100755"), (files[0]["oldMode"], files[0]["newMode"]))
        self.assertEqual([], files[0]["lines"])

    def test_rebase_replays_repeated_edits_against_incoming_mode_and_text(self):
        self.write("a.txt", "incoming\nb\nc\n")
        (self.repo / "a.txt").chmod(0o755)
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "a\nb\nfirst\n")
        self.commit("Earlier work")
        self.before()
        self.write("a.txt", "a\nb\nsecond\n")
        self.commit("New work")
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])
        edit = view["files"][0]
        self.assertEqual(("100755", "100755"), (edit["oldMode"], edit["newMode"]))
        self.assertEqual((1, 1), (edit["added"], edit["removed"]))
        self.assertEqual(["first", "second"], [line["text"] for line in edit["lines"][-2:]])

    def test_mode_change_does_not_hide_resolution_of_text_conflict(self):
        self.write("a.txt", "incoming\n")
        (self.repo / "a.txt").chmod(0o755)
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "topic\n")
        self.commit("Earlier work")
        self.before()
        self.git("merge", "--no-edit", "main", status=1)
        self.git("checkout", "--theirs", "a.txt")
        self.commit("Accept incoming resolution")
        view = self.after()
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertEqual(["topic", "incoming"], [line["text"] for line in view["files"][0]["lines"]])

    def check_upstream_rename_of_topic_edit(self, executable):
        self.git("mv", "a.txt", "renamed.txt")
        if executable:
            (self.repo / "renamed.txt").chmod(0o755)
        self.commit("Upstream rename")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "previous work\n")
        self.commit("Topic edit")
        self.before()
        self.git("merge", "--no-edit", "main")
        self.assertEqual([], self.after("progress")["files"])
        self.write("renamed.txt", "new work\n")
        files = self.after()["files"]
        self.assertEqual(["renamed.txt"], [f["path"] for f in files])
        self.assertEqual("modified", files[0]["kind"])
        self.assertEqual("previous work", files[0]["lines"][0]["text"])
        self.assertEqual("100755" if executable else "100644", files[0]["oldMode"])

    def test_upstream_rename_of_topic_edit_is_not_local(self):
        self.check_upstream_rename_of_topic_edit(executable=False)

    def test_upstream_rename_and_mode_change_of_topic_edit_is_not_local(self):
        self.check_upstream_rename_of_topic_edit(executable=True)

    def prepare_edited_upstream_move(self, conflict=False, chain=False):
        middle = "b\nc\nd\ne\nf\ng\nh\ni\n"
        self.write("a.txt", "a\n" + middle + "j\n")
        base = self.commit("Extend file")
        destination = "temp.txt" if chain else "new.txt"
        self.git("mv", "a.txt", destination)
        self.commit("Move upstream")
        self.write(destination, "incoming\n" + middle + "j\n")
        self.commit("Edit upstream")
        if chain:
            self.git("mv", "temp.txt", "new.txt")
            self.commit("Move again")
        self.git("switch", "-c", "topic", base)
        self.write("a.txt", ("topic\n" if conflict else "a\n") + middle + "first\n")
        self.commit("Earlier work")
        self.before()
        return middle

    def check_edited_upstream_move(self, *command, chain=False):
        middle = self.prepare_edited_upstream_move(chain=chain)
        self.git(*command, "main")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])
        self.write("new.txt", "incoming\n" + middle + "second\n")
        self.assert_only_moved_edit()

    def assert_only_moved_edit(self):
        view = self.after()
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])
        self.assertEqual(["new.txt"], [f["path"] for f in view["files"]])
        edit = view["files"][0]
        self.assertEqual(("modified", 1, 1), (edit["kind"], edit["added"], edit["removed"]))
        self.assertEqual(["first", "second"], [line["text"] for line in edit["lines"][-2:]])

    def test_merge_edited_upstream_move(self):
        self.check_edited_upstream_move("merge", "--no-edit")

    def test_rebase_edited_upstream_move(self):
        self.check_edited_upstream_move("rebase")

    def test_merge_edited_upstream_move_chain(self):
        self.check_edited_upstream_move("merge", "--no-edit", chain=True)

    def test_rebase_edited_upstream_move_chain(self):
        self.check_edited_upstream_move("rebase", chain=True)

    def test_rebase_edits_during_turn_over_edited_upstream_move(self):
        middle = self.prepare_edited_upstream_move()
        self.write("a.txt", "a\n" + middle + "second\n")
        self.commit("Local edit")
        self.git("rebase", "main")
        self.assert_only_moved_edit()

    def test_edited_upstream_move_keeps_resolution(self):
        middle = self.prepare_edited_upstream_move(conflict=True)
        self.git("merge", "--no-edit", "main", status=1)
        self.write("new.txt", "resolved\n" + middle + "first\n")
        self.commit("Resolve conflict")
        view = self.after()
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertIn("resolved", str(view["files"]))

    def prepare_upstream_rename(self):
        self.git("mv", "a.txt", "new.txt")
        self.commit("Rename upstream")
        self.git("switch", "-c", "topic", self.root)
        self.write("a.txt", "a\nb\nfirst\n")
        self.commit("Earlier work")

    def test_upstream_rename_replays_two_existing_topic_edits(self):
        self.prepare_upstream_rename()
        self.write("a.txt", "a\nb\nsecond\n")
        self.commit("More earlier work")
        self.before()
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_upstream_rename_replays_an_edit_made_during_the_turn(self):
        self.prepare_upstream_rename()
        self.before()
        self.write("a.txt", "a\nb\nsecond\n")
        self.commit("Local edit")
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])
        self.assertEqual(["new.txt"], [f["path"] for f in view["files"]])
        edit = view["files"][0]
        self.assertEqual(("modified", 1, 1), (edit["kind"], edit["added"], edit["removed"]))
        self.assertEqual(["first", "second"], [line["text"] for line in edit["lines"][-2:]])

    def test_upstream_rename_conflicting_with_topic_delete_keeps_resolution(self):
        self.prepare_upstream_rename()
        self.git("rm", "a.txt")
        self.commit("Topic deletion")
        self.before()
        self.git("rebase", "main", status=1)
        pending = self.after("progress")
        self.assertEqual(["new.txt"], [f["path"] for f in pending["files"]])
        self.assertEqual("conflict", pending["files"][0]["kind"])
        self.write("new.txt", "keep after resolution\n")
        self.git("add", "new.txt")
        self.git("rebase", "--continue")
        view = self.after()
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertEqual(["new.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("keep after resolution", view["files"][0]["lines"][0]["text"])

    def prepare_edited_topic_rename(self, conflict=False):
        self.write("a.txt", "incoming\nb\nc\n" if conflict else "incoming\na\nb\nc\n")
        self.commit("Upstream insertion")
        self.git("switch", "-c", "topic", self.root)
        self.write("a.txt", "A\nb\nc\n" if conflict else "a\nb\nC\n")
        self.commit("Earlier edit")
        self.git("mv", "a.txt", "new.txt")
        self.commit("Exact topic rename")
        self.before()

    def check_edited_topic_rename(self, *operation):
        self.prepare_edited_topic_rename()
        self.git(*operation, "main")
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])
        self.write("new.txt", "incoming\na\nb\nD\n")
        edited = self.after()
        self.assertEqual(["new.txt"], [f["path"] for f in edited["files"]])
        edit = edited["files"][0]
        self.assertEqual((1, 1), (edit["added"], edit["removed"]))
        self.assertEqual(["C", "D"], [line["text"] for line in edit["lines"][-2:]])

    def test_merge_follows_exact_topic_rename_after_edit(self):
        self.check_edited_topic_rename("merge", "--no-edit")

    def test_rebase_follows_exact_topic_rename_after_edit(self):
        self.check_edited_topic_rename("rebase")

    def test_exact_topic_rename_does_not_hide_earlier_rebase_conflict(self):
        self.prepare_edited_topic_rename(conflict=True)
        self.git("rebase", "main", status=1)
        self.git("checkout", "--ours", "a.txt")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        view = self.after()
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertEqual(["new.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["A", "incoming"], [line["text"] for line in view["files"][0]["lines"][:2]])

    def check_upstream_edit_of_topic_rename(self, executable):
        self.write("a.txt", "upstream edit\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.git("mv", "a.txt", "renamed.txt")
        if executable:
            (self.repo / "renamed.txt").chmod(0o755)
        self.commit("Topic rename")
        self.before()
        self.git("merge", "--no-edit", "main")
        self.assertEqual([], self.after("progress")["files"])
        self.write("renamed.txt", "new work\n")
        files = self.after()["files"]
        self.assertEqual(["renamed.txt"], [f["path"] for f in files])
        self.assertEqual("upstream edit", files[0]["lines"][0]["text"])
        self.assertEqual("100755" if executable else "100644", files[0]["oldMode"])

    def test_upstream_edit_of_topic_rename_is_not_local(self):
        self.check_upstream_edit_of_topic_rename(executable=False)

    def test_upstream_edit_of_topic_rename_and_mode_change_is_not_local(self):
        self.check_upstream_edit_of_topic_rename(executable=True)

    def prepare_ambiguous_rename(self):
        self.git("mv", "a.txt", "copy1.txt")
        self.write("copy2.txt", "a\nb\nc\n")
        self.commit("Ambiguous move")
        self.git("checkout", "-b", "topic", self.root)

    def test_ambiguous_upstream_rename_uses_verified_paths_for_clean_imports(self):
        self.prepare_ambiguous_rename()
        self.before()
        self.git("merge", "--ff-only", "main")
        view = self.after()
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])
        self.assertEqual([], view["files"])

    def test_ambiguous_upstream_rename_preserves_uncertain_topic_edit(self):
        self.prepare_ambiguous_rename()
        self.write("a.txt", "topic edit\n")
        self.commit("Earlier work")
        self.before()
        self.git("merge", "--no-edit", "main")
        view = self.after()
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertEqual(1, len(view["files"]))
        move = view["files"][0]
        self.assertEqual(("a.txt", "renamed"), (move["oldPath"], move["kind"]))
        self.assertEqual("topic edit", (self.repo / move["path"]).read_text().strip())

    def check_identical_upstream_moves(self, strategy):
        for directory in ("models", "views"):
            self.write(directory + "/__init__.py", "")
        self.commit("Empty packages")
        self.prepare_pull()
        for directory in ("models", "views"):
            self.git("-C", "../repo", "mv", directory, "new_" + directory)
        self.git("-C", "../repo", "commit", "-m", "Move packages")
        if strategy == "--rebase":
            self.write("b.txt", "earlier work\n")
            self.commit("Topic work")
        self.before()
        self.git("pull", strategy)
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], clean["warnings"])

        self.write("new_views/__init__.py", "from .views import View\n")
        self.commit("Edit view package")
        edited = self.after("progress")["files"]
        self.assertEqual([("new_views/__init__.py", "modified", 1, 0)],
                         [(f["path"], f["kind"], f["added"], f["removed"]) for f in edited])
        self.git("rm", "new_models/__init__.py")
        self.commit("Remove models package")
        final = self.after()
        self.assertEqual([("new_models/__init__.py", "deleted"), ("new_views/__init__.py", "modified")],
                         [(f["path"], f["kind"]) for f in final["files"]])
        self.assertEqual(clean["warnings"], final["warnings"])

    def test_identical_upstream_moves_with_edits_after_fast_forward(self):
        self.check_identical_upstream_moves("--ff-only")

    def test_identical_upstream_moves_with_edits_after_rebase(self):
        self.check_identical_upstream_moves("--rebase")

    def check_integrated_local_branch(self, *operation):
        self.before()
        self.git("checkout", "-b", "topic")
        self.write("a.txt", "local work\n")
        self.commit("Local work")
        self.git("checkout", "main")
        self.git(*operation, "topic")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("local work", view["files"][0]["lines"][-1]["text"])
        self.assertNotIn("imports excluded", str(view["warnings"]))

    def test_fast_forward_of_branch_created_during_turn(self):
        self.check_integrated_local_branch("merge", "--ff-only")

    def test_merge_of_branch_created_during_turn(self):
        self.check_integrated_local_branch("merge", "--no-ff", "--no-edit")

    def test_rebase_onto_branch_created_during_turn(self):
        self.check_integrated_local_branch("rebase")

    def check_integrated_topic_import(self, strategy):
        self.prepare_pull()
        self.before()
        self.git("checkout", "-b", "topic")
        self.write("local.txt", "local work\n")
        self.commit("Local work")
        self.git("fetch", "origin")
        self.git("merge", "--no-edit", "origin/main")
        topic = self.after("progress")
        self.assertEqual(["local.txt"], [f["path"] for f in topic["files"]])
        self.git("checkout", "main")
        self.git("merge", "--no-edit", strategy, "topic")
        view = self.after()
        self.assertEqual(topic["files"], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_fast_forward_topic_with_upstream_merge(self):
        self.check_integrated_topic_import("--ff-only")

    def test_no_ff_topic_with_upstream_merge(self):
        self.check_integrated_topic_import("--no-ff")

    def check_existing_topic(self, strategy, *operation, start_on_main=False, divergent=False):
        self.prepare_pull()
        self.git("checkout", "-b", "topic")
        self.write("old.txt", "already on topic\n")
        self.commit("Earlier topic change")
        if start_on_main:
            self.git("checkout", "main")
        self.before()
        if start_on_main:
            self.git("checkout", "topic")
        self.write("local.txt", "local work\n")
        self.commit("Local work")
        self.git("fetch", "origin")
        self.git(*operation, "origin/main")
        topic = self.after("progress")
        self.assertEqual(["local.txt"], [f["path"] for f in topic["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], topic["warnings"])
        self.git("checkout", "main")
        if divergent:
            self.write("main.txt", "independent work\n")
            self.commit("Main edit")
        expected = ["local.txt", "main.txt"] if divergent else ["local.txt"]
        if strategy == "rebase":
            self.git("rebase", "topic")
        elif strategy == "--no-ff":
            self.git("merge", "--no-commit", strategy, "topic")
            pending = self.after("progress")
            self.assertEqual(expected, [f["path"] for f in pending["files"]])
            self.assertEqual(topic["warnings"], pending["warnings"])
            self.commit("Integrate topic")
        else:
            self.git("merge", strategy, "topic")
        view = self.after()
        self.assertEqual(expected, [f["path"] for f in view["files"]])
        self.assertEqual(topic["files"][0], view["files"][0])
        self.assertEqual(topic["warnings"], view["warnings"])

    def test_fast_forward_after_rebasing_starting_topic(self):
        self.check_existing_topic("--ff-only", "rebase")

    def test_no_ff_after_rebasing_starting_topic(self):
        self.check_existing_topic("--no-ff", "rebase")

    def test_fast_forward_after_merging_into_starting_topic(self):
        self.check_existing_topic("--ff-only", "merge", "--no-edit")

    def test_no_ff_after_merging_into_starting_topic(self):
        self.check_existing_topic("--no-ff", "merge", "--no-edit")

    def test_rebased_preexisting_topic_work_is_not_new_after_fast_forward(self):
        self.check_existing_topic("--ff-only", "rebase", start_on_main=True)

    def test_rebased_preexisting_topic_work_is_not_new_after_no_ff(self):
        self.check_existing_topic("--no-ff", "rebase", start_on_main=True)

    def test_rebased_preexisting_topic_work_is_not_new_after_rebasing_main(self):
        self.check_existing_topic("rebase", "rebase", start_on_main=True)

    def test_rebased_topic_merged_back_after_new_main_commit(self):
        self.check_existing_topic("--no-ff", "rebase", start_on_main=True, divergent=True)

    def check_existing_destination_import(self, strategy):
        self.write("a.txt", "incoming\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        self.write("b.txt", "new work\n")
        self.commit("Local")
        self.git("merge", "--no-edit", "main")
        self.git("checkout", "main")
        self.git("merge", "--no-edit", strategy, "topic")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_fast_forward_after_importing_existing_destination(self):
        self.check_existing_destination_import("--ff-only")

    def test_no_ff_after_importing_existing_destination(self):
        self.check_existing_destination_import("--no-ff")

    def test_integrated_topic_keeps_mixed_edits_and_followup_work(self):
        self.prepare_pull()
        self.write("../repo/a.txt", "incoming\nb\nc\n")
        self.git("-C", "../repo", "commit", "-am", "Upstream edit")
        self.before()
        self.git("checkout", "-b", "topic")
        self.write("a.txt", "a\nb\nlocal\n")
        self.commit("Local edit")
        self.git("fetch", "origin")
        self.git("merge", "--no-edit", "origin/main")
        self.write("upstream.txt", "follow-up\n")
        self.commit("Edit imported file")
        self.git("checkout", "main")
        self.git("merge", "--ff-only", "topic")
        view = self.after()
        self.assertEqual(["a.txt", "upstream.txt"], [f["path"] for f in view["files"]])
        self.assertEqual([["c", "local"], ["incoming", "follow-up"]], [
            [line["text"] for line in f["lines"] if "oldLine" not in line or "newLine" not in line]
            for f in view["files"]
        ])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_integrated_topic_keeps_independent_main_edit_in_same_file(self):
        self.prepare_pull()
        self.write("../repo/a.txt", "incoming\nb\nc\n")
        self.git("-C", "../repo", "commit", "-am", "Upstream edit")
        self.before()
        self.git("checkout", "-b", "topic")
        self.write("local.txt", "topic work\n")
        self.commit("Local edit")
        self.git("fetch", "origin")
        self.git("merge", "--no-edit", "origin/main")
        self.git("checkout", "main")
        self.write("a.txt", "a\nb\nmain\n")
        self.commit("Independent edit")
        self.git("merge", "--no-edit", "--no-ff", "topic")
        view = self.after()
        self.assertEqual(["a.txt", "local.txt"], [f["path"] for f in view["files"]])
        edit = view["files"][0]
        self.assertEqual((1, 1), (edit["added"], edit["removed"]))
        self.assertEqual(["c", "main"], [line["text"] for line in edit["lines"][-2:]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def check_topic_conflict_resolution(self, inner):
        self.prepare_pull()
        self.write("../repo/a.txt", "incoming\n")
        self.git("-C", "../repo", "commit", "-am", "Upstream edit")
        self.before()
        self.git("checkout", "-b", "topic")
        self.write("local.txt", "topic work\n")
        if inner:
            self.write("a.txt", "topic\n")
        self.commit("Topic edits")
        self.git("fetch", "origin")
        self.git("merge", "--no-edit", "origin/main", status=1 if inner else 0)
        if inner:
            self.git("checkout", "--theirs", "a.txt")
            self.commit("Resolve on topic")
        self.git("checkout", "main")
        if not inner:
            self.write("a.txt", "main edit\n")
            self.commit("Main edit")
        self.git("merge", "--no-ff", "--no-edit", "topic", status=0 if inner else 1)
        if not inner:
            self.git("checkout", "--theirs", "a.txt")
            self.commit("Resolve on main")
        view = self.after()
        self.assertEqual(["a.txt", "local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("incoming", view["files"][0]["lines"][-1]["text"])
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertNotIn("incomplete", str(view["warnings"]))

    def test_integrated_topic_preserves_resolution_in_upstream_merge(self):
        self.check_topic_conflict_resolution(inner=True)

    def test_integrated_topic_preserves_resolution_in_outer_merge(self):
        self.check_topic_conflict_resolution(inner=False)

    def commit_in_worktree(self, detached=False):
        original = self.repo
        if detached:
            self.git("worktree", "add", "--detach", "../linked", "HEAD")
        else:
            self.git("worktree", "add", "-b", "linked-topic", "../linked")
        self.repo = original.parent / "linked"
        self.write("a.txt", "worktree edit\n")
        commit = self.commit("Local worktree commit")
        self.repo = original
        return commit

    def assert_linked_edit(self):
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("worktree edit", view["files"][0]["lines"][-1]["text"])
        self.assertNotIn("imports excluded", str(view["warnings"]))
        return view

    def test_linked_worktree_fast_forward_is_local(self):
        self.before()
        self.commit_in_worktree()
        self.git("merge", "--ff-only", "linked-topic")
        self.assertFalse(self.assert_linked_edit()["warnings"])

    def test_removed_worktree_branch_preserves_local_commit(self):
        self.before()
        self.commit_in_worktree()
        self.git("worktree", "remove", "../linked")
        self.git("merge", "--no-ff", "--no-edit", "linked-topic")
        self.assertFalse(self.assert_linked_edit()["warnings"])

    def test_deleted_worktree_and_branch_keep_unverified_change(self):
        self.before()
        self.commit_in_worktree()
        self.git("merge", "--ff-only", "linked-topic")
        self.git("worktree", "remove", "../linked")
        self.git("branch", "-d", "linked-topic")
        self.assertTrue(self.assert_linked_edit()["warnings"])

    def test_checkout_of_unverified_commit_preserves_work_and_warns(self):
        self.before()
        tip = self.commit_in_worktree()
        self.git("worktree", "remove", "../linked")
        self.git("branch", "-D", "linked-topic")
        self.git("checkout", "-b", "recovered", tip)
        view = self.assert_linked_edit()
        self.assertIn("origin could not be verified", str(view["warnings"]))

    def test_detached_linked_worktree_rebase_preserves_local_commit(self):
        self.before()
        commit = self.commit_in_worktree(detached=True)
        self.git("rebase", commit)
        self.assert_linked_edit()

    def test_preexisting_linked_branch_is_not_current_turn_work(self):
        self.commit_in_worktree()
        self.before()
        self.git("merge", "--ff-only", "linked-topic")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertIn("imports excluded", str(view["warnings"]))

    def prepare_linked_rebase(self):
        self.prepare_pull()
        self.commit_in_worktree()
        self.before()
        self.git("fetch", "origin")

    def linked_edit(self, path, text):
        self.write("../linked/" + path, text + "\n")
        self.git("-C", "../linked", "commit", "-am", "Work during the turn")

    def check_linked_rebase(self, path, old, new, strategy="--ff-only"):
        self.git("merge", strategy, "--no-edit", "linked-topic")
        view = self.after()
        self.assertEqual([path], [f["path"] for f in view["files"]])
        self.assertEqual([old, new], [line["text"] for line in view["files"][0]["lines"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_linked_rebase_excludes_unchanged_replay(self):
        self.prepare_linked_rebase()
        self.git("-C", "../linked", "rebase", "origin/main")
        self.git("merge", "--ff-only", "linked-topic")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_linked_rebase_keeps_commit_before_replay(self):
        self.prepare_linked_rebase()
        self.linked_edit("b.txt", "before rebase")
        self.git("-C", "../linked", "rebase", "origin/main")
        self.check_linked_rebase("b.txt", "before", "before rebase")

    def test_linked_rebase_keeps_commit_after_replay(self):
        self.prepare_linked_rebase()
        self.git("-C", "../linked", "rebase", "origin/main")
        self.linked_edit("b.txt", "after rebase")
        self.check_linked_rebase("b.txt", "before", "after rebase")

    def test_linked_rebase_followed_by_branch_rename_and_commit(self):
        self.prepare_linked_rebase()
        self.git("-C", "../linked", "rebase", "origin/main")
        self.git("-C", "../linked", "branch", "-m", "updated")
        self.linked_edit("b.txt", "new work")
        self.git("merge", "--ff-only", "updated")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_primary_rebase_onto_rebased_linked_branch_keeps_new_work(self):
        self.prepare_linked_rebase()
        self.git("-C", "../linked", "rebase", "origin/main")
        self.linked_edit("b.txt", "after rebase")
        self.git("rebase", "linked-topic")
        view = self.after()
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_linked_rebase_of_branch_created_during_turn_keeps_first_edit(self):
        self.prepare_pull()
        self.before()
        self.commit_in_worktree()
        self.git("fetch", "origin")
        self.git("-C", "../linked", "rebase", "origin/main")
        self.git("merge", "--ff-only", "linked-topic")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("worktree edit", view["files"][0]["lines"][-1]["text"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_linked_rebase_uses_original_lines_for_same_file_followup(self):
        self.prepare_linked_rebase()
        self.git("-C", "../linked", "rebase", "origin/main")
        self.linked_edit("a.txt", "after rebase")
        self.check_linked_rebase("a.txt", "worktree edit", "after rebase")

    def test_removed_linked_worktree_keeps_branch_evidence_before_and_after_rebase(self):
        self.prepare_linked_rebase()
        self.linked_edit("a.txt", "before rebase")
        self.git("-C", "../linked", "rebase", "origin/main")
        self.linked_edit("a.txt", "after rebase")
        self.git("worktree", "remove", "../linked")
        self.check_linked_rebase("a.txt", "worktree edit", "after rebase", "--no-ff")

    def test_removed_linked_worktree_and_branch_keep_unverified_replayed_commits(self):
        self.prepare_linked_rebase()
        self.linked_edit("a.txt", "before rebase")
        self.git("-C", "../linked", "rebase", "origin/main")
        self.linked_edit("b.txt", "after rebase")
        self.git("merge", "--ff-only", "linked-topic")
        self.git("worktree", "remove", "../linked")
        self.git("branch", "-d", "linked-topic")
        view = self.after()
        self.assertEqual(["a.txt", "b.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["before rebase", "after rebase"], [f["lines"][-1]["text"] for f in view["files"]])
        self.assertIn("origin could not be verified", str(view["warnings"]))

    def resolve_linked_rebase(self):
        self.prepare_pull()
        self.commit_in_worktree()
        self.write("../repo/a.txt", "upstream\n")
        self.git("-C", "../repo", "commit", "-am", "Competing edit")
        self.git("fetch", "origin")
        self.before()
        self.git("-C", "../linked", "rebase", "origin/main", status=1)
        self.git("-C", "../linked", "checkout", "--ours", "a.txt")
        self.git("-C", "../linked", "add", "a.txt")
        self.git("-C", "../linked", "rebase", "--continue")
        self.assertEqual(self.git("rev-parse", "origin/main"), self.git("rev-parse", "linked-topic"))

    def test_linked_rebase_preserves_resolution_even_when_pick_disappears(self):
        self.resolve_linked_rebase()
        self.git("merge", "--ff-only", "linked-topic")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["worktree edit", "upstream"], [line["text"] for line in view["files"][0]["lines"]])
        self.assertIn("Mixed", str(view["warnings"]))

    def test_merging_remote_tip_does_not_inherit_separate_worktree_resolution(self):
        self.resolve_linked_rebase()
        self.git("merge", "--ff-only", "origin/main")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_linked_rebase_before_turn_is_not_replayed_as_new_resolution(self):
        self.resolve_linked_rebase()
        self.key = uuid.uuid4().hex
        self.before()
        self.git("merge", "--ff-only", "linked-topic")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_preexisting_local_branch_is_not_current_turn_work(self):
        self.git("checkout", "-b", "topic")
        self.write("a.txt", "earlier work\n")
        self.commit("Earlier work")
        self.git("checkout", "main")
        self.before()
        self.git("merge", "--ff-only", "topic")
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertIn("imports excluded", str(view["warnings"]))

    def test_incoming_branch_excludes_preexisting_prefix_but_keeps_local_suffix(self):
        self.git("checkout", "-b", "topic")
        self.write("a.txt", "earlier work\n")
        self.write("previous.txt", "previous\n")
        self.commit("Earlier work")
        self.git("checkout", "main")
        self.before()
        self.git("checkout", "topic")
        self.write("a.txt", "local work\n")
        self.commit("Local work")
        self.git("checkout", "main")
        self.git("merge", "--no-ff", "--no-edit", "topic")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["earlier work", "local work"],
                         [line["text"] for line in view["files"][0]["lines"]])

    def test_incoming_branch_excludes_fetched_prefix_after_local_push(self):
        self.prepare_pull()
        self.before()
        self.git("fetch", "origin")
        self.git("checkout", "-b", "topic", "origin/main")
        self.write("a.txt", "topic work\n")
        self.commit("Topic work")
        self.git("push", "origin", "topic")
        self.git("checkout", "main")
        self.git("merge", "--ff-only", "origin/topic")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertIn("imports excluded", str(view["warnings"]))

    def prepare_single_branch_clone(self):
        self.git("checkout", "-b", "stable")
        self.write("incoming.txt", "first import\n")
        self.write("other.txt", "second import\n")
        self.commit("Existing release")
        self.git("checkout", "main")
        self.git("clone", "--local", "--single-branch", "--branch", "main", ".", "../client")
        self.repo = self.repo.parent / "client"
        self.git("config", "user.name", "Reviewer")
        self.git("config", "user.email", "review@example.test")

    def assert_nontracking_import(self):
        self.assertEqual("", self.git("for-each-ref", "refs/remotes/origin/stable"))
        self.assertEqual([], self.after("progress")["files"])
        self.write("incoming.txt", "changed locally\n")
        view = self.after()
        self.assertEqual([("incoming.txt", "modified")], [(f["path"], f["kind"]) for f in view["files"]])
        self.assertEqual(["first import", "changed locally"], [line["text"] for line in view["files"][0]["lines"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def check_nontracking_pull(self, strategy):
        self.prepare_single_branch_clone()
        if strategy == "--rebase":
            self.write("topic.txt", "previous work\n")
            self.commit("Earlier work")
        self.before()
        self.git("pull", strategy, "origin", "stable")
        # A later fetch must not erase the proven pull destination.
        self.git("fetch", "origin", "main")
        self.assert_nontracking_import()

    def test_explicit_pull_fast_forward_outside_fetch_refspec(self):
        self.check_nontracking_pull("--ff-only")

    def test_explicit_pull_merge_outside_fetch_refspec(self):
        self.check_nontracking_pull("--no-ff")

    def test_explicit_pull_rebase_outside_fetch_refspec(self):
        self.check_nontracking_pull("--rebase")

    def test_fetch_head_merge_outside_fetch_refspec(self):
        self.prepare_single_branch_clone()
        self.before()
        self.git("fetch", "origin", "stable")
        self.git("merge", "--no-ff", "--no-edit", "FETCH_HEAD")
        self.assert_nontracking_import()

    def test_fetch_head_rebase_outside_fetch_refspec(self):
        self.prepare_single_branch_clone()
        self.write("topic.txt", "earlier work\n")
        self.commit("Earlier work")
        self.before()
        self.git("fetch", "origin", "stable")
        self.git("rebase", "FETCH_HEAD")
        self.assert_nontracking_import()

    def test_nontracking_fetch_peels_annotated_tags_and_ignores_noncommits(self):
        self.prepare_single_branch_clone()
        self.git("-C", "../repo", "tag", "-a", "v1", "-m", "New version", "stable")
        self.git("-C", "../repo", "tag", "blob", "stable:incoming.txt")
        self.before()
        self.git("fetch", "--tags", "origin")
        self.git("merge", "--ff-only", "v1")
        self.assert_nontracking_import()

    def prepare_pushed_work(self):
        self.prepare_single_branch_clone()
        self.before()
        self.git("fetch", "origin", "stable")
        self.git("worktree", "add", "-b", "work", "../linked", "FETCH_HEAD")
        self.write("../linked/local.txt", "local change\n")
        self.git("-C", "../linked", "add", "local.txt")
        self.git("-C", "../linked", "commit", "-m", "Local work")
        self.git("push", "origin", "work:stable")

    def test_nontracking_pull_keeps_work_committed_locally_then_pushed(self):
        self.prepare_pushed_work()
        self.git("pull", "--ff-only", "origin", "stable")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])

    def add_external_commit_after_push(self, overlap=False):
        self.git("-C", "../repo", "checkout", "stable")
        self.write("../repo/later.txt", "later upstream work\n")
        self.write("../repo/incoming.txt", "updated upstream\n")
        if overlap:
            self.write("../repo/local.txt", "also edited upstream\n")
        self.git("-C", "../repo", "add", "-A")
        self.git("-C", "../repo", "commit", "-m", "Later upstream work")

    def test_pull_excludes_independent_imports_before_and_after_a_pushed_commit(self):
        self.prepare_pushed_work()
        self.add_external_commit_after_push()
        self.git("pull", "--ff-only", "origin", "stable")
        view = self.after("progress")
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])
        self.write("incoming.txt", "new local edit\n")
        self.write("later.txt", "edit after pull\n")
        edited = self.after()
        self.assertEqual(["incoming.txt", "later.txt", "local.txt"], [f["path"] for f in edited["files"]])
        self.assertEqual(["updated upstream", "later upstream work"],
                         [f["lines"][0]["text"] for f in edited["files"][:2]])

    def test_pull_keeps_overlap_after_pushed_commit_with_warning(self):
        self.prepare_pushed_work()
        self.add_external_commit_after_push(overlap=True)
        self.git("pull", "--no-ff", "origin", "stable")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("also edited upstream", view["files"][0]["lines"][0]["text"])
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertNotIn("incomplete", str(view["warnings"]))

    def test_checkout_excludes_imports_around_a_pushed_commit(self):
        self.prepare_pushed_work()
        self.add_external_commit_after_push()
        self.git("fetch", "origin", "stable")
        self.git("checkout", "--detach", "FETCH_HEAD")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])
        self.assertEqual(["Unchanged upstream imports excluded."], view["warnings"])

    def test_nontracking_fetch_never_guesses_from_a_merge_of_a_raw_object_id(self):
        self.prepare_single_branch_clone()
        self.before()
        self.git("fetch", "origin", "stable")
        sha = self.git("rev-parse", "FETCH_HEAD")
        self.git("merge", "--ff-only", sha)
        metadata = self.repo / ".git/FETCH_HEAD"
        saved = self.repo.parent / "fetch"
        metadata.rename(saved)
        metadata.symlink_to(saved)
        linked = self.after("progress")
        metadata.unlink()
        metadata.write_text(f"{sha}\t\tprivate URL\nbad entry\n")
        malformed = self.after()
        for view in (linked, malformed):
            self.assertIn("origin could not be verified", str(view["warnings"]))
            self.assertEqual(["incoming.txt", "other.txt"], [f["path"] for f in view["files"]])
            self.assertNotIn("private URL", str(view))

    def check_fetch_into_local_branch(self, *operation):
        self.prepare_single_branch_clone()
        if operation[0] == "rebase":
            self.write("topic.txt", "previous work\n")
            self.commit("Earlier work")
        self.before()
        self.git("fetch", "origin", "stable:upstream")
        self.git(*operation, "upstream")
        self.assert_nontracking_import()

    def test_fast_forward_after_fetch_into_local_branch(self):
        self.check_fetch_into_local_branch("merge", "--ff-only")

    def test_rebase_after_fetch_into_local_branch(self):
        self.check_fetch_into_local_branch("rebase")

    def test_fetch_into_local_branch_preserves_local_commit_after_push(self):
        self.prepare_single_branch_clone()
        self.before()
        self.git("fetch", "origin", "stable:upstream")
        self.git("worktree", "add", "-b", "work", "../linked", "upstream")
        self.write("../linked/local.txt", "local change\n")
        self.git("-C", "../linked", "add", "local.txt")
        self.git("-C", "../linked", "commit", "-m", "Local work")
        self.git("push", "origin", "work:stable")
        self.git("fetch", "origin", "stable:upstream")
        self.git("merge", "--ff-only", "upstream")
        view = self.after()
        self.assertEqual(["local.txt"], [f["path"] for f in view["files"]])

    def test_inherited_conflict_is_local_until_edited_this_turn(self):
        self.write("a.txt", "incoming\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "topic\n")
        self.commit("Topic")
        self.git("merge", "main", status=1)
        self.before()
        self.write("b.txt", "new work\n")
        view = self.after("progress")
        self.assertEqual(["b.txt"], [f["path"] for f in view["files"]])
        self.assertIn("unresolved", str(view["warnings"]))
        local = self.comparison(view, "local")
        self.assertEqual(["a.txt", "b.txt"], [f["path"] for f in local["files"]])
        self.assertEqual("conflict", local["files"][0]["kind"])
        self.assertIn("unresolved", str(local["warnings"]))
        self.write("a.txt", "resolution in progress\n")
        changed = self.after("progress")["files"][0]
        self.assertEqual(("a.txt", "conflict"), (changed["path"], changed["kind"]))
        self.git("add", "a.txt")
        self.assertEqual("modified", self.after()["files"][0]["kind"])

    def prepare_inherited_conflict(self, operation, remaining=False):
        self.write("a.txt", "incoming\n")
        self.write("already-present.txt", "first import\n")
        self.commit("First upstream change")
        self.git("branch", "upstream1")
        self.write("c.txt", "later import\n")
        self.commit("Second upstream change")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "topic\n")
        self.commit("Conflicting change")
        if remaining:
            self.write("future.txt", "earlier topic work\n")
            self.commit("Later topic work")
            self.write("b.txt", "existing topic edit\n")
            self.commit("Another topic edit")
        self.git(*operation, "upstream1", status=1)
        self.before()

    def finish_inherited_conflict(self, operation):
        self.write("a.txt", "resolution\n")
        self.git("add", "a.txt")
        self.git(operation, "--continue")
        self.git("merge", "--no-edit", "main")
        view = self.after("progress")
        self.assertNotIn("incomplete", str(view["warnings"]))
        self.assertIn("imports excluded", str(view["warnings"]))
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertEqual("resolution", view["files"][0]["lines"][-1]["text"])
        self.assertIn("<<<<<<<", str(view["files"][0]["lines"]))

    def test_inherited_rebase_does_not_invalidate_later_merge(self):
        self.prepare_inherited_conflict(("rebase",))
        self.finish_inherited_conflict("rebase")

    def test_inherited_merge_does_not_invalidate_later_merge(self):
        self.prepare_inherited_conflict(("merge",))
        self.finish_inherited_conflict("merge")

    def test_inherited_rebase_keeps_resolution_and_new_edits_after_clean_picks(self):
        self.prepare_inherited_conflict(("rebase",), remaining=True)
        self.finish_inherited_conflict("rebase")
        self.write("b.txt", "new work\n")
        self.git("rm", "future.txt")
        self.commit("Work after replay")
        self.write("c.txt", "new edit after import\n")
        view = self.after()
        self.assertEqual([("a.txt", "modified"), ("b.txt", "modified"),
                          ("c.txt", "modified"), ("future.txt", "deleted")],
                         [(f["path"], f["kind"]) for f in view["files"]])
        self.assertEqual(["existing topic edit", "later import", "earlier topic work"],
                         [f["lines"][0]["text"] for f in view["files"][1:]])

    def test_inherited_apply_rebase_recognizes_first_pick_as_resolution(self):
        self.prepare_inherited_conflict(("rebase", "--apply"), remaining=True)
        self.finish_inherited_conflict("rebase")

    def test_inherited_rebase_dropped_resolution_and_clean_remaining_picks(self):
        self.prepare_inherited_conflict(("rebase",), remaining=True)
        self.git("checkout", "--ours", "a.txt")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        self.git("merge", "--no-edit", "main")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertIn("<<<<<<<", str(view["files"][0]["lines"]))

    def test_unverified_inherited_picks_do_not_invalidate_later_merge(self):
        self.prepare_inherited_conflict(("rebase",), remaining=True)
        stopped = self.git("rev-parse", "REBASE_HEAD")
        self.git("update-ref", "-d", "REBASE_HEAD")
        self.key = uuid.uuid4().hex
        self.before()
        self.git("update-ref", "REBASE_HEAD", stopped)
        self.write("a.txt", "resolution\n")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        self.git("merge", "--no-edit", "main")
        view = self.after()
        self.assertIn("may include replayed work", str(view["warnings"]))
        self.assertEqual(["a.txt", "b.txt", "future.txt"], [f["path"] for f in view["files"]])

    def check_crlf_checkout(self):
        (self.repo / "a.txt").unlink()
        (self.repo / "b.txt").unlink()
        self.git("checkout-index", "--force", "--all", "--index")
        self.assertEqual(b"a\r\nb\r\nc\r\n", (self.repo / "a.txt").read_bytes())
        self.assertEqual("", self.git("status", "--porcelain"))
        self.before()
        clean = self.after("progress")
        self.assertEqual([], self.comparison(clean, "local")["files"])
        self.write("a.txt", b"a\r\nnew line\r\nc\r\n")
        view = self.after()
        for result in (view, self.comparison(view, "local")):
            self.assertEqual(["a.txt"], [f["path"] for f in result["files"]])
            change = result["files"][0]
            self.assertEqual((1, 1), (change["added"], change["removed"]))
            self.assertEqual("new line", change["lines"][2]["text"])
        self.commit("Edit")
        committed = self.after()
        self.assertFalse(self.comparison(committed, "local")["files"])
        self.assertEqual(view["files"], committed["files"])

    def test_crlf_text_attribute_normalizes_clean_checkout_and_edit(self):
        self.write(".gitattributes", "*.txt text eol=crlf\n")
        self.commit("Text attributes")
        self.check_crlf_checkout()

    def check_plain_file_symlink_checkout(self):
        (self.repo.parent / "repo" / "link").symlink_to("a.txt")
        self.git("-C", "../repo", "add", "link")
        self.git("-C", "../repo", "commit", "-m", "New link")
        self.before()
        self.git("pull")
        self.assertFalse((self.repo / "link").is_symlink())
        self.assertEqual("a.txt", (self.repo / "link").read_text())
        self.assertEqual("", self.git("status", "--porcelain"))
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual([], self.comparison(clean, "local")["files"])

        self.write("link", "b.txt")
        edited = self.after()
        for view in (edited, self.comparison(edited, "local")):
            self.assertEqual(["link"], [f["path"] for f in view["files"]])
            link = view["files"][0]
            self.assertEqual(("modified", "120000", "120000"),
                             (link["kind"], link["oldMode"], link["newMode"]))
            self.assertEqual([], link["lines"])
        self.commit("Change link target")
        committed = self.after()
        self.assertEqual(edited["files"], committed["files"])
        self.assertEqual([], self.comparison(committed, "local")["files"])

    def test_plain_file_symlink_checkout_preserves_index_mode_and_tracks_edits(self):
        self.prepare_pull()
        self.git("config", "core.symlinks", "false")
        self.check_plain_file_symlink_checkout()

    def test_workload_symlink_preference_preserves_index_mode_and_tracks_edits(self):
        del self.env["GIT_CONFIG_GLOBAL"]
        self.write(Path(self.env["HOME"]) / ".gitconfig", "[core]\n symlinks = false\n")
        self.prepare_pull()
        self.check_plain_file_symlink_checkout()

    def test_clean_pull_and_later_edits_with_ident_and_working_tree_encoding(self):
        self.prepare_pull()
        self.write("../repo/.gitattributes", "*.txt ident\n*.ps1 working-tree-encoding=UTF-16LE\n")
        self.write("../repo/version.txt", "$Id$\noriginal\n")
        self.write("../repo/check.ps1", "original\n".encode("utf-16-le"))
        self.git("-C", "../repo", "add", "-A")
        self.git("-C", "../repo", "commit", "-m", "New checkout transformations")
        self.before()
        self.git("pull")
        self.assertEqual("", self.git("status", "--short"))
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual([], self.comparison(clean, "local")["files"])
        version = (self.repo / "version.txt").read_text()
        self.assertIn("$Id: ", version)
        self.write("version.txt", version.replace("original", "edited"))
        self.write("check.ps1", "edited\n".encode("utf-16-le"))
        edited = self.after()
        for view in (edited, self.comparison(edited, "local")):
            self.assertEqual(["check.ps1", "version.txt"], [f["path"] for f in view["files"]])
            for file in view["files"]:
                self.assertFalse(file["binary"])
                self.assertEqual((1, 1), (file["added"], file["removed"]))
                self.assertEqual("edited", file["lines"][-1]["text"])

    def test_unknown_encoding_is_omitted_with_a_warning(self):
        self.before()
        self.write(".gitattributes", "a.txt working-tree-encoding=unavailable\n")
        self.write("a.txt", "uninterpreted bytes\n")
        view = self.after()
        for item in (view, self.comparison(view, "local")):
            self.assertIn("working-tree encodings", str(item["warnings"]))
            self.assertNotIn("uninterpreted bytes", str(item))

    def test_core_autocrlf_normalizes_clean_checkout_and_edit(self):
        self.git("config", "core.autocrlf", "true")
        self.check_crlf_checkout()

    def test_workload_autocrlf_normalizes_clean_clone_pull_and_edit(self):
        del self.env["GIT_CONFIG_GLOBAL"]
        self.write(Path(self.env["HOME"]) / ".gitconfig", "[core]\n autocrlf = true\n")
        self.prepare_pull()
        self.before()
        self.git("pull", "--ff-only")
        self.assertEqual(b"incoming\r\n", (self.repo / "upstream.txt").read_bytes())
        self.assertEqual("", self.git("status", "--porcelain"))
        clean = self.after("progress")
        self.assertEqual([], clean["files"])
        self.assertEqual([], self.comparison(clean, "local")["files"])
        self.write("upstream.txt", b"edited\r\n")
        edited = self.after()
        for view in (edited, self.comparison(edited, "local")):
            self.assertEqual(["upstream.txt"], [f["path"] for f in view["files"]])
            self.assertEqual(["incoming", "edited"], [line["text"] for line in view["files"][0]["lines"]])

    def test_crlf_raw_and_auto_indexed_crlf_are_preserved(self):
        self.write("a.txt", b"a\r\nb\r\nc\r\n")
        self.commit("Raw CRLF")
        self.write(".gitattributes", "a.txt text=auto\nb.txt -text\n")
        self.commit("Attributes")
        self.git("config", "core.autocrlf", "true")
        self.before()
        self.assertFalse(self.comparison(self.after("progress"), "local")["files"])
        self.write("a.txt", b"a\r\nb2\r\nc\r\n")
        self.write("b.txt", b"before\r\n")
        files = self.after()["files"]
        self.assertEqual(["a.txt", "b.txt"], [f["path"] for f in files])
        self.assertEqual((1, 1), (files[0]["added"], files[0]["removed"]))
        self.assertEqual("before\r", files[1]["lines"][-1]["text"])

    def test_aborted_rebase_does_not_hide_a_successful_retry(self):
        self.write("a.txt", "incoming\n")
        self.write("upstream.txt", "already upstream\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        self.write("a.txt", "local\n")
        self.commit("Topic")
        self.git("rebase", "main", status=1)
        self.git("rebase", "--abort")
        self.git("rebase", "main", status=1)
        self.write("a.txt", "resolution\n")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertIn("resolution", str(view["files"]))
        self.assertNotIn("incomplete", str(view["warnings"]))

    def test_merge_and_rebase_exclude_imports_but_keep_mixed_resolutions(self):
        self.git("checkout", "-b", "topic")
        self.write("a.txt", "topic\n")
        base = self.commit("Topic")
        self.git("checkout", "main")
        self.write("a.txt", "theirs\n")
        for i in range(60):
            self.write(f"upstream/{i}.txt", "incoming\n")
        self.commit("Imported work")
        self.git("checkout", "topic")
        self.before()
        self.git("rebase", "main", status=1)
        unresolved = self.after("progress")
        self.assertEqual("conflict", unresolved["files"][0]["kind"])
        self.assertIn("unresolved", str(unresolved["warnings"]))
        self.assertIn("Rebase in progress", str(unresolved["warnings"]))
        self.write("a.txt", "resolution\n")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        rebased = self.after()
        self.assertEqual(base, rebased["base"])
        self.assertEqual(["a.txt"], [f["path"] for f in rebased["files"]])
        self.assertIn("Mixed", str(rebased["warnings"]))
        self.assertIn("resolution", str(rebased["files"]))

        self.git("checkout", "-b", "merge-topic", base)
        self.key = uuid.uuid4().hex
        self.before()
        self.git("merge", "main", status=1)
        self.write("a.txt", "another resolution\n")
        self.commit("Merge resolution")
        self.write("upstream/2.txt", "edit after import\n")
        merged = self.after()
        self.assertEqual(["a.txt", "upstream/2.txt"], [f["path"] for f in merged["files"]])
        self.assertEqual("incoming", merged["files"][1]["lines"][0]["text"])
        self.assertIn("Mixed", str(merged["warnings"]))

    def test_unfinished_merge_and_resolution_accepting_incoming_content(self):
        self.write("a.txt", "incoming\n")
        self.write("upstream.txt", "unrelated upstream work\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        self.write("a.txt", "topic work during this turn\n")
        self.commit("Topic")
        self.git("merge", "main", status=1)
        unresolved = self.after("progress")
        self.assertEqual(["a.txt"], [f["path"] for f in unresolved["files"]])
        self.assertEqual("conflict", unresolved["files"][0]["kind"])

        self.git("checkout", "--theirs", "a.txt")
        self.git("add", "a.txt")
        pending = self.after("progress")
        self.commit("Resolve by accepting the incoming change")
        for view in (pending, self.after()):
            self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
            self.assertIn("Mixed", str(view["warnings"]))
            self.assertEqual({"newLine": 1, "newUnique": True, "text": "incoming"}, view["files"][0]["lines"][-1])

    def test_clean_merge_does_not_attribute_independent_upstream_lines(self):
        self.write("a.txt", "upstream\nb\nc\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.write("a.txt", "a\nb\ntopic\n")
        self.commit("Existing topic edit")
        self.before()
        self.git("merge", "--no-commit", "main")
        self.assertEqual([], self.after("progress")["files"])
        self.commit("Clean merge")
        self.assertEqual([], self.after("progress")["files"])
        self.write("a.txt", "upstream\nb\nupdated topic\n")
        view = self.after()
        self.assertEqual(1, len(view["files"]))
        self.assertEqual((1, 1), (view["files"][0]["added"], view["files"][0]["removed"]))
        self.assertEqual({"oldLine": 1, "oldUnique": True, "newLine": 1, "newUnique": True, "text": "upstream"},
                         view["files"][0]["lines"][0])

    def test_clean_rebase_excludes_import_beside_new_topic_edit(self):
        self.write("a.txt", "upstream\nb\nc\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        self.write("a.txt", "a\nb\ntopic\n")
        self.commit("New topic edit")
        self.git("rebase", "main")
        view = self.after()
        self.assertEqual(1, len(view["files"]))
        self.assertEqual((1, 1), (view["files"][0]["added"], view["files"][0]["removed"]))
        self.assertEqual({"newLine": 3, "newUnique": True, "text": "topic"}, view["files"][0]["lines"][-1])

    def test_rebase_resolution_accepting_incoming_content_is_retained(self):
        self.write("a.txt", "incoming\n")
        self.write("upstream.txt", "unrelated upstream work\n")
        self.commit("Upstream")
        self.git("checkout", "-b", "topic", self.root)
        self.before()
        self.write("a.txt", "topic work during this turn\n")
        self.commit("Topic")
        self.git("rebase", "main", status=1)
        self.git("checkout", "--ours", "a.txt")
        self.git("add", "a.txt")
        self.git("rebase", "--continue")
        view = self.after()
        self.assertEqual(["a.txt"], [f["path"] for f in view["files"]])
        self.assertIn("Mixed", str(view["warnings"]))
        self.assertEqual({"newLine": 1, "newUnique": True, "text": "incoming"}, view["files"][0]["lines"][-1])

    def test_no_repository_or_missing_baseline_never_invents_turn_changes(self):
        self.digest = ""
        self.write("a.txt", "work\n")
        missing = self.after()
        self.assertIsNone(missing["base"])
        self.assertTrue(missing["warnings"])
        self.assertEqual([], missing["files"])
        self.assertEqual(1, len(self.comparison(missing, "local")["files"]))
        self.repo = self.repo.parent / "empty"
        self.repo.mkdir()
        unavailable = self.after()
        self.assertIsNone(unavailable["base"])
        self.assertIsNone(unavailable["head"])
        self.assertTrue(unavailable["warnings"])
        self.assertEqual([], unavailable["files"])

    def test_shallow_missing_parent_and_no_remote(self):
        self.write("a.txt", "second\n")
        self.commit("Second")
        self.git("clone", "--depth=1", self.repo.as_uri(), "../shallow")
        self.repo = self.repo.parent / "shallow"
        self.git("remote", "remove", "origin")
        self.before()
        self.write("a.txt", "third\n")
        view = self.after()
        self.assertEqual(1, len(view["files"]))
        for kind in ("branch", "commit"):
            comparison = self.comparison(view, kind)
            self.assertIsNone(comparison["base"])
            self.assertEqual([], comparison["files"])
            self.assertIn("shallow", str(comparison["warnings"]))

    def test_ignores_private_paths_and_never_executes_repository_filters(self):
        self.write(".gitattributes", "*.txt text eol=crlf filter=custom diff=custom\n")
        self.commit("Attributes")
        for side in ("filter.custom.clean", "diff.custom.textconv", "core.fsmonitor"):
            self.git("config", side, "touch ran")
        self.before()
        self.write("a.txt", "changed\r\n")
        for path in (".env", ".ssh/private", "key.pem", "private.ignored", ".env.local"):
            self.write(path, "never reveal\n")
        self.write(".env.example", "safe example\n")
        (self.repo / "link").symlink_to(self.repo / ".env")
        os.link(self.repo / ".env.local", self.repo / "untracked")
        view = self.after()
        self.assertFalse((self.repo / "ran").exists())
        self.assertNotIn("never reveal", str(view))
        self.assertIn("safe example", str(view))
        changed = next(f for f in view["files"] if f["path"] == "a.txt")
        self.assertEqual("changed", changed["lines"][-1]["text"])

    def test_invalid_baseline_cannot_substitute_workload_content(self):
        self.before()
        snapshot = self.repo.parent / ".cairn-review" / (self.key + ".snapshot")
        data = snapshot.read_bytes()
        snapshot.write_bytes(data + b" ")
        self.write("a.txt", "local\n")
        view = self.after()
        self.assertIsNone(view["base"])
        self.assertEqual([], view["files"])
        self.assertIn("unverifiable", str(view["warnings"]))
        self.assertEqual(1, len(self.comparison(view, "local")["files"]))
        snapshot.unlink()
        snapshot.symlink_to(self.repo / "a.txt")
        self.capture("before", status=1)
        self.assertIsNone(self.after()["base"])
        self.assertEqual("local\n", (self.repo / "a.txt").read_text())

    def test_opened_project_and_separate_worktree(self):
        self.git("worktree", "add", "-b", "other", "../other")
        self.repo = self.repo.parent / "other"
        self.write("b.txt", "after opening\n")
        self.commit("Work")
        self.digest = "opened"
        view = self.after()
        self.assertEqual(self.root, view["base"])
        self.assertEqual("b.txt", view["files"][0]["path"])
        self.before()
        self.write("a.txt", "another change\n")
        self.assertEqual("a.txt", self.after()["files"][0]["path"])

    def test_only_retire_previous_snapshot_for_a_new_turn(self):
        root = self.repo.parent / ".cairn-review"
        self.before()
        self.after()
        first = self.key
        snapshot = root / (first + ".snapshot")
        self.assertTrue(snapshot.exists())
        self.capture("before", first, status=1)
        self.assertTrue(snapshot.exists())

        self.key = str(uuid.uuid4())
        current = root / (self.key + ".snapshot")
        self.digest = self.capture("before", first)
        self.assertFalse(snapshot.exists())
        self.assertTrue(current.exists())
        self.assertEqual(self.root, self.after()["base"])

        outside = root.parent / (first + ".snapshot")
        outside.write_text("unrelated")
        self.key = uuid.uuid4().hex
        self.capture("before", "../" + first)
        self.assertTrue(current.exists())
        self.assertTrue(outside.exists())

    def test_large_checkout_retains_edits_beyond_the_old_listing_limits(self):
        # Build a real tree and index over 4 MiB without writing thousands
        # of distinct objects. Keep the fixture out of the measured patch.
        blob = self.git("rev-parse", "HEAD:a.txt")
        paths = [f"vendor/pkg{i // 100:04}/src/{'x' * 64}/{i:05}.rs" for i in range(30000)]
        subprocess.run(
            ["/usr/bin/git", "update-index", "--index-info"],
            cwd=self.repo, env=self.env, check=True,
            input="".join(f"100644 {blob}\t{path}\n" for path in paths).encode(),
        )
        self.git("checkout-index", "-a")
        self.git("commit", "-m", "Vendor dependencies")
        self.before()
        self.write("z.rs", "added after dependencies\n")
        self.write(paths[-1], "edited dependency\n")
        view = self.after()
        self.assertEqual([paths[-1], "z.rs"], [f["path"] for f in view["files"]])
        self.assertEqual(1, view["files"][1]["added"])

    def test_read_budget_prioritizes_source_and_still_reads_deferred_files(self):
        # Either asset can fit alone but would crowd out the source if
        # processed in alphabetical order.
        self.write("a.bin", b"x" * (512 * 1024 + 1))
        self.write("vendor/dep.txt", "x" * (512 * 1024))
        self.write("z.txt", "before\n" * 200)
        self.commit("Assets before code")
        self.script = SCRIPT.replace("MAX_READ = 256 * MIB", "MAX_READ = MAX_BLOB + 1024")
        self.before()
        self.write("z.txt", "after\n" * 200)
        view = self.after()
        self.assertEqual(["z.txt"], [f["path"] for f in view["files"]])
        self.assertTrue(view["warnings"])

        self.script = SCRIPT
        self.key = uuid.uuid4().hex
        self.before()
        self.write("a.bin", b"y" * (512 * 1024 + 1))
        self.assertEqual(["a.bin"], [f["path"] for f in self.after()["files"]])

    def test_edit_outside_the_read_budget_is_not_a_clean_comparison(self):
        self.write("vendor/dep.txt", "a" * 2048)
        self.commit("Dependency")
        self.script = SCRIPT.replace("MAX_READ = 256 * MIB", "MAX_READ = 1024")
        self.before()
        self.write("vendor/dep.txt", "b" * 2048)
        view = self.after()
        self.assertEqual([], view["files"])
        self.assertIn("Some sparse, unreadable or oversized paths were omitted.", view["warnings"])

    def test_inventory_limits_report_the_cause_without_a_partial_tree(self):
        self.digest = ""
        for smaller in (("MAX_PATHS = 65536", "MAX_PATHS = 1"),
                        ("MAX_LISTING = 12 * MIB", "MAX_LISTING = 32")):
            self.script = SCRIPT.replace(*smaller)
            view = self.after()
            self.assertIsNone(view["head"])
            self.assertEqual([], view["files"])
            self.assertIn("Too many paths", str(view["warnings"]))

    def test_file_list_cap_and_stale_state_cleanup(self):
        self.before()
        snapshot = self.repo.parent / ".cairn-review" / (self.key + ".snapshot")
        os.utime(snapshot, (0, 0))
        self.key = uuid.uuid4().hex
        self.before()
        self.assertFalse(snapshot.exists())
        for i in range(450):
            self.write(f"new/{i}.txt", f"line {i}")
        view = self.after()
        self.assertEqual(400, len(view["files"]))
        self.assertIn("truncated", str(view["warnings"]))
        self.assertTrue(all(f["added"] == 1 for f in view["files"]))
        self.assertTrue(all(f["newNoNewline"] for f in view["files"]))


if __name__ == "__main__":
    unittest.main()
