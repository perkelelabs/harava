# Free space 12%, below the target of 15%. A new scan found one new
# suggestion, so the menu shows a message.
.free_bytes = 250000000000
| .state = "below_target_reclaimable"
| .reclaimable_bytes = 18228445184
| .last_scan = "2026-11-26T12:30:00Z"
| .suggestions += [{
    "id": "8c7b6a5f4e3d2c1b",
    "name": "example-model.gguf",
    "path": "/home/user/tmp/example-model.gguf",
    "bytes": 5000000000,
    "newest_change": "2026-11-12T12:00:00Z",
    "kind": "item",
    "class": "model_files",
    "reason": "model_files_outside_cache",
    "reason_text": "model files outside a download cache",
    "age_days": 14,
    "group_decision": true,
    "action": {"type": "remove_tree", "path": "/home/user/tmp/example-model.gguf", "root": "/home/user/tmp"},
    "hint": null,
    "members": []
  }]
| .suggested_bytes += 5000000000
| .suggested_count += 1
