"""Exercise the macOS issue lifecycle without posting to GitHub."""
from contextlib import redirect_stdout
import io
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import macos_issue


class MacOSIssueTests(unittest.TestCase):
    def setUp(self):
        self.issues = []
        self.writes = []
        self.job = dict(labels=["macos-15"], runner_id=42, conclusion="failure",
                        html_url="https://github.com/example/project/actions/runs/55/job/123",
                        steps=[dict(number=3, name="Workspace tests", conclusion="failure")])
        env = patch.dict(os.environ, GITHUB_REPOSITORY="example/project", GITHUB_SERVER_URL="https://github.com")
        env.start()
        self.addCleanup(env.stop)
        api = patch.object(macos_issue, "api", side_effect=self.request)
        api.start()
        self.addCleanup(api.stop)

    def request(self, path, method="GET", **fields):
        if path.startswith("actions/"):
            self.assertRegex(path, r"^actions/runs/55/attempts/\d+/jobs\?")
            return {"jobs": [dict(labels=["ubuntu-latest"], runner_id=1, conclusion="failure"), self.job]}
        if method == "GET":
            start = (int(path.rsplit("=", 1)[1]) - 1) * 100
            return self.issues[start:start+100]
        self.writes.append((method, path))
        if method == "POST":
            self.assertEqual(path, "issues")
            self.issues.insert(0, dict(number=len(self.issues)+1, user={"login": "github-actions[bot]"},
                                       html_url="https://github.com/example/project/issues/1", state="open", **fields))
            return self.issues[0]
        self.assertEqual(method, "PATCH")
        issue = next(i for i in self.issues if path == f"issues/{i['number']}")
        issue.update(fields)
        return issue

    def report(self, result="failure", scope="CI on main", run=1, attempt=1):
        self.job["conclusion"] = result
        with redirect_stdout(io.StringIO()):
            macos_issue.report(scope, "a" * 40, "55", run, attempt, "example")

    def test_failure_repeat_recovery_and_regression(self):
        self.report()
        issue = self.issues[0]
        self.assertEqual(issue["assignees"], ["example"])
        self.assertIn("/commit/" + "a"*40, issue["body"])
        self.assertIn(self.job["html_url"], issue["body"])
        self.assertIn("Workspace tests", issue["body"])
        self.report()
        self.report("timed_out", attempt=2)
        self.assertEqual(self.writes, [("POST", "issues"), ("PATCH", "issues/1")])
        self.assertIn("Timed out", issue["body"])
        self.report("success", run=2)
        self.assertEqual((issue["state"], issue["state_reason"]), ("closed", "completed"))
        self.assertIn("Passed", issue["body"])
        self.report(run=1, attempt=3)
        self.assertEqual(len(self.writes), 3)
        self.report(run=3)
        self.assertEqual(len(self.issues), 2)

    def test_no_runner_cancellation_and_healthy_check_are_silent(self):
        self.report("success")
        self.report("cancelled")
        self.report("skipped")
        self.job["runner_id"] = 0
        self.report()
        self.job["runner_id"] = None
        self.report()
        self.assertFalse(self.writes)

    def test_branch_and_tag_recover_independently(self):
        for scope in ["CI on main", "CI on feature/x", "packaging for v1", "packaging for v2"]:
            self.report(scope=scope)
        self.report("success", scope="packaging for v1", run=2)
        self.report("cancelled", run=2)
        self.assertEqual([i["state"] for i in self.issues], ["open", "closed", "open", "open"])

    def test_never_edit_an_unrelated_issue_or_pull_request(self):
        self.report()
        issue = self.issues[0]
        self.issues[:0] = [dict(issue, user={"login": "other"}, number=2)] * 100
        self.issues.insert(0, dict(issue, pull_request={}, number=3))
        self.report("success", run=2)
        self.assertEqual(self.writes[-1], ("PATCH", "issues/1"))
