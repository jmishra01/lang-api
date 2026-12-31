# lang-api-cli

Command line interface for [lang-api](https://github.com/jmishra01/lang-api). Early release.

```bash
cargo install lang-api-cli
```

```bash
export OPENAI_API_KEY=...      # or ANTHROPIC_API_KEY, GEMINI_API_KEY
lang-api models openai
lang-api prompt openai:gpt-4o-mini "Write a short bedtime story"
```

The [guide](https://github.com/jmishra01/lang-api/blob/main/docs/cli.md) covers local models, scripts and what errors mean.
