# Duke

Duke is the local Hypertrial interface. It runs on this Mac and reads everything from the Hypertrial core, which owns every audit, runner and record.

- **Projects.** Add a local Git repository. Each project lists its audits.
- **Start Audit.** Choose a revision, a scope (the whole repository or the paths you check), a model and a budget. A new revision of a repository can start from the last approved specification of an earlier audit.
- **Specification.** Review the drafted claims and coverage, edit them, resolve held items, and approve the specification.
- **Report.** Review the draft report, replay each bug's reproduction, and mark the review complete.
- **Audit chat.** Ask questions about an audit. Proposed changes apply only when you choose Apply Changes.
- **Needs You.** The inbox lists every decision or setup step that waits for you.
- **Settings.** Start and stop the Docker runner, build the Z3 and Lean proof-tool images, and set the Claude API key.

Run `make duke` from the repository root (or `make open` here) to start it and open it in your browser; `make duke-stop` stops it. `make check` runs typecheck and unit tests, and `make verify` runs the browser tests.
