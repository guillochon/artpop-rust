"""Keep one GitHub issue per failing macOS CI branch or release tag."""
import json
import os
import re
import subprocess
from urllib.parse import quote


def api(path, method="GET", **fields):
    cmd = ["gh", "api", "--method", method, f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"]
    if fields:
        cmd += ["--input", "-"]
    return json.loads(subprocess.check_output(cmd, input=json.dumps(fields) if fields else None, text=True))


def latest_issue(marker):
    # Only manage our own bot-authored issues. Ignore matching titles and PRs.
    page = 1
    while True:
        issues = api(f"issues?state=all&creator=github-actions%5Bbot%5D&per_page=100&page={page}")
        for issue in issues:
            if ("pull_request" not in issue and issue["user"]["login"] == "github-actions[bot]"
                    and (issue["body"] or "").startswith(marker)):
                return issue
        if len(issues) < 100:
            return None
        page += 1


def report(scope, revision, run_id, run_number, attempt, owner):
    jobs = api(f"actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100")["jobs"]
    job = next((j for j in jobs if any(label.startswith("macos-") for label in (j.get("labels") or []))), None)
    if not job or not job.get("runner_id") or job["conclusion"] not in ("failure", "timed_out", "success"):
        print("No completed macOS test or build to report.")
        return

    marker = f"<!-- artpop-macos {quote(scope, safe='')} "
    issue = latest_issue(marker)
    if issue:
        order = re.match(r"(\d+)\.(\d+) -->", issue["body"][len(marker):])
        if not order or (run_number, attempt) <= tuple(map(int, order.groups())):
            print("Ignoring an older or duplicate result.")
            return

    success = job["conclusion"] == "success"
    opened = issue and issue["state"] == "open"
    if success and not opened:
        print("No open issue for this macOS check.")
        return

    # Keep the previous results and any maintainer notes below the latest run.
    result = {"failure": "Failed", "timed_out": "Timed out", "success": "Passed"}[job["conclusion"]]
    repo = os.environ["GITHUB_REPOSITORY"]
    commit = f"[{revision[:12]}]({os.environ['GITHUB_SERVER_URL']}/{repo}/commit/{revision})"
    body = (f"{marker}{run_number}.{attempt} -->\n"
            f"**{result}** on {commit} · [macOS job logs]({job['html_url']})")
    failed_step = next((s for s in (job.get("steps") or []) if s["conclusion"] == "failure"), None)
    if failed_step and not success:
        body += f" · Step {failed_step['number']} `{failed_step['name']}`"
    if opened:
        history = issue["body"].partition("\n")[2]
        fields = {"body": f"{body}\n\n{history}"}
        if success:
            fields.update(state="closed", state_reason="completed")
        updated = api(f"issues/{issue['number']}", "PATCH", **fields)
    else:
        updated = api("issues", "POST", title=f"macOS {scope} failed", body=body,
                      assignees=[owner] if owner else [])
    print(updated["html_url"])


if __name__ == "__main__":
    env = os.environ
    report(env["SCOPE"], env["REVISION"], env["GITHUB_RUN_ID"], int(env["GITHUB_RUN_NUMBER"]),
           int(env["GITHUB_RUN_ATTEMPT"]), env["OWNER"])
