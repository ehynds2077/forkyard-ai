---
summary: Asking the user or the manager a question, and withdrawing one.
---
# Questions

Ask the user with `forkyard ask-user "..."`. The question goes to their Forkyard inbox, and the command prints its question ID.

Then finish your turn. The answer arrives as a new message, so waiting inside the turn never receives it.

`forkyard ask-manager "..."` asks the manager instead, which may answer or forward the question to the user.

If a question no longer needs an answer, withdraw it with `forkyard dismiss-question QUESTION_ID`. It stays in the history.
