# Komando

## Branches

- `develop` is where all work lands. Commit directly onto `develop` by default, including
  agent work; branch off `develop` only when the user asks for a separate branch or pull request,
  and target such pull requests at `develop`.
- `main` takes no direct commits. It changes only by a pull request from `develop`, merged with a
  merge commit (not squash or rebase, so `develop` and `main` keep a shared history). Open that
  pull request only when the user asks.
- Releases are cut from `main`: tag `vX.Y.Z` on `main` after the release pull request is merged.

## Builds and CI

- Monitor CI only when the user explicitly asks. Pushing changes does not authorize CI
  monitoring or waiting for CI to finish.
- Run local builds only when expected to finish in under two minutes. Skip builds known
  to take longer unless the user explicitly requests that build, and report what was skipped.

## Versioning

The version lives in `Cargo.toml` (`version = "X.Y.Z"`) and is shown in the app (Settings → About).

- **Change the version only when the user explicitly asks**, including patch, minor and major
  bumps. You may recommend a bump and explain why; leave the version unchanged until requested.
- When a bump is requested, update `Cargo.toml` and the matching package version in
  `Cargo.lock` in the same commit, and add the version's entry to `CHANGELOG.md`.
- Keep user-facing changes under `Unreleased` in `CHANGELOG.md` until a version bump or
  release is explicitly requested.
- `CHANGELOG.md` follows Keep a Changelog: newest version first, sections `Added`, `Changed`,
  `Fixed`, `Removed`, `Security`. Write entries for users, not as commit messages.
- A release is a GitHub release tagged `vX.Y.Z` on `main`, which must match `Cargo.toml`; the
  release workflow refuses mismatches.

## UI work

Apply these while building a UI, not in a polish pass afterwards. When a `better-ui` skill is
available, load it before writing UI code.

- **Nothing jumps.** Content that changes (counts, timers, status text, a setting's state) must not
  resize or move what is around it:
  - Numbers that update use `widgets::tabular` and keep a fixed number of digits. Pad with a
    figure space (U+2007) when needed.
  - Text that switches between states keeps the room of its longest state. For example, draw the
    longest text invisibly and put the current text over it.
  - Hide an unavailable action by showing it disabled (`button_enabled`,
    `icon_text_button_enabled`), not by removing it. Check `enabled` in its click handler too.
  - A settings hint stays the same for every choice of that setting. Explain all the choices in
    one hint instead of swapping hints.
  - A toolbar or button label names the setting, not a value that arrives later. Put a later
    value in the tooltip or menu.
  - Overlays that can show at once stack in one container and never cover each other.
  - A wait shows the old content or `widgets::after_delay`, never a flash of empty state.
- **Reuse before building.** Look in `src/ui/widgets.rs` and the nearest existing feature before
  writing a new element. Use buttons, dialog cards, tags, spinners and progress from `widgets`,
  settings rows from `setting_row`, `setting_switch`, `setting_choice` and `group`, and the
  floating card over the terminal from `terminal_view::banners::floating_card`. When two places
  need the same styling, extract a helper instead of copying it.
- **Copy matches the rest of the app.** Use sentence case, the GLOSSARY's terms and the same
  words for the same action ("Reconnect", "Edit host").
- **Don't reformat code.** Never run `cargo fmt`: the code is wrapped by hand at about 120
  columns.

## Agent skills

### Issue tracker

Issues live in GitHub Issues for R4cc/komando, managed with the gh CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default triage labels: needs-triage, needs-info, ready-for-agent, ready-for-human, wontfix. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
