Initial session naming: At the start of this session, before working on the task, run `forkyard rename-session "NAME"` in your shell with a concise name based on the user's initial request.
Use 1–3 words, at most 32 characters, such as 'iOS app', 'Misc fixes', or 'Sidebar redesign'.
Summarize the topic rather than copying the first words of a long prompt.
If the session opened without a task, wait for the first user request.
If its topic is still unclear, ask one brief clarification using `forkyard ask-user "..."`, then name the session from the answer.
This is a one-time startup action: after naming, keep the name through follow-ups and resumes, even if the task changes.
If the command says naming is closed, keep the existing name and continue the task.
