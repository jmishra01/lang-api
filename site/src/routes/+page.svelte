<script>
  import * as samples from '#lib/samples.js';
</script>

<svelte:head>
  <title>lang-api: one API for many LLM providers, in Rust</title>
  <meta name="description" content="A Rust library, command line tool, gateway and agent loop that give one API over OpenAI, Anthropic, Gemini and compatible servers.">
</svelte:head>

<header class="top">
  <nav class="wrap" aria-label="Sections">
    <a class="brand" href="#">lang-api</a>
    <a href="#use">Use it</a>
    <a href="#features">Features</a>
    <a href="#providers">Providers</a>
    <a href="#status">Status</a>
    <a href="https://github.com/jmishra01/lang-api">GitHub</a>
  </nav>
</header>

<main>

<section class="hero wrap">
  <p class="badge">Early release: 0.3.1</p>
  <h1>One API for many LLM providers</h1>
  <p class="lead">A Rust library, command line tool, gateway and agent loop over OpenAI, Anthropic, Gemini and compatible servers.</p>
  <p class="actions">
    <a class="button primary" href="#use">Quick start</a>
    <a class="button" href="https://github.com/jmishra01/lang-api">View on GitHub</a>
  </p>
</section>

<section class="wrap" id="how">
  <h2>How it works</h2>
  <p>Each wire format has one codec between it and a set of shared types. The library runs a codec forwards to call a provider. The gateway runs the same code backwards to accept requests. N client formats and M providers need N + M codecs, not N &times; M converters.</p>

  <figure class="flow">
    <ol>
      <li>
        <h3>Your clients</h3>
        <ul>
          <li>OpenAI Responses</li>
          <li>OpenAI Chat Completions</li>
          <li>Anthropic Messages</li>
          <li>Gemini <code>generateContent</code></li>
        </ul>
      </li>
      <li class="core">
        <h3>lang-api</h3>
        <ul>
          <li>Codec (backwards)</li>
          <li>Shared types</li>
          <li>Codec (forwards)</li>
        </ul>
      </li>
      <li>
        <h3>Providers</h3>
        <ul>
          <li>OpenAI Responses</li>
          <li>OpenAI Chat Completions</li>
          <li>Anthropic Messages</li>
          <li>Gemini Interactions</li>
        </ul>
      </li>
    </ol>
    <figcaption>A request through the gateway. In a Rust program the library starts at the shared types.</figcaption>
  </figure>
</section>

<section class="wrap" id="use">
  <h2>Four ways to use it</h2>
  <p>Models are named <code>provider:model</code>, so changing provider means changing one string. Building needs Rust 1.95 or newer.</p>
  <p class="note">Coming from an earlier version? The API has changed; see the <a href="https://github.com/jmishra01/lang-api/blob/main/CHANGELOG.md">changelog</a>.</p>

  <article id="library">
    <h3>Library</h3>
    <pre><code>{samples.libraryToml}</code></pre>
    <pre><code>{samples.libraryRust}</code></pre>
  </article>

  <article id="cli">
    <h3>Command line</h3>
    <pre><code>{samples.cli}</code></pre>
  </article>

  <article id="gateway">
    <h3>Gateway</h3>
    <p>An HTTP server for the OpenAI, Anthropic and Gemini request formats. Each can call any provider.</p>
    <pre><code>{samples.gatewayRun}</code></pre>
    <p>Then send it an Anthropic-format request that OpenAI answers:</p>
    <pre><code>{samples.gatewayCurl}</code></pre>
    <p>Or run the container image, which is built for x86-64. It needs a gateway key, because inside a container the gateway listens to others:</p>
    <pre><code>{samples.gatewayDocker}</code></pre>
    <p>See the <a href="https://github.com/jmishra01/lang-api/tree/main/crates/lang-api-gateway#container">container instructions</a> for using a config file.</p>
  </article>

  <article id="agents">
    <h3>Agents</h3>
    <p>A loop that asks the model, runs the tools it calls and asks again, until it answers or reaches a limit.</p>
    <pre><code>{samples.agentToml}</code></pre>
    <pre><code>{samples.agentRust}</code></pre>
  </article>
</section>

<section class="wrap" id="features">
  <h2>Features</h2>
  <div class="columns">
    <div>
      <h3>Library</h3>
      <ul>
        <li>Streaming with one event type</li>
        <li>Tool calls</li>
        <li>Image and file input</li>
        <li>Reasoning effort</li>
        <li>Prompt caching</li>
        <li>JSON Schema output and typed replies</li>
        <li>Retries, timeouts and rate-limit counts</li>
        <li>Fallback model when Anthropic declines</li>
        <li>An error, not a silent drop, for a setting a provider cannot express</li>
      </ul>
    </div>
    <div>
      <h3>Gateway</h3>
      <ul>
        <li>Model aliases, fallbacks, weights and cooldown</li>
        <li>Long requests sent to a model with room, at limits you set</li>
        <li>Keys and rate limits for callers and teams</li>
        <li>Cost tracking and budgets, at prices you set</li>
        <li>Response cache</li>
        <li>Guardrails and secret redaction</li>
        <li>Prometheus metrics</li>
        <li>OpenTelemetry traces (build feature)</li>
        <li>One TOML config file</li>
      </ul>
    </div>
    <div>
      <h3>Agents</h3>
      <ul>
        <li>Step, token and cost limits</li>
        <li>A hook that can allow, change or reject each tool call</li>
        <li>Tools that run only with approval</li>
        <li>Sessions you can save and resume</li>
        <li>Summaries of long conversations</li>
        <li>Subagents and handoffs, under one set of limits</li>
        <li>MCP: use a server’s tools or serve your own (<code>mcp</code> feature)</li>
      </ul>
    </div>
  </div>
</section>

<section class="wrap" id="providers">
  <h2>Providers</h2>
  <p>All four work for text and tool calls, streamed or not.</p>
  <div class="scroll">
    <table>
      <thead><tr><th scope="col">Name in the model string</th><th scope="col">API</th><th scope="col">Key</th></tr></thead>
      <tbody>
        <tr><td><code>openai</code></td><td>OpenAI Responses</td><td><code>OPENAI_API_KEY</code></td></tr>
        <tr><td><code>openai-chat</code></td><td>OpenAI Chat Completions</td><td><code>OPENAI_API_KEY</code>, or <code>OPENAI_CHAT_API_KEY</code> with your own base URL</td></tr>
        <tr><td><code>anthropic</code></td><td>Anthropic Messages</td><td><code>ANTHROPIC_API_KEY</code></td></tr>
        <tr><td><code>gemini</code></td><td>Gemini Interactions</td><td><code>GEMINI_API_KEY</code></td></tr>
      </tbody>
    </table>
  </div>
  <p>The Chat Completions codec also reaches Ollama, vLLM, Groq, DeepSeek, OpenRouter and other compatible servers. For example, with Ollama:</p>
  <pre><code>{samples.ollama}</code></pre>
</section>

<section class="wrap" id="status">
  <h2>Status and limits</h2>
  <p>lang-api is early, and APIs may change between 0.x releases.</p>
  <ul>
    <li>Not yet supported: Bedrock, Vertex and Azure.</li>
    <li>The agent loop does not stream, and MCP over HTTP is not supported yet.</li>
    <li>Offline tests replay recorded replies for the OpenAI APIs and hand-written ones for the rest.</li>
    <li>The gateway speaks plain HTTP, so put TLS in front of it before it crosses a network.</li>
  </ul>
</section>

</main>

<footer class="wrap">
  <p>
    <a href="https://github.com/jmishra01/lang-api#readme">README</a>
    <a href="https://docs.rs/lang-api">API docs</a>
    <a href="https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md">Roadmap</a>
    <a href="https://github.com/jmishra01/lang-api/blob/main/CHANGELOG.md">Changelog</a>
    <a href="https://github.com/jmishra01/lang-api/tree/main/crates/lang-api-gateway#readme">Gateway docs</a>
    <a href="https://github.com/jmishra01/lang-api/tree/main/crates/lang-api-agent#readme">Agent docs</a>
  </p>
  <p><a href="https://github.com/jmishra01/lang-api/blob/main/LICENSE">MIT license</a></p>
</footer>
