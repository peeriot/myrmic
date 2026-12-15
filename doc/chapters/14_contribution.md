# Contributing
## Welcome
Welcome to the Myrmic contribution guide. This page focuses on improving the documentation and keeping it accurate and usable.

## Why Contribute?
Documentation evolves with the product. Contributing to docs is a great entry point for beginners and a way for experienced contributors to clarify complex topics for the community.

By improving the docs, you help new users succeed faster and help existing users avoid confusion. Whether you fix a typo, fill a missing topic, or tighten an explanation, your contribution matters.

## GitHub Workflow
If you're new to GitHub, read the [GitHub Open Source Guide](https://opensource.guide/how-to-contribute/) to learn how to fork a repository, create a branch, and submit a pull request.

## Where to Contribute
Docs and code both live in the [official repository](https://github.com/peeriot/myrmic), with the docs under `doc/chapters/`. If you notice a gap, an unclear step, or a missing topic, you are welcome to open an issue or a pull request.

The [contribution guide](https://github.com/peeriot/myrmic/blob/master/CONTRIBUTING.md) is a good place to start. It covers the development setup, the checks CI runs, and the pull request process.

## Review Process
Once you submit your contribution, the Myrmic maintainers will review the changes, provide feedback, and merge the pull request when it is ready.

If you have questions or need help, leave a comment on your PR.

## Keeping the Docs in Step with the Code
A pull request that changes what a user can see or do also updates the pages that describe it, including removing what no longer exists.

Each reference page lists the source files it documents in a `covers:` block at the top of the file. When your pull request changes one of those files, the **Docs** check fails until every page that covers it changes too. If a page needs no change, say why in the pull request description, one line per page:

```text
Docs: no change doc/chapters/10_reference/02_myrmic-cli/04_runtimes/01_start.md (only help text changed)
```

If the whole change has no user-visible effect, one line covers it:

```text
Docs: none (internal refactor of the retry helper, no behavior change)
```

Before you submit, run `doc/tools/docs-check` on your branch. With Claude Code, ask it to use the `docs-in-step` skill: it finds the affected pages, drafts the changes, and has them proofread.

When you mark a pull request ready for review and docs are missing, a docs agent comments once with proposed changes as a patch. Apply what you agree with; comment `/docs` to run it again. A reviewer still checks every doc change.

## Style Guide
This section summarizes the writing guidelines used across the Myrmic docs for contributors who are new to technical writing.

- Clarity over completeness and one clear way instead of many options.
- Write in direct, simple language, active voice, and present tense.
- Address the reader as "you" and avoid hype or marketing language.
- Use canonical terms consistently and avoid new synonyms.
- Use headings and short paragraphs; prefer lists for steps.
- Avoid nested lists; use separate headings instead.
- Use `TBD` when something is unknown rather than guessing.
- Any runnable steps require a technical review.

## Voice
Use a consistent voice across the docs.

- Write clear, concise sentences and avoid tangents.
- Prefer simple words over complex ones.
- Use active voice and present tense.
- Be explicit when a subject is unclear; repeat it instead of using vague "this".
- Use second person (you/your) and gender-neutral language.
- Avoid hype or marketing language.

## Getting Help
- Ask in [Discord](https://discord.gg/zExh79pWgj) or open a [GitHub Discussion](https://github.com/peeriot/myrmic/discussions).
- If you are unsure where to start, ask for a good first issue.

## Licensing of contributions

Before your first pull request can be merged, you - or your employer, if you contribute on its behalf - accept the Contributor License Agreement electronically through the CLA bot on GitHub. It keeps ownership with you and enables Myrmic's dual-licensing model. The [Licensing](15_licensing.md) chapter explains the model; [Contributing and the CLA](15_licensing/02_contributing-and-the-cla.md) explains the agreement in plain language.
