# A manual removal removes only the list that a person saw

Status: accepted. Extends ADR-0003 and ADR-0006. ADR 0008 changes the second item of the decision: the menu has no removal button, and the page shows the contents of the list.

The button "Clean now" of the menu made a new list and removed it with no question, so it could remove items that the person did not see. A removal is final. Thus a person removes only a list that harava showed before, and only `harava clean` in the mode `apply`, which the timer runs, makes its own list and removes it with no question.

## Decision

- A scan of the menu runs `harava clean --dry-run` in the two modes. It makes the removal list and removes nothing.
- The removal button of the menu removes nothing. It opens the question in the window, which shows the contents of the list. The person can remove a part of the list.
- The removal runs `harava approve` with the plan ID of the list in the question. When the list changed after that, harava refuses it and removes nothing.
- No button of the menu or the window runs `harava clean` without `--dry-run`, in any mode. The mode changes only what `harava clean` does when the timer or a person in a terminal runs it.

## Considered Options

- "Clean now" with a question, but with a new list: the list can change between the question and the removal, so the question does not tell what is removed.

## Consequences

- The items that `harava approve` skipped or could not remove stay in the list until the next scan, also an item that is gone. Thus an approval never takes an item out of the list that it did not remove.
- An `approve` that stops on `SIGTERM` or `SIGINT` saves the remaining pending plan without the items that finished. Only a `SIGKILL` or a crash writes no new list: then the items that it already removed stay in the list until the next scan, each later approval skips them, and the number on the button of the menu is too high until "Scan again".
- In the mode `apply`, each run of the timer clears the list, but not during a pause. harava refuses the approval of a question that was open at that time.
- The extra scan when free space goes below the target (ADR 0003) does not refresh the list, because it would replace a list that a person examines. Until "Scan again", the sum of RECLAIMABLE and of the status card can be different from the sum of the list.
