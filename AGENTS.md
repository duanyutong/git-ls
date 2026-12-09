# Development requirements

Apply the shared coding-standards skill, the [Rust Style Guide](https://doc.rust-lang.org/style-guide/), [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/), and [Clippy guidance](https://doc.rust-lang.org/clippy/usage.html).
Keep business policy independent of command, terminal and timing boundaries.
Production code shall not contain unsafe code, unchecked panics or unfinished paths.

Use `just check` and `just coverage` for acceptance before committing.
See [development](docs/development.md) and [testing](docs/testing.md).
Tests shall use disposable repositories and isolated Git configuration.
Persistent application settings belong in Git configuration.
The native backend uses gitoxide for parsing, includes and scope resolution with Git-compatible Boolean conversion, and the shell backend delegates those operations to Git.
Configuration keys use camelCase; command-line flags use kebab-case.
Execute `just` and `prek` outside the sandbox where cache or compiler access requires it.

Use Conventional Commits.
Create new branches under `dyt/` and new pull requests in draft.
Do not add co-authorship trailers.
Documentation shall use precise British English, with one sentence per source line.
Preserve paragraph boundaries; do not add Markdown hard-break markers.
PR descriptions shall not contain hard line breaks.
