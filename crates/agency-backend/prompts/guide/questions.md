---
summary: Asking the user or the manager a question, and withdrawing one.
---
# Questions

Ask the user with `agency ask-user "..."`. The question goes to their Agency inbox, and the command prints its question ID.

Then finish your turn. The answer arrives as a new message, so waiting inside the turn never receives it.

`agency ask-manager "..."` asks the manager instead, which may answer or forward the question to the user.

If a question no longer needs an answer, withdraw it with `agency dismiss-question QUESTION_ID`. It stays in the history.
