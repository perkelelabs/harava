# A group of two worktrees with no pull request. harava cannot remove
# feature-b, because its HEAD is detached: the member has no action and a
# hint. Thus the group row offers no removal.
.suggestions += [{
    "id": "7a6b5c4d3e2f1a0b",
    "name": "feature-*",
    "path": "/home/user/src/worktrees",
    "bytes": 900000000,
    "newest_change": "2026-10-20T09:00:00Z",
    "kind": "group",
    "class": "worktree",
    "reason": "no_pull_request",
    "reason_text": "the branch has no pull request",
    "age_days": 37,
    "group_decision": true,
    "action": null,
    "hint": null,
    "members": [
      {
        "id": "0a1b2c3d4e5f6071",
        "name": "feature-a",
        "path": "/home/user/src/worktrees/feature-a",
        "bytes": 500000000,
        "newest_change": "2026-10-20T09:00:00Z",
        "kind": "item",
        "class": "worktree",
        "reason": "no_pull_request",
        "reason_text": "the branch has no pull request",
        "age_days": 37,
        "group_decision": true,
        "action": {
          "type": "remove_worktree",
          "repository": "/home/user/src/myapp",
          "worktree": "/home/user/src/worktrees/feature-a",
          "branch": "feature-a",
          "head": "0123456789abcdef0123456789abcdef01234567"
        },
        "hint": null,
        "members": []
      },
      {
        "id": "1b2c3d4e5f607182",
        "name": "feature-b",
        "path": "/home/user/src/worktrees/feature-b",
        "bytes": 400000000,
        "newest_change": "2026-10-18T09:00:00Z",
        "kind": "item",
        "class": "worktree",
        "reason": "no_pull_request",
        "reason_text": "the branch has no pull request",
        "age_days": 39,
        "group_decision": true,
        "action": null,
        "hint": "git -C /home/user/src/myapp worktree remove /home/user/src/worktrees/feature-b",
        "members": []
      }
    ]
  }]
| .suggested_bytes += 900000000
| .suggested_count += 2
