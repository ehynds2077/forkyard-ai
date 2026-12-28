const preview = document.querySelector(".preview");
const screenImage = document.querySelector("#screen");
const heading = document.querySelector(".caption h2");
const description = document.querySelector(".caption p");
const links = [...document.querySelectorAll(".views a")];

const views = [
  [heading.textContent, description.textContent, screenImage.alt],
  [
    "Run two approaches side by side.",
    "Give Codex and Claude Code the same brief in separate worktrees. Add an approval step so you can compare the results before the next agent starts.",
    "Parallel workflow with two agents implementing keyboard search",
  ],
  [
    "Answer from one place.",
    "An agent that needs a decision moves to the top of the dashboard. Choose a suggested reply or write your own while the other agents keep working.",
    "Questions tab with a choice of three replies about keyboard shortcuts",
  ],
  [
    "Review the diff before you merge.",
    "Compare the agent’s branch with main, or inspect uncommitted edits. Switch between split and unified diffs and mark files as you go.",
    "File list and highlighted line changes for a new sidebar filter",
  ],
  [
    "Land one change at a time.",
    "The merge queue tests each change against the latest branch before pushing. Conflicts and failed checks go back to the agent that wrote the code.",
    "The project merge queue showing three shipped changes",
  ],
];

function showView(index) {
  const link = links[index];
  for (const item of links) item.removeAttribute("aria-current");
  link.setAttribute("aria-current", "true");
  [heading.textContent, description.textContent, screenImage.alt] = views[index];
  preview.href = screenImage.src = link.href;
}

links.forEach((link, index) => {
  link.addEventListener("click", (event) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    showView(index);
  });
  link.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") return;
    event.preventDefault();
    const step = event.key === "ArrowRight" ? 1 : -1;
    const next = (index + step + links.length) % links.length;
    links[next].focus();
    showView(next);
  });
});
