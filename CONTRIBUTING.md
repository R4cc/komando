# Contributing

## Questions, bugs and ideas

[Open an issue](https://github.com/R4cc/komando/issues/new/choose). For a bug, include the Komando
version (**Settings → About**), your operating system and the steps that cause it. Leave out real
passwords, keys and server addresses.

Report a vulnerability [privately](SECURITY.md), not in an issue.

## Changes to the code

1. Open an issue first, so we can agree on the change before you spend time on it. Typos and small
   fixes don't need one.
2. Branch off `develop` and open the pull request against `develop`. `main` only holds releases.
3. [docs/development.md](docs/development.md) explains how to build and test. Before you open the
   pull request, run:

   ```sh
   cargo test --lib --test sign_in --test files_only --test forwards
   ```

4. Add a test for what you changed where that is practical, and list a change users notice under
   **Unreleased** in [CHANGELOG.md](CHANGELOG.md).

A few things to know:

- Don't run `cargo fmt`: the code is wrapped by hand at about 120 columns.
- Don't change the version number.
- [GLOSSARY.md](GLOSSARY.md) has the terms used in the code and the interface, and
  [docs/adr](docs/adr) the decisions behind the design.
- [AGENTS.md](AGENTS.md) has the rules for UI work. They apply to people too.

## License

Komando is source-available, not open source: see [LICENSE](LICENSE). By opening a pull request you
confirm that you may contribute the change, and agree that it is published under the same licenses.
