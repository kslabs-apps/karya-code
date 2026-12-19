---
type: Specification
title: Files view
description: The project's files in the sidebar, the preview of one file, the line that says where git stands, and what is read when.
tags: [window, files, git, performance]
---

# Files view

Code: `crates/ks-code-core/src/files.rs` reads, `src/files_view.rs` shows. It is for looking: nothing here changes a file.

- **Chats | Files** is above the list in the sidebar when the open thread's project is a folder. Cmd+Shift+E (Ctrl+Shift+E on Windows) does the same. The app always starts with Chats. What is typed in the search is looked for in threads, so it shows those.
- **One level at a time.** A folder is read when it is opened. Folders come first, then files, each by name. At most 1,000 entries of one folder are drawn, and the rest is counted.
- **Left out:** `.git`, `target`, `node_modules`, `__pycache__`, `.gradle`, `.venv`, `.idea`, the files that Finder and Explorer write, and what git ignores.
- **Only the project.** A path is made whole before it is read and has to be inside the project's folder then (`lookup::inside`, as for the models' reading tools). A link that leads out is not in the list.
- **The preview** takes the place of the conversation; the composer stays. It reads at most 256 KB and says when the file goes on. A file with a zero byte, or that is no UTF-8, is "Binary file". Lines are only drawn when they are seen, and cut after 2,000 bytes. **Add path** writes the path in the project where the cursor is in the question, in backticks when there is a space in it. **Close** or Esc goes back.
- **Where git stands:** "main · 3 changed", or the beginning of the commit without a branch, or "Not in Git". Only the person's own `git` is asked (`git status`), never the host and never `gh`: it is the same with Bitbucket, GitHub, GitLab and a server of one's own. Every changed, new or deleted file of the project's folder counts once.

## When something is read

When Files is opened, when its thread or project changes, when an answer in the open thread ends, and with the button beside git's line. Nothing is read at the start, nothing watches the disk and no timer runs. All of it happens away from the window's thread; until the answer comes, what was there stays, and an answer that comes after a newer question is dropped.
