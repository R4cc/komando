---
status: accepted
---

# Organizations can switch features off with policies

Companies that manage their computers roll out versions themselves, and some don't allow usage
statistics or commands saved in plain text. Until now that depended on each user's settings.

Komando now reads policies from where only an administrator can write: `SOFTWARE\Policies\Komando`
in the Windows registry (computer or user), `/etc/komando/policy.toml` on Linux and
`/Library/Application Support/Komando/policy.toml` on macOS.

- **A policy only takes something away.** There are three: updates, usage statistics and command
  history. None switches a feature on or sets a value for the user.
- **It applies where the feature is used**, on top of the user's settings. Those aren't rewritten,
  so the user's choice counts again when the policy is lifted.
- **Settings show it.** The switch stays where it is, off and disabled, with "Managed by your
  organization" beside it.
- **A policy that can't be read counts as set.** Whoever wrote it wanted something off, and a typing
  mistake shouldn't quietly allow it. A name Komando doesn't know is ignored, as it may be from a
  later version.
- **Read once per run.** A change applies at the next start.

## Consequences

- A new policy needs its name in `src/policy.rs`, `packaging/policy/` and `docs/deployment.md`.
- Policies aren't a security boundary: a user who can run other programs can use another client.
