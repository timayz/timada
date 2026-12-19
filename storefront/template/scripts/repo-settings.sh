#!/usr/bin/env bash
# Sets the GitHub repository of this shop the way timada's own is: GitHub
# copies the files of a template and none of its settings, so a repository
# made with "Use this template" starts with GitHub's defaults.
#
#   scripts/repo-settings.sh [<owner>/<name>]
#
# Without a name, the repository of this checkout. It needs `gh`, signed in
# as someone who administers the repository. Run it once; running it again
# writes the same settings over themselves.
#
# What it sets:
#   - pull requests are merged by squash only, the commit taking the pull
#     request's title, and the branch is deleted once merged;
#   - a ruleset named "Default" on the default branch: no deletion, no
#     force-push, changes through a pull request only (no approval asked,
#     review threads resolved). Repository admins may bypass it.
#
# GitHub keeps rulesets from private repositories on its free plan: the
# script then says so and leaves the merge settings in place.
set -euo pipefail

repository="${1:-}"
if [ -z "$repository" ]; then
  repository="$(gh repo view --json nameWithOwner --jq .nameWithOwner)"
fi

gh api --silent -X PATCH "repos/$repository" \
  -F allow_squash_merge=true \
  -F allow_merge_commit=false \
  -F allow_rebase_merge=false \
  -F delete_branch_on_merge=true \
  -f squash_merge_commit_title=PR_TITLE \
  -f squash_merge_commit_message=COMMIT_MESSAGES
echo "$repository: squash merges only, branches deleted once merged" >&2

# The ruleset already there under that name, to write over it rather than
# beside it.
if ! found="$(gh api "repos/$repository/rulesets" \
  --jq '.[] | select(.name == "Default") | .id' 2>&1)"; then
  case "$found" in
    *"Upgrade to"*)
      echo "$repository: no ruleset written. GitHub keeps them from private" >&2
      echo "repositories on the free plan: nothing stops a push or a force-push" >&2
      echo "to the default branch. Run this again once the plan or the" >&2
      echo "repository's visibility has changed." >&2
      exit 0
      ;;
  esac
  echo "$found" >&2
  exit 1
fi

if [ -n "$found" ]; then
  method=PUT
  path="repos/$repository/rulesets/$found"
else
  method=POST
  path="repos/$repository/rulesets"
fi
gh api --silent -X "$method" "$path" --input - <<'JSON'
{
  "name": "Default",
  "target": "branch",
  "enforcement": "active",
  "conditions": {
    "ref_name": { "include": ["~DEFAULT_BRANCH"], "exclude": [] }
  },
  "bypass_actors": [
    { "actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "always" }
  ],
  "rules": [
    { "type": "deletion" },
    { "type": "non_fast_forward" },
    {
      "type": "pull_request",
      "parameters": {
        "allowed_merge_methods": ["squash"],
        "dismiss_stale_reviews_on_push": true,
        "require_code_owner_review": false,
        "require_last_push_approval": false,
        "required_approving_review_count": 0,
        "required_review_thread_resolution": true
      }
    }
  ]
}
JSON
echo "$repository: ruleset \"Default\" on the default branch" >&2
