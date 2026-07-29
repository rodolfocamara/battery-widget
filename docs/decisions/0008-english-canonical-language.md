---
status: accepted
date: 2026-07-29
deciders: [rodolfo]
---

# English as the canonical language

## Context and Problem Statement

The repo was written in Portuguese — comments, doc comments, log strings, documentation, commit messages — because it started as a personal tool for one Brazilian developer. Its comments are unusually dense: prose explaining measurements and rejected alternatives, roughly one comment line per seven of code. That is the most valuable thing in the tree, and it was readable by a very small audience.

Publishing the repository changed the audience.

## Considered Options

- **Stay in Portuguese**
- **English documentation, Portuguese code comments**
- **English everywhere in the artifact**

## Decision Outcome

Chosen: **English everywhere in the artifact** — code comments, doc comments, log strings, test messages, documentation, commit messages, and the config example.

Rodolfo converses in Portuguese (Brazil) with the agent; the artifact is English. The two do not mix.

The translation was done by hand rather than mechanically, because the comments carry measurements and reasoning, and a machine pass would have flattened them into generic prose. Identifiers were already English, which is what made the change tractable: no API moved, and the diff was entirely prose.

### Consequences

* Good: the reasoning in the tree is legible to anyone who arrives, which is the whole point of writing it down.
* Good: one language end to end. Nothing has to be decided per file.
* Bad: the author pays a small translation tax on every commit message and comment written while thinking in Portuguese.
* Bad: the pre-publication history is Portuguese. It was rebuilt rather than translated — see the note in `docs/lessons.md`.

## More Information

This mirrors the same decision in the author's other repositories, so the convention holds across them rather than per project.
