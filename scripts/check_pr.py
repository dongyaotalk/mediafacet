"""Verify a pull request against its earlier, claimed GitHub task."""

import argparse
import json
import re
import subprocess
import sys
import unittest
from datetime import datetime
from pathlib import Path


QUERY = """
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      state body author { login } createdAt baseRefName headRefName headRefOid
      changedFiles
      closingIssuesReferences(first: 2) {
        totalCount
        nodes { number repository { nameWithOwner } }
      }
    }
  }
}
"""


def section(body, heading):
    """Read one unique GitHub form field, preserving interior path whitespace."""
    parts = re.split(r"(?m)^### (.+?)[ \t]*$", body.replace("\r\n", "\n"))
    values = [v.strip("\n") for h, v in zip(parts[1::2], parts[2::2]) if h == heading]
    if len(values) != 1 or not values[0].strip() or values[0] == "_No response_":
        raise ValueError(f"missing or ambiguous {heading}")
    return values[0]


def allowed_paths(body):
    paths = section(body, "Allowed write files").splitlines()
    for path in paths:
        if (path != path.strip() or path.startswith(("- ", "+ ", "`"))
                or any(c in path for c in "*?[]\\")
                or any(part in ("", ".", "..") for part in path.split("/"))):
            raise ValueError("expected exact relative file paths, one per line")
    return set(paths)


def validate(repo, pr, issues, files, head):
    """Validate a snapshot. Never print or execute contributor-controlled content."""
    if pr["state"] != "OPEN" or pr["baseRefName"] != "main":
        raise ValueError("expected an open PR targeting main")
    if not re.fullmatch(r"[0-9a-f]{40}", head) or head != pr["headRefOid"]:
        raise ValueError("unexpected PR head")

    body = pr["body"].replace("\r\n", "\n")
    closing = re.findall(r"(?m)^Closes #([1-9][0-9]*)[ \t]*$", body)
    if len(closing) != 1 or body.partition("\n")[0].rstrip() != f"Closes #{closing[0]}":
        raise ValueError("start with exactly one standalone Closes #N line")
    number = int(closing[0])
    refs = pr["closingIssuesReferences"]
    if refs["totalCount"] != 1 or len(refs["nodes"]) != 1:
        raise ValueError("expected one native closing relationship")
    link = refs["nodes"][0]
    if link["number"] != number or link["repository"]["nameWithOwner"].lower() != repo.lower():
        raise ValueError("closing issue must match the first line and repository")

    slug = section(body, "Task ID")
    if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", slug):
        raise ValueError("invalid task ID")
    matches = []
    for item in issues:
        if "pull_request" in item or item["state"] != "open":
            continue
        if not any(label["name"] == "claimed" for label in item["labels"]):
            continue
        try:
            task_id = section(item["body"] or "", "Task ID")
        except ValueError:
            continue
        if task_id == slug:
            matches.append(item)
    if len(matches) != 1 or matches[0]["number"] != number:
        raise ValueError("expected exactly one matching open, claimed task")
    task = matches[0]
    if datetime.fromisoformat(task["created_at"]) >= datetime.fromisoformat(pr["createdAt"]):
        raise ValueError("the task must precede the pull request")
    if section(task["body"], "Owner").lower() != "@" + pr["author"]["login"].lower():
        raise ValueError("owner differs from PR author")
    if section(task["body"], "Branch") != pr["headRefName"]:
        raise ValueError("branch differs from task")

    changed = {f["filename"] for f in files}
    if not changed or len(changed) != len(files) or len(files) != pr["changedFiles"]:
        raise ValueError("incomplete or duplicate file list")
    changed.update(f["previous_filename"] for f in files if f["status"] == "renamed")
    if not changed <= allowed_paths(task["body"]):
        raise ValueError("undeclared path (include both paths of a rename)")
    return number


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def pages(endpoint):
    data = json.loads(gh("api", "--paginate", "--slurp", endpoint))
    return [item for page in data for item in page]


def check(repo, number, head):
    owner, name = repo.split("/")
    result = json.loads(gh("api", "graphql", "-f", f"query={QUERY}", "-f", f"owner={owner}",
                           "-f", f"name={name}", "-F", f"number={number}"))
    pr = result["data"]["repository"]["pullRequest"]
    endpoint = f"repos/{repo}/pulls/{number}"
    files = pages(f"{endpoint}/files?per_page=100")
    issues = pages(f"repos/{repo}/issues?state=open&labels=claimed&per_page=100")
    issue = validate(repo, pr, issues, files, head)
    if gh("api", endpoint, "--jq", ".head.sha").strip() != head:
        raise ValueError("PR head changed during validation")
    print(f"PR #{number} at {head} closes #{issue}. Checked {len(files)} files.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--fixtures", action="store_true", help="run offline contract tests")
    mode.add_argument("--pr", type=int, help="open PR number")
    parser.add_argument("--repo", help="owner/repository, defaults to the current repository")
    parser.add_argument("--head", help="full expected SHA, defaults to local HEAD")
    args = parser.parse_args()
    if args.fixtures:
        tests = Path(__file__).resolve().parents[1] / "tests"
        suite = unittest.defaultTestLoader.discover(str(tests), pattern="test_contract.py")
        return 0 if suite.countTestCases() and unittest.TextTestRunner().run(suite).wasSuccessful() else 1
    try:
        repo = args.repo or gh("repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner").strip()
        head = args.head or subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        check(repo, args.pr, head)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as err:
        print(f"PR check failed: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
