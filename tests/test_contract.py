"""Offline tests. All GitHub responses are synthetic."""

import json
import sys
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import check_pr


REPO = "owner/example"
HEAD = "a" * 40
BODY = """### Task ID

fix-layout

### Owner

@writer

### Branch

fix/layout

### Allowed write files

docs/before.md
docs/after.md
src/lib.rs
"""


class ContractTests(unittest.TestCase):
    def setUp(self):
        self.task = dict(number=42, state="open", labels=[{"name": "claimed"}],
                         body=BODY, created_at="2026-01-01T00:00:00Z")
        self.tasks = [self.task]
        self.link = dict(number=42, repository={"nameWithOwner": REPO})
        self.pr = dict(
            state="OPEN", baseRefName="main", headRefName="fix/layout",
            headRefOid=HEAD, author={"login": "writer"}, changedFiles=2,
            createdAt="2026-01-01T00:00:01Z",
            body="Closes #42\n\n### Task ID\n\nfix-layout\n\n### Changes\n\nDetails",
            closingIssuesReferences=dict(totalCount=1, nodes=[self.link]),
        )
        self.files = [
            dict(filename="docs/after.md", previous_filename="docs/before.md", status="renamed"),
            dict(filename="src/lib.rs", status="modified"),
        ]

    def validate(self):
        return check_pr.validate(REPO, self.pr, self.tasks, self.files, HEAD)

    def test_valid_rename_and_crlf(self):
        self.task["body"] = BODY.replace("\n", "\r\n")
        self.assertEqual(self.validate(), 42)

    def test_wrong_author_branch_base_state_head_or_count(self):
        for key, wrong in dict(author={"login": "other"}, headRefName="wrong",
                               baseRefName="other", state="CLOSED", headRefOid="b" * 40,
                               changedFiles=3).items():
            with self.subTest(key=key), patch.dict(self.pr, {key: wrong}), self.assertRaises(ValueError):
                self.validate()

    def test_missing_or_late_claim(self):
        for changes in [dict(state="closed"), dict(labels=[]), dict(labels=[{"name": "other"}]),
                        dict(created_at=self.pr["createdAt"]), dict(created_at="2027-02-01T00:00:00Z")]:
            with self.subTest(changes=changes), patch.dict(self.task, changes), self.assertRaises(ValueError):
                self.validate()

    def test_duplicate_task_slug(self):
        self.tasks.append(dict(self.task, number=43))
        with self.assertRaises(ValueError):
            self.validate()

    def test_unrelated_task_cannot_substitute_for_link(self):
        self.task["number"] = 43
        with self.assertRaises(ValueError):
            self.validate()

    def test_native_link_must_be_unique_and_local(self):
        refs = self.pr["closingIssuesReferences"]
        for changes in [dict(totalCount=0, nodes=[]), dict(totalCount=2),
                        dict(nodes=[dict(self.link, repository={"nameWithOwner": "other/repo"})])]:
            with patch.dict(refs, changes), self.assertRaises(ValueError):
                self.validate()

    def test_closing_line_and_task_id(self):
        for body in ["See #42", "Closes #43", "Closes #42 and #43", "Text\nCloses #42",
                     "Closes #42\nCloses #42", "```\nCloses #42\n```"]:
            with patch.dict(self.pr, body=self.pr["body"].replace("Closes #42", body)):
                with self.assertRaises(ValueError):
                    self.validate()
        self.pr["body"] += "\n### Task ID\nfix-layout"
        with self.assertRaises(ValueError):
            self.validate()

    def test_malformed_or_incomplete_task(self):
        for bad in [BODY.replace("fix-layout", "other"), BODY.replace("docs/before.md\n", ""),
                    BODY.replace("src/lib.rs", "src/*"), BODY + "../src/lib.rs",
                    BODY + "/absolute", BODY + "src//lib.rs", BODY + "### Owner\n@writer"]:
            with patch.dict(self.task, body=bad), self.assertRaises(ValueError):
                self.validate()

    def test_unlisted_file_and_duplicate_page(self):
        for filename in ["new.txt", "docs/after.md"]:
            with patch.dict(self.files[1], filename=filename), self.assertRaises(ValueError):
                self.validate()

    @patch("check_pr.gh")
    def test_paginated_requests_and_racing_push(self, gh):
        for final_head in [HEAD, "b" * 40]:
            gh.side_effect = [
                json.dumps({"data": {"repository": {"pullRequest": self.pr}}}),
                json.dumps([[self.files[0]], [self.files[1]]]),
                json.dumps([[], self.tasks]), final_head,
            ]
            if final_head == HEAD:
                with patch("builtins.print"):
                    check_pr.check(REPO, 8, HEAD)
                self.assertIn("--paginate", gh.call_args_list[1].args)
            else:
                with self.assertRaisesRegex(ValueError, "changed during"):
                    check_pr.check(REPO, 8, HEAD)


class WorkspaceTests(unittest.TestCase):
    def test_workspace_metadata(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        defaults = workspace["package"]
        self.assertIs(defaults["publish"], False)
        self.assertEqual(defaults["license"], "MIT OR Apache-2.0")
        toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]
        self.assertRegex(toolchain["channel"], r"^\d+\.\d+\.\d+$")
        self.assertLessEqual(tuple(map(int, defaults["rust-version"].split("."))),
                             tuple(map(int, toolchain["channel"].split("."))))
        for member in workspace["members"]:
            package = tomllib.loads((ROOT / member / "Cargo.toml").read_text())["package"]
            for key in ("version", "publish", "edition", "rust-version", "license"):
                self.assertEqual(package[key], {"workspace": True}, f"{member}: {key}")
