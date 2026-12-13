# Duke

Duke is the local Hypertrial interface. It runs on this Mac and reads everything from the Hypertrial core, which owns every audit, runner and record.

- **Home.** What needs you, with Dismiss and Restore; what is running; and the latest finished audits.
- **Reports.** Every published audit across projects, filtered by project or revision, with Open Report, Open HTML and Reveal File.
- **Projects.** Add a local Git repository. Each project lists its audits, numbered from 1 within the project.
- **Start Audit.** Choose a revision, a scope (the whole repository or the paths you check), a model and a budget. A new revision of a repository can start from the last approved specification of an earlier audit.
- **Specification.** Review the drafted claims and coverage, edit them, resolve held items, and approve the specification.
- **Report.** Review the draft report, replay each bug's reproduction, and mark the review complete.
- **Audit chat.** Ask questions about an audit. Proposed changes apply only when you choose Apply Changes.
- **Delete.** Delete an audit that is neither running nor published.
- **Automatic setup.** Starting an audit starts the Docker runner and builds the proof images as needed. A failed step is listed on Home until it succeeds.
- **Settings.** Start and stop the Docker runner, build the Z3 and Lean proof-tool images, and set the Claude API key.

Run `make dev` from the repository root (or `make open` here) to start it and open it in your browser; `make stop` stops it. `make check` runs typecheck and unit tests, and `make verify` runs the browser tests.
