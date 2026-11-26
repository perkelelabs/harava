# Long lists: a group of 120 members first, then the base suggestions, then
# 30 items. The menu and the dialogs show a fixed number of rows and
# "and N more".
def item($id; $name):
  {
    "id": ("0000000000000000" + $id | .[-16:]),
    "name": $name,
    "path": "/home/user/tmp/runs/\($name)",
    "bytes": 1000000,
    "newest_change": "2026-11-01T09:00:00Z",
    "kind": "item",
    "class": "unknown",
    "reason": "small_unknown",
    "reason_text": "small item with no known class",
    "age_days": 25,
    "group_decision": true,
    "action": {"type": "remove_tree", "path": "/home/user/tmp/runs/\($name)", "root": "/home/user/tmp"},
    "hint": null,
    "members": []
  };

[range(120) | item("a\(.)"; "run-\(.)")] as $members
| [range(30) | item("b\(.)"; "scratch-\(.)")] as $items
| .suggestions = [{
    "id": "abababababababab",
    "name": "run-*",
    "path": "/home/user/tmp/runs",
    "bytes": 120000000,
    "newest_change": "2026-11-01T09:00:00Z",
    "kind": "group",
    "class": "unknown",
    "reason": "small_unknown",
    "reason_text": "small item with no known class",
    "age_days": 25,
    "group_decision": true,
    "action": null,
    "hint": null,
    "members": $members
  }] + .suggestions + $items
| .suggested_bytes += 150000000
| .suggested_count += 150
