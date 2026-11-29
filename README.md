<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/sayef/comindly/main/assets/banner-dark.svg">
    <img alt="comindly: your team's engineering memory for coding agents" src="https://raw.githubusercontent.com/sayef/comindly/main/assets/banner-light.svg" width="620">
  </picture>
</p>

<p align="center">
  <b>Your team's engineering memory for coding agents.</b><br>
  Know what breaks before you change it.
</p>

<p align="center">
  <a href="https://comindly.pages.dev/">Docs</a> ·
  <a href="https://comindly.pages.dev/getting-started/">Getting started</a> ·
  <a href="https://comindly.pages.dev/reference/mcp/">MCP tools</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <a href="https://github.com/sayef/comindly/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/sayef/comindly/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://crates.io/crates/comindly"><img alt="crates.io" src="https://img.shields.io/crates/v/comindly.svg"></a>
  <a href="LICENSE"><img alt="License: Apache 2.0" src="https://img.shields.io/badge/license-Apache%202.0-16A34A"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/sayef/comindly/main/docs/assets/screenshots/explorer-dark.webp">
    <img alt="comindly showing open_susar in an example clinical-trials platform: its callers, the topic and bucket it writes to, and its blast radius" src="https://raw.githubusercontent.com/sayef/comindly/main/docs/assets/screenshots/explorer.webp" width="860">
  </picture>
</p>

comindly indexes all of a team's repositories into one graph and gives it to coding agents such as
Claude Code, Cursor and Codex over MCP. Agents can then answer questions that grep and single-repository
search cannot:

- What breaks in other services if I change this function?
- Who calls this route, and who consumes this queue?
- What should I read before changing this, and which conventions apply here?
- Why is this code written this way, and what did the team already try?

The graph comes from the code itself (tree-sitter, and SCIP where available) for Python,
TypeScript/JavaScript, Go, Java, Kotlin and Rust, so answers are exact and repeatable. The team's
decisions, constraints and failed attempts are recorded next to the code they are about, and agents
working on a task keep shared working notes in a discussion while it is under way. Written in Rust.

## Install

```sh
curl -LsSf https://raw.githubusercontent.com/sayef/comindly/main/scripts/install.sh | sh
```

Prebuilt for macOS and Linux. This installs the `comindly` command line; it fetches the engine
(`comindly-engine`) the first time a command needs it. `COMINDLY_ENGINE=1` installs both at once, for
offline machines and CI. `comindly update` moves to the newest release later. Or `cargo install comindly comindly-engine` (Rust 1.95+, `protoc` and `cmake`).

## Try it

```sh
comindly link ../enrolment ../safety ../shared-lib  # index your repositories
comindly init-agents --install --yes                # connect Claude Code, Codex, Cursor, Gemini CLI
comindly app                                        # or look around in the app
```

Then ask your agent, for example: "What breaks in other services if I change `record_audit_event`?"
The app's **Get started** page has the setup for Cursor, Codex and VS Code, and checks your machine.
LLM summaries and flow walkthroughs are optional and use `OPENAI_API_KEY` or any OpenAI-compatible endpoint.

## For a team

One container runs the engine as a team server: the index, the app and MCP for a whole team, with
sign-in through your identity provider or by email, roles, teams, and service accounts for CI and
shared tools. The index lives in a folder or a bucket (S3, Google Cloud Storage, Azure). Developers
point their command line at it with `comindly use https://comindly.example.com acme`, which signs in
with a code they approve in the browser, also from a machine without one. See
[Self-hosting](https://comindly.pages.dev/guides/self-hosting/).

## Learn more

- [Getting started](https://comindly.pages.dev/getting-started/) and [using it with agents](https://comindly.pages.dev/guides/agents/)
- [Command reference](https://comindly.pages.dev/reference/cli/) and [MCP tools](https://comindly.pages.dev/reference/mcp/)
- [Building the index in CI](https://comindly.pages.dev/guides/ci/)
- [Architecture](ARCHITECTURE.md)

## License

[Apache License 2.0](LICENSE). "comindly" is a trademark of Saiful Islam; see [TRADEMARKS.md](TRADEMARKS.md).
