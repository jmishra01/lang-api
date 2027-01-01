<script>
  import { resolve } from '$app/paths';
  import Meta from '#lib/Meta.svelte';

  let { data } = $props();
  const doc = (slug) => resolve('/docs/[...slug]/', { slug });
</script>

<Meta
  title="lang-api: one API for many LLM providers, in Rust"
  description="A Rust library, command line tool, gateway and agent loop that give one API over OpenAI, Anthropic, Gemini and compatible servers."
/>

<main>

<section class="hero wrap">
  <p class="badge">Early release: {data.version}</p>
  <h1>One API for many LLM providers</h1>
  <p class="lead">A Rust library, command line tool, gateway and agent loop over OpenAI, Anthropic, Gemini and compatible servers.</p>
  <p class="actions">
    <a class="button primary" href="#use">Quick start</a>
    <a class="button" href={resolve('/docs/')}>Read the docs</a>
  </p>
</section>

<section class="wrap" id="how">
  <h2>How it works</h2>
  <p>Each wire format has one codec between it and a set of shared types. The library runs a codec forwards to call a provider. The gateway runs codecs backwards to accept requests. Each codec runs both ways, and one more serves clients of Google's older format. N client formats and M providers need N + M codecs, not N &times; M converters.</p>

  <figure class="flow">
    <ol>
      <li>
        <h3>Your clients</h3>
        <ul>
          <li>OpenAI Responses</li>
          <li>OpenAI Chat Completions</li>
          <li>Anthropic Messages</li>
          <li>Gemini Interactions</li>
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
  <p class="note">Coming from an earlier version? The API has changed; see the <a href={doc('changelog')}>changelog</a>.</p>

  <article id="library">
    <h3>Library</h3>
    {@html data.samples.libraryToml}
    {@html data.samples.libraryRust}
    <p><a href={doc('library')}>Read the library guide</a></p>
  </article>

  <article id="cli">
    <h3>Command line</h3>
    {@html data.samples.cli}
    <p><a href={doc('cli')}>Read the command line guide</a></p>
  </article>

  <article id="gateway">
    <h3>Gateway</h3>
    <p>An HTTP server for the OpenAI, Anthropic and Gemini request formats. Each can call any provider.</p>
    {@html data.samples.gatewayRun}
    <p>Then send it an Anthropic-format request that OpenAI answers:</p>
    {@html data.samples.gatewayCurl}
    <p>Or run the container image, which is built for x86-64 and ARM64. It needs a gateway key, because inside a container the gateway listens to others:</p>
    {@html data.samples.gatewayDocker}
    <p>See the <a href="{doc('gateway/reference')}#container">container instructions</a> for using a config file.</p>
    <p><a href={doc('gateway')}>Read the gateway guide</a>, or see <a href={doc('gateway/benchmarks')}>what it adds to a request</a>.</p>
  </article>

  <article id="agents">
    <h3>Agents</h3>
    <p>A loop that asks the model, runs the tools it calls and asks again, until it answers or reaches a limit.</p>
    {@html data.samples.agentToml}
    {@html data.samples.agentRust}
    <p><a href={doc('agents')}>Read the agents page</a></p>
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
        <li>Embeddings, with OpenAI and compatible servers</li>
        <li>Login tokens that expire, and logins of AWS and Google Cloud (<code>aws</code> and <code>google-cloud</code> features)</li>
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
        <li>Embeddings, in OpenAI’s format</li>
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
  <p>OpenAI (Responses and Chat Completions), Anthropic, Gemini, and servers that speak Chat Completions, such as Ollama and vLLM. Also OpenAI models in Azure, models in Amazon Bedrock, and Gemini and Claude models in Google Cloud.</p>
  <p><a href={doc('providers')}>See what each provider supports</a></p>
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
