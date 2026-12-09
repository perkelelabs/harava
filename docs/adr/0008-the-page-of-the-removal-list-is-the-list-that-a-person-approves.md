# The page of the removal list is the list that a person approves

Status: accepted. Changes ADR-0007 for the removal button of the menu and the question.

A person must keep or change one item before a removal, and only the page "Removal list" of the window has the buttons of a row. A question from the menu with only sums lets a person remove 44 GB and see no item. Thus the menu has no removal button, the page shows the items and the selection, and the red button of the page asks a question with the sums of the selection.

## Decision

- The menu has no removal button. Its card of the removal list opens the page.
- The start argument `remove` of the window shows the page and opens no question.
- The red button of the page is the only removal of the full list. Its question shows the sums of the selection, not the items.

## Consequences

- From the menu, a removal needs one more click: the card, then the red button of the page.
- The question has no items. The page is the place to examine them.
