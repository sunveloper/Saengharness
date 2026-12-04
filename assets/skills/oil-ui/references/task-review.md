# Read-only review

Parent entry: [Skill entry](../SKILL.md). When the user only wants a review, this flow delivers only evidence, diagnosis and recommendations; it changes no product files, generates no new direction and does not enter the post-build fix loop.

1. State the review target, user goal, devices and known constraints; read only the relevant pages, screenshots and material, not the whole project. When comparing existing options, keep their current content and scope; do not first complete them into your own design.
2. Get real evidence when you can run or view images; when you cannot, state the limit plainly and never write guesses as actual visual or interaction conclusions. Choose the review mode suited to the existing interface or candidates per [Visual review dispatch protocol](visual-review.md); the reviewer reads the review standard, the main agent only hands over material.
3. With an isolated executor that can view images, dispatch a reviewer with no build history; otherwise the main agent self-checks and states "not independently reviewed" in the result. When the main flow must be verified, get task walkthrough evidence per [Lightweight UX walkthrough dispatch](ux-review.md); a pure visual review adds no walkthrough.
4. Sort the report by impact, stating location, observation, basis and recommendation; when comparing options, state fit and cost for each, then give a choice recommendation. Stop after delivering the report: no fixes, no implementing recommendations, no expanding the task scope on the side.
