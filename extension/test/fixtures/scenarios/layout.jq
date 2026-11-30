# Rows with different names, hints and buttons: the base suggestions, a
# container image with a long reason, and a kind cluster with a hint and no
# action.
.suggestions += [
  .suggestions[0] + {
    "id": "c0c0c0c0c0c0c0c0",
    "name": "localhost/example-image-with-a-long-name:latest",
    "reason_text": "image exists only locally"
  },
  .suggestions[0] + {
    "id": "d0d0d0d0d0d0d0d0",
    "name": "kind cluster example",
    "reason_text": "volume of a kind node",
    "age_days": null,
    "action": null,
    "hint": "kind delete cluster --name example"
  }
]
